//! AS9102 Rev C First Article Inspection (Forms 1, 2, 3) & Fail-Closed Certificate of
//! Conformance (CoC) readiness validation.

use std::collections::BTreeMap;

use bomcad_erp_core::{ErpError, ErpResult, LotId, PartId, Revision, SerialNo};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::gauge::GaugeRegistry;
use crate::inspection::{InspectionRecord, InspectionVerdict};
use crate::ncr::NcrId;
use crate::plan::{CharacteristicKind, InspectionPlan, InspectionPlanId, InspectionStage};

/// Verified inspection evidence summary returned by [`validate_coc_readiness`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CocReadinessReport {
    pub work_order_id: String,
    pub inspection_count: usize,
    pub physical_measurement_count: usize,
    pub attribute_result_count: usize,
    pub total_evaluated_results: usize,
    pub inspection_ids: Vec<String>,
}

/// Fail-closed Certificate of Conformance (CoC) gate.
///
/// Permanently bans fabricated `10.000 mm PASS` or empty-measurement CoCs:
/// - Returns `Err(ErpError::Validation("COC_EVIDENCE_MISSING: ..."))` whenever zero
///   inspection records exist for `work_order_id` OR zero real physical/attribute inspection
///   measurements exist on those records.
/// - Returns `Err(ErpError::Validation("COC_INSPECTION_FAILED: ..."))` whenever the latest
///   recorded inspection for any `(plan_id, stage)` failed.
pub fn validate_coc_readiness(
    inspections: &[InspectionRecord],
    work_order_id: &str,
) -> ErpResult<CocReadinessReport> {
    if work_order_id.trim().is_empty() {
        return Err(ErpError::Validation(
            "COC_EVIDENCE_MISSING: work_order_id must not be empty".into(),
        ));
    }

    let matching: Vec<&InspectionRecord> = inspections
        .iter()
        .filter(|r| r.work_order_id.as_deref() == Some(work_order_id))
        .collect();

    if matching.is_empty() {
        return Err(ErpError::Validation(format!(
            "COC_EVIDENCE_MISSING: zero inspection records exist for work order '{work_order_id}'; refusing to issue Certificate of Conformance without physical inspection evidence"
        )));
    }

    let physical_measurement_count: usize = matching.iter().map(|r| r.measurements.len()).sum();
    let attribute_result_count: usize = matching
        .iter()
        .flat_map(|r| r.evaluated_results.iter())
        .filter(|res| res.attribute_verdict.is_some())
        .count();
    let total_evaluated_results: usize = matching.iter().map(|r| r.evaluated_results.len()).sum();

    if (physical_measurement_count + attribute_result_count) == 0 || total_evaluated_results == 0 {
        return Err(ErpError::Validation(format!(
            "COC_EVIDENCE_MISSING: work order '{work_order_id}' has {} inspection record(s) with zero physical inspection measurements; fabricated CoCs are prohibited",
            matching.len()
        )));
    }

    // Track latest inspection verdict per `(plan_id, stage)` so an unresolved failing inspection
    // blocks CoC release while allowing a later passing re-inspection after rework.
    let mut latest_by_gate: BTreeMap<(&InspectionPlanId, InspectionStage), &InspectionRecord> =
        BTreeMap::new();
    for rec in &matching {
        let key = (&rec.plan_id, rec.stage);
        match latest_by_gate.get(&key) {
            Some(prev) if prev.inspected_at > rec.inspected_at => {}
            _ => {
                latest_by_gate.insert(key, rec);
            }
        }
    }

    for rec in latest_by_gate.values() {
        if rec.verdict == InspectionVerdict::Fail {
            return Err(ErpError::Validation(format!(
                "COC_INSPECTION_FAILED: work order '{work_order_id}' inspection '{}' (plan '{}', stage {:?}) FAILED: {}",
                rec.id,
                rec.plan_id,
                rec.stage,
                rec.failure_reasons.join("; ")
            )));
        }
    }

    Ok(CocReadinessReport {
        work_order_id: work_order_id.to_string(),
        inspection_count: matching.len(),
        physical_measurement_count,
        attribute_result_count,
        total_evaluated_results,
        inspection_ids: matching.iter().map(|r| r.id.clone()).collect(),
    })
}

