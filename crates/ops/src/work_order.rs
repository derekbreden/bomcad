use std::fmt;

use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, ErpResult, PartId, PlantId, Qty, Revision, StorageLocation,
    WbsId,
};
pub use bomcad_master::ExecutionOwnership;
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

impl fmt::Display for WorkOrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Planned => "planned",
            Self::Released => "released",
            Self::Kitted => "kitted",
            Self::InProgress => "in progress",
            Self::Completed => "complete",
            Self::Closed => "closed",
        })
    }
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

/// Structured discrete-manufacturing scrap reason category for Pareto & OEE quality losses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrapCategory {
    DimensionalOot,
    SurfaceFinish,
    ToolBreakageChatter,
    MaterialDefect,
    SetupPiece,
    AssemblyError,
    HandlingDamage,
    OutsideProcessDefect,
    Other,
}

impl ScrapCategory {
    pub fn code(self) -> &'static str {
        match self {
            Self::DimensionalOot => "SCR-DIM",
            Self::SurfaceFinish => "SCR-SURF",
            Self::ToolBreakageChatter => "SCR-TOOL",
            Self::MaterialDefect => "SCR-MAT",
            Self::SetupPiece => "SCR-SETUP",
            Self::AssemblyError => "SCR-ASSY",
            Self::HandlingDamage => "SCR-HAND",
            Self::OutsideProcessDefect => "SCR-OSP",
            Self::Other => "SCR-OTHER",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DimensionalOot => "Dimensional out of tolerance",
            Self::SurfaceFinish => "Surface finish defect",
            Self::ToolBreakageChatter => "Tool breakage or chatter",
            Self::MaterialDefect => "Raw material defect",
            Self::SetupPiece => "Setup / first-piece scrap",
            Self::AssemblyError => "Assembly error",
            Self::HandlingDamage => "Handling or transit damage",
            Self::OutsideProcessDefect => "Outside-process defect",
            Self::Other => "Other scrap",
        }
    }
}

fn default_gate_open() -> bool {
    true
}

