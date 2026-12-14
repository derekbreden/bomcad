//! Inspection plan management (including 2D drawing balloon import) and physical/attribute
//! inspection recording with calibrated-gauge validation.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    EventEnvelope, EventStore, LotId, PartId, PlantId, Qty, Revision, SerialNo, Unit, WbsId,
};
use bomcad_master::{MasterStore, WorkOrderRecord, has_master_schema};
use bomcad_platform_db::{DrawingBalloonRow, TenantDb};
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AttributeMeasurement, Characteristic, CharacteristicKind, DigitalCheckEvidence,
    DigitalCheckKind, InspectionPlan, InspectionPlanId, InspectionRecord, PassFailVerdict,
    PhysicalMeasurement, RecordInspectionInput,
};

use super::{
    EVENT_PLAN_REGISTERED, FlexDecimal, QUALITY_WRITER_ID, QualityCaller, QualityError,
    QualityOutcome, QualityResult, default_plant, enforce_quality_or_eng_write,
    enforce_tenant_read, hydrate_quality_engine, load_gauge_meta, parse_flexible_date,
    parse_inspection_stage, resolve_company_code, serialize_inspection, serialize_plan,
};

#[derive(Debug, Default, Deserialize)]
pub struct ListPlansQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CharacteristicInput {
    pub id: String,
    #[serde(default, alias = "name")]
    pub label: Option<String>,
    #[serde(default)]
    pub kind: Option<CharacteristicKind>,
    #[serde(default, alias = "nominal")]
    pub nominal_mm: Option<FlexDecimal>,
    #[serde(default, alias = "upper_tol")]
    pub tol_plus_mm: Option<FlexDecimal>,
    #[serde(default)]
    pub tol_minus_mm: Option<FlexDecimal>,
    #[serde(default)]
    pub lower_tol: Option<FlexDecimal>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub critical: bool,
    #[serde(default)]
    pub measurement_method: Option<String>,
    #[serde(default)]
    pub datum_refs: Vec<String>,
    #[serde(default)]
    pub drawing_zone: Option<String>,
}

fn default_rev_a() -> String {
    "A".to_string()
}

#[derive(Debug, Deserialize)]
pub struct CreatePlanBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "id")]
    pub plan_id: Option<String>,
    pub part_id: String,
    #[serde(default = "default_rev_a")]
    pub revision: String,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub characteristics: Vec<CharacteristicInput>,
    #[serde(default)]
    pub required_digital_checks: Vec<DigitalCheckKind>,
    #[serde(default)]
    pub atex_certificate_ref: Option<String>,
    #[serde(default)]
    pub import_from_drawing_file_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListInspectionsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MeasurementInput {
    pub characteristic_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub sample_no: Option<u32>,
    #[serde(default)]
    pub gauge_id: Option<String>,
    #[serde(alias = "measured")]
    pub measured_value: FlexDecimal,
    #[serde(default, alias = "nominal")]
    pub nominal_mm: Option<FlexDecimal>,
    #[serde(default, alias = "upper_tol")]
    pub tol_plus_mm: Option<FlexDecimal>,
    #[serde(default)]
    pub tol_minus_mm: Option<FlexDecimal>,
    #[serde(default)]
    pub lower_tol: Option<FlexDecimal>,
    #[serde(default)]
    pub passed: Option<bool>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub is_coupon: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateInspectionBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "id")]
    pub inspection_id: Option<String>,
    #[serde(default)]
    pub plan_id: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub purchase_order_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub serial_no: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default)]
    pub inspector_id: Option<String>,
    #[serde(default)]
    pub inspected_at: Option<String>,
    #[serde(default)]
    pub git_commit: Option<String>,
    #[serde(default)]
    pub measurements: Vec<MeasurementInput>,
    #[serde(default)]
    pub attribute_measurements: Vec<AttributeMeasurement>,
    #[serde(default)]
    pub digital_checks: Vec<DigitalCheckEvidence>,
}