/// AS9102 Form 1: Part Number Accountability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102Form1PartAccountability {
    pub fai_report_number: String,
    pub part_number: PartId,
    pub part_name: String,
    pub revision: Revision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<SerialNo>,
    pub work_order_id: String,
    pub organization_name: String,
    pub fai_date: NaiveDate,
    pub prepared_by: String,
    pub full_fai: bool,
    #[serde(default)]
    pub sub_assembly_part_numbers: Vec<PartId>,
    pub overall_verdict: InspectionVerdict,
}

/// Raw Material Test Report (MTR) / heat-lot traceability entry on AS9102 Form 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102MaterialCert {
    pub material_spec: String,
    pub part_or_alloy: String,
    pub heat_lot_number: LotId,
    pub supplier_name: String,
    pub mtr_cert_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_date: Option<NaiveDate>,
}

/// Outside-process / special-process certification entry on AS9102 Form 2
/// (e.g., MIL-A-8625 Type III Hard Anodize, heat-treat, passivation, NDT).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102OutsideProcessCert {
    pub process_name: String,
    pub process_spec: String,
    pub vendor_name: String,
    pub cert_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_or_batch_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_date: Option<NaiveDate>,
}

/// AS9102 Form 2: Product Accountability — Raw Material, Specifications, Special Processes, and Functional Tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102Form2ProductAccountability {
    pub material_certs: Vec<As9102MaterialCert>,
    pub outside_process_certs: Vec<As9102OutsideProcessCert>,
    #[serde(default)]
    pub functional_test_refs: Vec<String>,
}

/// Single ballooned characteristic verification row on AS9102 Form 3, populated strictly from a
/// real recorded inspection measurement or attribute verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102Form3CharacteristicRow {
    pub char_no: u32,
    pub characteristic_id: String,
    pub characteristic_name: String,
    pub kind: CharacteristicKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_location: Option<String>,
    pub requirement_spec: String,
    pub measured_result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_serial_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_cal_due_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge_cert_ref: Option<String>,
    pub inspection_record_id: String,
    pub inspector_id: String,
    pub inspected_at: NaiveDate,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ncr_ref: Option<NcrId>,
}

/// AS9102 Form 3: Characteristic Accountability, Verification, and Compatibility Evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102Form3CharacteristicAccountability {
    pub rows: Vec<As9102Form3CharacteristicRow>,
    pub total_characteristics: usize,
    pub passed_characteristics: usize,
    pub failed_characteristics: usize,
}

/// Input parameters for compiling a real [`As9102FaiPackage`] from recorded inspections,
/// MTR heat lots, outside-process certs, and calibrated gauge records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildAs9102FaiInput {
    pub fai_report_number: String,
    pub work_order_id: String,
    pub part_name: String,
    pub organization_name: String,
    pub fai_date: NaiveDate,
    pub prepared_by: String,
    pub full_fai: bool,
    #[serde(default)]
    pub sub_assembly_part_numbers: Vec<PartId>,
    #[serde(default)]
    pub material_certs: Vec<As9102MaterialCert>,
    #[serde(default)]
    pub outside_process_certs: Vec<As9102OutsideProcessCert>,
    #[serde(default)]
    pub functional_test_refs: Vec<String>,
    /// When true, fails closed if `material_certs` is empty.
    #[serde(default)]
    pub require_mtr_certs: bool,
}

/// Complete AS9102 Rev C First Article Inspection Package (Forms 1, 2, and 3) compiled strictly
/// from real recorded physical/attribute inspections, MTR heat lots, outside-process certs,
/// and NIST-calibrated gauge records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct As9102FaiPackage {
    pub form1: As9102Form1PartAccountability,
    pub form2: As9102Form2ProductAccountability,
    pub form3: As9102Form3CharacteristicAccountability,
    pub source_inspection_ids: Vec<String>,
}

