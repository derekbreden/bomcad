use bomcad_erp_core::{CompanyCode, EventEnvelope, EventFilter, EventStore};
use bomcad_master::{EcoRecord, MasterStore};
use bomcad_platform_db::TenantDb;
use serde::Deserialize;
use serde_json::json;

use super::{
    CapaMetaRecord, EVENT_CAPA_META, EVENT_NCR_META, NcrMetaRecord, QUALITY_WRITER_ID,
    QualityCaller, QualityError, QualityOutcome, QualityResult, enforce_quality_or_eng_write,
    enforce_quality_write_role, hydrate_quality_engine, load_capa_meta, load_ncr_meta,
    resolve_company_code,
};
use crate::{Capa, CapaId, CapaStatus, NcrId, NcrStatus, QualityEngine};

#[derive(Debug, Deserialize)]
pub struct LinkQualityRecord {
    pub company: Option<String>,
    pub ncr_id: Option<String>,
    pub capa_id: Option<String>,
}

pub(super) fn stream_version(db: &TenantDb, kind: &str, id: &str) -> QualityResult<u64> {
    Ok(db
        .query(&EventFilter {
            aggregate_type: Some(kind.into()),
            aggregate_id: Some(id.into()),
            ..Default::default()
        })?
        .len() as u64)
}

struct Change {
    eco: EcoRecord,
    version: u64,
}

impl Change {
    fn load(db: &TenantDb, company: &CompanyCode, id: &str) -> QualityResult<Self> {
        let version = stream_version(db, "eco", id)?;
        let row = db
            .get_eco(id)?
            .filter(|row| row.company == *company)
            .ok_or_else(|| QualityError::NotFound(format!("Change order {id} was not found.")))?;
        if !matches!(
            row.status.as_str(),
            "draft" | "changes_requested" | "in_review"
        ) {
            return Err(QualityError::Conflict(format!(
                "{id} is no longer open for review."
            )));
        }
        let mut eco: EcoRecord = serde_json::from_str(&row.payload_json)
            .map_err(|_| QualityError::Validation(format!("Cannot read change order {id}.")))?;
        eco.status = row.status;
        Ok(Self { eco, version })
    }

    fn save(
        self,
        db: &TenantDb,
        caller: &QualityCaller,
        record: (&str, &str, u64),
        mut events: Vec<EventEnvelope>,
    ) -> QualityResult<()> {
        let eco = self.eco;
        let unlinked = record.0 == "capa" && eco.source_capa_id.is_none();
        events.push(EventEnvelope::new(
            eco.company.clone(),
            None,
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "eco",
            &eco.eco_id,
            if unlinked {
                "eco.quality_unlinked"
            } else {
                "eco.quality_linked"
            },
            json!({ "eco_id": eco.eco_id, "record_id": record.1, "record_kind": record.0 }),
        ));
        db.with_writer_tx(|tx| {
            TenantDb::append_expected_in_tx(
                tx,
                &[("eco", &eco.eco_id, self.version), record],
                &events,
            )?;
            MasterStore::upsert_eco(tx, &eco)
        })?;
        Ok(())
    }
}

fn check_link(id: &str, current: Option<&str>, target: &str) -> QualityResult<()> {
    if let Some(other) = current.filter(|value| !value.is_empty() && *value != target) {
        return Err(QualityError::Conflict(format!(
            "{id} is already linked to {other}."
        )));
    }
    Ok(())
}

