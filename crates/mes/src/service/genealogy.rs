//! Shop-floor serial/lot component genealogy binding and frozen As-Built tree export.

use bomcad_erp_core::{LotId, PartId, Permission, Qty, Revision, SerialNo, Unit};
use bomcad_ledger::inventory_service::{
    FlexDec, enforce_read, enforce_write, resolve_company_code,
};
use bomcad_ops::service::hydration::{hydrate_ops_engine, lookup_wo_scope_readonly};
use bomcad_ops::WorkOrderId;
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    ChildLotOrSerial, CompleteUnitHandoffInput, ComponentScanMetadata, MesEngine, StationId,
};

use super::{MesCaller, MesOutcome, MesServiceResult, ensure_wo_in_ops_and_mes};

#[derive(Debug, Default, Deserialize)]
pub struct ListGenealogyQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub parent_serial: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BindGenealogyRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_id: WorkOrderId,
    pub parent_serial: SerialNo,
    pub component_part: PartId,
    pub child_lot_or_serial: ChildLotOrSerial,
    pub qty: FlexDec,
    #[serde(default)]
    pub unit: Option<String>,
    pub solid_name: String,
    #[serde(default)]
    pub revision: Option<Revision>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub station_id: Option<StationId>,
    #[serde(default)]
    pub routing_step_seq: Option<u32>,
    #[serde(default)]
    pub firmware_version: Option<String>,
    #[serde(default)]
    pub calibration_cert: Option<String>,
    #[serde(default)]
    pub is_wear_part: bool,
    #[serde(default)]
    pub recommended_service_hours: Option<u32>,
    #[serde(default)]
    pub bound_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct FreezeGenealogyRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_id: WorkOrderId,
    pub parent_serial: SerialNo,
    #[serde(default)]
    pub parent_lot_id: Option<LotId>,
    #[serde(default)]
    pub root_node_id: Option<String>,
    #[serde(default)]
    pub root_solid_names: Vec<String>,
    #[serde(default)]
    pub assembly_description: Option<String>,
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
}

pub fn list_genealogy(
    db: &TenantDb,
    caller: MesCaller<'_>,
    query: &ListGenealogyQuery,
) -> MesServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let wo_filter = query
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let sn_filter = query
        .parent_serial
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut mes = MesEngine::new("mes-genealogy");
    mes.replay_from_store(db, Some(&company))?;

    let links: Vec<_> = if let Some(sn) = sn_filter {
        mes.genealogy_links_for_parent(&SerialNo::new(sn))
            .into_iter()
            .filter(|l| caller.actor.can_access_scope(&l.company, Some(&l.plant)))
            .filter(|l| wo_filter.is_none_or(|wo| l.work_order_id.as_str() == wo))
            .collect()
    } else if let Some(wo) = wo_filter {
        mes.genealogy()
            .links_for_work_order(&WorkOrderId::new(wo))
            .into_iter()
            .filter(|l| caller.actor.can_access_scope(&l.company, Some(&l.plant)))
            .cloned()
            .collect()
    } else {
        mes.all_frozen_as_built()
            .values()
            .flat_map(|h| {
                mes.genealogy_links_for_parent_in(&h.company, &h.plant, &h.parent_serial)
                    .to_vec()
            })
            .filter(|l| caller.actor.can_access_scope(&l.company, Some(&l.plant)))
            .collect()
    };

    let frozen: Vec<_> = mes
        .all_frozen_as_built()
        .values()
        .filter(|h| caller.actor.can_access_scope(&h.company, Some(&h.plant)))
        .filter(|h| wo_filter.is_none_or(|wo| h.work_order_id.as_str() == wo))
        .filter(|h| sn_filter.is_none_or(|sn| h.parent_serial.as_str() == sn))
        .cloned()
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "links": links,
        "frozen_as_built": frozen,
    }))
}

