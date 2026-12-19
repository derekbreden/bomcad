//! Shop-floor operation execution, real-timestamp labor/machine timer tracking,
//! efficiency calculation vs. routing targets, and live `bomcad-fit` 3D step clearance overlays.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use bomcad_erp_core::{
    Actor, CompanyCode, ErpError, ErpResult, EventEnvelope, JournalEntry, Permission, PlantId,
    Qty, SerialNo, Unit,
};
use bomcad_fit::{Kind as FitKind, Options as FitOptions, State as FitState, measure as fit_measure};
use bomcad_ops::{OperationConfirmationInput, WorkCenterId, WorkOrder, WorkOrderId};
use bomcad_quality::{CheckVerdict, DigitalCheckEvidence, DigitalCheckKind};
use bomcad_query::Prepared;
use bomcad_scene::Scene;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::in_process_qa::OperationGate;
use crate::oee::{DowntimeCategory, ScrapCategory};
use crate::station::{StationId, StepFitSpec};

/// Upper bound on `OperationExecution::machine_ratio` (machine-minutes per labor-minute)
/// so hostile ratios cannot cause decimal overflow when multiplying elapsed labor minutes.
pub const MAX_MACHINE_RATIO: Decimal = Decimal::from_parts(1000, 0, 0, false, 0);

/// Enforces shop-floor MES RBAC (`Permission::ReleaseProduction` or `Permission::PostStock`)
/// and company/plant scope access.
pub fn require_mes_permission(
    actor: &Actor,
    company: &CompanyCode,
    plant: &PlantId,
) -> ErpResult<()> {
    let has_perm = actor.has_permission(Permission::ReleaseProduction)
        || actor.has_permission(Permission::PostStock);
    if !has_perm || !actor.can_access_scope(company, Some(plant)) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "release_production|post_stock".into(),
            company: company.to_string(),
        });
    }
    Ok(())
}

/// Composite identifier for an individual operation execution on a work order
/// (optionally scoped to a specific serialized parent unit).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ExecutionKey {
    pub work_order_id: WorkOrderId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub routing_step_seq: u32,
}

impl fmt::Display for ExecutionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Work order {}, step {}",
            self.work_order_id, self.routing_step_seq
        )?;
        if let Some(serial) = &self.parent_serial {
            write!(f, " (serial {serial})")?;
        }
        Ok(())
    }
}

impl ExecutionKey {
    pub fn new(
        work_order_id: impl Into<WorkOrderId>,
        parent_serial: Option<SerialNo>,
        routing_step_seq: u32,
    ) -> Self {
        Self {
            work_order_id: work_order_id.into(),
            parent_serial,
            routing_step_seq,
        }
    }
}

/// Lifecycle state of an active or historical shop-floor operation execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationExecutionStatus {
    Running,
    Paused,
    BlockedByNcr,
    Completed,
}

/// Elapsed shop time distinguishes setup, attended operation and unattended machining.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TimerPhase {
    Setup,
    #[default]
    Run,
    UnattendedSpindle,
}

impl fmt::Display for TimerPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Setup => "setup",
            Self::Run => "production",
            Self::UnattendedSpindle => "unattended machining",
        })
    }
}

/// One active working interval between start/resume and pause/complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerInterval {
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    pub operator_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    /// Explicit timer phase clocked during this interval (`Setup`, `Run`, or `UnattendedSpindle`).
    #[serde(default)]
    pub phase: TimerPhase,
}

impl TimerInterval {
    pub fn duration_millis(&self, as_of: Option<DateTime<Utc>>) -> ErpResult<i64> {
        let end = match self.ended_at.or(as_of) {
            Some(t) => t,
            None => return Ok(0),
        };
        let ms = (end - self.started_at).num_milliseconds();
        if ms < 0 {
            return Err(ErpError::Validation(format!(
                "timer interval ended ({end}) before it started ({})",
                self.started_at
            )));
        }
        Ok(ms)
    }
}

/// One paused interruption interval on an operation execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PauseSegment {
    pub paused_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_at: Option<DateTime<Utc>>,
    pub reason: String,
    #[serde(default)]
    pub category: DowntimeCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
}

