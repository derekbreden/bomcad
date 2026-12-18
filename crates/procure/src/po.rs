//! RFQ, Purchase Order lifecycle, partial Goods Receipts, and balanced GR/IR journal entries.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{OnceLock, RwLock};

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, FxTable, JournalEntry,
    JournalLine, LotId, Money, PartId, PeriodStatus, Permission, PlantId, Unit, UnitCost,
    VendorId, WbsId,
};

use crate::landed::LandedCostCharge;
use crate::landed_cost::{
    CapitalizedLandedCostResult, CapitalizedReceiptLine, PoLandedCostCapitalizedPayload,
    PoLandedCostInvoicedPayload, capitalize_landed_cost_to_receipt,
};

fn check_single_period_writable(
    store: &dyn EventStore,
    actor: &Actor,
    company: &CompanyCode,
    period: FiscalPeriod,
) -> ErpResult<()> {
    let events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("period".to_string()),
        aggregate_id: Some(period.key()),
        ..Default::default()
    })?;
    let mut status = PeriodStatus::Open;
    for ev in events {
        if status == PeriodStatus::Closed {
            break;
        }
        match ev.event_type.as_str() {
            "period.opened" => status = PeriodStatus::Open,
            "period.soft_closed" => status = PeriodStatus::SoftClosed,
            "period.closed" => status = PeriodStatus::Closed,
            _ => {
                if let Some(s) = ev
                    .payload
                    .get("status")
                    .and_then(|v| serde_json::from_value::<PeriodStatus>(v.clone()).ok())
                {
                    status = s;
                }
            }
        }
    }
    match status {
        PeriodStatus::Open => Ok(()),
        PeriodStatus::SoftClosed if actor.has_permission(Permission::ClosePeriod) => Ok(()),
        PeriodStatus::SoftClosed | PeriodStatus::Closed => Err(ErpError::ClosedPeriod {
            company: company.to_string(),
            period: period.key(),
        }),
    }
}

/// Enforces Closed and SoftClosed fiscal period locks recorded under `aggregate_type = "period"`,
/// including blocking December postings once year-end Period 13 is Closed/SoftClosed.
pub(crate) fn ensure_period_writable_for_procure(
    store: &dyn EventStore,
    actor: &Actor,
    company: &CompanyCode,
    posting_date: NaiveDate,
) -> ErpResult<()> {
    let period = FiscalPeriod::from_date(posting_date);
    check_single_period_writable(store, actor, company, period)?;
    if period.period == 12 {
        let p13 = FiscalPeriod::new(period.year, 13)?;
        check_single_period_writable(store, actor, company, p13)?;
    }
    Ok(())
}

// ============================================================================
// RFQ & Multi-Vendor Quote Comparison
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RfqStatus {
    Open,
    Awarded,
    Closed,
    Cancelled,
}

impl std::fmt::Display for RfqStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Open => "open",
            Self::Awarded => "already awarded",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RfqLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight_kg_per_unit: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorQuoteLine {
    pub rfq_line_no: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub lead_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub pack_size: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub moq: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorQuote {
    pub quote_id: String,
    pub vendor_id: VendorId,
    pub currency: Currency,
    pub valid_until: NaiveDate,
    pub quoted_at: DateTime<Utc>,
    pub lines: Vec<VendorQuoteLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rfq {
    pub id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub requested_by: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needed_by: Option<NaiveDate>,
    pub status: RfqStatus,
    pub lines: Vec<RfqLine>,
    pub quotes: Vec<VendorQuote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awarded_quote_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedLineEval {
    pub rfq_line_no: u32,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub requested_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub order_qty: Decimal,
    pub unit_price: Money,
    pub extended_cost: Money,
    pub comparison_cost: Money,
    pub lead_days: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RankedQuote {
    pub quote_id: String,
    pub vendor_id: VendorId,
    pub quote_currency: Currency,
    pub total_quote_currency: Money,
    pub total_comparison_currency: Money,
    pub max_lead_days: u32,
    pub lines: Vec<QuotedLineEval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RfqComparison {
    pub rfq_id: String,
    pub comparison_currency: Currency,
    pub as_of: NaiveDate,
    pub ranked_quotes: Vec<RankedQuote>,
    pub expired_quote_ids: Vec<String>,
    pub incomplete_quote_ids: Vec<String>,
}

impl Rfq {
    pub fn create(
        id: impl Into<String>,
        company: CompanyCode,
        plant: PlantId,
        needed_by: Option<NaiveDate>,
        lines: Vec<RfqLine>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<Self> {
        Authorizer::check(actor, Permission::WriteDraft, &company, Some(&plant))?;
        let id = id.into();
        if id.trim().is_empty() {
            return Err(ErpError::Validation("RFQ id cannot be empty".into()));
        }
        if lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "RFQ '{id}' must contain at least one line"
            )));
        }
        let mut seen = BTreeMap::new();
        for l in &lines {
            if l.quantity <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "RFQ '{id}' line {} quantity must be positive",
                    l.line_no
                )));
            }
            if seen.insert(l.line_no, ()).is_some() {
                return Err(ErpError::Validation(format!(
                    "RFQ '{id}' duplicate line_no {}",
                    l.line_no
                )));
            }
        }
        let rfq = Self {
            id: id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            requested_by: actor.id.clone(),
            created_at: Utc::now(),
            needed_by,
            status: RfqStatus::Open,
            lines,
            quotes: Vec::new(),
            awarded_quote_id: None,
        };
        let env = EventEnvelope::new(
            company,
            Some(plant),
            &actor.id,
            writer_id,
            "rfq",
            &id,
            "rfq.created",
            serde_json::to_value(&rfq)?,
        );
        store.append(&[env])?;
        Ok(rfq)
    }

    pub fn add_quote(&mut self, quote: VendorQuote) -> ErpResult<()> {
        if self.status != RfqStatus::Open {
            return Err(ErpError::Validation(format!(
                "Request for quotes {} is {}. Only open requests can take quotes.",
                self.id, self.status
            )));
        }
        if self.quotes.iter().any(|q| q.quote_id == quote.quote_id) {
            return Err(ErpError::Validation(format!(
                "duplicate quote_id '{}' on RFQ '{}'",
                quote.quote_id, self.id
            )));
        }
        for ql in &quote.lines {
            if ql.unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "quote '{}' line {} has negative unit_price",
                    quote.quote_id, ql.rfq_line_no
                )));
            }
            if ql.pack_size <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "quote '{}' line {} pack_size must be positive",
                    quote.quote_id, ql.rfq_line_no
                )));
            }
            if ql.moq < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "quote '{}' line {} moq cannot be negative",
                    quote.quote_id, ql.rfq_line_no
                )));
            }
        }
        self.quotes.push(quote);
        Ok(())
    }

    /// Compares all valid, complete vendor quotes on this RFQ, ranked lowest total cost first.
    pub fn compare_quotes(
        &self,
        comparison_currency: Currency,
        fx_table: Option<&FxTable>,
        as_of: NaiveDate,
    ) -> ErpResult<RfqComparison> {
        let mut ranked_quotes = Vec::new();
        let mut expired_quote_ids = Vec::new();
        let mut incomplete_quote_ids = Vec::new();

        for quote in &self.quotes {
            if quote.valid_until < as_of {
                expired_quote_ids.push(quote.quote_id.clone());
                continue;
            }
            let qline_map: BTreeMap<u32, &VendorQuoteLine> =
                quote.lines.iter().map(|l| (l.rfq_line_no, l)).collect();

            if !self
                .lines
                .iter()
                .all(|rl| qline_map.contains_key(&rl.line_no))
            {
                incomplete_quote_ids.push(quote.quote_id.clone());
                continue;
            }

            let mut eval_lines = Vec::with_capacity(self.lines.len());
            let mut total_quote = Money::zero(quote.currency);
            let mut total_comp = Money::zero(comparison_currency);
            let mut max_lead_days = 0u32;

            for rl in &self.lines {
                let ql = qline_map[&rl.line_no];
                let order_qty = checked_pack_order_qty(
                    rl.quantity,
                    ql.moq,
                    ql.pack_size,
                    &format!("RFQ '{}' quote '{}' line {}", self.id, quote.quote_id, rl.line_no),
                )?;
                let unit_price = Money::new(ql.unit_price, quote.currency);
                let raw_ext = order_qty.checked_mul(ql.unit_price).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "RFQ '{}' quote '{}' line {}: extended cost numeric overflow ({} * {})",
                        self.id, quote.quote_id, rl.line_no, order_qty, ql.unit_price
                    ))
                })?;
                let extended = Money::new(raw_ext, quote.currency).rounded();
                let comp = if quote.currency == comparison_currency {
                    extended
                } else {
                    let fx = fx_table.ok_or_else(|| ErpError::MissingFxRate {
                        from: quote.currency,
                        to: comparison_currency,
                        as_of: as_of.to_string(),
                    })?;
                    fx.convert(extended, comparison_currency, as_of)?
                };
                total_quote = total_quote.checked_add(extended)?;
                total_comp = total_comp.checked_add(comp)?;
                max_lead_days = max_lead_days.max(ql.lead_days);
                eval_lines.push(QuotedLineEval {
                    rfq_line_no: rl.line_no,
                    part_id: rl.part_id.clone(),
                    requested_qty: rl.quantity,
                    order_qty,
                    unit_price,
                    extended_cost: extended,
                    comparison_cost: comp,
                    lead_days: ql.lead_days,
                });
            }

            ranked_quotes.push(RankedQuote {
                quote_id: quote.quote_id.clone(),
                vendor_id: quote.vendor_id.clone(),
                quote_currency: quote.currency,
                total_quote_currency: total_quote.rounded(),
                total_comparison_currency: total_comp.rounded(),
                max_lead_days,
                lines: eval_lines,
            });
        }

        ranked_quotes.sort_by(|a, b| {
            a.total_comparison_currency
                .amount
                .cmp(&b.total_comparison_currency.amount)
                .then_with(|| a.max_lead_days.cmp(&b.max_lead_days))
                .then_with(|| a.quote_id.cmp(&b.quote_id))
        });

        Ok(RfqComparison {
            rfq_id: self.id.clone(),
            comparison_currency,
            as_of,
            ranked_quotes,
            expired_quote_ids,
            incomplete_quote_ids,
        })
    }
}

