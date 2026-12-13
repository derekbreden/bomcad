use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    CompanyCode, ErpError, ErpResult, LotId, PartId, PlantId, Qty, Revision, SerialNo, Unit, WbsId,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::gauge::GaugeRegistry;
use crate::plan::{
    CharacteristicKind, DigitalCheckKind, InspectionPlan, InspectionPlanId, InspectionStage,
    PassFailVerdict,
};

/// Outcome of a single BOMCAD digital CAD check (`fit`, `rule`, or `print`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckVerdict {
    Pass,
    Warn,
    Fail,
}

/// Digital engineering check evidence linking BOMCAD CAD `fit`/`rule`/`print` verdicts
/// directly alongside physical shop-floor measurements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigitalCheckEvidence {
    pub check_id: String,
    pub kind: DigitalCheckKind,
    pub name: String,
    pub verdict: CheckVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    /// Optional numeric result from CAD analysis (e.g. `bomcad-fit` least clearance in mm).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_value: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_min: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_max: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    /// Optional linked characteristic ID to cross-compare CAD prediction vs physical coupon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_characteristic_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_ref: Option<String>,
    #[serde(default)]
    pub notes: String,
}

/// Single physical shop-floor or test-coupon measurement sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalMeasurement {
    pub characteristic_id: String,
    pub sample_no: u32,
    pub measured: Qty,
    /// True when measuring a physical test coupon (e.g. 3D-printed clearance coupon).
    #[serde(default)]
    pub is_coupon: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Single attribute Pass/Fail shop-floor inspection check (e.g., M6x1.0 6H thread plug Go/No-Go
/// or Type III hard anodize visual finish) recorded alongside numerical measurements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributeMeasurement {
    pub characteristic_id: String,
    pub sample_no: u32,
    pub verdict: PassFailVerdict,
    /// Optional registered [`crate::GaugeRecord`] ID checked against [`GaugeRegistry`] calibration due dates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_id: Option<String>,
}

/// Auto-evaluated physical or attribute measurement line recorded on an [`InspectionRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacteristicResult {
    pub characteristic_id: String,
    pub sample_no: u32,
    #[serde(default)]
    pub kind: CharacteristicKind,
    pub measured_in_plan_unit: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub nominal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub min_limit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_limit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub deviation: Decimal,
    pub passed: bool,
    pub is_coupon: bool,
    /// Populated for attribute Pass/Fail checks (thread plug Go/No-Go, visual finish, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute_verdict: Option<PassFailVerdict>,
    /// Gauge ID used to capture this measurement (for calibration & AS9102 Form 3 traceability).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_id: Option<String>,
}

/// Quantitative correlation between CAD digital check prediction (e.g. `bomcad-fit` clearance)
/// and measured physical test coupon clearance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouponVsCadDelta {
    pub check_id: String,
    pub characteristic_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub cad_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub physical_coupon_mean: Decimal,
    /// `physical_coupon_mean - cad_value` (positive = looser than CAD, negative = tighter than CAD).
    #[serde(with = "rust_decimal::serde::str")]
    pub offset: Decimal,
    pub unit: Unit,
}

/// Overall Pass/Fail inspection verdict auto-computed from digital checks + physical measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectionVerdict {
    Pass,
    Fail,
}

/// Input payload to record and auto-evaluate an inspection against an [`InspectionPlan`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordInspectionInput {
    pub id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub plan_id: InspectionPlanId,
    pub lot_id: Option<LotId>,
    pub serial_no: Option<SerialNo>,
    pub work_order_id: Option<String>,
    pub purchase_order_id: Option<String>,
    pub wbs_id: Option<WbsId>,
    pub inspected_at: NaiveDate,
    pub git_commit: Option<String>,
    pub digital_checks: Vec<DigitalCheckEvidence>,
    pub measurements: Vec<PhysicalMeasurement>,
}

/// Completed inspection record combining digital CAD checks, physical measurements,
/// coupon-vs-CAD calibration offsets, and auto-computed Pass/Fail verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectionRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub plan_id: InspectionPlanId,
    pub part_id: PartId,
    pub revision: Revision,
    pub stage: InspectionStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    pub inspector_id: String,
    pub inspected_at: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    pub digital_checks: Vec<DigitalCheckEvidence>,
    pub measurements: Vec<PhysicalMeasurement>,
    pub evaluated_results: Vec<CharacteristicResult>,
    pub coupon_vs_cad_deltas: Vec<CouponVsCadDelta>,
    pub failure_reasons: Vec<String>,
    pub verdict: InspectionVerdict,
}

