//! Multi-Quantity Job-Shop RFQ Quote Matrix and Award-to-Sales-Order conversion.
//!
//! Evaluates each requested quantity tier (e.g., `1`, `5`, `10`, `25`, `100`) **independently
//! as mutually exclusive options** — amortizing fixed setup and CAM NRE over `N`, pricing
//! outside processes (anodizing, heat-treat, plating) with minimum-lot floors
//! (`max(min_lot, N * per_pc)`), applying scrap allowance and target gross margin, and
//! explicitly prohibiting summation across mutually exclusive quantity tiers.
//!
//! Awarding a single selected tier produces a clean [`SalesOrder`] (wrapped in
//! [`AwardedJobSalesOrder`]) that preserves `customer_po`, `payment_terms_days`, `bill_to`,
//! `ship_to`, and per-line revenue separation between production parts (`4000` Product Revenue)
//! and setup/CAM NRE (`4300` Service Revenue).

use std::collections::BTreeSet;

use chrono::{NaiveDate, TimeDelta, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, Actor, Authorizer, CompanyCode, Currency, CustomerId, ErpError, ErpResult,
    EventEnvelope, EventStore, PartId, Permission, PlantId, Revision, Unit, accounts,
};

use crate::order::{SalesOrder, SalesOrderLine, SalesOrderStatus};

const MINUTES_PER_HOUR: i64 = 60;
const SHOP_HOURS_PER_DAY: i64 = 8;

/// Parametric job-shop cost model for quoting a machined/fabricated part across quantity breaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobQuoteCostModel {
    pub part_id: PartId,
    pub revision: Revision,
    /// Raw material cost per piece including bar-stock saw kerf / bar-end drop.
    #[serde(with = "rust_decimal::serde::str")]
    pub material_per_pc_with_kerf: Decimal,
    /// Fixed machine setup hours per production lot.
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_hours: Decimal,
    /// Fully burdened setup labor & machine rate per hour.
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_rate_per_hr: Decimal,
    /// Flat one-time CAM programming / fixturing NRE cost.
    #[serde(with = "rust_decimal::serde::str")]
    pub cam_nre_flat: Decimal,
    /// Spindle / cycle time in minutes per piece.
    #[serde(with = "rust_decimal::serde::str")]
    pub cycle_minutes_per_pc: Decimal,
    /// Machine run rate per hour.
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_rate_per_hr: Decimal,
    /// Outside process (anodize, heat treat, passivate) minimum lot charge.
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_process_min_lot: Decimal,
    /// Outside process per-piece rate (lot charge is `max(min_lot, N * per_pc)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_process_per_pc: Decimal,
    /// Scrap allowance percentage points in `[0, 100)` (e.g. `5` = 5%).
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_allowance_pct: Decimal,
    /// Target gross margin percentage points in `[0, 100)` (e.g. `35` = 35% gross margin).
    #[serde(with = "rust_decimal::serde::str")]
    pub target_margin_pct: Decimal,
    /// Base lead time in calendar/business days (material procurement + outside process turnaround).
    pub lead_days_base: u32,
}

impl JobQuoteCostModel {
    /// Validates every domain constraint on the cost model before evaluating quantity breaks.
    pub fn validate(&self) -> ErpResult<()> {
        if self.part_id.as_str().trim().is_empty() {
            return Err(ErpError::Validation(
                "JobQuoteCostModel.part_id must not be empty".into(),
            ));
        }
        if self.revision.as_str().trim().is_empty() {
            return Err(ErpError::Validation(
                "JobQuoteCostModel.revision must not be empty".into(),
            ));
        }
        let non_negative_fields = [
            ("material_per_pc_with_kerf", self.material_per_pc_with_kerf),
            ("setup_hours", self.setup_hours),
            ("setup_rate_per_hr", self.setup_rate_per_hr),
            ("cam_nre_flat", self.cam_nre_flat),
            ("cycle_minutes_per_pc", self.cycle_minutes_per_pc),
            ("machine_rate_per_hr", self.machine_rate_per_hr),
            ("outside_process_min_lot", self.outside_process_min_lot),
            ("outside_process_per_pc", self.outside_process_per_pc),
        ];
        for (name, val) in non_negative_fields {
            if val < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "JobQuoteCostModel.{name} cannot be negative, got {val}"
                )));
            }
        }
        let hundred = Decimal::from(100);
        if self.scrap_allowance_pct < Decimal::ZERO || self.scrap_allowance_pct >= hundred {
            return Err(ErpError::Validation(format!(
                "JobQuoteCostModel.scrap_allowance_pct must be in [0, 100), got {}",
                self.scrap_allowance_pct
            )));
        }
        if self.target_margin_pct < Decimal::ZERO || self.target_margin_pct >= hundred {
            return Err(ErpError::Validation(format!(
                "JobQuoteCostModel.target_margin_pct must be in [0, 100), got {}",
                self.target_margin_pct
            )));
        }
        Ok(())
    }
}

/// Independently evaluated pricing and cost breakdown for a single mutually exclusive quantity tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QtyBreakTier {
    pub qty: u32,
    /// Fixed setup + CAM NRE cost for this lot (`setup_hours * setup_rate_per_hr + cam_nre_flat`).
    #[serde(with = "rust_decimal::serde::str")]
    pub nre_cost_total: Decimal,
    /// Amortized setup + CAM NRE cost per piece (`nre_cost_total / qty`).
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_and_nre_cost_per_pc: Decimal,
    /// Direct material cost per piece (with kerf).
    #[serde(with = "rust_decimal::serde::str")]
    pub material_cost_per_pc: Decimal,
    /// Machining run cost per piece (`(cycle_minutes_per_pc / 60) * machine_rate_per_hr`).
    #[serde(with = "rust_decimal::serde::str")]
    pub machining_cost_per_pc: Decimal,
    /// Total outside process lot charge (`max(outside_process_min_lot, qty * outside_process_per_pc)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_process_lot_total: Decimal,
    /// Effective outside process cost per piece (`outside_process_lot_total / qty`).
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_process_cost_per_pc: Decimal,
    /// Scrap allowance cost per piece applied to variable production costs.
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_cost_per_pc: Decimal,
    /// Variable production cost per piece (material + machining + outside process + scrap).
    #[serde(with = "rust_decimal::serde::str")]
    pub variable_unit_cost: Decimal,
    /// Full amortized all-in unit cost (`variable_unit_cost + setup_and_nre_cost_per_pc`), 4dp.
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    /// Total lot cost (`production_lot_cost + nre_cost_total`), 2dp.
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    /// Priced production unit price (excluding NRE, booked to GL `4000` on award), 2dp.
    #[serde(with = "rust_decimal::serde::str")]
    pub production_unit_price: Decimal,
    /// Extended production line total (`production_unit_price * qty`, GL `4000`), 2dp.
    #[serde(with = "rust_decimal::serde::str")]
    pub production_line_total: Decimal,
    /// Separate priced NRE setup & CAM line total (booked to GL `4300` on award), 2dp.
    #[serde(with = "rust_decimal::serde::str")]
    pub nre_charge_total: Decimal,
    /// All-in effective unit price (`tier_total / qty`) for cross-tier quote comparison, 2dp.
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    /// Exact total price for THIS tier option alone (`production_line_total + nre_charge_total`), 2dp.
    #[serde(with = "rust_decimal::serde::str")]
    pub tier_total: Decimal,
    /// Realized gross margin percentage `((tier_total - total_cost) / tier_total) * 100`, 2dp.
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_margin_pct: Decimal,
    /// Estimated lead time in days for this lot size.
    pub lead_days: u32,
}

