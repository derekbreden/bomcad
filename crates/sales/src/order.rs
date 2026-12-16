//! Sales & Distribution (SD) document lifecycle:
//! `SalesQuote -> SalesOrder -> Multi-Plant Allocation -> Serialized Shipment (601 + COGS 5000) -> Canonical TaxInvoice`.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta, Utc};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, Actor, Authorizer, CompanyCode, CompliancePack, Currency, CustomerId, ErpError,
    ErpResult, EventEnvelope, EventFilter, EventId, EventStore, FxTable, InMemoryEventStore,
    InvoiceKind, LotId, Money, PartId, PartyTaxInfo, Permission, PlantId, Qty, SerialNo,
    StorageLocation, TaxInvoice, TaxInvoiceLine, Unit, WbsId, accounts,
};
use bomcad_finance::{FinanceEngine, SubledgerInvoicePosting};
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest, StockBucket};

use crate::atp::{AtpQuery, FulfillmentPath, GlobalAtpNetwork, PromiseResult, evaluate_atp_ctp};
use crate::master::{CustomerMaster, PriceList};

// ============================================================================
// Sales Quote
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteStatus {
    Draft,
    Configured,
    Converted,
    Expired,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteLineRequest {
    pub line_no: u32,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesQuoteLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub list_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub discount_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_total: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atp_promise: Option<PromiseResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesQuote {
    pub id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: CustomerId,
    pub price_list_id: String,
    pub currency: Currency,
    pub quote_date: NaiveDate,
    pub valid_until: NaiveDate,
    pub status: QuoteStatus,
    pub lines: Vec<SalesQuoteLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_so_id: Option<String>,
}

impl SalesQuote {
    /// Creates a priced [`SalesQuote`] using `price_list` + `customer` tiers/discounts, optionally
    /// running live multi-plant ATP/CTP checks for each line, and persists `quote.configured`.
    #[allow(clippy::too_many_arguments)]
    pub fn configure(
        id: impl Into<String>,
        customer: &CustomerMaster,
        price_list: &PriceList,
        quote_date: NaiveDate,
        valid_until: NaiveDate,
        requested_delivery_date: NaiveDate,
        line_requests: &[QuoteLineRequest],
        fx_table: Option<&FxTable>,
        atp_network: Option<&GlobalAtpNetwork>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<Self> {
        Authorizer::check(
            actor,
            Permission::ConfigureQuote,
            &customer.company,
            Some(&customer.default_plant),
        )?;
        let id = id.into();
        if id.trim().is_empty() {
            return Err(ErpError::Validation("quote id cannot be empty".into()));
        }
        if !customer.active {
            return Err(ErpError::Validation(format!(
                "customer '{}' is inactive",
                customer.id
            )));
        }
        if valid_until < quote_date {
            return Err(ErpError::Validation(
                "quote valid_until cannot precede quote_date".into(),
            ));
        }
        if line_requests.is_empty() {
            return Err(ErpError::Validation(format!(
                "quote '{id}' must contain at least one line"
            )));
        }

        let mut seen = BTreeMap::new();
        let mut lines = Vec::with_capacity(line_requests.len());
        let mut subtotal = Decimal::ZERO;

        for req in line_requests {
            if seen.insert(req.line_no, ()).is_some() {
                return Err(ErpError::Validation(format!(
                    "quote '{id}' duplicate line_no {}",
                    req.line_no
                )));
            }
            let priced = price_list.price_line(
                &req.part_id,
                req.quantity,
                customer,
                quote_date,
                fx_table,
            )?;
            let atp_promise = if let Some(net) = atp_network {
                Some(evaluate_atp_ctp(
                    net,
                    &AtpQuery {
                        request_id: format!("{id}-L{}", req.line_no),
                        part_id: req.part_id.clone(),
                        requesting_company: customer.company.clone(),
                        requesting_plant: customer.default_plant.clone(),
                        qty: req.quantity,
                        request_date: quote_date,
                        requested_delivery_date,
                        allow_split: true,
                        allow_ctp: true,
                    },
                )?)
            } else {
                None
            };
            subtotal += priced.line_total;
            lines.push(SalesQuoteLine {
                line_no: req.line_no,
                part_id: priced.part_id,
                description: priced.description,
                quantity: priced.quantity,
                unit: priced.unit,
                list_unit_price: priced.list_unit_price,
                discount_pct: priced.applied_discount_pct,
                net_unit_price: priced.net_unit_price,
                line_total: priced.line_total,
                commodity_code: priced.commodity_code,
                wbs_id: req.wbs_id.clone(),
                atp_promise,
            });
        }

        let quote = Self {
            id: id.clone(),
            company: customer.company.clone(),
            plant: customer.default_plant.clone(),
            customer_id: customer.id.clone(),
            price_list_id: price_list.id.clone(),
            currency: customer.currency,
            quote_date,
            valid_until,
            status: QuoteStatus::Configured,
            lines,
            subtotal: round_money(subtotal, customer.currency),
            created_by: actor.id.clone(),
            created_at: Utc::now(),
            converted_so_id: None,
        };

        let env = EventEnvelope::new(
            quote.company.clone(),
            Some(quote.plant.clone()),
            &actor.id,
            writer_id,
            "quote",
            &id,
            "quote.configured",
            serde_json::to_value(&quote)?,
        );
        store.append(&[env])?;
        Ok(quote)
    }
}

// ============================================================================
// Sales Order, Allocation, Serialized Shipment & TaxInvoice
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SalesOrderStatus {
    Created,
    Allocated,
    PartiallyShipped,
    Shipped,
    Invoiced,
    Closed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrderLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub allocated_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub shipped_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub list_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub discount_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_total: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_plant: Option<PlantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fulfillment_path: Option<FulfillmentPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promised_date: Option<NaiveDate>,
}

impl SalesOrderLine {
    pub fn open_to_ship(&self) -> Decimal {
        (self.ordered_qty - self.shipped_qty).max(Decimal::ZERO)
    }

    pub fn uninvoiced_shipped_qty(&self) -> Decimal {
        (self.shipped_qty - self.invoiced_qty).max(Decimal::ZERO)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentLineInput {
    pub so_line_no: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub storage_location: StorageLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    /// Exact serialized unit IDs being shipped (when non-empty, len must equal `quantity`).
    #[serde(default)]
    pub serial_nos: Vec<SerialNo>,
    /// Defaults to `StockBucket::Unrestricted` (or `ProjectQStock(wbs_id)` for ETO deliveries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_bucket: Option<StockBucket>,
    #[serde(default)]
    pub consume_reservation: bool,
}

impl ShipmentLineInput {
    pub fn with_storage_location(mut self, storage_location: StorageLocation) -> Self {
        self.storage_location = storage_location;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentRequest {
    pub shipment_id: String,
    pub ship_date: NaiveDate,
    /// Optional fulfilling plant override (defaults to `order.plant`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_from_plant: Option<PlantId>,
    pub carrier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_no: Option<String>,
    pub lines: Vec<ShipmentLineInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentLine {
    pub so_line_no: u32,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity_shipped: Decimal,
    pub unit: Unit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_location: Option<StorageLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub serial_nos: Vec<SerialNo>,
    pub cogs_value: Money,
    pub stock_event_ids: Vec<EventId>,
    pub journal_entry_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shipment {
    pub shipment_id: String,
    pub sales_order_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: CustomerId,
    pub ship_date: NaiveDate,
    pub carrier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_no: Option<String>,
    pub total_cogs: Money,
    pub shipped_by: String,
    pub lines: Vec<ShipmentLine>,
}

/// Command parameters for invoicing a [`SalesOrder`] into a canonical [`TaxInvoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesInvoiceRequest {
    pub invoice_id: String,
    pub series: String,
    pub folio: String,
    pub invoice_date: NaiveDate,
    pub seller: PartyTaxInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_category: Option<String>,
    /// Optional fallback tax rate when no [`CompliancePack`] is supplied.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub fallback_tax_rate: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_rate_to_functional: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_code: Option<String>,
    /// Optional override revenue account (defaults to `4000` Product, `4100` ETO WBS, or `4050` Intercompany).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<AccountCode>,
    /// When `true`, invoices only shipped-but-uninvoiced quantities; when `false`, allows invoicing
    /// full ordered quantities (e.g. pre-shipment billing).
    pub shipped_only: bool,
}

/// Result of [`invoice_sales_order`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalesInvoiceOutcome {
    pub invoice: TaxInvoice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ar_posting: Option<SubledgerInvoicePosting>,
    pub so_event: EventEnvelope,
}

/// Complete SAP SD Sales Order aggregate with deterministic `EventStore` replay (`so.*`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrder {
    pub id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: CustomerId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    pub order_date: NaiveDate,
    pub requested_delivery_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promised_delivery_date: Option<NaiveDate>,
    pub status: SalesOrderStatus,
    pub lines: Vec<SalesOrderLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    pub shipments: Vec<Shipment>,
    pub invoice_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<CompanyCode>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SoAllocatedPayload {
    promises: Vec<(u32, PromiseResult)>,
    promised_delivery_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SoShippedPayload {
    shipment: Shipment,
    new_status: SalesOrderStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SoInvoicedPayload {
    invoice_id: String,
    line_invoiced_qtys: Vec<(u32, Decimal)>,
    grand_total: Money,
    new_status: SalesOrderStatus,
}

/// Event payload for `so.lines_synced` when order lines are updated in master records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoLinesSyncedPayload {
    pub lines: Vec<SalesOrderLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SalesOrderStatus>,
}

impl SalesOrder {
    /// Converts an active, non-expired [`SalesQuote`] into a confirmed [`SalesOrder`] (`so.created`).
    #[allow(clippy::too_many_arguments)]
    pub fn from_quote(
        so_id: impl Into<String>,
        quote: &mut SalesQuote,
        customer_po: Option<String>,
        functional_currency: Currency,
        fx_rate_to_functional: Decimal,
        order_date: NaiveDate,
        requested_delivery_date: NaiveDate,
        partner_company: Option<CompanyCode>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<Self> {
        if quote.status != QuoteStatus::Configured {
            return Err(ErpError::Validation(format!(
                "quote '{}' cannot be converted from status {:?}",
                quote.id, quote.status
            )));
        }
        if order_date > quote.valid_until {
            return Err(ErpError::Validation(format!(
                "quote '{}' expired on {} (order_date {})",
                quote.id, quote.valid_until, order_date
            )));
        }

        let lines: Vec<SalesOrderLine> = quote
            .lines
            .iter()
            .map(|ql| SalesOrderLine {
                line_no: ql.line_no,
                part_id: ql.part_id.clone(),
                description: ql.description.clone(),
                ordered_qty: ql.quantity,
                allocated_qty: Decimal::ZERO,
                shipped_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: ql.unit,
                list_unit_price: ql.list_unit_price,
                discount_pct: ql.discount_pct,
                net_unit_price: ql.net_unit_price,
                line_total: ql.line_total,
                commodity_code: ql.commodity_code.clone(),
                wbs_id: ql.wbs_id.clone(),
                source_plant: ql.atp_promise.as_ref().map(|p| p.source_plant.clone()),
                fulfillment_path: ql.atp_promise.as_ref().map(|p| p.fulfillment_path),
                promised_date: ql.atp_promise.as_ref().and_then(|p| p.promised_date),
            })
            .collect();

        let so = Self::create(
            so_id,
            quote.company.clone(),
            quote.plant.clone(),
            quote.customer_id.clone(),
            Some(quote.id.clone()),
            customer_po,
            quote.currency,
            functional_currency,
            fx_rate_to_functional,
            order_date,
            requested_delivery_date,
            lines,
            partner_company,
            actor,
            store,
            writer_id,
        )?;
        quote.status = QuoteStatus::Converted;
        quote.converted_so_id = Some(so.id.clone());
        Ok(so)
    }

    /// Creates a new [`SalesOrder`] directly and persists `so.created` to `EventStore`.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        id: impl Into<String>,
        company: CompanyCode,
        plant: PlantId,
        customer_id: CustomerId,
        quote_id: Option<String>,
        customer_po: Option<String>,
        currency: Currency,
        functional_currency: Currency,
        fx_rate_to_functional: Decimal,
        order_date: NaiveDate,
        requested_delivery_date: NaiveDate,
        lines: Vec<SalesOrderLine>,
        partner_company: Option<CompanyCode>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<Self> {
        Authorizer::check(actor, Permission::WriteDraft, &company, Some(&plant))?;
        let id = id.into();
        if id.trim().is_empty() {
            return Err(ErpError::Validation("sales order id cannot be empty".into()));
        }
        let existing_orders = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("so".to_string()),
            aggregate_id: Some(id.clone()),
            event_type: Some("so.created".to_string()),
            ..Default::default()
        })?;
        if !existing_orders.is_empty() {
            return Err(ErpError::Validation(format!(
                "duplicate sales order id '{id}' for company '{company}'"
            )));
        }
        if fx_rate_to_functional <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "fx_rate_to_functional must be positive".into(),
            ));
        }
        if currency == functional_currency && fx_rate_to_functional != Decimal::ONE {
            return Err(ErpError::Validation(
                "fx_rate_to_functional must be 1 when order currency equals functional currency"
                    .into(),
            ));
        }
        if lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "sales order '{id}' must contain at least one line"
            )));
        }

        let mut seen = BTreeMap::new();
        let mut subtotal = Decimal::ZERO;
        for l in &lines {
            if l.ordered_qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "SO '{id}' line {} ordered_qty must be positive",
                    l.line_no
                )));
            }
            if l.net_unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "SO '{id}' line {} net_unit_price cannot be negative",
                    l.line_no
                )));
            }
            if l.line_total < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "SO '{id}' line {} line_total cannot be negative",
                    l.line_no
                )));
            }
            if seen.insert(l.line_no, ()).is_some() {
                return Err(ErpError::Validation(format!(
                    "SO '{id}' duplicate line_no {}",
                    l.line_no
                )));
            }
            subtotal = subtotal.checked_add(l.line_total).ok_or_else(|| {
                ErpError::Validation(format!(
                    "SO '{id}' subtotal numeric overflow at line {}",
                    l.line_no
                ))
            })?;
        }

        let promised_delivery_date = lines.iter().filter_map(|l| l.promised_date).max();
        let so = Self {
            id: id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            customer_id,
            quote_id,
            customer_po,
            currency,
            functional_currency,
            fx_rate_to_functional,
            order_date,
            requested_delivery_date,
            promised_delivery_date,
            status: SalesOrderStatus::Created,
            lines,
            subtotal: round_money(subtotal, currency),
            shipments: Vec::new(),
            invoice_ids: Vec::new(),
            partner_company,
            created_by: actor.id.clone(),
            created_at: Utc::now(),
        };

        let env = EventEnvelope::new(
            company,
            Some(plant),
            &actor.id,
            writer_id,
            "so",
            &id,
            "so.created",
            serde_json::to_value(&so)?,
        );
        store.append(&[env])?;
        Ok(so)
    }

    /// Synchronizes order lines into the event-sourced aggregate and appends `so.lines_synced`.
    /// Existing `shipped_qty` and `invoiced_qty` values on matching lines are preserved;
    /// allocation metadata is preserved when `part_id` is unchanged and reset when swapped.
    pub fn sync_lines(
        &mut self,
        synced_lines: Vec<SalesOrderLine>,
        new_status: Option<SalesOrderStatus>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<()> {
        Authorizer::check(actor, Permission::WriteDraft, &self.company, Some(&self.plant))?;
        if synced_lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "sales order '{}' must contain at least one line",
                self.id
            )));
        }

        let mut seen = BTreeMap::new();
        let mut subtotal = Decimal::ZERO;
        for l in &synced_lines {
            if l.ordered_qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "SO '{}' line {} ordered_qty must be positive",
                    self.id, l.line_no
                )));
            }
            if l.net_unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "SO '{}' line {} net_unit_price cannot be negative",
                    self.id, l.line_no
                )));
            }
            if l.line_total < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "SO '{}' line {} line_total cannot be negative",
                    self.id, l.line_no
                )));
            }
            if seen.insert(l.line_no, ()).is_some() {
                return Err(ErpError::Validation(format!(
                    "SO '{}' duplicate line_no {}",
                    self.id, l.line_no
                )));
            }
            if let Some(existing) = self.lines.iter().find(|cur| cur.line_no == l.line_no)
                && l.ordered_qty < existing.shipped_qty
            {
                return Err(ErpError::Validation(format!(
                    "SO '{}' line {} ordered_qty ({}) cannot be less than shipped_qty ({})",
                    self.id, l.line_no, l.ordered_qty, existing.shipped_qty
                )));
            }
            subtotal = subtotal.checked_add(l.line_total).ok_or_else(|| {
                ErpError::Validation(format!(
                    "SO '{}' subtotal numeric overflow at line {}",
                    self.id, l.line_no
                ))
            })?;
        }
        for existing in &self.lines {
            if existing.shipped_qty > Decimal::ZERO && !seen.contains_key(&existing.line_no) {
                return Err(ErpError::Validation(format!(
                    "SO '{}' line {} cannot be removed after {} units have shipped",
                    self.id, existing.line_no, existing.shipped_qty
                )));
            }
        }

        let (next_lines, next_status, next_promised) =
            self.compute_lines_sync(synced_lines, new_status);
        let next_subtotal = round_money(subtotal, self.currency);

        let payload = SoLinesSyncedPayload {
            lines: next_lines.clone(),
            status: new_status,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "so",
            &self.id,
            "so.lines_synced",
            serde_json::to_value(&payload)?,
        );
        store.append(&[env])?;

        self.lines = next_lines;
        self.subtotal = next_subtotal;
        self.promised_delivery_date = next_promised;
        self.status = next_status;
        Ok(())
    }

    fn compute_lines_sync(
        &self,
        synced_lines: Vec<SalesOrderLine>,
        new_status: Option<SalesOrderStatus>,
    ) -> (Vec<SalesOrderLine>, SalesOrderStatus, Option<NaiveDate>) {
        let mut next_lines = Vec::with_capacity(synced_lines.len());
        for mut incoming in synced_lines {
            if let Some(existing) = self.lines.iter().find(|cur| cur.line_no == incoming.line_no) {
                incoming.shipped_qty = existing.shipped_qty;
                incoming.invoiced_qty = existing.invoiced_qty;
                if incoming.part_id == existing.part_id {
                    incoming.allocated_qty = existing.allocated_qty.min(incoming.ordered_qty);
                    if incoming.fulfillment_path.is_none() {
                        incoming.fulfillment_path = existing.fulfillment_path;
                    }
                    if incoming.commodity_code.is_none() {
                        incoming.commodity_code = existing.commodity_code.clone();
                    }
                } else {
                    incoming.allocated_qty = Decimal::ZERO;
                    incoming.fulfillment_path = None;
                }
                if incoming.source_plant.is_none() {
                    incoming.source_plant = existing.source_plant.clone();
                }
            }
            next_lines.push(incoming);
        }

        let next_status = if let Some(status) = new_status {
            status
        } else if self.status == SalesOrderStatus::PartiallyShipped
            && !next_lines.is_empty()
            && next_lines.iter().all(|l| l.open_to_ship().is_zero())
        {
            let all_invoiced = next_lines.iter().all(|l| l.invoiced_qty >= l.ordered_qty);
            if all_invoiced {
                SalesOrderStatus::Invoiced
            } else {
                SalesOrderStatus::Shipped
            }
        } else {
            self.status
        };

        let next_promised = next_lines.iter().filter_map(|l| l.promised_date).max();
        (next_lines, next_status, next_promised)
    }

    /// Reconstructs a [`SalesOrder`] deterministically from `so.*` events in `EventStore` for `company`.
    pub fn replay_from_store_for_company(
        store: &dyn EventStore,
        company: &CompanyCode,
        so_id: &str,
    ) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("so".to_string()),
            aggregate_id: Some(so_id.to_string()),
            ..Default::default()
        })?;
        Self::replay_events(events, so_id)
    }

    /// Reconstructs a [`SalesOrder`] deterministically from `so.*` events in `EventStore`.
    pub fn replay_from_store(store: &dyn EventStore, so_id: &str) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            aggregate_type: Some("so".to_string()),
            aggregate_id: Some(so_id.to_string()),
            ..Default::default()
        })?;
        let companies: std::collections::BTreeSet<CompanyCode> =
            events.iter().map(|e| e.company.clone()).collect();
        if companies.len() > 1 {
            let names: Vec<String> = companies.into_iter().map(|c| c.to_string()).collect();
            return Err(ErpError::Validation(format!(
                "ambiguous SO '{so_id}' exists in multiple companies ({}); call replay_from_store_for_company",
                names.join(", ")
            )));
        }
        Self::replay_events(events, so_id)
    }

    fn replay_events(events: Vec<EventEnvelope>, so_id: &str) -> ErpResult<Self> {
        let mut so_opt: Option<Self> = None;
        let mut allocated_plants: std::collections::BTreeSet<PlantId> =
            std::collections::BTreeSet::new();
        for ev in events {
            match ev.event_type.as_str() {
                "so.created" => {
                    if so_opt.is_some() {
                        continue;
                    }
                    let Ok(created) = serde_json::from_value::<Self>(ev.payload) else {
                        continue;
                    };
                    if created.id != ev.aggregate_id
                        || created.company != ev.company
                        || ev.plant.as_ref() != Some(&created.plant)
                    {
                        continue;
                    }
                    for l in &created.lines {
                        if let Some(ref sp) = l.source_plant {
                            allocated_plants.insert(sp.clone());
                        }
                    }
                    so_opt = Some(created);
                }
                "so.allocated" => {
                    let Ok(p) = serde_json::from_value::<SoAllocatedPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(so) = so_opt.as_mut() {
                        if ev.company != so.company || ev.plant.as_ref() != Some(&so.plant) {
                            continue;
                        }
                        for (line_no, pr) in p.promises {
                            allocated_plants.insert(pr.source_plant.clone());
                            for leg in &pr.legs {
                                allocated_plants.insert(leg.source_plant.clone());
                            }
                            if let Some(l) = so.lines.iter_mut().find(|l| l.line_no == line_no) {
                                l.allocated_qty = pr.promised_qty;
                                l.source_plant = Some(pr.source_plant);
                                l.fulfillment_path = Some(pr.fulfillment_path);
                                l.promised_date = pr.promised_date;
                            }
                        }
                        so.promised_delivery_date = p.promised_delivery_date;
                        if so.status == SalesOrderStatus::Created {
                            so.status = SalesOrderStatus::Allocated;
                        }
                    }
                }
                "so.shipped" => {
                    let Ok(p) = serde_json::from_value::<SoShippedPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(so) = so_opt.as_mut() {
                        let is_order_plant_envelope = ev.plant.as_ref() == Some(&so.plant);
                        let is_legacy_allocated_envelope = ev.plant.as_ref()
                            == Some(&p.shipment.plant)
                            && (so
                                .lines
                                .iter()
                                .any(|l| l.source_plant.as_ref() == Some(&p.shipment.plant))
                                || allocated_plants.contains(&p.shipment.plant));
                        if ev.company != so.company
                            || ev.aggregate_id != so.id
                            || p.shipment.company != so.company
                            || p.shipment.sales_order_id != so.id
                            || !(is_order_plant_envelope || is_legacy_allocated_envelope)
                        {
                            continue;
                        }
                        if so
                            .shipments
                            .iter()
                            .any(|s| s.shipment_id == p.shipment.shipment_id)
                        {
                            continue;
                        }
                        for sl in &p.shipment.lines {
                            if let Some(l) = so.lines.iter_mut().find(|l| l.line_no == sl.so_line_no)
                            {
                                l.shipped_qty += sl.quantity_shipped;
                            }
                        }
                        so.status = p.new_status;
                        so.shipments.push(p.shipment);
                    }
                }
                "so.invoiced" => {
                    let Ok(p) = serde_json::from_value::<SoInvoicedPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(so) = so_opt.as_mut() {
                        if ev.company != so.company || ev.plant.as_ref() != Some(&so.plant) {
                            continue;
                        }
                        for (line_no, qty) in p.line_invoiced_qtys {
                            if let Some(l) = so.lines.iter_mut().find(|l| l.line_no == line_no) {
                                l.invoiced_qty += qty;
                            }
                        }
                        so.invoice_ids.push(p.invoice_id);
                        so.status = p.new_status;
                    }
                }
                "so.lines_synced" => {
                    let Ok(p) = serde_json::from_value::<SoLinesSyncedPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(so) = so_opt.as_mut() {
                        if ev.company != so.company
                            || ev.aggregate_id != so.id
                            || ev.plant.as_ref() != Some(&so.plant)
                        {
                            continue;
                        }
                        if p.lines.is_empty() {
                            continue;
                        }
                        let (next_lines, next_status, next_promised) =
                            so.compute_lines_sync(p.lines, p.status);
                        let subtotal = next_lines
                            .iter()
                            .fold(Decimal::ZERO, |acc, l| acc + l.line_total);
                        for l in &next_lines {
                            if let Some(ref sp) = l.source_plant {
                                allocated_plants.insert(sp.clone());
                            }
                        }
                        so.lines = next_lines;
                        so.subtotal = round_money(subtotal, so.currency);
                        so.promised_delivery_date = next_promised;
                        so.status = next_status;
                    }
                }
                "so.cancelled" | "so.rescheduled" => {
                    let Some(so) = so_opt.as_mut() else { continue };
                    if ev.company != so.company || ev.aggregate_id != so.id || ev.plant.as_ref() != Some(&so.plant) {
                        continue;
                    }
                    if ev.event_type == "so.cancelled" {
                        so.status = SalesOrderStatus::Cancelled;
                    } else {
                        let d = |k: &str| NaiveDate::parse_from_str(ev.payload.get(k)?.as_str()?.trim(), "%Y-%m-%d").ok();
                        if let Some(req) = ["requested_delivery_date", "new_requested_date", "requested_date", "new_date", "target_date", "due_date"].into_iter().find_map(&d) {
                            so.requested_delivery_date = req;
                        }
                        if let Some(prom) = ["promised_delivery_date", "promised_date"].into_iter().find_map(&d) {
                            so.promised_delivery_date = Some(prom);
                        }
                    }
                }
                _ => {}
            }
        }
        so_opt.ok_or_else(|| ErpError::NotFound(format!("sales order '{so_id}' not found")))
    }
}