/// Recorded transfer of confirmed good units from one routing operation to the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationTransfer {
    pub from_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_seq: Option<u32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub transferred_at: NaiveDate,
    pub operator_id: String,
    #[serde(default)]
    pub auto_released: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Input payload for [`crate::OpsEngine::transfer_operation_qty`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationTransferInput {
    pub from_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_seq: Option<u32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub transferred_at: NaiveDate,
    #[serde(default = "default_gate_open")]
    pub gate_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_category: Option<ScrapCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_reason_code: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_category: Option<ScrapCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_reason_code: Option<String>,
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

/// Canonical finite-capacity APS scheduling priority ranks (`0 = Rush`, `1 = High`, `2 = Normal`, `3 = Low`).
pub const PRIORITY_RUSH: u8 = 0;
pub const PRIORITY_HIGH: u8 = 1;
pub const PRIORITY_NORMAL: u8 = 2;
pub const PRIORITY_LOW: u8 = 3;

/// Default APS scheduling priority rank (`Normal = 2`).
pub fn default_priority_rank() -> u8 {
    PRIORITY_NORMAL
}

/// Maps a work-order priority string (`"rush" | "high" | "normal" | "low"`) and `is_rush` flag
/// into a sortable APS priority rank (`0` preempts `1`, `2`, `3`).
pub fn priority_rank_from_label(priority: &str, is_rush: bool) -> u8 {
    let norm = priority.trim();
    if is_rush || norm.eq_ignore_ascii_case("rush") {
        PRIORITY_RUSH
    } else if norm.eq_ignore_ascii_case("high") {
        PRIORITY_HIGH
    } else if norm.eq_ignore_ascii_case("low") {
        PRIORITY_LOW
    } else {
        PRIORITY_NORMAL
    }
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfers: Vec<OperationTransfer>,
    #[serde(default)]
    pub ownership: ExecutionOwnership,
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

/// Only scrap that will not be remade reduces the expected quantity.
pub fn remaining_output(
    ordered: Decimal,
    received: Decimal,
    scrapped: Decimal,
    remake: Decimal,
) -> Decimal {
    let lost = scrapped.saturating_sub(remake).max(Decimal::ZERO);
    ordered.saturating_sub(received).saturating_sub(lost).max(Decimal::ZERO)
}

impl WorkOrder {
    pub fn require_open(&self) -> Result<(), String> {
        if self.status.is_open_for_scheduling() {
            Ok(())
        } else {
            Err(format!(
                "Work order {} is already {}.",
                self.id, self.status
            ))
        }
    }

    pub fn require_released(&self, action: &str) -> Result<(), String> {
        self.require_open()?;
        if self.status == WorkOrderStatus::Planned {
            return Err(format!("Release work order {} before {action}.", self.id));
        }
        Ok(())
    }

    pub fn priority_rank_from_label(priority: &str, is_rush: bool) -> u8 {
        priority_rank_from_label(priority, is_rush)
    }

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

    /// Cumulative confirmed good quantity recorded for a single operation sequence `seq`.
    pub fn confirmed_good_qty_for_op(&self, seq: u32) -> Decimal {
        self.confirmations
            .iter()
            .filter(|c| c.seq == seq)
            .fold(Decimal::ZERO, |acc, c| acc.saturating_add(c.good_qty))
    }

    /// Cumulative confirmed scrap quantity recorded directly on confirmations for operation `seq`.
    pub fn confirmed_scrap_qty_for_op(&self, seq: u32) -> Decimal {
        self.confirmations
            .iter()
            .filter(|c| c.seq == seq)
            .fold(Decimal::ZERO, |acc, c| acc.saturating_add(c.scrap_qty))
    }

    /// Cumulative good quantity released downstream from operation `seq`.
    pub fn released_to_next_qty_for_op(&self, seq: u32) -> Decimal {
        self.transfers
            .iter()
            .filter(|t| t.from_seq == seq)
            .fold(Decimal::ZERO, |acc, t| acc.saturating_add(t.qty))
    }

    /// Cumulative confirmed good quantity at the highest confirmed routing operation without
    /// double-counting across sequential operations.
    pub fn cumulative_confirmed_good_qty(&self) -> Decimal {
        match self.confirmations.iter().map(|c| c.seq).max() {
            Some(max_seq) => self.confirmed_good_qty_for_op(max_seq),
            None => Decimal::ZERO,
        }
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

/// Optional explicit replacement material line requested when scrapping and remaking part(s)
/// (e.g., `+2.375"` of 6061-T6 bar stock cut length for a scrapped CNC part).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacementMaterialInput {
    pub part_id: PartId,
    pub qty: Qty,
    /// Optional standard unit cost override (defaults to existing reservation unit_standard_cost).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unit_standard_cost: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_location: Option<StorageLocation>,
}

/// Emitted replacement material requirement added to a [`WorkOrder`]'s reservations when a part is
/// scrapped and scheduled for remake so the job still delivers full `planned_qty` good parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacementMaterialRequirement {
    pub part_id: PartId,
    pub additional_qty: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_standard_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_cost: Decimal,
    pub storage_location: StorageLocation,
}

/// Input payload for [`crate::OpsEngine::record_scrap_and_remake`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrapAndRemakeInput {
    /// Routing operation sequence where the scrap occurred (accrued WIP through this op is written off).
    pub seq: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_category: Option<ScrapCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_reason_code: Option<String>,
    pub scrap_date: NaiveDate,
    /// Explicit replacement material requirements (e.g. `+2.375 in` bar stock). If empty,
    /// proportional per-unit requirements are auto-derived from the work order's reservations.
    #[serde(default)]
    pub replacement_materials: Vec<ReplacementMaterialInput>,
    /// Optional explicit accrued WIP unit cost through `seq` (if `None`, calculated automatically
    /// from issued material + confirmations with `c.seq <= seq`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub accrued_unit_wip_cost_override: Option<Decimal>,
}

/// Persisted record of a `wo.scrapped_with_remake` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrapRemakeRecord {
    pub work_order_id: WorkOrderId,
    pub seq: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_remake_added: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cumulative_qty_remake: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub material_wip_written_off: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub conversion_wip_written_off: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub accrued_wip_written_off: Decimal,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_category: Option<ScrapCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_reason_code: Option<String>,
    pub date: NaiveDate,
    pub replacement_requirements: Vec<ReplacementMaterialRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
}

/// Summary of remake status on a work order ensuring customer `planned_qty` good parts are delivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderRemakeSummary {
    pub work_order_id: WorkOrderId,
    #[serde(with = "rust_decimal::serde::str")]
    pub target_good_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_remake: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_qty_to_start: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub completed_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrapped_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_good_qty_to_deliver: Decimal,
    pub replacement_requirements: Vec<ReplacementMaterialRequirement>,
}