/// Complete multi-quantity RFQ quote matrix where every tier is a **mutually exclusive option**.
///
/// By construction, this struct contains NO combined cross-tier total so mutually exclusive
/// quantity breaks can never be summed into a bogus quote total.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QtyBreakQuoteMatrix {
    pub part_id: PartId,
    pub revision: Revision,
    pub currency: Currency,
    /// Always `true`: tiers are mutually exclusive purchase options and must never be summed.
    pub mutually_exclusive_options: bool,
    pub cost_model: JobQuoteCostModel,
    /// Ordered ascending by `qty`.
    pub tiers: Vec<QtyBreakTier>,
}

impl QtyBreakQuoteMatrix {
    /// Looks up the independently evaluated tier for `qty`.
    pub fn tier_for_qty(&self, qty: u32) -> Option<&QtyBreakTier> {
        self.tiers.iter().find(|t| t.qty == qty)
    }
}

/// Revenue line classification on an awarded job-shop sales order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobOrderLineKind {
    /// Manufactured part delivery booked to `4000` (`accounts::PRODUCT_REVENUE`).
    Production,
    /// Non-recurring setup / CAM programming fee booked to `4300` (`accounts::SERVICE_REVENUE`).
    Nre,
}

/// Per-line GL revenue account assignment preserving NRE (`4300`) vs Production (`4000`) split.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobOrderLineAccount {
    pub line_no: u32,
    pub part_id: PartId,
    pub kind: JobOrderLineKind,
    pub revenue_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
}

/// Optional organizational/commercial context for [`award_qty_break_to_sales_order_with_context`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobOrderAwardContext {
    pub sales_order_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub currency: Currency,
    pub order_date: NaiveDate,
    pub quote_id: Option<String>,
    pub created_by: String,
}

/// Clean awarded job-shop [`SalesOrder`] preserving `customer_po`, `payment_terms_days`,
/// `bill_to`, `ship_to`, and explicit per-line NRE (`4300`) vs production (`4000`) GL separation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwardedJobSalesOrder {
    pub sales_order: SalesOrder,
    pub selected_qty: u32,
    pub selected_tier: QtyBreakTier,
    pub customer_po: String,
    pub payment_terms_days: u32,
    pub bill_to: String,
    pub ship_to: String,
    pub line_accounts: Vec<JobOrderLineAccount>,
}

impl AwardedJobSalesOrder {
    /// Returns the assigned revenue account (`4000` vs `4300`) for a given SO line number.
    pub fn revenue_account_for_line(&self, line_no: u32) -> Option<&AccountCode> {
        self.line_accounts
            .iter()
            .find(|a| a.line_no == line_no)
            .map(|a| &a.revenue_account)
    }

    /// Total revenue mapped to `4000` Product Revenue.
    pub fn production_revenue_total(&self) -> Decimal {
        self.line_accounts
            .iter()
            .filter(|a| a.kind == JobOrderLineKind::Production)
            .fold(Decimal::ZERO, |acc, a| acc + a.amount)
    }

    /// Total revenue mapped to `4300` Service / NRE Revenue.
    pub fn nre_revenue_total(&self) -> Decimal {
        self.line_accounts
            .iter()
            .filter(|a| a.kind == JobOrderLineKind::Nre)
            .fold(Decimal::ZERO, |acc, a| acc + a.amount)
    }

    /// Persists `so.created` into an [`EventStore`] while preserving `payment_terms_days`,
    /// `bill_to`, `ship_to`, `line_accounts`, and `total_amount` for CQRS projections.
    pub fn persist_to_store(
        &self,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &self.sales_order.company,
            Some(&self.sales_order.plant),
        )?;
        let mut payload = serde_json::to_value(&self.sales_order)?;
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "total_amount".to_string(),
                serde_json::Value::String(self.sales_order.subtotal.to_string()),
            );
            obj.insert(
                "payment_terms_days".to_string(),
                serde_json::json!(self.payment_terms_days),
            );
            obj.insert(
                "bill_to".to_string(),
                serde_json::Value::String(self.bill_to.clone()),
            );
            obj.insert(
                "ship_to".to_string(),
                serde_json::Value::String(self.ship_to.clone()),
            );
            obj.insert(
                "line_accounts".to_string(),
                serde_json::to_value(&self.line_accounts)?,
            );
        }
        let env = EventEnvelope::new(
            self.sales_order.company.clone(),
            Some(self.sales_order.plant.clone()),
            &actor.id,
            writer_id,
            "so",
            &self.sales_order.id,
            "so.created",
            payload,
        );
        let appended = store.append(&[env])?;
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("so.created event was not appended".into()))
    }
}

