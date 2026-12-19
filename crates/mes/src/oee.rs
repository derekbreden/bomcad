//! Structured downtime & scrap reason taxonomy, machine telemetry records, and
//! true OEE (Availability x Performance x Quality) with Six Big Losses Pareto reporting.

use std::collections::BTreeMap;

use bomcad_erp_core::{CompanyCode, PlantId};
pub use bomcad_ops::ScrapCategory;
use bomcad_ops::{Routing, RoutingId, WorkCenterId, WorkOrderId};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::execution::{OperationExecution, OperationExecutionStatus};
use crate::station::StationId;

/// Structured downtime category separating planned stops from unplanned availability losses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DowntimeCategory {
    ShiftChange,
    BreakMeal,
    PlannedPm,
    NoDemand,
    ChangeoverSetup,
    EquipmentBreakdown,
    ToolingChange,
    MaterialShortage,
    QualityHold,
    OperatorWait,
    EngineeringHold,
    #[default]
    OtherUnplanned,
}

impl DowntimeCategory {
    pub fn is_planned(self) -> bool {
        matches!(
            self,
            Self::ShiftChange | Self::BreakMeal | Self::PlannedPm | Self::NoDemand
        )
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::ShiftChange => "DT-SHIFT",
            Self::BreakMeal => "DT-BREAK",
            Self::PlannedPm => "DT-PM",
            Self::NoDemand => "DT-IDLE-DEMAND",
            Self::ChangeoverSetup => "DT-SETUP",
            Self::EquipmentBreakdown => "DT-BREAKDOWN",
            Self::ToolingChange => "DT-TOOL",
            Self::MaterialShortage => "DT-MAT",
            Self::QualityHold => "DT-QA-HOLD",
            Self::OperatorWait => "DT-OP-WAIT",
            Self::EngineeringHold => "DT-ENG-HOLD",
            Self::OtherUnplanned => "DT-OTHER",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ShiftChange => "Shift change",
            Self::BreakMeal => "Break or meal",
            Self::PlannedPm => "Planned preventive maintenance",
            Self::NoDemand => "No scheduled demand",
            Self::ChangeoverSetup => "Changeover / setup",
            Self::EquipmentBreakdown => "Equipment breakdown",
            Self::ToolingChange => "Tooling change or wear",
            Self::MaterialShortage => "Material shortage",
            Self::QualityHold => "Quality hold / inspection",
            Self::OperatorWait => "Waiting for operator",
            Self::EngineeringHold => "Engineering hold / ECO",
            Self::OtherUnplanned => "Other unplanned downtime",
        }
    }

    pub fn six_big_loss(self) -> Option<SixBigLoss> {
        match self {
            Self::ShiftChange | Self::BreakMeal | Self::PlannedPm | Self::NoDemand => None,
            Self::EquipmentBreakdown => Some(SixBigLoss::EquipmentFailure),
            Self::ChangeoverSetup | Self::ToolingChange => Some(SixBigLoss::SetupAndAdjustment),
            Self::MaterialShortage
            | Self::QualityHold
            | Self::OperatorWait
            | Self::EngineeringHold
            | Self::OtherUnplanned => Some(SixBigLoss::IdlingAndMinorStops),
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::ShiftChange,
            Self::BreakMeal,
            Self::PlannedPm,
            Self::NoDemand,
            Self::ChangeoverSetup,
            Self::EquipmentBreakdown,
            Self::ToolingChange,
            Self::MaterialShortage,
            Self::QualityHold,
            Self::OperatorWait,
            Self::EngineeringHold,
            Self::OtherUnplanned,
        ]
    }
}

/// Classical Nakajima Six Big Losses bucket for OEE Pareto drill-down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SixBigLoss {
    EquipmentFailure,
    SetupAndAdjustment,
    IdlingAndMinorStops,
    ReducedSpeed,
    ProcessDefects,
    ReducedYield,
}

impl SixBigLoss {
    pub fn label(self) -> &'static str {
        match self {
            Self::EquipmentFailure => "Equipment failure",
            Self::SetupAndAdjustment => "Setup and adjustment",
            Self::IdlingAndMinorStops => "Idling and minor stops",
            Self::ReducedSpeed => "Reduced speed",
            Self::ProcessDefects => "Process defects",
            Self::ReducedYield => "Reduced yield (setup scrap)",
        }
    }
}

