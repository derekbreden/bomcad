//! In-process shop-floor QA gating: live caliper/torque/hi-pot tolerance evaluation against
//! `bomcad_quality::InspectionPlan`, automatic `bomcad_quality::Ncr` creation on out-of-tolerance
//! failures, `OperationGate::BlockedByNcr` enforcement, SAP `322` Quarantine movement intents,
//! and QA MRB disposition unlocks.

use std::collections::BTreeSet;
use std::fmt;

use bomcad_erp_core::{
    Actor, CompanyCode, ErpError, ErpResult, EventEnvelope, EventStore, JournalEntry, LotId,
    PartId, PlantId, Qty, Revision, SerialNo, StorageLocation, Unit, accounts,
};
use bomcad_ledger::{MovementRequest, MovementType};
use bomcad_ops::{WorkOrder, WorkOrderId};
use bomcad_quality::{
    CheckVerdict, DigitalCheckEvidence, Disposition, InspectionPlanId, InspectionRecord,
    InspectionVerdict, Ncr, NcrId, NcrSeverity, NcrStatus, OpenNcrInput, PhysicalMeasurement,
    QualityEngine, RecordInspectionInput,
};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::station::StationId;

/// Downstream progression gate attached to a work-order step (and parent serial when serialized).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OperationGate {
    /// Step has not yet been cleared or blocked by an in-process QA gate.
    #[default]
    Pending,
    /// In-process QA passed; downstream operation step is unlocked.
    Unlocked {
        inspection_record_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unlocked_next_step_seq: Option<u32>,
    },
    /// Out-of-tolerance failure locked this serial/operation until QA MRB disposition.
    BlockedByNcr(NcrId),
    /// QA MRB dispositioned the NCR (`UseAsIs` or `Rework`) and unlocked the gate.
    UnlockedByMrb {
        ncr_id: NcrId,
        disposition: Disposition,
        decided_by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rework_routing_id: Option<String>,
    },
    /// QA MRB rejected the assembly (`Scrap` or `ReturnToVendor`); downstream remains blocked.
    RejectedByMrb {
        ncr_id: NcrId,
        disposition: Disposition,
    },
}

impl fmt::Display for OperationGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending => f.write_str("The inspection is pending."),
            Self::Unlocked {
                inspection_record_id,
                ..
            } => {
                write!(f, "Inspection {inspection_record_id} cleared this step.")
            }
            Self::BlockedByNcr(id) => {
                write!(
                    f,
                    "Quality must record a decision on {id} before work can continue."
                )
            }
            Self::UnlockedByMrb {
                ncr_id,
                disposition,
                ..
            }
            | Self::RejectedByMrb {
                ncr_id,
                disposition,
            } => {
                let action = match disposition {
                    Disposition::UseAsIs => "use the part as is",
                    Disposition::Rework => "rework the part",
                    Disposition::Scrap => "scrap the part",
                    Disposition::ReturnToVendor => "return the part to the vendor",
                };
                write!(f, "Quality decided to {action} under {ncr_id}.")?;
                if self.is_blocked() {
                    f.write_str(" This step cannot be resumed.")?;
                }
                Ok(())
            }
        }
    }
}

impl OperationGate {
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::BlockedByNcr(_) | Self::RejectedByMrb { .. })
    }

    pub fn blocking_ncr_id(&self) -> Option<&NcrId> {
        match self {
            Self::BlockedByNcr(id) | Self::RejectedByMrb { ncr_id: id, .. } => Some(id),
            _ => None,
        }
    }

    pub fn allows_downstream(&self) -> bool {
        matches!(self, Self::Unlocked { .. } | Self::UnlockedByMrb { .. })
    }
}

/// Generated SAP `322` (`MoveToQuarantine`) stock movement intent produced automatically when
/// an in-process station measurement fails tolerances and opens an NCR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineMovementIntent {
    /// SAP MATDOC movement type code: `"322"`.
    pub sap_movement_code: String,
    pub movement_type: MovementType,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    pub part_id: PartId,
    pub revision: Revision,
    pub qty: Qty,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    pub ncr_id: NcrId,
    pub reason: String,
    pub posting_date: NaiveDate,
    /// Ready-to-post `bomcad-ledger` `322` movement request targeting `StockBucket::Quarantine`.
    pub movement_request: MovementRequest,
}

