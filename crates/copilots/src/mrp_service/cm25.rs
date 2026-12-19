//! Finite-capacity CM25 scheduling board and per-order work-center dispatch.

use std::collections::BTreeMap;

use bomcad_erp_core::{EventEnvelope, EventStore, PartId, Permission, PlantId};
use bomcad_master::{
    MasterStore, PlannedOrderKind as MasterPlannedOrderKind, PlannedOrderRecord,
    PlannedOrderStatus, RoutingRecord, WorkCenterRecord, WorkOrderRecord, has_master_schema,
};
use bomcad_mrp::{
    ApsConfig, ApsSchedule, PeggingLink, PlannedOrder, PlannedOrderKind, PmBreakdownOutage,
    run_mrp_v2, schedule_finite_capacity,
};
use bomcad_ops::{OpsEngine, WorkCenterId, WorkOrderId};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mrp_hydration::{
    HydratedTenantMrp, hydrate_live_tenant_mrp, list_all_master_stored,
};
use crate::service::resolve_company_code;

use super::{
    MrpCaller, MrpError, MrpOutcome, MrpResult, enforce_tenant_read, enforce_tenant_write,
    parse_opt_date, parse_planning_date,
};

#[derive(Debug, Default, Deserialize)]
pub struct Cm25Query {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DispatchCm25Request {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub planned_order_id: Option<String>,
    pub work_center_id: String,
    #[serde(default)]
    pub op_seq: Option<u32>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

fn resolve_cm25_dispatch_dates(
    old_start: NaiveDate,
    old_due: NaiveDate,
    new_start_opt: Option<NaiveDate>,
    new_due_opt: Option<NaiveDate>,
) -> MrpResult<(NaiveDate, NaiveDate)> {
    let span = (old_due - old_start).num_days().max(0);
    let final_start = new_start_opt.unwrap_or_else(|| {
        new_due_opt
            .map(|d| d - Duration::days(span))
            .unwrap_or(old_start)
    });
    let final_due = new_due_opt.unwrap_or_else(|| {
        if final_start > old_due {
            final_start + Duration::days(span)
        } else {
            old_due
        }
    });
    if final_start > final_due {
        return Err(MrpError::Validation(format!(
            "start_date ({final_start}) cannot be after due_date ({final_due})"
        )));
    }
    Ok((final_start, final_due))
}

#[allow(clippy::too_many_arguments)]
fn apply_cm25_order_override(
    cfg: &ApsConfig,
    cfg_adj: &mut ApsConfig,
    wc_plant_lookup: &BTreeMap<&str, &PlantId>,
    overrides_by_order: &BTreeMap<&str, Vec<(u32, &WorkCenterId)>>,
    synthetic_to_real: &mut BTreeMap<PartId, PartId>,
    order_id: &str,
    plant: &PlantId,
    part_id: &mut PartId,
) {
    let Some(op_overrides) = overrides_by_order.get(order_id) else {
        return;
    };
    let base_rt = cfg
        .plant_routings
        .get(&(plant.clone(), part_id.clone()))
        .and_then(|v| v.first())
        .or_else(|| cfg.routings.get(part_id));
    let Some(base_rt) = base_rt else {
        return;
    };
    let mut custom_rt = base_rt.clone();
    let mut applied_any = false;
    for &(op_seq, target_wc) in op_overrides {
        if wc_plant_lookup.get(target_wc.as_str()) != Some(&plant) {
            continue;
        }
        if let Some(op) = custom_rt.operations.iter_mut().find(|o| o.seq == op_seq) {
            op.work_center_id = target_wc.clone();
            applied_any = true;
        } else if let Some(first_op) = custom_rt.operations.first_mut() {
            first_op.work_center_id = target_wc.clone();
            applied_any = true;
        }
    }
    if !applied_any {
        return;
    }
    let orig_part = part_id.clone();
    let synth_part = PartId::new(format!("{}::__cm25_ov__{}", orig_part.as_str(), order_id));
    custom_rt.part_id = synth_part.clone();
    cfg_adj
        .plant_routings
        .insert((plant.clone(), synth_part.clone()), vec![custom_rt.clone()]);
    cfg_adj.routings.insert(synth_part.clone(), custom_rt);
    if let Some(&arrival) = cfg.component_arrival_overrides.get(orig_part.as_str()) {
        cfg_adj
            .component_arrival_overrides
            .insert(synth_part.as_str().to_string(), arrival);
    }
    synthetic_to_real.insert(synth_part.clone(), orig_part);
    *part_id = synth_part;
}

fn schedule_finite_capacity_with_overrides(
    planning_date: NaiveDate,
    cfg: &ApsConfig,
    planned_orders: &[PlannedOrder],
    pegging_links: &[PeggingLink],
    overrides: &BTreeMap<(String, u32), WorkCenterId>,
) -> MrpResult<ApsSchedule> {
    if overrides.is_empty() {
        return Ok(schedule_finite_capacity(
            planning_date,
            cfg,
            planned_orders,
            pegging_links,
        )?);
    }

    let mut overrides_by_order: BTreeMap<&str, Vec<(u32, &WorkCenterId)>> = BTreeMap::new();
    for ((order_id, op_seq), wc_id) in overrides {
        overrides_by_order
            .entry(order_id.as_str())
            .or_default()
            .push((*op_seq, wc_id));
    }

    let wc_plant_lookup: BTreeMap<&str, &PlantId> = cfg
        .work_centers
        .iter()
        .map(|wc| (wc.id.as_str(), &wc.plant))
        .collect();

    let mut cfg_adj = cfg.clone();
    let mut plos_adj = planned_orders.to_vec();
    let mut synthetic_to_real: BTreeMap<PartId, PartId> = BTreeMap::new();

    for idx in 0..cfg_adj.open_work_orders.len() {
        let order_id = cfg_adj.open_work_orders[idx].id.as_str().to_string();
        let plant = cfg_adj.open_work_orders[idx].plant.clone();
        let mut part = cfg_adj.open_work_orders[idx].part_id.clone();
        apply_cm25_order_override(
            cfg,
            &mut cfg_adj,
            &wc_plant_lookup,
            &overrides_by_order,
            &mut synthetic_to_real,
            &order_id,
            &plant,
            &mut part,
        );
        cfg_adj.open_work_orders[idx].part_id = part;
    }
    for plo in &mut plos_adj {
        let order_id = plo.id.clone();
        let plant = plo.plant.clone();
        apply_cm25_order_override(
            cfg,
            &mut cfg_adj,
            &wc_plant_lookup,
            &overrides_by_order,
            &mut synthetic_to_real,
            &order_id,
            &plant,
            &mut plo.part_id,
        );
    }

    let mut sched =
        schedule_finite_capacity(planning_date, &cfg_adj, &plos_adj, pegging_links)?;

    if !synthetic_to_real.is_empty() {
        for op in &mut sched.operations {
            if let Some(real) = synthetic_to_real.get(&op.part_id) {
                op.part_id = real.clone();
            }
        }
        for ctp in sched.order_ctps.values_mut() {
            if let Some(real) = synthetic_to_real.get(&ctp.part_id) {
                ctp.part_id = real.clone();
            }
            if let Some(ref block_part) = ctp.blocking_component
                && let Some(real) = synthetic_to_real.get(block_part)
            {
                ctp.blocking_component = Some(real.clone());
            }
        }
        for mwc in &mut sched.material_wait_constraints {
            if let Some(real) = synthetic_to_real.get(&mwc.blocking_part_id) {
                mwc.blocking_part_id = real.clone();
            }
        }
        for exc in &mut sched.exceptions {
            for (synth, real) in &synthetic_to_real {
                if exc.message.contains(synth.as_str()) {
                    exc.message = exc.message.replace(synth.as_str(), real.as_str());
                }
            }
        }
    }

    Ok(sched)
}

fn build_cm25_response(
    hydrated: &HydratedTenantMrp,
    planning_date: NaiveDate,
    plant_filter: Option<&PlantId>,
) -> MrpResult<Value> {
    let mrp_out = run_mrp_v2(&hydrated.mrp_input)?;
    let aps_opt = match &hydrated.aps_config {
        Some(cfg) => Some(schedule_finite_capacity_with_overrides(
            planning_date,
            cfg,
            &mrp_out.planned_orders,
            &mrp_out.pegging_links,
            &hydrated.cm25_wc_overrides,
        )?),
        None => None,
    };

    let wc_plant_map: BTreeMap<&str, &PlantId> = hydrated
        .master_wcs
        .iter()
        .map(|w| (w.id.as_str(), &w.plant_id))
        .collect();

    let mut work_centers_json: Vec<Value> = Vec::new();
    let mut bottlenecks: Vec<(Decimal, Value)> = Vec::new();

    for wc in &hydrated.master_wcs {
        if let Some(pf) = plant_filter
            && &wc.plant_id != pf
        {
            continue;
        }
        let ext = hydrated
            .aps_config
            .as_ref()
            .and_then(|c| c.wc_extensions.get(&wc.id))
            .cloned()
            .unwrap_or_default();
        let effective_cap = ext.effective_daily_capacity_minutes(wc.daily_capacity_minutes.max(1));
        let load = aps_opt
            .as_ref()
            .and_then(|s| s.work_center_loads.get(&WorkCenterId::new(&wc.id)));

        let peak_finite = load.map(|l| l.peak_finite_load_pct).unwrap_or(Decimal::ZERO);
        let peak_unconstrained = load
            .map(|l| l.peak_unconstrained_load_pct)
            .unwrap_or(Decimal::ZERO);
        let avg_finite = load
            .map(|l| l.avg_finite_utilization_pct)
            .unwrap_or(Decimal::ZERO);
        let overloaded_days = load.map(|l| l.overloaded_days).unwrap_or(0);
        let daily_buckets = load.map(|l| &l.daily_buckets);

        work_centers_json.push(json!({
            "id": wc.id,
            "work_center_id": wc.id,
            "code": wc.code,
            "name": wc.name,
            "plant_id": wc.plant_id,
            "daily_capacity_minutes": wc.daily_capacity_minutes,
            "machine_count": ext.machine_count,
            "shifts_per_day": ext.shifts_per_day,
            "effective_daily_capacity_minutes": effective_cap,
            "alternate_wc_id": ext.alternate_wc_id,
            "labor_rate_per_hr": wc.labor_rate_per_hr.to_string(),
            "setup_rate_per_hr": ext.setup_rate_per_hr.map(|d| d.to_string()),
            "machine_overhead_rate_per_hr": wc.machine_overhead_rate_per_hr.to_string(),
            "peak_finite_load_pct": peak_finite.to_string(),
            "peak_unconstrained_load_pct": peak_unconstrained.to_string(),
            "avg_finite_utilization_pct": avg_finite.to_string(),
            "overloaded_days": overloaded_days,
            "daily_buckets": daily_buckets.cloned().unwrap_or_default(),
        }));

        if overloaded_days > 0 || peak_unconstrained > Decimal::from(100) {
            bottlenecks.push((
                peak_unconstrained,
                json!({
                    "work_center_id": wc.id,
                    "name": wc.name,
                    "plant_id": wc.plant_id,
                    "alternate_wc_id": ext.alternate_wc_id,
                    "overloaded_days": overloaded_days,
                    "peak_finite_load_pct": peak_finite.to_string(),
                    "peak_unconstrained_load_pct": peak_unconstrained.to_string(),
                }),
            ));
        }
    }
    bottlenecks.sort_by_key(|b| std::cmp::Reverse(b.0));
    let bottleneck_work_centers: Vec<Value> = bottlenecks.into_iter().map(|(_, v)| v).collect();

    let priority_rank = |priority: &str, is_rush: bool| -> u8 {
        ApsConfig::priority_rank_from_label(priority, is_rush)
    };
    let scheduled_operations: Vec<Value> = aps_opt
        .as_ref()
        .map(|sched| {
            let mut ops_filtered: Vec<_> = sched
                .operations
                .iter()
                .filter(|op| match plant_filter {
                    Some(pf) => wc_plant_map
                        .get(op.work_center_id.as_str())
                        .is_none_or(|p| *p == pf),
                    None => true,
                })
                .map(|op| {
                    let (priority, is_rush) = hydrated
                        .wo_priority_by_id
                        .get(&op.order_id)
                        .cloned()
                        .unwrap_or_else(|| ("normal".to_string(), false));
                    (op, priority, is_rush)
                })
                .collect();
            ops_filtered.sort_by(|(a_op, a_prio, a_rush), (b_op, b_prio, b_rush)| {
                a_op.work_center_id
                    .as_str()
                    .cmp(b_op.work_center_id.as_str())
                    .then_with(|| b_rush.cmp(a_rush))
                    .then_with(|| {
                        priority_rank(a_prio, *a_rush).cmp(&priority_rank(b_prio, *b_rush))
                    })
                    .then_with(|| a_op.start_date.cmp(&b_op.start_date))
                    .then_with(|| a_op.seq.cmp(&b_op.seq))
                    .then_with(|| a_op.order_id.cmp(&b_op.order_id))
            });
            ops_filtered
                .into_iter()
                .map(|(op, priority, is_rush)| {
                    let ctp = sched.order_ctps.get(&op.order_id);
                    let plant = wc_plant_map.get(op.work_center_id.as_str()).copied();
                    json!({
                        "order_id": op.order_id,
                        "is_firm_work_order": op.is_firm_work_order,
                        "part_id": op.part_id,
                        "plant_id": plant,
                        "seq": op.seq,
                        "op_seq": op.seq,
                        "work_center_id": op.work_center_id,
                        "start_date": op.start_date,
                        "end_date": op.end_date,
                        "active_minutes": op.active_minutes.to_string(),
                        "daily_allocations": op.daily_allocations,
                        "priority": priority,
                        "priority_rank": priority_rank(&priority, is_rush),
                        "is_rush": is_rush,
                        "on_time": ctp.map(|c| c.on_time),
                        "delay_days": ctp.map(|c| c.delay_days),
                        "ctp_date": ctp.map(|c| c.ctp_date),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let pm_outages: Vec<&PmBreakdownOutage> = hydrated
        .pm_outages
        .iter()
        .filter(|o| match (plant_filter, &o.plant) {
            (Some(pf), Some(op)) => op == pf,
            _ => true,
        })
        .collect();

    Ok(json!({
        "company": hydrated.company.as_str(),
        "plant_filter": plant_filter,
        "planning_date": planning_date,
        "work_centers": work_centers_json,
        "scheduled_operations": scheduled_operations,
        "pm_outages": pm_outages,
        "bottleneck_work_centers": bottleneck_work_centers,
        "order_ctps": aps_opt.as_ref().map(|s| &s.order_ctps),
        "exceptions": aps_opt.as_ref().map(|s| &s.exceptions).cloned().unwrap_or_default(),
        "material_wait_constraints": aps_opt
            .as_ref()
            .map(|s| &s.material_wait_constraints)
            .cloned()
            .unwrap_or_default(),
    }))
}

pub fn get_cm25(db: &TenantDb, caller: &MrpCaller, query: &Cm25Query) -> MrpResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    if let Some(ref pl) = plant_filter
        && !caller.actor.can_access_scope(&company, Some(pl))
    {
        return Err(MrpError::Forbidden(format!(
            "plant '{}' is outside caller scope",
            pl.as_str()
        )));
    }

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(
        db,
        &company,
        plant_filter.as_ref().map(PlantId::as_str),
        planning_date,
        None,
    )?;

    build_cm25_response(&hydrated, planning_date, plant_filter.as_ref())
}

pub fn dispatch_cm25(
    db: &TenantDb,
    caller: &MrpCaller,
    req: DispatchCm25Request,
) -> MrpResult<MrpOutcome> {
    if caller.is_agent || !caller.actor.has_permission(Permission::ReleaseProduction) {
        return Err(MrpError::Forbidden(
            "Dispatching CM25 operations requires human ReleaseProduction permission".into(),
        ));
    }
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let target_wc_id = req.work_center_id.trim();
    if target_wc_id.is_empty() {
        return Err(MrpError::Validation(
            "work_center_id must not be empty".into(),
        ));
    }
    let target_wc = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            MasterStore::get::<WorkCenterRecord>(conn, target_wc_id)
        })?
        .ok_or_else(|| MrpError::NotFound(format!("work center '{target_wc_id}' not found")))?
        .data;
    if target_wc.company != company {
        return Err(MrpError::NotFound(format!(
            "work center '{target_wc_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    enforce_tenant_write(
        caller,
        &company,
        Some(&target_wc.plant_id),
        Permission::ReleaseProduction,
    )?;

    let wo_id_opt = req
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let plo_id_opt = req
        .planned_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if wo_id_opt.is_none() && plo_id_opt.is_none() {
        return Err(MrpError::Validation(
            "CM25 dispatch requires either work_order_id or planned_order_id".into(),
        ));
    }

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let new_start_opt = parse_opt_date(req.start_date.as_deref(), "start_date")?;
    let new_due_opt = parse_opt_date(req.due_date.as_deref(), "due_date")?;
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("CM25 finite-capacity dispatch")
        .to_string();

    let (dispatched_order_id, order_kind, part_id, plant_id, final_start, final_due) =
        if let Some(ref wo_id) = wo_id_opt {
            let mut ops = OpsEngine::new("cm25-dispatch");
            ops.replay_orders_from_store(db, Some(&company))?;
            let wo_key = WorkOrderId::new(wo_id);
            let event_wo = ops.work_order(&wo_key).cloned();
            let master_wo = db.with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                MasterStore::get::<WorkOrderRecord>(conn, wo_id)
            })?;
            if event_wo.is_none() && master_wo.is_none() {
                return Err(MrpError::NotFound(format!("work order '{wo_id}' not found")));
            }
            let (pid, pl, old_start, old_due) = match (&event_wo, &master_wo) {
                (Some(w), _) => (
                    w.part_id.clone(),
                    w.plant.clone(),
                    w.planned_start,
                    w.planned_due,
                ),
                (None, Some(m)) => (
                    m.data.item_id.clone(),
                    m.data.plant_id.clone(),
                    m.data.start_date,
                    m.data.due_date,
                ),
                (None, None) => unreachable!(),
            };
            if target_wc.plant_id != pl {
                return Err(MrpError::Validation(format!(
                    "Work center '{}' belongs to plant '{}', not order plant '{}'",
                    target_wc_id,
                    target_wc.plant_id.as_str(),
                    pl.as_str()
                )));
            }
            enforce_tenant_write(caller, &company, Some(&pl), Permission::ReleaseProduction)?;
            let (final_start, final_due) =
                resolve_cm25_dispatch_dates(old_start, old_due, new_start_opt, new_due_opt)?;
            if final_start != old_start || final_due != old_due {
                if event_wo.is_some() {
                    ops.reschedule_work_order(
                        db,
                        &caller.actor,
                        &wo_key,
                        final_start,
                        final_due,
                        &reason,
                    )?;
                }
                if let Some(stored) = master_wo {
                    let mut updated = stored.data;
                    updated.start_date = final_start;
                    updated.due_date = final_due;
                    db.with_writer_tx(|tx| {
                        MasterStore::update(tx, &updated, stored.version)?;
                        Ok(())
                    })?;
                }
            }
            (wo_id.clone(), "work_order", pid, pl, final_start, final_due)
        } else {
            let plo_id = plo_id_opt.as_ref().expect("checked non-empty");
            let existing_plo = db.with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                MasterStore::get::<PlannedOrderRecord>(conn, plo_id)
            })?;
            let (pid, pl, kind, qty, old_start, old_due, seg, src_plant) =
                if let Some(ref stored) = existing_plo {
                    (
                        stored.data.part_id.clone(),
                        stored.data.plant_id.clone(),
                        stored.data.kind,
                        stored.data.qty,
                        stored.data.start_date,
                        stored.data.due_date,
                        stored.data.segment.clone(),
                        stored.data.source_plant.clone(),
                    )
                } else {
                    let hydrated =
                        hydrate_live_tenant_mrp(db, &company, None, planning_date, None)?;
                    let live = run_mrp_v2(&hydrated.mrp_input)?;
                    let plo = live
                        .planned_orders
                        .iter()
                        .find(|p| &p.id == plo_id)
                        .ok_or_else(|| {
                            MrpError::NotFound(format!("planned order '{plo_id}' not found"))
                        })?;
                    let mk = match plo.kind {
                        PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
                        PlannedOrderKind::Buy => MasterPlannedOrderKind::Buy,
                        PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
                    };
                    let sp = match &plo.kind {
                        PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
                        _ => None,
                    };
                    (
                        plo.part_id.clone(),
                        plo.plant.clone(),
                        mk,
                        plo.qty,
                        plo.start_date,
                        plo.due_date,
                        live.order_segments.get(&plo.id).map(|s| s.to_string()),
                        sp,
                    )
                };
            if target_wc.plant_id != pl {
                return Err(MrpError::Validation(format!(
                    "Work center '{}' belongs to plant '{}', not order plant '{}'",
                    target_wc_id,
                    target_wc.plant_id.as_str(),
                    pl.as_str()
                )));
            }
            enforce_tenant_write(caller, &company, Some(&pl), Permission::ReleaseProduction)?;
            let (final_start, final_due) =
                resolve_cm25_dispatch_dates(old_start, old_due, new_start_opt, new_due_opt)?;
            let firmed_rec = PlannedOrderRecord {
                id: plo_id.clone(),
                company: company.clone(),
                plant_id: pl.clone(),
                part_id: pid.clone(),
                segment: seg,
                kind,
                qty,
                start_date: final_start,
                due_date: final_due,
                firmed: true,
                root_pegging_ref: None,
                source_plant: src_plant,
                status: PlannedOrderStatus::Firmed,
                converted_ref: None,
            };
            db.with_writer_tx(|tx| {
                if let Some(stored) = existing_plo {
                    MasterStore::update(tx, &firmed_rec, stored.version)?;
                } else {
                    MasterStore::create(tx, &firmed_rec)?;
                }
                Ok(())
            })?;
            (
                plo_id.clone(),
                "planned_order",
                pid,
                pl,
                final_start,
                final_due,
            )
        };

    let all_routings = list_all_master_stored::<RoutingRecord>(db, &company)?;
    let target_routing = all_routings
        .iter()
        .find(|r| r.data.item_id == part_id && r.data.plant_id == plant_id)
        .or_else(|| all_routings.iter().find(|r| r.data.item_id == part_id));

    let dispatched_op_seq = if let Some(stored_rt) = target_routing {
        match req.op_seq {
            Some(seq) => stored_rt
                .data
                .ops
                .iter()
                .find(|o| o.op_seq == seq)
                .map(|o| o.op_seq)
                .or_else(|| stored_rt.data.ops.first().map(|o| o.op_seq))
                .unwrap_or(seq),
            None => stored_rt.data.ops.first().map(|o| o.op_seq).unwrap_or(10),
        }
    } else {
        req.op_seq.unwrap_or(10)
    };

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant_id.clone()),
        &caller.actor.id,
        "cm25-dispatch",
        "cm25",
        &dispatched_order_id,
        "aps.work_center_override",
        json!({
            "order_id": dispatched_order_id,
            "order_kind": order_kind,
            "part_id": part_id,
            "plant_id": plant_id,
            "work_center_id": target_wc_id,
            "op_seq": dispatched_op_seq,
            "start_date": final_start,
            "due_date": final_due,
            "reason": reason,
        }),
    );
    let appended = db.append(&[ev])?;
    let event_id = appended.first().map(|e| e.id.to_string());

    let refreshed = hydrate_live_tenant_mrp(
        db,
        &company,
        Some(plant_id.as_str()),
        planning_date,
        None,
    )?;
    let schedule = build_cm25_response(&refreshed, planning_date, Some(&plant_id))?;

    Ok(MrpOutcome {
        data: json!({
            "dispatched": true,
            "order_id": dispatched_order_id,
            "order_kind": order_kind,
            "part_id": part_id,
            "plant_id": plant_id,
            "work_center_id": target_wc_id,
            "op_seq": dispatched_op_seq,
            "start_date": final_start,
            "due_date": final_due,
            "event_id": event_id,
            "schedule": schedule,
        }),
        events: vec![json!({
            "kind": "cm25.operation_dispatched",
            "company": company.as_str(),
            "order_id": dispatched_order_id,
            "work_center_id": target_wc_id,
            "op_seq": dispatched_op_seq,
            "actor": caller.actor.id,
        })],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Actor, CompanyCode, Currency, EventFilter, Revision};
    use bomcad_master::{
        BusinessProfile, CompanyRecord, PlantRecord, PostalAddress, WorkOrderStatus,
    };

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    #[test]
    fn dispatch_cm25_rejects_start_after_due_for_planned_and_work_orders() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let plant = PlantId::new("P100");
        let caller = MrpCaller {
            actor: Actor::system_admin("planner-1"),
            is_agent: false,
        };

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "CM25 Test Co".into(),
                    business_profile: BusinessProfile::EnterpriseMfg,
                    base_currency: Currency::USD,
                    fiscal_year_start_month: 1,
                    tax_id: String::new(),
                    street: String::new(),
                    city: String::new(),
                    state: String::new(),
                    postal_code: String::new(),
                    country_iso2: "US".into(),
                    phone: None,
                    email: None,
                    website: None,
                    remit_to_note: None,
                    logo_base64: None,
                    show_barcode: false,
                    multi_entity_group_id: None,
                },
            )?;
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: plant.clone(),
                    company: co.clone(),
                    name: "Milwaukee".into(),
                    address: PostalAddress::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            MasterStore::create(
                tx,
                &WorkCenterRecord {
                    id: "WC-ASM-01".into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    code: "WC-ASM-01".into(),
                    name: "Assembly Bench".into(),
                    daily_capacity_minutes: 480,
                    shifts_per_day: 1,
                    machine_count: 1,
                    labor_rate_per_hr: Decimal::from(60),
                    setup_rate_per_hr: None,
                    machine_overhead_rate_per_hr: Decimal::from(40),
                    alternate_wc_id: None,
                    equipment_ids: Vec::new(),
                },
            )?;
            MasterStore::create(
                tx,
                &PlannedOrderRecord {
                    id: "PLO-CM25-01".into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    part_id: PartId::new("VALVE-01"),
                    segment: None,
                    kind: MasterPlannedOrderKind::Make,
                    qty: Decimal::from(10),
                    start_date: d(2026, 6, 10),
                    due_date: d(2026, 6, 15),
                    firmed: true,
                    root_pegging_ref: None,
                    source_plant: None,
                    status: PlannedOrderStatus::Firmed,
                    converted_ref: None,
                },
            )?;
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: "WO-CM25-01".into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    item_id: PartId::new("VALVE-01"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(10),
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date: d(2026, 6, 10),
                    due_date: d(2026, 6, 15),
                    status: WorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".into(),
                    is_rush: false,
                    ownership: bomcad_master::ExecutionOwnership::Native,
                    components: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed CM25 fixture");

        let plo_err = dispatch_cm25(
            &db,
            &caller,
            DispatchCm25Request {
                company: Some("US01".into()),
                work_order_id: None,
                planned_order_id: Some("PLO-CM25-01".into()),
                work_center_id: "WC-ASM-01".into(),
                op_seq: Some(10),
                start_date: Some("2026-06-20".into()),
                due_date: Some("2026-06-15".into()),
                planning_date: Some("2026-06-01".into()),
                reason: Some("Invalid inverted range".into()),
            },
        )
        .expect_err("start_date > due_date on planned order should be rejected");
        assert!(
            matches!(plo_err, MrpError::Validation(_)),
            "expected Validation error for planned order, got {plo_err:?}"
        );

        let wo_err = dispatch_cm25(
            &db,
            &caller,
            DispatchCm25Request {
                company: Some("US01".into()),
                work_order_id: Some("WO-CM25-01".into()),
                planned_order_id: None,
                work_center_id: "WC-ASM-01".into(),
                op_seq: Some(10),
                start_date: Some("2026-06-20".into()),
                due_date: Some("2026-06-15".into()),
                planning_date: Some("2026-06-01".into()),
                reason: Some("Invalid inverted range".into()),
            },
        )
        .expect_err("start_date > due_date on work order should be rejected");
        assert!(
            matches!(wo_err, MrpError::Validation(_)),
            "expected Validation error for work order, got {wo_err:?}"
        );

        let stored_plo = db
            .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, "PLO-CM25-01"))
            .expect("read PLO")
            .expect("PLO exists")
            .data;
        assert_eq!(stored_plo.start_date, d(2026, 6, 10));
        assert_eq!(stored_plo.due_date, d(2026, 6, 15));

        let stored_wo = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-CM25-01"))
            .expect("read WO")
            .expect("WO exists")
            .data;
        assert_eq!(stored_wo.start_date, d(2026, 6, 10));
        assert_eq!(stored_wo.due_date, d(2026, 6, 15));

        let events = db.query(&EventFilter::default()).expect("query events");
        assert!(
            events.is_empty(),
            "rejected CM25 dispatches should not append override events: {events:?}"
        );
    }
}