/// Single entry in the shop-floor downtime and scrap reason catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasonCatalogEntry {
    pub code: String,
    pub category: String,
    pub label: String,
    pub planned: bool,
}

/// Standard factory catalog of planned downtime, unplanned downtime, and scrap reasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasonCatalog {
    pub planned_downtime: Vec<ReasonCatalogEntry>,
    pub unplanned_downtime: Vec<ReasonCatalogEntry>,
    pub scrap_reasons: Vec<ReasonCatalogEntry>,
}

impl ReasonCatalog {
    pub fn standard() -> Self {
        let mut planned_downtime = Vec::new();
        let mut unplanned_downtime = Vec::new();
        for cat in DowntimeCategory::all() {
            let entry = ReasonCatalogEntry {
                code: cat.code().to_string(),
                category: serde_json::to_value(cat)
                    .ok()
                    .and_then(|v| v.as_str().map(ToOwned::to_owned))
                    .unwrap_or_else(|| cat.code().to_string()),
                label: cat.label().to_string(),
                planned: cat.is_planned(),
            };
            if cat.is_planned() {
                planned_downtime.push(entry);
            } else {
                unplanned_downtime.push(entry);
            }
        }
        let scrap_cats = [
            ScrapCategory::DimensionalOot,
            ScrapCategory::SurfaceFinish,
            ScrapCategory::ToolBreakageChatter,
            ScrapCategory::MaterialDefect,
            ScrapCategory::SetupPiece,
            ScrapCategory::AssemblyError,
            ScrapCategory::HandlingDamage,
            ScrapCategory::OutsideProcessDefect,
            ScrapCategory::Other,
        ];
        let scrap_reasons = scrap_cats
            .into_iter()
            .map(|cat| ReasonCatalogEntry {
                code: cat.code().to_string(),
                category: serde_json::to_value(cat)
                    .ok()
                    .and_then(|v| v.as_str().map(ToOwned::to_owned))
                    .unwrap_or_else(|| cat.code().to_string()),
                label: cat.label().to_string(),
                planned: false,
            })
            .collect();
        Self {
            planned_downtime,
            unplanned_downtime,
            scrap_reasons,
        }
    }
}

/// Unidirectional machine state reported by edge telemetry collectors (MTConnect / OPC-UA).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineEventState {
    Running,
    Idle,
    Alarm,
    Setup,
}

/// Idempotent machine-state telemetry slice ingested from an edge bridge to feed OEE.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineEventRecord {
    pub event_key: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub work_center_id: WorkCenterId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub station_id: Option<StationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_order_id: Option<WorkOrderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_step_seq: Option<u32>,
    pub state: MachineEventState,
    pub recorded_at: DateTime<Utc>,
    pub duration_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alarm_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alarm_message: Option<String>,
}

/// One row in the Six Big Losses Pareto ranking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SixBigLossRow {
    pub loss: SixBigLoss,
    pub label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub lost_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub share_pct: Decimal,
    pub occurrences: u64,
}

/// Downtime or scrap category Pareto bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryParetoRow {
    pub code: String,
    pub label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub value: Decimal,
    pub occurrences: u64,
}

/// OEE breakdown for a single work center.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCenterOeeRow {
    pub work_center_id: WorkCenterId,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_production_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_downtime_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unplanned_downtime_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub good_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub availability_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub performance_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub quality_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub oee_pct: Decimal,
}

/// Complete OEE summary with Availability, Performance, Quality, OEE, and Six Big Losses Pareto.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OeeReport {
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_production_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ideal_run_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_downtime_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unplanned_downtime_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub good_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub availability_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub performance_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub quality_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub oee_pct: Decimal,
    pub six_big_losses: Vec<SixBigLossRow>,
    pub downtime_pareto: Vec<CategoryParetoRow>,
    pub scrap_pareto: Vec<CategoryParetoRow>,
    pub by_work_center: Vec<WorkCenterOeeRow>,
}