/// Runs Multi-Plant ATP & CTP across every line of `order`, records the promised source plant,
/// fulfillment path, and promised date on each line, and emits `so.allocated` to `EventStore`.
#[allow(clippy::too_many_arguments)]
pub fn allocate_sales_order(
    order: &mut SalesOrder,
    network: &GlobalAtpNetwork,
    as_of: NaiveDate,
    allow_split: bool,
    allow_ctp: bool,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<Vec<(u32, PromiseResult)>> {
    Authorizer::check(
        actor,
        Permission::WriteDraft,
        &order.company,
        Some(&order.plant),
    )?;
    if matches!(
        order.status,
        SalesOrderStatus::Cancelled | SalesOrderStatus::Closed
    ) {
        return Err(ErpError::Validation(format!(
            "cannot allocate sales order '{}' in status {:?}",
            order.id, order.status
        )));
    }

    let mut promises = Vec::with_capacity(order.lines.len());
    for line in &order.lines {
        let open = line.open_to_ship();
        if open <= Decimal::ZERO {
            continue;
        }
        let promise = evaluate_atp_ctp(
            network,
            &AtpQuery {
                request_id: format!("{}-L{}", order.id, line.line_no),
                part_id: line.part_id.clone(),
                requesting_company: order.company.clone(),
                requesting_plant: order.plant.clone(),
                qty: open,
                request_date: as_of,
                requested_delivery_date: order.requested_delivery_date,
                allow_split,
                allow_ctp,
            },
        )?;
        promises.push((line.line_no, promise));
    }

    let all_promised = promises.iter().all(|(_, p)| p.promised_date.is_some());
    let promised_delivery_date = if all_promised {
        promises.iter().filter_map(|(_, p)| p.promised_date).max()
    } else {
        None
    };

    let payload = SoAllocatedPayload {
        promises: promises.clone(),
        promised_delivery_date,
    };
    let env = EventEnvelope::new(
        order.company.clone(),
        Some(order.plant.clone()),
        &actor.id,
        writer_id,
        "so",
        &order.id,
        "so.allocated",
        serde_json::to_value(&payload)?,
    );
    store.append(&[env])?;

    for (line_no, pr) in &promises {
        if let Some(l) = order.lines.iter_mut().find(|l| l.line_no == *line_no) {
            l.allocated_qty = pr.promised_qty;
            l.source_plant = Some(pr.source_plant.clone());
            l.fulfillment_path = Some(pr.fulfillment_path);
            l.promised_date = pr.promised_date;
        }
    }
    order.promised_delivery_date = promised_delivery_date;
    if order.status == SalesOrderStatus::Created {
        order.status = SalesOrderStatus::Allocated;
    }

    Ok(promises)
}

/// Posts a serialized (or non-serialized) customer shipment for `order`:
/// 1. Validates open quantities and serial-number counts.
/// 2. Posts MATDOC `SalesDelivery` (SAP `601`) + balanced `DR COGS (5000) / CR Inventory`
///    (or `5050` for intercompany) via [`LedgerService::post_movement`].
/// 3. Records [`Shipment`] on the order and emits `so.shipped` to `EventStore`.
pub fn ship_sales_order(
    order: &mut SalesOrder,
    req: ShipmentRequest,
    policy: &LedgerPolicy,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<Shipment> {
    let ship_plant = req
        .ship_from_plant
        .clone()
        .unwrap_or_else(|| order.plant.clone());
    Authorizer::check(actor, Permission::PostStock, &order.company, Some(&ship_plant))?;

    if matches!(
        order.status,
        SalesOrderStatus::Cancelled | SalesOrderStatus::Closed
    ) || (order.status == SalesOrderStatus::Invoiced
        && order.lines.iter().all(|l| l.open_to_ship().is_zero()))
    {
        return Err(ErpError::Validation(format!(
            "sales order '{}' cannot ship in status {:?}",
            order.id, order.status
        )));
    }
    if req.shipment_id.trim().is_empty() {
        return Err(ErpError::Validation("shipment_id cannot be empty".into()));
    }
    if order
        .shipments
        .iter()
        .any(|s| s.shipment_id == req.shipment_id)
    {
        return Err(ErpError::Validation(format!(
            "duplicate shipment_id '{}' on SO '{}'",
            req.shipment_id, order.id
        )));
    }
    if req.lines.is_empty() {
        return Err(ErpError::Validation(
            "shipment must contain at least one line".into(),
        ));
    }

    // Validate all requested shipment lines before posting any stock movement.
    let mut pending_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
    for inp in &req.lines {
        if inp.quantity <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "shipment '{}' line {} qty must be positive",
                req.shipment_id, inp.so_line_no
            )));
        }
        if inp.storage_location.as_str().trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "shipment '{}' line {} storage_location cannot be empty",
                req.shipment_id, inp.so_line_no
            )));
        }
        let so_line = order
            .lines
            .iter()
            .find(|l| l.line_no == inp.so_line_no)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "SO '{}' line {} not found",
                    order.id, inp.so_line_no
                ))
            })?;
        if !inp.serial_nos.is_empty()
            && Decimal::from(inp.serial_nos.len() as u64) != inp.quantity
        {
            return Err(ErpError::Validation(format!(
                "shipment '{}' line {} serial_nos count ({}) must equal quantity ({})",
                req.shipment_id,
                inp.so_line_no,
                inp.serial_nos.len(),
                inp.quantity
            )));
        }
        let acc = pending_by_line
            .entry(inp.so_line_no)
            .or_insert(Decimal::ZERO);
        *acc += inp.quantity;
        if *acc > so_line.open_to_ship() {
            return Err(ErpError::Validation(format!(
                "shipment '{}' line {} qty ({}) exceeds open unshipped qty ({})",
                req.shipment_id,
                inp.so_line_no,
                acc,
                so_line.open_to_ship()
            )));
        }
    }

    // Execute all stock movements against an isolated company snapshot first so any failure on a
    // later line or missing/duplicate serial aborts cleanly with zero leaked stock/COGS movements;
    // then commit every stock event, journal event, and `so.shipped` in one atomic batch.
    let company_snapshot = store.query(&EventFilter {
        company: Some(order.company.clone()),
        ..Default::default()
    })?;
    let sandbox = InMemoryEventStore::new();
    sandbox.append(&company_snapshot)?;
    let mut staged_events: Vec<EventEnvelope> = Vec::new();

    let func_ccy = policy.functional_currency(&order.company);
    let mut ship_lines = Vec::with_capacity(req.lines.len());
    let mut total_cogs = Money::zero(func_ccy);

    for inp in &req.lines {
        let so_line = order
            .lines
            .iter()
            .find(|l| l.line_no == inp.so_line_no)
            .expect("validated above")
            .clone();

        let bucket = inp.source_bucket.clone().unwrap_or_else(|| {
            match &so_line.wbs_id {
                Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
                None => StockBucket::Unrestricted,
            }
        });

        let mut line_cogs = Money::zero(func_ccy);
        let mut stock_event_ids = Vec::new();
        let mut journal_entry_ids = Vec::new();

        let non_stock = policy.part_config_for(&order.company, &so_line.part_id).non_stock;
        if non_stock {
            if inp.lot_id.is_some() || !inp.serial_nos.is_empty() || inp.consume_reservation {
                return Err(ErpError::Validation(format!(
                    "Line {} has no stock to reserve or track by lot or serial number.",
                    so_line.line_no
                )));
            }
        } else if inp.serial_nos.is_empty() {
            let mut mov = MovementRequest::sales_delivery(
                order.company.clone(),
                ship_plant.clone(),
                inp.storage_location.clone(),
                so_line.part_id.clone(),
                Qty::new(inp.quantity, so_line.unit),
                req.ship_date,
                format!("{}:{}", order.id, req.shipment_id),
            )
            .with_bucket(bucket)
            .with_consume_reservation(inp.consume_reservation);
            if let Some(lot) = inp.lot_id.clone() {
                mov = mov.with_lot(lot);
            }
            if let Some(wbs) = so_line.wbs_id.clone() {
                mov = mov.with_wbs(wbs);
            }
            if let Some(partner) = order.partner_company.clone() {
                mov = mov.with_partner_company(partner);
            }
            let res = LedgerService::post_movement(&sandbox, actor, policy, mov)?;
            for mut ev in res.stock_events {
                ev.seq = None;
                staged_events.push(ev);
            }
            for mut ev in res.journal_events {
                ev.seq = None;
                staged_events.push(ev);
            }
            line_cogs = line_cogs.checked_add(res.total_value)?;
            stock_event_ids.push(res.stock_event_id);
            if let Some(je) = res.journal_entry {
                journal_entry_ids.push(je.id);
            }
        } else {
            // Post one serialized SAP 601 delivery per SerialNo so lot/serial genealogy tracks every unit.
            for sn in &inp.serial_nos {
                let mut mov = MovementRequest::sales_delivery(
                    order.company.clone(),
                    ship_plant.clone(),
                    inp.storage_location.clone(),
                    so_line.part_id.clone(),
                    Qty::new(Decimal::ONE, so_line.unit),
                    req.ship_date,
                    format!("{}:{}:{}", order.id, req.shipment_id, sn),
                )
                .with_bucket(bucket.clone())
                .with_serial(sn.clone())
                .with_consume_reservation(inp.consume_reservation);
                if let Some(lot) = inp.lot_id.clone() {
                    mov = mov.with_lot(lot);
                }
                if let Some(wbs) = so_line.wbs_id.clone() {
                    mov = mov.with_wbs(wbs);
                }
                if let Some(partner) = order.partner_company.clone() {
                    mov = mov.with_partner_company(partner);
                }
                let res = LedgerService::post_movement(&sandbox, actor, policy, mov)?;
                for mut ev in res.stock_events {
                    ev.seq = None;
                    staged_events.push(ev);
                }
                for mut ev in res.journal_events {
                    ev.seq = None;
                    staged_events.push(ev);
                }
                line_cogs = line_cogs.checked_add(res.total_value)?;
                stock_event_ids.push(res.stock_event_id);
                if let Some(je) = res.journal_entry {
                    journal_entry_ids.push(je.id);
                }
            }
        }

        total_cogs = total_cogs.checked_add(line_cogs)?;
        ship_lines.push(ShipmentLine {
            so_line_no: so_line.line_no,
            part_id: so_line.part_id,
            quantity_shipped: inp.quantity,
            unit: so_line.unit,
            storage_location: (!non_stock).then(|| inp.storage_location.clone()),
            lot_id: inp.lot_id.clone(),
            serial_nos: inp.serial_nos.clone(),
            cogs_value: line_cogs.rounded(),
            stock_event_ids,
            journal_entry_ids,
        });
    }

    let mut next_lines = order.lines.clone();
    for (line_no, qty) in &pending_by_line {
        if let Some(l) = next_lines.iter_mut().find(|l| l.line_no == *line_no) {
            l.shipped_qty += *qty;
        }
    }
    let all_shipped = next_lines.iter().all(|l| l.open_to_ship().is_zero());
    let all_invoiced = next_lines
        .iter()
        .all(|l| l.invoiced_qty >= l.ordered_qty);
    let new_status = if all_shipped && all_invoiced {
        SalesOrderStatus::Invoiced
    } else if all_shipped {
        SalesOrderStatus::Shipped
    } else {
        SalesOrderStatus::PartiallyShipped
    };

    let shipment = Shipment {
        shipment_id: req.shipment_id,
        sales_order_id: order.id.clone(),
        company: order.company.clone(),
        plant: ship_plant.clone(),
        customer_id: order.customer_id.clone(),
        ship_date: req.ship_date,
        carrier: req.carrier,
        tracking_no: req.tracking_no,
        total_cogs: total_cogs.rounded(),
        shipped_by: actor.id.clone(),
        lines: ship_lines,
    };

    let payload = SoShippedPayload {
        shipment: shipment.clone(),
        new_status,
    };
    let env = EventEnvelope::new(
        order.company.clone(),
        Some(order.plant.clone()),
        &actor.id,
        writer_id,
        "so",
        &order.id,
        "so.shipped",
        serde_json::to_value(&payload)?,
    );
    staged_events.push(env);
    store.append(&staged_events)?;

    order.lines = next_lines;
    order.status = new_status;
    order.shipments.push(shipment.clone());

    Ok(shipment)
}