/// Converts a selected RFQ vendor quote into a drafted [`PurchaseOrder`], persisting events.
#[allow(clippy::too_many_arguments)]
pub fn convert_rfq_to_po(
    rfq: &mut Rfq,
    quote_id: &str,
    po_id: impl Into<String>,
    functional_currency: Currency,
    fx_rate_to_functional: Decimal,
    as_of: NaiveDate,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<PurchaseOrder> {
    Authorizer::check(actor, Permission::WriteDraft, &rfq.company, Some(&rfq.plant))?;
    if rfq.status != RfqStatus::Open {
        return Err(ErpError::Validation(format!(
            "Request for quotes {} is {}. Only open requests can become orders.",
            rfq.id, rfq.status
        )));
    }
    let quote = rfq
        .quotes
        .iter()
        .find(|q| q.quote_id == quote_id)
        .ok_or_else(|| {
            ErpError::NotFound(format!(
                "quote '{}' not found on RFQ '{}'",
                quote_id, rfq.id
            ))
        })?
        .clone();

    if quote.valid_until < as_of {
        return Err(ErpError::Validation(format!(
            "quote '{}' expired on {} (as_of {})",
            quote.quote_id, quote.valid_until, as_of
        )));
    }

    let qline_map: BTreeMap<u32, &VendorQuoteLine> =
        quote.lines.iter().map(|l| (l.rfq_line_no, l)).collect();

    let mut po_lines = Vec::with_capacity(rfq.lines.len());
    for rl in &rfq.lines {
        let ql = qline_map.get(&rl.line_no).ok_or_else(|| {
            ErpError::Validation(format!(
                "quote '{}' is missing RFQ line {}",
                quote.quote_id, rl.line_no
            ))
        })?;
        let order_qty = checked_pack_order_qty(
            rl.quantity,
            ql.moq,
            ql.pack_size,
            &format!("RFQ '{}' quote '{}' line {}", rfq.id, quote.quote_id, rl.line_no),
        )?;
        let lead_delta = chrono::TimeDelta::try_days(i64::from(ql.lead_days)).ok_or_else(|| {
            ErpError::Validation(format!(
                "RFQ '{}' quote '{}' line {}: lead_days ({}) out of valid date range",
                rfq.id, quote.quote_id, rl.line_no, ql.lead_days
            ))
        })?;
        let expected_delivery = Some(as_of.checked_add_signed(lead_delta).ok_or_else(|| {
            ErpError::Validation(format!(
                "RFQ '{}' quote '{}' line {}: expected_delivery overflow adding {} days to {}",
                rfq.id, quote.quote_id, rl.line_no, ql.lead_days, as_of
            ))
        })?);
        po_lines.push(PoLine {
            line_no: rl.line_no,
            part_id: rl.part_id.clone(),
            description: rl.description.clone(),
            ordered_qty: order_qty,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: rl.unit,
            unit_price: ql.unit_price,
            weight_kg_per_unit: rl.weight_kg_per_unit,
            wbs_id: rl.wbs_id.clone(),
            expected_delivery,
        });
    }

    let po = PurchaseOrder::draft(
        po_id,
        rfq.company.clone(),
        rfq.plant.clone(),
        quote.vendor_id.clone(),
        quote.currency,
        functional_currency,
        fx_rate_to_functional,
        Some(rfq.id.clone()),
        po_lines,
        actor,
        store,
        writer_id,
    )?;

    rfq.status = RfqStatus::Awarded;
    rfq.awarded_quote_id = Some(quote.quote_id);
    Ok(po)
}

fn checked_pack_order_qty(
    qty: Decimal,
    moq: Decimal,
    pack_size: Decimal,
    ctx: &str,
) -> ErpResult<Decimal> {
    if pack_size <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "{ctx}: pack_size ({pack_size}) must be positive"
        )));
    }
    let floor = qty.max(moq);
    let packs = floor
        .checked_div(pack_size)
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "{ctx}: numeric overflow dividing qty ({floor}) by pack_size ({pack_size})"
            ))
        })?
        .ceil();
    let order_qty = packs.checked_mul(pack_size).ok_or_else(|| {
        ErpError::Validation(format!(
            "{ctx}: numeric overflow multiplying packs ({packs}) by pack_size ({pack_size})"
        ))
    })?;
    Ok(order_qty.normalize())
}

// ============================================================================
// Purchase Order Lifecycle & Partial Goods Receipts
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoStatus {
    Draft,
    Approved,
    PartiallyReceived,
    Received,
    Invoiced,
    Closed,
    Cancelled,
}

impl std::fmt::Display for PoStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Draft => "a draft",
            Self::Approved => "approved",
            Self::PartiallyReceived => "partially received",
            Self::Received => "fully received",
            Self::Invoiced => "invoiced",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub received_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight_kg_per_unit: Option<Decimal>,
    /// Optional ETO Work Breakdown Structure element; routes receipt inventory to Q-Stock (1330).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_delivery: Option<NaiveDate>,
}

impl PoLine {
    pub fn open_qty(&self) -> Decimal {
        self.ordered_qty
            .saturating_sub(self.received_qty)
            .max(Decimal::ZERO)
    }