/// Complete shop-floor execution record for a routing operation with live timer intervals,
/// actual vs. target labor/machine minutes, efficiency percentages, and QA gate status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationExecution {
    pub work_order_id: WorkOrderId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub station_id: StationId,
    pub work_center_id: WorkCenterId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub operator_id: String,
    pub qty: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_target_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_target_minutes: Decimal,
    /// Multiplier converting active elapsed minutes to machine minutes when no explicit override is supplied.
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_ratio: Decimal,
    pub status: OperationExecutionStatus,
    /// Currently active (or most recently paused) timer phase.
    #[serde(default)]
    pub active_phase: TimerPhase,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_completed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub intervals: Vec<TimerInterval>,
    pub pauses: Vec<PauseSegment>,
    /// Cumulative elapsed seconds explicitly clocked in [`TimerPhase::Setup`].
    #[serde(default)]
    pub setup_elapsed_secs: u64,
    /// Cumulative elapsed seconds explicitly clocked in [`TimerPhase::Run`].
    #[serde(default)]
    pub run_elapsed_secs: u64,
    /// Cumulative elapsed seconds explicitly clocked in [`TimerPhase::UnattendedSpindle`].
    #[serde(default)]
    pub unattended_elapsed_secs: u64,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_labor_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_machine_minutes: Decimal,
    /// `(target_total_minutes / actual_labor_minutes) * 100`, rounded to 2 decimal places.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub labor_efficiency_pct: Option<Decimal>,
    /// `(target_total_minutes / actual_machine_minutes) * 100`, rounded to 2 decimal places.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub machine_efficiency_pct: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub good_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_category: Option<ScrapCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_reason_code: Option<String>,
    pub gate: OperationGate,
}

impl OperationExecution {
    pub(crate) fn state_error(&self) -> ErpError {
        let key = self.key();
        if let Some(at) = self.completed_at {
            return ErpError::Validation(format!(
                "{key} was completed on {}.",
                at.format("%Y-%m-%d at %H:%M:%S UTC")
            ));
        }
        let message = match self.status {
            OperationExecutionStatus::BlockedByNcr => format!("{key} is on hold. {}", self.gate),
            OperationExecutionStatus::Completed => format!("{key} is complete."),
            OperationExecutionStatus::Running => {
                format!(
                    "{key} is already in {} at station {}.",
                    self.active_phase, self.station_id
                )
            }
            OperationExecutionStatus::Paused
                if self.active_phase == TimerPhase::Setup && self.setup_completed_at.is_some() =>
            {
                format!(
                    "{key} has finished setup. Start the run at station {}.",
                    self.station_id
                )
            }
            OperationExecutionStatus::Paused => {
                format!("{key} is paused. Resume it at station {}.", self.station_id)
            }
        };
        ErpError::Validation(message)
    }

    pub fn key(&self) -> ExecutionKey {
        ExecutionKey::new(
            self.work_order_id.clone(),
            self.parent_serial.clone(),
            self.routing_step_seq,
        )
    }

    pub fn target_total_minutes(&self) -> Decimal {
        self.setup_target_minutes
            .saturating_add(self.run_target_minutes)
    }

    /// Exact active working milliseconds in a specific [`TimerPhase`].
    pub fn elapsed_phase_millis(
        &self,
        phase: TimerPhase,
        as_of: Option<DateTime<Utc>>,
    ) -> ErpResult<i64> {
        let mut total_ms: i64 = 0;
        for interval in &self.intervals {
            if interval.phase != phase {
                continue;
            }
            let ms = interval.duration_millis(as_of)?;
            total_ms = total_ms.checked_add(ms).ok_or_else(|| {
                ErpError::Validation("elapsed phase timer duration overflow".into())
            })?;
        }
        Ok(total_ms)
    }

    /// Exact active working whole seconds in a specific [`TimerPhase`].
    pub fn elapsed_phase_secs(
        &self,
        phase: TimerPhase,
        as_of: Option<DateTime<Utc>>,
    ) -> ErpResult<u64> {
        let ms = self.elapsed_phase_millis(phase, as_of)?;
        Ok((ms / 1_000) as u64)
    }

