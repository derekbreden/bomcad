use std::fmt;

use bomcad_erp_core::{
    accounts, CompanyCode, CostCenter, Currency, ErpError, ErpResult, FiscalPeriod, JournalEntry,
    JournalLine, PartId, PlantId, StorageLocation,
};
use bomcad_ops::WorkCenterId;
use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::equipment::EquipmentId;
use crate::pm_plan::{ChecklistTask, PmPlanId, PmTriggerReason};

/// Unique identifier for a Plant Maintenance work order (e.g., `MO-PM-0001`, `MO-BRK-0002`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MaintenanceOrderId(pub String);

impl MaintenanceOrderId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for MaintenanceOrderId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for MaintenanceOrderId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for MaintenanceOrderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Lifecycle state of a [`MaintenanceOrder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceOrderStatus {
    Scheduled,
    InProgress,
    WaitingParts,
    Completed,
    Cancelled,
}

impl fmt::Display for MaintenanceOrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Scheduled => "scheduled",
            Self::InProgress => "in progress",
            Self::WaitingParts => "waiting for parts",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
        })
    }
}

impl MaintenanceOrderStatus {
    /// True while the maintenance order is still active (scheduled, in progress, or waiting on spares).
    pub fn is_open(self) -> bool {
        matches!(self, Self::Scheduled | Self::InProgress | Self::WaitingParts)
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }
}

/// Classification of maintenance work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceOrderKind {
    Preventive,
    Breakdown,
    Calibration,
}

impl fmt::Display for MaintenanceOrderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Preventive => "Preventive maintenance",
            Self::Breakdown => "Breakdown",
            Self::Calibration => "Calibration",
        })
    }
}

/// Spare part reservation attached to a [`MaintenanceOrder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparePartReservation {
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub reserved_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub issued_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    pub storage_location: StorageLocation,
}

impl SparePartReservation {
    pub fn new(
        part_id: impl Into<PartId>,
        reserved_qty: Decimal,
        unit_cost: Decimal,
        storage_location: impl Into<StorageLocation>,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            reserved_qty,
            issued_qty: Decimal::ZERO,
            unit_cost,
            storage_location: storage_location.into(),
        }
    }

    pub fn remaining_reserved_qty(&self) -> Decimal {
        self.reserved_qty
            .saturating_sub(self.issued_qty)
            .max(Decimal::ZERO)
    }
}

/// Input line for issuing spare parts against a [`MaintenanceOrder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparePartIssueInput {
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    /// Optional actual unit cost override (falls back to reservation/catalog unit cost).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unit_cost: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_location: Option<StorageLocation>,
}

/// Persisted spare part consumption record with exact rounded line cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedSpareRecord {
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_cost: Decimal,
    pub storage_location: StorageLocation,
    pub issued_on: NaiveDate,
}

/// Technician labor booking input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceLaborInput {
    pub technician_id: String,
    pub work_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub hours: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub hourly_rate: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Persisted technician labor booking with exact rounded cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceLaborEntry {
    pub technician_id: String,
    pub work_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub hours: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub hourly_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Input to manually create a `Preventive` or `Calibration` maintenance work order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateMaintenanceOrderInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<MaintenanceOrderId>,
    pub equipment_id: EquipmentId,
    pub kind: MaintenanceOrderKind,
    pub description: String,
    pub technician_cost_center: CostCenter,
    pub currency: Currency,
    pub scheduled_start: NaiveDate,
    pub scheduled_end: NaiveDate,
    pub estimated_downtime_minutes: u32,
    #[serde(default)]
    pub checklist: Vec<ChecklistTask>,
    #[serde(default)]
    pub spare_reservations: Vec<SparePartReservation>,
    pub created_on: NaiveDate,
}

/// Input to report an unplanned equipment breakdown (SAP PM `IW21`/`IW31` breakdown order).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportBreakdownInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<MaintenanceOrderId>,
    pub equipment_id: EquipmentId,
    pub reported_date: NaiveDate,
    /// Expected date when repair completes and equipment returns to `Operational`.
    pub estimated_repair_end: NaiveDate,
    pub estimated_downtime_minutes: u32,
    pub failure_mode: String,
    pub description: String,
    pub technician_cost_center: CostCenter,
    pub currency: Currency,
    #[serde(default)]
    pub spare_reservations: Vec<SparePartReservation>,
    /// When true, order starts in `WaitingParts`; otherwise starts immediately in `InProgress`.
    #[serde(default)]
    pub waiting_for_parts: bool,
}