impl InspectionRecord {
    /// Evaluates physical measurements and digital CAD check evidence against `plan`,
    /// auto-computing [`InspectionVerdict::Pass`] or [`InspectionVerdict::Fail`].
    pub fn evaluate(
        plan: &InspectionPlan,
        inspector_id: impl Into<String>,
        input: RecordInspectionInput,
    ) -> ErpResult<Self> {
        Self::evaluate_with_attributes_and_gauges(plan, inspector_id, input, &[], None, false)
    }

    /// Evaluates numerical [`PhysicalMeasurement`]s, attribute [`AttributeMeasurement`]s
    /// ([`PassFailVerdict`]), digital CAD checks, and [`GaugeRegistry`] calibration currency
    /// against `plan`.
    ///
    /// Fails closed with `Err(ErpError::Validation("GAUGE_CALIBRATION_EXPIRED: ..."))` whenever
    /// any measurement references an expired calibrated gauge (`input.inspected_at > calibration_due_date`).
    pub fn evaluate_with_attributes_and_gauges(
        plan: &InspectionPlan,
        inspector_id: impl Into<String>,
        input: RecordInspectionInput,
        attribute_measurements: &[AttributeMeasurement],
        gauge_registry: Option<&GaugeRegistry>,
        require_registered_gauges: bool,
    ) -> ErpResult<Self> {
        let mut evaluated_results =
            Vec::with_capacity(input.measurements.len() + attribute_measurements.len());
        let mut failure_reasons = Vec::new();
        let mut measured_char_ids: BTreeSet<String> = BTreeSet::new();

        // 1. Evaluate every numerical physical measurement against plan characteristic tolerances
        //    and validate calibrated gauge expiration.
        for m in &input.measurements {
            if let Some(reg) = gauge_registry {
                if let Some(gid) = m.gauge_id.as_deref() {
                    if require_registered_gauges {
                        reg.validate_gauge(gid, input.inspected_at)?;
                    } else {
                        reg.validate_if_registered(gid, input.inspected_at)?;
                    }
                } else if require_registered_gauges {
                    return Err(ErpError::Validation(format!(
                        "measurement for characteristic '{}' sample {} requires a registered gauge_id",
                        m.characteristic_id, m.sample_no
                    )));
                }
            }
            let ch = plan.characteristic(&m.characteristic_id).ok_or_else(|| {
                ErpError::NotFound(format!(
                    "characteristic '{}' not found in inspection plan '{}'",
                    m.characteristic_id, plan.id
                ))
            })?;
            let eval = ch.evaluate(m.measured)?;
            measured_char_ids.insert(ch.id.clone());

            if !eval.passed {
                failure_reasons.push(format!(
                    "Characteristic '{}' (sample {}) measured {} outside [{}, {}] {}",
                    ch.id,
                    m.sample_no,
                    eval.measured_in_plan_unit,
                    eval.min_limit,
                    eval.max_limit,
                    ch.unit
                ));
            }

            evaluated_results.push(CharacteristicResult {
                characteristic_id: ch.id.clone(),
                sample_no: m.sample_no,
                kind: ch.kind,
                measured_in_plan_unit: eval.measured_in_plan_unit,
                nominal: ch.nominal,
                min_limit: eval.min_limit,
                max_limit: eval.max_limit,
                deviation: eval.deviation,
                passed: eval.passed,
                is_coupon: m.is_coupon,
                attribute_verdict: None,
                gauge_id: m.gauge_id.clone(),
            });
        }

        // 1b. Evaluate attribute Pass/Fail measurements (Thread Go/No-Go, Visual Finish, etc.)
        //     and validate calibrated gauge expiration.
        for attr in attribute_measurements {
            let effective_gauge_id = attr
                .gauge_id
                .as_deref()
                .unwrap_or(attr.verdict.gauge_used.as_str());
            if let Some(reg) = gauge_registry {
                if require_registered_gauges {
                    reg.validate_gauge(effective_gauge_id, input.inspected_at)?;
                } else {
                    reg.validate_if_registered(effective_gauge_id, input.inspected_at)?;
                }
            }
            let ch = plan.characteristic(&attr.characteristic_id).ok_or_else(|| {
                ErpError::NotFound(format!(
                    "characteristic '{}' not found in inspection plan '{}'",
                    attr.characteristic_id, plan.id
                ))
            })?;
            let eval = ch.evaluate_pass_fail(&attr.verdict)?;
            measured_char_ids.insert(ch.id.clone());

            if !eval.passed {
                failure_reasons.push(format!(
                    "Attribute characteristic '{}' (sample {}, gauge '{}') FAILED: {}",
                    ch.id, attr.sample_no, attr.verdict.gauge_used, attr.verdict.note
                ));
            }

            evaluated_results.push(CharacteristicResult {
                characteristic_id: ch.id.clone(),
                sample_no: attr.sample_no,
                kind: ch.kind,
                measured_in_plan_unit: eval.measured_in_plan_unit,
                nominal: ch.nominal,
                min_limit: eval.min_limit,
                max_limit: eval.max_limit,
                deviation: eval.deviation,
                passed: eval.passed,
                is_coupon: false,
                attribute_verdict: Some(attr.verdict.clone()),
                gauge_id: attr
                    .gauge_id
                    .clone()
                    .or_else(|| Some(attr.verdict.gauge_used.clone())),
            });
        }

        // 2. Verify every required characteristic in the plan was measured.
        for ch in &plan.characteristics {
            if !measured_char_ids.contains(&ch.id) {
                failure_reasons.push(format!(
                    "Missing physical measurement for plan characteristic '{}' ({})",
                    ch.id, ch.name
                ));
            }
        }

        // 3. Evaluate BOMCAD digital CAD checks (`fit` / `rule` / `print`).
        let mut present_digital_kinds: BTreeSet<DigitalCheckKind> = BTreeSet::new();
        for dc in &input.digital_checks {
            present_digital_kinds.insert(dc.kind);
            if dc.verdict == CheckVerdict::Fail {
                failure_reasons.push(format!(
                    "Digital {:?} check '{}' ({}) FAILED: {}",
                    dc.kind, dc.check_id, dc.name, dc.notes
                ));
            }
        }
        for &req_kind in &plan.required_digital_checks {
            if !present_digital_kinds.contains(&req_kind) {
                failure_reasons.push(format!(
                    "Missing required digital CAD {:?} check evidence",
                    req_kind
                ));
            }
        }

        // 4. Compute CAD-vs-physical coupon clearance calibration offsets where linked.
        let mut coupon_vals_by_char: BTreeMap<&str, (Vec<Decimal>, Unit)> = BTreeMap::new();
        for r in &evaluated_results {
            if r.is_coupon {
                coupon_vals_by_char
                    .entry(r.characteristic_id.as_str())
                    .or_insert_with(|| (Vec::new(), r.measured_in_plan_unit.unit))
                    .0
                    .push(r.measured_in_plan_unit.value);
            }
        }

        let mut coupon_vs_cad_deltas = Vec::new();
        for dc in &input.digital_checks {
            if let (Some(char_id), Some(cad_val)) =
                (dc.linked_characteristic_id.as_deref(), dc.measured_value)
            {
                if let Some((vals, plan_unit)) = coupon_vals_by_char.get(char_id) {
                    if !vals.is_empty() {
                        let cad_in_plan = if let Some(dc_u) = dc.unit {
                            Qty::new(cad_val, dc_u).convert_to(*plan_unit)?.value
                        } else {
                            cad_val
                        };
                        let mut sum = Decimal::ZERO;
                        for &v in vals {
                            sum = sum.checked_add(v).ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "inspection '{}' coupon average sum numeric overflow for characteristic '{}'",
                                    input.id, char_id
                                ))
                            })?;
                        }
                        let mean = sum
                            .checked_div(Decimal::from(vals.len() as u64))
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "inspection '{}' coupon average division overflow for characteristic '{}'",
                                    input.id, char_id
                                ))
                            })?
                            .normalize();
                        let offset = mean
                            .checked_sub(cad_in_plan)
                            .ok_or_else(|| {
                                ErpError::Validation(format!(
                                    "inspection '{}' coupon-vs-CAD offset numeric overflow for characteristic '{}' ({} - {})",
                                    input.id, char_id, mean, cad_in_plan
                                ))
                            })?
                            .normalize();
                        coupon_vs_cad_deltas.push(CouponVsCadDelta {
                            check_id: dc.check_id.clone(),
                            characteristic_id: char_id.to_string(),
                            cad_value: cad_in_plan,
                            physical_coupon_mean: mean,
                            offset,
                            unit: *plan_unit,
                        });
                    }
                }
            }
        }

        let verdict = if failure_reasons.is_empty() {
            InspectionVerdict::Pass
        } else {
            InspectionVerdict::Fail
        };

        Ok(Self {
            id: input.id,
            company: input.company,
            plant: input.plant,
            plan_id: plan.id.clone(),
            part_id: plan.part_id.clone(),
            revision: plan.revision.clone(),
            stage: plan.stage,
            lot_id: input.lot_id,
            serial_no: input.serial_no,
            work_order_id: input.work_order_id,
            purchase_order_id: input.purchase_order_id,
            wbs_id: input.wbs_id,
            inspector_id: inspector_id.into(),
            inspected_at: input.inspected_at,
            git_commit: input.git_commit,
            digital_checks: input.digital_checks,
            measurements: input.measurements,
            evaluated_results,
            coupon_vs_cad_deltas,
            failure_reasons,
            verdict,
        })
    }
}