    pub fn checked_open_qty(&self) -> ErpResult<Decimal> {
        let open = self
            .ordered_qty
            .checked_sub(self.received_qty)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "PO line {} open_qty numeric overflow ({} - {})",
                    self.line_no, self.ordered_qty, self.received_qty
                ))
            })?;
        Ok(open.max(Decimal::ZERO))
    }

    pub fn uninvoiced_received_qty(&self) -> Decimal {
        self.received_qty
            .saturating_sub(self.invoiced_qty)
            .max(Decimal::ZERO)
    }

    pub fn extended_ordered(&self, currency: Currency) -> Money {
        Money::new(self.ordered_qty.saturating_mul(self.unit_price), currency).rounded()
    }

    pub fn checked_extended_ordered(&self, currency: Currency) -> ErpResult<Money> {
        let raw = self.ordered_qty.checked_mul(self.unit_price).ok_or_else(|| {
            ErpError::Validation(format!(
                "PO line {} extended ordered amount numeric overflow ({} * {})",
                self.line_no, self.ordered_qty, self.unit_price
            ))
        })?;
        Ok(Money::new(raw, currency).rounded())
    }

    pub fn extended_received(&self, currency: Currency) -> Money {
        Money::new(self.received_qty.saturating_mul(self.unit_price), currency).rounded()
    }

    pub fn checked_extended_received(&self, currency: Currency) -> ErpResult<Money> {
        let raw = self.received_qty.checked_mul(self.unit_price).ok_or_else(|| {
            ErpError::Validation(format!(
                "PO line {} extended received amount numeric overflow ({} * {})",
                self.line_no, self.received_qty, self.unit_price
            ))
        })?;
        Ok(Money::new(raw, currency).rounded())
    }

    /// Returns this line's high-precision 6-decimal-place [`UnitCost`].
    pub fn unit_cost(&self, currency: Currency) -> UnitCost {
        UnitCost::new(self.unit_price, currency)
    }

    /// Returns `unit_price` rounded to 6 decimal places via banker's rounding (`MidpointNearestEven`).
    pub fn unit_price_6dp(&self) -> Decimal {
        self.unit_price
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize()
    }

    /// Computes an exact 6-decimal-place `unit_price` from an extended line total and positive
    /// quantity (e.g. `$192.00 / 144 in = $1.333333/in` with zero `$0.48` GR/IR drift).
    pub fn unit_price_from_total(total: Decimal, qty: Decimal) -> ErpResult<Decimal> {
        if qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "PO line quantity must be positive, got {qty}"
            )));
        }
        if total < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "PO line total cannot be negative, got {total}"
            )));
        }
        let raw = total.checked_div(qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow dividing PO line total ({total}) by qty ({qty})"
            ))
        })?;
        Ok(raw
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoodsReceiptLineInput {
    pub po_line_no: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity_received: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoodsReceiptRequest {
    pub gr_id: String,
    pub receipt_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_note: Option<String>,
    /// Optional override FX rate on receipt date; defaults to PO FX rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_rate_to_functional: Option<Decimal>,
    pub lines: Vec<GoodsReceiptLineInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoodsReceiptLine {
    pub po_line_no: u32,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity_received: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub extended_value: Money,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_location: Option<String>,
}

impl GoodsReceiptLine {
    /// Returns this receipt line's 6-decimal-place [`UnitCost`].
    pub fn unit_cost(&self, currency: Currency) -> UnitCost {
        UnitCost::new(self.unit_price, currency)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoodsReceipt {
    pub gr_id: String,
    pub po_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub vendor_id: VendorId,
    pub receipt_date: NaiveDate,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_note: Option<String>,
    pub journal_entry_id: String,
    pub received_by: String,
    pub lines: Vec<GoodsReceiptLine>,
}

impl GoodsReceipt {
    pub fn total_value(&self) -> ErpResult<Money> {
        let mut total = Money::zero(self.currency);
        for l in &self.lines {
            total = total.checked_add(l.extended_value)?;
        }
        Ok(total.rounded())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseOrder {
    pub id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub vendor_id: VendorId,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    pub status: PoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfq_id: Option<String>,
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<DateTime<Utc>>,
    pub lines: Vec<PoLine>,
    pub receipts: Vec<GoodsReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PoApprovedPayload {
    approved_by: String,
    approved_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PoReceivedPayload {
    pub(crate) receipt: GoodsReceipt,
    new_status: PoStatus,
    /// Exact FX rate applied when booking this GR into 2110 GR/IR Clearing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fx_rate_to_functional: Option<Decimal>,
    /// Exact per-line functional amounts credited to 2110 GR/IR Clearing on this GR.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) line_functional_amounts: Vec<(u32, Decimal)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PoInvoiceMatchedPayload {
    pub invoice_id: String,
    pub line_invoiced_qtys: Vec<(u32, Decimal)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_cleared_gr_qtys: Vec<(u32, Decimal)>,
    pub new_status: PoStatus,
    pub journal_entry_id: String,
}

/// Durable accrual record for a landed cost charge capitalized onto a Goods Receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapitalizedChargeRecord {
    pub charge_id: String,
    pub gr_id: String,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount_tx: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount_fn: Decimal,
    pub credit_account: AccountCode,
    pub line_allocations: Vec<(u32, Decimal)>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PoGrIrMetadata {
    /// Per `gr_id` -> `(fx_rate, Vec<(po_line_no, functional_amount)>)`.
    pub gr_fx_and_fn: BTreeMap<String, (Decimal, Vec<(u32, Decimal)>)>,
    /// Set of invoice IDs already matched to this PO instance.
    pub matched_invoice_ids: BTreeSet<String>,
    /// Cumulative actual GR quantity cleared per PO line (distinct from cumulative invoiced_qty
    /// when a prior partial invoice overbilled within qty tolerance before subsequent GRs arrived).
    pub cleared_gr_qty_by_line: BTreeMap<u32, Decimal>,
    /// Capitalized landed cost charges keyed by `charge_id`.
    pub capitalized_landed_charges: BTreeMap<String, CapitalizedChargeRecord>,
    /// Landed cost charge IDs already cleared against a carrier/customs/broker vendor invoice.
    pub invoiced_landed_charge_ids: BTreeSet<String>,
}

type PoMetaKey = (CompanyCode, String, DateTime<Utc>);

fn po_gr_ir_meta_cache() -> &'static RwLock<BTreeMap<PoMetaKey, PoGrIrMetadata>> {
    static CACHE: OnceLock<RwLock<BTreeMap<PoMetaKey, PoGrIrMetadata>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(BTreeMap::new()))
}

pub(crate) fn record_po_gr_meta(
    po: &PurchaseOrder,
    gr_id: &str,
    fx_rate: Decimal,
    line_fn_amounts: Vec<(u32, Decimal)>,
) {
    if let Ok(mut g) = po_gr_ir_meta_cache().write() {
        let entry = g
            .entry((po.company.clone(), po.id.clone(), po.created_at))
            .or_default();
        entry
            .gr_fx_and_fn
            .insert(gr_id.to_string(), (fx_rate, line_fn_amounts));
    }
}

pub(crate) fn record_po_matched_invoice_meta(
    po: &PurchaseOrder,
    invoice_id: &str,
    cleared_gr_qtys: &[(u32, Decimal)],
) {
    if let Ok(mut g) = po_gr_ir_meta_cache().write() {
        let entry = g
            .entry((po.company.clone(), po.id.clone(), po.created_at))
            .or_default();
        // Strictly idempotent per invoice_id so repeated replays never double-count cleared GR qty.
        if entry.matched_invoice_ids.insert(invoice_id.to_string()) {
            for (line_no, q) in cleared_gr_qtys {
                let slot = entry
                    .cleared_gr_qty_by_line
                    .entry(*line_no)
                    .or_insert(Decimal::ZERO);
                *slot = slot.saturating_add(*q);
            }
        }
    }
}

pub(crate) fn replace_po_gr_ir_meta(po: &PurchaseOrder, meta: PoGrIrMetadata) {
    if let Ok(mut g) = po_gr_ir_meta_cache().write() {
        g.insert((po.company.clone(), po.id.clone(), po.created_at), meta);
    }
}

pub(crate) fn snapshot_po_gr_ir_meta(po: &PurchaseOrder) -> PoGrIrMetadata {
    po_gr_ir_meta_cache()
        .read()
        .ok()
        .and_then(|g| g.get(&(po.company.clone(), po.id.clone(), po.created_at)).cloned())
        .unwrap_or_default()
}

pub(crate) fn record_po_landed_cost_capitalized_meta(
    po: &PurchaseOrder,
    record: CapitalizedChargeRecord,
) {
    if let Ok(mut g) = po_gr_ir_meta_cache().write() {
        let entry = g
            .entry((po.company.clone(), po.id.clone(), po.created_at))
            .or_default();
        entry
            .capitalized_landed_charges
            .insert(record.charge_id.clone(), record);
    }
}

pub(crate) fn record_po_landed_cost_invoiced_meta(po: &PurchaseOrder, charge_id: &str) {
    if let Ok(mut g) = po_gr_ir_meta_cache().write() {
        let entry = g
            .entry((po.company.clone(), po.id.clone(), po.created_at))
            .or_default();
        entry
            .invoiced_landed_charge_ids
            .insert(charge_id.to_string());
    }
}

/// Per-line field amendments for [`PurchaseOrder::update`] (`po.updated`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoLineUpdate {
    pub line_no: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub ordered_qty: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unit_price: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_delivery: Option<Option<NaiveDate>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<Option<WbsId>>,
}

/// Live Purchase Order amendment request persisted as `po.updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseOrderUpdate {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_updates: Vec<PoLineUpdate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_lines: Vec<PoLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_line_nos: Vec<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub fx_rate_to_functional: Option<Decimal>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PoUpdatedPayload {
    updated_by: String,
    updated_at: DateTime<Utc>,
    update: PurchaseOrderUpdate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PoClosedPayload {
    closed_by: String,
    closed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PoCancelledPayload {
    cancelled_by: String,
    reason: String,
}

/// One line delivery date shift recorded in a `po.rescheduled` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoLineReschedule {
    pub line_no: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_expected_delivery: Option<NaiveDate>,
    pub new_expected_delivery: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PoRescheduledPayload {
    rescheduled_by: String,
    rescheduled_at: DateTime<Utc>,
    reason: String,
    line_reschedules: Vec<PoLineReschedule>,
}

impl PurchaseOrder {
    /// Creates a new Purchase Order in `Draft` status and persists `po.drafted`.
    #[allow(clippy::too_many_arguments)]
    pub fn draft(
        id: impl Into<String>,
        company: CompanyCode,
        plant: PlantId,
        vendor_id: VendorId,
        currency: Currency,
        functional_currency: Currency,
        fx_rate_to_functional: Decimal,
        rfq_id: Option<String>,
        lines: Vec<PoLine>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<Self> {
        Authorizer::check(actor, Permission::WriteDraft, &company, Some(&plant))?;
        let id = id.into();
        if id.trim().is_empty() {
            return Err(ErpError::Validation("PO id cannot be empty".into()));
        }
        let existing_drafts = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            aggregate_id: Some(id.clone()),
            event_type: Some("po.drafted".to_string()),
            ..Default::default()
        })?;
        if !existing_drafts.is_empty() {
            return Err(ErpError::Validation(format!(
                "duplicate PO id '{id}' for company '{company}'"
            )));
        }
        if fx_rate_to_functional <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "PO '{id}' fx_rate_to_functional must be positive, got {fx_rate_to_functional}"
            )));
        }
        if currency == functional_currency && fx_rate_to_functional != Decimal::ONE {
            return Err(ErpError::Validation(format!(
                "PO '{id}' fx_rate_to_functional must be 1 when currency == functional_currency"
            )));
        }
        if lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "PO '{id}' must contain at least one line"
            )));
        }
        let mut seen = BTreeMap::new();
        let mut total_ordered = Money::zero(currency);
        let mut total_fn = Decimal::ZERO;
        for l in &lines {
            if l.ordered_qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PO '{id}' line {} ordered_qty must be positive",
                    l.line_no
                )));
            }
            if l.unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PO '{id}' line {} unit_price cannot be negative",
                    l.line_no
                )));
            }
            if !l.received_qty.is_zero() || !l.invoiced_qty.is_zero() {
                return Err(ErpError::Validation(format!(
                    "PO '{id}' draft line {} must start with zero received and invoiced qty",
                    l.line_no
                )));
            }
            if seen.insert(l.line_no, ()).is_some() {
                return Err(ErpError::Validation(format!(
                    "PO '{id}' duplicate line_no {}",
                    l.line_no
                )));
            }
            let ext = l.checked_extended_ordered(currency)?;
            let line_fn = ext
                .amount
                .checked_mul(fx_rate_to_functional)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "PO '{id}' line {} functional extended amount numeric overflow ({} * {})",
                        l.line_no, ext.amount, fx_rate_to_functional
                    ))
                })?
                .round_dp(functional_currency.minor_units());
            total_ordered = total_ordered.checked_add(ext)?;
            total_fn = total_fn.checked_add(line_fn).ok_or_else(|| {
                ErpError::Validation(format!(
                    "PO '{id}' total functional amount numeric overflow"
                ))
            })?;
        }
        total_ordered
            .rounded()
            .amount
            .checked_mul(fx_rate_to_functional)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "PO '{id}' total ordered functional conversion numeric overflow ({} * {})",
                    total_ordered.amount, fx_rate_to_functional
                ))
            })?;

        let po = Self {
            id: id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            vendor_id,
            currency,
            functional_currency,
            fx_rate_to_functional,
            status: PoStatus::Draft,
            rfq_id,
            created_by: actor.id.clone(),
            approved_by: None,
            created_at: Utc::now(),
            approved_at: None,
            lines,
            receipts: Vec::new(),
            cancel_reason: None,
        };

        let env = EventEnvelope::new(
            company,
            Some(plant),
            &actor.id,
            writer_id,
            "po",
            &id,
            "po.drafted",
            serde_json::to_value(&po)?,
        );
        store.append(&[env])?;
        Ok(po)
    }

    /// Approves a `Draft` PO after checking `Permission::ApprovePo`.
    pub fn approve(
        &mut self,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::ApprovePo, &self.company, Some(&self.plant))?;
        if self.status != PoStatus::Draft {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {}. Only drafts can be approved.",
                self.id, self.status
            )));
        }
        let now = Utc::now();
        let payload = PoApprovedPayload {
            approved_by: actor.id.clone(),
            approved_at: now,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "po",
            &self.id,
            "po.approved",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        self.status = PoStatus::Approved;
        self.approved_by = Some(actor.id.clone());
        self.approved_at = Some(now);
        Ok(appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("po.approved event was not appended".into()))?)
    }

    /// Applies a live amendment to an open (`Draft`, `Approved`, or `PartiallyReceived`) PO
    /// and persists `po.updated`, preserving 6-dp `unit_price` and guarding already-received lines.
    pub fn update(
        &mut self,
        update: PurchaseOrderUpdate,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        let required_perm = match self.status {
            PoStatus::Draft => Permission::WriteDraft,
            PoStatus::Approved | PoStatus::PartiallyReceived => Permission::ApprovePo,
            other => {
                return Err(ErpError::Validation(format!(
                    "Purchase order {} is {other} and cannot be edited.",
                    self.id
                )));
            }
        };
        Authorizer::check(actor, required_perm, &self.company, Some(&self.plant))?;

        if update.reason.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "PO '{}' update requires a non-empty reason",
                self.id
            )));
        }
        if update.line_updates.is_empty()
            && update.add_lines.is_empty()
            && update.remove_line_nos.is_empty()
            && update.fx_rate_to_functional.is_none()
        {
            return Err(ErpError::Validation(format!(
                "PO '{}' update must specify at least one change",
                self.id
            )));
        }

        // Cross-check durable store state so a stale handle cannot mutate a cancelled/closed/received PO.
        let store_po = Self::replay_from_store_for_company(store, &self.company, &self.id)?;
        if matches!(
            store_po.status,
            PoStatus::Cancelled | PoStatus::Closed | PoStatus::Invoiced | PoStatus::Received
        ) {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {} and cannot be edited.",
                self.id, store_po.status
            )));
        }
        if store_po.receipts.len() != self.receipts.len() {
            return Err(ErpError::Validation(format!(
                "Receipts on purchase order {} changed. Refresh the order before editing it.",
                self.id
            )));
        }

        let mut next_fx = self.fx_rate_to_functional;
        if let Some(fx) = update.fx_rate_to_functional {
            if fx <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PO '{}' update fx_rate_to_functional must be positive, got {fx}",
                    self.id
                )));
            }
            if self.currency == self.functional_currency && fx != Decimal::ONE {
                return Err(ErpError::Validation(format!(
                    "PO '{}' update fx_rate_to_functional must be 1 when currency == functional_currency",
                    self.id
                )));
            }
            next_fx = fx;
        }

        let mut next_lines = self.lines.clone();

        for &rm_no in &update.remove_line_nos {
            let idx = next_lines
                .iter()
                .position(|l| l.line_no == rm_no)
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "PO '{}' line {} not found for removal",
                        self.id, rm_no
                    ))
                })?;
            if next_lines[idx].received_qty > Decimal::ZERO
                || next_lines[idx].invoiced_qty > Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "PO '{}' line {} already has receipts/invoices and cannot be removed",
                    self.id, rm_no
                )));
            }
            next_lines.remove(idx);
        }

        for lu in &update.line_updates {
            let line = next_lines
                .iter_mut()
                .find(|l| l.line_no == lu.line_no)
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "PO '{}' line {} not found for update",
                        self.id, lu.line_no
                    ))
                })?;
            if let Some(qty) = lu.ordered_qty {
                if qty <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "PO '{}' line {} updated ordered_qty must be positive, got {qty}",
                        self.id, lu.line_no
                    )));
                }
                if qty < line.received_qty {
                    return Err(ErpError::Validation(format!(
                        "PO '{}' line {} updated ordered_qty ({qty}) cannot be less than already received_qty ({})",
                        self.id, lu.line_no, line.received_qty
                    )));
                }
                line.ordered_qty = qty;
            }
            if let Some(price) = lu.unit_price {
                if price < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "PO '{}' line {} updated unit_price cannot be negative, got {price}",
                        self.id, lu.line_no
                    )));
                }
                if line.received_qty > Decimal::ZERO && price != line.unit_price {
                    return Err(ErpError::Validation(format!(
                        "PO '{}' line {} already has goods receipts; cannot retroactively change unit_price",
                        self.id, lu.line_no
                    )));
                }
                line.unit_price = price;
            }
            if let Some(exp) = lu.expected_delivery {
                line.expected_delivery = exp;
            }
            if let Some(ref desc) = lu.description {
                line.description = desc.clone();
            }
            if let Some(ref wbs_opt) = lu.wbs_id {
                if line.received_qty > Decimal::ZERO && &line.wbs_id != wbs_opt {
                    return Err(ErpError::Validation(format!(
                        "PO '{}' line {} already has goods receipts; cannot change wbs_id",
                        self.id, lu.line_no
                    )));
                }
                line.wbs_id = wbs_opt.clone();
            }
        }

        for add in &update.add_lines {
            if add.ordered_qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PO '{}' added line {} ordered_qty must be positive",
                    self.id, add.line_no
                )));
            }
            if add.unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PO '{}' added line {} unit_price cannot be negative",
                    self.id, add.line_no
                )));
            }
            if !add.received_qty.is_zero() || !add.invoiced_qty.is_zero() {
                return Err(ErpError::Validation(format!(
                    "PO '{}' added line {} must start with zero received and invoiced qty",
                    self.id, add.line_no
                )));
            }
            if next_lines.iter().any(|l| l.line_no == add.line_no) {
                return Err(ErpError::Validation(format!(
                    "PO '{}' duplicate added line_no {}",
                    self.id, add.line_no
                )));
            }
            next_lines.push(add.clone());
        }

        if next_lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "PO '{}' must retain at least one line after update",
                self.id
            )));
        }

        for l in &next_lines {
            l.checked_extended_ordered(self.currency)?;
        }

        let payload = PoUpdatedPayload {
            updated_by: actor.id.clone(),
            updated_at: Utc::now(),
            update,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "po",
            &self.id,
            "po.updated",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        self.fx_rate_to_functional = next_fx;
        self.lines = next_lines;
        self.status = self.derive_status(false, false);
        Ok(appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("po.updated event was not appended".into()))?)
    }

    /// Cancels a PO that has not received any goods.
    pub fn cancel(
        &mut self,
        reason: impl Into<String>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::ApprovePo, &self.company, Some(&self.plant))?;
        if !matches!(self.status, PoStatus::Draft | PoStatus::Approved) {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {} and cannot be cancelled.",
                self.id, self.status
            )));
        }
        if self.lines.iter().any(|l| l.received_qty > Decimal::ZERO) {
            return Err(ErpError::Validation(format!(
                "Purchase order {} already has receipts and cannot be cancelled.",
                self.id
            )));
        }
        // Cross-check durable store state so a stale handle cannot cancel a PO with persisted GRs.
        let store_po = Self::replay_from_store_for_company(store, &self.company, &self.id)?;
        if !matches!(store_po.status, PoStatus::Draft | PoStatus::Approved)
            || !store_po.receipts.is_empty()
            || store_po.lines.iter().any(|l| l.received_qty > Decimal::ZERO)
        {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {}. Check its receipts before cancelling.",
                self.id, store_po.status
            )));
        }
        let reason = reason.into();
        let payload = PoCancelledPayload {
            cancelled_by: actor.id.clone(),
            reason: reason.clone(),
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "po",
            &self.id,
            "po.cancelled",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        self.status = PoStatus::Cancelled;
        self.cancel_reason = Some(reason);
        Ok(appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("po.cancelled event was not appended".into()))?)
    }

    /// Reschedules expected delivery dates for one or more open PO lines and appends
    /// `po.rescheduled` to the event store.
    pub fn reschedule(
        &mut self,
        line_dates: &[(u32, NaiveDate)],
        reason: impl Into<String>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::WriteDraft, &self.company, Some(&self.plant))?;
        if !matches!(
            self.status,
            PoStatus::Draft | PoStatus::Approved | PoStatus::PartiallyReceived
        ) {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {}. Its delivery dates can no longer change.",
                self.id, self.status
            )));
        }
        if line_dates.is_empty() {
            return Err(ErpError::Validation(format!(
                "Choose a new delivery date for at least one line of purchase order {}.",
                self.id
            )));
        }

        let store_po = Self::replay_from_store_for_company(store, &self.company, &self.id)?;
        if !matches!(
            store_po.status,
            PoStatus::Draft | PoStatus::Approved | PoStatus::PartiallyReceived
        ) {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {}. Its delivery dates can no longer change.",
                self.id, store_po.status
            )));
        }

        let mut next_lines = self.lines.clone();
        let mut reschedules = Vec::with_capacity(line_dates.len());
        for &(line_no, new_date) in line_dates {
            let line = next_lines
                .iter_mut()
                .find(|l| l.line_no == line_no)
                .ok_or_else(|| {
                    ErpError::NotFound(format!("PO '{}' line {line_no} not found", self.id))
                })?;
            reschedules.push(PoLineReschedule {
                line_no,
                previous_expected_delivery: line.expected_delivery,
                new_expected_delivery: new_date,
            });
            line.expected_delivery = Some(new_date);
        }

        let payload = PoRescheduledPayload {
            rescheduled_by: actor.id.clone(),
            rescheduled_at: Utc::now(),
            reason: reason.into(),
            line_reschedules: reschedules,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "po",
            &self.id,
            "po.rescheduled",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        self.lines = next_lines;
        Ok(appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("po.rescheduled event was not appended".into()))?)
    }

    /// Convenience helper rescheduling every open line on this PO to `new_expected_delivery`.
    pub fn reschedule_all_lines(
        &mut self,
        new_expected_delivery: NaiveDate,
        reason: impl Into<String>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        let targets: Vec<(u32, NaiveDate)> = self
            .lines
            .iter()
            .filter(|l| l.open_qty() > Decimal::ZERO)
            .map(|l| (l.line_no, new_expected_delivery))
            .collect();
        if targets.is_empty() {
            return Err(ErpError::Validation(format!(
                "PO '{}' has no open lines to reschedule",
                self.id
            )));
        }
        self.reschedule(&targets, reason, actor, store, writer_id)
    }

    /// Allocates and capitalizes landed cost charges (freight, customs brokerage, Section 301
    /// tariffs) onto Goods Receipt `gr_id` of this Purchase Order (`Dr 1300/1330 / Cr 2110 GR/IR`).
    #[allow(clippy::too_many_arguments)]
    pub fn capitalize_landed_cost(
        &self,
        gr_id: &str,
        charges: &[LandedCostCharge],
        posting_date: NaiveDate,
        fx_rate_to_functional: Option<Decimal>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<CapitalizedLandedCostResult> {
        capitalize_landed_cost_to_receipt(
            self,
            gr_id,
            charges,
            posting_date,
            fx_rate_to_functional,
            actor,
            store,
            writer_id,
        )
    }

    /// Computes the current capitalized 6-dp FIFO unit costs for every line of `gr_id` after
    /// replaying all `po.landed_cost_capitalized` events from `store`.
    pub fn capitalized_line_costs(
        &self,
        store: &dyn EventStore,
        gr_id: &str,
    ) -> ErpResult<Vec<CapitalizedReceiptLine>> {
        let gr = self
            .receipts
            .iter()
            .find(|r| r.gr_id == gr_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "goods receipt '{gr_id}' not found on PO '{}'",
                    self.id
                ))
            })?;
        let meta = self.load_gr_ir_meta_from_store(store)?;
        let mut landed_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
        for rec in meta.capitalized_landed_charges.values() {
            if rec.gr_id == gr_id {
                for (ln, amt) in &rec.line_allocations {
                    *landed_by_line.entry(*ln).or_insert(Decimal::ZERO) += *amt;
                }
            }
        }
        let mut out = Vec::with_capacity(gr.lines.len());
        for gl in &gr.lines {
            let added = Money::new(
                landed_by_line
                    .get(&gl.po_line_no)
                    .copied()
                    .unwrap_or(Decimal::ZERO),
                gr.currency,
            )
            .rounded();
            let cap_ext = gl.extended_value.checked_add(added)?.rounded();
            let adder_uc = (added.amount / gl.quantity_received)
                .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
                .normalize();
            let cap_uc = (cap_ext.amount / gl.quantity_received)
                .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
                .normalize();
            out.push(CapitalizedReceiptLine {
                gr_id: gr.gr_id.clone(),
                po_id: self.id.clone(),
                po_line_no: gl.po_line_no,
                part_id: gl.part_id.clone(),
                lot_id: gl.lot_id.clone(),
                wbs_id: gl.wbs_id.clone(),
                quantity_received: gl.quantity_received,
                base_unit_cost: gl.unit_price,
                base_extended_value: gl.extended_value,
                allocated_landed_cost: added,
                landed_unit_cost_adder: adder_uc,
                capitalized_unit_cost: cap_uc,
                capitalized_unit_cost_money: Money::new(cap_uc, gr.currency).rounded(),
                capitalized_extended_value: cap_ext,
            });
        }
        Ok(out)
    }
}