/// Builds a canonical [`TaxInvoice`] from a [`SalesOrder`] (ready for `bomcad-compliance` US/DE/MX
/// tax calculation & e-invoicing), optionally runs `compliance_pack`, optionally posts AR + Revenue
/// to [`FinanceEngine`], and emits `so.invoiced` to `EventStore`.
#[allow(clippy::too_many_arguments)]
pub fn invoice_sales_order(
    order: &mut SalesOrder,
    customer: &CustomerMaster,
    req: SalesInvoiceRequest,
    compliance_pack: Option<&dyn CompliancePack>,
    finance: Option<&FinanceEngine>,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<SalesInvoiceOutcome> {
    Authorizer::check(actor, Permission::PostInvoice, &order.company, None)?;
    if req.invoice_id.trim().is_empty() {
        return Err(ErpError::Validation("invoice_id cannot be empty".into()));
    }
    if matches!(order.status, SalesOrderStatus::Cancelled) {
        return Err(ErpError::Validation(format!(
            "cannot invoice cancelled sales order '{}'",
            order.id
        )));
    }
    if matches!(order.status, SalesOrderStatus::Closed)
        && order
            .lines
            .iter()
            .all(|l| (l.ordered_qty - l.invoiced_qty) <= Decimal::ZERO)
    {
        return Err(ErpError::Validation(format!(
            "cannot invoice closed sales order '{}' with no billable quantities",
            order.id
        )));
    }
    if order.invoice_ids.iter().any(|id| id == &req.invoice_id) {
        return Err(ErpError::Validation(format!(
            "duplicate invoice_id '{}' on sales order '{}'",
            req.invoice_id, order.id
        )));
    }
    if order.customer_id != customer.id {
        return Err(ErpError::Validation(format!(
            "customer '{}' does not match SO '{}' customer '{}'",
            customer.id, order.id, order.customer_id
        )));
    }
    if req.fallback_tax_rate < Decimal::ZERO {
        return Err(ErpError::Validation(
            "fallback_tax_rate cannot be negative".into(),
        ));
    }

    let fx_rate = req
        .fx_rate_to_functional
        .unwrap_or(order.fx_rate_to_functional);
    if fx_rate <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "fx_rate_to_functional must be positive".into(),
        ));
    }
    if order.currency == order.functional_currency && fx_rate != Decimal::ONE {
        return Err(ErpError::Validation(format!(
            "fx_rate_to_functional must be 1 when invoice currency equals functional currency ({})",
            order.functional_currency
        )));
    }

    let mut inv_lines = Vec::new();
    let mut line_invoiced_qtys = Vec::new();
    let mut subtotal = Decimal::ZERO;
    let mut tax_total = Decimal::ZERO;
    let default_tax_cat = req
        .tax_category
        .clone()
        .unwrap_or_else(|| "S".to_string());

    for l in &order.lines {
        let billable = if req.shipped_only {
            l.uninvoiced_shipped_qty()
        } else {
            (l.ordered_qty - l.invoiced_qty).max(Decimal::ZERO)
        };
        if billable <= Decimal::ZERO {
            continue;
        }
        let line_sub = round_money(billable * l.net_unit_price, order.currency);
        let line_tax = if compliance_pack.is_some() {
            Decimal::ZERO
        } else {
            round_money(line_sub * req.fallback_tax_rate, order.currency)
        };
        let line_rate = if compliance_pack.is_some() {
            Decimal::ZERO
        } else {
            req.fallback_tax_rate
        };

        subtotal += line_sub;
        tax_total += line_tax;
        line_invoiced_qtys.push((l.line_no, billable));
        inv_lines.push(TaxInvoiceLine {
            line_no: l.line_no,
            part_id: l.part_id.clone(),
            description: l.description.clone(),
            quantity: billable,
            unit: l.unit,
            unit_price: l.net_unit_price,
            line_total: line_sub,
            commodity_code: l.commodity_code.clone(),
            tax_category: default_tax_cat.clone(),
            tax_rate: line_rate,
            tax_amount: line_tax,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        });
    }

    if inv_lines.is_empty() {
        return Err(ErpError::Validation(format!(
            "sales order '{}' has no uninvoiced {} quantities to bill",
            order.id,
            if req.shipped_only { "shipped" } else { "ordered" }
        )));
    }

    let issue_dt = req
        .invoice_date
        .and_time(NaiveTime::from_hms_opt(12, 0, 0).expect("valid noon"))
        .and_utc();
    if customer.payment_days < 0 || customer.payment_days > 36_500 {
        return Err(ErpError::Validation(format!(
            "customer '{}' payment_days ({}) must be in [0, 36500]",
            customer.id, customer.payment_days
        )));
    }
    let payment_delta = TimeDelta::try_days(customer.payment_days).ok_or_else(|| {
        ErpError::Validation(format!(
            "customer '{}' payment_days ({}) out of valid date range",
            customer.id, customer.payment_days
        ))
    })?;
    let due_date = req.invoice_date.checked_add_signed(payment_delta).ok_or_else(|| {
        ErpError::Validation(format!(
            "due_date overflow adding {} payment_days to {}",
            customer.payment_days, req.invoice_date
        ))
    })?;
    let kind = if order.partner_company.is_some() {
        InvoiceKind::Intercompany
    } else {
        InvoiceKind::Standard
    };
    let wbs_id = order.lines.iter().find_map(|l| l.wbs_id.clone());

    let mut invoice = TaxInvoice {
        invoice_id: req.invoice_id.clone(),
        company: order.company.clone(),
        series: req.series,
        folio: req.folio,
        kind,
        issue_datetime: issue_dt,
        due_date,
        currency: order.currency,
        fx_rate_to_functional: fx_rate,
        seller: req.seller,
        buyer: customer.tax_info.clone(),
        payment_terms: customer.payment_terms.clone(),
        payment_method: customer.payment_method.clone(),
        payment_form: customer.payment_form.clone(),
        buyer_reference: customer.buyer_reference.clone(),
        export_code: req.export_code,
        lines: inv_lines,
        subtotal: round_money(subtotal, order.currency),
        tax_total: round_money(tax_total, order.currency),
        withholding_total: Decimal::ZERO,
        grand_total: round_money(subtotal + tax_total, order.currency),
        reference_po: order.customer_po.clone(),
        reference_so: Some(order.id.clone()),
        wbs_id,
        partner_company: order.partner_company.clone(),
    };

    // Delegate tax calculation to a live US/DE/MX CompliancePack when provided.
    if let Some(pack) = compliance_pack {
        pack.calculate_tax(&mut invoice)?;
    }

    // Post AR subledger + Universal Journal entry when a FinanceEngine is supplied.
    let ar_posting = if let Some(fin) = finance {
        let rev_acct = req.revenue_account.or_else(|| {
            if invoice.partner_company.is_some() {
                Some(AccountCode::from(accounts::INTERCOMPANY_REVENUE))
            } else if invoice.wbs_id.is_some() {
                Some(AccountCode::from(accounts::ETO_PROJECT_REVENUE))
            } else {
                Some(AccountCode::from(accounts::PRODUCT_REVENUE))
            }
        });
        Some(fin.post_ar_invoice(
            store,
            actor,
            &invoice,
            order.functional_currency,
            rev_acct,
        )?)
    } else {
        None
    };

    let mut next_lines = order.lines.clone();
    for (line_no, qty) in &line_invoiced_qtys {
        if let Some(l) = next_lines.iter_mut().find(|l| l.line_no == *line_no) {
            l.invoiced_qty += *qty;
        }
    }
    let all_invoiced = next_lines
        .iter()
        .all(|l| l.invoiced_qty >= l.ordered_qty);
    let all_shipped = next_lines.iter().all(|l| l.open_to_ship().is_zero());
    let new_status = if all_invoiced && all_shipped {
        SalesOrderStatus::Invoiced
    } else {
        order.status
    };

    let payload = SoInvoicedPayload {
        invoice_id: invoice.invoice_id.clone(),
        line_invoiced_qtys,
        grand_total: Money::new(invoice.grand_total, invoice.currency),
        new_status,
    };
    let mut env = EventEnvelope::new(
        order.company.clone(),
        Some(order.plant.clone()),
        &actor.id,
        writer_id,
        "so",
        &order.id,
        "so.invoiced",
        serde_json::to_value(&payload)?,
    );
    if let Some(ar) = &ar_posting {
        env.causation_id = Some(ar.journal.event_id);
    }
    let appended = store.append(&[env])?;
    let so_event = appended
        .into_iter()
        .next()
        .ok_or_else(|| ErpError::Storage("so.invoiced not appended".into()))?;

    order.lines = next_lines;
    order.status = new_status;
    order.invoice_ids.push(invoice.invoice_id.clone());

    Ok(SalesInvoiceOutcome {
        invoice,
        ar_posting,
        so_event,
    })
}

