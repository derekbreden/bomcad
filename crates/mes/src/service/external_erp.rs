//! External-ERP ("beside SAP" / NavWork) order ingestion, deterministic transactional outbox
//! queries, and delivery acknowledgment / negative-acknowledgment endpoints.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    BusinessCalendar, EventEnvelope, EventStore, PartId, Permission, PlantId, Qty, Revision,
    StorageLocation, Unit,
};
use bomcad_ledger::inventory_service::{
    FlexDec, company_currency, default_plant_for_company, enforce_read, enforce_write,
    list_all_master, resolve_company_code,
};
use bomcad_master::{
    ExecutionOwnership, MasterStore, RoutingOpRecord, RoutingRecord, WorkOrderComponentRecord,
    WorkOrderRecord,
};
use bomcad_ops::service::hydration::{
    ensure_wo_in_ops_with_release, hydrate_ops_engine, map_ops_wo_status_to_master,
    resolve_real_routing_for_wo,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, Routing, RoutingId, RoutingOperation, WorkCenter,
    WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::MesEngine;
use crate::external_erp::{
    OutboxAckPayload, OutboxDeliveryStatus, project_external_outbox,
};

use super::{MesCaller, MesOutcome, MesServiceError, MesServiceResult};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExternalRoutingOpInput {
    pub seq: u32,
    pub name: String,
    pub work_center_id: String,
    #[serde(default)]
    pub setup_minutes: Option<FlexDec>,
    #[serde(default)]
    pub run_minutes_per_unit: Option<FlexDec>,
    #[serde(default)]
    pub min_send_ahead: Option<FlexDec>,
    #[serde(default)]
    pub auto_release_on_confirm: bool,
    #[serde(default)]
    pub inspection_plan_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExternalComponentInput {
    pub part_id: PartId,
    #[serde(default)]
    pub description: Option<String>,
    pub qty_required: FlexDec,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub unit_standard_cost: Option<FlexDec>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertExternalOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    pub system: String,
    pub external_order_id: String,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default = "default_true")]
    pub suppress_local_gl: bool,
    pub item_id: PartId,
    #[serde(default)]
    pub revision: Option<Revision>,
    pub qty_ordered: FlexDec,
    #[serde(default)]
    pub start_date: Option<NaiveDate>,
    #[serde(default)]
    pub due_date: Option<NaiveDate>,
    #[serde(default)]
    pub routing_id: Option<String>,
    #[serde(default)]
    pub operations: Vec<ExternalRoutingOpInput>,
    #[serde(default)]
    pub components: Vec<ExternalComponentInput>,
    #[serde(default = "default_true")]
    pub auto_release: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListExternalOutboxQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AckOutboxRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default = "default_true")]
    pub ack: bool,
    #[serde(default)]
    pub error: Option<String>,
}

fn sanitize_id_part(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_uppercase()
            } else {
                '-'
            }
        })
        .collect()
}