/// Validated `po.received` event and resulting PO state prepared for single-batch atomic
/// commits across purchase order, stock ledger, and general ledger (`EventStore::append_expected_all`).
#[derive(Debug, Clone)]
pub struct PreparedGoodsReceipt {
    pub event: EventEnvelope,
    pub receipt: GoodsReceipt,
    pub journal: JournalEntry,
    validated_receipt: GoodsReceipt,
    next_lines: Vec<PoLine>,
    new_status: PoStatus,
    fx_rate: Decimal,
    line_functional_amounts: Vec<(u32, Decimal)>,
    base_received_by_line: Vec<(u32, Decimal)>,
    expected_po_id: String,
    expected_company: CompanyCode,
    expected_plant: PlantId,
    expected_gr_id: String,
}

impl PreparedGoodsReceipt {
    pub fn event(&self) -> &EventEnvelope {
        &self.event
    }

    pub fn receipt(&self) -> &GoodsReceipt {
        &self.receipt
    }

    pub fn journal(&self) -> &JournalEntry {
        &self.journal
    }

    pub fn new_status(&self) -> PoStatus {
        self.new_status
    }
}

impl PurchaseOrder {
    /// Validates a partial or full Goods Receipt against this PO and constructs the
    /// ready-to-commit `po.received` envelope WITHOUT appending to `store` or mutating `self`.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_receive_goods(
        &self,
        req: GoodsReceiptRequest,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
        journal_entry_id_override: Option<String>,
        event_id_override: Option<EventId>,
        causation_id: Option<EventId>,
        correlation_id: Option<String>,
    ) -> ErpResult<PreparedGoodsReceipt> {
        Authorizer::check(actor, Permission::PostStock, &self.company, Some(&self.plant))?;
        ensure_period_writable_for_procure(store, actor, &self.company, req.receipt_date)?;
        if !matches!(self.status, PoStatus::Approved | PoStatus::PartiallyReceived) {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {}. Receive goods against an open, approved order.",
                self.id, self.status
            )));
        }
        if req.gr_id.trim().is_empty() {
            return Err(ErpError::Validation("goods receipt id cannot be empty".into()));
        }
        if self.receipts.iter().any(|r| r.gr_id == req.gr_id) {
            return Err(ErpError::Validation(format!(
                "duplicate goods receipt id '{}' on PO '{}'",
                req.gr_id, self.id
            )));
        }
        if req.lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "goods receipt '{}' must contain at least one line",
                req.gr_id
            )));
        }

        let fx_rate = req.fx_rate_to_functional.unwrap_or(self.fx_rate_to_functional);
        if fx_rate <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "goods receipt '{}' fx_rate must be positive",
                req.gr_id
            )));
        }
        if self.currency == self.functional_currency && fx_rate != Decimal::ONE {
            return Err(ErpError::Validation(format!(
                "goods receipt '{}' fx_rate_to_functional must be 1 when currency == functional_currency ({})",
                req.gr_id, self.functional_currency
            )));
        }

        // Validate cumulative line quantities before mutating state.
        let mut pending_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
        for inp in &req.lines {
            if inp.quantity_received <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "goods receipt '{}' line {} quantity must be positive",
                    req.gr_id, inp.po_line_no
                )));
            }
            let po_line = self
                .lines
                .iter()
                .find(|l| l.line_no == inp.po_line_no)
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "PO '{}' line {} not found",
                        self.id, inp.po_line_no
                    ))
                })?;
            let accum = pending_by_line.entry(inp.po_line_no).or_insert(Decimal::ZERO);
            let next_accum = accum.checked_add(inp.quantity_received).ok_or_else(|| {
                ErpError::Validation(format!(
                    "goods receipt '{}' line {} cumulative quantity numeric overflow ({} + {})",
                    req.gr_id, inp.po_line_no, accum, inp.quantity_received
                ))
            })?;
            *accum = next_accum;
            let open = po_line.checked_open_qty()?;
            if *accum > open {
                return Err(ErpError::Validation(format!(
                    "goods receipt '{}' line {} qty ({}) exceeds open PO quantity ({})",
                    req.gr_id, inp.po_line_no, accum, open
                )));
            }
        }

        // Cross-check durable store state so a stale handle cannot post duplicate `gr_id`,
        // over-receive beyond `ordered_qty`, or receive against a Cancelled/Closed PO.
        let mut store_events = store.query(&EventFilter {
            company: Some(self.company.clone()),
            aggregate_type: Some("po".to_string()),
            aggregate_id: Some(self.id.clone()),
            ..Default::default()
        })?;
        sort_po_events_causal(&mut store_events);

        let mut store_seen_gr_ids: BTreeSet<String> = BTreeSet::new();
        let mut store_received_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
        for ev in store_events {
            if ev.company != self.company || ev.plant.as_ref() != Some(&self.plant) {
                continue;
            }
            match ev.event_type.as_str() {
                "po.cancelled" => {
                    return Err(ErpError::Validation(format!(
                        "Purchase order {} was cancelled. The receipt cannot be posted.",
                        self.id
                    )));
                }
                "po.closed" => {
                    return Err(ErpError::Validation(format!(
                        "Purchase order {} is closed. The receipt cannot be posted.",
                        self.id
                    )));
                }
                "po.received" => {
                    let p: PoReceivedPayload = serde_json::from_value(ev.payload)?;
                    if p.receipt.gr_id == req.gr_id {
                        return Err(ErpError::Validation(format!(
                            "duplicate goods receipt id '{}' already persisted on PO '{}'",
                            req.gr_id, self.id
                        )));
                    }
                    if !store_seen_gr_ids.insert(p.receipt.gr_id) {
                        continue;
                    }
                    for rl in &p.receipt.lines {
                        if rl.quantity_received <= Decimal::ZERO {
                            continue;
                        }
                        let slot = store_received_by_line
                            .entry(rl.po_line_no)
                            .or_insert(Decimal::ZERO);
                        *slot = slot.checked_add(rl.quantity_received).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "PO '{}' line {} store cumulative received_qty overflow",
                                self.id, rl.po_line_no
                            ))
                        })?;
                    }
                }
                _ => {}
            }
        }
        for po_line in &self.lines {
            let store_rec = store_received_by_line
                .get(&po_line.line_no)
                .copied()
                .unwrap_or(Decimal::ZERO);
            if store_rec != po_line.received_qty {
                return Err(ErpError::Validation(format!(
                    "Purchase order {}, line {} changed. You saw {} received and the order shows {} now. Refresh before posting a receipt.",
                    self.id, po_line.line_no, po_line.received_qty, store_rec
                )));
            }
            if let Some(&add_qty) = pending_by_line.get(&po_line.line_no) {
                let total_after = store_rec.checked_add(add_qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "goods receipt '{}' line {} store cumulative quantity numeric overflow ({} + {})",
                        req.gr_id, po_line.line_no, store_rec, add_qty
                    ))
                })?;
                if total_after > po_line.ordered_qty {
                    return Err(ErpError::Validation(format!(
                        "goods receipt '{}' line {} cumulative qty ({}) exceeds ordered PO quantity ({})",
                        req.gr_id, po_line.line_no, total_after, po_line.ordered_qty
                    )));
                }
            }
        }

        let journal_id =
            journal_entry_id_override.unwrap_or_else(|| format!("JE-GR-{}", req.gr_id));
        let mut gr_lines = Vec::with_capacity(req.lines.len());
        let mut j_lines = Vec::with_capacity(req.lines.len() * 2);
        let mut line_functional_amounts: Vec<(u32, Decimal)> = Vec::with_capacity(req.lines.len());

        for inp in &req.lines {
            let po_line = self
                .lines
                .iter()
                .find(|l| l.line_no == inp.po_line_no)
                .expect("validated above");
            let raw_ext = inp
                .quantity_received
                .checked_mul(po_line.unit_price)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "goods receipt '{}' line {} extended value numeric overflow ({} * {})",
                        req.gr_id, po_line.line_no, inp.quantity_received, po_line.unit_price
                    ))
                })?;
            let ext = Money::new(raw_ext, self.currency).rounded();
            let inv_account = if po_line.wbs_id.is_some() {
                accounts::INVENTORY_Q_STOCK
            } else {
                accounts::INVENTORY_RAW
            };

            let memo = format!(
                "GR {} for PO {} line {} ({})",
                req.gr_id, self.id, po_line.line_no, po_line.part_id
            );

            // Emit balanced DR/CR pair per receipt line so both tx & functional currencies balance exactly.
            let line_fn = if ext.is_positive() {
                let dr = JournalLine::debit(inv_account, ext.amount, self.currency, memo.clone())
                    .try_with_functional(self.functional_currency, fx_rate)?
                    .with_wbs(po_line.wbs_id.clone())
                    .with_part(Some(po_line.part_id.clone()), inp.lot_id.clone());
                let cr = JournalLine::credit(
                    accounts::GR_IR_CLEARING,
                    ext.amount,
                    self.currency,
                    memo,
                )
                .try_with_functional(self.functional_currency, fx_rate)?
                .with_wbs(po_line.wbs_id.clone())
                .with_part(Some(po_line.part_id.clone()), inp.lot_id.clone());
                let fn_amt = cr.functional_credit;
                j_lines.push(dr);
                j_lines.push(cr);
                fn_amt
            } else {
                Decimal::ZERO
            };
            line_functional_amounts.push((po_line.line_no, line_fn));

            gr_lines.push(GoodsReceiptLine {
                po_line_no: po_line.line_no,
                part_id: po_line.part_id.clone(),
                quantity_received: inp.quantity_received,
                unit: po_line.unit,
                unit_price: po_line.unit_price,
                extended_value: ext,
                lot_id: inp.lot_id.clone(),
                wbs_id: po_line.wbs_id.clone(),
                storage_location: inp.storage_location.clone(),
            });
        }

        // If all received lines were $0 samples, emit an explicit zero-value balanced line so
        // JournalEntry::validate_balanced() still has valid structure.
        if j_lines.is_empty() {
            let first = &gr_lines[0];
            let inv_account = if first.wbs_id.is_some() {
                accounts::INVENTORY_Q_STOCK
            } else {
                accounts::INVENTORY_RAW
            };
            let memo = format!("Zero-cost GR {} for PO {}", req.gr_id, self.id);
            j_lines.push(
                JournalLine::debit(inv_account, Decimal::ZERO, self.currency, memo.clone())
                    .try_with_functional(self.functional_currency, fx_rate)?
                    .with_wbs(first.wbs_id.clone())
                    .with_part(Some(first.part_id.clone()), first.lot_id.clone()),
            );
            j_lines.push(
                JournalLine::credit(accounts::GR_IR_CLEARING, Decimal::ZERO, self.currency, memo)
                    .try_with_functional(self.functional_currency, fx_rate)?
                    .with_wbs(first.wbs_id.clone())
                    .with_part(Some(first.part_id.clone()), first.lot_id.clone()),
            );
        }

        let receipt = GoodsReceipt {
            gr_id: req.gr_id.clone(),
            po_id: self.id.clone(),
            company: self.company.clone(),
            plant: self.plant.clone(),
            vendor_id: self.vendor_id.clone(),
            receipt_date: req.receipt_date,
            currency: self.currency,
            delivery_note: req.delivery_note,
            journal_entry_id: journal_id.clone(),
            received_by: actor.id.clone(),
            lines: gr_lines,
        };

        let mut next_lines = self.lines.clone();
        for (line_no, add_qty) in &pending_by_line {
            if let Some(l) = next_lines.iter_mut().find(|l| l.line_no == *line_no) {
                l.received_qty = l.received_qty.checked_add(*add_qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "PO '{}' line {} received_qty numeric overflow ({} + {})",
                        self.id, line_no, l.received_qty, add_qty
                    ))
                })?;
                l.checked_extended_received(self.currency)?;
            }
        }
        let mut all_received = true;
        for l in &next_lines {
            if !l.checked_open_qty()?.is_zero() {
                all_received = false;
                break;
            }
        }
        let all_invoiced = next_lines.iter().all(|l| l.invoiced_qty >= l.received_qty);
        let new_status = if all_received && all_invoiced {
            PoStatus::Invoiced
        } else if all_received {
            PoStatus::Received
        } else {
            PoStatus::PartiallyReceived
        };

        let payload = PoReceivedPayload {
            receipt: receipt.clone(),
            new_status,
            fx_rate_to_functional: Some(fx_rate),
            line_functional_amounts: line_functional_amounts.clone(),
        };
        let mut env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "po",
            &self.id,
            "po.received",
            serde_json::to_value(&payload)?,
        );
        if let Some(id) = event_id_override {
            env.id = id;
        }
        env.causation_id = causation_id;
        env.correlation_id = correlation_id;
        let source_event_id = Some(env.id);

        let journal = JournalEntry {
            id: journal_id,
            company: self.company.clone(),
            posting_date: req.receipt_date,
            document_date: req.receipt_date,
            period: FiscalPeriod::from_date(req.receipt_date),
            reference: format!("GR:{}", receipt.gr_id),
            source_event_id,
            reverses_entry_id: None,
            lines: j_lines,
            posted_by: actor.id.clone(),
        };
        journal.validate_balanced()?;
        receipt.total_value()?;

        let base_received_by_line: Vec<(u32, Decimal)> = self
            .lines
            .iter()
            .map(|l| (l.line_no, l.received_qty))
            .collect();
        let expected_po_id = self.id.clone();
        let expected_company = self.company.clone();
        let expected_plant = self.plant.clone();
        let expected_gr_id = receipt.gr_id.clone();
        let validated_receipt = receipt.clone();

        Ok(PreparedGoodsReceipt {
            event: env,
            receipt,
            journal,
            validated_receipt,
            next_lines,
            new_status,
            fx_rate,
            line_functional_amounts,
            base_received_by_line,
            expected_po_id,
            expected_company,
            expected_plant,
            expected_gr_id,
        })
    }

    /// Applies an already-persisted [`PreparedGoodsReceipt`] to the in-memory `PurchaseOrder`,
    /// failing closed on PO identity mismatch, receipt tampering, duplicate `gr_id`, or stale pre-receipt baseline.
    pub fn apply_prepared_receipt(&mut self, prepared: &PreparedGoodsReceipt) -> ErpResult<()> {
        if prepared.receipt != prepared.validated_receipt {
            return Err(ErpError::Validation(format!(
                "prepared goods receipt '{}' was modified after preparation for PO '{}'",
                prepared.expected_gr_id, prepared.expected_po_id
            )));
        }
        if prepared.receipt.po_id != prepared.expected_po_id
            || prepared.receipt.company != prepared.expected_company
            || prepared.receipt.plant != prepared.expected_plant
            || prepared.receipt.gr_id != prepared.expected_gr_id
        {
            return Err(ErpError::Validation(format!(
                "prepared goods receipt '{}' metadata does not match its validated identity for PO '{}'",
                prepared.expected_gr_id, prepared.expected_po_id
            )));
        }
        if prepared.receipt.po_id != self.id
            || prepared.receipt.company != self.company
            || prepared.receipt.plant != self.plant
        {
            return Err(ErpError::Validation(format!(
                "prepared goods receipt '{}' belongs to PO '{}' ({}/{}), cannot apply to PO '{}' ({}/{})",
                prepared.receipt.gr_id,
                prepared.receipt.po_id,
                prepared.receipt.company,
                prepared.receipt.plant,
                self.id,
                self.company,
                self.plant
            )));
        }
        if self.vendor_id != prepared.receipt.vendor_id {
            return Err(ErpError::Validation(format!(
                "prepared goods receipt '{}' vendor '{}' does not match PO '{}' vendor '{}'",
                prepared.receipt.gr_id, prepared.receipt.vendor_id, self.id, self.vendor_id
            )));
        }
        if self.currency != prepared.receipt.currency {
            return Err(ErpError::Validation(format!(
                "prepared goods receipt '{}' currency {} does not match PO '{}' currency {}",
                prepared.receipt.gr_id, prepared.receipt.currency, self.id, self.currency
            )));
        }
        if !matches!(self.status, PoStatus::Approved | PoStatus::PartiallyReceived) {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {}. Receipt {} cannot be posted.",
                self.id, self.status, prepared.receipt.gr_id
            )));
        }
        if self.receipts.iter().any(|r| r.gr_id == prepared.receipt.gr_id) {
            return Err(ErpError::Validation(format!(
                "duplicate goods receipt id '{}' already applied to PO '{}'",
                prepared.receipt.gr_id, self.id
            )));
        }
        let current_baseline: Vec<(u32, Decimal)> = self
            .lines
            .iter()
            .map(|l| (l.line_no, l.received_qty))
            .collect();
        if current_baseline != prepared.base_received_by_line {
            return Err(ErpError::Validation(format!(
                "stale prepared goods receipt '{}' for PO '{}': line received quantities changed since preparation",
                prepared.receipt.gr_id, self.id
            )));
        }
        let lines_consistent = self.lines.len() == prepared.next_lines.len()
            && self
                .lines
                .iter()
                .zip(prepared.next_lines.iter())
                .all(|(cur, nxt)| {
                    cur.line_no == nxt.line_no
                        && cur.part_id == nxt.part_id
                        && cur.unit == nxt.unit
                        && cur.unit_price == nxt.unit_price
                        && cur.wbs_id == nxt.wbs_id
                        && cur.ordered_qty == nxt.ordered_qty
                        && cur.invoiced_qty == nxt.invoiced_qty
                });
        if !lines_consistent {
            return Err(ErpError::Validation(format!(
                "stale prepared goods receipt '{}' for PO '{}': PO line state diverged since preparation",
                prepared.receipt.gr_id, self.id
            )));
        }

        self.lines = prepared.next_lines.clone();
        self.status = prepared.new_status;
        self.receipts.push(prepared.validated_receipt.clone());
        record_po_gr_meta(
            self,
            &prepared.validated_receipt.gr_id,
            prepared.fx_rate,
            prepared.line_functional_amounts.clone(),
        );
        Ok(())
    }

    /// Posts a partial or full Goods Receipt against an approved/partially-received PO and emits
    /// a balanced `DR Inventory Raw (1300) [or Q-Stock (1330) if WBS] / CR GR-IR Clearing (2110)` journal entry.
    pub fn receive_goods(
        &mut self,
        req: GoodsReceiptRequest,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<(GoodsReceipt, JournalEntry)> {
        let prepared =
            self.prepare_receive_goods(req, actor, store, writer_id, None, None, None, None)?;
        store.append(std::slice::from_ref(&prepared.event))?;
        self.apply_prepared_receipt(&prepared)?;
        Ok((prepared.receipt, prepared.journal))
    }
}