/// Input to complete a [`MaintenanceOrder`] and post actual labor + spare parts GL costs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteMaintenanceOrderInput {
    pub completion_date: NaiveDate,
    pub actual_downtime_minutes: u32,
    /// Optional checklist completions `(step_number, measurement_note)`.
    #[serde(default)]
    pub completed_checklist_steps: Vec<(u32, Option<String>)>,
    /// Explicit spare part issues at completion.
    #[serde(default)]
    pub spare_issues: Vec<SparePartIssueInput>,
    /// When true, any remaining unissued quantity on `spare_reservations` is automatically consumed.
    #[serde(default)]
    pub auto_issue_reserved_spares: bool,
    /// Final technician labor entries logged at completion (in addition to any prior `book_labor`).
    #[serde(default)]
    pub labor_entries: Vec<MaintenanceLaborInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_cause: Option<String>,
    /// GL expense/absorption account debited (defaults to `5210 MACHINE_OVERHEAD_APPLIED`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overhead_account: Option<String>,
    /// GL inventory account credited for spare parts (defaults to `1300 INVENTORY_RAW`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_account: Option<String>,
    /// GL labor account credited for maintenance technician hours (defaults to `5200 DIRECT_LABOR_APPLIED`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labor_account: Option<String>,
}

/// Plant Maintenance Work Order (SAP PM `IW31`/`IW32`/`IW33` equivalent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceOrder {
    pub order_id: MaintenanceOrderId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub equipment_id: EquipmentId,
    pub work_center_id: WorkCenterId,
    pub kind: MaintenanceOrderKind,
    pub status: MaintenanceOrderStatus,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_plan_id: Option<PmPlanId>,
    #[serde(default)]
    pub trigger_reasons: Vec<PmTriggerReason>,
    pub technician_cost_center: CostCenter,
    pub currency: Currency,
    pub checklist: Vec<ChecklistTask>,
    pub estimated_downtime_minutes: u32,
    pub scheduled_start: NaiveDate,
    pub scheduled_end: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_start: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_end: Option<NaiveDate>,
    pub actual_downtime_minutes: u32,
    pub spare_reservations: Vec<SparePartReservation>,
    pub issued_spares: Vec<IssuedSpareRecord>,
    pub labor_entries: Vec<MaintenanceLaborEntry>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_parts_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_labor_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_maintenance_cost: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_cause: Option<String>,
    #[serde(default)]
    pub posted_journal_ids: Vec<String>,
    pub created_by: String,
    pub created_on: NaiveDate,
}

impl MaintenanceOrder {
    pub(crate) fn require_open(&self) -> ErpResult<()> {
        if self.status.is_open() {
            return Ok(());
        }
        Err(ErpError::Validation(format!(
            "Maintenance order {} is already {}.",
            self.order_id, self.status
        )))
    }

    pub(crate) fn outage_reason(&self) -> String {
        match &self.failure_mode {
            Some(mode) => format!("{} ({mode}) · {}", self.kind, self.description),
            None => format!("{} · {}", self.kind, self.description),
        }
    }

    pub fn total_labor_hours(&self) -> Decimal {
        self.labor_entries
            .iter()
            .fold(Decimal::ZERO, |acc, e| acc.saturating_add(e.hours))
    }

    pub(crate) fn checked_total_labor_hours(&self) -> ErpResult<Decimal> {
        let mut total = Decimal::ZERO;
        for e in &self.labor_entries {
            total = total.checked_add(e.hours).ok_or_else(|| {
                ErpError::Validation(format!(
                    "total labor hours decimal overflow on maintenance order '{}'",
                    self.order_id
                ))
            })?;
        }
        Ok(total)
    }

    /// Recomputes `total_parts_cost`, `total_labor_cost`, and `total_maintenance_cost` from line
    /// records using checked Decimal arithmetic.
    pub fn recompute_costs(&mut self) -> ErpResult<()> {
        let mut parts_cost = Decimal::ZERO;
        for s in &self.issued_spares {
            parts_cost = parts_cost.checked_add(s.line_cost).ok_or_else(|| {
                ErpError::Validation(format!(
                    "total_parts_cost decimal overflow on maintenance order '{}'",
                    self.order_id
                ))
            })?;
        }
        let mut labor_cost = Decimal::ZERO;
        for l in &self.labor_entries {
            labor_cost = labor_cost.checked_add(l.cost).ok_or_else(|| {
                ErpError::Validation(format!(
                    "total_labor_cost decimal overflow on maintenance order '{}'",
                    self.order_id
                ))
            })?;
        }
        let total = parts_cost.checked_add(labor_cost).ok_or_else(|| {
            ErpError::Validation(format!(
                "total_maintenance_cost decimal overflow on maintenance order '{}'",
                self.order_id
            ))
        })?;
        self.total_parts_cost = parts_cost;
        self.total_labor_cost = labor_cost;
        self.total_maintenance_cost = total;
        Ok(())
    }

