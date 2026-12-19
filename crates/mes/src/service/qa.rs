//! Shop-floor in-process QA gates, station dimensional/attribute measurements,
//! automatic NCR locking with SAP 322 quarantine intents, and QA MRB disposition unlocks.

use bomcad_erp_core::{LotId, Qty, SerialNo, StorageLocation, Unit};
use bomcad_ledger::inventory_service::{
    FlexDec, append_journal_entries_to_db, enforce_read, enforce_write_any, resolve_company_code,
};
use bomcad_ops::service::hydration::{hydrate_ops_engine, lookup_wo_scope_readonly};
use bomcad_ops::{WorkCenterId, WorkOrderId};
use bomcad_platform_db::TenantDb;
use bomcad_quality::service::hydrate_quality_engine;
use bomcad_quality::{
    DigitalCheckEvidence, InspectionPlanId, NcrId, NcrSeverity, PhysicalMeasurement,
};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{MesEngine, MesStation, StationId, StationMeasurementInput};

use super::{
    MesCaller, MesOutcome, MesServiceResult, PERMS_MES_QA_MEASURE, PERMS_MES_QA_UNLOCK,
    ensure_wo_in_ops_and_mes,
};

#[derive(Debug, Default, Deserialize)]
pub struct ListGatesQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub blocked_only: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct RecordQaMeasureRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub inspection_id: Option<String>,
    pub station_id: StationId,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default)]
    pub next_step_seq: Option<u32>,
    pub plan_id: InspectionPlanId,
    #[serde(default)]
    pub parent_serial: Option<SerialNo>,
    #[serde(default)]
    pub lot_id: Option<LotId>,
    #[serde(default)]
    pub measured_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub storage_location: Option<StorageLocation>,
    #[serde(default)]
    pub affected_qty: Option<FlexDec>,
    #[serde(default)]
    pub git_commit: Option<String>,
    #[serde(default)]
    pub measurements: Vec<PhysicalMeasurement>,
    #[serde(default)]
    pub digital_checks: Vec<DigitalCheckEvidence>,
    #[serde(default)]
    pub fail_severity: Option<NcrSeverity>,
    #[serde(default)]
    pub ncr_id_override: Option<NcrId>,
}

#[derive(Debug, Deserialize)]
pub struct UnlockQaGateRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default)]
    pub parent_serial: Option<SerialNo>,
    pub ncr_id: NcrId,
    #[serde(default)]
    pub unlocked_at: Option<DateTime<Utc>>,
}

pub fn list_gates(
    db: &TenantDb,
    caller: MesCaller<'_>,
    query: &ListGatesQuery,
) -> MesServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let wo_filter = query
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let blocked_only = query.blocked_only.unwrap_or(false);

    let mut mes = MesEngine::new("mes-gates");
    mes.replay_from_store(db, Some(&company))?;

    let gates: Vec<Value> = mes
        .gates()
        .iter()
        .filter(|(k, _)| wo_filter.is_none_or(|wo| k.work_order_id.as_str() == wo))
        .filter(|(_, g)| !blocked_only || g.is_blocked())
        .map(|(k, g)| {
            json!({
                "work_order_id": k.work_order_id.as_str(),
                "routing_step_seq": k.routing_step_seq,
                "parent_serial": k.parent_serial,
                "blocked": g.is_blocked(),
                "blocking_ncr_id": g.blocking_ncr_id(),
                "allows_downstream": g.allows_downstream(),
                "gate": g,
            })
        })
        .collect();

    let quarantine_intents: Vec<_> = mes
        .quarantine_intents()
        .iter()
        .filter(|qi| caller.actor.can_access_scope(&qi.company, Some(&qi.plant)))
        .filter(|qi| wo_filter.is_none_or(|wo| qi.work_order_id.as_str() == wo))
        .cloned()
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "gates": gates,
        "quarantine_intents": quarantine_intents,
    }))
}