/// Input to credit a usable material remnant / drop returned from WIP back to stock
/// (`DR 1300 Raw / 1330 Q-Stock`, `CR 1310 WIP`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemnantReturnInput {
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remnant_lot_id: Option<String>,
    pub returned_qty: Qty,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unit_cost: Option<Decimal>,
    pub return_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Persisted record of a `wo.remnant_returned` material drop credit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemnantReturnRecord {
    pub work_order_id: WorkOrderId,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remnant_lot_id: Option<String>,
    pub returned_qty: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit_value: Decimal,
    pub return_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
}

/// Input for sending WIP parts out to an outside-processing subcontractor (`DR 1315 / CR 1310`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideProcessSendInput {
    pub work_order_id: WorkOrderId,
    pub seq: u32,
    pub vendor_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    /// WIP value physically transferred to subcontractor custody (`1315 INVENTORY_AT_SUBCONTRACTOR`).
    #[serde(with = "rust_decimal::serde::str")]
    pub transferred_wip_value: Decimal,
    pub sent_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_spec: Option<String>,
}

/// Input for receiving processed parts back from an outside-processing subcontractor
/// (`DR 1310 / CR 1315` for returned WIP + `DR 5020 SUBCONTRACT_COGS / CR 2110 GR_IR_CLEARING`
/// for the actual outside processing fee).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideProcessReceiptInput {
    pub work_order_id: WorkOrderId,
    pub seq: u32,
    pub vendor_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_received: Decimal,
    /// Actual outside-processing invoice/service cost (`5020 SUBCONTRACT_COGS`).
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_service_cost: Decimal,
    /// WIP custody value returned from `1315 INVENTORY_AT_SUBCONTRACTOR` back to `1310 INVENTORY_WIP`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub release_wip_at_subcontractor: Option<Decimal>,
    pub received_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_invoice_ref: Option<String>,
}

/// Persisted outside-processing send/receive record for job costing & traceability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideProcessRecord {
    pub work_order_id: WorkOrderId,
    pub seq: u32,
    pub vendor_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_transferred_to_subcontractor: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_returned_from_subcontractor: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub outside_service_cost: Decimal,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_invoice_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
}

/// Recorded cancellation metadata for a work order closed via `wo.cancelled`.
/// Stored in `OpsEngine::cancelled_orders` so `WorkOrderStatus` keeps its exact enum variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderCancellation {
    pub work_order_id: WorkOrderId,
    pub cancelled_date: NaiveDate,
    pub reason: String,
    pub actor_id: String,
}

/// Recorded reschedule event metadata (`wo.rescheduled`) shifting planned start/due dates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderRescheduleRecord {
    pub work_order_id: WorkOrderId,
    pub previous_planned_start: NaiveDate,
    pub previous_planned_due: NaiveDate,
    pub new_planned_start: NaiveDate,
    pub new_planned_due: NaiveDate,
    pub reason: String,
    pub rescheduled_by: String,
}

/// Active ECO stop-work hold placed on an open work order (`wo.eco_hold_placed` / `wo.eco_hold_released`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderEcoHold {
    pub work_order_id: WorkOrderId,
    pub eco_id: String,
    pub reason: String,
    pub placed_date: NaiveDate,
    pub placed_by: String,
    #[serde(default)]
    pub nc_stale: bool,
}