impl As9102FaiPackage {
    /// Compiles an [`As9102FaiPackage`] strictly from real recorded inspections for `input.work_order_id`.
    ///
    /// - Fails closed with `COC_EVIDENCE_MISSING` if zero real inspection measurements exist.
    /// - Fails closed with `GAUGE_CALIBRATION_EXPIRED` if any referenced gauge in `gauge_registry`
    ///   was expired on the inspection date.
    pub fn build(
        input: BuildAs9102FaiInput,
        inspections: &[InspectionRecord],
        plans: &BTreeMap<InspectionPlanId, InspectionPlan>,
        gauge_registry: &GaugeRegistry,
    ) -> ErpResult<Self> {
        if input.fai_report_number.trim().is_empty() {
            return Err(ErpError::Validation(
                "AS9102 fai_report_number must not be empty".into(),
            ));
        }
        if input.require_mtr_certs && input.material_certs.is_empty() {
            return Err(ErpError::Validation(format!(
                "AS9102 Form 2 for work order '{}' requires at least one MTR heat-lot material cert",
                input.work_order_id
            )));
        }

        // Enforce fail-closed evidence check: zero fabricated rows ever allowed!
        let readiness = validate_coc_readiness(inspections, &input.work_order_id)?;

        let matching: Vec<&InspectionRecord> = inspections
            .iter()
            .filter(|r| r.work_order_id.as_deref() == Some(input.work_order_id.as_str()))
            .collect();
        let primary = matching[0];

        let mut rows = Vec::new();
        let mut char_no: u32 = 0;

        for rec in &matching {
            let plan_opt = plans.get(&rec.plan_id);
            for res in &rec.evaluated_results {
                let gauge_id = res.gauge_id.clone().or_else(|| {
                    rec.measurements
                        .iter()
                        .find(|m| {
                            m.characteristic_id == res.characteristic_id
                                && m.sample_no == res.sample_no
                        })
                        .and_then(|m| m.gauge_id.clone())
                });

                let gauge_meta = match gauge_id.as_deref() {
                    Some(gid) => gauge_registry.validate_if_registered(gid, rec.inspected_at)?,
                    None => None,
                };

                let ch_opt = plan_opt.and_then(|p| p.characteristic(&res.characteristic_id));
                let characteristic_name = ch_opt
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| res.characteristic_id.clone());
                let requirement_spec = ch_opt
                    .map(|c| c.format_requirement_spec())
                    .unwrap_or_else(|| {
                        format!(
                            "{} [{}..{}] {}",
                            res.nominal,
                            res.min_limit,
                            res.max_limit,
                            res.measured_in_plan_unit.unit
                        )
                    });
                let reference_location = ch_opt.and_then(|c| c.drawing_zone.clone());

                let measured_result = match &res.attribute_verdict {
                    Some(v) => {
                        let status = if v.passed { "PASS" } else { "FAIL" };
                        if v.note.trim().is_empty() {
                            format!("{status} ({})", v.gauge_used)
                        } else {
                            format!("{status} ({}): {}", v.gauge_used, v.note)
                        }
                    }
                    None => format!("{}", res.measured_in_plan_unit),
                };

                char_no += 1;
                rows.push(As9102Form3CharacteristicRow {
                    char_no,
                    characteristic_id: res.characteristic_id.clone(),
                    characteristic_name,
                    kind: res.kind,
                    reference_location,
                    requirement_spec,
                    measured_result,
                    gauge_id,
                    gauge_serial_no: gauge_meta.map(|g| g.serial_no.clone()),
                    gauge_cal_due_date: gauge_meta.map(|g| g.calibration_due_date),
                    gauge_cert_ref: gauge_meta.map(|g| g.cert_ref.clone()),
                    inspection_record_id: rec.id.clone(),
                    inspector_id: rec.inspector_id.clone(),
                    inspected_at: rec.inspected_at,
                    passed: res.passed,
                    ncr_ref: None,
                });
            }
        }

        let total_characteristics = rows.len();
        let passed_characteristics = rows.iter().filter(|r| r.passed).count();
        let failed_characteristics = total_characteristics - passed_characteristics;
        let overall_verdict = if failed_characteristics == 0 {
            InspectionVerdict::Pass
        } else {
            InspectionVerdict::Fail
        };

        let serial_number = matching.iter().find_map(|r| r.serial_no.clone());

        Ok(Self {
            form1: As9102Form1PartAccountability {
                fai_report_number: input.fai_report_number,
                part_number: primary.part_id.clone(),
                part_name: input.part_name,
                revision: primary.revision.clone(),
                serial_number,
                work_order_id: input.work_order_id,
                organization_name: input.organization_name,
                fai_date: input.fai_date,
                prepared_by: input.prepared_by,
                full_fai: input.full_fai,
                sub_assembly_part_numbers: input.sub_assembly_part_numbers,
                overall_verdict,
            },
            form2: As9102Form2ProductAccountability {
                material_certs: input.material_certs,
                outside_process_certs: input.outside_process_certs,
                functional_test_refs: input.functional_test_refs,
            },
            form3: As9102Form3CharacteristicAccountability {
                rows,
                total_characteristics,
                passed_characteristics,
                failed_characteristics,
            },
            source_inspection_ids: readiness.inspection_ids,
        })
    }
}