pub fn upsert_external_order(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: UpsertExternalOrderRequest,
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

    let system = req.system.trim().to_string();
    let ext_id = req.external_order_id.trim().to_string();
    if system.is_empty() || ext_id.is_empty() {
        return Err(MesServiceError::Validation(
            "Both system and external_order_id are required.".into(),
        ));
    }
    let qty_ordered = req.qty_ordered.parse("qty_ordered")?;
    if qty_ordered <= Decimal::ZERO {
        return Err(MesServiceError::Validation(
            "qty_ordered must be positive.".into(),
        ));
    }

    let existing_wos = list_all_master::<WorkOrderRecord>(db, &company)?;
    let existing = existing_wos.into_iter().find(|wo| {
        matches!(
            &wo.ownership,
            ExecutionOwnership::ExternalErp {
                system: s,
                external_order_id: eid,
                ..
            } if s.eq_ignore_ascii_case(&system) && eid == &ext_id
        ) || req
            .work_order_id
            .as_deref()
            .is_some_and(|explicit| wo.id == explicit.trim())
    });

    if let Some(rec) = existing {
        let mut ops = hydrate_ops_engine(db, &company, "mes-ext-order")?;
        let wo_id = WorkOrderId::new(&rec.id);
        let order = ensure_wo_in_ops_with_release(
            db,
            &mut ops,
            caller.actor,
            &company,
            &wo_id,
            None,
            req.auto_release,
        )?;
        let mut mes = MesEngine::new("mes-ext-order");
        mes.replay_from_store(db, Some(&company))?;
        if mes.work_order(&order.id).is_none() {
            let rtg = ops.routing(&order.routing_id).cloned();
            mes.register_work_order(db, caller.actor, order.clone(), rtg)?;
        }
        return Ok(MesOutcome {
            data: json!({
                "idempotent_replay": true,
                "work_order": rec,
                "ops_work_order": order,
            }),
            notify_event: None,
        });
    }

    let wo_id_str = req
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("EXT-{}-{}", sanitize_id_part(&system), sanitize_id_part(&ext_id)));
    let wo_id = WorkOrderId::new(&wo_id_str);
    let revision = req.revision.unwrap_or_else(|| Revision::new("A"));
    let today = Utc::now().date_naive();
    let start_date = req.start_date.unwrap_or(today);
    let due_date = req
        .due_date
        .unwrap_or(start_date + chrono::Duration::days(7));
    if due_date < start_date {
        return Err(MesServiceError::Validation(
            "due_date cannot precede start_date.".into(),
        ));
    }

    let currency = company_currency(db, &company)?;
    let mut ops = hydrate_ops_engine(db, &company, "mes-ext-order")?;

    let routing_id = if !req.operations.is_empty() {
        let rid_str = req
            .routing_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("RTG-{wo_id_str}"));
        let calendar = BusinessCalendar::standard_mon_fri("STD");
        let mut master_ops = Vec::with_capacity(req.operations.len());
        let mut ops_steps = Vec::with_capacity(req.operations.len());
        for step in &req.operations {
            let setup = match &step.setup_minutes {
                Some(v) => v.parse("setup_minutes")?,
                None => Decimal::ZERO,
            };
            let run = match &step.run_minutes_per_unit {
                Some(v) => v.parse("run_minutes_per_unit")?,
                None => Decimal::from(5),
            };
            let send_ahead = match &step.min_send_ahead {
                Some(v) => Some(v.parse("min_send_ahead")?),
                None => None,
            };
            let wc_id = WorkCenterId::new(step.work_center_id.trim());
            if ops.work_center(&wc_id).is_none() {
                ops.register_work_center(WorkCenter {
                    id: wc_id.clone(),
                    plant: plant.clone(),
                    name: step.work_center_id.clone(),
                    kind: WorkCenterKind::Cnc,
                    daily_capacity_minutes: 480,
                    labor_rate_per_hr: Decimal::from(65),
                    machine_rate_per_hr: Decimal::from(45),
                    currency,
                    cost_center: None,
                    calendar: calendar.clone(),
                })?;
            }
            master_ops.push(RoutingOpRecord {
                op_seq: step.seq,
                name: step.name.clone(),
                work_center_id: wc_id.as_str().to_string(),
                setup_minutes: setup,
                run_minutes_per_unit: run,
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: step.inspection_plan_id.clone(),
                min_send_ahead: send_ahead,
                auto_release_on_confirm: step.auto_release_on_confirm,
            });
            ops_steps.push(RoutingOperation {
                seq: step.seq,
                work_center_id: wc_id,
                description: step.name.clone(),
                setup_minutes: setup,
                run_minutes_per_unit: run,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: send_ahead,
                auto_release_on_confirm: step.auto_release_on_confirm,
            });
        }
        let rtg_record = RoutingRecord {
            id: rid_str.clone(),
            company: company.clone(),
            plant_id: plant.clone(),
            item_id: req.item_id.clone(),
            revision: revision.clone(),
            ops: master_ops,
        };
        db.with_writer_tx(|tx| {
            if let Some(existing_rt) = MasterStore::get::<RoutingRecord>(tx, &rtg_record.id)? {
                MasterStore::update(tx, &rtg_record, existing_rt.version)?;
            } else {
                MasterStore::create(tx, &rtg_record)?;
            }
            Ok(())
        })?;
        let rid = RoutingId::new(rid_str);
        ops.register_routing(Routing {
            id: rid.clone(),
            part_id: req.item_id.clone(),
            revision: revision.clone(),
            plant: plant.clone(),
            operations: ops_steps,
        })?;
        rid
    } else {
        resolve_real_routing_for_wo(
            db,
            &mut ops,
            &company,
            &plant,
            &req.item_id,
            &revision,
            req.routing_id.as_deref(),
            None,
        )?
    };

    let mut wo_components = Vec::with_capacity(req.components.len());
    let mut reservations = Vec::with_capacity(req.components.len());
    for comp in &req.components {
        let q = comp.qty_required.parse("qty_required")?;
        let unit = match comp
            .unit
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(u) => Unit::parse(u)?,
            None => Unit::Ea,
        };
        let std_cost = match &comp.unit_standard_cost {
            Some(v) => v.parse("unit_standard_cost")?,
            None => Decimal::ZERO,
        };
        wo_components.push(WorkOrderComponentRecord {
            part_id: comp.part_id.clone(),
            description: comp
                .description
                .clone()
                .unwrap_or_else(|| comp.part_id.as_str().to_string()),
            qty_required: q,
            qty_issued: Decimal::ZERO,
            qty_fixed: Decimal::ZERO,
            unit,
        });
        reservations.push(ComponentReservation {
            part_id: comp.part_id.clone(),
            required_qty: Qty::new(q, unit),
            issued_qty: Decimal::ZERO,
            unit_standard_cost: std_cost,
            storage_location: StorageLocation::new("MAIN"),
            backflush: false,
        });
    }

    let ownership = ExecutionOwnership::ExternalErp {
        system: system.clone(),
        external_order_id: ext_id.clone(),
        suppress_local_gl: req.suppress_local_gl,
    };
    let created = ops.create_work_order_with_ownership(
        db,
        caller.actor,
        CreateWorkOrderInput {
            id: wo_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: req.item_id.clone(),
            revision: revision.clone(),
            planned_qty: Qty::new(qty_ordered, Unit::Ea),
            routing_id: routing_id.clone(),
            wbs_id: None,
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: None,
            planned_start: start_date,
            planned_due: due_date,
            git_commit: None,
            reservations,
        },
        ownership.clone(),
    )?;
    let order = if req.auto_release {
        ops.release_work_order(db, caller.actor, &created.order.id, start_date)?
            .order
    } else {
        created.order
    };

    let master_rec = WorkOrderRecord {
        id: wo_id_str.clone(),
        company: company.clone(),
        plant_id: plant.clone(),
        item_id: req.item_id,
        revision,
        qty_ordered,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: None,
        wbs_id: None,
        bom_id: None,
        routing_id: Some(routing_id.as_str().to_string()),
        start_date,
        due_date,
        status: map_ops_wo_status_to_master(&ops, &order),
        cad_commit: None,
        quoted_total: None,
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: "normal".into(),
        is_rush: false,
        components: wo_components,
        ownership,
    };
    db.with_writer_tx(|tx| MasterStore::create(tx, &master_rec))?;

    let mut mes = MesEngine::new("mes-ext-order");
    mes.replay_from_store(db, Some(&company))?;
    let rtg = ops.routing(&order.routing_id).cloned();
    mes.register_work_order(db, caller.actor, order.clone(), rtg)?;

    Ok(MesOutcome {
        data: json!({
            "idempotent_replay": false,
            "work_order": master_rec,
            "ops_work_order": order,
        }),
        notify_event: Some(json!({
            "kind": "mes.external_order_ingested",
            "company": company.as_str(),
            "system": system,
            "external_order_id": ext_id,
            "work_order_id": wo_id_str,
        })),
    })
}

