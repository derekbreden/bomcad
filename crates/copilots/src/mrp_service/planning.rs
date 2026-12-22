//! Live MD04 stock/requirements list, MD07 exception cockpit, regenerative/net-change MRP runs,
//! multi-level pegging trace, and read-only forked What-If simulations.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    EventEnvelope, EventStore, InMemoryEventStore, PartId, PlantId,
};
use bomcad_ops::service::transfers::plant_stock_report;
use bomcad_master::{
    MasterEntity, MasterStore, PlannedOrderKind as MasterPlannedOrderKind, PlannedOrderRecord,
    PlannedOrderStatus, StoredEntity,
};
use bomcad_mrp::{
    MrpOutput, PlannedOrderKind, WhatIfDelta, build_md07_cockpit,
    filter_mrp_output_by_plant, run_what_if_diff_with_aps,
    trace_supply_to_root_demands,
};
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mrp_hydration::{hydrate_live_tenant_mrp, list_all_master_stored};
use crate::service::resolve_company_code;

use super::{
    MrpCaller, MrpError, MrpOutcome, MrpResult, PERMS_MRP_RUN, enforce_tenant_read,
    enforce_tenant_write_any, parse_planning_date,
};

#[derive(Debug, Default, Deserialize)]
pub struct Md04Query {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Md07Query {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub controller: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

fn default_mrp_mode() -> String {
    "regenerative".to_string()
}

#[derive(Debug, Default, Deserialize)]
pub struct RunMrpRequest {
    #[serde(default = "default_mrp_mode")]
    pub mode: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PeggingQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
}

fn default_scenario_name() -> String {
    "what-if".to_string()
}

#[derive(Debug, Deserialize)]
pub struct WhatIfRequest {
    #[serde(default = "default_scenario_name")]
    pub scenario_name: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub deltas: Vec<WhatIfDelta>,
    #[serde(default)]
    pub include_aps: bool,
}

pub fn get_md04(db: &TenantDb, caller: &MrpCaller, query: &Md04Query) -> MrpResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated =
        hydrate_live_tenant_mrp(db, &company, query.plant.as_deref(), planning_date, None)?;

    let mut output: MrpOutput = bomcad_mrp::run_mrp(&hydrated.mrp_input)?;
    let requested_plant_id = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    if let Some(ref plant_id) = requested_plant_id {
        if !caller.actor.can_access_scope(&company, Some(plant_id)) {
            return Err(MrpError::Forbidden(format!(
                "plant '{}' is outside caller scope",
                plant_id.as_str()
            )));
        }
        output = filter_mrp_output_by_plant(&output, plant_id);
    } else {
        output.exceptions.retain(|exc| {
            exc.plant
                .as_ref()
                .is_none_or(|pl| caller.actor.can_access_scope(&company, Some(pl)))
        });
    }

    let requested_part_id = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new);
    if let Some(ref target_part) = requested_part_id {
        output.md04.retain(|p, _| p == target_part);
        output.md04_by_key.retain(|k, _| &k.part_id == target_part);
        output.planned_orders.retain(|o| &o.part_id == target_part);
        output.exceptions.retain(|e| &e.part_id == target_part);
        output.pegging_links.retain(|l| &l.part_id == target_part);
        output
            .supply_pegging_links
            .retain(|l| &l.part_id == target_part);
    }

    let total_parts = output.md04.len();
    if query.offset.is_some() || query.limit.is_some() {
        let offset = query.offset.unwrap_or(0);
        let limit = query.limit.unwrap_or(usize::MAX);
        let kept_parts: BTreeSet<PartId> = output
            .md04
            .keys()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect();
        output.md04.retain(|p, _| kept_parts.contains(p));
        output
            .md04_by_key
            .retain(|k, _| kept_parts.contains(&k.part_id));
    }

    let report = plant_stock_report(
        db, &caller.actor, &company, requested_part_id.as_ref().map(ToString::to_string),
    ).map_err(|err| super::MrpError::Internal(err.to_string()))?;
    let target_parts: Vec<PartId> = if let Some(ref tp) = requested_part_id {
        vec![tp.clone()]
    } else {
        output.md04.keys().cloned().collect()
    };
    let target_part_set: BTreeSet<PartId> = target_parts.iter().cloned().collect();