/// Evaluates a multi-quantity job-shop RFQ matrix where every tier in `qtys` is priced
/// **independently as a mutually exclusive option**.
///
/// - Fixed setup (`setup_hours * setup_rate_per_hr`) and `cam_nre_flat` amortize over `N`.
/// - Outside process is priced per lot as `max(outside_process_min_lot, N * outside_process_per_pc)`.
/// - Scrap allowance (`scrap_allowance_pct`) scales variable production cost (`material + machining + outside`).
/// - Target gross margin (`target_margin_pct`) computes selling price as `cost / (1 - margin_pct / 100)`.
/// - Tiers are sorted ascending and NEVER summed together.
pub fn evaluate_qty_break_matrix(
    model: &JobQuoteCostModel,
    qtys: &[u32],
) -> ErpResult<QtyBreakQuoteMatrix> {
    model.validate()?;
    if qtys.is_empty() {
        return Err(ErpError::Validation(
            "evaluate_qty_break_matrix requires at least one quantity break".into(),
        ));
    }

    let mut unique_qtys = BTreeSet::new();
    for &q in qtys {
        if q == 0 {
            return Err(ErpError::Validation(
                "quantity break tier must be greater than 0".into(),
            ));
        }
        if !unique_qtys.insert(q) {
            return Err(ErpError::Validation(format!(
                "duplicate quantity break tier {q}"
            )));
        }
    }

    let hundred = Decimal::from(100);
    let margin_divisor = (hundred - model.target_margin_pct)
        .checked_div(hundred)
        .ok_or_else(|| ErpError::Validation("margin divisor calculation overflow".into()))?;
    if margin_divisor <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "target_margin_pct must be strictly less than 100".into(),
        ));
    }

    let setup_cost = model
        .setup_hours
        .checked_mul(model.setup_rate_per_hr)
        .ok_or_else(|| ErpError::Validation("setup cost overflow".into()))?;
    let nre_cost_total_raw = setup_cost
        .checked_add(model.cam_nre_flat)
        .ok_or_else(|| ErpError::Validation("setup + CAM NRE overflow".into()))?;

    let cycle_hours_per_pc = model
        .cycle_minutes_per_pc
        .checked_div(Decimal::from(MINUTES_PER_HOUR))
        .ok_or_else(|| ErpError::Validation("cycle hours per piece overflow".into()))?;
    let machining_cost_per_pc_raw = cycle_hours_per_pc
        .checked_mul(model.machine_rate_per_hr)
        .ok_or_else(|| ErpError::Validation("machining cost per piece overflow".into()))?;

    let scrap_rate = model
        .scrap_allowance_pct
        .checked_div(hundred)
        .ok_or_else(|| ErpError::Validation("scrap rate overflow".into()))?;

    let mut tiers = Vec::with_capacity(unique_qtys.len());
    for qty in unique_qtys {
        let qty_dec = Decimal::from(qty);

        let outside_var_total = qty_dec
            .checked_mul(model.outside_process_per_pc)
            .ok_or_else(|| ErpError::Validation("outside process variable cost overflow".into()))?;
        let outside_lot_raw = model.outside_process_min_lot.max(outside_var_total);
        let outside_per_pc_raw = outside_lot_raw
            .checked_div(qty_dec)
            .ok_or_else(|| ErpError::Validation("outside process per-pc division overflow".into()))?;

        let base_var_per_pc = model
            .material_per_pc_with_kerf
            .checked_add(machining_cost_per_pc_raw)
            .and_then(|v| v.checked_add(outside_per_pc_raw))
            .ok_or_else(|| ErpError::Validation("variable unit cost overflow".into()))?;

        let scrap_per_pc_raw = base_var_per_pc
            .checked_mul(scrap_rate)
            .ok_or_else(|| ErpError::Validation("scrap cost overflow".into()))?;
        let variable_unit_cost_raw = base_var_per_pc
            .checked_add(scrap_per_pc_raw)
            .ok_or_else(|| ErpError::Validation("variable cost + scrap overflow".into()))?;

        let setup_nre_per_pc_raw = nre_cost_total_raw
            .checked_div(qty_dec)
            .ok_or_else(|| ErpError::Validation("NRE amortization overflow".into()))?;

        let unit_cost_raw = variable_unit_cost_raw
            .checked_add(setup_nre_per_pc_raw)
            .ok_or_else(|| ErpError::Validation("unit cost overflow".into()))?;

        let production_lot_cost_raw = variable_unit_cost_raw
            .checked_mul(qty_dec)
            .ok_or_else(|| ErpError::Validation("production lot cost overflow".into()))?;
        let total_cost_raw = production_lot_cost_raw
            .checked_add(nre_cost_total_raw)
            .ok_or_else(|| ErpError::Validation("total tier cost overflow".into()))?;

        let production_unit_price_raw = variable_unit_cost_raw
            .checked_div(margin_divisor)
            .ok_or_else(|| ErpError::Validation("production unit price margin overflow".into()))?;
        let production_unit_price = round_dp(production_unit_price_raw, 2);
        let production_line_total = round_dp(
            production_unit_price
                .checked_mul(qty_dec)
                .ok_or_else(|| ErpError::Validation("production line total overflow".into()))?,
            2,
        );

        let nre_charge_total = if nre_cost_total_raw.is_zero() {
            Decimal::ZERO.round_dp(2)
        } else {
            round_dp(
                nre_cost_total_raw
                    .checked_div(margin_divisor)
                    .ok_or_else(|| ErpError::Validation("NRE charge margin overflow".into()))?,
                2,
            )
        };

        let tier_total = production_line_total
            .checked_add(nre_charge_total)
            .ok_or_else(|| ErpError::Validation("tier total overflow".into()))?;
        let unit_price = round_dp(
            tier_total
                .checked_div(qty_dec)
                .ok_or_else(|| ErpError::Validation("effective unit price overflow".into()))?,
            2,
        );
        let total_cost = round_dp(total_cost_raw, 2);

        let gross_margin_pct = if tier_total > Decimal::ZERO {
            let profit = tier_total - total_cost;
            let ratio = profit
                .checked_div(tier_total)
                .and_then(|r| r.checked_mul(hundred))
                .ok_or_else(|| ErpError::Validation("gross margin percentage overflow".into()))?;
            round_dp(ratio, 2)
        } else {
            Decimal::ZERO
        };

        // Shop capacity lead-day scaling: first 8h shift is covered by `lead_days_base`;
        // additional full/partial 8h shifts increment lead time monotonically with lot size.
        let run_hours = cycle_hours_per_pc
            .checked_mul(qty_dec)
            .ok_or_else(|| ErpError::Validation("total run hours overflow".into()))?;
        let total_shop_hours = model
            .setup_hours
            .checked_add(run_hours)
            .ok_or_else(|| ErpError::Validation("total shop hours overflow".into()))?;
        let shop_days_dec = (total_shop_hours / Decimal::from(SHOP_HOURS_PER_DAY)).ceil();
        let shop_days = shop_days_dec.to_u32().unwrap_or(u32::MAX);
        let lead_days = model
            .lead_days_base
            .saturating_add(shop_days.saturating_sub(1));

        tiers.push(QtyBreakTier {
            qty,
            nre_cost_total: round_dp(nre_cost_total_raw, 2),
            setup_and_nre_cost_per_pc: round_dp(setup_nre_per_pc_raw, 4),
            material_cost_per_pc: round_dp(model.material_per_pc_with_kerf, 4),
            machining_cost_per_pc: round_dp(machining_cost_per_pc_raw, 4),
            outside_process_lot_total: round_dp(outside_lot_raw, 2),
            outside_process_cost_per_pc: round_dp(outside_per_pc_raw, 4),
            scrap_cost_per_pc: round_dp(scrap_per_pc_raw, 4),
            variable_unit_cost: round_dp(variable_unit_cost_raw, 4),
            unit_cost: round_dp(unit_cost_raw, 4),
            total_cost,
            production_unit_price,
            production_line_total,
            nre_charge_total,
            unit_price,
            tier_total,
            gross_margin_pct,
            lead_days,
        });
    }

    Ok(QtyBreakQuoteMatrix {
        part_id: model.part_id.clone(),
        revision: model.revision.clone(),
        currency: Currency::USD,
        mutually_exclusive_options: true,
        cost_model: model.clone(),
        tiers,
    })
}

/// One additional outside-processing vendor step (e.g., heat-treat, Type III hard anodize,
/// passivate, NDT) with its own minimum lot floor and per-piece rate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideProcessStep {
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub min_lot_charge: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub per_pc_rate: Decimal,
    #[serde(default)]
    pub lead_days: u32,
}