fn collect_external_orders(
    db: &TenantDb,
    company: &bomcad_erp_core::CompanyCode,
) -> MesServiceResult<BTreeMap<WorkOrderId, (String, String)>> {
    let mut map = BTreeMap::new();
    for rec in list_all_master::<WorkOrderRecord>(db, company)? {
        if let ExecutionOwnership::ExternalErp {
            system,
            external_order_id,
            ..
        } = rec.ownership
        {
            map.insert(WorkOrderId::new(rec.id), (system, external_order_id));
        }
    }
    let ops = hydrate_ops_engine(db, company, "mes-outbox")?;
    for wo in ops.work_orders().values() {
        if let ExecutionOwnership::ExternalErp {
            system,
            external_order_id,
            ..
        } = &wo.ownership
        {
            map.entry(wo.id.clone())
                .or_insert_with(|| (system.clone(), external_order_id.clone()));
        }
    }
    Ok(map)
}

pub fn list_external_outbox(
    db: &TenantDb,
    caller: MesCaller<'_>,
    query: &ListExternalOutboxQuery,
) -> MesServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let ext_orders = collect_external_orders(db, &company)?;
    let all_entries = project_external_outbox(db, &company, &ext_orders)?;

    let sys_filter = query
        .system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("pending")
        .to_ascii_lowercase();
    let limit = query.limit.unwrap_or(200).clamp(1, 1000);

    let entries: Vec<_> = all_entries
        .into_iter()
        .filter(|e| caller.actor.can_access_scope(&e.company, Some(&e.plant)))
        .filter(|e| sys_filter.is_none_or(|s| e.system.eq_ignore_ascii_case(s)))
        .filter(|e| match status_filter.as_str() {
            "all" => true,
            "pending" => e.status == OutboxDeliveryStatus::Pending,
            "acked" => e.status == OutboxDeliveryStatus::Acked,
            "nacked" => e.status == OutboxDeliveryStatus::Nacked,
            _ => true,
        })
        .take(limit)
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "count": entries.len(),
        "events": entries,
    }))
}

