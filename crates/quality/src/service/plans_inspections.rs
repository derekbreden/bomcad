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
    DigitalCheckKind, InspectionPlan, InspectionPlanId, InspectionRecord, PhysicalMeasurement,
    RecordInspectionInput,
};

use super::certification::{InspectionSheet, drawing_characteristic};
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
        let ch = drawing_characteristic(balloon, &mut seen_char_ids).ok_or_else(|| {
            QualityError::Validation(format!(
                "Balloon #{} needs a dimension and tolerance or a link to an inspection plan.",
                balloon.balloon_no
            ))
        })?;
        characteristics.push(ch);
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
        .filter(|rec| {
            caller
                .actor
                .can_access_scope(&rec.company, Some(&rec.plant))
        })
        .filter(|rec| wo_filter.is_none_or(|wo| rec.work_order_id.as_deref() == Some(wo)))
        .collect();
    records.sort_by(|a, b| b.inspected_at.cmp(&a.inspected_at).then(a.id.cmp(&b.id)));

    let inspections: Vec<Value> = records.into_iter().map(serialize_inspection).collect();
    let mut certificates = BTreeMap::new();
    for wo in super::list_all_master::<WorkOrderRecord>(db, &company)? {
        if caller.actor.can_access_scope(&company, Some(&wo.plant_id))
            && wo_filter.is_none_or(|id| wo.id == id)
        {
            let sheet = InspectionSheet::read(db, &qe, (&wo).into())?;
            certificates.insert(wo.id, sheet.summary());
        }
    }
    Ok(json!({
        "company": company.as_str(),
        "certificates": certificates,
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
    let plant = match req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => match wo_rec.as_ref().map(|w| w.plant_id.clone()) {
            Some(p) => p,
            None => default_plant(db, &company, None)?,
        },
    };
    let actor = enforce_quality_or_eng_write(caller, &company, Some(&plant))?;
    if let Some(wo) = &wo_rec
        && (wo.company != company || wo.plant_id != plant)
    {
        return Err(QualityError::Validation(format!(
            "Work order {} belongs to a different company or plant.",
            wo.id
        )));
    }
    if req.measurements.is_empty() && req.attribute_measurements.is_empty() {
        return Err(QualityError::Validation(
            "Enter the inspection results before saving.".into(),
        ));
    }
    if req
        .inspector_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty() && id != actor.id && id != caller.display_name)
    {
        return Err(QualityError::Validation(
            "Sign in as the person who made the inspection.".into(),
        ));
    }

    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let gauge_meta = load_gauge_meta(db, &company)?;

    let raw_plan_id = req.plan_id.as_deref().map(str::trim).unwrap_or("");
    let is_adhoc_request = raw_plan_id.is_empty()
        || raw_plan_id.eq_ignore_ascii_case("PLAN-ADHOC")
        || raw_plan_id.to_ascii_uppercase().starts_with("PLAN-ADHOC-");

    let attribute_measurements = req.attribute_measurements;
    let mut materialized_plan: Option<InspectionPlan> = None;

    let (plan_id, plan) = if let Some(wo) = &wo_rec
        && raw_plan_id == format!("IP-DWG-{}", wo.id)
    {
        let plan = InspectionSheet::read(db, &qe, wo.into())?
            .drawing_plan
            .filter(|p| p.id.as_str() == raw_plan_id)
            .ok_or_else(|| {
                QualityError::Validation(
                    "The drawing changed. Reopen the inspection to check its requirements.".into(),
                )
            })?;
        if qe.plan(&plan.id) != Some(&plan) {
            materialized_plan = Some(plan.clone());
        }
        (plan.id.clone(), plan)
    } else if !raw_plan_id.is_empty()
        && let Some(existing) = qe.plan(&InspectionPlanId::new(raw_plan_id)).cloned()
    {
        (existing.id.clone(), existing)
    } else if is_adhoc_request {
        let adhoc_plan_id =
            if raw_plan_id.is_empty() || raw_plan_id.eq_ignore_ascii_case("PLAN-ADHOC") {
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
            let missing_limits = || {
                QualityError::Validation(format!(
                    "Enter the nominal dimension and tolerances for {ch_id}, or select an inspection plan."
                ))
            };
            let nominal = m
                .nominal_mm
                .as_ref()
                .ok_or_else(missing_limits)?
                .parse("nominal")?;
            let upper_tol = m
                .tol_plus_mm
                .as_ref()
                .ok_or_else(missing_limits)?
                .parse("upper tolerance")?
                .abs();
            let lower_tol = match m.lower_tol.as_ref().or(m.tol_minus_mm.as_ref()) {
                Some(v) => -v.parse("lower tolerance")?.abs(),
                None => -upper_tol,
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
        materialized_plan = Some(adhoc_plan.clone());
        (adhoc_plan_id, adhoc_plan)
    } else {
        return Err(QualityError::NotFound(format!(
            "Inspection plan '{raw_plan_id}' not found"
        )));
    };

    if let Some(wo) = &wo_rec
        && (plan.part_id != wo.item_id || plan.revision != wo.revision)
    {
        return Err(QualityError::Validation(format!(
            "Choose an inspection plan for {} Rev {} on {}.",
            wo.item_id, wo.revision, wo.id
        )));
    }

    if let Some(req_part) = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && req_part != plan.part_id.as_str()
    {
        return Err(QualityError::Validation(format!(
            "Part {req_part} does not match plan {} for {}.",
            plan.id, plan.part_id
        )));
    }

    let inspected_at = match req.inspected_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "inspected_at")?,
        _ => Utc::now().date_naive(),
    };

    let mut measurements = Vec::with_capacity(req.measurements.len());
    let mut sample_counters: BTreeMap<String, u32> = BTreeMap::new();
    qe.set_require_registered_gauges(
        !req.measurements.is_empty() || !qe.gauge_registry().is_empty(),
    );

    for (idx, m) in req.measurements.into_iter().enumerate() {
        let ch_id = if m.characteristic_id.trim().is_empty() && is_adhoc_request {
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
        let val = m.measured_value.parse("measured_value")?;
        let (val, unit) = match m.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some("µm" | "μm" | "um") => (val / Decimal::from(1000), Unit::Mm),
            Some(u) => (val, Unit::parse(u)?),
            None => (val, default_unit),
        };
        let counter = sample_counters.entry(ch_id.clone()).or_insert(0);
        *counter += 1;
        let sample_no = m.sample_no.unwrap_or(*counter);
        let gauge_id = m
            .gauge_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let Some(ref gid) = gauge_id else {
            return Err(QualityError::Validation(format!(
                "Select the gauge used for {ch_id}."
            )));
        };
        if gauge_meta
            .get(gid)
            .and_then(|gm| gm.calibrated_on)
            .is_some_and(|date| date > inspected_at)
            && qe
                .gauge_registry()
                .get(gid)
                .is_some_and(|g| !g.is_expired_on(inspected_at))
        {
            return Err(QualityError::Validation(format!(
                "Gauge {gid} was calibrated after the inspection date."
            )));
        }
        if gauge_meta
            .get(gid)
            .and_then(|gm| gm.status.as_deref())
            .is_some_and(|s| s.eq_ignore_ascii_case("out_of_service"))
        {
            return Err(QualityError::Custom {
                status_code: 422,
                code: "GAUGE_OUT_OF_SERVICE",
                message: format!("Gauge {gid} is out of service. Choose a calibrated gauge."),
                details: json!({ "gauge_id": gid }),
            });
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
        if let Some(gid) = am
            .gauge_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if gauge_meta
                .get(gid)
                .and_then(|gm| gm.status.as_deref())
                .is_some_and(|s| s.eq_ignore_ascii_case("out_of_service"))
            {
                return Err(QualityError::Custom {
                    status_code: 422,
                    code: "GAUGE_OUT_OF_SERVICE",
                    message: format!("Gauge {gid} is out of service. Choose a calibrated gauge."),
                    details: json!({ "gauge_id": gid }),
                });
            }
        }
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

    let out = qe.record_with_plan(
        db,
        &actor,
        input,
        attribute_measurements,
        materialized_plan.as_ref(),
    )?;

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