    /// Exact active Setup minutes summed across all [`TimerPhase::Setup`] intervals.
    pub fn elapsed_setup_minutes(&self, as_of: Option<DateTime<Utc>>) -> ErpResult<Decimal> {
        Ok(millis_to_minutes(
            self.elapsed_phase_millis(TimerPhase::Setup, as_of)?,
        ))
    }

    /// Exact active Run minutes summed across all [`TimerPhase::Run`] intervals.
    pub fn elapsed_run_minutes(&self, as_of: Option<DateTime<Utc>>) -> ErpResult<Decimal> {
        Ok(millis_to_minutes(
            self.elapsed_phase_millis(TimerPhase::Run, as_of)?,
        ))
    }

    /// Exact Unattended Spindle minutes summed across all [`TimerPhase::UnattendedSpindle`] intervals.
    pub fn elapsed_unattended_minutes(&self, as_of: Option<DateTime<Utc>>) -> ErpResult<Decimal> {
        Ok(millis_to_minutes(
            self.elapsed_phase_millis(TimerPhase::UnattendedSpindle, as_of)?,
        ))
    }

    /// Exact attended operator labor minutes (`Setup + Run`, excluding `UnattendedSpindle`).
    pub fn elapsed_labor_minutes(&self, as_of: Option<DateTime<Utc>>) -> ErpResult<Decimal> {
        let setup_ms = self.elapsed_phase_millis(TimerPhase::Setup, as_of)?;
        let run_ms = self.elapsed_phase_millis(TimerPhase::Run, as_of)?;
        let total_ms = setup_ms.checked_add(run_ms).ok_or_else(|| {
            ErpError::Validation("elapsed labor timer duration overflow".into())
        })?;
        Ok(millis_to_minutes(total_ms))
    }

    /// Exact active working minutes summed across all intervals (optionally including a running
    /// interval up to `as_of`).
    pub fn elapsed_active_minutes(&self, as_of: Option<DateTime<Utc>>) -> ErpResult<Decimal> {
        let mut total_ms: i64 = 0;
        for interval in &self.intervals {
            let ms = interval.duration_millis(as_of)?;
            total_ms = total_ms.checked_add(ms).ok_or_else(|| {
                ErpError::Validation("elapsed active timer duration overflow".into())
            })?;
        }
        Ok(millis_to_minutes(total_ms))
    }

    /// Computes actual machine minutes from clocked phases:
    /// `((Setup + Run) * machine_ratio) + UnattendedSpindle`.
    pub fn compute_machine_minutes_from_phases(
        &self,
        as_of: Option<DateTime<Utc>>,
    ) -> ErpResult<Decimal> {
        let labor_min = self.elapsed_labor_minutes(as_of)?;
        let unattended_min = self.elapsed_unattended_minutes(as_of)?;
        let attended_machine = labor_min
            .checked_mul(self.machine_ratio)
            .ok_or_else(|| {
                ErpError::Validation("actual_machine_minutes decimal overflow".into())
            })?;
        let total = attended_machine.checked_add(unattended_min).ok_or_else(|| {
            ErpError::Validation("actual_machine_minutes unattended addition overflow".into())
        })?;
        Ok(total
            .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
            .normalize())
    }

    /// Recomputes `setup_elapsed_secs`, `run_elapsed_secs`, `unattended_elapsed_secs`,
    /// `actual_setup_minutes`, `actual_run_minutes`, `actual_labor_minutes`, and
    /// `actual_machine_minutes` directly from recorded timer intervals.
    pub fn sync_phase_counters(&mut self, as_of: Option<DateTime<Utc>>) -> ErpResult<()> {
        let setup_ms = self.elapsed_phase_millis(TimerPhase::Setup, as_of)?;
        let run_ms = self.elapsed_phase_millis(TimerPhase::Run, as_of)?;
        let unattended_ms = self.elapsed_phase_millis(TimerPhase::UnattendedSpindle, as_of)?;
        self.setup_elapsed_secs = (setup_ms / 1_000) as u64;
        self.run_elapsed_secs = (run_ms / 1_000) as u64;
        self.unattended_elapsed_secs = (unattended_ms / 1_000) as u64;
        self.actual_setup_minutes = millis_to_minutes(setup_ms);
        self.actual_run_minutes = millis_to_minutes(run_ms);
        let labor_ms = setup_ms.checked_add(run_ms).ok_or_else(|| {
            ErpError::Validation("elapsed labor timer duration overflow".into())
        })?;
        self.actual_labor_minutes = millis_to_minutes(labor_ms);
        self.actual_machine_minutes = self.compute_machine_minutes_from_phases(as_of)?;
        Ok(())
    }