impl QuarantineMovementIntent {
    #[allow(clippy::too_many_arguments)]
    pub fn for_ncr(
        order: &WorkOrder,
        routing_step_seq: u32,
        storage_location: StorageLocation,
        ncr: &Ncr,
        reason: String,
        posting_date: NaiveDate,
    ) -> Self {
        let mut req = MovementRequest::move_to_quarantine(
            order.company.clone(),
            order.plant.clone(),
            storage_location.clone(),
            order.part_id.clone(),
            ncr.affected_qty,
            posting_date,
            ncr.id.as_str(),
        )
        .with_order_id(order.id.as_str())
        .with_unit_cost(ncr.unit_cost)
        .with_currency(ncr.currency)
        .with_reason(reason.clone());

        if let Some(lot) = &ncr.lot_id {
            req = req.with_lot(lot.clone());
        }
        if let Some(sn) = &ncr.serial_no {
            req = req.with_serial(sn.clone());
        }
        if let Some(wbs) = &order.wbs_id {
            req = req.with_wbs(wbs.clone());
        }
        if let Some(sha) = &order.git_commit {
            req = req.with_git_commit(sha.clone());
        }

        Self {
            sap_movement_code: MovementType::MoveToQuarantine.sap_code().to_string(),
            movement_type: MovementType::MoveToQuarantine,
            company: order.company.clone(),
            plant: order.plant.clone(),
            storage_location,
            part_id: order.part_id.clone(),
            revision: order.revision.clone(),
            qty: ncr.affected_qty,
            lot_id: ncr.lot_id.clone(),
            serial_no: ncr.serial_no.clone(),
            work_order_id: order.id.clone(),
            routing_step_seq,
            ncr_id: ncr.id.clone(),
            reason,
            posting_date,
            movement_request: req,
        }
    }
}

/// Shop-floor station measurement payload evaluated against a registered `InspectionPlan`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StationMeasurementInput {
    pub inspection_id: String,
    pub station_id: StationId,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    /// Optional explicit next routing step unlocked on pass (auto-resolved from routing when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step_seq: Option<u32>,
    pub plan_id: InspectionPlanId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_serial: Option<SerialNo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub measured_at: DateTime<Utc>,
    pub storage_location: StorageLocation,
    pub affected_qty: Qty,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    pub measurements: Vec<PhysicalMeasurement>,
    #[serde(default)]
    pub digital_checks: Vec<DigitalCheckEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail_severity: Option<NcrSeverity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ncr_id_override: Option<NcrId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unit_cost_override: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_inventory_account: Option<String>,
}

/// Outcome of recording a live station QA measurement (either unlocked next step or auto-NCR lock).
#[derive(Debug, Clone)]
pub struct StationQaOutcome {
    pub verdict: InspectionVerdict,
    pub gate: OperationGate,
    pub inspection: InspectionRecord,
    pub ncr: Option<Ncr>,
    pub ncr_journal_entry: Option<JournalEntry>,
    pub quarantine_intent: Option<QuarantineMovementIntent>,
    pub unlocked_next_step_seq: Option<u32>,
    pub events: Vec<EventEnvelope>,
}

/// Outcome of evaluating an MRB disposition to unlock or permanently reject a locked operation gate.
#[derive(Debug, Clone)]
pub struct MrbUnlockOutcome {
    pub ncr_id: NcrId,
    pub disposition: Disposition,
    pub gate: OperationGate,
    pub events: Vec<EventEnvelope>,
}

/// Convenience helper for constructing a caliper measurement sample in millimetres.
pub fn caliper_measurement_mm(
    characteristic_id: impl Into<String>,
    sample_no: u32,
    mm: Decimal,
    gauge_id: impl Into<String>,
) -> PhysicalMeasurement {
    PhysicalMeasurement {
        characteristic_id: characteristic_id.into(),
        sample_no,
        measured: Qty::new(mm, Unit::Mm),
        is_coupon: false,
        gauge_id: Some(gauge_id.into()),
        notes: Some("Station digital caliper reading (mm)".into()),
    }
}

/// Convenience helper for constructing a hi-pot dielectric withstand voltage sample in volts.
pub fn hipot_measurement_volts(
    characteristic_id: impl Into<String>,
    sample_no: u32,
    volts: Decimal,
    tester_id: impl Into<String>,
) -> PhysicalMeasurement {
    PhysicalMeasurement {
        characteristic_id: characteristic_id.into(),
        sample_no,
        measured: Qty::new(volts, Unit::Volt),
        is_coupon: false,
        gauge_id: Some(tester_id.into()),
        notes: Some("Station Hi-Pot dielectric withstand test (V)".into()),
    }
}

