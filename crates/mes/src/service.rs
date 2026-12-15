//! Tenant-scoped MES operation execution list and shop-floor labor/spindle clocking.

use bomcad_erp_core::{Actor, ErpError, Permission};
use bomcad_ledger::inventory_service::{
    LedgerCaller, LedgerServiceError, append_journal_entries_to_db, enforce_read, enforce_write,
    resolve_company_code,
};
use bomcad_ops::service::hydration::{
    ensure_wo_in_ops, hydrate_ops_engine, lookup_wo_scope_readonly, sync_wo_to_master,
};
use bomcad_ops::service::OpsServiceError;
use bomcad_ops::{WorkCenterId, WorkOrderId};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::{ClockAction, MesEngine, MesStation, StationId};

pub const PERMS_MES_CLOCK: &[Permission] = &[Permission::ReleaseProduction];

/// Verified tenant caller context for shop-floor MES operations.
#[derive(Clone, Copy)]
pub struct MesCaller<'a> {
    pub actor: &'a Actor,
    pub is_agent: bool,
}

impl<'a> MesCaller<'a> {
    fn as_ledger_caller(self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }
}

/// Successful MES service result paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct MesOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

/// Domain errors returned by MES service workflows.
#[derive(Debug, Error)]
pub enum MesServiceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<LedgerServiceError> for MesServiceError {
    fn from(err: LedgerServiceError) -> Self {
        match err {
            LedgerServiceError::Validation(m) => Self::Validation(m),
            LedgerServiceError::NotFound(m) => Self::NotFound(m),
            LedgerServiceError::Forbidden(m) => Self::Forbidden(m),
            LedgerServiceError::Conflict(m) => Self::Conflict(m),
            LedgerServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

impl From<OpsServiceError> for MesServiceError {
    fn from(err: OpsServiceError) -> Self {
        match err {
            OpsServiceError::Validation(m) => Self::Validation(m),
            OpsServiceError::NotFound(m) => Self::NotFound(m),
            OpsServiceError::Forbidden(m) => Self::Forbidden(m),
            OpsServiceError::Conflict(m) => Self::Conflict(m),
            OpsServiceError::Unprocessable { message, .. } => Self::Validation(message),
            OpsServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

pub type MesServiceResult<T> = Result<T, MesServiceError>;

#[derive(Debug, Default, Deserialize)]
pub struct ListMesExecutionsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MesClockRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub scrap_reason: Option<String>,
    #[serde(default)]
    pub station_name: Option<String>,
    #[serde(flatten)]
    pub clock: ClockAction,
}

fn clock_action_wo_and_seq(action: &ClockAction) -> (&WorkOrderId, u32, Option<&StationId>) {
    match action {
        ClockAction::StartSetup(i) => (&i.work_order_id, i.routing_step_seq, Some(&i.station_id)),
        ClockAction::CompleteSetup(i) => (&i.work_order_id, i.routing_step_seq, None),
        ClockAction::StartRun(i) => (&i.work_order_id, i.routing_step_seq, Some(&i.station_id)),
        ClockAction::StartUnattendedSpindle(i) => (&i.work_order_id, i.routing_step_seq, None),
        ClockAction::Pause(i) => (&i.work_order_id, i.routing_step_seq, None),
        ClockAction::Resume(i) => (&i.work_order_id, i.routing_step_seq, None),
        ClockAction::CompleteOperation(i) => (&i.work_order_id, i.routing_step_seq, None),
    }
}

pub fn list_executions(
    db: &TenantDb,
    caller: MesCaller<'_>,
    query: &ListMesExecutionsQuery,
) -> MesServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let wo_filter = query
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut mes = MesEngine::new("mes-read");
    mes.replay_from_store(db, Some(&company))?;

    let executions: Vec<Value> = mes
        .executions()
        .values()
        .filter(|ex| caller.actor.can_access_scope(&ex.company, Some(&ex.plant)))
        .filter(|ex| wo_filter.is_none_or(|wo| ex.work_order_id.as_str() == wo))
        .map(|ex| {
            let phase_str = format!("{:?}", ex.active_phase).to_ascii_lowercase();
            let unattended_mins =
                (Decimal::from(ex.unattended_elapsed_secs) / Decimal::from(60)).round_dp(2);
            json!({
                "execution_id": format!("{}:{}", ex.work_order_id.as_str(), ex.routing_step_seq),
                "work_order_id": ex.work_order_id.as_str(),
                "routing_step_seq": ex.routing_step_seq,
                "parent_serial": ex.parent_serial,
                "company": ex.company.as_str(),
                "plant": ex.plant.as_str(),
                "station_id": ex.station_id.as_str(),
                "operator_id": ex.operator_id,
                "phase": phase_str,
                "status": ex.status,
                "good_qty": ex.good_qty.to_string(),
                "scrap_qty": ex.scrap_qty.to_string(),
                "setup_minutes": ex.actual_setup_minutes.to_string(),
                "run_minutes": ex.actual_run_minutes.to_string(),
                "unattended_spindle_minutes": unattended_mins.to_string(),
                "labor_minutes": ex.actual_labor_minutes.to_string(),
                "machine_minutes": ex.actual_machine_minutes.to_string(),
                "started_at": ex.started_at,
                "completed_at": ex.completed_at,
                "efficiency_pct": ex.labor_efficiency_pct.map(|d| d.to_string()),
                "machine_efficiency_pct": ex.machine_efficiency_pct.map(|d| d.to_string()),
            })
        })
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "executions": executions,
    }))
}

pub fn record_clock(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: MesClockRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let (wo_id, op_seq, station_opt) = clock_action_wo_and_seq(&req.clock);
    let mut ops = hydrate_ops_engine(db, &company, "mes-clock")?;

    // Check scope before mutating EventStore during lazy work-order hydration.
    let (scope_co, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, wo_id)?;
    enforce_write(
        lcaller,
        &scope_co,
        scope_plant.as_ref(),
        Permission::ReleaseProduction,
    )?;

    if !matches!(&req.clock, ClockAction::Pause(_)) {
        ops.require_quality_release(wo_id)?;
    }
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, wo_id, Some(op_seq))?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::ReleaseProduction,
    )?;

    let mut mes = MesEngine::new("mes-clock");
    mes.replay_from_store(db, Some(&order.company))?;

    let routing_opt = ops.routing(&order.routing_id).cloned();
    if mes.work_order(&order.id).is_none() {
        mes.register_work_order(db, caller.actor, order.clone(), routing_opt.clone())?;
    }

    if let Some(st_id) = station_opt {
        if mes.station(st_id).is_none() {
            let wc_id = routing_opt
                .as_ref()
                .and_then(|r| r.operation(op_seq))
                .map(|o| o.work_center_id.clone())
                .unwrap_or_else(|| WorkCenterId::new(format!("WC-{}-SHOP", order.plant.as_str())));
            let station = MesStation::new(
                st_id.clone(),
                order.company.clone(),
                order.plant.clone(),
                wc_id,
                req.station_name
                    .clone()
                    .unwrap_or_else(|| format!("Station {}", st_id.as_str())),
                true,
            );
            mes.register_station(db, caller.actor, station)?;
        }
        if mes.station(st_id).is_some_and(|s| s.active_operator.is_none()) {
            mes.station_login(db, caller.actor, st_id, Utc::now())?;
        }
    }

    let response_data = match req.clock {
        ClockAction::StartSetup(input) => {
            let out = mes.start_setup(db, caller.actor, input)?;
            json!({
                "action": "start_setup",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::CompleteSetup(input) => {
            let out = mes.complete_setup(db, caller.actor, input)?;
            json!({
                "action": "complete_setup",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::StartRun(input) => {
            let out = mes.start_run(db, caller.actor, input)?;
            json!({
                "action": "start_run",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::StartUnattendedSpindle(input) => {
            let out = mes.start_unattended_spindle(db, caller.actor, input)?;
            json!({
                "action": "start_unattended_spindle",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::Pause(input) => {
            let out = mes.pause_operation(db, caller.actor, input)?;
            json!({
                "action": "pause",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::Resume(input) => {
            let out = mes.resume_operation(db, caller.actor, input)?;
            json!({
                "action": "resume",
                "execution": out.execution,
                "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
        ClockAction::CompleteOperation(input) => {
            let out = mes.complete_operation_with_wip_posting(
                db,
                &mut ops,
                caller.actor,
                input,
                req.scrap_reason,
            )?;
            append_journal_entries_to_db(
                db,
                &caller.actor.id,
                "mes-clock",
                Some(&out.work_order.plant),
                &out.journal_entries,
            )?;
            sync_wo_to_master(db, &ops, &out.work_order);
            json!({
                "action": "complete_operation",
                "execution": out.execution,
                "work_order": out.work_order,
                "journal_entries": out.journal_entries,
                "mes_event_ids": out.mes_events.iter().map(|e| e.id).collect::<Vec<_>>(),
                "ops_event_ids": out.ops_events.iter().map(|e| e.id).collect::<Vec<_>>(),
            })
        }
    };

    Ok(MesOutcome {
        data: response_data,
        notify_event: Some(json!({
            "kind": "mes.clock_recorded",
            "company": order.company.as_str(),
            "work_order_id": order.id.as_str(),
            "routing_step_seq": op_seq,
            "actor": caller.actor.id,
        })),
    })
}