pub(super) fn save_capa(
    db: &TenantDb,
    caller: &QualityCaller,
    qe: &QualityEngine,
    capa: &Capa,
    version: u64,
    meta: &CapaMetaRecord,
    mut events: Vec<EventEnvelope>,
) -> QualityResult<()> {
    let id = capa.id.as_str();
    if !meta.action_types.is_empty() || meta.linked_eco_id.is_some() {
        events.push(EventEnvelope::new(
            capa.company.clone(),
            Some(capa.plant.clone()),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            id,
            EVENT_CAPA_META,
            json!(meta),
        ));
    }
    let Some(requested) = meta.linked_eco_id.as_deref().map(str::trim) else {
        db.append_expected("capa", id, version, &events)?;
        return Ok(());
    };
    let previous = load_capa_meta(db, &capa.company)?
        .remove(id)
        .and_then(|m| m.linked_eco_id)
        .filter(|s| !s.is_empty());
    if !requested.is_empty() {
        check_link(id, previous.as_deref(), requested)?;
    }
    let target = if requested.is_empty() {
        previous.as_deref().unwrap_or("")
    } else {
        requested
    };
    if target.is_empty() {
        db.append_expected("capa", id, version, &events)?;
        return Ok(());
    }
    let mut change = Change::load(db, &capa.company, target)?;
    let eco = &mut change.eco;
    check_link(target, eco.source_capa_id.as_deref(), id)?;
    if !requested.is_empty()
        && !capa.ncr_ids.is_empty()
        && !capa.ncr_ids.iter().any(|nid| {
            qe.ncr(nid).is_some_and(|n| n.part_id == eco.part_id)
                && eco
                    .source_ncr_id
                    .as_deref()
                    .is_none_or(|source| source == nid.as_str())
        })
    {
        return Err(QualityError::Validation(format!(
            "{id} does not cover the report or part on {target}."
        )));
    }
    eco.source_capa_id = (!requested.is_empty()).then(|| id.to_owned());
    change.save(db, caller, ("capa", id, version), events)
}

pub fn link_quality_record(
    db: &TenantDb,
    caller: &QualityCaller,
    eco_id: &str,
    req: LinkQualityRecord,
) -> QualityResult<QualityOutcome> {
    enforce_quality_write_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    enforce_quality_or_eng_write(caller, &company, None)?;
    let (kind, id) = match (req.ncr_id.as_deref(), req.capa_id.as_deref()) {
        (Some(id), None) if !id.trim().is_empty() => ("ncr", id.trim()),
        (None, Some(id)) if !id.trim().is_empty() => ("capa", id.trim()),
        _ => {
            return Err(QualityError::BadRequest(
                "Choose one NCR or CAPA to link.".into(),
            ));
        }
    };
    let version = stream_version(db, kind, id)?;
    let qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    if kind == "capa" {
        let capa = qe
            .capa(&CapaId::new(id))
            .ok_or_else(|| QualityError::NotFound(format!("CAPA {id} was not found.")))?;
        enforce_quality_or_eng_write(caller, &company, Some(&capa.plant))?;
        if capa.status != CapaStatus::Open {
            return Err(QualityError::Conflict(format!("{id} is closed.")));
        }
        let meta = CapaMetaRecord {
            capa_id: id.into(),
            linked_eco_id: Some(eco_id.into()),
            ..Default::default()
        };
        save_capa(db, caller, &qe, capa, version, &meta, vec![])?;
    } else {
        let ncr = qe
            .ncr(&NcrId::new(id))
            .ok_or_else(|| QualityError::NotFound(format!("NCR {id} was not found.")))?;
        enforce_quality_or_eng_write(caller, &company, Some(&ncr.plant))?;
        if ncr.status == NcrStatus::Closed {
            return Err(QualityError::Conflict(format!("{id} is closed.")));
        }
        let mut change = Change::load(db, &company, eco_id)?;
        let eco = &mut change.eco;
        check_link(eco_id, eco.source_ncr_id.as_deref(), id)?;
        let current = load_ncr_meta(db, &company)?
            .remove(id)
            .and_then(|m| m.linked_eco_id);
        check_link(id, current.as_deref(), eco_id)?;
        if ncr.part_id != eco.part_id
            || eco
                .source_capa_id
                .as_ref()
                .and_then(|cid| qe.capa(&CapaId::new(cid)))
                .is_some_and(|c| !c.ncr_ids.is_empty() && !c.ncr_ids.contains(&ncr.id))
        {
            return Err(QualityError::Validation(format!(
                "{id} does not match the part or CAPA on {eco_id}."
            )));
        }
        eco.source_ncr_id = Some(id.into());
        let meta = NcrMetaRecord {
            ncr_id: id.into(),
            linked_eco_id: Some(eco_id.into()),
            ..Default::default()
        };
        let event = EventEnvelope::new(
            company.clone(),
            Some(ncr.plant.clone()),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            kind,
            id,
            EVENT_NCR_META,
            json!(meta),
        );
        change.save(db, caller, (kind, id, version), vec![event])?;
    }
    Ok(QualityOutcome {
        data: json!({ "eco_id": eco_id, "record_id": id }),
        events: vec![json!({
            "kind": "eco.quality_linked", "company": company, "eco_id": eco_id, "record_id": id,
            "record_kind": kind, "actor": caller.user_id,
        })],
    })
}