    let active_inbound_transfers: Vec<_> = report.active_transfers.iter().filter(|transfer| {
        let plant = PlantId::new(transfer["receiving_plant"].as_str().unwrap_or_default());
        let part = PartId::new(transfer["part_id"].as_str().unwrap_or_default());
        (target_part_set.is_empty() || target_part_set.contains(&part))
            && requested_plant_id.as_ref().is_none_or(|p| *p == plant)
            && caller.actor.can_access_scope(&company, Some(&plant))
    }).collect();

    let mut transfer_blockers = BTreeMap::new();
    for order in &output.planned_orders {
        let bomcad_mrp::PlannedOrderKind::Transfer { source_plant } = &order.kind else { continue };
        if !caller.actor.can_access_scope(&company, Some(source_plant)) {
            transfer_blockers.insert(&order.id, "You need access to the supplying plant.".to_string());
            continue;
        }
        if let Err(reason) = report.check_request(
            order.part_id.as_str(), (source_plant.as_str(), order.plant.as_str()), order.qty,
            planning_date, Some(order.due_date), Some(&order.id),
        ) {
            transfer_blockers.insert(&order.id, reason);
        }
    }

    let mut other_plants_availability = Vec::new();
    let mut other_plants_availability_by_part: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for part_id in &target_parts {
        let active_plant = requested_plant_id
            .clone()
            .or_else(|| output.md04.get(part_id).map(|l| l.plant.clone()))
            .unwrap_or_else(|| hydrated.default_plant.clone());

        let shortage = output.md04_for_plant_part(part_id, &active_plant)
            .and_then(|list| list.firm_shortage());
        let active_shortage = shortage.map_or(Decimal::ZERO, |(_, qty)| qty);
        let mut remaining = active_shortage;

        let mut part_rows = Vec::new();
        let mut sources = report.plant_names.iter()
            .filter(|(plant, _)| plant.as_str() != active_plant.as_str())
            .map(|(plant, name)| {
                let route = report.route(part_id.as_str(), plant, active_plant.as_str(), planning_date);
                (route.arrival(planning_date), plant, name)
            }).collect::<Vec<_>>();
        sources.sort_by_key(|(arrival, _, _)| *arrival);
        for (arrival, sib_plant, sib_name) in sources {
            let stock = report.stock(part_id.as_str(), sib_plant);
            let net_available = stock.transferable();
            let can_cover_shortage = shortage.is_some_and(|(need, qty)| arrival <= need && net_available >= qty);
            let recommended_expedite_qty = remaining.min(net_available);
            remaining -= recommended_expedite_qty;

            let row = json!({
                "part_id": part_id.as_str(),
                "plant_id": sib_plant.as_str(),
                "plant_name": sib_name,
                "unrestricted_qty": stock.unrestricted.normalize().to_string(),
                "quarantined_qty": stock.quarantined.normalize().to_string(),
                "reserved_qty": stock.reserved.normalize().to_string(),
                "safety_stock_qty": stock.safety_stock.normalize().to_string(),
                "open_demand_qty": stock.open_demand_qty.normalize().to_string(),
                "transfer_out_qty": stock.outbound.normalize().to_string(),
                "earliest_arrival": arrival,
                "need_date": shortage.map(|(date, _)| date),
                "in_transit_in_qty": stock.in_transit().normalize().to_string(),
                "net_available_qty": net_available.normalize().to_string(),
                "active_plant_id": active_plant.as_str(),
                "active_plant_shortage_qty": active_shortage.normalize().to_string(),
                "can_cover_shortage": can_cover_shortage,
                "recommended_expedite_qty": recommended_expedite_qty.normalize().to_string(),
            });
            part_rows.push(row.clone());
            other_plants_availability.push(row);
        }
        other_plants_availability_by_part.insert(part_id.as_str().to_string(), part_rows);
    }

