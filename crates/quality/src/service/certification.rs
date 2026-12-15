//! The work order's inspection sheet drives both recording and certificate release.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{CompanyCode, ErpResult, PartId, PlantId, Revision, Unit};
use bomcad_master::{WorkOrderRecord, WorkOrderStatus};
use bomcad_platform_db::{DrawingBalloonRow, TenantDb};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::serialize_plan;
use crate::{
    Characteristic, CharacteristicKind, CharacteristicResult, InspectionPlan, InspectionPlanId,
    InspectionRecord, InspectionStage, InspectionVerdict, NcrStatus, QualityEngine,
};

pub struct InspectionOrder<'a> {
    pub id: &'a str,
    pub company: &'a CompanyCode,
    pub plant: &'a PlantId,
    pub part: &'a PartId,
    pub revision: &'a Revision,
    pub on_hold: bool,
}

impl<'a> From<&'a WorkOrderRecord> for InspectionOrder<'a> {
    fn from(wo: &'a WorkOrderRecord) -> Self {
        Self {
            id: &wo.id,
            company: &wo.company,
            plant: &wo.plant_id,
            part: &wo.item_id,
            revision: &wo.revision,
            on_hold: wo.status == WorkOrderStatus::OnHold,
        }
    }
}

pub struct DrawingCheck {
    pub filename: String,
    pub balloon: DrawingBalloonRow,
    pub characteristic: Option<Characteristic>,
}

impl DrawingCheck {
    pub fn matches(&self, record: &InspectionRecord, result: &CharacteristicResult) -> bool {
        let Some(ch) = &self.characteristic else {
            return false;
        };
        record.stage == InspectionStage::FinalFat
            && self
                .balloon
                .plan_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .is_none_or(|id| id == record.plan_id.as_str())
            && ch.id == result.characteristic_id
            && !result.is_coupon
            && ch.kind.is_attribute() == result.attribute_verdict.is_some()
            && ch.unit == result.measured_in_plan_unit.unit
            && ch.nominal == result.nominal
            && ch.checked_limits().ok() == Some((result.min_limit, result.max_limit))
    }
}

pub struct InspectionSheet {
    pub inspections: Vec<InspectionRecord>,
    pub drawing: Vec<DrawingCheck>,
    pub drawing_plan: Option<InspectionPlan>,
    pub open_ncr_id: Option<String>,
    pub blocked: Option<(&'static str, String)>,
}

impl InspectionSheet {
    pub fn read(db: &TenantDb, qe: &QualityEngine, wo: InspectionOrder<'_>) -> ErpResult<Self> {
        let drawing = wo.drawing_checks(db, qe)?;
        let drawing_plan = wo.drawing_plan(&drawing, qe);
        let open_ncr_id = qe
            .ncrs()
            .values()
            .find(|ncr| {
                ncr.status == NcrStatus::Open
                    && ncr.company == *wo.company
                    && (ncr.work_order_id.as_deref() == Some(wo.id)
                        || ncr
                            .inspection_record_id
                            .as_deref()
                            .and_then(|id| qe.inspection(id))
                            .is_some_and(|r| r.work_order_id.as_deref() == Some(wo.id)))
            })
            .map(|ncr| ncr.id.to_string());

        // A reinspection clears only the same plan, stage, lot and serial.
        let mut latest = BTreeMap::new();
        for r in qe.inspections_in_recording_order().filter(|r| {
            r.work_order_id.as_deref() == Some(wo.id)
                && &r.company == wo.company
                && &r.plant == wo.plant
                && &r.part_id == wo.part
                && &r.revision == wo.revision
        }) {
            let key = (&r.plan_id, r.stage, &r.lot_id, &r.serial_no);
            if !latest
                .get(&key)
                .is_some_and(|prev: &&InspectionRecord| prev.inspected_at > r.inspected_at)
            {
                latest.insert(key, r);
            }
        }
        let mut inspections: Vec<_> = latest.into_values().cloned().collect();
        inspections.sort_by_key(|r| r.inspected_at);
        let mut sheet = Self {
            inspections,
            drawing,
            drawing_plan,
            open_ncr_id,
            blocked: None,
        };
        sheet.blocked = sheet.release_block(&wo);
        Ok(sheet)
    }

