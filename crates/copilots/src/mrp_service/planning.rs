//! Live MD04 stock/requirements list, MD07 exception cockpit, regenerative/net-change MRP runs,
//! multi-level pegging trace, and read-only forked What-If simulations.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    EventEnvelope, EventStore, InMemoryEventStore, PartId, Permission, PlantId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    MasterEntity, MasterStore, PlannedOrderKind as MasterPlannedOrderKind, PlannedOrderRecord,
    PlannedOrderStatus, StoredEntity,
};
use bomcad_mrp::{
    Md04ElementKind, Md04List, MrpOutput, PlannedOrderKind, WhatIfDelta, build_md07_cockpit,
    filter_mrp_output_by_plant, run_mrp_v2, run_what_if_v2_diff_with_aps,
    trace_supply_to_root_demands,
};
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mrp_hydration::{hydrate_live_tenant_mrp, list_all_master_stored};
use crate::service::resolve_company_code;

use super::{
    MrpCaller, MrpError, MrpOutcome, MrpResult, enforce_tenant_read, enforce_tenant_write,
    parse_planning_date,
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

fn compute_md04_shortage(list: &Md04List) -> Decimal {
    let min_raw_avail = list
        .rows
        .iter()
        .map(|r| r.available_qty)
        .min()
        .unwrap_or(Decimal::ZERO);
    let mut running_firm = Decimal::ZERO;
    let mut min_firm_avail: Option<Decimal> = None;
    for row in &list.rows {
        if !matches!(row.kind, Md04ElementKind::PlannedOrder(_)) {
            running_firm += row.change_qty;
            min_firm_avail = Some(match min_firm_avail {
                Some(prev) => prev.min(running_firm),
                None => running_firm,
            });
        }
    }
    let firm_min = min_firm_avail.unwrap_or(Decimal::ZERO);
    let min_projected = min_raw_avail.min(firm_min);
    let target_floor = list.safety_stock.max(Decimal::ZERO);
    (target_floor - min_projected).max(Decimal::ZERO)
}

pub fn get_md04(db: &TenantDb, caller: &MrpCaller, query: &Md04Query) -> MrpResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated =
        hydrate_live_tenant_mrp(db, &company, query.plant.as_deref(), planning_date, None)?;

    let mut output: MrpOutput = run_mrp_v2(&hydrated.mrp_input)?;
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

    let ledger = StockLedger::project(db, &company)?;
    let sto_rows = db.list_stos(&company, None, None)?;

    let mut plant_names: BTreeMap<PlantId, String> = BTreeMap::new();
    for pl in &hydrated.plants {
        if caller.actor.can_access_scope(&company, Some(&pl.plant_id)) {
            plant_names.insert(pl.plant_id.clone(), pl.name.clone());
        }
    }

    #[derive(Default, Clone)]
    struct SiblingStockAgg {
        unrestricted: Decimal,
        reserved: Decimal,
        quarantined: Decimal,
        ledger_in_transit_in: Decimal,
        sto_in_transit_in: Decimal,
    }
    let mut stock_by_part_plant: BTreeMap<(PartId, PlantId), SiblingStockAgg> = BTreeMap::new();
    for pos in ledger.positions() {
        if !caller
            .actor
            .can_access_scope(&pos.key.company, Some(&pos.key.plant))
        {
            continue;
        }
        plant_names
            .entry(pos.key.plant.clone())
            .or_insert_with(|| pos.key.plant.as_str().to_string());
        let agg = stock_by_part_plant
            .entry((pos.key.part_id.clone(), pos.key.plant.clone()))
            .or_default();
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                agg.unrestricted += pos.on_hand;
                agg.reserved += pos.reserved;
            }
            StockBucket::Quarantine => {
                agg.quarantined += pos.on_hand;
            }
            StockBucket::InTransit => {
                agg.ledger_in_transit_in += pos.on_hand;
            }
            _ => {}
        }
    }

    let mut firm_demand_by_part_plant: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    for dem in &hydrated.mrp_input.independent_demands {
        if dem.qty > Decimal::ZERO {
            *firm_demand_by_part_plant
                .entry((dem.part_id.clone(), dem.plant.clone()))
                .or_insert(Decimal::ZERO) += dem.qty;
        }
    }
    for res in &hydrated.mrp_input.wo_reservations {
        if res.open_qty > Decimal::ZERO {
            *firm_demand_by_part_plant
                .entry((res.part_id.clone(), res.plant.clone()))
                .or_insert(Decimal::ZERO) += res.open_qty;
        }
    }

    let target_parts: Vec<PartId> = if let Some(ref tp) = requested_part_id {
        vec![tp.clone()]
    } else {
        output.md04.keys().cloned().collect()
    };
    let target_part_set: BTreeSet<PartId> = target_parts.iter().cloned().collect();

    let mut active_inbound_transfers = Vec::new();
    for sto in &sto_rows {
        let st_lower = sto.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
            continue;
        }
        let qty_ordered = sto
            .qty_ordered_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let qty_in_transit = sto
            .qty_in_transit_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let qty_received = sto
            .qty_received_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let open_qty = (qty_ordered - qty_received).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let effective_in_transit = qty_in_transit.min(open_qty);
        let part_id = PartId::new(&sto.part_id);
        let recv_plant = PlantId::new(&sto.receiving_plant);
        let sup_plant = PlantId::new(&sto.supplying_plant);
        if caller.actor.can_access_scope(&company, Some(&recv_plant)) {
            plant_names
                .entry(recv_plant.clone())
                .or_insert_with(|| sto.receiving_plant.clone());
            stock_by_part_plant
                .entry((part_id.clone(), recv_plant.clone()))
                .or_default()
                .sto_in_transit_in += effective_in_transit;
        }
        if caller.actor.can_access_scope(&company, Some(&sup_plant)) {
            plant_names
                .entry(sup_plant.clone())
                .or_insert_with(|| sto.supplying_plant.clone());
        }

        let part_matches = target_part_set.is_empty() || target_part_set.contains(&part_id);
        let plant_matches = match &requested_plant_id {
            Some(rp) => &recv_plant == rp,
            None => caller.actor.can_access_scope(&company, Some(&recv_plant)),
        };
        if part_matches && plant_matches {
            let extra: Value =
                serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
            active_inbound_transfers.push(json!({
                "sto_id": sto.sto_id,
                "transfer_id": sto.sto_id,
                "part_id": sto.part_id,
                "supplying_plant": sto.supplying_plant,
                "from_plant_id": sto.supplying_plant,
                "receiving_plant": sto.receiving_plant,
                "to_plant_id": sto.receiving_plant,
                "qty_ordered": qty_ordered.normalize().to_string(),
                "qty_in_transit": effective_in_transit.normalize().to_string(),
                "qty_received": qty_received.normalize().to_string(),
                "open_qty": open_qty.normalize().to_string(),
                "due_date": sto.due_date,
                "status": sto.status,
                "priority": extra.get("priority").and_then(|v| v.as_str()).unwrap_or("normal"),
                "dest_storage_location": extra.get("dest_storage_location").and_then(|v| v.as_str()),
                "notes": extra.get("notes").and_then(|v| v.as_str()),
            }));
        }
    }

    let mut other_plants_availability = Vec::new();
    let mut other_plants_availability_by_part: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for part_id in &target_parts {
        let active_plant = requested_plant_id
            .clone()
            .or_else(|| output.md04.get(part_id).map(|l| l.plant.clone()))
            .unwrap_or_else(|| hydrated.default_plant.clone());

        let mut active_shortage = Decimal::ZERO;
        let mut matched_key = false;
        for (k, list) in &output.md04_by_key {
            if &k.part_id == part_id && k.plant_id == active_plant {
                matched_key = true;
                active_shortage = active_shortage.max(compute_md04_shortage(list));
            }
        }
        if !matched_key
            && let Some(list) = output.md04.get(part_id)
            && list.plant == active_plant
        {
            active_shortage = compute_md04_shortage(list);
        }

        let mut part_rows = Vec::new();
        for (sib_plant, sib_name) in &plant_names {
            if sib_plant == &active_plant {
                continue;
            }
            let agg = stock_by_part_plant
                .get(&(part_id.clone(), sib_plant.clone()))
                .cloned()
                .unwrap_or_default();
            let in_transit_in = agg.ledger_in_transit_in.max(agg.sto_in_transit_in);
            let available_shelf = (agg.unrestricted - agg.reserved).max(Decimal::ZERO);
            let sib_demand = firm_demand_by_part_plant
                .get(&(part_id.clone(), sib_plant.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let net_available = (available_shelf - sib_demand).max(Decimal::ZERO);
            let can_cover_shortage =
                active_shortage > Decimal::ZERO && net_available >= active_shortage;
            let recommended_expedite_qty = if active_shortage > Decimal::ZERO {
                active_shortage.min(net_available)
            } else {
                Decimal::ZERO
            };

            let row = json!({
                "part_id": part_id.as_str(),
                "plant_id": sib_plant.as_str(),
                "plant_name": sib_name,
                "unrestricted_qty": agg.unrestricted.normalize().to_string(),
                "quarantined_qty": agg.quarantined.normalize().to_string(),
                "reserved_qty": agg.reserved.normalize().to_string(),
                "in_transit_in_qty": in_transit_in.normalize().to_string(),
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
    let output = run_mrp_v2(&hydrated.mrp_input)?;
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
    enforce_tenant_write(
        caller,
        &company,
        plant_filter.as_ref(),
        Permission::RunSimulation,
    )?;

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(
        db,
        &company,
        plant_filter.as_ref().map(PlantId::as_str),
        planning_date,
        None,
    )?;

    let full_output = run_mrp_v2(&hydrated.mrp_input)?;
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
    let output = run_mrp_v2(&hydrated.mrp_input)?;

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

    let what_if = run_what_if_v2_diff_with_aps(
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