    /// Exact paused minutes summed across all pause segments (optionally including an open pause up to `as_of`).
    pub fn elapsed_paused_minutes(&self, as_of: Option<DateTime<Utc>>) -> ErpResult<Decimal> {
        let mut total_ms: i64 = 0;
        for pause in &self.pauses {
            if let Some(end) = pause.resumed_at.or(as_of) {
                let ms = (end - pause.paused_at).num_milliseconds();
                if ms < 0 {
                    return Err(ErpError::Validation(format!(
                        "pause resumed ({end}) before it paused ({})",
                        pause.paused_at
                    )));
                }
                total_ms = total_ms.checked_add(ms).ok_or_else(|| {
                    ErpError::Validation("elapsed paused timer duration overflow".into())
                })?;
            }
        }
        Ok(millis_to_minutes(total_ms))
    }

    /// Builds a ready-to-post [`OperationConfirmationInput`] for `bomcad-ops::OpsEngine::confirm_operation`.
    pub fn to_ops_confirmation_input(
        &self,
        confirmed_at: NaiveDate,
        scrap_reason: Option<String>,
    ) -> OperationConfirmationInput {
        OperationConfirmationInput {
            seq: self.routing_step_seq,
            actual_setup_minutes: self.actual_setup_minutes,
            actual_run_minutes: self.actual_run_minutes,
            actual_labor_minutes: self.actual_labor_minutes,
            actual_machine_minutes: self.actual_machine_minutes,
            good_qty: self.good_qty,
            scrap_qty: self.scrap_qty,
            scrap_reason,
            scrap_category: self.scrap_category,
            scrap_reason_code: self.scrap_reason_code.clone(),
            confirmed_at,
        }
    }
}

pub(crate) fn millis_to_minutes(ms: i64) -> Decimal {
    (Decimal::from(ms) / Decimal::from(60_000))
        .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
        .normalize()
}

pub(crate) fn compute_efficiency_pct(target_minutes: Decimal, actual_minutes: Decimal) -> Option<Decimal> {
    if actual_minutes <= Decimal::ZERO {
        return None;
    }
    target_minutes
        .checked_div(actual_minutes)
        .and_then(|ratio| ratio.checked_mul(Decimal::from(100)))
        .map(|pct| pct.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven))
}

/// Input parameters for starting a shop-floor operation and live labor timer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartOperationInput {
    pub station_id: StationId,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub started_at: DateTime<Utc>,
    /// Optional ratio of machine time to active labor time (defaults to `1.0`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub machine_ratio: Option<Decimal>,
}

/// Input parameters for pausing an active operation's labor timer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PauseOperationInput {
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub paused_at: DateTime<Utc>,
    pub reason: String,
    #[serde(default)]
    pub category: DowntimeCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default)]
    pub report_breakdown: bool,
}

/// Input parameters for resuming a paused operation's labor timer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeOperationInput {
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub resumed_at: DateTime<Utc>,
}

/// Input parameters for completing a shop-floor operation and finalizing labor/machine actuals.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteOperationInput {
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub completed_at: DateTime<Utc>,
    #[serde(with = "rust_decimal::serde::str")]
    pub good_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub actual_setup_minutes_override: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub actual_machine_minutes_override: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_category: Option<ScrapCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrap_reason_code: Option<String>,
}

/// Input parameters for starting explicit Setup clocking ([`TimerPhase::Setup`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartSetupInput {
    pub station_id: StationId,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub started_at: DateTime<Utc>,
    /// Optional ratio of machine time to active labor time (defaults to `1.0`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub machine_ratio: Option<Decimal>,
}

