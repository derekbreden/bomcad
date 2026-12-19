//! Structured reason catalog, live OEE + Six Big Losses calculation, and idempotent edge
//! machine-state telemetry ingress.

use std::collections::BTreeMap;

use bomcad_erp_core::{EventEnvelope, EventStore, Permission, PlantId};
use bomcad_ledger::inventory_service::{
    default_plant_for_company, enforce_read, enforce_write, parse_date_opt, resolve_company_code,
};
use bomcad_ops::service::hydration::hydrate_ops_engine;
use bomcad_ops::{Routing, RoutingId, WorkCenterId, WorkOrderId};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::external_erp::{MachineEventRecordedPayload, load_machine_events};
use crate::oee::{
    MachineEventRecord, MachineEventState, OeeQueryFilter, ReasonCatalog, compute_oee_report,
};
use crate::{MesEngine, StationId};

use super::{MesCaller, MesOutcome, MesServiceError, MesServiceResult};

#[derive(Debug, Default, Deserialize)]
pub struct ListReasonsQuery {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct GetOeeQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_center_id: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RecordMachineEventRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    pub event_key: String,
    pub work_center_id: WorkCenterId,
    #[serde(default)]
    pub station_id: Option<StationId>,
    #[serde(default)]
    pub work_order_id: Option<WorkOrderId>,
    #[serde(default)]
    pub routing_step_seq: Option<u32>,
    pub state: MachineEventState,
    #[serde(default)]
    pub recorded_at: Option<DateTime<Utc>>,
    pub duration_seconds: u64,
    #[serde(default)]
    pub cycle_count: Option<u64>,
    #[serde(default)]
    pub alarm_code: Option<String>,
    #[serde(default)]
    pub alarm_message: Option<String>,
}

pub fn list_reasons(
    db: &TenantDb,
    caller: MesCaller<'_>,
    query: &ListReasonsQuery,
) -> MesServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;
    let catalog = ReasonCatalog::standard();
    Ok(json!({
        "company": company.as_str(),
        "catalog": catalog,
    }))
}

pub fn get_oee(
    db: &TenantDb,
    caller: MesCaller<'_>,
    query: &GetOeeQuery,
) -> MesServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let from_date = parse_date_opt(query.from.as_deref(), "from")?;
    let to_date = parse_date_opt(query.to.as_deref(), "to")?;
    let wc_filter = query
        .work_center_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(WorkCenterId::new);

    let mut mes = MesEngine::new("mes-oee");
    mes.replay_from_store(db, Some(&company))?;
    let ops = hydrate_ops_engine(db, &company, "mes-oee")?;

    let executions: Vec<_> = mes
        .executions()
        .values()
        .filter(|ex| caller.actor.can_access_scope(&ex.company, Some(&ex.plant)))
        .cloned()
        .collect();

    let mut routings: BTreeMap<RoutingId, Routing> = BTreeMap::new();
    let mut wo_routings: BTreeMap<WorkOrderId, RoutingId> = BTreeMap::new();
    for wo in ops.work_orders().values() {
        wo_routings.insert(wo.id.clone(), wo.routing_id.clone());
        if let Some(rt) = ops.routing(&wo.routing_id) {
            routings.insert(rt.id.clone(), rt.clone());
        }
    }

    let machine_events: Vec<_> = load_machine_events(db, &company)?
        .into_iter()
        .filter(|ev| caller.actor.can_access_scope(&ev.company, Some(&ev.plant)))
        .collect();

    let report = compute_oee_report(
        &executions,
        &routings,
        &wo_routings,
        &machine_events,
        &OeeQueryFilter {
            work_center_id: wc_filter,
            from_date,
            to_date,
            as_of: Some(Utc::now()),
        },
    );

    Ok(json!({
        "company": company.as_str(),
        "report": report,
    }))
}

/// Idempotently ingests one unidirectional machine-state telemetry slice (MTConnect / OPC-UA
/// collector) to feed Availability, Performance, and Six Big Losses OEE reporting.
pub fn record_machine_event(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: RecordMachineEventRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let plant = match req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(db, &company)?,
    };
    enforce_write(lcaller, &company, Some(&plant), Permission::ReleaseProduction)?;

    let event_key = req.event_key.trim().to_string();
    if event_key.is_empty() {
        return Err(MesServiceError::Validation(
            "event_key must not be empty".into(),
        ));
    }
    if req.work_center_id.as_str().trim().is_empty() {
        return Err(MesServiceError::Validation(
            "work_center_id must not be empty".into(),
        ));
    }

    let existing = load_machine_events(db, &company)?;
    if let Some(found) = existing
        .into_iter()
        .find(|r| r.company == company && r.plant == plant && r.event_key == event_key)
    {
        return Ok(MesOutcome {
            data: json!({
                "idempotent_replay": true,
                "machine_event": found,
            }),
            notify_event: None,
        });
    }

    let record = MachineEventRecord {
        event_key,
        company: company.clone(),
        plant: plant.clone(),
        work_center_id: req.work_center_id,
        station_id: req.station_id,
        work_order_id: req.work_order_id,
        routing_step_seq: req.routing_step_seq,
        state: req.state,
        recorded_at: req.recorded_at.unwrap_or_else(Utc::now),
        duration_seconds: req.duration_seconds,
        cycle_count: req.cycle_count,
        alarm_code: req.alarm_code,
        alarm_message: req.alarm_message,
    };

    let stream_id = format!("mes_machine:{}:{}", company.as_str(), plant.as_str());
    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        caller.actor.id.clone(),
        "mes-telemetry",
        "mes",
        stream_id,
        "mes.machine_event_recorded",
        serde_json::to_value(MachineEventRecordedPayload {
            record: record.clone(),
        })
        .map_err(bomcad_erp_core::ErpError::from)?,
    );
    let appended = db.append(&[ev])?;

    Ok(MesOutcome {
        data: json!({
            "idempotent_replay": false,
            "machine_event": record,
            "event_ids": appended.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        notify_event: Some(json!({
            "kind": "mes.machine_event_recorded",
            "company": company.as_str(),
            "plant": plant.as_str(),
            "work_center_id": record.work_center_id.as_str(),
            "state": record.state,
        })),
    })
}
