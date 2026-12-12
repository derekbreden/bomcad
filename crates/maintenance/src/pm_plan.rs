use std::fmt;

use bomcad_erp_core::{CostCenter, ErpError, ErpResult, PartId};
use bomcad_ops::WorkCenterId;
use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::equipment::{Equipment, EquipmentId, EquipmentStatus};
use crate::order::MaintenanceOrderKind;

/// Unique identifier for a Preventive Maintenance plan (e.g., `PM-H2C-250H`, `PM-CRANE-HIPOT-90D`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PmPlanId(pub String);

impl PmPlanId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for PmPlanId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for PmPlanId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for PmPlanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Single executable inspection/service step inside a PM plan or maintenance work order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistTask {
    pub step: u32,
    pub description: String,
    #[serde(default)]
    pub requires_signoff: bool,
    #[serde(default)]
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_note: Option<String>,
}

impl ChecklistTask {
    pub fn new(step: u32, description: impl Into<String>, requires_signoff: bool) -> Self {
        Self {
            step,
            description: description.into(),
            requires_signoff,
            completed: false,
            measurement_note: None,
        }
    }
}

/// Trigger rule governing when a [`PmPlan`] becomes due.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmTrigger {
    /// Fixed calendar day interval (e.g., quarterly 90-day crane hi-pot calibration).
    CalendarIntervalDays(u32),
    /// Equipment runtime hour interval (e.g., every 250 print hours on Bambu H2C or 500 CNC spindle hours).
    RuntimeHoursInterval(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Equipment cycle-count interval (e.g., every 10,000 winding cycles).
    CycleCountInterval(u64),
    /// Dual- or triple-trigger strategy: whichever threshold is reached FIRST spawns maintenance.
    CombinedFirstDue {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        calendar_interval_days: Option<u32>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "rust_decimal::serde::str_option"
        )]
        runtime_hours_interval: Option<Decimal>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cycle_count_interval: Option<u64>,
    },
}