fn parse_first_decimal_token(s: &str) -> Option<Decimal> {
    let mut start: Option<usize> = None;
    let mut end: Option<usize> = None;
    let mut seen_dot = false;
    for (idx, ch) in s.char_indices() {
        if start.is_none() {
            if ch.is_ascii_digit() {
                start = Some(idx);
                end = Some(idx + ch.len_utf8());
            }
        } else if ch.is_ascii_digit() {
            end = Some(idx + ch.len_utf8());
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            end = Some(idx + ch.len_utf8());
        } else {
            break;
        }
    }
    let slice = s.get(start?..end?)?;
    slice.trim_end_matches('.').parse::<Decimal>().ok()
}

fn characteristic_from_drawing_balloon(
    b: &DrawingBalloonRow,
    seen_ids: &mut BTreeSet<String>,
) -> Characteristic {
    let base_id = b
        .characteristic_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("B{}", b.balloon_no));
    let mut ch_id = base_id.clone();
    let mut suffix = 2u32;
    while !seen_ids.insert(ch_id.clone()) {
        ch_id = format!("{base_id}-{suffix}");
        suffix += 1;
    }

    let label = b.label.trim();
    let lower = label.to_ascii_lowercase();
    let kind = if label.contains('Ø')
        || label.contains('ø')
        || lower.contains("dia")
        || lower.contains("bore")
    {
        CharacteristicKind::Diameter
    } else if lower.contains("ra ") || lower.starts_with("ra") || lower.contains("surface finish") {
        CharacteristicKind::SurfaceFinishRa
    } else if lower.contains("thread")
        || lower.contains("unc")
        || lower.contains("unf")
        || lower.contains("go/no-go")
    {
        CharacteristicKind::ThreadPlugGoNoGo
    } else if lower.contains("true position") || lower.contains("tp ") {
        CharacteristicKind::TruePositionGdt
    } else if lower.contains("flatness") {
        CharacteristicKind::FlatnessGdt
    } else if lower.contains("perpendicular") || lower.contains("perp") {
        CharacteristicKind::PerpendicularityGdt
    } else if lower.contains("runout") {
        CharacteristicKind::RunoutGdt
    } else {
        CharacteristicKind::LinearDimension
    };

    let unit = if lower.contains(" in") || lower.ends_with("in") || label.contains('"') {
        Unit::In
    } else {
        Unit::Mm
    };

    let (nominal, upper_tol, lower_tol) = if let Some((lhs, rhs)) = label
        .split_once('±')
        .or_else(|| label.split_once("+/-"))
        .or_else(|| label.split_once("+-"))
    {
        let nom = parse_first_decimal_token(lhs).unwrap_or(Decimal::ZERO);
        let tol = parse_first_decimal_token(rhs)
            .map(|d| d.abs())
            .unwrap_or_else(|| Decimal::new(5, 2));
        (nom, tol, -tol)
    } else {
        let nom = parse_first_decimal_token(label).unwrap_or(Decimal::ZERO);
        let default_tol = if unit == Unit::In {
            Decimal::new(5, 3)
        } else {
            Decimal::new(5, 2)
        };
        (nom, default_tol, -default_tol)
    };

    Characteristic {
        id: ch_id,
        name: if label.is_empty() {
            format!("Balloon #{}", b.balloon_no)
        } else {
            label.to_string()
        },
        kind,
        nominal,
        lower_tol,
        upper_tol,
        unit,
        critical: lower.contains("critical") || lower.contains("ctq") || lower.contains("key"),
        measurement_method: Some("Drawing balloon callout".to_string()),
        datum_refs: Vec::new(),
        drawing_zone: Some(format!(
            "Balloon #{} (P{} @{:.0}%,{:.0}%)",
            b.balloon_no, b.page, b.x_pct, b.y_pct
        )),
    }
}

pub fn list_plans(
    db: &TenantDb,
    caller: &QualityCaller,
    query: &ListPlansQuery,
) -> QualityResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let part_filter = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let plans: Vec<Value> = qe
        .plans()
        .values()
        .filter(|p| part_filter.is_none_or(|pt| p.part_id.as_str() == pt))
        .map(serialize_plan)
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "plans": plans,
    }))
}