/// Input parameters for closing the Setup timer phase before transitioning to Run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteSetupInput {
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub completed_at: DateTime<Utc>,
}

/// Input parameters for starting explicit Run clocking ([`TimerPhase::Run`]), either immediately
/// after [`CompleteSetupInput`] or directly without setup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartRunInput {
    pub station_id: StationId,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub started_at: DateTime<Utc>,
    /// Optional ratio of machine time to active labor time (defaults to `1.0` when creating a new execution).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub machine_ratio: Option<Decimal>,
}

/// Input parameters for switching an operation into [`TimerPhase::UnattendedSpindle`] (lights-out
/// machine run where machine spindle time accumulates without operator direct labor time).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartUnattendedSpindleInput {
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    pub started_at: DateTime<Utc>,
}

/// Unified shop-floor timer clock action covering explicit Setup vs. Run vs. Unattended Spindle
/// transitions, pauses, resumes, and operation completion.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ClockAction {
    StartSetup(StartSetupInput),
    CompleteSetup(CompleteSetupInput),
    StartRun(StartRunInput),
    StartUnattendedSpindle(StartUnattendedSpindleInput),
    Pause(PauseOperationInput),
    Resume(ResumeOperationInput),
    CompleteOperation(CompleteOperationInput),
}

/// Result returned by `start_operation`, `start_setup`, `complete_setup`, `start_run`,
/// `start_unattended_spindle`, `pause_operation`, `resume_operation`, and `complete_operation`.
#[derive(Debug, Clone)]
pub struct OperationExecutionOutcome {
    pub execution: OperationExecution,
    pub events: Vec<EventEnvelope>,
}

/// Combined MES + Ops/GL outcome returned by [`crate::MesEngine::complete_operation_with_wip_posting`],
/// proving Direct Labor (`5200`) and Machine Overhead (`5210`) absorbed into WIP (`1310`).
#[derive(Debug, Clone)]
pub struct CompleteOperationWithWipOutcome {
    pub execution: OperationExecution,
    pub work_order: WorkOrder,
    pub journal_entries: Vec<JournalEntry>,
    pub mes_events: Vec<EventEnvelope>,
    pub ops_events: Vec<EventEnvelope>,
}

// ============================================================================
// Live 3D `bomcad-fit` Step Clearance Overlay
// ============================================================================

/// Shop-floor kiosk traffic-light status for a 3D clearance overlay target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClearanceTrafficLight {
    /// Measured clearance is comfortably inside the design fit band.
    Green,
    /// Measured clearance is near a tolerance boundary or borderline tight/loose.
    Amber,
    /// Unintended interference/cut, unmeasurable geometry, or far outside tolerance.
    Red,
}

/// Serializable mirror of `bomcad_fit::State`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitOverlayState {
    Fits,
    Tight,
    Loose,
    Cuts,
    Unmeasured,
}

impl From<FitState> for FitOverlayState {
    fn from(s: FitState) -> Self {
        match s {
            FitState::Fits => Self::Fits,
            FitState::Tight => Self::Tight,
            FitState::Loose => Self::Loose,
            FitState::Cuts => Self::Cuts,
            FitState::Unmeasured => Self::Unmeasured,
        }
    }
}

/// Live `bomcad-fit` clearance measurement for one mating pair displayed on the shop-floor 3D view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClearanceOverlayItem {
    pub fit_id: String,
    pub label: String,
    pub kind: FitKind,
    pub moving_solids: Vec<String>,
    pub mating_solids: Vec<String>,
    pub target_min_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_max_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub least_clearance_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tightest_point_a: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tightest_point_b: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interference_mm3: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_direction: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_clear_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub travel_free_mm: Option<f64>,
    pub meeting_area_a_mm2: f64,
    pub fit_state: FitOverlayState,
    pub traffic_light: ClearanceTrafficLight,
    pub amber_margin_mm: f64,
    pub reasons: Vec<String>,
    pub summary: String,
}