    fn release_block(&self, wo: &InspectionOrder<'_>) -> Option<(&'static str, String)> {
        if let Some(id) = &self.open_ncr_id {
            return Some((
                "COC_QUALITY_HOLD",
                format!("Resolve {id} before issuing the certificate."),
            ));
        }
        if wo.on_hold {
            return Some((
                "COC_QUALITY_HOLD",
                format!("Work order {} is on hold.", wo.id),
            ));
        }
        if let Some(rec) = self
            .inspections
            .iter()
            .find(|r| r.verdict == InspectionVerdict::Fail)
        {
            return Some((
                "COC_INSPECTION_FAILED",
                format!(
                    "Inspection {} failed. Repeat the inspection after correction.",
                    rec.id
                ),
            ));
        }
        if !self.inspections.iter().any(|r| {
            r.stage == InspectionStage::FinalFat
                && !r.measurements.is_empty()
                && r.evaluated_results
                    .iter()
                    .any(|e| !e.is_coupon && e.attribute_verdict.is_none())
        }) {
            return Some((
                "COC_EVIDENCE_MISSING",
                "Record the final measurements.".into(),
            ));
        }
        for rec in self
            .inspections
            .iter()
            .filter(|r| r.stage == InspectionStage::FinalFat)
        {
            let missing: Vec<_> = self
                .drawing
                .iter()
                .filter(|check| {
                    !self.inspections.iter().any(|r| {
                        r.serial_no == rec.serial_no
                            && r.lot_id == rec.lot_id
                            && r.evaluated_results
                                .iter()
                                .any(|e| e.passed && check.matches(r, e))
                    })
                })
                .map(|c| format!("#{}", c.balloon.balloon_no))
                .collect();
            if !missing.is_empty() {
                let serial = rec
                    .serial_no
                    .as_ref()
                    .map(|s| format!(" for {s}"))
                    .unwrap_or_default();
                return Some((
                    "COC_EVIDENCE_MISSING",
                    format!("Check drawing balloons {}{serial}.", missing.join(", ")),
                ));
            }
        }
        None
    }

    pub(super) fn summary(&self) -> Value {
        json!({
            "ready": self.blocked.is_none(),
            "code": self.blocked.as_ref().map(|b| b.0),
            "reason": self.blocked.as_ref().map(|b| &b.1),
            "open_ncr_id": self.open_ncr_id,
            "measurement_count": self.inspections.iter().map(|r| r.measurements.len()).sum::<usize>(),
            "drawing_plan": self.drawing_plan.as_ref().map(serialize_plan),
        })
    }
}

impl InspectionOrder<'_> {
    fn drawing_checks(&self, db: &TenantDb, qe: &QualityEngine) -> ErpResult<Vec<DrawingCheck>> {
        let mut files = db.list_files_for_entity(self.company, None, self.part.as_str())?;
        files.extend(db.list_files_for_entity(self.company, None, self.id)?);
        files.sort_by(|a, b| a.file_id.cmp(&b.file_id));
        files.dedup_by(|a, b| a.file_id == b.file_id);
        let mut drawing = Vec::new();
        let mut ids = BTreeSet::new();
        for file in files {
            if file
                .revision
                .as_deref()
                .filter(|s| !s.is_empty())
                .is_some_and(|rev| rev != self.revision.as_str())
            {
                continue;
            }
            for balloon in db.list_drawing_balloons(self.company, &file.file_id)? {
                let characteristic = balloon
                    .plan_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .and_then(|id| qe.plan(&InspectionPlanId::new(id)))
                    .filter(|p| &p.part_id == self.part && &p.revision == self.revision)
                    .and_then(|p| p.characteristic(balloon.characteristic_id.as_deref()?))
                    .cloned()
                    .or_else(|| drawing_characteristic(&balloon, &mut ids));
                drawing.push(DrawingCheck {
                    filename: file.filename.clone(),
                    balloon,
                    characteristic,
                });
            }
        }
        drawing.sort_by_key(|check| (check.balloon.page, check.balloon.balloon_no));
        Ok(drawing)
    }