pub fn create_plan(
    db: &TenantDb,
    caller: &QualityCaller,
    req: CreatePlanBody,
) -> QualityResult<QualityOutcome> {
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let plant = default_plant(db, &company, req.plant.as_deref())?;
    let _ = enforce_quality_or_eng_write(caller, &company, Some(&plant))?;

    let part_id_str = req.part_id.trim();
    if part_id_str.is_empty() {
        return Err(QualityError::Validation("part_id must not be empty".into()));
    }
    let rev_str = if req.revision.trim().is_empty() {
        "A"
    } else {
        req.revision.trim()
    };
    let plan_id_str = match req
        .plan_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("IP-{}", company.as_str()))?;
            format!("IP-{part_id_str}-{rev_str}-{seq:03}")
        }
    };
    let stage = parse_inspection_stage(req.stage.as_deref())?;

    let mut characteristics = Vec::with_capacity(req.characteristics.len());
    let mut seen_char_ids: BTreeSet<String> = BTreeSet::new();
    for c in req.characteristics {
        let ch_id = c.id.trim().to_string();
        if ch_id.is_empty() {
            return Err(QualityError::Validation(
                "characteristic id must not be empty".into(),
            ));
        }
        seen_char_ids.insert(ch_id.clone());
        let name = c
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&ch_id)
            .to_string();
        let nominal = match c.nominal_mm {
            Some(v) => v.parse("nominal_mm")?,
            None => Decimal::ZERO,
        };
        let upper_tol = match c.tol_plus_mm {
            Some(v) => v.parse("tol_plus_mm")?.abs(),
            None => Decimal::ZERO,
        };
        let lower_tol = if let Some(lt) = c.lower_tol {
            lt.parse("lower_tol")?
        } else if let Some(tm) = c.tol_minus_mm {
            let v = tm.parse("tol_minus_mm")?;
            if v > Decimal::ZERO { -v } else { v }
        } else {
            -upper_tol
        };
        let unit = match c.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Unit::parse(u)?,
            None => Unit::Mm,
        };
        characteristics.push(Characteristic {
            id: ch_id,
            name,
            kind: c.kind.unwrap_or_default(),
            nominal,
            lower_tol,
            upper_tol,
            unit,
            critical: c.critical,
            measurement_method: c.measurement_method,
            datum_refs: c.datum_refs,
            drawing_zone: c.drawing_zone,
        });
    }

    let mut imported_balloon_count: usize = 0;
    let drawing_balloons: Vec<DrawingBalloonRow> = if let Some(fid) = req
        .import_from_drawing_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        db.list_drawing_balloons(&company, fid)?
    } else if characteristics.is_empty() {
        let linked_files = db.list_tenant_files(&company, Some(part_id_str))?;
        let mut collected = Vec::new();
        for f in linked_files {
            let mut file_balloons = db.list_drawing_balloons(&company, &f.file_id)?;
            collected.append(&mut file_balloons);
        }
        collected
    } else {
        Vec::new()
    };
    for balloon in &drawing_balloons {
        characteristics.push(characteristic_from_drawing_balloon(
            balloon,
            &mut seen_char_ids,
        ));
        imported_balloon_count += 1;
    }

    let plan = InspectionPlan {
        id: InspectionPlanId::new(&plan_id_str),
        part_id: PartId::new(part_id_str),
        revision: Revision::new(rev_str),
        stage,
        title: req
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("Inspection Plan {} Rev {}", part_id_str, rev_str)),
        characteristics,
        required_digital_checks: req.required_digital_checks,
        atex_certificate_ref: req.atex_certificate_ref,
    };
    plan.validate()?;

    let env = EventEnvelope::new(
        company.clone(),
        Some(plant),
        &caller.actor.id,
        QUALITY_WRITER_ID,
        "qm",
        plan.id.as_str(),
        EVENT_PLAN_REGISTERED,
        json!({ "plan": plan }),
    );
    db.append(&[env])?;

    Ok(QualityOutcome {
        data: json!({
            "plan": serialize_plan(&plan),
            "imported_balloon_count": imported_balloon_count,
        }),
        events: vec![json!({
            "kind": EVENT_PLAN_REGISTERED,
            "company": company.as_str(),
            "plan_id": plan.id.as_str(),
            "part_id": plan.part_id.as_str(),
            "actor": caller.actor.id,
        })],
    })
}