    Ok(json!({
        "company": hydrated.company.as_str(),
        "plant_filter": query.plant,
        "part_filter": query.part_id,
        "total_parts": total_parts,
        "planning_date": planning_date,
        "pm_outages": hydrated.pm_outages,
        "excluded_q_stock_pools": hydrated.excluded_q_stock_count,
        "mrp": output,
        "transfer_blockers": transfer_blockers,
        "other_plants_availability": other_plants_availability,
        "other_plants_availability_by_part": other_plants_availability_by_part,
        "active_inbound_transfers": active_inbound_transfers,
    }))
}

pub fn get_md07(db: &TenantDb, caller: &MrpCaller, query: &Md07Query) -> MrpResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !caller.actor.can_access_scope(&company, Some(&pid)) {
            return Err(MrpError::Forbidden(format!(
                "plant '{pl}' is outside caller scope"
            )));
        }
    }

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(db, &company, plant_filter, planning_date, None)?;
    let output = bomcad_mrp::run_mrp(&hydrated.mrp_input)?;
    let controller_filter = query
        .controller
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut cockpit = build_md07_cockpit(&output, controller_filter, plant_filter);

    if let Some(part_str) = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let target_part = PartId::new(part_str);
        cockpit.rows.retain(|r| r.part_id == target_part);
    }
    let total_rows = cockpit.rows.len();
    if query.offset.is_some() || query.limit.is_some() {
        let offset = query.offset.unwrap_or(0);
        let limit = query.limit.unwrap_or(usize::MAX);
        cockpit.rows = cockpit
            .rows
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
    }
    let triage = db.list_mrp_exception_triage(&company)?;

    Ok(json!({
        "company": hydrated.company.as_str(),
        "total_rows": total_rows,
        "pm_outages": hydrated.pm_outages,
        "triage": triage,
        "cockpit": cockpit,
    }))
}