impl PurchaseOrder {

    /// Applies an invoice match update and persists `po.invoice_matched`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_invoice_match(
        &mut self,
        invoice_id: &str,
        line_qtys: &[(u32, Decimal)],
        line_cleared_gr_qtys: &[(u32, Decimal)],
        journal_entry_id: &str,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        let mut next_lines = self.lines.clone();
        for (line_no, qty) in line_qtys {
            if let Some(l) = next_lines.iter_mut().find(|l| l.line_no == *line_no) {
                l.invoiced_qty = l.invoiced_qty.checked_add(*qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "PO '{}' line {} invoiced_qty numeric overflow ({} + {})",
                        self.id, line_no, l.invoiced_qty, qty
                    ))
                })?;
            }
        }
        let all_received = next_lines.iter().all(|l| l.open_qty().is_zero());
        let all_invoiced = next_lines.iter().all(|l| l.invoiced_qty >= l.received_qty);
        let new_status = if all_received && all_invoiced {
            PoStatus::Invoiced
        } else {
            self.status
        };

        let payload = PoInvoiceMatchedPayload {
            invoice_id: invoice_id.to_string(),
            line_invoiced_qtys: line_qtys.to_vec(),
            line_cleared_gr_qtys: line_cleared_gr_qtys.to_vec(),
            new_status,
            journal_entry_id: journal_entry_id.to_string(),
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "po",
            &self.id,
            "po.invoice_matched",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        self.lines = next_lines;
        self.status = new_status;
        record_po_matched_invoice_meta(self, invoice_id, line_cleared_gr_qtys);
        Ok(appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("po.invoice_matched event was not appended".into()))?)
    }

    /// Loads durable GR/IR metadata, cleared GR quantities, and matched invoice IDs for this PO
    /// strictly from `store` (never leaking process-global state across forked stores).
    pub(crate) fn load_gr_ir_meta_from_store(&self, store: &dyn EventStore) -> ErpResult<PoGrIrMetadata> {
        let mut events = store.query(&EventFilter {
            company: Some(self.company.clone()),
            aggregate_type: Some("po".to_string()),
            aggregate_id: Some(self.id.clone()),
            ..Default::default()
        })?;
        sort_po_events_causal(&mut events);
        let mut meta = PoGrIrMetadata::default();
        let mut cum_received_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
        let mut seen_gr_ids: BTreeSet<String> = BTreeSet::new();
        for ev in events {
            if ev.company != self.company || ev.plant.as_ref() != Some(&self.plant) {
                continue;
            }
            match ev.event_type.as_str() {
                "po.received" => {
                    let p: PoReceivedPayload = serde_json::from_value(ev.payload)?;
                    if p.receipt.gr_id.trim().is_empty() || !seen_gr_ids.insert(p.receipt.gr_id.clone())
                    {
                        continue;
                    }
                    for rl in &p.receipt.lines {
                        if rl.quantity_received <= Decimal::ZERO {
                            continue;
                        }
                        let slot = cum_received_by_line
                            .entry(rl.po_line_no)
                            .or_insert(Decimal::ZERO);
                        *slot = slot.checked_add(rl.quantity_received).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "PO '{}' line {} cumulative received_qty replay overflow",
                                self.id, rl.po_line_no
                            ))
                        })?;
                    }
                    if let Some(fx) = p.fx_rate_to_functional {
                        meta.gr_fx_and_fn
                            .insert(p.receipt.gr_id.clone(), (fx, p.line_functional_amounts));
                    }
                }
                "po.invoice_matched" => {
                    let p: PoInvoiceMatchedPayload = serde_json::from_value(ev.payload)?;
                    if !meta.matched_invoice_ids.insert(p.invoice_id) {
                        continue;
                    }
                    if !p.line_cleared_gr_qtys.is_empty() {
                        for (line_no, cleared_q) in p.line_cleared_gr_qtys {
                            let slot = meta
                                .cleared_gr_qty_by_line
                                .entry(line_no)
                                .or_insert(Decimal::ZERO);
                            *slot = slot.checked_add(cleared_q).ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "PO '{}' line {} cleared_gr_qty replay overflow",
                                    self.id, line_no
                                ))
                            })?;
                        }
                    } else {
                        for (line_no, inv_q) in p.line_invoiced_qtys {
                            let rec = cum_received_by_line
                                .get(&line_no)
                                .copied()
                                .unwrap_or(Decimal::ZERO);
                            let entry = meta
                                .cleared_gr_qty_by_line
                                .entry(line_no)
                                .or_insert(Decimal::ZERO);
                            let remaining = rec.checked_sub(*entry).ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "PO '{}' line {} uncleared_gr_qty replay overflow",
                                    self.id, line_no
                                ))
                            })?;
                            let add = remaining.max(Decimal::ZERO).min(inv_q);
                            *entry = entry.checked_add(add).ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "PO '{}' line {} cleared_gr_qty replay overflow",
                                    self.id, line_no
                                ))
                            })?;
                        }
                    }
                }
                "po.landed_cost_capitalized" => {
                    let p: PoLandedCostCapitalizedPayload = serde_json::from_value(ev.payload)?;
                    apply_landed_cost_capitalized_to_meta(&mut meta, &p);
                }
                "po.landed_cost_invoiced" => {
                    let p: PoLandedCostInvoicedPayload = serde_json::from_value(ev.payload)?;
                    meta.invoiced_landed_charge_ids.insert(p.charge_id);
                }
                _ => {}
            }
        }
        Ok(meta)
    }

    /// Closes an `Invoiced` Purchase Order and emits `po.closed`.
    pub fn close(
        &mut self,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::ApprovePo, &self.company, Some(&self.plant))?;
        if self.status != PoStatus::Invoiced {
            return Err(ErpError::Validation(format!(
                "Purchase order {} is {}. Match the invoice before closing the order.",
                self.id, self.status
            )));
        }
        let payload = PoClosedPayload {
            closed_by: actor.id.clone(),
            closed_at: Utc::now(),
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "po",
            &self.id,
            "po.closed",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        self.status = PoStatus::Closed;
        Ok(appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("po.closed event was not appended".into()))?)
    }

    pub fn total_ordered(&self) -> ErpResult<Money> {
        let mut total = Money::zero(self.currency);
        for l in &self.lines {
            total = total.checked_add(l.checked_extended_ordered(self.currency)?)?;
        }
        Ok(total.rounded())
    }

    pub fn total_received(&self) -> ErpResult<Money> {
        let mut total = Money::zero(self.currency);
        for l in &self.lines {
            total = total.checked_add(l.checked_extended_received(self.currency)?)?;
        }
        Ok(total.rounded())
    }

    /// Reconstructs a [`PurchaseOrder`] deterministically from `EventStore` history for `company`.
    pub fn replay_from_store_for_company(
        store: &dyn EventStore,
        company: &CompanyCode,
        po_id: &str,
    ) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            aggregate_id: Some(po_id.to_string()),
            ..Default::default()
        })?;
        Self::replay_events(events, po_id)
    }

    /// Reconstructs a [`PurchaseOrder`] deterministically from `EventStore` history.
    pub fn replay_from_store(store: &dyn EventStore, po_id: &str) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            aggregate_type: Some("po".to_string()),
            aggregate_id: Some(po_id.to_string()),
            ..Default::default()
        })?;
        let companies: BTreeSet<CompanyCode> = events.iter().map(|e| e.company.clone()).collect();
        if companies.len() > 1 {
            let names: Vec<String> = companies.into_iter().map(|c| c.to_string()).collect();
            return Err(ErpError::Validation(format!(
                "ambiguous PO '{po_id}' exists in multiple companies ({}); call replay_from_store_for_company",
                names.join(", ")
            )));
        }
        Self::replay_events(events, po_id)
    }

    fn derive_status(&self, is_closed: bool, is_cancelled: bool) -> PoStatus {
        if is_cancelled {
            return PoStatus::Cancelled;
        }
        if is_closed {
            return PoStatus::Closed;
        }
        let all_received =
            !self.lines.is_empty() && self.lines.iter().all(|l| l.open_qty().is_zero());
        let any_received = !self.receipts.is_empty()
            || self.lines.iter().any(|l| l.received_qty > Decimal::ZERO);
        let all_invoiced =
            !self.lines.is_empty() && self.lines.iter().all(|l| l.invoiced_qty >= l.received_qty);
        if all_received && all_invoiced {
            PoStatus::Invoiced
        } else if all_received {
            PoStatus::Received
        } else if any_received {
            PoStatus::PartiallyReceived
        } else if self.approved_by.is_some() {
            PoStatus::Approved
        } else {
            PoStatus::Draft
        }
    }

    fn replay_events(mut events: Vec<EventEnvelope>, po_id: &str) -> ErpResult<Self> {
        sort_po_events_causal(&mut events);

        // Initialize from the earliest valid `po.drafted` event first so backdated/same-day
        // `po.received` events are never dropped when stores return events ordered by `occurred_at`.
        let mut po_opt: Option<Self> = None;
        for ev in &events {
            if ev.event_type != "po.drafted" {
                continue;
            }
            let drafted: Self = serde_json::from_value(ev.payload.clone())?;
            if ev.company != drafted.company || ev.plant.as_ref() != Some(&drafted.plant) {
                continue;
            }
            po_opt = Some(drafted);
            break;
        }
        let mut po = po_opt.ok_or_else(|| {
            ErpError::NotFound(format!("Purchase order {po_id} was not found."))
        })?;

        let mut is_closed = false;
        let mut is_cancelled = false;
        let mut seen_gr_ids: BTreeSet<String> = po.receipts.iter().map(|r| r.gr_id.clone()).collect();
        let mut replayed_meta = PoGrIrMetadata::default();
        po.status = po.derive_status(is_closed, is_cancelled);

        for ev in events {
            if ev.event_type == "po.drafted" {
                // Never allow a subsequent `po.drafted` event to overwrite an already-drafted
                // PO or wipe its `invoiced_qty` / `matched_invoice_ids`.
                continue;
            }
            if ev.company != po.company || ev.plant.as_ref() != Some(&po.plant) {
                continue;
            }
            match ev.event_type.as_str() {
                "po.approved" => {
                    if po.status != PoStatus::Draft {
                        continue;
                    }
                    let p: PoApprovedPayload = serde_json::from_value(ev.payload)?;
                    po.approved_by = Some(p.approved_by);
                    po.approved_at = Some(p.approved_at);
                    po.status = po.derive_status(is_closed, is_cancelled);
                }
                "po.received" => {
                    if !matches!(po.status, PoStatus::Approved | PoStatus::PartiallyReceived) {
                        continue;
                    }
                    let p: PoReceivedPayload = serde_json::from_value(ev.payload)?;
                    if p.receipt.gr_id.trim().is_empty()
                        || seen_gr_ids.contains(&p.receipt.gr_id)
                        || p.receipt.po_id != po.id
                        || p.receipt.company != po.company
                        || p.receipt.plant != po.plant
                        || p.receipt.lines.is_empty()
                    {
                        continue;
                    }
                    let mut pending_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
                    let mut valid_receipt = true;
                    for gl in &p.receipt.lines {
                        if gl.quantity_received <= Decimal::ZERO {
                            valid_receipt = false;
                            break;
                        }
                        if !po.lines.iter().any(|l| l.line_no == gl.po_line_no) {
                            valid_receipt = false;
                            break;
                        }
                        let slot = pending_by_line.entry(gl.po_line_no).or_insert(Decimal::ZERO);
                        *slot = slot.checked_add(gl.quantity_received).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "PO '{}' line {} received_qty replay overflow",
                                po_id, gl.po_line_no
                            ))
                        })?;
                    }
                    if !valid_receipt {
                        continue;
                    }
                    for (line_no, add_qty) in &pending_by_line {
                        let po_line = po
                            .lines
                            .iter()
                            .find(|l| l.line_no == *line_no)
                            .expect("validated above");
                        let next_qty =
                            po_line.received_qty.checked_add(*add_qty).ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "PO '{}' line {} received_qty replay overflow",
                                    po_id, line_no
                                ))
                            })?;
                        if next_qty > po_line.ordered_qty {
                            valid_receipt = false;
                            break;
                        }
                    }
                    if !valid_receipt {
                        continue;
                    }
                    for (line_no, add_qty) in pending_by_line {
                        if let Some(l) = po.lines.iter_mut().find(|l| l.line_no == line_no) {
                            l.received_qty =
                                l.received_qty.checked_add(add_qty).ok_or_else(|| {
                                    ErpError::Validation(format!(
                                        "PO '{}' line {} received_qty replay overflow",
                                        po_id, line_no
                                    ))
                                })?;
                        }
                    }
                    let gr_id = p.receipt.gr_id.clone();
                    seen_gr_ids.insert(gr_id.clone());
                    let fx = p.fx_rate_to_functional.unwrap_or(po.fx_rate_to_functional);
                    let line_fns = p.line_functional_amounts;
                    po.receipts.push(p.receipt);
                    po.status = po.derive_status(is_closed, is_cancelled);
                    replayed_meta.gr_fx_and_fn.insert(gr_id, (fx, line_fns));
                }
                "po.invoice_matched" => {
                    if !matches!(
                        po.status,
                        PoStatus::PartiallyReceived | PoStatus::Received | PoStatus::Invoiced
                    ) {
                        continue;
                    }
                    let p: PoInvoiceMatchedPayload = serde_json::from_value(ev.payload)?;
                    if !replayed_meta.matched_invoice_ids.insert(p.invoice_id) {
                        continue;
                    }
                    for (line_no, qty) in p.line_invoiced_qtys {
                        if let Some(l) = po.lines.iter_mut().find(|l| l.line_no == line_no) {
                            l.invoiced_qty =
                                l.invoiced_qty.checked_add(qty).ok_or_else(|| {
                                    ErpError::Validation(format!(
                                        "PO '{}' line {} invoiced_qty replay overflow",
                                        po_id, line_no
                                    ))
                                })?;
                        }
                    }
                    for (line_no, q) in &p.line_cleared_gr_qtys {
                        let slot = replayed_meta
                            .cleared_gr_qty_by_line
                            .entry(*line_no)
                            .or_insert(Decimal::ZERO);
                        *slot = slot.checked_add(*q).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "PO '{}' line {} cleared_gr_qty replay overflow",
                                po_id, line_no
                            ))
                        })?;
                    }
                    po.status = po.derive_status(is_closed, is_cancelled);
                }
                "po.updated" => {
                    if !matches!(
                        po.status,
                        PoStatus::Draft | PoStatus::Approved | PoStatus::PartiallyReceived
                    ) {
                        continue;
                    }
                    let p: PoUpdatedPayload = serde_json::from_value(ev.payload)?;
                    if let Some(fx) = p.update.fx_rate_to_functional
                        && fx > Decimal::ZERO
                    {
                        po.fx_rate_to_functional = fx;
                    }
                    for rm_no in &p.update.remove_line_nos {
                        if let Some(idx) = po.lines.iter().position(|l| l.line_no == *rm_no)
                            && po.lines[idx].received_qty.is_zero()
                            && po.lines[idx].invoiced_qty.is_zero()
                            && po.lines.len() > 1
                        {
                            po.lines.remove(idx);
                        }
                    }
                    for lu in &p.update.line_updates {
                        if let Some(line) = po.lines.iter_mut().find(|l| l.line_no == lu.line_no) {
                            if let Some(qty) = lu.ordered_qty
                                && qty > Decimal::ZERO
                                && qty >= line.received_qty
                            {
                                line.ordered_qty = qty;
                            }
                            if let Some(price) = lu.unit_price
                                && price >= Decimal::ZERO
                                && line.received_qty.is_zero()
                            {
                                line.unit_price = price;
                            }
                            if let Some(exp) = lu.expected_delivery {
                                line.expected_delivery = exp;
                            }
                            if let Some(ref desc) = lu.description {
                                line.description = desc.clone();
                            }
                            if let Some(ref wbs_opt) = lu.wbs_id
                                && line.received_qty.is_zero()
                            {
                                line.wbs_id = wbs_opt.clone();
                            }
                        }
                    }
                    for add in p.update.add_lines {
                        if add.ordered_qty > Decimal::ZERO
                            && add.unit_price >= Decimal::ZERO
                            && add.received_qty.is_zero()
                            && add.invoiced_qty.is_zero()
                            && !po.lines.iter().any(|l| l.line_no == add.line_no)
                        {
                            po.lines.push(add);
                        }
                    }
                    po.status = po.derive_status(is_closed, is_cancelled);
                }
                "po.rescheduled" => {
                    if !matches!(
                        po.status,
                        PoStatus::Draft | PoStatus::Approved | PoStatus::PartiallyReceived
                    ) {
                        continue;
                    }
                    let p: PoRescheduledPayload = serde_json::from_value(ev.payload)?;
                    for lr in &p.line_reschedules {
                        if let Some(line) = po.lines.iter_mut().find(|l| l.line_no == lr.line_no) {
                            line.expected_delivery = Some(lr.new_expected_delivery);
                        }
                    }
                }
                "po.landed_cost_capitalized" => {
                    let p: PoLandedCostCapitalizedPayload = serde_json::from_value(ev.payload)?;
                    apply_landed_cost_capitalized_to_meta(&mut replayed_meta, &p);
                }
                "po.landed_cost_invoiced" => {
                    let p: PoLandedCostInvoicedPayload = serde_json::from_value(ev.payload)?;
                    replayed_meta.invoiced_landed_charge_ids.insert(p.charge_id);
                }
                "po.closed" => {
                    if po.status != PoStatus::Invoiced {
                        continue;
                    }
                    let _p: PoClosedPayload = serde_json::from_value(ev.payload)?;
                    is_closed = true;
                    po.status = po.derive_status(is_closed, is_cancelled);
                }
                "po.cancelled" => {
                    if !matches!(po.status, PoStatus::Draft | PoStatus::Approved)
                        || !po.receipts.is_empty()
                        || po.lines.iter().any(|l| l.received_qty > Decimal::ZERO)
                    {
                        continue;
                    }
                    let p: PoCancelledPayload = serde_json::from_value(ev.payload)?;
                    is_cancelled = true;
                    po.cancel_reason = Some(p.reason);
                    po.status = po.derive_status(is_closed, is_cancelled);
                }
                _ => {}
            }
        }
        replace_po_gr_ir_meta(&po, replayed_meta);
        Ok(po)
    }
}