pub fn list_inspections(
    db: &TenantDb,
    caller: &QualityCaller,
    query: &ListInspectionsQuery,
) -> QualityResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let wo_filter = query
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let mut records: Vec<&InspectionRecord> = qe
        .inspections()
        .values()
        .filter(|rec| caller.actor.can_access_scope(&rec.company, Some(&rec.plant)))
        .filter(|rec| wo_filter.is_none_or(|wo| rec.work_order_id.as_deref() == Some(wo)))
        .collect();
    records.sort_by(|a, b| b.inspected_at.cmp(&a.inspected_at).then(a.id.cmp(&b.id)));

    let inspections: Vec<Value> = records.into_iter().map(serialize_inspection).collect();
    Ok(json!({
        "company": company.as_str(),
        "inspections": inspections,
    }))
}

pub fn record_inspection(
    db: &TenantDb,
    caller: &QualityCaller,
    req: CreateInspectionBody,
) -> QualityResult<QualityOutcome> {
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let wo_rec = if let Some(wo_id) = req
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        db.with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id)?.map(|s| s.data))
        })?
    } else {
        None
    };
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => match wo_rec.as_ref().map(|w| w.plant_id.clone()) {
            Some(p) => p,
            None => default_plant(db, &company, None)?,
        },
    };
    let mut actor = enforce_quality_or_eng_write(caller, &company, Some(&plant))?;

    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let gauge_meta = load_gauge_meta(db, &company)?;

    let raw_plan_id = req.plan_id.as_deref().map(str::trim).unwrap_or("");
    let is_adhoc_request = raw_plan_id.is_empty()
        || raw_plan_id.eq_ignore_ascii_case("PLAN-ADHOC")
        || raw_plan_id.to_ascii_uppercase().starts_with("PLAN-ADHOC-");

    let mut attribute_measurements = req.attribute_measurements;
    let mut materialized_plan: Option<InspectionPlan> = None;

    let (plan_id, plan) = if !raw_plan_id.is_empty()
        && let Some(existing) = qe.plan(&InspectionPlanId::new(raw_plan_id)).cloned()
    {
        (existing.id.clone(), existing)
    } else if is_adhoc_request {
        let adhoc_plan_id = if raw_plan_id.is_empty()
            || raw_plan_id.eq_ignore_ascii_case("PLAN-ADHOC")
        {
            let seq = db.next_sequence(&format!("PLAN-ADHOC-{}", company.as_str()))?;
            InspectionPlanId::new(format!("PLAN-ADHOC-{seq:04}"))
        } else {
            InspectionPlanId::new(raw_plan_id)
        };
        let part_id = req
            .part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PartId::new)
            .or_else(|| wo_rec.as_ref().map(|w| w.item_id.clone()))
            .unwrap_or_else(|| PartId::new("PART-ADHOC"));
        let revision = req
            .revision
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Revision::new)
            .or_else(|| wo_rec.as_ref().map(|w| w.revision.clone()))
            .unwrap_or_else(|| Revision::new("A"));
        let stage = parse_inspection_stage(req.stage.as_deref())?;

        let mut characteristics: Vec<Characteristic> = Vec::new();
        let mut seen_chars: BTreeSet<String> = BTreeSet::new();

        for (idx, m) in req.measurements.iter().enumerate() {
            let ch_id = if m.characteristic_id.trim().is_empty() {
                format!("DIM-{}", idx + 1)
            } else {
                m.characteristic_id.trim().to_string()
            };
            if !seen_chars.insert(ch_id.clone()) {
                continue;
            }
            let unit = match m.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(u) => Unit::parse(u)?,
                None => Unit::Mm,
            };
            let measured_val = m.measured_value.parse("measured_value")?;
            let mut nominal = match m.nominal_mm.as_ref() {
                Some(n) => n.parse("nominal_mm")?,
                None => measured_val,
            };
            let (lower_tol, upper_tol) = if m.tol_plus_mm.is_some()
                || m.tol_minus_mm.is_some()
                || m.lower_tol.is_some()
            {
                let upper = match m.tol_plus_mm.as_ref() {
                    Some(v) => v.parse("tol_plus_mm")?.abs(),
                    None => Decimal::new(1, 1),
                };
                let lower = if let Some(lt) = m.lower_tol.as_ref() {
                    let v = lt.parse("lower_tol")?;
                    if v > Decimal::ZERO { -v } else { v }
                } else if let Some(tm) = m.tol_minus_mm.as_ref() {
                    -tm.parse("tol_minus_mm")?.abs()
                } else {
                    -upper
                };
                (lower, upper)
            } else if m.passed == Some(false) && m.nominal_mm.is_none() {
                nominal = measured_val + Decimal::ONE;
                (Decimal::new(-1, 1), Decimal::new(1, 1))
            } else {
                (Decimal::new(-5, 2), Decimal::new(5, 2))
            };
            let label = m
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| ch_id.clone());
            characteristics.push(Characteristic::bilateral(
                ch_id, label, nominal, lower_tol, upper_tol, unit,
            ));
        }

        for am in &attribute_measurements {
            let ch_id = am.characteristic_id.trim();
            if !ch_id.is_empty() && seen_chars.insert(ch_id.to_string()) {
                characteristics.push(Characteristic::visual_finish(
                    ch_id,
                    ch_id,
                    "Ad-hoc attribute check",
                ));
            }
        }

        if characteristics.is_empty() {
            characteristics.push(Characteristic::visual_finish(
                "VISUAL-1",
                "Ad-Hoc Visual & Dimensional Verification",
                "Ad-hoc inspection sign-off",
            ));
            attribute_measurements.push(AttributeMeasurement {
                characteristic_id: "VISUAL-1".to_string(),
                sample_no: 1,
                verdict: PassFailVerdict {
                    passed: true,
                    gauge_used: "VISUAL".to_string(),
                    note: "Ad-hoc inspection sign-off".to_string(),
                },
                gauge_id: None,
            });
        }

        let adhoc_plan = InspectionPlan {
            id: adhoc_plan_id.clone(),
            part_id: part_id.clone(),
            revision,
            stage,
            title: format!("Ad-Hoc Inspection Plan ({})", part_id.as_str()),
            characteristics,
            required_digital_checks: Vec::new(),
            atex_certificate_ref: None,
        };
        adhoc_plan.validate()?;
        qe.register_plan(adhoc_plan.clone())?;

        let plan_env = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "qm",
            adhoc_plan.id.as_str(),
            EVENT_PLAN_REGISTERED,
            json!({ "plan": adhoc_plan }),
        );
        db.append(&[plan_env])?;
        materialized_plan = Some(adhoc_plan.clone());
        (adhoc_plan_id, adhoc_plan)
    } else {
        return Err(QualityError::NotFound(format!(
            "Inspection plan '{raw_plan_id}' not found"
        )));
    };

    let was_adhoc_materialized = materialized_plan.is_some();

    if let Some(req_part) = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && req_part != plan.part_id.as_str()
    {
        return Err(QualityError::Validation(format!(
            "part_id '{req_part}' does not match inspection plan '{}' part '{}'",
            plan.id, plan.part_id
        )));
    }

    let inspected_at = match req.inspected_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "inspected_at")?,
        _ => Utc::now().date_naive(),
    };

    let mut measurements = Vec::with_capacity(req.measurements.len());
    let mut sample_counters: BTreeMap<String, u32> = BTreeMap::new();
    let mut any_gauge_referenced = false;

    for (idx, m) in req.measurements.into_iter().enumerate() {
        let ch_id = if m.characteristic_id.trim().is_empty() && was_adhoc_materialized {
            format!("DIM-{}", idx + 1)
        } else {
            m.characteristic_id.trim().to_string()
        };
        if ch_id.is_empty() {
            return Err(QualityError::Validation(
                "measurement characteristic_id must not be empty".into(),
            ));
        }
        let default_unit = plan
            .characteristic(&ch_id)
            .map(|c| c.unit)
            .unwrap_or(Unit::Mm);
        let unit = match m.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Unit::parse(u)?,
            None => default_unit,
        };
        let val = m.measured_value.parse("measured_value")?;
        let counter = sample_counters.entry(ch_id.clone()).or_insert(0);
        *counter += 1;
        let sample_no = m.sample_no.unwrap_or(*counter);
        let gauge_id = m
            .gauge_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        if let Some(ref gid) = gauge_id {
            any_gauge_referenced = true;
            if gauge_meta
                .get(gid)
                .and_then(|gm| gm.status.as_deref())
                .is_some_and(|s| s.eq_ignore_ascii_case("out_of_service"))
            {
                return Err(QualityError::Custom {
                    status_code: 422,
                    code: "GAUGE_OUT_OF_SERVICE",
                    message: format!(
                        "gauge '{gid}' is marked out_of_service and cannot record measurements"
                    ),
                    details: json!({ "gauge_id": gid }),
                });
            }
        }

        measurements.push(PhysicalMeasurement {
            characteristic_id: ch_id,
            sample_no,
            measured: Qty::new(val, unit),
            is_coupon: m.is_coupon,
            gauge_id,
            notes: m.notes,
        });
    }

    for am in &attribute_measurements {
        if let Some(gid) = am.gauge_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            any_gauge_referenced = true;
            if gauge_meta
                .get(gid)
                .and_then(|gm| gm.status.as_deref())
                .is_some_and(|s| s.eq_ignore_ascii_case("out_of_service"))
            {
                return Err(QualityError::Custom {
                    status_code: 422,
                    code: "GAUGE_OUT_OF_SERVICE",
                    message: format!(
                        "gauge '{gid}' is marked out_of_service and cannot record measurements"
                    ),
                    details: json!({ "gauge_id": gid }),
                });
            }
        }
    }

    if any_gauge_referenced || (!was_adhoc_materialized && !qe.gauge_registry().is_empty()) {
        qe.set_require_registered_gauges(true);
    }

    let inspection_id = match req
        .inspection_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("INSP-{}", company.as_str()))?;
            format!("INSP-{}-{seq:04}", inspected_at.format("%Y"))
        }
    };

    if let Some(insp) = req
        .inspector_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        actor.id = insp.to_string();
    }

    let input = RecordInspectionInput {
        id: inspection_id,
        company: company.clone(),
        plant,
        plan_id,
        lot_id: req
            .lot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(LotId::new),
        serial_no: req
            .serial_no
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SerialNo::new),
        work_order_id: req
            .work_order_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        purchase_order_id: req
            .purchase_order_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        wbs_id: req
            .wbs_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(WbsId::new),
        inspected_at,
        git_commit: req.git_commit,
        digital_checks: req.digital_checks,
        measurements,
    };

    let out = qe.record_inspection_with_attributes(db, &actor, input, attribute_measurements)?;

    Ok(QualityOutcome {
        data: json!({
            "inspection": serialize_inspection(&out.record),
            "materialized_plan": materialized_plan.as_ref().map(serialize_plan),
        }),
        events: vec![json!({
            "kind": "qm.inspection_recorded",
            "company": company.as_str(),
            "inspection_id": out.record.id,
            "work_order_id": out.record.work_order_id,
            "verdict": out.record.verdict,
            "actor": caller.actor.id,
        })],
    })
}