/// Convenience helper for constructing a digital torque wrench sample (N·m recorded as scalar `Unit::Ea`).
pub fn torque_measurement_nm(
    characteristic_id: impl Into<String>,
    sample_no: u32,
    newton_meters: Decimal,
    wrench_id: impl Into<String>,
) -> PhysicalMeasurement {
    PhysicalMeasurement {
        characteristic_id: characteristic_id.into(),
        sample_no,
        measured: Qty::new(newton_meters, Unit::Ea),
        is_coupon: false,
        gauge_id: Some(wrench_id.into()),
        notes: Some("Station digital torque wrench reading (N·m)".into()),
    }
}

/// Evaluates `input` against the registered [`bomcad_quality::InspectionPlan`] in `quality`,
/// opening an automatic [`bomcad_quality::Ncr`] and building a SAP `322`
/// [`QuarantineMovementIntent`] whenever any characteristic or digital check fails.
#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_station_measurement(
    store: &dyn EventStore,
    quality: &mut QualityEngine,
    actor: &Actor,
    order: &WorkOrder,
    input: &StationMeasurementInput,
    resolved_next_step_seq: Option<u32>,
    generated_ncr_id: NcrId,
) -> ErpResult<StationQaOutcome> {
    bomcad_erp_core::Authorizer::check_any(
        actor,
        &[
            bomcad_erp_core::Permission::ManageQuality,
            bomcad_erp_core::Permission::ReleaseProduction,
            bomcad_erp_core::Permission::PostStock,
        ],
        &order.company,
        Some(&order.plant),
    )?;
    // Once authorized as QA or a shop-floor station operator in this company/plant, delegate the
    // kiosk inspection & automatic out-of-spec quarantine hold NCR under a scoped QA actor
    // preserving actor identity and company/plant bounds (never granting MRB/CAPA permissions).
    let qa_actor = Actor {
        id: actor.id.clone(),
        display_name: actor.display_name.clone(),
        roles: vec![bomcad_erp_core::Role::QualityInspector],
        allowed_companies: actor.allowed_companies.clone(),
        allowed_plants: actor.allowed_plants.clone(),
    };

    if input.affected_qty.value <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "station measurement affected_qty must be positive".into(),
        ));
    }
    let plan = quality.plan(&input.plan_id).cloned().ok_or_else(|| {
        ErpError::NotFound(format!("inspection plan '{}' not found", input.plan_id))
    })?;
    if plan.part_id != order.part_id {
        return Err(ErpError::Validation(format!(
            "inspection plan '{}' is for part '{}', which does not match work order '{}' part '{}'",
            plan.id, plan.part_id, order.id, order.part_id
        )));
    }

    let inspected_date = input.measured_at.date_naive();
    let insp_outcome = quality.record_inspection(
        store,
        &qa_actor,
        RecordInspectionInput {
            id: input.inspection_id.clone(),
            company: order.company.clone(),
            plant: order.plant.clone(),
            plan_id: input.plan_id.clone(),
            lot_id: input.lot_id.clone(),
            serial_no: input.parent_serial.clone(),
            work_order_id: Some(order.id.0.clone()),
            purchase_order_id: None,
            wbs_id: order.wbs_id.clone(),
            inspected_at: inspected_date,
            git_commit: input.git_commit.clone().or_else(|| order.git_commit.clone()),
            digital_checks: input.digital_checks.clone(),
            measurements: input.measurements.clone(),
        },
    )?;

    let mut all_events = insp_outcome.events;
    let record = insp_outcome.record;

    match record.verdict {
        InspectionVerdict::Pass => {
            let gate = OperationGate::Unlocked {
                inspection_record_id: record.id.clone(),
                unlocked_next_step_seq: resolved_next_step_seq,
            };
            Ok(StationQaOutcome {
                verdict: InspectionVerdict::Pass,
                gate,
                inspection: record,
                ncr: None,
                ncr_journal_entry: None,
                quarantine_intent: None,
                unlocked_next_step_seq: resolved_next_step_seq,
                events: all_events,
            })
        }
        InspectionVerdict::Fail => {
            let ncr_id = input.ncr_id_override.clone().unwrap_or(generated_ncr_id);

            // Auto-derive severity & defect codes from failed characteristics and digital checks.
            let mut defect_codes_set: BTreeSet<String> = BTreeSet::new();
            let mut any_critical_failed = false;

            for res in &record.evaluated_results {
                if !res.passed {
                    defect_codes_set.insert(format!("OOT-{}", res.characteristic_id));
                    if plan
                        .characteristic(&res.characteristic_id)
                        .is_some_and(|c| c.critical)
                    {
                        any_critical_failed = true;
                    }
                }
            }
            for dc in &record.digital_checks {
                if dc.verdict == CheckVerdict::Fail {
                    defect_codes_set.insert(format!("CAD-FAIL-{}", dc.check_id));
                    any_critical_failed = true;
                }
            }
            if defect_codes_set.is_empty() {
                defect_codes_set.insert("OOT-INPROCESS".into());
            }

            let severity = input.fail_severity.unwrap_or(if any_critical_failed {
                NcrSeverity::Critical
            } else {
                NcrSeverity::Major
            });

            let description = if record.failure_reasons.is_empty() {
                format!(
                    "In-process station QA failure on {} op {} at station {}",
                    order.id, input.routing_step_seq, input.station_id
                )
            } else {
                format!(
                    "In-process QA failure on {} op {} (station {}): {}",
                    order.id,
                    input.routing_step_seq,
                    input.station_id,
                    record.failure_reasons.join("; ")
                )
            };

            let unit_cost = input.unit_cost_override.unwrap_or(order.standard_unit_cost);
            let source_account = input
                .source_inventory_account
                .clone()
                .unwrap_or_else(|| accounts::INVENTORY_WIP.to_string());

            let ncr_outcome = quality.open_ncr(
                store,
                &qa_actor,
                OpenNcrInput {
                    id: ncr_id.clone(),
                    company: order.company.clone(),
                    plant: order.plant.clone(),
                    inspection_record_id: Some(record.id.clone()),
                    part_id: order.part_id.clone(),
                    revision: order.revision.clone(),
                    lot_id: input.lot_id.clone(),
                    serial_no: input.parent_serial.clone(),
                    affected_qty: input.affected_qty,
                    unit_cost,
                    currency: order.currency,
                    source_inventory_account: source_account,
                    severity,
                    description: description.clone(),
                    defect_codes: defect_codes_set.into_iter().collect(),
                    opened_at: inspected_date,
                    wbs_id: order.wbs_id.clone(),
                },
            )?;
            all_events.extend(ncr_outcome.events);

            let intent = QuarantineMovementIntent::for_ncr(
                order,
                input.routing_step_seq,
                input.storage_location.clone(),
                &ncr_outcome.ncr,
                description,
                inspected_date,
            );
            let gate = OperationGate::BlockedByNcr(ncr_outcome.ncr.id.clone());

            Ok(StationQaOutcome {
                verdict: InspectionVerdict::Fail,
                gate,
                inspection: record,
                ncr: Some(ncr_outcome.ncr),
                ncr_journal_entry: ncr_outcome.journal_entry,
                quarantine_intent: Some(intent),
                unlocked_next_step_seq: None,
                events: all_events,
            })
        }
    }
}