pub fn bind_genealogy(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: BindGenealogyRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let mut ops = hydrate_ops_engine(db, &company, "mes-genealogy")?;
    let (scope_co, scope_plant) =
        lookup_wo_scope_readonly(db, &ops, &company, &req.work_order_id)?;
    enforce_write(
        lcaller,
        &scope_co,
        scope_plant.as_ref(),
        Permission::ReleaseProduction,
    )?;

    let mut mes = MesEngine::new("mes-genealogy");
    mes.replay_from_store(db, Some(&company))?;
    let order = ensure_wo_in_ops_and_mes(
        db,
        &mut ops,
        &mut mes,
        caller.actor,
        &company,
        &req.work_order_id,
        req.routing_step_seq,
    )?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::ReleaseProduction,
    )?;

    let qty_val = req.qty.parse("qty")?;
    let unit = match req.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(u) => Unit::parse(u)?,
        None => Unit::Ea,
    };
    let meta = ComponentScanMetadata {
        revision: req.revision,
        description: req.description,
        station_id: req.station_id,
        routing_step_seq: req.routing_step_seq,
        firmware_version: req.firmware_version,
        calibration_cert: req.calibration_cert,
        is_wear_part: req.is_wear_part,
        recommended_service_hours: req.recommended_service_hours,
        bound_at: req.bound_at,
    };

    let outcome = mes.bind_component_scan_with_meta(
        db,
        caller.actor,
        &order.id,
        &req.parent_serial,
        &req.component_part,
        req.child_lot_or_serial,
        Qty::new(qty_val, unit),
        req.solid_name,
        meta,
    )?;

    Ok(MesOutcome {
        data: json!({
            "link": outcome.link,
            "event_ids": outcome.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        notify_event: Some(json!({
            "kind": "mes.genealogy_bound",
            "company": order.company.as_str(),
            "work_order_id": order.id.as_str(),
            "parent_serial": req.parent_serial.as_str(),
            "actor": caller.actor.id,
        })),
    })
}

pub fn freeze_genealogy(
    db: &TenantDb,
    caller: MesCaller<'_>,
    req: FreezeGenealogyRequest,
) -> MesServiceResult<MesOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let mut ops = hydrate_ops_engine(db, &company, "mes-genealogy-freeze")?;
    let (scope_co, scope_plant) =
        lookup_wo_scope_readonly(db, &ops, &company, &req.work_order_id)?;
    enforce_write(
        lcaller,
        &scope_co,
        scope_plant.as_ref(),
        Permission::ReleaseProduction,
    )?;

    let mut mes = MesEngine::new("mes-genealogy-freeze");
    mes.replay_from_store(db, Some(&company))?;
    let order = ensure_wo_in_ops_and_mes(
        db,
        &mut ops,
        &mut mes,
        caller.actor,
        &company,
        &req.work_order_id,
        None,
    )?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::ReleaseProduction,
    )?;

    let root_node_id = req
        .root_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("root:{}", order.part_id.as_str()));
    let root_solid_names = if req.root_solid_names.is_empty() {
        vec![order.part_id.as_str().to_string()]
    } else {
        req.root_solid_names
    };
    let assembly_description = req
        .assembly_description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("As-built {} ({})", order.part_id, req.parent_serial));
    let completed_at = req.completed_at.unwrap_or_else(Utc::now);

    let outcome = mes.complete_unit_and_export_as_built(
        db,
        caller.actor,
        CompleteUnitHandoffInput {
            work_order_id: order.id.clone(),
            parent_serial: req.parent_serial.clone(),
            parent_lot_id: req.parent_lot_id,
            root_node_id,
            root_solid_names,
            assembly_description,
            completed_at,
        },
    )?;

    Ok(MesOutcome {
        data: json!({
            "handoff": outcome.handoff,
            "event_ids": outcome.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        notify_event: Some(json!({
            "kind": "mes.as_built_frozen",
            "company": order.company.as_str(),
            "work_order_id": order.id.as_str(),
            "parent_serial": req.parent_serial.as_str(),
            "actor": caller.actor.id,
        })),
    })
}
