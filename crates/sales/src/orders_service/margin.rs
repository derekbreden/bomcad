//! Contribution from delivered quantities. The customer's invoice, stock movements
//! and order-only costs each have one source of value.
use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    CompanyCode, Currency, EventEnvelope, EventFilter, EventId, EventStore, Money, Permission,
};
use bomcad_finance::{FinanceEngine, ReceivableAction};
use bomcad_master::{CompanyRecord, MasterStore, SalesOrderRecord};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    PERMS_WRITE_OR_CANCEL_SALES, SalesOrdersCaller, SalesOrdersError as Error,
    SalesOrdersResult as Result, so_line_fulfillment_plant,
};
use crate::Shipment;
use crate::workbench::{
    check_any_permission, check_permission, load_customer_for_order, load_sales_order_for_company,
    resolve_company_code,
};

mod billing;
pub use billing::{DeliveryInvoice, DeliveryLine, post_delivery_invoice};

const STREAM: &str = "order_margin";

#[derive(Debug, Deserialize)]
pub struct MarginQuery {
    pub company: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MarginChange {
    pub company: String,
    pub expected_version: u64,
    #[serde(flatten)]
    pub change: Change,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Change {
    Link {
        document_id: String,
    },
    Record {
        reference: String,
        date: NaiveDate,
        amount: String,
        category: String,
        line_no: Option<u32>,
    },
    Remove {
        entry_id: EventId,
    },
}

#[derive(Debug, Serialize)]
pub struct OrderMargin {
    pub version: u64,
    pub customer_name: String,
    pub can_edit: bool,
    pub can_invoice: bool,
    pub materials_only: bool,
    pub order_value: Decimal,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_cost: Option<Decimal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_margin: Option<Decimal>,
    pub delivered_value: Decimal,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_estimate: Option<Decimal>,
    pub invoiced: Decimal,
    pub credits: Decimal,
    pub goods_cost: Decimal,
    pub return_cost_change: Decimal,
    pub additional_cost: Decimal,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contribution: Option<Decimal>,
    pub lines: Vec<MarginLine>,
    pub entries: Vec<MarginEntry>,
    pub available: Vec<MarginEntry>,
    pub gaps: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct MarginLine {
    pub line_no: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_unit_cost: Option<Decimal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_cost: Option<Decimal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billing: Option<LineBilling>,
    pub unbilled: Decimal,
    pub uncosted: Decimal,
}

#[derive(Debug, Serialize)]
pub struct LineBilling {
    pub delivered: Decimal,
    pub invoice_ids: BTreeSet<String>,
}

#[derive(Debug, Serialize)]
pub struct AppliedCredit {
    pub reference: String,
    pub date: NaiveDate,
    pub amount: Decimal,
}

#[derive(Debug, Serialize)]
pub struct OrderReceivable {
    pub due_date: NaiveDate,
    pub total: Decimal,
    pub open_amount: Decimal,
    pub credits: Vec<AppliedCredit>,
}

#[derive(Debug, Serialize)]
pub struct MarginEntry {
    pub kind: String,
    pub reference: String,
    pub date: NaiveDate,
    pub amount: Decimal,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<EventId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receivable: Option<OrderReceivable>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Cost {
    reference: String,
    date: NaiveDate,
    amount: Decimal,
    category: String,
    line_no: Option<u32>,
    quantity: Option<Decimal>,
    part: Option<String>,
    currency: Currency,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Evidence {
    Document {
        document_id: String,
    },
    Delivery {
        document_id: String,
        line_numbers: Vec<u32>,
        fingerprint: String,
    },
    Cost(Cost),
}

struct Record {
    id: EventId,
    order: String,
    evidence: Evidence,
}

#[derive(Debug, Deserialize)]
struct Item {
    part_id: String,
    quantity: Decimal,
}

#[derive(Debug, Deserialize)]
struct Document {
    invoice_id: String,
    #[serde(default)]
    journal_entry_id: Option<String>,
    date: NaiveDate,
    subtotal: Decimal,
    grand_total: Decimal,
    #[serde(default)]
    customer_po: Option<String>,
    /// The return in Sales whose goods a credit covers; their restock carries its number.
    #[serde(default)]
    rma_id: Option<String>,
    lines: Vec<Item>,
}

struct OrderFile {
    order: SalesOrderRecord,
    order_version: u64,
    version: u64,
    records: Vec<Record>,
    currency: Option<Currency>,
}

fn events(
    db: &TenantDb,
    company: &CompanyCode,
    aggregate: &str,
    id: Option<&str>,
    event: Option<&str>,
) -> Result<Vec<EventEnvelope>> {
    Ok(db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(aggregate.into()),
        aggregate_id: id.map(String::from),
        event_type: event.map(String::from),
        ..Default::default()
    })?)
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|e| Error::Internal(format!("Unreadable order evidence: {e}")))
}

fn open(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    id: &str,
    company: Option<&str>,
) -> Result<OrderFile> {
    let company = resolve_company_code(db, caller.actor, company)?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;
    let stored = load_sales_order_for_company(db, &company, id)?;
    let order = stored.data;
    check_permission(
        caller.actor,
        Permission::ReadAll,
        &company,
        Some(&order.plant_id),
    )?;
    for line in &order.lines {
        let plant = so_line_fulfillment_plant(line, &order.plant_id);
        check_permission(caller.actor, Permission::ReadAll, &company, Some(&plant))?;
    }
    let currency = db
        .with_reader(|conn| MasterStore::get::<CompanyRecord>(conn, company.as_str()))?
        .map(|company| company.data.base_currency);
    let history = events(db, &company, STREAM, Some(company.as_str()), None)?;
    let version = history.len() as u64;
    let mut records = BTreeMap::new();
    for mut e in history {
        if let Some(target) = e.reverses {
            records.remove(&target);
        } else {
            let order = decode(e.payload["order_id"].take())?;
            let evidence = decode(e.payload["evidence"].take())?;
            records.insert(
                e.id,
                Record {
                    id: e.id,
                    order,
                    evidence,
                },
            );
        }
    }
    Ok(OrderFile {
        order,
        order_version: stored.version,
        version,
        records: records.into_values().collect(),
        currency,
    })
}

pub(super) fn has_linked_document(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    order: &SalesOrderRecord,
) -> Result<bool> {
    let file = open(db, caller, &order.id, Some(order.company.as_str()))?;
    Ok(file.records.iter().any(|record| {
        record.order == order.id
            && matches!(record.evidence, Evidence::Document { .. } | Evidence::Delivery { .. })
    }))
}

fn cost_key(reference: &str) -> String {
    reference
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn change_order_margin(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    id: &str,
    req: MarginChange,
) -> Result<OrderMargin> {
    if caller.is_agent {
        return Err(Error::Forbidden(
            "A person must confirm order costs.".into(),
        ));
    }
    let file = open(db, caller, id, Some(&req.company))?;
    let order = &file.order;
    let company = &order.company;
    check_any_permission(
        caller.actor,
        PERMS_WRITE_OR_CANCEL_SALES,
        company,
        Some(&order.plant_id),
    )?;
    if req.expected_version != file.version {
        return Err(Error::Conflict(
            "Order costs have changed. Refresh and check the records.".into(),
        ));
    }
    let view = file.project(db, caller)?;
    let event = |name, payload| {
        EventEnvelope::new(
            company.clone(),
            Some(order.plant_id.clone()),
            &caller.actor.id,
            "sales",
            STREAM,
            company.as_str(),
            name,
            payload,
        )
    };
    let save = |evidence: Evidence| {
        event(
            "margin.recorded",
            json!({"order_id":id,"evidence":evidence}),
        )
    };
    let entry = match req.change {
        Change::Link { document_id } => {
            if order.is_pickup_hold() {
                return Err(Error::Validation(
                    "The receipt is linked when the customer pays at pickup.".into(),
                ));
            }
            if !view.available.iter().any(|e| e.reference == document_id) {
                return Err(Error::Validation(
                    "Choose an unlinked document from this customer in the order currency.".into(),
                ));
            }
            save(Evidence::Document { document_id })
        }
        Change::Record {
            date,
            amount,
            reference,
            category,
            line_no,
        } => {
            let reference = reference.trim().to_owned();
            if reference.is_empty() || reference.chars().count() > 120 {
                return Err(Error::Validation(
                    "Enter a cost reference of up to 120 characters.".into(),
                ));
            }
            let key = cost_key(&reference);
            if file
                .records
                .iter()
                .any(|r| matches!(&r.evidence,Evidence::Cost(c) if cost_key(&c.reference)==key))
                || view
                    .entries
                    .iter()
                    .chain(view.available.iter())
                    .any(|e| cost_key(&e.reference) == key)
            {
                return Err(Error::Validation("This reference is already recorded. Give each cost its own receipt or line reference.".into()));
            }
            let amount = Decimal::from_str_exact(amount.trim())
                .ok()
                .filter(|a| {
                    *a > Decimal::ZERO
                        && a.normalize().scale() <= order.currency.minor_units()
                        && *a < Decimal::from(1_000_000_000_000_000i64)
                })
                .ok_or_else(|| {
                    Error::Validation(format!(
                        "Enter a positive amount in {} with at most {} decimal places.",
                        order.currency,
                        order.currency.minor_units()
                    ))
                })?;
            let quantity = match category.as_str() {
                "goods" => Some(
                    view.lines
                        .iter()
                        .find(|l| Some(l.line_no) == line_no && l.uncosted > Decimal::ZERO)
                        .ok_or_else(|| {
                            Error::Validation(
                                "Select a delivered line with missing goods cost.".into(),
                            )
                        })?
                        .uncosted,
                ),
                "freight" | "labor" | "packaging" | "outside" | "other" if line_no.is_none() => {
                    None
                }
                _ => {
                    return Err(Error::Validation(
                        "Choose the kind of additional cost.".into(),
                    ));
                }
            };
            save(Evidence::Cost(Cost {
                reference,
                date,
                amount,
                category,
                line_no,
                quantity,
                part: order
                    .lines
                    .iter()
                    .find(|l| Some(l.line_no) == line_no)
                    .map(|l| l.item_id.to_string()),
                currency: order.currency,
            }))
        }
        Change::Remove { entry_id } => {
            if file.records.iter().any(|r| {
                r.order == id && r.id == entry_id && matches!(r.evidence, Evidence::Delivery { .. })
            }) {
                return Err(Error::Validation(
                    "This invoice was posted from the delivery. Correct the invoice in Books."
                        .into(),
                ));
            }
            if !file
                .records
                .iter()
                .any(|r| r.id == entry_id && r.order == id)
            {
                return Err(Error::Validation(
                    "Choose a cost or document linked to this order.".into(),
                ));
            }
            event("margin.removed", json!({"order_id":id})).with_reverses(entry_id)
        }
    };
    db.with_writer_tx(|tx| {
        if !MasterStore::get::<SalesOrderRecord>(tx, id)?
            .is_some_and(|row| row.version == file.order_version && row.status != "archived")
        {
            return Err(bomcad_erp_core::ErpError::Validation(
                "The order changed. Review the delivery and payment before saving.".into(),
            ));
        }
        TenantDb::append_expected_in_tx(
            tx,
            &[(STREAM, company.as_str(), file.version)],
            &[entry],
        )?;
        Ok(())
    })?;
    order_margin(
        db,
        caller,
        id,
        MarginQuery {
            company: Some(req.company),
        },
    )
}

pub fn order_margin(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    id: &str,
    query: MarginQuery,
) -> Result<OrderMargin> {
    open(db, caller, id, query.company.as_deref())?.project(db, caller)
}

pub(super) fn repeat_source(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    company: &CompanyCode,
    customer: &str,
    id: &str,
) -> Result<(SalesOrderRecord, OrderMargin)> {
    let file = open(db, caller, id, Some(company.as_str()))?;
    let view = file.project(db, caller)?;
    if file.order.customer_id.as_str() != customer
        || file.order.currency != Currency::USD
        || file.order.status == bomcad_master::SalesOrderStatus::Cancelled
        || file.order.lines.iter().any(|l| l.qty_ordered != l.qty_shipped)
        || view.contribution.is_none()
        || view.invoiced <= view.credits
        || view.entries.iter().any(|e| matches!(
            e.kind.as_str(), "restocked" | "replacement" | "scrapped" | "exchange"
        ))
    {
        return Err(Error::Validation(
            "Review the previous delivery, costs and returns before using its rates.".into(),
        ));
    }
    Ok((file.order, view))
}

impl OrderFile {
    fn project(&self, db: &TenantDb, caller: SalesOrdersCaller<'_>) -> Result<OrderMargin> {
        let order = &self.order;
        let company = &order.company;
        let round = |value| Money::new(value, order.currency).rounded().amount;
        let customer = load_customer_for_order(db, company, &order.customer_id)?;
        let same_currency = self.currency == Some(order.currency);
        let mut view = OrderMargin {
            version: self.version,
            customer_name: customer
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_default(),
            can_edit: !caller.is_agent
                && PERMS_WRITE_OR_CANCEL_SALES
                    .iter()
                    .any(|p| caller.actor.has_permission(*p)),
            can_invoice: !caller.is_agent
                && caller.actor.has_permission(Permission::PostInvoice)
                && same_currency
                && !order.is_pickup_hold(),
            materials_only: false,
            order_value: Decimal::ZERO,
            estimated_cost: Some(Decimal::ZERO),
            estimated_margin: None,
            delivered_value: Decimal::ZERO,
            delivered_estimate: None,
            invoiced: Decimal::ZERO,
            credits: Decimal::ZERO,
            goods_cost: Decimal::ZERO,
            return_cost_change: Decimal::ZERO,
            additional_cost: Decimal::ZERO,
            contribution: None,
            lines: vec![],
            entries: vec![],
            available: vec![],
            gaps: vec![],
        };
        let mut planned_delivery_cost = Some(Decimal::ZERO);
        let mut delivered = false;
        for line in &order.lines {
            let basis = line.configuration_json.as_ref();
            let study = basis.and_then(|v| v.get("study")).filter(|s| s.is_object());
            view.materials_only |= study.is_some()
                && basis
                    .and_then(|v| v.get("additional_batch_cost"))
                    .and_then(Value::as_str)
                    .is_none_or(|v| v.is_empty());
            let estimate = basis
                .and_then(|v| v.get("estimated_unit_cost"))
                .and_then(Value::as_str)
                .and_then(|s| Decimal::from_str_exact(s).ok())
                .filter(|v| *v >= Decimal::ZERO);
            let extended =
                |qty: Decimal| estimate.and_then(|cost| cost.checked_mul(qty)).map(round);
            view.order_value += round(line.qty_ordered * line.unit_price);
            view.estimated_cost = view
                .estimated_cost
                .zip(extended(line.qty_ordered))
                .map(|(sum, amount)| sum + amount);
            if line.qty_shipped > Decimal::ZERO {
                delivered = true;
                view.delivered_value += round(line.qty_shipped * line.unit_price);
                planned_delivery_cost = planned_delivery_cost
                    .zip(extended(line.qty_shipped))
                    .map(|(sum, amount)| sum + amount);
            }
            view.lines.push(MarginLine {
                line_no: line.line_no,
                estimated_unit_cost: estimate,
                delivered_cost: None,
                billing: None,
                unbilled: line.qty_shipped,
                uncosted: line.qty_shipped,
            });
        }
        view.estimated_margin = view.estimated_cost.map(|cost| view.order_value - cost);
        view.delivered_estimate = planned_delivery_cost
            .filter(|_| delivered)
            .map(|cost| view.delivered_value - cost);
        let reversed: BTreeSet<_> = events(db, company, "stock", None, Some("stock.reversed"))?
            .into_iter()
            .filter_map(|e| e.reverses)
            .collect();
        for mut e in events(db, company, "so", Some(&order.id), Some("so.shipped"))? {
            let shipment: Shipment = decode(e.payload["shipment"].take())?;
            check_permission(
                caller.actor,
                Permission::ReadAll,
                company,
                Some(&shipment.plant),
            )?;
            if shipment.total_cogs.currency != order.currency {
                view.gaps.push(format!(
                    "{} was costed in {}. Costs in different currencies stay separate.",
                    shipment.shipment_id, shipment.total_cogs.currency
                ));
                continue;
            }
            if shipment
                .lines
                .iter()
                .flat_map(|l| l.stock_event_ids.iter())
                .any(|id| reversed.contains(id))
            {
                view.can_invoice = false;
                view.gaps.push(format!(
                    "Stock for {} was reversed. Check the delivery quantity.",
                    shipment.shipment_id
                ));
                continue;
            }
            let mut items = Vec::new();
            for item in shipment.lines {
                let line = order.lines.iter().position(|l| {
                    l.line_no == item.so_line_no && l.item_id == item.part_id && l.unit == item.unit
                });
                if let Some(i) = line {
                    if item.cogs_value.amount > Decimal::ZERO {
                        view.lines[i].uncosted -= item.quantity_shipped;
                        *view.lines[i].delivered_cost.get_or_insert(Decimal::ZERO) += item.cogs_value.amount;
                    }
                } else {
                    view.can_invoice = false;
                    view.gaps.push(format!(
                        "Check {} against the items on the order.",
                        shipment.shipment_id
                    ));
                }
                items.push(format!(
                    "{} × {}",
                    item.part_id,
                    item.quantity_shipped.normalize()
                ));
            }
            view.goods_cost += shipment.total_cogs.amount;
            view.entries.push(MarginEntry {
                kind: "shipment".into(),
                reference: shipment.shipment_id,
                date: shipment.ship_date,
                amount: shipment.total_cogs.amount,
                detail: items.join(", "),
                entry_id: None,
                receivable: None,
            });
        }
        let mut attached = BTreeMap::new();
        let mut used = BTreeSet::new();
        for record in &self.records {
            let own = record.order == order.id;
            match &record.evidence {
                Evidence::Document { document_id } | Evidence::Delivery { document_id, .. } => {
                    used.insert(document_id.clone());
                    if own {
                        attached.insert(document_id.clone(), record.id);
                    }
                }
                Evidence::Cost(cost) if own => {
                    let mut active = cost.currency == order.currency;
                    if let Some(no) = cost.line_no {
                        if let Some(line) = view.lines.iter_mut().find(|l| l.line_no == no)
                            && let Some(qty) = cost.quantity
                            && qty <= line.uncosted
                            && order.lines.iter().any(|l| {
                                l.line_no == no && Some(l.item_id.as_str()) == cost.part.as_deref()
                            })
                            && active
                        {
                            line.uncosted -= qty;
                            *line.delivered_cost.get_or_insert(Decimal::ZERO) += cost.amount;
                            view.goods_cost += cost.amount;
                        } else {
                            active = false;
                        }
                    } else if active {
                        view.additional_cost += cost.amount;
                    }
                    if !active {
                        view.gaps.push(format!("{} no longer matches the order and is excluded. Review and remove the old cost.",cost.reference));
                    }
                    let kind = if active {
                        cost.category.as_str()
                    } else {
                        "excluded"
                    };
                    let detail = match (&cost.part, cost.quantity) {
                        (Some(part), Some(qty)) => format!("{part} × {}", qty.normalize()),
                        _ => "Recorded on order".to_owned(),
                    };
                    view.entries.push(MarginEntry {
                        kind: kind.into(),
                        reference: cost.reference.clone(),
                        date: cost.date,
                        amount: cost.amount,
                        detail,
                        entry_id: Some(record.id),
                        receivable: None,
                    });
                }
                _ => {}
            }
        }
        if same_currency {
            self.books(db, caller, &mut view, attached, &used, &reversed)?;
        } else {
            view.can_invoice = false;
            if delivered {
                view.gaps.push(match self.currency {
                    Some(c) => format!(
                        "Books uses {c}. No conversion to {} has been applied.",
                        order.currency
                    ),
                    None => "Set the company's base currency to match invoices.".into(),
                });
            }
        }
        if view.lines.iter().any(|l| l.uncosted < Decimal::ZERO) {
            view.can_invoice = false;
            view.gaps.push("Shipment quantities exceed the delivery on this order. Review the stock movements.".into());
        }
        for line in &mut view.lines {
            if !line.uncosted.is_zero() {
                line.delivered_cost = None;
            }
        }
        if let Some(reason) = order
            .billing_block
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            view.can_invoice = false;
            view.gaps.push(format!("Billing is on hold. {reason}"));
        }
        if !delivered || view.lines.iter().all(|line| line.unbilled.is_zero()) {
            view.can_invoice = false;
        }
        let matched = delivered
            && view
                .lines
                .iter()
                .all(|line| line.unbilled.is_zero() && line.uncosted.is_zero());
        if matched && view.gaps.is_empty() {
            view.contribution = Some(
                view.invoiced
                    - view.credits
                    - view.goods_cost
                    - view.return_cost_change
                    - view.additional_cost,
            );
        }
        view.entries.sort_by_key(|e| {
            (
                e.date,
                match e.kind.as_str() {
                    "shipment" => 0,
                    "invoice" => 1,
                    "credit" | "exchange" => 2,
                    "restocked" | "scrapped" | "replacement" => 3,
                    _ => 4,
                },
            )
        });
        view.available.sort_by_key(|e| std::cmp::Reverse(e.date));
        Ok(view)
    }

    fn books(
        &self,
        db: &TenantDb,
        caller: SalesOrdersCaller<'_>,
        view: &mut OrderMargin,
        attached: BTreeMap<String, EventId>,
        used: &BTreeSet<String>,
        reversed: &BTreeSet<EventId>,
    ) -> Result<()> {
        let order = &self.order;
        let company = &order.company;
        let mut docs = BTreeMap::new();
        let mut pickups = BTreeSet::new();
        let mut returned = BTreeMap::new();
        let mut issued_against_invoice = BTreeSet::new();
        for mut e in events(db, company, "books_invoice", None, None)? {
            let credit = e.event_type == "books.credit_recorded";
            let payload = match e.event_type.as_str() {
                "books.invoice_recorded" => e.payload,
                "books.credit_recorded" => e.payload["invoice"].take(),
                "books.counter_returned" => {
                    let id: String = decode(e.payload["credit_id"].take())?;
                    returned.insert(id, e.aggregate_id);
                    continue;
                }
                _ => continue,
            };
            if payload["customer_id"].as_str() != Some(order.customer_id.as_str()) {
                continue;
            }
            if !payload["counter_sale"].is_null() {
                if payload["counter_sale"]["pickup"]["order_id"].as_str() != Some(order.id.as_str())
                {
                    continue;
                }
                pickups.insert(decode::<String>(payload["invoice_id"].clone())?);
            }
            let directly_applied = credit && payload["status"] == "applied";
            let doc: Document = decode(payload)?;
            if directly_applied {
                issued_against_invoice.insert(doc.invoice_id.clone());
            }
            docs.insert(doc.invoice_id.clone(), (credit, doc));
        }
        let delivery_lines = self
            .records
            .iter()
            .filter_map(|record| {
                if record.order == order.id
                    && let Evidence::Delivery {
                        document_id,
                        line_numbers,
                        ..
                    } = &record.evidence
                {
                    return Some((document_id.as_str(), line_numbers));
                }
                None
            })
            .collect::<BTreeMap<_, _>>();
        let finance = FinanceEngine::new("order-margin");
        let reversed_journals = finance.reversed_entry_ids_as_of(db, company, NaiveDate::MAX)?;
        let mut counts = BTreeMap::new();
        for (line, source) in view.lines.iter_mut().zip(&order.lines) {
            *counts.entry(source.item_id.as_str()).or_insert(0) += 1;
            line.billing = Some(LineBilling {
                delivered: source.qty_shipped,
                invoice_ids: BTreeSet::new(),
            });
        }
        let mut automatic = BTreeMap::new();
        let belongs = |id: &str| attached.contains_key(id) || pickups.contains(id);
        let balances = if attached.is_empty() && pickups.is_empty() {
            Default::default()
        } else {
            finance.receivables(db, company, NaiveDate::MAX)?
        };
        for (target, activity) in &balances.activity {
            if !belongs(target) {
                continue;
            }
            // Spending store credit on a later purchase does not discount that sale.
            for app in activity
                .iter()
                .filter(|e| e.kind == ReceivableAction::Credit)
            {
                let credit = &app.reference;
                if !issued_against_invoice.contains(credit) {
                    continue;
                }
                let full = docs
                    .get(credit)
                    .is_some_and(|(is_credit, d)| *is_credit && d.grand_total.abs() == app.amount);
                if !full || (used.contains(credit) && !attached.contains_key(credit)) {
                    view.gaps.push(format!(
                        "Check the allocation of {credit} to {target} in Books."
                    ));
                    continue;
                }
                automatic.insert(credit.clone(), target.clone());
            }
        }
        let mut uncertain = false;
        for id in attached.keys().chain(pickups.iter()) {
            if !docs.contains_key(id) {
                uncertain = true;
                view.gaps
                    .push(format!("Check {id}. Its customer or document has changed."));
            }
        }
        let mut credits = BTreeMap::new();
        let mut invoice_conflict = false;
        let accounts: BTreeMap<_, _> = balances
            .items
            .iter()
            .filter(|item| item.currency == order.currency)
            .map(|item| (item.invoice_id.as_str(), item))
            .collect();
        for (id, (credit, doc)) in docs {
            let parent = automatic.get(&id);
            let receipt = returned.get(&id);
            if receipt.is_some_and(|source| !pickups.contains(source)) {
                continue;
            }
            let linked = attached.get(&id).copied();
            let delivery = delivery_lines.get(id.as_str());
            if doc
                .journal_entry_id
                .as_ref()
                .is_some_and(|journal| reversed_journals.contains(journal))
            {
                if belongs(&id) || receipt.is_some() {
                    view.entries.push(MarginEntry {
                        kind: "reversed".into(),
                        reference: id,
                        date: doc.date,
                        amount: Decimal::ZERO,
                        detail: "Reversed in Books".into(),
                        entry_id: None,
                        receivable: None,
                    });
                }
                continue;
            }
            let entry = MarginEntry {
                reference: id.clone(),
                kind: if credit {
                    if doc.grand_total.is_zero() {
                        "exchange"
                    } else {
                        "credit"
                    }
                } else {
                    "invoice"
                }
                .into(),
                amount: doc.subtotal,
                date: doc.date,
                detail: match (parent, receipt) {
                    (_, Some(source)) => format!("Returned from {source}"),
                    (Some(target), _) => format!("Applied to {target}"),
                    _ if pickups.contains(&id) => "Paid at pickup".into(),
                    _ => doc
                        .customer_po
                        .filter(|po| !po.is_empty())
                        .map(|po| format!("PO {po}"))
                        .unwrap_or_else(|| {
                            doc.lines
                                .iter()
                                .filter(|l| !l.part_id.is_empty())
                                .map(|l| format!("{} × {}", l.part_id, l.quantity.normalize()))
                                .collect::<Vec<_>>()
                                .join(", ")
                        }),
                },
                entry_id: linked.filter(|_| delivery.is_none()),
                receivable: accounts
                    .get(id.as_str())
                    .filter(|item| {
                        belongs(&id) && !credit && item.original_amount == doc.grand_total
                    })
                    .map(|item| OrderReceivable {
                        due_date: item.due_date,
                        total: item.original_amount,
                        open_amount: item.open_amount,
                        credits: balances
                            .activity
                            .get(&id)
                            .into_iter()
                            .flatten()
                            .filter(|activity| activity.kind == ReceivableAction::Credit)
                            .map(|activity| AppliedCredit {
                                reference: activity.reference.clone(),
                                date: activity.date,
                                amount: activity.amount,
                            })
                            .collect(),
                    }),
            };
            if !belongs(&id) && parent.is_none() && receipt.is_none() {
                if !order.is_pickup_hold() && pickups.is_empty()
                    && !used.contains(&id) && !issued_against_invoice.contains(&id) {
                    view.available.push(entry);
                }
                continue;
            }
            view.entries.push(entry);
            if !doc.grand_total.is_zero() && !accounts.contains_key(id.as_str()) {
                uncertain = true;
                view.gaps
                    .push(format!("Check the posting and currency of {id} in Books."));
                view.can_invoice = false;
                continue;
            }
            for activity in balances.activity.get(&id).into_iter().flatten() {
                let (kind, amount) = match activity.kind {
                    ReceivableAction::Payment => ("receipt", activity.amount),
                    ReceivableAction::Refund => ("refund", -activity.amount),
                    ReceivableAction::AppliedTo | ReceivableAction::Credit => continue,
                };
                view.entries.push(MarginEntry {
                    kind: kind.into(),
                    reference: activity.reference.clone(),
                    date: activity.date,
                    amount,
                    detail: id.clone(),
                    entry_id: None,
                    receivable: None,
                });
            }
            if credit {
                if issued_against_invoice.contains(&id) && parent.is_none() {
                    view.gaps.push(format!(
                        "Check {id}. It is applied to an invoice outside this order."
                    ));
                    continue;
                }
                view.credits -= doc.subtotal;
                if let Some(rma) = doc.rma_id {
                    credits.insert(rma, id.clone());
                }
                credits.insert(id.clone(), id);
            } else {
                view.invoiced += doc.subtotal;
                for (index, item) in doc.lines.into_iter().enumerate() {
                    let expected = delivery.and_then(|lines| lines.get(index));
                    if expected.is_none()
                        && (delivery.is_some()
                            || counts.get(item.part_id.as_str()).is_some_and(|n| *n > 1))
                    {
                        invoice_conflict = true;
                        continue;
                    }
                    let mut qty = item.quantity;
                    for (line, source) in view.lines.iter_mut().zip(&order.lines) {
                        if expected.is_some_and(|number| *number != source.line_no)
                            || source.item_id.as_str() != item.part_id
                            || qty <= Decimal::ZERO
                        {
                            continue;
                        }
                        let matched = qty.min(line.unbilled);
                        if matched > Decimal::ZERO
                            && let Some(billing) = &mut line.billing
                        {
                            billing.invoice_ids.insert(id.clone());
                        }
                        line.unbilled -= matched;
                        qty -= matched;
                    }
                    if !qty.is_zero() {
                        invoice_conflict = true;
                    }
                }
            }
        }
        if invoice_conflict || uncertain {
            for line in &mut view.lines {
                line.billing = None;
            }
        }
        if invoice_conflict {
            view.can_invoice = false;
            view.gaps.push("Check the linked invoices. The items or quantities cannot be matched to individual delivery lines.".into());
        }
        if !credits.is_empty() {
            for event in ["stock.rma_restocked", "stock.rma_scrapped", "stock.issued"] {
                for e in events(db, company, "stock", None, Some(event))? {
                    let Some((prefix, id)) = e.payload["reference"]
                        .as_str()
                        .and_then(|s| s.split_once(':'))
                    else {
                        continue;
                    };
                    let Some(credit) = credits.get(id) else {
                        continue;
                    };
                    if reversed.contains(&e.id) {
                        continue;
                    }
                    let kind = match (event, prefix) {
                        ("stock.rma_restocked", "RMA") => "restocked",
                        ("stock.rma_scrapped", "RMA-SCRAP") => "scrapped",
                        ("stock.issued", "RMA-REPL") => "replacement",
                        _ => continue,
                    };
                    check_permission(caller.actor, Permission::ReadAll, company, e.plant.as_ref())?;
                    let currency: Currency = decode(e.payload["currency"].clone())?;
                    if currency != order.currency {
                        view.gaps
                            .push(format!("Check the {currency} return against {credit}."));
                        continue;
                    }
                    let value: Decimal = decode(e.payload["total_value"].clone())?;
                    let amount = if kind == "restocked" { -value } else { value };
                    view.return_cost_change += amount;
                    view.entries.push(MarginEntry {
                        kind: kind.into(),
                        reference: credit.clone(),
                        date: decode(e.payload["posting_date"].clone())?,
                        amount,
                        detail: e.aggregate_id,
                        entry_id: None,
                        receivable: None,
                    });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
