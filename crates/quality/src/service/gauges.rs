//! Calibrated metrology gauge CRUD service operations.

use bomcad_erp_core::{EventEnvelope, EventStore};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::GaugeRecord;

use super::{
    EVENT_GAUGE_META, GaugeMetaRecord, QUALITY_WRITER_ID, QualityCaller, QualityError,
    QualityOutcome, QualityResult, default_plant, enforce_quality_or_eng_write,
    enforce_tenant_read, hydrate_quality_engine, load_gauge_meta, parse_flexible_date,
    resolve_company_code, serialize_gauge,
};

#[derive(Debug, Default, Deserialize)]
pub struct QualityCompanyQuery {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateGaugeBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "id")]
    pub gauge_id: Option<String>,
    pub name: String,
    pub serial_no: String,
    #[serde(default)]
    pub calibrated_on: Option<String>,
    #[serde(alias = "calibration_due_date")]
    pub calibration_due: String,
    #[serde(default)]
    pub cert_ref: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGaugeBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub serial_no: Option<String>,
    #[serde(default)]
    pub calibrated_on: Option<String>,
    #[serde(default, alias = "calibration_due_date")]
    pub calibration_due: Option<String>,
    #[serde(default)]
    pub cert_ref: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

pub fn list_gauges(
    db: &TenantDb,
    caller: &QualityCaller,
    query: &QualityCompanyQuery,
) -> QualityResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let meta = load_gauge_meta(db, &company)?;
    let gauges: Vec<Value> = qe
        .gauge_registry()
        .all()
        .values()
        .map(|g| serialize_gauge(g, meta.get(&g.gauge_id)))
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "gauges": gauges,
    }))
}

pub fn create_gauge(
    db: &TenantDb,
    caller: &QualityCaller,
    req: CreateGaugeBody,
) -> QualityResult<QualityOutcome> {
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let plant = default_plant(db, &company, req.plant.as_deref())?;
    let qe_actor = enforce_quality_or_eng_write(caller, &company, Some(&plant))?;

    let gauge_id = match req
        .gauge_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("GAUGE-{}", company.as_str()))?;
            format!("GAUGE-{seq:04}")
        }
    };
    let calibration_due_date = parse_flexible_date(&req.calibration_due, "calibration_due")?;
    let calibrated_on = match req.calibrated_on.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(parse_flexible_date(s, "calibrated_on")?),
        _ => Some(Utc::now().date_naive()),
    };
    let cert_ref = req
        .cert_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!(
                "Gauge {} · {}",
                gauge_id,
                calibrated_on.unwrap_or(calibration_due_date)
            )
        });

    let record = GaugeRecord {
        gauge_id: gauge_id.clone(),
        name: req.name.trim().to_string(),
        serial_no: req.serial_no.trim().to_string(),
        calibration_due_date,
        cert_ref,
    };

    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    qe.register_gauge(
        db,
        &qe_actor,
        company.clone(),
        plant.clone(),
        record.clone(),
    )?;

    let meta = GaugeMetaRecord {
        gauge_id: gauge_id.clone(),
        calibrated_on,
        status: req
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
    };
    let meta_env = EventEnvelope::new(
        company.clone(),
        Some(plant),
        &caller.actor.id,
        QUALITY_WRITER_ID,
        "qm",
        &gauge_id,
        EVENT_GAUGE_META,
        serde_json::to_value(&meta)
            .map_err(|e| QualityError::Internal(format!("serializing gauge meta: {e}")))?,
    );
    db.append(&[meta_env])?;

    Ok(QualityOutcome {
        data: json!({
            "gauge": serialize_gauge(&record, Some(&meta)),
        }),
        events: vec![json!({
            "kind": "qm.gauge_registered",
            "company": company.as_str(),
            "gauge_id": gauge_id,
            "actor": caller.actor.id,
        })],
    })
}

pub fn update_gauge(
    db: &TenantDb,
    caller: &QualityCaller,
    gauge_id: &str,
    req: UpdateGaugeBody,
) -> QualityResult<QualityOutcome> {
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let plant = default_plant(db, &company, req.plant.as_deref())?;
    let qe_actor = enforce_quality_or_eng_write(caller, &company, Some(&plant))?;

    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let existing = qe
        .gauge_registry()
        .get(gauge_id)
        .cloned()
        .ok_or_else(|| QualityError::NotFound(format!("gauge '{gauge_id}' not found")))?;
    let prev_meta = load_gauge_meta(db, &company)?.remove(gauge_id);

    let calibration_due_date = match req.calibration_due.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "calibration_due")?,
        _ => existing.calibration_due_date,
    };
    let calibrated_on = match req.calibrated_on.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(parse_flexible_date(s, "calibrated_on")?),
        _ => prev_meta.as_ref().and_then(|m| m.calibrated_on),
    };
    let updated = GaugeRecord {
        gauge_id: existing.gauge_id.clone(),
        name: req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.name),
        serial_no: req
            .serial_no
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.serial_no),
        calibration_due_date,
        cert_ref: req
            .cert_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or(existing.cert_ref),
    };

    qe.register_gauge(
        db,
        &qe_actor,
        company.clone(),
        plant.clone(),
        updated.clone(),
    )?;

    let meta = GaugeMetaRecord {
        gauge_id: gauge_id.to_string(),
        calibrated_on,
        status: req
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| prev_meta.and_then(|m| m.status)),
    };
    let meta_env = EventEnvelope::new(
        company.clone(),
        Some(plant),
        &caller.actor.id,
        QUALITY_WRITER_ID,
        "qm",
        gauge_id,
        EVENT_GAUGE_META,
        serde_json::to_value(&meta)
            .map_err(|e| QualityError::Internal(format!("serializing gauge meta: {e}")))?,
    );
    db.append(&[meta_env])?;

    Ok(QualityOutcome {
        data: json!({
            "gauge": serialize_gauge(&updated, Some(&meta)),
        }),
        events: vec![json!({
            "kind": "qm.gauge_updated",
            "company": company.as_str(),
            "gauge_id": gauge_id,
            "actor": caller.actor.id,
        })],
    })
}