    /// Builds a balanced Universal Journal Entry (`DR 5210 Machine Overhead / CR Inventory + Labor`)
    /// for all actual spare parts and technician labor consumed on this maintenance order.
    #[allow(clippy::too_many_arguments)]
    pub fn build_cost_journal(
        &self,
        journal_id: String,
        posting_date: NaiveDate,
        actor_id: &str,
        overhead_account: Option<&str>,
        inventory_account: Option<&str>,
        labor_account: Option<&str>,
    ) -> ErpResult<Option<JournalEntry>> {
        let total = self
            .total_parts_cost
            .checked_add(self.total_labor_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "maintenance cost journal total overflow on order '{}'",
                    self.order_id
                ))
            })?;
        if total <= Decimal::ZERO {
            return Ok(None);
        }

        let dr_acct = overhead_account.unwrap_or(accounts::MACHINE_OVERHEAD_APPLIED);
        let cr_inv_acct = inventory_account.unwrap_or(accounts::INVENTORY_RAW);
        let cr_labor_acct = labor_account.unwrap_or(accounts::DIRECT_LABOR_APPLIED);

        let mut lines = Vec::new();

        // DR 5210 Machine Overhead Applied for full maintenance absorption (parts + labor).
        let mut dr_line = JournalLine::debit(
            dr_acct,
            total,
            self.currency,
            format!(
                "Maintenance cost ({:?}) on {} / {}",
                self.kind, self.equipment_id, self.order_id
            ),
        );
        dr_line.cost_center = Some(self.technician_cost_center.clone());
        lines.push(dr_line);

        // CR 1300 Inventory (per consumed spare part SKU for exact material traceability).
        for spare in &self.issued_spares {
            if spare.line_cost <= Decimal::ZERO {
                continue;
            }
            let mut cr_part = JournalLine::credit(
                cr_inv_acct,
                spare.line_cost,
                self.currency,
                format!(
                    "Maintenance spare {} x {} ({}) on {}",
                    spare.part_id, spare.qty, spare.storage_location, self.order_id
                ),
            )
            .with_part(Some(spare.part_id.clone()), None);
            cr_part.cost_center = Some(self.technician_cost_center.clone());
            lines.push(cr_part);
        }

        // CR 5200 Direct Labor Applied for actual technician hours.
        if self.total_labor_cost > Decimal::ZERO {
            let total_hrs = self.checked_total_labor_hours()?;
            let mut cr_labor = JournalLine::credit(
                cr_labor_acct,
                self.total_labor_cost,
                self.currency,
                format!(
                    "Maintenance labor ({} hr) on {} / {}",
                    total_hrs, self.equipment_id, self.order_id
                ),
            );
            cr_labor.cost_center = Some(self.technician_cost_center.clone());
            lines.push(cr_labor);
        }

        let je = JournalEntry {
            id: journal_id,
            company: self.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: self.order_id.0.clone(),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor_id.to_string(),
        };
        je.validate_balanced()?;
        Ok(Some(je))
    }
}

pub(crate) fn round_money(amount: Decimal, currency: Currency) -> Decimal {
    amount.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
}

pub(crate) fn validate_labor_input(
    input: &MaintenanceLaborInput,
    currency: Currency,
) -> ErpResult<MaintenanceLaborEntry> {
    if input.technician_id.trim().is_empty() {
        return Err(ErpError::Validation(
            "labor entry technician_id must not be empty".into(),
        ));
    }
    if input.hours <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "labor hours must be positive, got {}",
            input.hours
        )));
    }
    if input.hourly_rate < Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "labor hourly_rate cannot be negative, got {}",
            input.hourly_rate
        )));
    }
    let raw_cost = input.hours.checked_mul(input.hourly_rate).ok_or_else(|| {
        ErpError::Validation(format!(
            "labor cost decimal overflow ({} hours * {} hourly_rate)",
            input.hours, input.hourly_rate
        ))
    })?;
    let cost = round_money(raw_cost, currency);
    Ok(MaintenanceLaborEntry {
        technician_id: input.technician_id.clone(),
        work_date: input.work_date,
        hours: input.hours,
        hourly_rate: input.hourly_rate,
        cost,
        notes: input.notes.clone(),
    })
}