impl PmTrigger {
    pub fn validate(&self) -> ErpResult<()> {
        match self {
            Self::CalendarIntervalDays(days) => {
                if *days == 0 {
                    return Err(ErpError::Validation(
                        "CalendarIntervalDays must be > 0".into(),
                    ));
                }
            }
            Self::RuntimeHoursInterval(hours) => {
                if *hours <= Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "RuntimeHoursInterval must be > 0".into(),
                    ));
                }
            }
            Self::CycleCountInterval(cycles) => {
                if *cycles == 0 {
                    return Err(ErpError::Validation(
                        "CycleCountInterval must be > 0".into(),
                    ));
                }
            }
            Self::CombinedFirstDue {
                calendar_interval_days,
                runtime_hours_interval,
                cycle_count_interval,
            } => {
                if calendar_interval_days.is_none()
                    && runtime_hours_interval.is_none()
                    && cycle_count_interval.is_none()
                {
                    return Err(ErpError::Validation(
                        "CombinedFirstDue must configure at least one trigger threshold".into(),
                    ));
                }
                if let Some(d) = calendar_interval_days
                    && *d == 0
                {
                    return Err(ErpError::Validation(
                        "CombinedFirstDue calendar_interval_days must be > 0".into(),
                    ));
                }
                if let Some(h) = runtime_hours_interval
                    && *h <= Decimal::ZERO
                {
                    return Err(ErpError::Validation(
                        "CombinedFirstDue runtime_hours_interval must be > 0".into(),
                    ));
                }
                if let Some(c) = cycle_count_interval
                    && *c == 0
                {
                    return Err(ErpError::Validation(
                        "CombinedFirstDue cycle_count_interval must be > 0".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn calendar_days(&self) -> Option<u32> {
        match self {
            Self::CalendarIntervalDays(d) => Some(*d),
            Self::CombinedFirstDue {
                calendar_interval_days,
                ..
            } => *calendar_interval_days,
            _ => None,
        }
    }

    pub fn runtime_hours(&self) -> Option<Decimal> {
        match self {
            Self::RuntimeHoursInterval(h) => Some(*h),
            Self::CombinedFirstDue {
                runtime_hours_interval,
                ..
            } => *runtime_hours_interval,
            _ => None,
        }
    }

    pub fn cycle_count(&self) -> Option<u64> {
        match self {
            Self::CycleCountInterval(c) => Some(*c),
            Self::CombinedFirstDue {
                cycle_count_interval,
                ..
            } => *cycle_count_interval,
            _ => None,
        }
    }
}

/// Specific threshold condition that fired when evaluating a [`PmPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmTriggerReason {
    CalendarDue {
        last_service_date: NaiveDate,
        next_due_date: NaiveDate,
        days_elapsed: i64,
        interval_days: u32,
    },
    RuntimeHoursDue {
        #[serde(with = "rust_decimal::serde::str")]
        last_service_hours: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        current_hours: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        hours_since_service: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        interval_hours: Decimal,
    },
    CycleCountDue {
        last_service_cycles: u64,
        current_cycles: u64,
        cycles_since_service: u64,
        interval_cycles: u64,
    },
}

/// Result of evaluating a single [`PmPlan`] against live [`Equipment`] state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmDueEvaluation {
    pub plan_id: PmPlanId,
    pub equipment_id: EquipmentId,
    pub work_center_id: WorkCenterId,
    pub order_kind: MaintenanceOrderKind,
    pub evaluated_as_of: NaiveDate,
    pub recommended_start_date: NaiveDate,
    pub reasons: Vec<PmTriggerReason>,
}

/// Preventive Maintenance / Calibration plan attached to an [`Equipment`] record
/// (SAP PM `IP01`/`IP42` multiple-counter maintenance plan equivalent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmPlan {
    pub plan_id: PmPlanId,
    pub equipment_id: EquipmentId,
    pub name: String,
    pub order_kind: MaintenanceOrderKind,
    pub trigger: PmTrigger,
    pub checklist_tasks: Vec<ChecklistTask>,
    pub estimated_downtime_minutes: u32,
    /// Required spare parts `(PartId, quantity)` automatically reserved on spawned PM orders.
    pub required_spares: Vec<(PartId, Decimal)>,
    pub technician_cost_center: CostCenter,
    pub last_completed_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub last_completed_hours: Decimal,
    pub last_completed_cycles: u64,
    /// Optional advance call horizon in calendar days (0 = spawn strictly on/after due date).
    #[serde(default)]
    pub call_horizon_days: u32,
    #[serde(default = "default_active")]
    pub active: bool,
}

fn default_active() -> bool {
    true
}

