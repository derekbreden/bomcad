use std::fmt;

use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, PlantId, SerialNo};
use bomcad_ops::WorkCenterId;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Unique identifier for a piece of plant equipment (e.g., `EQ-3DP-H2C-01`, `EQ-CNC-MILL-01`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EquipmentId(pub String);

impl EquipmentId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for EquipmentId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for EquipmentId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for EquipmentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Physical equipment asset class in a BOMCAD manufacturing plant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentCategory {
    Printer3d,
    CncMill,
    WindingMachine,
    TestRig,
    OverheadCrane,
    AssemblyStation,
}

/// Operational criticality ranking for maintenance prioritization and escalation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentCriticality {
    Critical,
    Standard,
    Auxiliary,
}

/// Live availability status of a registered plant asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentStatus {
    Operational,
    ScheduledPm,
    BreakdownDown,
    Decommissioned,
}

impl EquipmentStatus {
    pub fn is_available_for_production(self) -> bool {
        matches!(self, Self::Operational)
    }
}

fn default_capacity_share() -> Decimal {
    Decimal::ONE
}

/// Plant Maintenance equipment master record (SAP PM `IE01`/`IE03` equivalent)
/// linked directly to a shop-floor [`WorkCenterId`] and monotonic runtime/cycle meters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Equipment {
    pub equipment_id: EquipmentId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub work_center_id: WorkCenterId,
    pub name: String,
    pub category: EquipmentCategory,
    pub serial_no: SerialNo,
    pub manufacturer: String,
    pub commission_date: NaiveDate,
    pub criticality: EquipmentCriticality,
    pub status: EquipmentStatus,
    #[serde(with = "rust_decimal::serde::str")]
    pub runtime_hours: Decimal,
    pub cycle_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_meter_date: Option<NaiveDate>,
    /// Fraction of the linked work center's daily capacity provided by this asset (`(0, 1]`).
    /// Defaults to `1` (single-machine work center: breakdown zeroes daily capacity).
    #[serde(default = "default_capacity_share", with = "rust_decimal::serde::str")]
    pub work_center_capacity_share: Decimal,
}

impl Equipment {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        equipment_id: impl Into<EquipmentId>,
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        work_center_id: impl Into<WorkCenterId>,
        name: impl Into<String>,
        category: EquipmentCategory,
        serial_no: impl Into<SerialNo>,
        manufacturer: impl Into<String>,
        commission_date: NaiveDate,
        criticality: EquipmentCriticality,
    ) -> Self {
        Self {
            equipment_id: equipment_id.into(),
            company: company.into(),
            plant: plant.into(),
            work_center_id: work_center_id.into(),
            name: name.into(),
            category,
            serial_no: serial_no.into(),
            manufacturer: manufacturer.into(),
            commission_date,
            criticality,
            status: EquipmentStatus::Operational,
            runtime_hours: Decimal::ZERO,
            cycle_count: 0,
            last_meter_date: None,
            work_center_capacity_share: Decimal::ONE,
        }
    }

    pub fn with_initial_meters(mut self, runtime_hours: Decimal, cycle_count: u64) -> Self {
        self.runtime_hours = runtime_hours;
        self.cycle_count = cycle_count;
        self
    }

    pub fn with_capacity_share(mut self, share: Decimal) -> Self {
        self.work_center_capacity_share = share;
        self
    }

    pub fn with_status(mut self, status: EquipmentStatus) -> Self {
        self.status = status;
        self
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.equipment_id.0.trim().is_empty() {
            return Err(ErpError::Validation("equipment_id must not be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "equipment '{}' name must not be empty",
                self.equipment_id
            )));
        }
        if self.work_center_id.0.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "equipment '{}' work_center_id must not be empty",
                self.equipment_id
            )));
        }
        if self.serial_no.0.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "equipment '{}' serial_no must not be empty",
                self.equipment_id
            )));
        }
        if self.runtime_hours < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "equipment '{}' runtime_hours must be non-negative",
                self.equipment_id
            )));
        }
        if self.work_center_capacity_share <= Decimal::ZERO
            || self.work_center_capacity_share > Decimal::ONE
        {
            return Err(ErpError::Validation(format!(
                "equipment '{}' work_center_capacity_share must be in (0, 1], got {}",
                self.equipment_id, self.work_center_capacity_share
            )));
        }
        Ok(())
    }

    /// Validates a monotonic meter delta against equipment status, commission date, and prior readings.
    pub fn validate_meter_delta(
        &self,
        delta_hours: Decimal,
        delta_cycles: u64,
        reading_date: NaiveDate,
    ) -> ErpResult<(Decimal, u64)> {
        if self.status == EquipmentStatus::Decommissioned {
            return Err(ErpError::Validation(format!(
                "cannot record meter reading on decommissioned equipment '{}'",
                self.equipment_id
            )));
        }
        if delta_hours < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "monotonic meter violation on '{}': delta_hours ({}) cannot be negative",
                self.equipment_id, delta_hours
            )));
        }
        if reading_date < self.commission_date {
            return Err(ErpError::Validation(format!(
                "meter reading date {} precedes commission date {} for '{}'",
                reading_date, self.commission_date, self.equipment_id
            )));
        }
        if let Some(last_date) = self.last_meter_date
            && reading_date < last_date
        {
            return Err(ErpError::Validation(format!(
                "monotonic meter date violation on '{}': reading_date {} precedes previous reading {}",
                self.equipment_id, reading_date, last_date
            )));
        }
        let cumulative_hours = self.runtime_hours.checked_add(delta_hours).ok_or_else(|| {
            ErpError::Validation(format!(
                "runtime_hours overflow on equipment '{}'",
                self.equipment_id
            ))
        })?;
        let cumulative_cycles = self.cycle_count.checked_add(delta_cycles).ok_or_else(|| {
            ErpError::Validation(format!(
                "cycle_count overflow on equipment '{}'",
                self.equipment_id
            ))
        })?;
        Ok((cumulative_hours, cumulative_cycles))
    }
}

/// Immutable audit record of a single monotonic meter update (SAP PM `IK11` measurement document).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeterReading {
    pub reading_id: String,
    pub equipment_id: EquipmentId,
    pub reading_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub delta_hours: Decimal,
    pub delta_cycles: u64,
    #[serde(with = "rust_decimal::serde::str")]
    pub cumulative_hours: Decimal,
    pub cumulative_cycles: u64,
    pub recorded_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}