/// Extended V2 parametric CNC/job-shop cost model preserving [`JobQuoteCostModel`] unchanged (R9).
///
/// Adds dedicated setup rate, unattended/lights-out spindle rate, consumable carbide tooling cost
/// per part, outside-process minimum lot floors (primary + multi-step), explicit material scrap
/// factor, and AS9102 FAI NRE.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobQuoteCostModelV2 {
    pub part_id: PartId,
    pub revision: Revision,
    #[serde(default = "default_usd")]
    pub currency: Currency,
    /// Raw material cost per piece including bar-stock saw kerf / drop.
    #[serde(with = "rust_decimal::serde::str")]
    pub material_per_pc_with_kerf: Decimal,
    /// Fixed machine setup hours per lot.
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_hours: Decimal,
    /// Dedicated setup programmer/technician hourly rate.
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_rate_per_hr: Decimal,
    /// Flat one-time CAM programming / soft-jaw fixturing NRE cost.
    #[serde(with = "rust_decimal::serde::str")]
    pub cam_nre_flat: Decimal,
    /// Optional AS9102 First Article Inspection / CMM programming flat NRE cost.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub fai_nre_flat: Decimal,
    /// Attended machining cycle minutes per piece.
    #[serde(with = "rust_decimal::serde::str")]
    pub cycle_minutes_per_pc: Decimal,
    /// Attended machine + operator run rate per hour.
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_rate_per_hr: Decimal,
    /// Lights-out / unattended spindle minutes per piece (e.g. bar-feeder or pallet pool).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub unattended_spindle_minutes_per_pc: Decimal,
    /// Lights-out / unattended spindle hourly rate (machine overhead without dedicated operator).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub unattended_spindle_rate_per_hr: Decimal,
    /// Consumable tooling / carbide insert wear cost per piece.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub tooling_cost_per_part: Decimal,
    /// Primary outside process minimum lot charge (e.g. `$150` anodize min lot).
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_process_min_lot_charge: Decimal,
    /// Primary outside process per-piece rate.
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_process_per_pc: Decimal,
    /// Optional additional outside-process steps (e.g. heat-treat + passivate).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_outside_processes: Vec<OutsideProcessStep>,
    /// Fractional scrap factor in `[0, 1)` (e.g., `0.05` = 5% scrap/yield allowance).
    #[serde(with = "rust_decimal::serde::str")]
    pub material_scrap_factor: Decimal,
    /// Target gross margin percentage points in `[0, 100)` (e.g., `35` = 35%).
    #[serde(with = "rust_decimal::serde::str")]
    pub target_margin_pct: Decimal,
    /// Base lead time in business/calendar days.
    pub lead_days_base: u32,
}

fn default_usd() -> Currency {
    Currency::USD
}

impl From<JobQuoteCostModel> for JobQuoteCostModelV2 {
    fn from(v1: JobQuoteCostModel) -> Self {
        Self {
            part_id: v1.part_id,
            revision: v1.revision,
            currency: Currency::USD,
            material_per_pc_with_kerf: v1.material_per_pc_with_kerf,
            setup_hours: v1.setup_hours,
            setup_rate_per_hr: v1.setup_rate_per_hr,
            cam_nre_flat: v1.cam_nre_flat,
            fai_nre_flat: Decimal::ZERO,
            cycle_minutes_per_pc: v1.cycle_minutes_per_pc,
            machine_rate_per_hr: v1.machine_rate_per_hr,
            unattended_spindle_minutes_per_pc: Decimal::ZERO,
            unattended_spindle_rate_per_hr: Decimal::ZERO,
            tooling_cost_per_part: Decimal::ZERO,
            outside_process_min_lot_charge: v1.outside_process_min_lot,
            outside_process_per_pc: v1.outside_process_per_pc,
            extra_outside_processes: Vec::new(),
            material_scrap_factor: v1.scrap_allowance_pct / Decimal::from(100),
            target_margin_pct: v1.target_margin_pct,
            lead_days_base: v1.lead_days_base,
        }
    }
}

impl JobQuoteCostModelV2 {
    pub fn validate(&self) -> ErpResult<()> {
        if self.part_id.as_str().trim().is_empty() {
            return Err(ErpError::Validation(
                "JobQuoteCostModelV2.part_id must not be empty".into(),
            ));
        }
        if self.revision.as_str().trim().is_empty() {
            return Err(ErpError::Validation(
                "JobQuoteCostModelV2.revision must not be empty".into(),
            ));
        }
        let non_neg = [
            ("material_per_pc_with_kerf", self.material_per_pc_with_kerf),
            ("setup_hours", self.setup_hours),
            ("setup_rate_per_hr", self.setup_rate_per_hr),
            ("cam_nre_flat", self.cam_nre_flat),
            ("fai_nre_flat", self.fai_nre_flat),
            ("cycle_minutes_per_pc", self.cycle_minutes_per_pc),
            ("machine_rate_per_hr", self.machine_rate_per_hr),
            ("unattended_spindle_minutes_per_pc", self.unattended_spindle_minutes_per_pc),
            ("unattended_spindle_rate_per_hr", self.unattended_spindle_rate_per_hr),
            ("tooling_cost_per_part", self.tooling_cost_per_part),
            ("outside_process_min_lot_charge", self.outside_process_min_lot_charge),
            ("outside_process_per_pc", self.outside_process_per_pc),
        ];
        for (name, val) in non_neg {
            if val < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "JobQuoteCostModelV2.{name} cannot be negative, got {val}"
                )));
            }
        }
        for step in &self.extra_outside_processes {
            if step.min_lot_charge < Decimal::ZERO || step.per_pc_rate < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "outside process step '{}' charges cannot be negative",
                    step.name
                )));
            }
        }
        if self.material_scrap_factor < Decimal::ZERO || self.material_scrap_factor >= Decimal::ONE {
            return Err(ErpError::Validation(format!(
                "JobQuoteCostModelV2.material_scrap_factor must be in [0, 1), got {}",
                self.material_scrap_factor
            )));
        }
        let hundred = Decimal::from(100);
        if self.target_margin_pct < Decimal::ZERO || self.target_margin_pct >= hundred {
            return Err(ErpError::Validation(format!(
                "JobQuoteCostModelV2.target_margin_pct must be in [0, 100), got {}",
                self.target_margin_pct
            )));
        }
        Ok(())
    }

    /// Projects back to a v1 [`JobQuoteCostModel`] summary (useful for v1 award interop).
    pub fn to_v1_model(&self) -> JobQuoteCostModel {
        JobQuoteCostModel {
            part_id: self.part_id.clone(),
            revision: self.revision.clone(),
            material_per_pc_with_kerf: self.material_per_pc_with_kerf,
            setup_hours: self.setup_hours,
            setup_rate_per_hr: self.setup_rate_per_hr,
            cam_nre_flat: self.cam_nre_flat + self.fai_nre_flat,
            cycle_minutes_per_pc: self.cycle_minutes_per_pc + self.unattended_spindle_minutes_per_pc,
            machine_rate_per_hr: self.machine_rate_per_hr,
            outside_process_min_lot: self.outside_process_min_lot_charge,
            outside_process_per_pc: self.outside_process_per_pc,
            scrap_allowance_pct: self.material_scrap_factor * Decimal::from(100),
            target_margin_pct: self.target_margin_pct,
            lead_days_base: self.lead_days_base,
        }
    }
}

/// Independently evaluated V2 pricing and detailed cost breakdown for one mutually exclusive tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QtyBreakTierV2 {
    pub qty: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub nre_cost_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub fai_nre_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_and_nre_cost_per_pc: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub material_cost_per_pc: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub attended_machining_cost_per_pc: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unattended_spindle_cost_per_pc: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machining_cost_per_pc: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tooling_cost_per_pc: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_process_lot_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_process_cost_per_pc: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_cost_per_pc: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub variable_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub production_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub production_line_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub nre_charge_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tier_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_margin_pct: Decimal,
    pub lead_days: u32,
}