impl PmPlan {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        plan_id: impl Into<PmPlanId>,
        equipment_id: impl Into<EquipmentId>,
        name: impl Into<String>,
        trigger: PmTrigger,
        checklist_tasks: Vec<ChecklistTask>,
        estimated_downtime_minutes: u32,
        required_spares: Vec<(PartId, Decimal)>,
        technician_cost_center: impl Into<CostCenter>,
        baseline_date: NaiveDate,
    ) -> Self {
        Self {
            plan_id: plan_id.into(),
            equipment_id: equipment_id.into(),
            name: name.into(),
            order_kind: MaintenanceOrderKind::Preventive,
            trigger,
            checklist_tasks,
            estimated_downtime_minutes,
            required_spares,
            technician_cost_center: technician_cost_center.into(),
            last_completed_date: baseline_date,
            last_completed_hours: Decimal::ZERO,
            last_completed_cycles: 0,
            call_horizon_days: 0,
            active: true,
        }
    }

    pub fn with_order_kind(mut self, kind: MaintenanceOrderKind) -> Self {
        self.order_kind = kind;
        self
    }

    pub fn with_baseline_meters(mut self, hours: Decimal, cycles: u64) -> Self {
        self.last_completed_hours = hours;
        self.last_completed_cycles = cycles;
        self
    }

    pub fn with_call_horizon_days(mut self, days: u32) -> Self {
        self.call_horizon_days = days;
        self
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.plan_id.0.trim().is_empty() {
            return Err(ErpError::Validation("pm plan_id must not be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "pm plan '{}' name must not be empty",
                self.plan_id
            )));
        }
        if self.technician_cost_center.0.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "pm plan '{}' technician_cost_center must not be empty",
                self.plan_id
            )));
        }
        if matches!(self.order_kind, MaintenanceOrderKind::Breakdown) {
            return Err(ErpError::Validation(format!(
                "pm plan '{}' cannot have Breakdown kind; use Preventive or Calibration",
                self.plan_id
            )));
        }
        self.trigger.validate()?;
        for (part_id, qty) in &self.required_spares {
            if part_id.0.trim().is_empty() {
                return Err(ErpError::Validation(format!(
                    "pm plan '{}' contains empty spare part_id",
                    self.plan_id
                )));
            }
            if *qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "pm plan '{}' spare '{}' quantity must be positive, got {}",
                    self.plan_id, part_id, qty
                )));
            }
        }
        if self.last_completed_hours < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "pm plan '{}' last_completed_hours cannot be negative",
                self.plan_id
            )));
        }
        Ok(())
    }

    pub fn next_calendar_due_date(&self) -> Option<NaiveDate> {
        self.trigger
            .calendar_days()
            .and_then(|days| self.last_completed_date.checked_add_signed(Duration::days(i64::from(days))))
    }

    pub fn remaining_hours_until_due(&self, equipment: &Equipment) -> Option<Decimal> {
        self.trigger.runtime_hours().map(|interval| {
            let elapsed = (equipment.runtime_hours - self.last_completed_hours).max(Decimal::ZERO);
            (interval - elapsed).max(Decimal::ZERO)
        })
    }

    pub fn remaining_cycles_until_due(&self, equipment: &Equipment) -> Option<u64> {
        self.trigger.cycle_count().map(|interval| {
            let elapsed = equipment
                .cycle_count
                .saturating_sub(self.last_completed_cycles);
            interval.saturating_sub(elapsed)
        })
    }

    /// Evaluates calendar, runtime-hour, and cycle-count thresholds (supporting `CombinedFirstDue`).
    pub fn evaluate_due(&self, equipment: &Equipment, as_of: NaiveDate) -> Option<PmDueEvaluation> {
        if !self.active || equipment.status == EquipmentStatus::Decommissioned {
            return None;
        }
        if self.equipment_id != equipment.equipment_id {
            return None;
        }

        let mut reasons = Vec::new();
        let mut recommended_start = as_of;

        if let Some(days) = self.trigger.calendar_days()
            && let Some(next_due) = self
                .last_completed_date
                .checked_add_signed(Duration::days(i64::from(days)))
        {
            let horizon_as_of = as_of
                .checked_add_signed(Duration::days(i64::from(self.call_horizon_days)))
                .unwrap_or(NaiveDate::MAX);
            if horizon_as_of >= next_due {
                reasons.push(PmTriggerReason::CalendarDue {
                    last_service_date: self.last_completed_date,
                    next_due_date: next_due,
                    days_elapsed: (as_of - self.last_completed_date).num_days(),
                    interval_days: days,
                });
                recommended_start = next_due.max(as_of);
            }
        }

        if let Some(interval_hours) = self.trigger.runtime_hours() {
            let elapsed = equipment.runtime_hours - self.last_completed_hours;
            if elapsed >= interval_hours {
                reasons.push(PmTriggerReason::RuntimeHoursDue {
                    last_service_hours: self.last_completed_hours,
                    current_hours: equipment.runtime_hours,
                    hours_since_service: elapsed,
                    interval_hours,
                });
                recommended_start = as_of;
            }
        }

        if let Some(interval_cycles) = self.trigger.cycle_count() {
            let elapsed = equipment
                .cycle_count
                .saturating_sub(self.last_completed_cycles);
            if elapsed >= interval_cycles {
                reasons.push(PmTriggerReason::CycleCountDue {
                    last_service_cycles: self.last_completed_cycles,
                    current_cycles: equipment.cycle_count,
                    cycles_since_service: elapsed,
                    interval_cycles,
                });
                recommended_start = as_of;
            }
        }

        if reasons.is_empty() {
            return None;
        }

        Some(PmDueEvaluation {
            plan_id: self.plan_id.clone(),
            equipment_id: equipment.equipment_id.clone(),
            work_center_id: equipment.work_center_id.clone(),
            order_kind: self.order_kind,
            evaluated_as_of: as_of,
            recommended_start_date: recommended_start,
            reasons,
        })
    }
}