    fn drawing_plan(&self, checks: &[DrawingCheck], qe: &QualityEngine) -> Option<InspectionPlan> {
        if checks.is_empty() {
            return None;
        }
        if let Some(id) = checks
            .iter()
            .filter_map(|c| c.balloon.plan_id.as_deref())
            .find(|s| !s.is_empty())
        {
            return qe
                .plan(&InspectionPlanId::new(id))
                .filter(|p| &p.part_id == self.part && &p.revision == self.revision)
                .cloned();
        }
        let characteristics: Vec<_> = checks
            .iter()
            .map(|c| c.characteristic.clone())
            .collect::<Option<_>>()?;
        if let Some(p) = qe.plans().values().find(|p| {
            &p.part_id == self.part
                && &p.revision == self.revision
                && p.stage == InspectionStage::FinalFat
                && p.characteristics == characteristics
        }) {
            return Some(p.clone());
        }
        Some(InspectionPlan {
            id: InspectionPlanId::new(format!("IP-DWG-{}", self.id)),
            part_id: self.part.clone(),
            revision: self.revision.clone(),
            title: format!("{} Rev {} · Final inspection", self.part, self.revision),
            stage: InspectionStage::FinalFat,
            characteristics,
            required_digital_checks: Vec::new(),
            atex_certificate_ref: None,
        })
    }
}

fn numbers(text: &str) -> impl Iterator<Item = Decimal> + '_ {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .filter_map(|n| n.trim_end_matches('.').parse().ok())
}

pub(super) fn drawing_characteristic(
    b: &DrawingBalloonRow,
    ids: &mut BTreeSet<String>,
) -> Option<Characteristic> {
    let base = b
        .characteristic_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("B{}", b.balloon_no));
    let mut id = base.clone();
    for n in 2.. {
        if ids.insert(id.clone()) {
            break;
        }
        id = format!("{base}-{n}");
    }
    let label = b.label.trim();
    let text = label
        .to_lowercase()
        .replace(['−', '–'], "-")
        .replace("±", "+/-");
    let words: Vec<_> = text.split(|c: char| !c.is_alphabetic()).collect();
    let microns = words.iter().any(|w| matches!(*w, "µm" | "μm" | "um"));
    let unit = if words.iter().any(|w| matches!(*w, "inch" | "inches" | "in")) || text.contains('"')
    {
        Unit::In
    } else if words.contains(&"cm") {
        Unit::Cm
    } else if text.contains('°') || words.contains(&"deg") {
        return None;
    } else {
        Unit::Mm
    };
    let size = |d: Decimal| {
        if microns {
            d.checked_div(Decimal::from(1000))
        } else {
            Some(d)
        }
    };
    let mut ch = if words.contains(&"ra") || text.contains("surface finish") {
        Characteristic::surface_finish_ra(id, label, size(numbers(&text).next()?)?, unit)
    } else {
        let (nominal, plus, minus) =
            if let Some((lhs, rhs)) = text.split_once("+/-").or_else(|| text.split_once("+-")) {
                let tol = numbers(rhs).next()?;
                (numbers(lhs).last()?, tol, tol)
            } else {
                let (lhs, rhs) = text.split_once('/')?;
                let (nominal, plus, minus) = if let Some((nom, plus)) = lhs.rsplit_once('+') {
                    (nom, plus, rhs.trim_start().strip_prefix('-')?)
                } else {
                    let (nom, minus) = lhs.rsplit_once('-')?;
                    (nom, rhs.trim_start().strip_prefix('+')?, minus)
                };
                (
                    numbers(nominal).last()?,
                    numbers(plus).next()?,
                    numbers(minus).next()?,
                )
            };
        let kind = if text.contains('ø') || text.contains("dia") || text.contains("bore") {
            CharacteristicKind::Diameter
        } else {
            CharacteristicKind::LinearDimension
        };
        Characteristic::bilateral(id, label, size(nominal)?, -size(minus)?, size(plus)?, unit)
            .with_kind(kind)
    };
    ch.critical = words
        .iter()
        .any(|w| matches!(*w, "critical" | "ctq" | "key"));
    ch.drawing_zone = Some(format!("Balloon #{} · page {}", b.balloon_no, b.page));
    ch.validate().ok()?;
    Some(ch)
}