/// High-level event-sourced procurement lifecycle facade for PO rescheduling and cancellation.
#[derive(Debug, Clone)]
pub struct ProcurementEngine {
    writer_id: String,
}

impl ProcurementEngine {
    pub fn new(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
        }
    }

    /// Replays `po_id`, applies per-line expected delivery reschedules (`po.rescheduled`), and
    /// returns the updated [`PurchaseOrder`] and appended [`EventEnvelope`].
    pub fn reschedule_po(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        po_id: &str,
        line_dates: &[(u32, NaiveDate)],
        reason: impl Into<String>,
        actor: &Actor,
    ) -> ErpResult<(PurchaseOrder, EventEnvelope)> {
        let mut po = PurchaseOrder::replay_from_store_for_company(store, company, po_id)?;
        let ev = po.reschedule(line_dates, reason, actor, store, &self.writer_id)?;
        Ok((po, ev))
    }

    /// Replays `po_id` and reschedules all open lines to `new_expected_delivery` (`po.rescheduled`).
    pub fn reschedule_po_all_lines(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        po_id: &str,
        new_expected_delivery: NaiveDate,
        reason: impl Into<String>,
        actor: &Actor,
    ) -> ErpResult<(PurchaseOrder, EventEnvelope)> {
        let mut po = PurchaseOrder::replay_from_store_for_company(store, company, po_id)?;
        let ev = po.reschedule_all_lines(
            new_expected_delivery,
            reason,
            actor,
            store,
            &self.writer_id,
        )?;
        Ok((po, ev))
    }

    /// Replays `po_id` and cancels it (`po.cancelled`) if no goods have been received.
    pub fn cancel_po(
        &self,
        store: &dyn EventStore,
        company: &CompanyCode,
        po_id: &str,
        reason: impl Into<String>,
        actor: &Actor,
    ) -> ErpResult<(PurchaseOrder, EventEnvelope)> {
        let mut po = PurchaseOrder::replay_from_store_for_company(store, company, po_id)?;
        let ev = po.cancel(reason, actor, store, &self.writer_id)?;
        Ok((po, ev))
    }
}