pub fn record_qa_measure(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: RecordQaMeasureRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let mut ops = hydrate_ops_engine(db, &company, "mes-qa")?;
    let (scope_co, scope_plant) =
        lookup_wo_scope_readonly(db, &ops, &company, &req.work_order_id)?;
    enforce_write_any(lcaller, &scope_co, scope_plant.as_ref(), PERMS_MES_QA_MEASURE)?;

    let mut mes = MesEngine::new("mes-qa");
    mes.replay_from_store(db, Some(&company))?;

    let order = ensure_wo_in_ops_and_mes(
        db,
        &mut ops,
        &mut mes,
        caller.actor,
        &company,
        &req.work_order_id,
        Some(req.routing_step_seq),
    )?;
    enforce_write_any(
        lcaller,
        &order.company,
        Some(&order.plant),
        PERMS_MES_QA_MEASURE,
    )?;

    if mes.station(&req.station_id).is_none() {
        let wc_id = ops
            .routing(&order.routing_id)
            .and_then(|r| r.operation(req.routing_step_seq))
            .map(|o| o.work_center_id.clone())
            .unwrap_or_else(|| WorkCenterId::new(format!("WC-{}-SHOP", order.plant.as_str())));
        let station = MesStation::new(
            req.station_id.clone(),
            order.company.clone(),
            order.plant.clone(),
            wc_id,
            format!("Station {}", req.station_id.as_str()),
            true,
        );
        mes.register_station(db, caller.actor, station)?;
    }

    let mut quality = hydrate_quality_engine(db, &order.company, "mes-qa")?;
    let measured_at = req.measured_at.unwrap_or_else(Utc::now);
    let inspection_id = match req
        .inspection_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("INSP-MES-{}", order.company.as_str()))?;
            format!("INSP-MES-{}-{seq:04}", measured_at.format("%Y"))
        }
    };
    let affected_val = match req.affected_qty {
        Some(v) => v.parse("affected_qty")?,
        None => Decimal::ONE,
    };
    let storage_location = req
        .storage_location
        .unwrap_or_else(|| StorageLocation::new("MAIN"));

    let outcome = mes.record_station_measurement(
        db,
        &mut quality,
        caller.actor,
        StationMeasurementInput {
            inspection_id,
            station_id: req.station_id,
            work_order_id: order.id.clone(),
            routing_step_seq: req.routing_step_seq,
            next_step_seq: req.next_step_seq,
            plan_id: req.plan_id,
            parent_serial: req.parent_serial,
            lot_id: req.lot_id,
            measured_at,
            storage_location,
            affected_qty: Qty::new(affected_val, Unit::Ea),
            git_commit: req.git_commit,
            measurements: req.measurements,
            digital_checks: req.digital_checks,
            fail_severity: req.fail_severity,
            ncr_id_override: req.ncr_id_override,
            unit_cost_override: None,
            source_inventory_account: None,
        },
    )?;

    if let Some(ref je) = outcome.ncr_journal_entry
        && !order.ownership.suppress_local_gl()
    {
        append_journal_entries_to_db(
            db,
            &caller.actor.id,
            "mes-qa",
            Some(&order.plant),
            std::slice::from_ref(je),
        )?;
    }

    Ok(MesOutcome {
        data: json!({
            "verdict": outcome.verdict,
            "gate": outcome.gate,
            "inspection": outcome.inspection,
            "ncr": outcome.ncr,
            "quarantine_intent": outcome.quarantine_intent,
            "unlocked_next_step_seq": outcome.unlocked_next_step_seq,
            "event_ids": outcome.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        notify_event: Some(json!({
            "kind": if outcome.ncr.is_some() { "mes.qa_failed_ncr_locked" } else { "mes.qa_passed" },
            "company": order.company.as_str(),
            "work_order_id": order.id.as_str(),
            "routing_step_seq": req.routing_step_seq,
            "actor": caller.actor.id,
        })),
    })
}

pub fn unlock_qa_gate(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: UnlockQaGateRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let mut ops = hydrate_ops_engine(db, &company, "mes-qa-unlock")?;
    let (scope_co, scope_plant) =
        lookup_wo_scope_readonly(db, &ops, &company, &req.work_order_id)?;
    enforce_write_any(lcaller, &scope_co, scope_plant.as_ref(), PERMS_MES_QA_UNLOCK)?;

    let mut mes = MesEngine::new("mes-qa-unlock");
    mes.replay_from_store(db, Some(&company))?;
    let order = ensure_wo_in_ops_and_mes(
        db,
        &mut ops,
        &mut mes,
        caller.actor,
        &company,
        &req.work_order_id,
        Some(req.routing_step_seq),
    )?;
    enforce_write_any(
        lcaller,
        &order.company,
        Some(&order.plant),
        PERMS_MES_QA_UNLOCK,
    )?;

    let quality = hydrate_quality_engine(db, &order.company, "mes-qa-unlock")?;
    let unlocked_at = req.unlocked_at.unwrap_or_else(Utc::now);
    let outcome = mes.unlock_after_mrb_disposition(
        db,
        &quality,
        caller.actor,
        &order.id,
        req.routing_step_seq,
        req.parent_serial.as_ref(),
        &req.ncr_id,
        unlocked_at,
    )?;

    Ok(MesOutcome {
        data: json!({
            "ncr_id": outcome.ncr_id,
            "disposition": outcome.disposition,
            "gate": outcome.gate,
            "event_ids": outcome.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        notify_event: Some(json!({
            "kind": "mes.mrb_gate_decision",
            "company": order.company.as_str(),
            "work_order_id": order.id.as_str(),
            "routing_step_seq": req.routing_step_seq,
            "ncr_id": outcome.ncr_id.as_str(),
            "actor": caller.actor.id,
        })),
    })
}