impl QtyBreakTierV2 {
    pub fn to_v1_tier(&self) -> QtyBreakTier {
        QtyBreakTier {
            qty: self.qty,
            nre_cost_total: self.nre_cost_total,
            setup_and_nre_cost_per_pc: self.setup_and_nre_cost_per_pc,
            material_cost_per_pc: self.material_cost_per_pc,
            machining_cost_per_pc: self.machining_cost_per_pc,
            outside_process_lot_total: self.outside_process_lot_total,
            outside_process_cost_per_pc: self.outside_process_cost_per_pc,
            scrap_cost_per_pc: self.scrap_cost_per_pc,
            variable_unit_cost: self.variable_unit_cost,
            unit_cost: self.unit_cost,
            total_cost: self.total_cost,
            production_unit_price: self.production_unit_price,
            production_line_total: self.production_line_total,
            nre_charge_total: self.nre_charge_total,
            unit_price: self.unit_price,
            tier_total: self.tier_total,
            gross_margin_pct: self.gross_margin_pct,
            lead_days: self.lead_days,
        }
    }
}

/// Complete V2 multi-quantity RFQ quote matrix where every tier is a mutually exclusive option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QtyBreakQuoteMatrixV2 {
    pub part_id: PartId,
    pub revision: Revision,
    pub currency: Currency,
    pub mutually_exclusive_options: bool,
    pub cost_model: JobQuoteCostModelV2,
    pub tiers: Vec<QtyBreakTierV2>,
}

impl QtyBreakQuoteMatrixV2 {
    pub fn tier_for_qty(&self, qty: u32) -> Option<&QtyBreakTierV2> {
        self.tiers.iter().find(|t| t.qty == qty)
    }

    pub fn to_v1_matrix(&self) -> QtyBreakQuoteMatrix {
        QtyBreakQuoteMatrix {
            part_id: self.part_id.clone(),
            revision: self.revision.clone(),
            currency: self.currency,
            mutually_exclusive_options: true,
            cost_model: self.cost_model.to_v1_model(),
            tiers: self.tiers.iter().map(QtyBreakTierV2::to_v1_tier).collect(),
        }
    }
}

/// Evaluates a V2 multi-quantity CNC/job-shop quote matrix with dedicated setup rate, unattended
/// lights-out spindle rate, consumable tooling per part, primary + multi-step outside-process
/// minimum lot floors, material scrap factor, and AS9102 FAI NRE.
pub fn evaluate_qty_break_matrix_v2(
    model: &JobQuoteCostModelV2,
    qtys: &[u32],
) -> ErpResult<QtyBreakQuoteMatrixV2> {
    model.validate()?;
    if qtys.is_empty() {
        return Err(ErpError::Validation(
            "evaluate_qty_break_matrix_v2 requires at least one quantity break".into(),
        ));
    }

    let mut unique_qtys = BTreeSet::new();
    for &q in qtys {
        if q == 0 {
            return Err(ErpError::Validation(
                "quantity break tier must be greater than 0".into(),
            ));
        }
        if !unique_qtys.insert(q) {
            return Err(ErpError::Validation(format!(
                "duplicate quantity break tier {q}"
            )));
        }
    }

    let hundred = Decimal::from(100);
    let margin_divisor = (hundred - model.target_margin_pct)
        .checked_div(hundred)
        .ok_or_else(|| ErpError::Validation("margin divisor calculation overflow".into()))?;
    if margin_divisor <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "target_margin_pct must be strictly less than 100".into(),
        ));
    }

    let setup_cost = model
        .setup_hours
        .checked_mul(model.setup_rate_per_hr)
        .ok_or_else(|| ErpError::Validation("setup cost overflow".into()))?;
    let nre_cost_total_raw = setup_cost
        .checked_add(model.cam_nre_flat)
        .and_then(|v| v.checked_add(model.fai_nre_flat))
        .ok_or_else(|| ErpError::Validation("setup + CAM + FAI NRE overflow".into()))?;

    let attended_hrs_per_pc = model
        .cycle_minutes_per_pc
        .checked_div(Decimal::from(MINUTES_PER_HOUR))
        .ok_or_else(|| ErpError::Validation("attended cycle hours overflow".into()))?;
    let attended_machining_per_pc_raw = attended_hrs_per_pc
        .checked_mul(model.machine_rate_per_hr)
        .ok_or_else(|| ErpError::Validation("attended machining cost overflow".into()))?;

    let unattended_hrs_per_pc = model
        .unattended_spindle_minutes_per_pc
        .checked_div(Decimal::from(MINUTES_PER_HOUR))
        .ok_or_else(|| ErpError::Validation("unattended spindle hours overflow".into()))?;
    let unattended_spindle_per_pc_raw = unattended_hrs_per_pc
        .checked_mul(model.unattended_spindle_rate_per_hr)
        .ok_or_else(|| ErpError::Validation("unattended spindle cost overflow".into()))?;

    let total_machining_per_pc_raw = attended_machining_per_pc_raw
        .checked_add(unattended_spindle_per_pc_raw)
        .ok_or_else(|| ErpError::Validation("total machining cost overflow".into()))?;

    let extra_op_lead_days: u32 = model
        .extra_outside_processes
        .iter()
        .fold(0u32, |acc, s| acc.saturating_add(s.lead_days));

    let dp = model.currency.minor_units();
    let mut tiers = Vec::with_capacity(unique_qtys.len());
    for qty in unique_qtys {
        let qty_dec = Decimal::from(qty);

        let primary_var = qty_dec
            .checked_mul(model.outside_process_per_pc)
            .ok_or_else(|| ErpError::Validation("outside process variable cost overflow".into()))?;
        let mut outside_lot_raw = model.outside_process_min_lot_charge.max(primary_var);
        for step in &model.extra_outside_processes {
            let step_var = qty_dec
                .checked_mul(step.per_pc_rate)
                .ok_or_else(|| ErpError::Validation("extra outside process overflow".into()))?;
            let step_lot = step.min_lot_charge.max(step_var);
            outside_lot_raw = outside_lot_raw
                .checked_add(step_lot)
                .ok_or_else(|| ErpError::Validation("outside process lot sum overflow".into()))?;
        }
        let outside_per_pc_raw = outside_lot_raw
            .checked_div(qty_dec)
            .ok_or_else(|| ErpError::Validation("outside process per-pc overflow".into()))?;

        let base_var_per_pc = model
            .material_per_pc_with_kerf
            .checked_add(total_machining_per_pc_raw)
            .and_then(|v| v.checked_add(model.tooling_cost_per_part))
            .and_then(|v| v.checked_add(outside_per_pc_raw))
            .ok_or_else(|| ErpError::Validation("variable unit cost overflow".into()))?;

        let scrap_per_pc_raw = base_var_per_pc
            .checked_mul(model.material_scrap_factor)
            .ok_or_else(|| ErpError::Validation("scrap cost overflow".into()))?;
        let variable_unit_cost_raw = base_var_per_pc
            .checked_add(scrap_per_pc_raw)
            .ok_or_else(|| ErpError::Validation("variable cost + scrap overflow".into()))?;

        let setup_nre_per_pc_raw = nre_cost_total_raw
            .checked_div(qty_dec)
            .ok_or_else(|| ErpError::Validation("NRE amortization overflow".into()))?;
        let unit_cost_raw = variable_unit_cost_raw
            .checked_add(setup_nre_per_pc_raw)
            .ok_or_else(|| ErpError::Validation("unit cost overflow".into()))?;

        let production_lot_cost_raw = variable_unit_cost_raw
            .checked_mul(qty_dec)
            .ok_or_else(|| ErpError::Validation("production lot cost overflow".into()))?;
        let total_cost_raw = production_lot_cost_raw
            .checked_add(nre_cost_total_raw)
            .ok_or_else(|| ErpError::Validation("total tier cost overflow".into()))?;

        let production_unit_price = round_dp(
            variable_unit_cost_raw
                .checked_div(margin_divisor)
                .ok_or_else(|| ErpError::Validation("production unit price margin overflow".into()))?,
            dp,
        );
        let production_line_total = round_dp(
            production_unit_price
                .checked_mul(qty_dec)
                .ok_or_else(|| ErpError::Validation("production line total overflow".into()))?,
            dp,
        );
        let nre_charge_total = if nre_cost_total_raw.is_zero() {
            Decimal::ZERO.round_dp(dp)
        } else {
            round_dp(
                nre_cost_total_raw
                    .checked_div(margin_divisor)
                    .ok_or_else(|| ErpError::Validation("NRE charge margin overflow".into()))?,
                dp,
            )
        };
        let tier_total = production_line_total
            .checked_add(nre_charge_total)
            .ok_or_else(|| ErpError::Validation("tier total overflow".into()))?;
        let unit_price = round_dp(
            tier_total
                .checked_div(qty_dec)
                .ok_or_else(|| ErpError::Validation("effective unit price overflow".into()))?,
            dp,
        );
        let total_cost = round_dp(total_cost_raw, dp);

        let gross_margin_pct = if tier_total > Decimal::ZERO {
            let profit = tier_total - total_cost;
            let ratio = profit
                .checked_div(tier_total)
                .and_then(|r| r.checked_mul(hundred))
                .ok_or_else(|| ErpError::Validation("gross margin pct overflow".into()))?;
            round_dp(ratio, 2)
        } else {
            Decimal::ZERO
        };

        let total_run_hours = (attended_hrs_per_pc + unattended_hrs_per_pc)
            .checked_mul(qty_dec)
            .ok_or_else(|| ErpError::Validation("total run hours overflow".into()))?;
        let total_shop_hours = model
            .setup_hours
            .checked_add(total_run_hours)
            .ok_or_else(|| ErpError::Validation("total shop hours overflow".into()))?;
        let shop_days = (total_shop_hours / Decimal::from(SHOP_HOURS_PER_DAY))
            .ceil()
            .to_u32()
            .unwrap_or(u32::MAX);
        let lead_days = model
            .lead_days_base
            .saturating_add(extra_op_lead_days)
            .saturating_add(shop_days.saturating_sub(1));

        tiers.push(QtyBreakTierV2 {
            qty,
            nre_cost_total: round_dp(nre_cost_total_raw, dp),
            fai_nre_cost: round_dp(model.fai_nre_flat, dp),
            setup_and_nre_cost_per_pc: round_dp(setup_nre_per_pc_raw, 4),
            material_cost_per_pc: round_dp(model.material_per_pc_with_kerf, 4),
            attended_machining_cost_per_pc: round_dp(attended_machining_per_pc_raw, 4),
            unattended_spindle_cost_per_pc: round_dp(unattended_spindle_per_pc_raw, 4),
            machining_cost_per_pc: round_dp(total_machining_per_pc_raw, 4),
            tooling_cost_per_pc: round_dp(model.tooling_cost_per_part, 4),
            outside_process_lot_total: round_dp(outside_lot_raw, dp),
            outside_process_cost_per_pc: round_dp(outside_per_pc_raw, 4),
            scrap_cost_per_pc: round_dp(scrap_per_pc_raw, 4),
            variable_unit_cost: round_dp(variable_unit_cost_raw, 4),
            unit_cost: round_dp(unit_cost_raw, 4),
            total_cost,
            production_unit_price,
            production_line_total,
            nre_charge_total,
            unit_price,
            tier_total,
            gross_margin_pct,
            lead_days,
        });
    }

    Ok(QtyBreakQuoteMatrixV2 {
        part_id: model.part_id.clone(),
        revision: model.revision.clone(),
        currency: model.currency,
        mutually_exclusive_options: true,
        cost_model: model.clone(),
        tiers,
    })
}