fn round_money(amount: Decimal, currency: Currency) -> Decimal {
    amount.round_dp_with_strategy(
        currency.minor_units(),
        RoundingStrategy::MidpointNearestEven,
    )
}

#[cfg(test)]
mod tests {
    use bomcad_ledger::{InventoryClass, PartValuationConfig, StockLedger, ValuationMethod};

    use super::*;

    #[test]
    fn ship_sales_order_handles_distinct_storage_locations_within_single_plant() {
        let store = InMemoryEventStore::new();
        let actor = Actor::system_admin("warehouse-admin");
        let company = CompanyCode::new("US01");
        let plant = PlantId::new("P100");
        let part_a = PartId::new("PART-A");
        let part_b = PartId::new("PART-B");
        let ship_date = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();

        let mut policy = LedgerPolicy::new(Currency::USD)
            .with_writer("sd-order-test")
            .with_company_currency("US01", Currency::USD);
        for part in [&part_a, &part_b] {
            policy.register_part(PartValuationConfig::new(
                part.clone(),
                Unit::Ea,
                ValuationMethod::Fifo,
                InventoryClass::FinishedGoods,
                Currency::USD,
            ));
        }

        LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P100",
                "WH-A",
                part_a.clone(),
                Qty::each(10),
                Decimal::from(20),
                ship_date,
                "GR-WH-A",
            ),
        )
        .expect("receive PART-A into WH-A");
        LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "P100",
                "WH-B",
                part_b.clone(),
                Qty::each(10),
                Decimal::from(30),
                ship_date,
                "GR-WH-B",
            ),
        )
        .expect("receive PART-B into WH-B");

        let mut so = SalesOrder::create(
            "SO-MULTI-SLOC-1",
            company.clone(),
            plant.clone(),
            CustomerId::new("CUST-1"),
            None,
            None,
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            ship_date,
            ship_date,
            vec![
                SalesOrderLine {
                    line_no: 10,
                    part_id: part_a.clone(),
                    description: "Part A".to_string(),
                    ordered_qty: Decimal::from(4),
                    allocated_qty: Decimal::ZERO,
                    shipped_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    list_unit_price: Decimal::from(50),
                    discount_pct: Decimal::ZERO,
                    net_unit_price: Decimal::from(50),
                    line_total: Decimal::from(200),
                    commodity_code: None,
                    wbs_id: None,
                    source_plant: Some(plant.clone()),
                    fulfillment_path: None,
                    promised_date: Some(ship_date),
                },
                SalesOrderLine {
                    line_no: 20,
                    part_id: part_b.clone(),
                    description: "Part B".to_string(),
                    ordered_qty: Decimal::from(3),
                    allocated_qty: Decimal::ZERO,
                    shipped_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    list_unit_price: Decimal::from(75),
                    discount_pct: Decimal::ZERO,
                    net_unit_price: Decimal::from(75),
                    line_total: Decimal::from(225),
                    commodity_code: None,
                    wbs_id: None,
                    source_plant: Some(plant.clone()),
                    fulfillment_path: None,
                    promised_date: Some(ship_date),
                },
            ],
            None,
            &actor,
            &store,
            "sd-order-test",
        )
        .expect("create sales order");

        let shipment = ship_sales_order(
            &mut so,
            ShipmentRequest {
                shipment_id: "SHP-MULTI-SLOC-1".to_string(),
                ship_date,
                ship_from_plant: Some(plant.clone()),
                carrier: "Freight".to_string(),
                tracking_no: None,
                lines: vec![
                    ShipmentLineInput {
                        so_line_no: 10,
                        quantity: Decimal::from(4),
                        storage_location: StorageLocation::new("WH-A"),
                        lot_id: None,
                        serial_nos: Vec::new(),
                        source_bucket: None,
                        consume_reservation: false,
                    },
                    ShipmentLineInput {
                        so_line_no: 20,
                        quantity: Decimal::from(3),
                        storage_location: StorageLocation::new("WH-B"),
                        lot_id: None,
                        serial_nos: Vec::new(),
                        source_bucket: None,
                        consume_reservation: false,
                    },
                ],
            },
            &policy,
            &actor,
            &store,
            "sd-order-test",
        )
        .expect("ship across two storage locations in one pass");

        assert_eq!(shipment.lines.len(), 2);
        assert_eq!(
            shipment.lines[0].storage_location,
            Some(StorageLocation::new("WH-A"))
        );
        assert_eq!(
            shipment.lines[1].storage_location,
            Some(StorageLocation::new("WH-B"))
        );
        assert_eq!(so.status, SalesOrderStatus::Shipped);

        let ledger = StockLedger::project(&store, &company).expect("project stock ledger");
        assert_eq!(
            ledger
                .summary_filtered(&part_a, Some(&plant), None)
                .total_on_hand,
            Decimal::from(6)
        );
        assert_eq!(
            ledger
                .summary_filtered(&part_b, Some(&plant), None)
                .total_on_hand,
            Decimal::from(7)
        );
    }

    #[test]
    fn sync_lines_preserves_shipped_qty_handles_sku_swap_transitions_status_and_blocks_overship() {
        let store = InMemoryEventStore::new();
        let actor = Actor::system_admin("warehouse-admin");
        let company = CompanyCode::new("US01");
        let plant = PlantId::new("P100");
        let (part_a, part_b, part_c) = (
            PartId::new("PART-A"),
            PartId::new("PART-B"),
            PartId::new("PART-C"),
        );
        let ship_date = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();

        let make_line = |line_no: u32,
                         part: &PartId,
                         qty: i64,
                         price: i64,
                         alloc: i64,
                         path: Option<FulfillmentPath>| SalesOrderLine {
            line_no,
            part_id: part.clone(),
            description: part.as_str().to_string(),
            ordered_qty: Decimal::from(qty),
            allocated_qty: Decimal::from(alloc),
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: Decimal::from(price),
            discount_pct: Decimal::ZERO,
            net_unit_price: Decimal::from(price),
            line_total: Decimal::from(qty * price),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(plant.clone()),
            fulfillment_path: path,
            promised_date: Some(ship_date),
        };
        let ship_req = |id: &str, line_no: u32, qty: i64| ShipmentRequest {
            shipment_id: id.to_string(),
            ship_date,
            ship_from_plant: Some(plant.clone()),
            carrier: "Freight".to_string(),
            tracking_no: None,
            lines: vec![ShipmentLineInput {
                so_line_no: line_no,
                quantity: Decimal::from(qty),
                storage_location: StorageLocation::new("WH-A"),
                lot_id: None,
                serial_nos: Vec::new(),
                source_bucket: None,
                consume_reservation: false,
            }],
        };

        let mut policy = LedgerPolicy::new(Currency::USD)
            .with_writer("sd-order-test")
            .with_company_currency("US01", Currency::USD);
        for part in [&part_a, &part_b, &part_c] {
            policy.register_part(PartValuationConfig::new(
                part.clone(),
                Unit::Ea,
                ValuationMethod::Fifo,
                InventoryClass::FinishedGoods,
                Currency::USD,
            ));
            LedgerService::post_movement(
                &store,
                &actor,
                &policy,
                MovementRequest::goods_receipt_po(
                    "US01",
                    "P100",
                    "WH-A",
                    part.clone(),
                    Qty::each(10),
                    Decimal::from(25),
                    ship_date,
                    format!("GR-{}", part.as_str()),
                ),
            )
            .expect("receive stock");
        }

        let mut so = SalesOrder::create(
            "SO-SYNC-1",
            company.clone(),
            plant.clone(),
            CustomerId::new("CUST-1"),
            None,
            None,
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            ship_date,
            ship_date,
            vec![
                make_line(1, &part_a, 10, 50, 10, Some(FulfillmentPath::LocalStock)),
                make_line(2, &part_b, 4, 75, 4, Some(FulfillmentPath::LocalStock)),
            ],
            None,
            &actor,
            &store,
            "sd-order-test",
        )
        .expect("create sales order");

        ship_sales_order(&mut so, ship_req("SHP-SYNC-1", 1, 5), &policy, &actor, &store, "sd-order-test")
            .expect("ship 5 of 10 on line 1");
        assert_eq!(so.status, SalesOrderStatus::PartiallyShipped);
        assert_eq!(so.lines[0].shipped_qty, Decimal::from(5));

        // Swap line 2 from PART-B to PART-C while keeping line 1 unchanged.
        let l2_swapped = make_line(2, &part_c, 4, 80, 0, None);
        so.sync_lines(
            vec![make_line(1, &part_a, 10, 50, 0, None), l2_swapped.clone()],
            None,
            &actor,
            &store,
            "sd-order-test",
        )
        .expect("sync sku swap");
        assert_eq!(so.lines[0].shipped_qty, Decimal::from(5));
        assert_eq!(so.lines[0].allocated_qty, Decimal::from(10));
        assert_eq!(so.lines[0].fulfillment_path, Some(FulfillmentPath::LocalStock));
        assert_eq!(so.lines[1].part_id, part_c);
        assert_eq!(so.lines[1].allocated_qty, Decimal::ZERO);
        assert_eq!(so.lines[1].fulfillment_path, None);
        assert_eq!(so.status, SalesOrderStatus::PartiallyShipped);
        assert_eq!(
            SalesOrder::replay_from_store_for_company(&store, &company, &so.id).expect("replay swap"),
            so
        );

        let ship2 = ship_sales_order(&mut so, ship_req("SHP-SYNC-2", 2, 4), &policy, &actor, &store, "sd-order-test")
            .expect("ship swapped line 2");
        assert_eq!(ship2.lines[0].part_id, part_c);

        // Reject reducing ordered_qty below already-shipped quantity.
        assert!(
            so.sync_lines(
                vec![make_line(1, &part_a, 3, 50, 0, None), l2_swapped.clone()],
                None,
                &actor,
                &store,
                "sd-order-test",
            )
            .is_err()
        );

        // Reduce line 1 ordered_qty from 10 to 5; open qty reaches zero and status becomes Shipped.
        so.sync_lines(
            vec![make_line(1, &part_a, 5, 50, 0, None), l2_swapped],
            None,
            &actor,
            &store,
            "sd-order-test",
        )
        .expect("sync reduced qty");
        assert_eq!(so.lines[0].ordered_qty, Decimal::from(5));
        assert_eq!(so.lines[0].shipped_qty, Decimal::from(5));
        assert_eq!(so.lines[0].open_to_ship(), Decimal::ZERO);
        assert_eq!(so.lines[0].allocated_qty, Decimal::from(5));
        assert_eq!(so.status, SalesOrderStatus::Shipped);
        let replayed = SalesOrder::replay_from_store_for_company(&store, &company, &so.id)
            .expect("replay after reduction");
        assert_eq!(replayed, so);

        let overship = ship_sales_order(
            &mut so,
            ship_req("SHP-SYNC-OVERSHIP", 1, 1),
            &policy,
            &actor,
            &store,
            "sd-order-test",
        )
        .expect_err("over-shipping beyond reduced ordered_qty should fail");
        assert!(overship.to_string().contains("exceeds open unshipped qty (0)"), "{overship}");
    }
}