impl ClearanceOverlayItem {
    /// Converts this live 3D clearance measurement into `bomcad-quality` digital check evidence
    /// ready to attach directly to an in-process inspection record.
    pub fn to_digital_check_evidence(
        &self,
        git_commit: Option<String>,
        linked_characteristic_id: Option<String>,
    ) -> DigitalCheckEvidence {
        let verdict = match self.traffic_light {
            ClearanceTrafficLight::Green => CheckVerdict::Pass,
            ClearanceTrafficLight::Amber => CheckVerdict::Warn,
            ClearanceTrafficLight::Red => CheckVerdict::Fail,
        };
        DigitalCheckEvidence {
            check_id: self.fit_id.clone(),
            kind: DigitalCheckKind::Fit,
            name: self.label.clone(),
            verdict,
            git_commit,
            measured_value: self.least_clearance_mm.and_then(f64_to_decimal_4dp),
            limit_min: f64_to_decimal_4dp(self.target_min_mm),
            limit_max: self.target_max_mm.and_then(f64_to_decimal_4dp),
            unit: Some(Unit::Mm),
            linked_characteristic_id,
            artifact_ref: None,
            notes: self.summary.clone(),
        }
    }
}

fn f64_to_decimal_4dp(v: f64) -> Option<Decimal> {
    if !v.is_finite() {
        return None;
    }
    Decimal::try_from(v).ok().map(|d| d.round_dp(4).normalize())
}

/// Complete live 3D clearance overlay computed for a routing step on the shop-floor tablet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepClearanceOverlay {
    pub scene_digest: String,
    pub overall_status: ClearanceTrafficLight,
    pub items: Vec<ClearanceOverlayItem>,
}

impl StepClearanceOverlay {
    pub fn has_red(&self) -> bool {
        self.overall_status == ClearanceTrafficLight::Red
    }

    pub fn has_amber(&self) -> bool {
        self.items
            .iter()
            .any(|i| i.traffic_light == ClearanceTrafficLight::Amber)
    }

    pub fn all_green(&self) -> bool {
        self.overall_status == ClearanceTrafficLight::Green
    }

    pub fn item(&self, fit_id: &str) -> Option<&ClearanceOverlayItem> {
        self.items.iter().find(|i| i.fit_id == fit_id)
    }
}

/// Runs REAL `bomcad-fit` measurements across all `step_fit_specs` on `scene` and classifies
/// each mating pair as **Green**, **Amber**, or **Red** for the shop-floor 3D tablet overlay.
pub fn compute_step_3d_clearance_overlay(
    scene: &Scene,
    step_fit_specs: &[StepFitSpec],
) -> ErpResult<StepClearanceOverlay> {
    let prepared = Prepared::new(Arc::new(scene.clone()));
    compute_step_3d_clearance_overlay_prepared(&prepared, step_fit_specs)
}