/// Evaluates a QA MRB disposition recorded on `ncr_id` inside `quality` to compute the new
/// [`OperationGate`] state (unlocking for `UseAsIs` / `Rework`, or permanently rejecting for
/// `Scrap` / `ReturnToVendor`).
pub(crate) fn evaluate_mrb_disposition_gate(
    quality: &QualityEngine,
    ncr_id: &NcrId,
) -> ErpResult<(Disposition, OperationGate)> {
    let ncr = quality
        .ncr(ncr_id)
        .ok_or_else(|| ErpError::NotFound(format!("Quality has no record of {ncr_id}. Check the report number.")))?;

    let decision = ncr
        .disposition
        .as_ref()
        .filter(|_| ncr.status != NcrStatus::Open)
        .ok_or_else(|| {
            ErpError::Validation(OperationGate::BlockedByNcr(ncr_id.clone()).to_string())
        })?;

    let new_gate = match decision.disposition {
        Disposition::UseAsIs | Disposition::Rework => OperationGate::UnlockedByMrb {
            ncr_id: ncr.id.clone(),
            disposition: decision.disposition,
            decided_by: decision.decided_by.clone(),
            rework_routing_id: decision.rework_routing_id.clone(),
        },
        Disposition::Scrap | Disposition::ReturnToVendor => OperationGate::RejectedByMrb {
            ncr_id: ncr.id.clone(),
            disposition: decision.disposition,
        },
    };
    Ok((decision.disposition, new_gate))
}
