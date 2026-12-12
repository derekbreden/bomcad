use std::fmt;

use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, ErpResult, PartId, PlantId, Qty, Revision, StorageLocation,
    WbsId,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::routing::{Routing, RoutingId};
use crate::work_center::WorkCenterId;

/// Unique identifier for a shop-floor production / work order (e.g., `WO-2026-0001`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkOrderId(pub String);

impl WorkOrderId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for WorkOrderId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for WorkOrderId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for WorkOrderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Production order lifecycle states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkOrderStatus {
    Planned,
    Released,
    Kitted,
    InProgress,
    Completed,
    Closed,
}

impl WorkOrderStatus {
    pub fn is_open_for_scheduling(self) -> bool {
        matches!(
            self,
            Self::Planned | Self::Released | Self::Kitted | Self::InProgress
        )
    }
}

/// Material component reservation attached to a [`WorkOrder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentReservation {
    pub part_id: PartId,
    pub required_qty: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub issued_qty: Decimal,
    /// Standard unit cost per 1 `required_qty.unit` in the work order's currency.
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_standard_cost: Decimal,
    pub storage_location: StorageLocation,
    /// When true, unissued qty is automatically backflushed during `complete_order`.
    #[serde(default)]
    pub backflush: bool,
}

impl ComponentReservation {
    pub fn remaining_qty(&self) -> Decimal {
        self.required_qty
            .value
            .saturating_sub(self.issued_qty)
            .max(Decimal::ZERO)
    }

    pub fn checked_remaining_qty(&self) -> ErpResult<Decimal> {
        let rem = self
            .required_qty
            .value
            .checked_sub(self.issued_qty)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "component reservation '{}' remaining_qty numeric overflow ({} - {})",
                    self.part_id, self.required_qty.value, self.issued_qty
                ))
            })?;
        Ok(rem.max(Decimal::ZERO))
    }

    pub fn planned_cost(&self) -> Decimal {
        self.required_qty
            .value
            .saturating_mul(self.unit_standard_cost)
    }

    pub fn checked_planned_cost(&self) -> ErpResult<Decimal> {
        self.required_qty
            .value
            .checked_mul(self.unit_standard_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "component reservation '{}' planned cost numeric overflow ({} * {})",
                    self.part_id, self.required_qty.value, self.unit_standard_cost
                ))
            })
    }
}

/// Optional explicit component issue override when calling `issue_kit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitIssueLine {
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    /// Optional actual unit cost override (defaults to reservation's `unit_standard_cost`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_unit_cost: Option<Decimal>,
}

/// Shop-floor operator input for confirming an operation on a [`WorkOrder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationConfirmationInput {
    pub seq: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_labor_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_machine_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub good_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_reason: Option<String>,
    pub confirmed_at: NaiveDate,
}

/// Recorded operation confirmation including calculated labor, machine, and scrap costs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationConfirmation {
    pub seq: u32,
    pub work_center_id: WorkCenterId,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_labor_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_machine_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub good_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_reason: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub labor_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_cost: Decimal,
    pub confirmed_at: NaiveDate,
    pub operator_id: String,
}

/// Planned vs. actual shop-floor time comparison for a [`WorkOrder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderTimeSummary {
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_labor_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_machine_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_variance_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_variance_minutes: Decimal,
}

/// Manufacturing Work Order tracking reservations, WIP costs, confirmations, and lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrder {
    pub id: WorkOrderId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub revision: Revision,
    pub planned_qty: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub completed_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrapped_qty: Decimal,
    pub status: WorkOrderStatus,
    pub routing_id: RoutingId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate: Decimal,
    /// Rolled-up standard cost per finished unit in order `currency`.
    #[serde(with = "rust_decimal::serde::str")]
    pub standard_unit_cost: Decimal,
    pub planned_start: NaiveDate,
    pub planned_due: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_start: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_finish: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    pub reservations: Vec<ComponentReservation>,
    pub confirmations: Vec<OperationConfirmation>,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_material_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_labor_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_machine_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_scrapped_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_completed_fg_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub variance_posted: Decimal,
    /// Exact functional-currency WIP balance tracked across journal postings.
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_functional_balance: Decimal,
}

impl WorkOrder {
    pub fn total_wip_in(&self) -> Decimal {
        self.wip_material_cost
            .saturating_add(self.wip_labor_cost)
            .saturating_add(self.wip_machine_cost)
    }

    pub fn checked_total_wip_in(&self) -> ErpResult<Decimal> {
        self.wip_material_cost
            .checked_add(self.wip_labor_cost)
            .and_then(|v| v.checked_add(self.wip_machine_cost))
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' total WIP input cost numeric overflow",
                    self.id
                ))
            })
    }

    pub fn current_wip_balance(&self) -> Decimal {
        self.total_wip_in()
            .saturating_sub(self.wip_scrapped_cost)
            .saturating_sub(self.wip_completed_fg_cost)
            .saturating_sub(self.variance_posted)
    }

    pub fn checked_current_wip_balance(&self) -> ErpResult<Decimal> {
        self.checked_total_wip_in()?
            .checked_sub(self.wip_scrapped_cost)
            .and_then(|v| v.checked_sub(self.wip_completed_fg_cost))
            .and_then(|v| v.checked_sub(self.variance_posted))
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' WIP balance numeric overflow",
                    self.id
                ))
            })
    }

    pub fn remaining_qty_to_produce(&self) -> Decimal {
        self.planned_qty
            .value
            .saturating_sub(self.completed_qty)
            .saturating_sub(self.scrapped_qty)
            .max(Decimal::ZERO)
    }

    pub fn total_actual_labor_minutes(&self) -> Decimal {
        self.confirmations
            .iter()
            .fold(Decimal::ZERO, |acc, c| acc.saturating_add(c.actual_labor_minutes))
    }

    pub fn total_actual_machine_minutes(&self) -> Decimal {
        self.confirmations
            .iter()
            .fold(Decimal::ZERO, |acc, c| acc.saturating_add(c.actual_machine_minutes))
    }

    pub fn time_summary(&self, routing: &Routing) -> OrderTimeSummary {
        let planned_setup: Decimal = routing
            .operations
            .iter()
            .fold(Decimal::ZERO, |acc, o| acc.saturating_add(o.setup_minutes));
        let planned_run: Decimal = routing.operations.iter().fold(Decimal::ZERO, |acc, o| {
            acc.saturating_add(o.run_minutes_per_unit.saturating_mul(self.planned_qty.value))
        });
        let actual_setup: Decimal = self
            .confirmations
            .iter()
            .fold(Decimal::ZERO, |acc, c| acc.saturating_add(c.actual_setup_minutes));
        let actual_run: Decimal = self
            .confirmations
            .iter()
            .fold(Decimal::ZERO, |acc, c| acc.saturating_add(c.actual_run_minutes));
        let actual_labor = self.total_actual_labor_minutes();
        let actual_machine = self.total_actual_machine_minutes();
        OrderTimeSummary {
            planned_setup_minutes: planned_setup,
            planned_run_minutes: planned_run,
            actual_setup_minutes: actual_setup,
            actual_run_minutes: actual_run,
            actual_labor_minutes: actual_labor,
            actual_machine_minutes: actual_machine,
            setup_variance_minutes: actual_setup.saturating_sub(planned_setup),
            run_variance_minutes: actual_run.saturating_sub(planned_run),
        }
    }
}