/// Runs REAL `bomcad-fit` measurements against a pre-built [`bomcad_query::Prepared`] scene.
pub fn compute_step_3d_clearance_overlay_prepared(
    prepared: &Prepared,
    step_fit_specs: &[StepFitSpec],
) -> ErpResult<StepClearanceOverlay> {
    let mut items = Vec::with_capacity(step_fit_specs.len());
    let mut overall = ClearanceTrafficLight::Green;

    for spec in step_fit_specs {
        spec.validate()?;

        let a_ids = resolve_solid_selectors(prepared, &spec.moving_solids, &spec.fit_id, "moving")?;
        let b_ids = resolve_solid_selectors(prepared, &spec.mating_solids, &spec.fit_id, "mating")?;
        let around_ids = if spec.surrounding_solids.is_empty() {
            Vec::new()
        } else {
            resolve_solid_selectors(
                prepared,
                &spec.surrounding_solids,
                &spec.fit_id,
                "surrounding",
            )?
        };

        let meant = spec.to_meant();
        let report = fit_measure(
            prepared,
            &a_ids,
            &b_ids,
            &around_ids,
            &meant,
            &FitOptions::default(),
        )
        .map_err(|e| {
            ErpError::Validation(format!(
                "bomcad-fit measurement failed for '{}': {e:#}",
                spec.fit_id
            ))
        })?;

        let [lo, hi] = report.meant;
        let amber_margin = spec.amber_margin_mm.unwrap_or_else(|| {
            if hi.is_finite() {
                ((hi - lo) * 0.15).clamp(0.01, 0.05)
            } else {
                0.10
            }
        });

        let least_mm = report.least.as_ref().map(|l| l.mm);
        let traffic_light = classify_traffic_light(report.state, least_mm, lo, hi, amber_margin);
        if traffic_light > overall {
            overall = traffic_light;
        }

        let a_names = names_for_ids(prepared, &a_ids);
        let b_names = names_for_ids(prepared, &b_ids);
        let a_label = a_names.join("+");
        let b_label = b_names.join("+");

        items.push(ClearanceOverlayItem {
            fit_id: spec.fit_id.clone(),
            label: spec.label.clone(),
            kind: report.kind,
            moving_solids: a_names,
            mating_solids: b_names,
            target_min_mm: lo,
            target_max_mm: hi.is_finite().then_some(hi),
            least_clearance_mm: least_mm,
            tightest_point_a: report.least.as_ref().map(|l| l.on_a),
            tightest_point_b: report.least.as_ref().map(|l| l.on_b),
            interference_mm3: report.interference_mm3,
            pull_direction: report.pull.direction,
            pull_clear_mm: report.pull.clear_mm,
            travel_free_mm: report.travel.as_ref().map(|t| t.free_mm),
            meeting_area_a_mm2: report.meeting_a.area_mm2,
            fit_state: FitOverlayState::from(report.state),
            traffic_light,
            amber_margin_mm: amber_margin,
            reasons: report.reasons_of(&a_label, &b_label),
            summary: report.summary_of(&a_label, &b_label),
        });
    }

    Ok(StepClearanceOverlay {
        scene_digest: prepared.scene().digest.clone(),
        overall_status: overall,
        items,
    })
}

fn resolve_solid_selectors(
    prepared: &Prepared,
    selectors: &[String],
    fit_id: &str,
    role: &str,
) -> ErpResult<Vec<usize>> {
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for sel in selectors {
        let matched = prepared.matches(sel);
        if matched.is_empty() {
            return Err(ErpError::NotFound(format!(
                "step fit '{fit_id}' {role} solid selector '{sel}' matched no solid in scene"
            )));
        }
        for idx in matched {
            if seen.insert(idx) {
                ids.push(idx);
            }
        }
    }
    Ok(ids)
}

fn names_for_ids(prepared: &Prepared, ids: &[usize]) -> Vec<String> {
    let all = prepared.names();
    ids.iter()
        .filter_map(|&idx| all.get(idx).cloned())
        .collect()
}

fn classify_traffic_light(
    state: FitState,
    least_mm: Option<f64>,
    lo: f64,
    hi: f64,
    amber_margin: f64,
) -> ClearanceTrafficLight {
    match state {
        FitState::Cuts | FitState::Unmeasured => ClearanceTrafficLight::Red,
        FitState::Fits => {
            let Some(mm) = least_mm else {
                return ClearanceTrafficLight::Red;
            };
            let span = if hi.is_finite() { hi - lo } else { f64::INFINITY };
            let near_lo = amber_margin > 0.0
                && span > 2.0 * amber_margin
                && (mm - lo) < amber_margin;
            let near_hi = hi.is_finite()
                && amber_margin > 0.0
                && span > 2.0 * amber_margin
                && (hi - mm) < amber_margin;
            if near_lo || near_hi {
                ClearanceTrafficLight::Amber
            } else {
                ClearanceTrafficLight::Green
            }
        }
        FitState::Tight => {
            let Some(mm) = least_mm else {
                return ClearanceTrafficLight::Red;
            };
            if (mm >= 0.0 || lo < 0.0) && (lo - mm) <= amber_margin + 1e-9 {
                ClearanceTrafficLight::Amber
            } else {
                ClearanceTrafficLight::Red
            }
        }
        FitState::Loose => {
            let Some(mm) = least_mm else {
                return ClearanceTrafficLight::Red;
            };
            if hi.is_finite() && (mm - hi) <= amber_margin + 1e-9 {
                ClearanceTrafficLight::Amber
            } else {
                ClearanceTrafficLight::Red
            }
        }
    }
}
