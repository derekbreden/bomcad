//! Shop-floor MES kiosk station registration, operator sessions, and priority dispatch queues.

use bomcad_erp_core::{Permission, PlantId};
use bomcad_ledger::inventory_service::{
    default_plant_for_company, enforce_read, enforce_write, resolve_company_code,
};
use bomcad_ops::service::hydration::{hydrate_ops_engine, lookup_wo_scope_readonly};
use bomcad_ops::{WorkCenterId, WorkOrderId};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    DispatchPriority, MesEngine, MesStation, StationId, StationQueueItem, StepFitSpec,
};

use super::{
    MesCaller, MesOutcome, MesServiceError, MesServiceResult, ensure_wo_in_ops_and_mes,
};

#[derive(Debug, Default, Deserialize)]
pub struct ListStationsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub work_center_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateStationRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    pub station_id: StationId,
    pub work_center_id: WorkCenterId,
    pub display_name: String,
    #[serde(default)]
    pub touch_kiosk_mode: bool,
}

#[derive(Debug, Deserialize)]
pub struct StationSessionRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub action: String,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct DispatchStationRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    #[serde(default)]
    pub priority: DispatchPriority,
    #[serde(default)]
    pub scene_mesh_filename: Option<String>,
    #[serde(default)]
    pub highlight_solids: Vec<String>,
    #[serde(default)]
    pub fit_overlay_targets: Vec<StepFitSpec>,
}

pub fn list_stations(
    db: &TenantDb,
    caller: MesCaller<'_>,
    query: &ListStationsQuery,
) -> MesServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let wc_filter = query
        .work_center_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut mes = MesEngine::new("mes-stations");
    mes.replay_from_store(db, Some(&company))?;

    let stations: Vec<Value> = mes
        .stations()
        .values()
        .filter(|st| caller.actor.can_access_scope(&st.company, Some(&st.plant)))
        .filter(|st| plant_filter.is_none_or(|p| st.plant.as_str() == p))
        .filter(|st| wc_filter.is_none_or(|wc| st.work_center_id.as_str() == wc))
        .map(|st| {
            let queue = mes.open_queue_for_station(&st.station_id);
            let next_ready = mes.next_ready_for_station(&st.station_id);
            json!({
                "station_id": st.station_id.as_str(),
                "company": st.company.as_str(),
                "plant": st.plant.as_str(),
                "work_center_id": st.work_center_id.as_str(),
                "display_name": st.display_name,
                "active_operator": st.active_operator,
                "active_work_order": st.active_work_order,
                "active_operation_seq": st.active_operation_seq,
                "touch_kiosk_mode": st.touch_kiosk_mode,
                "queue": queue,
                "next_ready": next_ready,
            })
        })
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "stations": stations,
    }))
}

pub fn create_station(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: CreateStationRequest,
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

    let mut mes = MesEngine::new("mes-stations");
    mes.replay_from_store(db, Some(&company))?;

    let station = MesStation::new(
        req.station_id,
        company.clone(),
        plant.clone(),
        req.work_center_id,
        req.display_name,
        req.touch_kiosk_mode,
    );
    let ev = mes.register_station(db, caller.actor, station.clone())?;

    Ok(MesOutcome {
        data: json!({
            "station": station,
            "event_id": ev.id,
        }),
        notify_event: Some(json!({
            "kind": "mes.station_registered",
            "company": company.as_str(),
            "plant": plant.as_str(),
            "station_id": station.station_id.as_str(),
            "actor": caller.actor.id,
        })),
    })
}

pub fn station_session(
    db: &TenantDb,
    caller: MesCaller<'_>,
    station_id_str: &str,
    req: StationSessionRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let station_id = StationId::new(station_id_str);

    let mut mes = MesEngine::new("mes-station-session");
    mes.replay_from_store(db, Some(&company))?;
    let st = mes
        .station(&station_id)
        .cloned()
        .ok_or_else(|| MesServiceError::NotFound(format!("MES station '{station_id}' not found")))?;
    enforce_write(
        lcaller,
        &st.company,
        Some(&st.plant),
        Permission::ReleaseProduction,
    )?;

    let ts = req.timestamp.unwrap_or_else(Utc::now);
    let action_norm = req.action.trim().to_ascii_lowercase();
    let ev = match action_norm.as_str() {
        "login" | "sign_in" => mes.station_login(db, caller.actor, &station_id, ts)?,
        "logout" | "sign_out" => mes.station_logout(db, caller.actor, &station_id, ts)?,
        other => {
            return Err(MesServiceError::Validation(format!(
                "Unsupported station session action '{other}'. Use 'login' or 'logout'."
            )));
        }
    };
    let updated = mes.station(&station_id).cloned();

    Ok(MesOutcome {
        data: json!({
            "action": action_norm,
            "station": updated,
            "event_id": ev.id,
        }),
        notify_event: Some(json!({
            "kind": ev.event_type,
            "company": st.company.as_str(),
            "station_id": station_id.as_str(),
            "actor": caller.actor.id,
        })),
    })
}

pub fn dispatch_station_work(
    db: &TenantDb,
    caller: MesCaller<'_>,
    station_id_str: &str,
    req: DispatchStationRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let station_id = StationId::new(station_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "mes-dispatch")?;
    let (scope_co, scope_plant) =
        lookup_wo_scope_readonly(db, &ops, &company, &req.work_order_id)?;
    enforce_write(
        lcaller,
        &scope_co,
        scope_plant.as_ref(),
        Permission::ReleaseProduction,
    )?;

    let mut mes = MesEngine::new("mes-dispatch");
    mes.replay_from_store(db, Some(&company))?;
    let st = mes
        .station(&station_id)
        .cloned()
        .ok_or_else(|| MesServiceError::NotFound(format!("MES station '{station_id}' not found")))?;
    enforce_write(
        lcaller,
        &st.company,
        Some(&st.plant),
        Permission::ReleaseProduction,
    )?;

    let order = ensure_wo_in_ops_and_mes(
        db,
        &mut ops,
        &mut mes,
        caller.actor,
        &company,
        &req.work_order_id,
        Some(req.routing_step_seq),
    )?;
    let routing = ops.routing(&order.routing_id).ok_or_else(|| {
        MesServiceError::NotFound(format!("routing '{}' not found", order.routing_id))
    })?;
    let op = routing.operation(req.routing_step_seq).ok_or_else(|| {
        MesServiceError::NotFound(format!(
            "Routing step {} is missing from routing {}.",
            req.routing_step_seq, routing.id
        ))
    })?;

    let item = StationQueueItem::from_work_order_step(
        &order,
        op,
        req.priority,
        req.scene_mesh_filename,
        req.highlight_solids,
        req.fit_overlay_targets,
    );
    let ev = mes.dispatch_to_station(db, caller.actor, &station_id, item.clone())?;

    Ok(MesOutcome {
        data: json!({
            "station_id": station_id.as_str(),
            "queue_item": item,
            "event_id": ev.id,
        }),
        notify_event: Some(json!({
            "kind": "mes.work_dispatched",
            "company": st.company.as_str(),
            "station_id": station_id.as_str(),
            "work_order_id": order.id.as_str(),
            "routing_step_seq": req.routing_step_seq,
            "actor": caller.actor.id,
        })),
    })
}