pub fn run_mrp(db: &TenantDb, caller: &MrpCaller, req: RunMrpRequest) -> MrpResult<MrpOutcome> {
    let mode_norm = req.mode.trim().to_ascii_lowercase();
    if !matches!(mode_norm.as_str(), "regenerative" | "netch") {
        return Err(MrpError::Validation(format!(
            "unsupported MRP run mode '{}'; expected 'regenerative' or 'netch'",
            req.mode
        )));
    }

    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let plant_filter = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    enforce_tenant_write_any(caller, &company, plant_filter.as_ref(), PERMS_MRP_RUN)?;

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(
        db,
        &company,
        plant_filter.as_ref().map(PlantId::as_str),
        planning_date,
        None,
    )?;

    let full_output = bomcad_mrp::run_mrp(&hydrated.mrp_input)?;
    let output = match &plant_filter {
        Some(pl) => filter_mrp_output_by_plant(&full_output, pl),
        None => full_output,
    };

    let existing_plos = list_all_master_stored::<PlannedOrderRecord>(db, &company)?;
    let existing_by_id: BTreeMap<String, &StoredEntity<PlannedOrderRecord>> = existing_plos
        .iter()
        .map(|s| (s.data.id.clone(), s))
        .collect();
    let live_ids: BTreeSet<&str> = output.planned_orders.iter().map(|o| o.id.as_str()).collect();

    let mut persisted_count = 0usize;
    let mut archived_stale_count = 0usize;

    db.with_writer_tx(|tx| {
        for plo in &output.planned_orders {
            if let Some(stored) = existing_by_id.get(&plo.id)
                && (stored.data.firmed
                    || matches!(
                        stored.data.status,
                        PlannedOrderStatus::Firmed | PlannedOrderStatus::Converted
                    ))
            {
                continue;
            }
            let is_subcon = output
                .subcontract_orders
                .iter()
                .any(|s| s.planned_order_id == plo.id);
            let master_kind = match &plo.kind {
                PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
                PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
                PlannedOrderKind::Buy => {
                    if is_subcon {
                        MasterPlannedOrderKind::Subcontract
                    } else {
                        MasterPlannedOrderKind::Buy
                    }
                }
            };
            let source_plant = match &plo.kind {
                PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
                _ => None,
            };
            let segment = output.order_segments.get(&plo.id).map(|s| s.to_string());
            let root_ref = output
                .pegging_for_order(&plo.id)
                .first()
                .map(|l| l.root_demand_id.clone());

            let record = PlannedOrderRecord {
                id: plo.id.clone(),
                company: company.clone(),
                plant_id: plo.plant.clone(),
                part_id: plo.part_id.clone(),
                segment,
                kind: master_kind,
                qty: plo.qty,
                start_date: plo.start_date,
                due_date: plo.due_date,
                firmed: false,
                root_pegging_ref: root_ref,
                source_plant,
                status: PlannedOrderStatus::Planned,
                converted_ref: None,
            };

            if let Some(stored) = existing_by_id.get(&plo.id) {
                if mode_norm == "netch" && stored.data == record {
                    continue;
                }
                MasterStore::update(tx, &record, stored.version)?;
                persisted_count += 1;
            } else {
                MasterStore::create(tx, &record)?;
                persisted_count += 1;
            }
        }

        if mode_norm == "regenerative" {
            for stored in &existing_plos {
                if stored.data.firmed || stored.data.status != PlannedOrderStatus::Planned {
                    continue;
                }
                if let Some(ref pf) = plant_filter
                    && &stored.data.plant_id != pf
                {
                    continue;
                }
                if !live_ids.contains(stored.data.id.as_str()) {
                    MasterStore::archive(
                        tx,
                        PlannedOrderRecord::KIND,
                        &stored.data.id,
                        stored.version,
                    )?;
                    archived_stale_count += 1;
                }
            }
        }
        Ok(())
    })?;

    let run_id = format!(
        "MRP-{}-{}",
        mode_norm.to_ascii_uppercase(),
        db.next_sequence("MRP-RUN")?
    );
    let ev = EventEnvelope::new(
        company.clone(),
        plant_filter.clone(),
        &caller.actor.id,
        "mrp-run",
        "mrp_run",
        &run_id,
        "mrp.run_completed",
        json!({
            "run_id": run_id,
            "mode": mode_norm,
            "planning_date": planning_date.to_string(),
            "planned_orders_count": output.planned_orders.len(),
            "exceptions_count": output.exceptions.len(),
            "persisted_planned_orders": persisted_count,
            "archived_stale_orders": archived_stale_count,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "mrp.run_completed",
        "company": company.as_str(),
        "run_id": run_id,
        "mode": mode_norm,
        "planning_date": planning_date,
        "planned_orders_count": output.planned_orders.len(),
        "exceptions_count": output.exceptions.len(),
        "actor": caller.actor.id,
    });

    Ok(MrpOutcome {
        data: json!({
            "run_id": run_id,
            "mode": mode_norm,
            "company": company.as_str(),
            "plant_filter": plant_filter,
            "planning_date": planning_date,
            "planned_orders_count": output.planned_orders.len(),
            "exceptions_count": output.exceptions.len(),
            "persisted_planned_orders": persisted_count,
            "archived_stale_orders": archived_stale_count,
            "mrp": output,
        }),
        events: vec![event],
    })
}

pub fn get_pegging(
    db: &TenantDb,
    caller: &MrpCaller,
    doc_id: &str,
    query: &PeggingQuery,
) -> MrpResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated =
        hydrate_live_tenant_mrp(db, &company, query.plant.as_deref(), planning_date, None)?;
    let output = bomcad_mrp::run_mrp(&hydrated.mrp_input)?;

    let root_demands = trace_supply_to_root_demands(&output, doc_id);
    let mut chain_doc_ids: BTreeSet<&str> = BTreeSet::new();
    chain_doc_ids.insert(doc_id);
    for chain in &root_demands {
        for id in &chain.order_chain {
            chain_doc_ids.insert(id.as_str());
        }
    }

    let supply_links: Vec<Value> = output
        .supply_pegging_links
        .iter()
        .filter(|l| {
            chain_doc_ids.contains(l.supply_doc_id.as_str())
                || l.root_demand_id == doc_id
                || l.parent_doc_id.as_deref() == Some(doc_id)
        })
        .filter_map(|l| serde_json::to_value(l).ok())
        .collect();

    let links: Vec<Value> = if !supply_links.is_empty() {
        supply_links
    } else {
        output
            .pegging_links
            .iter()
            .filter(|l| {
                chain_doc_ids.contains(l.planned_order_id.as_str())
                    || l.root_demand_id == doc_id
                    || l.parent_planned_order_id.as_deref() == Some(doc_id)
            })
            .filter_map(|l| serde_json::to_value(l).ok())
            .collect()
    };

    Ok(json!({
        "doc_id": doc_id,
        "company": company.as_str(),
        "planning_date": planning_date,
        "links": links,
        "root_demands": root_demands,
    }))
}