pub fn ack_external_outbox(
    db: &TenantDb,
    caller: MesCaller<'_>,
    event_id: &str,
    req: AckOutboxRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let ext_orders = collect_external_orders(db, &company)?;
    let entries = project_external_outbox(db, &company, &ext_orders)?;

    let target = entries
        .into_iter()
        .find(|e| e.event_id == event_id)
        .ok_or_else(|| {
            MesServiceError::NotFound(format!("External outbox event '{event_id}' not found."))
        })?;
    enforce_write(
        lcaller,
        &target.company,
        Some(&target.plant),
        Permission::ReleaseProduction,
    )?;

    let ev_type = if req.ack {
        "mes.outbox_acked"
    } else {
        "mes.outbox_nacked"
    };
    let stream_id = format!(
        "mes_outbox:{}:{}",
        target.company.as_str(),
        target.plant.as_str()
    );
    let payload = OutboxAckPayload {
        event_id: target.event_id.clone(),
        ack: req.ack,
        error: req.error,
        recorded_at: Utc::now(),
        actor_id: caller.actor.id.clone(),
    };
    let ev = EventEnvelope::new(
        target.company.clone(),
        Some(target.plant.clone()),
        caller.actor.id.clone(),
        "mes-outbox",
        "mes",
        stream_id,
        ev_type,
        serde_json::to_value(payload).map_err(bomcad_erp_core::ErpError::from)?,
    );
    let appended = db.append(&[ev])?;
    let updated = project_external_outbox(db, &company, &ext_orders)?
        .into_iter()
        .find(|e| e.event_id == event_id);

    Ok(MesOutcome {
        data: json!({
            "event": updated,
            "event_ids": appended.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        notify_event: Some(json!({
            "kind": ev_type,
            "company": target.company.as_str(),
            "event_id": target.event_id,
            "ack": req.ack,
        })),
    })
}
