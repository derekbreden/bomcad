//! Live MD04 stock/requirements list, MD07 exception cockpit, regenerative/net-change MRP runs,
//! multi-level pegging trace, and read-only forked What-If simulations.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    EventEnvelope, EventStore, InMemoryEventStore, PartId, PlantId,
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

fn compute_sibling_rescue_availability(
    unrestricted: Decimal,
    reserved: Decimal,
    firm_demand: Decimal,
    safety_stock: Decimal,
    active_shortage: Decimal,
) -> (Decimal, bool, Decimal) {
    let available_shelf = (unrestricted - reserved).max(Decimal::ZERO);
    let net_available =
        (available_shelf - firm_demand.max(Decimal::ZERO) - safety_stock.max(Decimal::ZERO))
            .max(Decimal::ZERO);
    let can_cover_shortage =
        active_shortage > Decimal::ZERO && net_available >= active_shortage;
    let recommended_expedite_qty = if active_shortage > Decimal::ZERO {
        active_shortage.min(net_available)
    } else {
        Decimal::ZERO
    };
    (net_available, can_cover_shortage, recommended_expedite_qty)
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
            let sib_demand = firm_demand_by_part_plant
                .get(&(part_id.clone(), sib_plant.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let sib_safety_stock = hydrated
                .items_by_id
                .get(part_id)
                .and_then(|item| item.plant_mrp.get(sib_plant.as_str()))
                .map(|cfg| cfg.safety_stock.max(Decimal::ZERO))
                .unwrap_or(Decimal::ZERO);
            let (net_available, can_cover_shortage, recommended_expedite_qty) =
                compute_sibling_rescue_availability(
                    agg.unrestricted,
                    agg.reserved,
                    sib_demand,
                    sib_safety_stock,
                    active_shortage,
                );

            let row = json!({
                "part_id": part_id.as_str(),
                "plant_id": sib_plant.as_str(),
                "plant_name": sib_name,
                "unrestricted_qty": agg.unrestricted.normalize().to_string(),
                "quarantined_qty": agg.quarantined.normalize().to_string(),
                "reserved_qty": agg.reserved.normalize().to_string(),
                "safety_stock_qty": sib_safety_stock.normalize().to_string(),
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
    enforce_tenant_write_any(caller, &company, plant_filter.as_ref(), PERMS_MRP_RUN)?;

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
    fn sibling_rescue_subtracts_donor_safety_stock() {
        // Donor shelf 20, demand 4, safety stock 12 -> transferable surplus is 4.
        let (net, can_cover, rec) = compute_sibling_rescue_availability(
            Decimal::from(20),
            Decimal::ZERO,
            Decimal::from(4),
            Decimal::from(12),
            Decimal::from(10),
        );
        assert_eq!(net, Decimal::from(4));
        assert!(!can_cover);
        assert_eq!(rec, Decimal::from(4));

        // Donor shelf 15, demand 4, safety stock 12 -> zero transferable surplus.
        let (net_zero, can_cover_zero, rec_zero) = compute_sibling_rescue_availability(
            Decimal::from(15),
            Decimal::ZERO,
            Decimal::from(4),
            Decimal::from(12),
            Decimal::from(10),
        );
        assert_eq!(net_zero, Decimal::ZERO);
        assert!(!can_cover_zero);
        assert_eq!(rec_zero, Decimal::ZERO);

        // Donor shelf 30, demand 4, safety stock 12 -> 14 transferable covers 10 shortage.
        let (net_full, can_cover_full, rec_full) = compute_sibling_rescue_availability(
            Decimal::from(30),
            Decimal::ZERO,
            Decimal::from(4),
            Decimal::from(12),
            Decimal::from(10),
        );
        assert_eq!(net_full, Decimal::from(14));
        assert!(can_cover_full);
        assert_eq!(rec_full, Decimal::from(10));
    }

    #[test]
    fn get_md04_sibling_rescue_preserves_donor_safety_stock() {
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

        let resp = get_md04(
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

        let rows = resp["other_plants_availability"].as_array().unwrap();
        let p200_row = rows
            .iter()
            .find(|r| r["plant_id"] == "P200")
            .expect("P200 sibling availability row");
        assert_eq!(p200_row["safety_stock_qty"], "12");
        assert_eq!(p200_row["net_available_qty"], "4");
        assert_eq!(p200_row["can_cover_shortage"], false);
        assert_eq!(p200_row["recommended_expedite_qty"], "4");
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