/// Converts ONE selected quantity tier from a [`QtyBreakQuoteMatrix`] into an awarded
/// [`AwardedJobSalesOrder`] (containing a canonical [`SalesOrder`]).
///
/// Preserves:
/// - `customer_po` on both the awarded wrapper and `sales_order.customer_po`
/// - `payment_terms_days`, `bill_to`, and `ship_to`
/// - Clean per-line revenue separation:
///   - Line 1: Production parts (`selected_qty` × `production_unit_price`) → GL `4000` (`accounts::PRODUCT_REVENUE`)
///   - Line 2 (when NRE > 0): Setup & CAM NRE (`1` × `nre_charge_total`) → GL `4300` (`accounts::SERVICE_REVENUE`)
#[allow(clippy::too_many_arguments)]
pub fn award_qty_break_to_sales_order(
    matrix: &QtyBreakQuoteMatrix,
    selected_qty: u32,
    customer_id: CustomerId,
    customer_po: impl Into<String>,
    payment_terms_days: u32,
    bill_to: impl Into<String>,
    ship_to: impl Into<String>,
) -> ErpResult<AwardedJobSalesOrder> {
    let today = Utc::now().date_naive();
    let ctx = JobOrderAwardContext {
        sales_order_id: format!("SO-{}-{}-Q{}", matrix.part_id, matrix.revision, selected_qty),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        currency: matrix.currency,
        order_date: today,
        quote_id: Some(format!("RFQ-{}-{}", matrix.part_id, matrix.revision)),
        created_by: "job-quote-award".to_string(),
    };
    award_qty_break_to_sales_order_with_context(
        matrix,
        selected_qty,
        customer_id,
        customer_po,
        payment_terms_days,
        bill_to,
        ship_to,
        ctx,
    )
}