fn apply_landed_cost_capitalized_to_meta(
    meta: &mut PoGrIrMetadata,
    p: &PoLandedCostCapitalizedPayload,
) {
    if !p.charge_records.is_empty() {
        for rec in &p.charge_records {
            meta.capitalized_landed_charges
                .entry(rec.charge_id.clone())
                .or_insert_with(|| rec.clone());
        }
        return;
    }
    for (idx, (ch_id, credit_acct, amt_tx, amt_fn)) in p.charge_accruals.iter().enumerate() {
        let per_line = if idx == 0 {
            p.line_allocations.clone()
        } else {
            Vec::new()
        };
        meta.capitalized_landed_charges
            .entry(ch_id.clone())
            .or_insert_with(|| CapitalizedChargeRecord {
                charge_id: ch_id.clone(),
                gr_id: p.gr_id.clone(),
                currency: p.currency,
                amount_tx: *amt_tx,
                amount_fn: *amt_fn,
                credit_account: credit_acct.clone(),
                line_allocations: per_line,
            });
    }
}

fn sort_po_events_causal(events: &mut [EventEnvelope]) {
    events.sort_by(|a, b| {
        a.recorded_at
            .cmp(&b.recorded_at)
            .then_with(|| a.seq.unwrap_or(u64::MAX).cmp(&b.seq.unwrap_or(u64::MAX)))
            .then_with(|| a.id.cmp(&b.id))
    });
}
