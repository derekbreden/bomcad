//! Shop-floor operation execution listing, labor/spindle clocking, breakdown bridge,
//! and QA-gated partial operation-to-operation transfers.

use bomcad_erp_core::{Permission, SerialNo, StagingEventStore};
use bomcad_ledger::inventory_service::{
    FlexDec, append_journal_entries_to_db, enforce_read, enforce_write, resolve_company_code,
};
use bomcad_maintenance::service::{MaintenanceCaller, ReportBreakdownRequest, report_breakdown};
use bomcad_ops::service::hydration::{
    commit_staged_with_wo_sync, ensure_wo_in_ops, hydrate_ops_engine, lookup_wo_scope_readonly,
    sync_wo_to_master,
};
use bomcad_ops::{OperationTransferInput, WorkCenterId, WorkOrderId};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{ClockAction, DowntimeCategory, MesEngine, MesStation, ScrapCategory, StationId};

use super::{MesCaller, MesOutcome, MesServiceResult};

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
    pub scrap_category: Option<ScrapCategory>,
    #[serde(default)]
    pub scrap_reason_code: Option<String>,
    #[serde(default)]
    pub station_name: Option<String>,
    #[serde(flatten)]
    pub clock: ClockAction,
}

#[derive(Debug, Deserialize)]
pub struct MesTransferRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_id: WorkOrderId,
    pub from_seq: u32,
    #[serde(default)]
    pub to_seq: Option<u32>,
    pub qty: FlexDec,
    #[serde(default)]
    pub parent_serial: Option<SerialNo>,
    #[serde(default)]
    pub transferred_at: Option<NaiveDate>,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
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
    let ops = hydrate_ops_engine(db, &company, "mes-read")?;

    let executions: Vec<Value> = mes
        .executions()
        .values()
        .filter(|ex| caller.actor.can_access_scope(&ex.company, Some(&ex.plant)))
        .filter(|ex| wo_filter.is_none_or(|wo| ex.work_order_id.as_str() == wo))
        .map(|ex| {
            let phase_str = format!("{:?}", ex.active_phase).to_ascii_lowercase();
            let unattended_mins =
                (Decimal::from(ex.unattended_elapsed_secs) / Decimal::from(60)).round_dp(2);
            let execution_id = match &ex.parent_serial {
                Some(sn) => format!(
                    "{}:{}:{}",
                    ex.work_order_id.as_str(),
                    ex.routing_step_seq,
                    sn.as_str()
                ),
                None => format!("{}:{}", ex.work_order_id.as_str(), ex.routing_step_seq),
            };
            let released_to_next = ops
                .work_order(&ex.work_order_id)
                .map(|wo| wo.released_to_next_qty_for_op(ex.routing_step_seq))
                .unwrap_or(Decimal::ZERO);
            json!({
                "execution_id": execution_id,
                "work_order_id": ex.work_order_id.as_str(),
                "routing_step_seq": ex.routing_step_seq,
                "parent_serial": ex.parent_serial,
                "company": ex.company.as_str(),
                "plant": ex.plant.as_str(),
                "station_id": ex.station_id.as_str(),
                "work_center_id": ex.work_center_id.as_str(),
                "operator_id": ex.operator_id,
                "phase": phase_str,
                "status": ex.status,
                "gate": ex.gate,
                "pauses": ex.pauses,
                "good_qty": ex.good_qty.to_string(),
                "scrap_qty": ex.scrap_qty.to_string(),
                "scrap_category": ex.scrap_category,
                "scrap_reason_code": ex.scrap_reason_code,
                "released_to_next_qty": released_to_next.normalize().to_string(),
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
            let report_bd =
                input.category == DowntimeCategory::EquipmentBreakdown && input.report_breakdown;
            let pause_reason = input.reason.clone();
            let pause_code = input.reason_code.clone();
            let pause_date = input.paused_at.date_naive();
            let out = mes.pause_operation(db, caller.actor, input)?;
            let breakdown = if report_bd {
                let bd_out = report_breakdown(
                    db,
                    MaintenanceCaller {
                        actor: caller.actor,
                        is_agent: caller.is_agent,
                    },
                    ReportBreakdownRequest {
                        company: Some(out.execution.company.as_str().to_string()),
                        plant: Some(out.execution.plant.as_str().to_string()),
                        order_id: None,
                        equipment_id: None,
                        work_center_id: out.execution.work_center_id.as_str().to_string(),
                        description: pause_reason,
                        failure_mode: pause_code,
                        reported_date: Some(pause_date),
                        estimated_repair_end: Some(pause_date),
                        estimated_downtime_minutes: None,
                        duration_hours: None,
                        waiting_for_parts: false,
                    },
                )?;
                Some(bd_out.data)
            } else {
                None
            };
            json!({
                "action": "pause",
                "execution": out.execution,
                "maintenance_breakdown": breakdown,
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
        ClockAction::CompleteOperation(mut input) => {
            if input.scrap_category.is_none() {
                input.scrap_category = req.scrap_category;
            }
            if input.scrap_reason_code.is_none() {
                input.scrap_reason_code = req.scrap_reason_code;
            }
            let staging = StagingEventStore::new(db);
            let out = mes.complete_operation_with_wip_posting(
                &staging,
                &mut ops,
                caller.actor,
                input,
                req.scrap_reason,
            )?;
            if !out.journal_entries.is_empty() && !out.work_order.ownership.suppress_local_gl() {
                append_journal_entries_to_db(
                    &staging,
                    &caller.actor.id,
                    "mes-clock",
                    Some(&out.work_order.plant),
                    &out.journal_entries,
                )?;
            }
            commit_staged_with_wo_sync(db, staging, &ops, &out.work_order, None)?;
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

/// Transfers confirmed good units from one routing step to the next after checking the live
/// MES QA gate for open NCR locks.
pub fn record_transfer(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: MesTransferRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let mut ops = hydrate_ops_engine(db, &company, "mes-transfer")?;

    let (scope_co, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &req.work_order_id)?;
    enforce_write(
        lcaller,
        &scope_co,
        scope_plant.as_ref(),
        Permission::ReleaseProduction,
    )?;

    let order = ensure_wo_in_ops(
        db,
        &mut ops,
        caller.actor,
        &company,
        &req.work_order_id,
        Some(req.from_seq),
    )?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::ReleaseProduction,
    )?;

    let mut mes = MesEngine::new("mes-transfer");
    mes.replay_from_store(db, Some(&order.company))?;
    let gate_open =
        mes.is_step_gate_open(&order.id, req.from_seq, req.parent_serial.as_ref());

    let qty = req.qty.parse("qty")?;
    let transferred_at = req
        .transferred_at
        .unwrap_or_else(|| Utc::now().date_naive());
    let out = ops.transfer_operation_qty(
        db,
        caller.actor,
        &order.id,
        OperationTransferInput {
            from_seq: req.from_seq,
            to_seq: req.to_seq,
            qty,
            transferred_at,
            gate_open,
            lot_id: req.lot_id,
            note: req.note,
        },
    )?;
    sync_wo_to_master(db, &ops, &out.order);

    let transfer = out.order.transfers.last().cloned();
    Ok(MesOutcome {
        data: json!({
            "work_order": out.order,
            "transfer": transfer,
            "released_to_next_qty": out.order.released_to_next_qty_for_op(req.from_seq).normalize().to_string(),
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        notify_event: Some(json!({
            "kind": "wo.operation_transferred",
            "company": order.company.as_str(),
            "work_order_id": order.id.as_str(),
            "from_seq": req.from_seq,
            "qty": qty.normalize().to_string(),
            "actor": caller.actor.id,
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CompleteOperationInput, StartRunInput};
    use bomcad_erp_core::{Actor, CompanyCode, EventFilter, EventStore};
    use bomcad_master::{
        CompanyRecord, MasterStore, RoutingRecord, WorkCenterRecord, WorkOrderRecord,
    };
    use chrono::TimeZone;
    use rust_decimal::Decimal;

    #[test]
    fn complete_operation_rolls_back_mes_and_ops_when_wip_journal_fails() {
        let dir = tempfile::tempdir().unwrap();
        let db = TenantDb::open(dir.path().join("mes_atomic.sqlite")).unwrap();
        let actor = Actor::system_admin("shop.lead");
        let company = CompanyCode::new("1000");
        let wo_id = WorkOrderId::new("WO-ATOMIC-1");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &serde_json::from_value::<CompanyRecord>(json!({
                    "company_code": "1000",
                    "legal_name": "Cedar Motion",
                    "business_profile": "cnc_job_shop",
                    "base_currency": "USD"
                }))?,
            )?;
            MasterStore::create(
                tx,
                &serde_json::from_value::<WorkCenterRecord>(json!({
                    "id": "WC-MILL",
                    "company": "1000",
                    "plant_id": "P1",
                    "code": "WC-MILL",
                    "name": "3-Axis Mill",
                    "daily_capacity_minutes": 480,
                    "shifts_per_day": 1,
                    "labor_rate_per_hr": "80",
                    "machine_overhead_rate_per_hr": "40"
                }))?,
            )?;
            MasterStore::create(
                tx,
                &serde_json::from_value::<RoutingRecord>(json!({
                    "id": "RT-MILL",
                    "company": "1000",
                    "plant_id": "P1",
                    "item_id": "BRACKET",
                    "revision": "A",
                    "ops": [{
                        "op_seq": 10,
                        "name": "CNC Mill",
                        "work_center_id": "WC-MILL",
                        "setup_minutes": "30",
                        "run_minutes_per_unit": "60"
                    }]
                }))?,
            )?;
            MasterStore::create(
                tx,
                &serde_json::from_value::<WorkOrderRecord>(json!({
                    "id": "WO-ATOMIC-1",
                    "company": "1000",
                    "plant_id": "P1",
                    "item_id": "BRACKET",
                    "revision": "A",
                    "routing_id": "RT-MILL",
                    "qty_ordered": "1",
                    "status": "released",
                    "start_date": "2026-04-01",
                    "due_date": "2026-04-30"
                }))?,
            )?;
            Ok(())
        })
        .unwrap();

        let caller = MesCaller {
            actor: &actor,
            is_agent: false,
        };
        let station_id = StationId::new("ST-MILL-1");
        let t0 = Utc.with_ymd_and_hms(2026, 4, 10, 8, 0, 0).unwrap();
        let t1 = Utc.with_ymd_and_hms(2026, 4, 10, 9, 0, 0).unwrap();
        record_clock(
            &db,
            caller,
            MesClockRequest {
                company: Some(company.as_str().to_string()),
                plant: Some("P1".into()),
                station_name: Some("Mill Station 1".into()),
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                clock: ClockAction::StartRun(StartRunInput {
                    work_order_id: wo_id.clone(),
                    routing_step_seq: 10,
                    station_id,
                    parent_serial: None,
                    started_at: t0,
                    machine_ratio: Some(Decimal::ONE),
                }),
            },
        )
        .unwrap();

        let seq_before = db.latest_seq().unwrap();

        // Inject a SQLite write failure specifically on the WIP journal insert.
        db.with_writer_tx(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER fail_wip_journal BEFORE INSERT ON events
                 WHEN NEW.event_type = 'journal.posted'
                 BEGIN
                     SELECT RAISE(ABORT, 'injected wip journal failure');
                 END;",
            )?;
            Ok(())
        })
        .unwrap();

        let err = record_clock(
            &db,
            caller,
            MesClockRequest {
                company: Some(company.as_str().to_string()),
                plant: Some("P1".into()),
                station_name: Some("Mill Station 1".into()),
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                clock: ClockAction::CompleteOperation(CompleteOperationInput {
                    work_order_id: wo_id,
                    routing_step_seq: 10,
                    parent_serial: None,
                    good_qty: Decimal::ONE,
                    scrap_qty: Decimal::ZERO,
                    actual_setup_minutes_override: None,
                    actual_machine_minutes_override: None,
                    scrap_category: None,
                    scrap_reason_code: None,
                    completed_at: t1,
                }),
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("injected wip journal failure"),
            "unexpected error: {err}"
        );

        // Zero partial events: MES completion, station release, and Ops confirmation all rolled back.
        assert_eq!(db.latest_seq().unwrap(), seq_before);
        let completed_events = db
            .query(&EventFilter {
                company: Some(company.clone()),
                event_type: Some("mes.operation_completed".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(completed_events.is_empty());
        let confirmed_events = db
            .query(&EventFilter {
                company: Some(company),
                event_type: Some("wo.operation_confirmed".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(confirmed_events.is_empty());
    }
}