/// Same as [`award_qty_break_to_sales_order`] with explicit company, plant, SO ID, currency, and order date.
#[allow(clippy::too_many_arguments)]
pub fn award_qty_break_to_sales_order_with_context(
    matrix: &QtyBreakQuoteMatrix,
    selected_qty: u32,
    customer_id: CustomerId,
    customer_po: impl Into<String>,
    payment_terms_days: u32,
    bill_to: impl Into<String>,
    ship_to: impl Into<String>,
    ctx: JobOrderAwardContext,
) -> ErpResult<AwardedJobSalesOrder> {
    if customer_id.as_str().trim().is_empty() {
        return Err(ErpError::Validation("customer_id must not be empty".into()));
    }
    let customer_po = customer_po.into();
    if customer_po.trim().is_empty() {
        return Err(ErpError::Validation("customer_po must not be empty".into()));
    }
    let bill_to = bill_to.into();
    if bill_to.trim().is_empty() {
        return Err(ErpError::Validation("bill_to must not be empty".into()));
    }
    let ship_to = ship_to.into();
    if ship_to.trim().is_empty() {
        return Err(ErpError::Validation("ship_to must not be empty".into()));
    }
    if ctx.sales_order_id.trim().is_empty() {
        return Err(ErpError::Validation(
            "sales_order_id must not be empty".into(),
        ));
    }

    let tier = matrix.tier_for_qty(selected_qty).ok_or_else(|| {
        ErpError::NotFound(format!(
            "quantity tier {selected_qty} not found in quote matrix for '{}' rev '{}'",
            matrix.part_id, matrix.revision
        ))
    })?;

    let lead_delta = TimeDelta::try_days(i64::from(tier.lead_days)).ok_or_else(|| {
        ErpError::Validation(format!("lead_days {} out of date range", tier.lead_days))
    })?;
    let requested_delivery_date = ctx
        .order_date
        .checked_add_signed(lead_delta)
        .ok_or_else(|| ErpError::Validation("requested_delivery_date overflow".into()))?;

    let mut lines = Vec::new();
    let mut line_accounts = Vec::new();

    // Line 1: Production machined/fabricated parts -> GL 4000 (Product Revenue)
    lines.push(SalesOrderLine {
        line_no: 1,
        part_id: matrix.part_id.clone(),
        description: format!(
            "{} Rev {} (Qty {} Production)",
            matrix.part_id, matrix.revision, tier.qty
        ),
        ordered_qty: Decimal::from(tier.qty),
        allocated_qty: Decimal::ZERO,
        shipped_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit: Unit::Ea,
        list_unit_price: tier.production_unit_price,
        discount_pct: Decimal::ZERO,
        net_unit_price: tier.production_unit_price,
        line_total: tier.production_line_total,
        commodity_code: Some(accounts::PRODUCT_REVENUE.to_string()),
        wbs_id: None,
        source_plant: Some(ctx.plant.clone()),
        fulfillment_path: None,
        promised_date: Some(requested_delivery_date),
    });
    line_accounts.push(JobOrderLineAccount {
        line_no: 1,
        part_id: matrix.part_id.clone(),
        kind: JobOrderLineKind::Production,
        revenue_account: AccountCode::from(accounts::PRODUCT_REVENUE),
        amount: tier.production_line_total,
    });

    // Line 2: Setup & CAM NRE (only emitted when non-zero) -> GL 4300 (Service Revenue)
    if tier.nre_charge_total > Decimal::ZERO {
        let nre_part = PartId::new(format!("{}-NRE", matrix.part_id));
        lines.push(SalesOrderLine {
            line_no: 2,
            part_id: nre_part.clone(),
            description: format!(
                "{} Rev {} Setup & CAM Programming NRE",
                matrix.part_id, matrix.revision
            ),
            ordered_qty: Decimal::ONE,
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: tier.nre_charge_total,
            discount_pct: Decimal::ZERO,
            net_unit_price: tier.nre_charge_total,
            line_total: tier.nre_charge_total,
            commodity_code: Some(accounts::SERVICE_REVENUE.to_string()),
            wbs_id: None,
            source_plant: Some(ctx.plant.clone()),
            fulfillment_path: None,
            promised_date: Some(requested_delivery_date),
        });
        line_accounts.push(JobOrderLineAccount {
            line_no: 2,
            part_id: nre_part,
            kind: JobOrderLineKind::Nre,
            revenue_account: AccountCode::from(accounts::SERVICE_REVENUE),
            amount: tier.nre_charge_total,
        });
    }

    let sales_order = SalesOrder {
        id: ctx.sales_order_id,
        company: ctx.company,
        plant: ctx.plant,
        customer_id,
        quote_id: ctx.quote_id,
        customer_po: Some(customer_po.clone()),
        currency: ctx.currency,
        functional_currency: ctx.currency,
        fx_rate_to_functional: Decimal::ONE,
        order_date: ctx.order_date,
        requested_delivery_date,
        promised_delivery_date: Some(requested_delivery_date),
        status: SalesOrderStatus::Created,
        lines,
        subtotal: tier.tier_total,
        shipments: Vec::new(),
        invoice_ids: Vec::new(),
        partner_company: None,
        created_by: ctx.created_by,
        created_at: Utc::now(),
    };

    Ok(AwardedJobSalesOrder {
        sales_order,
        selected_qty,
        selected_tier: tier.clone(),
        customer_po,
        payment_terms_days,
        bill_to,
        ship_to,
        line_accounts,
    })
}