pub fn run_what_if(db: &TenantDb, caller: &MrpCaller, req: WhatIfRequest) -> MrpResult<Value> {
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let forked_store = InMemoryEventStore::fork_from(db)?;
    let hydrated = hydrate_live_tenant_mrp(
        db,
        &company,
        req.plant.as_deref(),
        planning_date,
        Some(&forked_store),
    )?;

    let baseline_aps_cfg = if req.include_aps {
        hydrated.aps_config
    } else {
        None
    };

    let what_if = run_what_if_diff_with_aps(
        &req.scenario_name,
        &hydrated.mrp_input,
        baseline_aps_cfg.as_ref(),
        &req.deltas,
    )?;

    let baseline_orders = what_if.baseline_mrp.planned_orders.len();
    let scenario_orders = what_if.scenario_mrp.planned_orders.len();
    let baseline_spend = what_if.diff.baseline_total_spend;
    let scenario_spend = what_if.diff.scenario_total_spend;
    let baseline_exceptions = what_if.baseline_mrp.exceptions.len();
    let scenario_exceptions = what_if.scenario_mrp.exceptions.len();

    Ok(json!({
        "scenario_name": req.scenario_name,
        "company": hydrated.company.as_str(),
        "planning_date": planning_date,
        "forked_read_only": true,
        "pm_outages": hydrated.pm_outages,
        "summary": {
            "baseline_planned_orders": baseline_orders,
            "scenario_planned_orders": scenario_orders,
            "planned_orders_delta": what_if.diff.planned_order_count_delta,
            "baseline_estimated_spend": baseline_spend.to_string(),
            "scenario_estimated_spend": scenario_spend.to_string(),
            "estimated_spend_delta": what_if.diff.delta_spend.to_string(),
            "baseline_exceptions": baseline_exceptions,
            "scenario_exceptions": scenario_exceptions,
        },
        "diff": what_if.diff,
        "baseline_mrp": what_if.baseline_mrp,
        "scenario_mrp": what_if.scenario_mrp,
        "baseline_aps": what_if.baseline_aps,
        "scenario_aps": what_if.scenario_aps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{
        Actor, CompanyCode, Currency, CustomerId, Qty, Role, StorageLocation, Unit,
    };
    use bomcad_ledger::inventory_service::build_tenant_ledger_policy;
    use bomcad_ledger::{LedgerService, MovementRequest};
    use bomcad_master::{
        BusinessProfile, CompanyRecord, ItemKind, ItemRecord, PlantMrpSettings, PlantRecord,
        PostalAddress, SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus,
    };
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    #[test]
    fn planning_and_inventory_protect_local_orders_before_offering_transfers() {
        use bomcad_ops::service::OpsCaller;
        use bomcad_ops::service::transfers::{
            MultiPlantStockQuery, expedite_transfer, get_multi_plant_stock,
        };
        use crate::mrp_service::exceptions::execute_exception;
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("planner");
        let caller = MrpCaller {
            actor: actor.clone(),
            is_agent: false,
        };

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Multi-Plant Mfg".into(),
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
            for (pid, name) in [("P100", "Milwaukee"), ("P200", "Stuttgart")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: co.clone(),
                        name: name.into(),
                        address: PostalAddress::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "STD".into(),
                    },
                )?;
            }
            let mut plant_mrp = BTreeMap::new();
            plant_mrp.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    lead_time_days: 5,
                    safety_stock: Decimal::ZERO,
                    ..Default::default()
                },
            );
            plant_mrp.insert(
                "P200".to_string(),
                PlantMrpSettings {
                    lead_time_days: 5,
                    safety_stock: Decimal::from(12),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("BOLT-X"),
                    company: co.clone(),
                    sku: "BOLT-X".into(),
                    name: "High-Strength Bolt".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: Vec::new(),
                    standard_unit_cost_6dp: Decimal::from(2),
                    default_sell_price: Decimal::from(5),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: None,
                    plant_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;

            for (so_id, plant, qty) in [("SO-P100", "P100", 10i64), ("SO-P200", "P200", 4i64)] {
                MasterStore::create(
                    tx,
                    &SalesOrderRecord {
                        id: so_id.to_string(),
                        company: co.clone(),
                        plant_id: PlantId::new(plant),
                        customer_id: CustomerId::new("CUST-1"),
                        customer_po: None,
                        order_date: d(2026, 12, 14),
                        requested_date: Some(d(2026, 12, 18)),
                        currency: Currency::USD,
                        payment_terms_days: 30,
                        bill_to: None,
                        ship_to: None,
                        status: SalesOrderStatus::Confirmed,
                        lines: vec![SalesOrderLineRecord {
                            line_no: 1,
                            item_id: PartId::new("BOLT-X"),
                            description: "High-Strength Bolt".into(),
                            qty_ordered: Decimal::from(qty),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(5),
                            requested_date: Some(d(2026, 12, 18)),
                            wbs_id: None,
                            configuration_json: None,
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        }],
                        delivery_block: None,
                        billing_block: None,
                        credit_status: None,
                        partners: None,
                        notes: Vec::new(),
                    },
                )?;
            }
            Ok(())
        })
        .expect("seed MD04 multi-plant fixture");

        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("policy");
        LedgerService::post_movement(
            &db,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                co.clone(),
                PlantId::new("P200"),
                StorageLocation::new("WH-STG"),
                PartId::new("BOLT-X"),
                Qty::new(Decimal::from(20), Unit::Ea),
                Decimal::from(2),
                d(2026, 12, 14),
                "PO-SEED-P200",
            ),
        )
        .expect("seed P200 stock");

        let plan = || get_md04(
            &db,
            &caller,
            &Md04Query {
                company: Some("US01".into()),
                plant: Some("P100".into()),
                planning_date: Some("2026-12-14".into()),
                part_id: Some("BOLT-X".into()),
                limit: None,
                offset: None,
            },
        )
        .expect("get_md04");

        let resp = plan();
        let rows = resp["other_plants_availability"].as_array().unwrap();
        let p200_row = rows
            .iter()
            .find(|r| r["plant_id"] == "P200")
            .expect("P200 sibling availability row");
        assert_eq!(p200_row["safety_stock_qty"], "12");
        assert_eq!(p200_row["net_available_qty"], "4");
        assert_eq!(p200_row["can_cover_shortage"], false);
        assert_eq!(p200_row["recommended_expedite_qty"], "4");

        let ops = OpsCaller { actor: &actor, is_agent: false };
        let inventory = || get_multi_plant_stock(&db, ops, &MultiPlantStockQuery {
            utc_offset_minutes: None,
            company: Some("US01".into()),
            part_id: Some("BOLT-X".into()),
            shortages_only: None,
        }).unwrap();
        let today = chrono::Utc::now().date_naive();
        let route = bomcad_ops::service::transfers::TransferRoute::load(
            &db, &co, "BOLT-X", "P200", "P100", today,
        ).unwrap();
        let arrival = route.arrival(today);
        let request = |from, to, qty, due| expedite_transfer(&db, ops, serde_json::from_value(json!({
            "company": "US01", "from_plant_id": from, "to_plant_id": to,
            "part_id": "BOLT-X", "qty": qty, "required_date": due
        })).unwrap()).map(|outcome| outcome.data);
        assert_eq!(inventory()["parts"][0]["transfer_recommendations"][0]["suggested_transfer_qty"], "4");
        assert!(request("P100", "P200", "20", arrival).is_err());
        assert!(request("P200", "P100", "5", arrival).is_err());
        assert!(request("P200", "P100", "4", today).is_err());
        let outgoing = request("P200", "P100", "4", route.arrival(today + chrono::Duration::days(7))).unwrap();
        assert_eq!(outgoing["dispatched"], false);
        let matrix = inventory();
        assert_eq!(matrix["parts"][0]["by_plant"][1]["available"], "20");
        assert_eq!(matrix["parts"][0]["by_plant"][1]["transferable_qty"], "0");
        assert_eq!(matrix["parts"][0]["transfer_recommendations"], json!([]));
        assert_eq!(plan()["other_plants_availability"][0]["net_available_qty"], "0");

        let change = |action: &str, plant: &str, target_date: NaiveDate| execute_exception(&db, &caller, serde_json::from_value(json!({
            "reference_id": outgoing["transfer_id"], "action": action, "plant": plant,
            "company": "US01", "part_id": "BOLT-X", "target_date": target_date, "planning_date": today,
        })).unwrap());
        assert!(change("expedite", "P100", today).is_err());
        change("expedite", "P100", arrival).unwrap();
        let scheduled = plan();
        let delivery = &scheduled["active_inbound_transfers"][0];
        assert_eq!(delivery["due_date"], arrival.to_string());
        assert_eq!(delivery["priority"], "expedite");
        assert_eq!(delivery["qty_in_transit"], "0");
        let later = route.dispatch(today + chrono::Duration::days(4));
        change("defer", "P200", later).unwrap();
        assert_eq!(plan()["active_inbound_transfers"][0]["due_date"], route.arrival(later).to_string());
        change("cancel", "P100", arrival).unwrap();
        assert!(change("expedite", "P100", arrival).is_err());
        assert_eq!(plan()["active_inbound_transfers"], json!([]));
        assert_eq!(inventory()["parts"][0]["by_plant"][1]["transferable_qty"], "4");

        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &bomcad_master::PlannedOrderRecord {
                id: "PLO-TRANSFER".into(),
                company: co.clone(),
                plant_id: PlantId::new("P100"),
                part_id: PartId::new("BOLT-X"),
                kind: bomcad_master::PlannedOrderKind::Transfer,
                source_plant: Some(PlantId::new("P200")),
                qty: Decimal::from(4),
                start_date: today,
                due_date: arrival,
                firmed: true,
                status: bomcad_master::PlannedOrderStatus::Firmed,
                segment: None,
                root_pegging_ref: None,
                converted_ref: None,
            })?;
            Ok(())
        }).unwrap();
        assert_eq!(inventory()["parts"][0]["by_plant"][1]["transfer_out_qty"], "4");
        assert_eq!(inventory()["parts"][0]["by_plant"][0]["in_transit_in"], "0");
        assert_eq!(plan()["other_plants_availability"][0]["recommended_expedite_qty"], "0");
        assert!(request("P200", "P100", "1", arrival).is_err());
    }

    #[test]
    fn run_mrp_rejects_auditor_and_allows_planner() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Planning RBAC Co".into(),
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
                    plant_id: PlantId::new("P100"),
                    company: co.clone(),
                    name: "Milwaukee".into(),
                    address: PostalAddress::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            Ok(())
        })
        .expect("seed company and plant");

        let mk_caller = |id: &str, role: Role| MrpCaller {
            actor: Actor {
                id: id.to_string(),
                display_name: id.to_string(),
                roles: vec![role],
                allowed_companies: vec![co.clone()],
                allowed_plants: vec![],
            },
            is_agent: false,
        };
        let mk_req = || RunMrpRequest {
            mode: "regenerative".into(),
            company: Some("US01".into()),
            plant: Some("P100".into()),
            planning_date: Some("2026-12-14".into()),
        };

        for (name, role) in [
            ("auditor", Role::Auditor),
            ("engineer", Role::Engineer),
            ("buyer", Role::Buyer),
            ("sales", Role::SalesRep),
        ] {
            let err = run_mrp(&db, &mk_caller(name, role), mk_req())
                .expect_err("non-planning role should be rejected");
            assert!(
                matches!(err, MrpError::Forbidden(_)),
                "expected Forbidden for {name}, got {err:?}"
            );
        }

        let planner_out = run_mrp(&db, &mk_caller("planner", Role::Planner), mk_req())
            .expect("planner should be allowed to run MRP");
        assert_eq!(planner_out.data["company"], "US01");

        let admin_out = run_mrp(&db, &mk_caller("admin", Role::Admin), mk_req())
            .expect("admin should be allowed to run MRP");
        assert_eq!(admin_out.data["company"], "US01");
    }
}