/// Optional scope filter when aggregating an [`OeeReport`].
#[derive(Debug, Clone, Default)]
pub struct OeeQueryFilter {
    pub work_center_id: Option<WorkCenterId>,
    pub from_date: Option<NaiveDate>,
    pub to_date: Option<NaiveDate>,
    pub as_of: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct WcAccum {
    run_min: Decimal,
    ideal_run_min: Decimal,
    planned_dt_min: Decimal,
    unplanned_dt_min: Decimal,
    good_qty: Decimal,
    scrap_qty: Decimal,
}

fn round2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

fn secs_to_min(secs: u64) -> Decimal {
    (Decimal::from(secs) / Decimal::from(60)).round_dp(4)
}

fn compute_apq(acc: &WcAccum) -> (Decimal, Decimal, Decimal, Decimal, Decimal) {
    let ppt = acc.run_min + acc.unplanned_dt_min;
    let hundred = Decimal::from(100);
    let availability = if ppt > Decimal::ZERO {
        (acc.run_min / ppt).min(Decimal::ONE).max(Decimal::ZERO)
    } else {
        Decimal::ZERO
    };
    let performance = if acc.run_min > Decimal::ZERO {
        (acc.ideal_run_min / acc.run_min)
            .min(Decimal::ONE)
            .max(Decimal::ZERO)
    } else {
        Decimal::ZERO
    };
    let total_units = acc.good_qty + acc.scrap_qty;
    let quality = if total_units > Decimal::ZERO {
        (acc.good_qty / total_units)
            .min(Decimal::ONE)
            .max(Decimal::ZERO)
    } else if acc.run_min > Decimal::ZERO {
        Decimal::ONE
    } else {
        Decimal::ZERO
    };
    let oee = availability * performance * quality;
    (
        round2(ppt),
        round2(availability * hundred),
        round2(performance * hundred),
        round2(quality * hundred),
        round2(oee * hundred),
    )
}

/// Computes an [`OeeReport`] from shop-floor [`OperationExecution`]s, routing standards, and
/// edge [`MachineEventRecord`] telemetry.
pub fn compute_oee_report(
    executions: &[OperationExecution],
    routings: &BTreeMap<RoutingId, Routing>,
    work_order_routings: &BTreeMap<WorkOrderId, RoutingId>,
    machine_events: &[MachineEventRecord],
    filter: &OeeQueryFilter,
) -> OeeReport {
    let mut by_wc: BTreeMap<WorkCenterId, WcAccum> = BTreeMap::new();
    let mut loss_acc: BTreeMap<SixBigLoss, (Decimal, u64)> = BTreeMap::new();
    let mut dt_pareto: BTreeMap<DowntimeCategory, (Decimal, u64)> = BTreeMap::new();
    let mut scrap_pareto: BTreeMap<ScrapCategory, (Decimal, u64)> = BTreeMap::new();

    for ex in executions {
        if let Some(ref wc_f) = filter.work_center_id
            && &ex.work_center_id != wc_f
        {
            continue;
        }
        let ex_date = ex.started_at.date_naive();
        if filter.from_date.is_some_and(|d| ex_date < d)
            || filter.to_date.is_some_and(|d| ex_date > d)
        {
            continue;
        }

        let acc = by_wc.entry(ex.work_center_id.clone()).or_default();
        let as_of = if ex.status == OperationExecutionStatus::Completed {
            None
        } else {
            filter.as_of
        };
        let setup_min = ex
            .elapsed_setup_minutes(as_of)
            .unwrap_or(ex.actual_setup_minutes);
        let run_only = ex
            .elapsed_run_minutes(as_of)
            .unwrap_or(ex.actual_run_minutes);
        let unattended = ex
            .elapsed_unattended_minutes(as_of)
            .unwrap_or_else(|_| secs_to_min(ex.unattended_elapsed_secs));
        let exec_run_min = run_only + unattended;
        acc.run_min += exec_run_min;

        if setup_min > Decimal::ZERO {
            acc.unplanned_dt_min += setup_min;
            let e = loss_acc
                .entry(SixBigLoss::SetupAndAdjustment)
                .or_insert((Decimal::ZERO, 0));
            e.0 += setup_min;
            e.1 += 1;
            let d = dt_pareto
                .entry(DowntimeCategory::ChangeoverSetup)
                .or_insert((Decimal::ZERO, 0));
            d.0 += setup_min;
            d.1 += 1;
        }

        for pause in &ex.pauses {
            let Some(end) = pause.resumed_at.or(as_of) else {
                continue;
            };
            let ms = (end - pause.paused_at).num_milliseconds();
            if ms <= 0 {
                continue;
            }
            let mins = (Decimal::from(ms) / Decimal::from(60_000)).round_dp(4);
            if pause.category.is_planned() {
                acc.planned_dt_min += mins;
            } else {
                acc.unplanned_dt_min += mins;
                if let Some(bucket) = pause.category.six_big_loss() {
                    let e = loss_acc.entry(bucket).or_insert((Decimal::ZERO, 0));
                    e.0 += mins;
                    e.1 += 1;
                }
                let d = dt_pareto
                    .entry(pause.category)
                    .or_insert((Decimal::ZERO, 0));
                d.0 += mins;
                d.1 += 1;
            }
        }

        let ideal_per_unit = work_order_routings
            .get(&ex.work_order_id)
            .and_then(|rid| routings.get(rid))
            .and_then(|r| r.operation(ex.routing_step_seq))
            .map(|o| o.run_minutes_per_unit)
            .unwrap_or_else(|| {
                if ex.qty.value > Decimal::ZERO {
                    ex.run_target_minutes / ex.qty.value
                } else {
                    Decimal::ZERO
                }
            });

        let total_units = ex.good_qty + ex.scrap_qty;
        let ideal_for_exec = ideal_per_unit * total_units;
        acc.ideal_run_min += ideal_for_exec;
        acc.good_qty += ex.good_qty;
        acc.scrap_qty += ex.scrap_qty;

        if exec_run_min > ideal_for_exec && total_units > Decimal::ZERO {
            let speed_loss = exec_run_min - ideal_for_exec;
            let e = loss_acc
                .entry(SixBigLoss::ReducedSpeed)
                .or_insert((Decimal::ZERO, 0));
            e.0 += speed_loss;
            e.1 += 1;
        }
        if ex.scrap_qty > Decimal::ZERO {
            let cat = ex.scrap_category.unwrap_or(ScrapCategory::Other);
            let s = scrap_pareto.entry(cat).or_insert((Decimal::ZERO, 0));
            s.0 += ex.scrap_qty;
            s.1 += 1;
            let bucket = if cat == ScrapCategory::SetupPiece {
                SixBigLoss::ReducedYield
            } else {
                SixBigLoss::ProcessDefects
            };
            let scrap_lost_min = if ideal_per_unit > Decimal::ZERO {
                ideal_per_unit * ex.scrap_qty
            } else {
                Decimal::ZERO
            };
            let e = loss_acc.entry(bucket).or_insert((Decimal::ZERO, 0));
            e.0 += scrap_lost_min;
            e.1 += 1;
        }
    }

    for ev in machine_events {
        if let Some(ref wc_f) = filter.work_center_id
            && &ev.work_center_id != wc_f
        {
            continue;
        }
        let ev_date = ev.recorded_at.date_naive();
        if filter.from_date.is_some_and(|d| ev_date < d)
            || filter.to_date.is_some_and(|d| ev_date > d)
        {
            continue;
        }
        let mins = secs_to_min(ev.duration_seconds);
        let acc = by_wc.entry(ev.work_center_id.clone()).or_default();
        match ev.state {
            MachineEventState::Running => {
                acc.run_min += mins;
                if let Some(cycles) = ev.cycle_count
                    && cycles > 0
                {
                    let c_dec = Decimal::from(cycles);
                    let ideal_per_unit = ev
                        .work_order_id
                        .as_ref()
                        .and_then(|wo| work_order_routings.get(wo))
                        .and_then(|rid| routings.get(rid))
                        .and_then(|r| {
                            ev.routing_step_seq
                                .and_then(|s| r.operation(s))
                                .or_else(|| r.operations.first())
                        })
                        .map(|o| o.run_minutes_per_unit)
                        .unwrap_or_else(|| if cycles > 0 { mins / c_dec } else { Decimal::ZERO });
                    acc.ideal_run_min += ideal_per_unit * c_dec;
                    acc.good_qty += c_dec;
                } else {
                    acc.ideal_run_min += mins;
                }
            }
            MachineEventState::Alarm => {
                acc.unplanned_dt_min += mins;
                let e = loss_acc
                    .entry(SixBigLoss::EquipmentFailure)
                    .or_insert((Decimal::ZERO, 0));
                e.0 += mins;
                e.1 += 1;
                let d = dt_pareto
                    .entry(DowntimeCategory::EquipmentBreakdown)
                    .or_insert((Decimal::ZERO, 0));
                d.0 += mins;
                d.1 += 1;
            }
            MachineEventState::Idle => {
                acc.unplanned_dt_min += mins;
                let e = loss_acc
                    .entry(SixBigLoss::IdlingAndMinorStops)
                    .or_insert((Decimal::ZERO, 0));
                e.0 += mins;
                e.1 += 1;
                let d = dt_pareto
                    .entry(DowntimeCategory::OperatorWait)
                    .or_insert((Decimal::ZERO, 0));
                d.0 += mins;
                d.1 += 1;
            }
            MachineEventState::Setup => {
                acc.unplanned_dt_min += mins;
                let e = loss_acc
                    .entry(SixBigLoss::SetupAndAdjustment)
                    .or_insert((Decimal::ZERO, 0));
                e.0 += mins;
                e.1 += 1;
                let d = dt_pareto
                    .entry(DowntimeCategory::ChangeoverSetup)
                    .or_insert((Decimal::ZERO, 0));
                d.0 += mins;
                d.1 += 1;
            }
        }
    }

    let mut total = WcAccum::default();
    let mut wc_rows = Vec::with_capacity(by_wc.len());
    for (wc_id, acc) in by_wc {
        total.run_min += acc.run_min;
        total.ideal_run_min += acc.ideal_run_min;
        total.planned_dt_min += acc.planned_dt_min;
        total.unplanned_dt_min += acc.unplanned_dt_min;
        total.good_qty += acc.good_qty;
        total.scrap_qty += acc.scrap_qty;
        let (ppt, a, p, q, oee) = compute_apq(&acc);
        wc_rows.push(WorkCenterOeeRow {
            work_center_id: wc_id,
            planned_production_minutes: ppt,
            run_minutes: round2(acc.run_min),
            planned_downtime_minutes: round2(acc.planned_dt_min),
            unplanned_downtime_minutes: round2(acc.unplanned_dt_min),
            good_qty: acc.good_qty.normalize(),
            scrap_qty: acc.scrap_qty.normalize(),
            availability_pct: a,
            performance_pct: p,
            quality_pct: q,
            oee_pct: oee,
        });
    }

    let (ppt, a_pct, p_pct, q_pct, oee_pct) = compute_apq(&total);
    let total_loss_min: Decimal = loss_acc.values().map(|(m, _)| *m).sum();
    let mut six_big_losses: Vec<SixBigLossRow> = loss_acc
        .into_iter()
        .filter(|(_, (m, _))| *m > Decimal::ZERO)
        .map(|(loss, (mins, occurrences))| {
            let share_pct = if total_loss_min > Decimal::ZERO {
                round2((mins / total_loss_min) * Decimal::from(100))
            } else {
                Decimal::ZERO
            };
            SixBigLossRow {
                loss,
                label: loss.label().to_string(),
                lost_minutes: round2(mins),
                share_pct,
                occurrences,
            }
        })
        .collect();
    six_big_losses.sort_by(|a, b| b.lost_minutes.cmp(&a.lost_minutes).then(a.loss.cmp(&b.loss)));

    let mut downtime_pareto: Vec<CategoryParetoRow> = dt_pareto
        .into_iter()
        .filter(|(_, (m, _))| *m > Decimal::ZERO)
        .map(|(cat, (mins, occurrences))| CategoryParetoRow {
            code: cat.code().to_string(),
            label: cat.label().to_string(),
            value: round2(mins),
            occurrences,
        })
        .collect();
    downtime_pareto.sort_by(|a, b| b.value.cmp(&a.value).then(a.code.cmp(&b.code)));

    let mut scrap_pareto_rows: Vec<CategoryParetoRow> = scrap_pareto
        .into_iter()
        .filter(|(_, (q, _))| *q > Decimal::ZERO)
        .map(|(cat, (qty, occurrences))| CategoryParetoRow {
            code: cat.code().to_string(),
            label: cat.label().to_string(),
            value: qty.normalize(),
            occurrences,
        })
        .collect();
    scrap_pareto_rows.sort_by(|a, b| b.value.cmp(&a.value).then(a.code.cmp(&b.code)));

    OeeReport {
        planned_production_minutes: ppt,
        run_minutes: round2(total.run_min),
        ideal_run_minutes: round2(total.ideal_run_min),
        planned_downtime_minutes: round2(total.planned_dt_min),
        unplanned_downtime_minutes: round2(total.unplanned_dt_min),
        good_qty: total.good_qty.normalize(),
        scrap_qty: total.scrap_qty.normalize(),
        availability_pct: a_pct,
        performance_pct: p_pct,
        quality_pct: q_pct,
        oee_pct,
        six_big_losses,
        downtime_pareto,
        scrap_pareto: scrap_pareto_rows,
        by_work_center: wc_rows,
    }
}