fn round_dp(val: Decimal, dp: u32) -> Decimal {
    val.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{InMemoryEventStore, Role};
    use std::str::FromStr;

    fn d(s: &str) -> Decimal {
        Decimal::from_str(s).expect("decimal")
    }

    fn owen_bracket_model() -> JobQuoteCostModel {
        JobQuoteCostModel {
            part_id: PartId::new("BRKT-6061-042"),
            revision: Revision::new("C"),
            material_per_pc_with_kerf: d("18.50"),
            setup_hours: d("2.5"),
            setup_rate_per_hr: d("95.00"),
            cam_nre_flat: d("175.00"),
            cycle_minutes_per_pc: d("12"),
            machine_rate_per_hr: d("110.00"),
            outside_process_min_lot: d("150.00"),
            outside_process_per_pc: d("8.50"),
            scrap_allowance_pct: d("5"),
            target_margin_pct: d("35"),
            lead_days_base: 10,
        }
    }

    #[test]
    fn qty_break_matrix_evaluates_tiers_independently_and_amortizes_nre_and_min_lot() {
        let model = owen_bracket_model();
        let matrix = evaluate_qty_break_matrix(&model, &[100, 1, 25, 5, 10]).expect("matrix");

        assert!(matrix.mutually_exclusive_options);
        let qtys: Vec<u32> = matrix.tiers.iter().map(|t| t.qty).collect();
        assert_eq!(qtys, vec![1, 5, 10, 25, 100]);

        // NRE fixed cost = 2.5 * 95 + 175 = 412.50 across every tier
        for tier in &matrix.tiers {
            assert_eq!(tier.nre_cost_total, d("412.50"));
            assert_eq!(tier.machining_cost_per_pc, d("22.0000"));
            assert_eq!(
                tier.tier_total,
                tier.production_line_total + tier.nre_charge_total
            );
        }

        // Outside process minimum lot $150 binds for Qty 1, 5, 10 and switches to $8.50/pc at Qty 25, 100
        let t1 = matrix.tier_for_qty(1).unwrap();
        let t5 = matrix.tier_for_qty(5).unwrap();
        let t10 = matrix.tier_for_qty(10).unwrap();
        let t25 = matrix.tier_for_qty(25).unwrap();
        let t100 = matrix.tier_for_qty(100).unwrap();

        assert_eq!(t1.outside_process_lot_total, d("150.00"));
        assert_eq!(t5.outside_process_lot_total, d("150.00"));
        assert_eq!(t10.outside_process_lot_total, d("150.00"));
        assert_eq!(t25.outside_process_lot_total, d("212.50")); // 25 * 8.50
        assert_eq!(t100.outside_process_lot_total, d("850.00")); // 100 * 8.50

        // Amortized unit cost & unit price strictly decrease across volume breaks
        assert!(t1.unit_cost > t5.unit_cost);
        assert!(t5.unit_cost > t10.unit_cost);
        assert!(t10.unit_cost > t25.unit_cost);
        assert!(t25.unit_cost > t100.unit_cost);

        assert!(t1.unit_price > t5.unit_price);
        assert!(t5.unit_price > t10.unit_price);
        assert!(t10.unit_price > t25.unit_price);
        assert!(t25.unit_price > t100.unit_price);

        // Gross margin hits target ~35% on every tier
        for tier in &matrix.tiers {
            assert!(
                (tier.gross_margin_pct - d("35")).abs() <= d("0.50"),
                "tier qty {} gross margin {} drifted from 35%",
                tier.qty,
                tier.gross_margin_pct
            );
        }

        // Lead time scales monotonically with lot machine hours
        assert_eq!(t1.lead_days, 10);
        assert!(t100.lead_days > t1.lead_days);

        // Explicitly verify tier totals are NOT summed (each tier stands alone)
        let bogus_sum: Decimal = matrix.tiers.iter().map(|t| t.tier_total).sum();
        assert!(bogus_sum > t100.tier_total);
    }

    #[test]
    fn award_selected_qty_break_preserves_po_terms_addresses_and_gl_4000_vs_4300_split() {
        let model = owen_bracket_model();
        let matrix = evaluate_qty_break_matrix(&model, &[1, 5, 10, 25, 100]).expect("matrix");
        let t25 = matrix.tier_for_qty(25).unwrap().clone();

        let awarded = award_qty_break_to_sales_order(
            &matrix,
            25,
            CustomerId::new("CUST-AERO-01"),
            "PO-AERO-88421",
            30,
            "AeroMech AP, 100 Hangar Way, Wichita, KS 67210",
            "AeroMech Receiving Dock B, 104 Hangar Way, Wichita, KS 67210",
        )
        .expect("award");

        assert_eq!(awarded.selected_qty, 25);
        assert_eq!(awarded.customer_po, "PO-AERO-88421");
        assert_eq!(
            awarded.sales_order.customer_po.as_deref(),
            Some("PO-AERO-88421")
        );
        assert_eq!(awarded.payment_terms_days, 30);
        assert!(awarded.bill_to.contains("Wichita"));
        assert!(awarded.ship_to.contains("Dock B"));

        // SalesOrder subtotal equals ONLY the selected Qty 25 tier total (never summed across tiers!)
        assert_eq!(awarded.sales_order.subtotal, t25.tier_total);
        assert_eq!(awarded.sales_order.lines.len(), 2);

        // Line 1: Production parts -> GL 4000
        assert_eq!(awarded.sales_order.lines[0].ordered_qty, Decimal::from(25));
        assert_eq!(
            awarded.sales_order.lines[0].line_total,
            t25.production_line_total
        );
        assert_eq!(
            awarded.revenue_account_for_line(1),
            Some(&AccountCode::from(accounts::PRODUCT_REVENUE))
        );
        assert_eq!(awarded.production_revenue_total(), t25.production_line_total);

        // Line 2: NRE Setup & CAM -> GL 4300
        assert_eq!(awarded.sales_order.lines[1].ordered_qty, Decimal::ONE);
        assert_eq!(awarded.sales_order.lines[1].line_total, t25.nre_charge_total);
        assert_eq!(
            awarded.revenue_account_for_line(2),
            Some(&AccountCode::from(accounts::SERVICE_REVENUE))
        );
        assert_eq!(awarded.nre_revenue_total(), t25.nre_charge_total);

        // Exact accounting reconciliation: GL 4000 + GL 4300 == SO subtotal
        assert_eq!(
            awarded.production_revenue_total() + awarded.nre_revenue_total(),
            awarded.sales_order.subtotal
        );

        // Persists cleanly to EventStore and replays as canonical SalesOrder
        let store = InMemoryEventStore::new();
        let actor = Actor {
            id: "owen".into(),
            display_name: "Owen".into(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: vec![],
        };
        awarded
            .persist_to_store(&actor, &store, "sales-ui")
            .expect("persist so");
        let replayed =
            SalesOrder::replay_from_store(&store, &awarded.sales_order.id).expect("replay");
        assert_eq!(replayed.customer_po.as_deref(), Some("PO-AERO-88421"));
        assert_eq!(replayed.subtotal, t25.tier_total);
        assert_eq!(replayed.lines.len(), 2);
    }

    #[test]
    fn zero_nre_omits_4300_line_and_validation_rejects_invalid_inputs() {
        let mut model = owen_bracket_model();
        model.setup_hours = Decimal::ZERO;
        model.cam_nre_flat = Decimal::ZERO;
        let matrix = evaluate_qty_break_matrix(&model, &[10]).expect("zero nre matrix");
        let awarded = award_qty_break_to_sales_order(
            &matrix,
            10,
            CustomerId::new("CUST-1"),
            "PO-1",
            15,
            "Bill Addr",
            "Ship Addr",
        )
        .expect("award");
        assert_eq!(awarded.sales_order.lines.len(), 1);
        assert_eq!(awarded.nre_revenue_total(), Decimal::ZERO);
        assert_eq!(
            awarded.revenue_account_for_line(1),
            Some(&AccountCode::from(accounts::PRODUCT_REVENUE))
        );

        assert!(evaluate_qty_break_matrix(&model, &[]).is_err());
        assert!(evaluate_qty_break_matrix(&model, &[0, 10]).is_err());
        assert!(evaluate_qty_break_matrix(&model, &[10, 10]).is_err());
        assert!(award_qty_break_to_sales_order(
            &matrix,
            999,
            CustomerId::new("CUST-1"),
            "PO-1",
            15,
            "Bill",
            "Ship"
        )
        .is_err());

        let mut bad_margin = owen_bracket_model();
        bad_margin.target_margin_pct = d("100");
        assert!(evaluate_qty_break_matrix(&bad_margin, &[1]).is_err());
    }

    #[test]
    fn job_quote_cost_model_v2_supports_unattended_spindle_tooling_min_lot_and_v1_parity() {
        let v1 = owen_bracket_model();
        let m1 = evaluate_qty_break_matrix(&v1, &[1, 10, 50]).unwrap();
        let v2_from_v1 = JobQuoteCostModelV2::from(v1.clone());
        let m2_from_v1 = evaluate_qty_break_matrix_v2(&v2_from_v1, &[1, 10, 50]).unwrap();
        assert_eq!(m2_from_v1.to_v1_matrix().tiers, m1.tiers);

        // Now add unattended lights-out spindle time, carbide tooling/part, FAI NRE, and a 2nd outside op.
        let mut rich = v2_from_v1;
        rich.unattended_spindle_minutes_per_pc = d("30");
        rich.unattended_spindle_rate_per_hr = d("40.00"); // $20/pc unattended spindle
        rich.tooling_cost_per_part = d("4.50");
        rich.fai_nre_flat = d("250.00");
        rich.extra_outside_processes.push(OutsideProcessStep {
            name: "AS9100 Passivate".into(),
            min_lot_charge: d("100.00"),
            per_pc_rate: d("3.00"),
            lead_days: 3,
        });

        let m_rich = evaluate_qty_break_matrix_v2(&rich, &[1, 10, 100]).unwrap();
        let t1 = m_rich.tier_for_qty(1).unwrap();
        let t100 = m_rich.tier_for_qty(100).unwrap();
        assert_eq!(t1.unattended_spindle_cost_per_pc, d("20.0000"));
        assert_eq!(t1.tooling_cost_per_pc, d("4.5000"));
        assert_eq!(t1.fai_nre_cost, d("250.00"));
        assert!(t100.unit_price < t1.unit_price);
        // At qty=100, extra passivate step scales above min_lot ($300 > $100).
        assert!(t100.outside_process_lot_total > t1.outside_process_lot_total);
    }
}
