//! Live tenant hydration for multi-plant MRP and finite-capacity APS planning.
//!
//! Reads live inventory positions, master records, open orders, reservations,
//! forecasts, source lists, quota arrangements, firmed planned orders, and
//! maintenance outages directly from `TenantDb` and `MasterStore`.

mod helpers;

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, ErpResult, EventFilter, EventStore, PartId, PlantId,
    Qty, Unit,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    BomRecord, CompanyRecord, EntityKind, ItemRecord, MasterStore,
    PlannedOrderKind as MasterPlannedOrderKind, PlannedOrderRecord, PlannedOrderStatus,
    PlanningStrategy as MasterPlanningStrategy, PlantMrpSettings, PlantRecord,
    PurchaseOrderRecord, PurchaseOrderStatus, PurchaseRequisitionRecord, PurchaseRequisitionStatus,
    RoutingRecord, SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus, StoredEntity,
    WorkCenterRecord, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mrp::sap_extensions::{
    BatchExpiryRecord, DateEffectiveBomEdge, QuotaArrangement, SourceListEntry,
};
use bomcad_mrp::{
    ApsConfig, DemandSource, DependentReservation, IndependentDemand, MakeOrBuyV2, MrpPartV2,
    MrpV2Input, PlannedOrder, PlannedOrderKind, PlanningSegment, PlanningStrategy, PlantBomEdge,
    PlantPartKey, PmBreakdownOutage, ScheduledReceipt, SupplySource,
};
use bomcad_ops::{
    OpsEngine, Routing, RoutingId, WorkCenter, WorkCenterExtensions, WorkCenterId, WorkCenterKind,
    WorkOrder, WorkOrderId, WorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{PoStatus, PurchaseOrder};
use bomcad_sales::{SalesOrder, SalesOrderStatus as CoreSalesOrderStatus};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;

use serde_json::Value;

pub(crate) use helpers::{
    ensure_master_schema, list_all_master, list_all_master_stored, master_routing_to_ops,
    master_wc_to_ops, parse_planning_segment,
};
use helpers::{
    bom_uses_date_effective_features, is_non_stock_po_category,
    parse_iso_date, parse_pm_outages, parse_quota_items_from_payload,
    select_active_boms_by_parent_plant,
};

/// Live planning snapshot hydrated from `TenantDb` and `MasterStore`.
pub struct HydratedTenantMrp {
    pub company: CompanyCode,
    pub default_plant: PlantId,
    pub currency: Currency,
    pub mrp_input: MrpV2Input,
    pub aps_config: Option<ApsConfig>,
    pub pm_outages: Vec<PmBreakdownOutage>,
    pub excluded_q_stock_count: usize,
    pub items_by_id: BTreeMap<PartId, ItemRecord>,
    pub master_pos: Vec<PurchaseOrderRecord>,
    pub master_sos: Vec<SalesOrderRecord>,
    pub master_wcs: Vec<WorkCenterRecord>,
    pub master_routings: Vec<RoutingRecord>,
    pub active_boms: BTreeMap<(PartId, PlantId), Vec<BomRecord>>,
    pub plants: Vec<PlantRecord>,
    pub wo_priority_by_id: BTreeMap<String, (String, bool)>,
    pub cm25_wc_overrides: BTreeMap<(String, u32), WorkCenterId>,
}

/// Hydrates live multi-plant MRP inputs and optional APS config from a tenant database.
pub fn hydrate_live_tenant_mrp(
    db: &TenantDb,
    company: &CompanyCode,
    requested_plant: Option<&str>,
    planning_date: NaiveDate,
    store_override: Option<&dyn EventStore>,
) -> ErpResult<HydratedTenantMrp> {
    let store: &dyn EventStore = store_override.unwrap_or(db);
    let plan_year = planning_date.year();

    let company_rec = db.with_reader(|conn| {
        if !bomcad_master::has_master_schema(conn)? {
            return Ok(None);
        }
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
    })?;
    let currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);

    let mut plants = list_all_master::<PlantRecord>(db, company)?;
    plants.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
    let default_plant = requested_plant
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));

    let mut plant_calendars: BTreeMap<PlantId, BusinessCalendar> = BTreeMap::new();
    for pl in &plants {
        let cal = BusinessCalendar::from_code(&pl.calendar_code, &pl.country_iso2, plan_year);
        plant_calendars.insert(pl.plant_id.clone(), cal);
    }
    let default_calendar = plant_calendars
        .get(&default_plant)
        .cloned()
        .unwrap_or_else(|| BusinessCalendar::from_code("STD", "", plan_year));

    let items = list_all_master::<ItemRecord>(db, company)?;
    let boms = list_all_master::<BomRecord>(db, company)?;
    let master_sos = list_all_master::<SalesOrderRecord>(db, company)?;
    let master_pos_stored = list_all_master_stored::<PurchaseOrderRecord>(db, company)?;
    let master_wos_stored = list_all_master_stored::<WorkOrderRecord>(db, company)?;
    let master_prs = list_all_master::<PurchaseRequisitionRecord>(db, company)?;
    let master_plos = list_all_master::<PlannedOrderRecord>(db, company)?;
    let master_wcs = list_all_master::<WorkCenterRecord>(db, company)?;
    let master_routings = list_all_master::<RoutingRecord>(db, company)?;

    let master_pos: Vec<PurchaseOrderRecord> = master_pos_stored
        .iter()
        .map(|s| s.data.clone())
        .collect();

    let mut mrp_input = MrpV2Input::new(planning_date, default_calendar.clone());
    mrp_input.isolate_wbs_segments = true;
    mrp_input.plant_calendars = plant_calendars.clone();

    let active_boms = select_active_boms_by_parent_plant(&boms, planning_date);
    let mut bom_parents_by_plant: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    let mut phantom_children_from_bom: BTreeSet<(PartId, PlantId)> = BTreeSet::new();

    for ((parent_id, plant_id), bom_list) in &active_boms {
        bom_parents_by_plant.insert((parent_id.clone(), plant_id.clone()));
        let use_date_effective = bom_uses_date_effective_features(bom_list);

        for bom in bom_list {
            let base_qty = if bom.base_qty > Decimal::ZERO {
                bom.base_qty
            } else {
                Decimal::ONE
            };
            for (idx, line) in bom.lines.iter().enumerate() {
                if line.is_optional || line.qty_per.is_zero() {
                    continue;
                }
                if line.is_phantom {
                    phantom_children_from_bom
                        .insert((line.component_item_id.clone(), bom.plant_id.clone()));
                }
                let raw_qty = line.usage(base_qty).normalize();
                let effective_qty = if line.is_by_product && raw_qty > Decimal::ZERO {
                    -raw_qty
                } else {
                    raw_qty
                };
                let scrap_rate = if effective_qty < Decimal::ZERO {
                    Decimal::ZERO
                } else {
                    bomcad_mrp::scrap_fraction(line.component_scrap_pct)
                };

                if use_date_effective {
                    let eff_from = line.effective_from.or(bom.valid_from);
                    let eff_to = line.effective_to.or(bom.valid_to);
                    let alt_group = line
                        .alt_group
                        .as_deref()
                        .map(str::trim)
                        .filter(|g| !g.is_empty())
                        .map(ToOwned::to_owned);
                    mrp_input.date_effective_bom.push(DateEffectiveBomEdge {
                        plant: bom.plant_id.clone(),
                        parent: bom.parent_item_id.clone(),
                        child: line.component_item_id.clone(),
                        item_no: Some(format!("{:04}", (idx + 1) * 10)),
                        fixed_qty: line.fixed_qty,
                        qty_per: effective_qty,
                        scrap_rate,
                        valid_from: eff_from,
                        valid_to: eff_to,
                        is_phantom: line.is_phantom,
                        alt_item_group: alt_group,
                        alt_priority: Some((idx + 1) as u32),
                        alt_strategy: None,
                        usage_prob_pct: line.usage_probability_pct,
                        eco_number: None,
                    });
                } else {
                    mrp_input.plant_bom_edges.push(PlantBomEdge {
                        plant: bom.plant_id.clone(),
                        parent: bom.parent_item_id.clone(),
                        child: line.component_item_id.clone(),
                        fixed_qty: line.fixed_qty,
                        qty_per: effective_qty,
                        scrap_rate,
                    });
                }
            }
        }
    }

    let mut items_by_id: BTreeMap<PartId, ItemRecord> = BTreeMap::new();
    let mut registered_part_plants: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    for item in items {
        if item.plant_mrp.is_empty() {
            let plant = default_plant.clone();
            let has_bom = bom_parents_by_plant.contains(&(item.id.clone(), plant.clone()));
            let mut part = MrpPartV2::from_master(&item, &plant, &PlantMrpSettings::default(), has_bom);
            if phantom_children_from_bom.contains(&(item.id.clone(), plant.clone())) {
                part.is_phantom = true;
            }
            mrp_input.parts.push(part);
            registered_part_plants.insert((item.id.clone(), plant));
        } else {
            for (plant_str, settings) in &item.plant_mrp {
                let plant = PlantId::new(plant_str);
                if let Some(cal_code) = settings
                    .planning_calendar
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    mrp_input
                        .plant_calendars
                        .entry(plant.clone())
                        .or_insert_with(|| BusinessCalendar::from_code(cal_code, "", plan_year));
                }
                let has_bom = bom_parents_by_plant.contains(&(item.id.clone(), plant.clone()));
                let mut part = MrpPartV2::from_master(&item, &plant, settings, has_bom);
                if phantom_children_from_bom.contains(&(item.id.clone(), plant.clone())) {
                    part.is_phantom = true;
                }
                mrp_input.parts.push(part);
                registered_part_plants.insert((item.id.clone(), plant));
            }
        }
        items_by_id.insert(item.id.clone(), item);
    }

    let mut ensure_part_in_plant = |pid: &PartId, plant: &PlantId, is_parent: bool| {
        if registered_part_plants.insert((pid.clone(), plant.clone())) {
            if let Some(item) = items_by_id.get(pid) {
                let settings = item
                    .plant_mrp
                    .get(plant.as_str())
                    .cloned()
                    .unwrap_or_default();
                let mut part = MrpPartV2::from_master(item, plant, &settings, is_parent);
                if phantom_children_from_bom.contains(&(pid.clone(), plant.clone())) {
                    part.is_phantom = true;
                }
                mrp_input.parts.push(part);
            } else {
                let mut part = MrpPartV2::new(
                    pid.clone(),
                    plant.clone(),
                    if is_parent {
                        MakeOrBuyV2::Make
                    } else {
                        MakeOrBuyV2::Buy
                    },
                    5,
                    Decimal::ZERO,
                );
                if phantom_children_from_bom.contains(&(pid.clone(), plant.clone())) {
                    part.is_phantom = true;
                }
                mrp_input.parts.push(part);
            }
        }
    };
    for edge in &mrp_input.plant_bom_edges {
        ensure_part_in_plant(&edge.parent, &edge.plant, true);
        ensure_part_in_plant(&edge.child, &edge.plant, false);
    }
    for edge in &mrp_input.date_effective_bom {
        ensure_part_in_plant(&edge.parent, &edge.plant, true);
        ensure_part_in_plant(&edge.child, &edge.plant, false);
    }

    let ledger = StockLedger::project(store, company)?;
    let mut proj_vfdat_map: BTreeMap<(PlantId, PartId, String), NaiveDate> = BTreeMap::new();
    if let Ok(proj_rows) = db.query_stock_positions(company, None, None) {
        for r in proj_rows {
            if let Some(vfdat) = parse_iso_date(r.vfdat.as_deref()) {
                proj_vfdat_map.insert(
                    (PlantId::new(&r.plant), PartId::new(&r.part_id), r.lot_id),
                    vfdat,
                );
            }
        }
    }
    for ((co, pl, pid, lot), dates) in &ledger.batch_dates {
        if co == company
            && let Some(vfdat) = dates.vfdat
        {
            proj_vfdat_map.insert((pl.clone(), pid.clone(), lot.0.clone()), vfdat);
        }
    }

    let mut excluded_q_stock_count = 0usize;
    let mut unrestricted_batch_candidates: BTreeMap<(PartId, PlantId), Vec<BatchExpiryRecord>> =
        BTreeMap::new();
    let mut nodes_with_vfdat: BTreeSet<(PartId, PlantId)> = BTreeSet::new();

    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO {
            continue;
        }
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                let node = (pos.key.part_id.clone(), pos.key.plant.clone());
                *mrp_input
                    .plant_initial_stock
                    .entry(node.clone())
                    .or_insert(Decimal::ZERO) += pos.on_hand;

                let lot_str = pos
                    .key
                    .lot_id
                    .as_ref()
                    .map(|l| l.0.clone())
                    .unwrap_or_default();
                let vfdat = proj_vfdat_map
                    .get(&(pos.key.plant.clone(), pos.key.part_id.clone(), lot_str.clone()))
                    .copied();
                if vfdat.is_some() {
                    nodes_with_vfdat.insert(node.clone());
                }
                let batch_id = if !lot_str.is_empty() {
                    lot_str
                } else {
                    format!("UNLOT-{}", pos.key.storage_location.as_str())
                };
                unrestricted_batch_candidates
                    .entry(node)
                    .or_default()
                    .push(BatchExpiryRecord {
                        part_id: pos.key.part_id.clone(),
                        plant: pos.key.plant.clone(),
                        storage_location: pos.key.storage_location.as_str().to_string(),
                        batch_id,
                        unrestricted_qty: pos.on_hand,
                        quality_qty: Decimal::ZERO,
                        blocked_qty: Decimal::ZERO,
                        vfdat,
                        heat_lot: None,
                        mill_cert_url: None,
                    });
            }
            StockBucket::ProjectQStock(wbs) => {
                excluded_q_stock_count += 1;
                let seg_key = PlantPartKey::project_wbs(
                    pos.key.part_id.clone(),
                    pos.key.plant.clone(),
                    wbs.as_str(),
                );
                *mrp_input
                    .segment_initial_stock
                    .entry(seg_key)
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::SalesOrderEStock { sales_order_id } => {
                let seg_key = PlantPartKey::sales_order(
                    pos.key.part_id.clone(),
                    pos.key.plant.clone(),
                    sales_order_id.as_str(),
                );
                *mrp_input
                    .segment_initial_stock
                    .entry(seg_key)
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::AtSubcontractor { vendor_id } => {
                *mrp_input
                    .subcontractor_stock
                    .entry((
                        pos.key.part_id.clone(),
                        pos.key.plant.clone(),
                        vendor_id.clone(),
                    ))
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::InTransit => {
                *mrp_input
                    .in_transit_stock
                    .entry((pos.key.part_id.clone(), pos.key.plant.clone()))
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::Quarantine
            | StockBucket::Blocked
            | StockBucket::VendorConsignmentKStock { .. }
            | StockBucket::CustomerReturns => {}
        }
    }

    for node in nodes_with_vfdat {
        if let Some(batches) = unrestricted_batch_candidates.remove(&node) {
            mrp_input.batch_stock.extend(batches);
        }
    }

    let master_po_by_id: BTreeMap<String, &StoredEntity<PurchaseOrderRecord>> = master_pos_stored
        .iter()
        .map(|s| (s.data.id.clone(), s))
        .collect();
    let mut seen_po_ids: BTreeSet<String> = BTreeSet::new();
    let po_events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    })?;
    let mut po_last_event_at: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    for ev in &po_events {
        let entry = po_last_event_at
            .entry(ev.aggregate_id.clone())
            .or_insert(ev.recorded_at);
        if ev.recorded_at > *entry {
            *entry = ev.recorded_at;
        }
    }
    for (po_id, last_ev_at) in &po_last_event_at {
        if let Ok(po) = PurchaseOrder::replay_from_store_for_company(store, company, po_id) {
            seen_po_ids.insert(po.id.clone());
            let master_stored = master_po_by_id.get(&po.id).copied();
            let master_excluded = master_stored.is_some_and(|m| {
                matches!(
                    m.data.status,
                    PurchaseOrderStatus::Draft
                        | PurchaseOrderStatus::Cancelled
                        | PurchaseOrderStatus::Closed
                        | PurchaseOrderStatus::Received
                )
            });
            if master_excluded
                || !matches!(
                    po.status,
                    PoStatus::Approved | PoStatus::PartiallyReceived
                )
            {
                continue;
            }
            let master_is_newer = master_stored.is_some_and(|m| m.updated_at > *last_ev_at);
            for line in &po.lines {
                let m_line = master_stored.and_then(|m| {
                    m.data
                        .lines
                        .iter()
                        .find(|ml| ml.line_no == line.line_no || ml.item_id == line.part_id)
                });
                if m_line.is_some_and(|ml| is_non_stock_po_category(&ml.item_category)) {
                    continue;
                }
                let ordered = if master_is_newer {
                    m_line.map(|ml| ml.qty_ordered).unwrap_or(line.ordered_qty)
                } else {
                    line.ordered_qty
                };
                let received = m_line
                    .map(|ml| ml.qty_received.max(line.received_qty))
                    .unwrap_or(line.received_qty);
                let open_qty = (ordered - received).max(Decimal::ZERO);
                if open_qty <= Decimal::ZERO {
                    continue;
                }
                let due_date = if master_is_newer {
                    m_line
                        .and_then(|ml| ml.vendor_confirmed_date.or(ml.vendor_promise_date))
                        .or_else(|| {
                            master_stored
                                .and_then(|m| m.data.vendor_confirmed_date.or(m.data.expected_date))
                        })
                        .or(line.expected_delivery)
                        .unwrap_or(planning_date)
                } else {
                    line.expected_delivery
                        .or_else(|| {
                            m_line.and_then(|ml| ml.vendor_confirmed_date.or(ml.vendor_promise_date))
                        })
                        .or_else(|| {
                            master_stored
                                .and_then(|m| m.data.vendor_confirmed_date.or(m.data.expected_date))
                        })
                        .unwrap_or(planning_date)
                };
                let rcpt_id = format!("{}-L{}", po.id, line.line_no);
                if let Some(ref wbs) = line.wbs_id {
                    mrp_input.receipt_segments.insert(
                        rcpt_id.clone(),
                        PlanningSegment::ProjectWbs(wbs.as_str().to_string()),
                    );
                }
                mrp_input.scheduled_receipts.push(ScheduledReceipt {
                    id: rcpt_id,
                    part_id: line.part_id.clone(),
                    plant: po.plant.clone(),
                    source: SupplySource::PurchaseOrder,
                    due_date,
                    qty: open_qty,
                });
            }
        }
    }
    for po in &master_pos {
        if seen_po_ids.contains(&po.id)
            || !matches!(
                po.status,
                PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived
            )
        {
            continue;
        }
        for line in &po.lines {
            if is_non_stock_po_category(&line.item_category) {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            mrp_input.scheduled_receipts.push(ScheduledReceipt {
                id: format!("{}-L{}", po.id, line.line_no),
                part_id: line.item_id.clone(),
                plant: po.plant_id.clone(),
                source: SupplySource::PurchaseOrder,
                due_date: line
                    .vendor_confirmed_date
                    .or(line.vendor_promise_date)
                    .or(po.vendor_confirmed_date)
                    .or(po.expected_date)
                    .unwrap_or(planning_date),
                qty: open_qty,
            });
        }
    }

    let plo_segment_by_id: BTreeMap<&str, &str> = master_plos
        .iter()
        .filter_map(|p| p.segment.as_deref().map(|s| (p.id.as_str(), s)))
        .collect();
    for pr in &master_prs {
        if !matches!(
            pr.status,
            PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
        ) || pr.converted_po_id.is_some()
            || pr.qty <= Decimal::ZERO
            || is_non_stock_po_category(&pr.item_category)
            || pr.item_id.as_str().trim().is_empty()
        {
            continue;
        }
        if let Some(ref src_plo) = pr.source_planned_order_id
            && let Some(&seg_str) = plo_segment_by_id.get(src_plo.as_str())
        {
            let seg = parse_planning_segment(Some(seg_str));
            if !seg.is_unrestricted() {
                mrp_input.receipt_segments.insert(pr.id.clone(), seg);
            }
        }
        mrp_input.scheduled_receipts.push(ScheduledReceipt {
            id: pr.id.clone(),
            part_id: pr.item_id.clone(),
            plant: pr.plant_id.clone(),
            source: SupplySource::PurchaseRequisition,
            due_date: pr.needed_date,
            qty: pr.qty,
        });
    }

    let sto_rows = db.list_stos(company, None, None)?;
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
        let due_date = parse_iso_date(sto.due_date.as_deref()).unwrap_or(planning_date);
        let seg = parse_planning_segment(sto.segment.as_deref());
        if !seg.is_unrestricted() {
            mrp_input
                .receipt_segments
                .insert(sto.sto_id.clone(), seg.clone());
        }
        let route = bomcad_ops::service::transfers::TransferRoute::new(
            &plants, items_by_id.get(&part_id), sup_plant.as_str(), recv_plant.as_str(), planning_date,
        );
        for (due_date, qty) in route.receipts(planning_date, due_date, open_qty, effective_in_transit) {
            mrp_input.scheduled_receipts.push(ScheduledReceipt {
                id: sto.sto_id.clone(),
                part_id: part_id.clone(),
                plant: recv_plant.clone(),
                source: SupplySource::StockTransferOrder,
                due_date,
                qty,
            });
        }
        if effective_in_transit > Decimal::ZERO
            && let Some(it_qty) = mrp_input
                .in_transit_stock
                .get_mut(&(part_id.clone(), recv_plant.clone()))
        {
            *it_qty = (*it_qty - effective_in_transit).max(Decimal::ZERO);
        }
        let unshipped = (open_qty - effective_in_transit).max(Decimal::ZERO);
        if unshipped > Decimal::ZERO && sup_plant != recv_plant {
            let ship_date = route.ship_by(due_date);
            mrp_input.wo_reservations.push(DependentReservation {
                source: bomcad_mrp::ReservationSource::Transfer {
                    transfer_id: sto.sto_id.clone(),
                },
                part_id,
                plant: sup_plant,
                segment: seg,
                required_date: ship_date,
                open_qty: unshipped,
            });
        }
    }
    mrp_input.in_transit_stock.retain(|_, q| *q > Decimal::ZERO);

    let mut ops_replay = OpsEngine::new("mrp-hydrate");
    ops_replay.replay_orders_from_store(store, Some(company))?;
    let wo_events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("wo".to_string()),
        ..Default::default()
    })?;
    let mut wo_last_event_at: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    for ev in &wo_events {
        let entry = wo_last_event_at
            .entry(ev.aggregate_id.clone())
            .or_insert(ev.recorded_at);
        if ev.recorded_at > *entry {
            *entry = ev.recorded_at;
        }
    }

    let master_wo_by_id: BTreeMap<String, &StoredEntity<WorkOrderRecord>> = master_wos_stored
        .iter()
        .map(|s| (s.data.id.clone(), s))
        .collect();
    let wo_priority_by_id: BTreeMap<String, (String, bool)> = master_wos_stored
        .iter()
        .map(|s| {
            let is_rush = s.data.is_rush || s.data.priority.eq_ignore_ascii_case("rush");
            let priority = if is_rush {
                "rush".to_string()
            } else if s.data.priority.trim().is_empty() {
                "normal".to_string()
            } else {
                s.data.priority.clone()
            };
            (s.data.id.clone(), (priority, is_rush))
        })
        .collect();
    let mut seen_wo_ids: BTreeSet<String> = BTreeSet::new();
    let mut open_work_orders: Vec<WorkOrder> = Vec::new();

    for (wo_id_key, wo) in ops_replay.work_orders() {
        seen_wo_ids.insert(wo_id_key.0.clone());
        let master_stored = master_wo_by_id.get(&wo_id_key.0).copied();
        let master_closed = master_stored.is_some_and(|m| {
            matches!(
                m.data.status,
                MasterWorkOrderStatus::Completed
                    | MasterWorkOrderStatus::Closed
                    | MasterWorkOrderStatus::Cancelled
            )
        });
        if ops_replay.is_order_cancelled(wo_id_key)
            || !wo.status.is_open_for_scheduling()
            || master_closed
        {
            continue;
        }
        let last_ev = wo_last_event_at.get(&wo_id_key.0).copied();
        let master_is_newer = master_stored
            .zip(last_ev)
            .is_some_and(|(m, ev_ts)| m.updated_at > ev_ts);

        let ops_open = ops_replay.remaining_good_qty_to_deliver(wo_id_key);
        let open_qty = match master_stored {
            Some(m) => {
                let m_open = (m.data.qty_ordered - m.data.qty_completed - m.data.qty_scrapped
                    + m.data.qty_remake)
                    .max(Decimal::ZERO);
                if master_is_newer {
                    m_open
                } else {
                    ops_open.min(m_open)
                }
            }
            None => ops_open,
        };
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let planned_start = if master_is_newer {
            master_stored
                .map(|m| m.data.start_date)
                .unwrap_or(wo.planned_start)
        } else {
            wo.planned_start
        };
        let planned_due = if master_is_newer {
            master_stored
                .map(|m| m.data.due_date)
                .unwrap_or(wo.planned_due)
        } else {
            wo.planned_due
        };

        let wo_segment = if let Some(wbs) = wo
            .wbs_id
            .as_ref()
            .or_else(|| master_stored.and_then(|m| m.data.wbs_id.as_ref()))
        {
            PlanningSegment::ProjectWbs(wbs.as_str().to_string())
        } else if let Some(so_id) = master_stored.and_then(|m| m.data.sales_order_id.as_ref()) {
            let is_mto = items_by_id
                .get(&wo.part_id)
                .and_then(|it| it.plant_mrp.get(wo.plant.as_str()))
                .is_some_and(|s| {
                    matches!(s.planning_strategy, MasterPlanningStrategy::MakeToOrder20)
                });
            if is_mto {
                PlanningSegment::SalesOrderMto(so_id.clone())
            } else {
                PlanningSegment::PlantUnrestricted
            }
        } else {
            PlanningSegment::PlantUnrestricted
        };

        if !wo_segment.is_unrestricted() {
            mrp_input
                .receipt_segments
                .insert(wo.id.0.clone(), wo_segment.clone());
        }
        mrp_input.scheduled_receipts.push(ScheduledReceipt {
            id: wo.id.0.clone(),
            part_id: wo.part_id.clone(),
            plant: wo.plant.clone(),
            source: SupplySource::WorkOrder,
            due_date: planned_due,
            qty: open_qty,
        });

        let master_components = master_stored
            .map(|m| m.data.components.as_slice())
            .filter(|c| !c.is_empty());
        if let Some(components) = master_components {
            for comp in components {
                let open_res = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
                if open_res > Decimal::ZERO {
                    mrp_input.wo_reservations.push(DependentReservation {
                        source: bomcad_mrp::ReservationSource::WorkOrder {
                            reservation_id: format!("RES-{}-{}", wo.id.0, comp.part_id.0),
                            work_order_id: wo.id.0.clone(),
                        },
                        part_id: comp.part_id.clone(),
                        plant: wo.plant.clone(),
                        segment: wo_segment.clone(),
                        required_date: planned_start,
                        open_qty: open_res,
                    });
                }
            }
        } else {
            for res in &wo.reservations {
                let open_res = res.remaining_qty();
                if open_res > Decimal::ZERO {
                    mrp_input.wo_reservations.push(DependentReservation {
                        source: bomcad_mrp::ReservationSource::WorkOrder {
                            reservation_id: format!("RES-{}-{}", wo.id.0, res.part_id.0),
                            work_order_id: wo.id.0.clone(),
                        },
                        part_id: res.part_id.clone(),
                        plant: wo.plant.clone(),
                        segment: wo_segment.clone(),
                        required_date: planned_start,
                        open_qty: open_res,
                    });
                }
            }
        }

        let mut aps_wo = wo.clone();
        if let Some(m) = master_stored
            && m.data.qty_ordered > Decimal::ZERO
        {
            aps_wo.planned_qty.value = m.data.qty_ordered + m.data.qty_remake;
            aps_wo.completed_qty = aps_wo.completed_qty.max(m.data.qty_completed);
            aps_wo.scrapped_qty = aps_wo.scrapped_qty.max(m.data.qty_scrapped);
        }
        aps_wo.planned_start = planned_start;
        aps_wo.planned_due = planned_due;
        open_work_orders.push(aps_wo);
    }

    for stored_wo in &master_wos_stored {
        let wo = &stored_wo.data;
        if seen_wo_ids.contains(&wo.id)
            || !matches!(
                wo.status,
                MasterWorkOrderStatus::Planned
                    | MasterWorkOrderStatus::Released
                    | MasterWorkOrderStatus::InProgress
            )
        {
            continue;
        }
        let open_qty =
            (wo.qty_ordered - wo.qty_completed - wo.qty_scrapped + wo.qty_remake).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let wo_segment = if let Some(ref wbs) = wo.wbs_id {
            PlanningSegment::ProjectWbs(wbs.as_str().to_string())
        } else if let Some(ref so_id) = wo.sales_order_id {
            let is_mto = items_by_id
                .get(&wo.item_id)
                .and_then(|it| it.plant_mrp.get(wo.plant_id.as_str()))
                .is_some_and(|s| {
                    matches!(s.planning_strategy, MasterPlanningStrategy::MakeToOrder20)
                });
            if is_mto {
                PlanningSegment::SalesOrderMto(so_id.clone())
            } else {
                PlanningSegment::PlantUnrestricted
            }
        } else {
            PlanningSegment::PlantUnrestricted
        };
        if !wo_segment.is_unrestricted() {
            mrp_input
                .receipt_segments
                .insert(wo.id.clone(), wo_segment.clone());
        }
        mrp_input.scheduled_receipts.push(ScheduledReceipt {
            id: wo.id.clone(),
            part_id: wo.item_id.clone(),
            plant: wo.plant_id.clone(),
            source: SupplySource::WorkOrder,
            due_date: wo.due_date,
            qty: open_qty,
        });
        for comp in &wo.components {
            let open_res = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
            if open_res > Decimal::ZERO {
                mrp_input.wo_reservations.push(DependentReservation {
                    source: bomcad_mrp::ReservationSource::WorkOrder {
                        reservation_id: format!("RES-{}-{}", wo.id, comp.part_id.0),
                        work_order_id: wo.id.clone(),
                    },
                    part_id: comp.part_id.clone(),
                    plant: wo.plant_id.clone(),
                    segment: wo_segment.clone(),
                    required_date: wo.start_date,
                    open_qty: open_res,
                });
            }
        }
        let unit = items_by_id
            .get(&wo.item_id)
            .map(|i| i.base_unit)
            .unwrap_or(Unit::Ea);
        let std_cost = items_by_id
            .get(&wo.item_id)
            .map(|i| i.standard_unit_cost_6dp)
            .unwrap_or(Decimal::ZERO);
        open_work_orders.push(WorkOrder {
            id: WorkOrderId::new(&wo.id),
            company: wo.company.clone(),
            plant: wo.plant_id.clone(),
            part_id: wo.item_id.clone(),
            revision: wo.revision.clone(),
            planned_qty: Qty::new(wo.qty_ordered + wo.qty_remake, unit),
            completed_qty: wo.qty_completed,
            scrapped_qty: wo.qty_scrapped,
            status: match wo.status {
                MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
                MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
                MasterWorkOrderStatus::InProgress => WorkOrderStatus::InProgress,
                _ => WorkOrderStatus::Released,
            },
            routing_id: RoutingId::new(
                wo.routing_id
                    .clone()
                    .unwrap_or_else(|| format!("RT-{}", wo.item_id.as_str())),
            ),
            wbs_id: wo.wbs_id.clone(),
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: std_cost,
            planned_start: wo.start_date,
            planned_due: wo.due_date,
            actual_start: None,
            actual_finish: None,
            git_commit: wo.cad_commit.clone(),
            reservations: Vec::new(),
            confirmations: Vec::new(),
            wip_material_cost: wo.actual_material_cost,
            wip_labor_cost: wo.actual_labor_cost,
            wip_machine_cost: wo.actual_overhead_cost,
            wip_scrapped_cost: wo.actual_scrap_cost,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        });
    }

    let mut seen_so_ids: BTreeSet<String> = BTreeSet::new();
    let so_events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("so".to_string()),
        ..Default::default()
    })?;
    let so_agg_ids: BTreeSet<String> = so_events.into_iter().map(|e| e.aggregate_id).collect();
    let mut ev_so_by_id: BTreeMap<String, SalesOrder> = BTreeMap::new();
    for so_id in so_agg_ids {
        if let Ok(so) = SalesOrder::replay_from_store_for_company(store, company, &so_id) {
            ev_so_by_id.insert(so.id.clone(), so);
        }
    }

    let register_demand_part = |part_id: &PartId,
                                plant: &PlantId,
                                registered: &mut BTreeSet<(PartId, PlantId)>,
                                input: &mut MrpV2Input| {
        if registered.insert((part_id.clone(), plant.clone())) {
            if let Some(it) = items_by_id.get(part_id) {
                let settings = it
                    .plant_mrp
                    .get(plant.as_str())
                    .cloned()
                    .unwrap_or_default();
                let has_bom = bom_parents_by_plant.contains(&(part_id.clone(), plant.clone()));
                input
                    .parts
                    .push(MrpPartV2::from_master(it, plant, &settings, has_bom));
            } else {
                input.parts.push(MrpPartV2::new(
                    part_id.clone(),
                    plant.clone(),
                    MakeOrBuyV2::Make,
                    5,
                    Decimal::ZERO,
                ));
            }
        }
    };

    // Reconcile MasterStore orders first so MasterStore edits (SKU, qty, per-line plant,
    // requested_date, terminal status) supersede stale EventStore copies while preserving the
    // highest recorded shipped quantity across both stores.
    for so in &master_sos {
        seen_so_ids.insert(so.id.clone());
        let ev_so = ev_so_by_id.get(&so.id);
        let master_terminal = matches!(
            so.status,
            SalesOrderStatus::Cancelled
                | SalesOrderStatus::Closed
                | SalesOrderStatus::Shipped
                | SalesOrderStatus::Invoiced
        );
        let ev_terminal = ev_so.is_some_and(|e| {
            matches!(
                e.status,
                CoreSalesOrderStatus::Cancelled
                    | CoreSalesOrderStatus::Closed
                    | CoreSalesOrderStatus::Shipped
                    | CoreSalesOrderStatus::Invoiced
            )
        });
        if master_terminal || ev_terminal {
            continue;
        }
        for line in &so.lines {
            let ev_shipped = ev_so
                .and_then(|e| {
                    e.lines
                        .iter()
                        .find(|el| el.line_no == line.line_no && el.part_id == line.item_id)
                })
                .map(|el| el.shipped_qty)
                .unwrap_or(Decimal::ZERO);
            let shipped_qty = ev_shipped.max(line.qty_shipped);
            let open_qty = (line.qty_ordered - shipped_qty).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            let line_plant = master_so_line_plant(so, line);
            register_demand_part(
                &line.item_id,
                &line_plant,
                &mut registered_part_plants,
                &mut mrp_input,
            );
            mrp_input.independent_demands.push(IndependentDemand {
                id: format!("{}-L{}", so.id, line.line_no),
                part_id: line.item_id.clone(),
                plant: line_plant,
                source: match &line.wbs_id {
                    Some(wbs) => DemandSource::Wbs(wbs.clone()),
                    None => DemandSource::SalesOrder,
                },
                due_date: line
                    .requested_date
                    .or(so.requested_date)
                    .unwrap_or(so.order_date),
                qty: open_qty,
            });
        }
    }

    // Hydrate EventStore-only sales orders unless they were archived in MasterStore.
    for (so_id, so) in &ev_so_by_id {
        if seen_so_ids.contains(so_id) {
            continue;
        }
        let archived_in_master = db.with_reader(|conn| {
            Ok(bomcad_master::has_master_schema(conn)?
                && MasterStore::get_raw(conn, EntityKind::SalesOrder, so_id)?
                .is_some_and(|r| r.company == *company && r.status.eq_ignore_ascii_case("archived")))
        })?;
        if archived_in_master {
            continue;
        }
        if matches!(
            so.status,
            CoreSalesOrderStatus::Created
                | CoreSalesOrderStatus::Allocated
                | CoreSalesOrderStatus::PartiallyShipped
        ) {
            for line in &so.lines {
                let open_qty = line.open_to_ship();
                if open_qty <= Decimal::ZERO {
                    continue;
                }
                let line_plant = line
                    .source_plant
                    .clone()
                    .unwrap_or_else(|| so.plant.clone());
                register_demand_part(
                    &line.part_id,
                    &line_plant,
                    &mut registered_part_plants,
                    &mut mrp_input,
                );
                mrp_input.independent_demands.push(IndependentDemand {
                    id: format!("{}-L{}", so.id, line.line_no),
                    part_id: line.part_id.clone(),
                    plant: line_plant,
                    source: match &line.wbs_id {
                        Some(wbs) => DemandSource::Wbs(wbs.clone()),
                        None => DemandSource::SalesOrder,
                    },
                    due_date: line.promised_date.unwrap_or(so.requested_delivery_date),
                    qty: open_qty,
                });
            }
        }
    }

    let pir_rows = db.list_mrp_pirs(company, None, None)?;
    for pir in pir_rows {
        if !pir.active {
            continue;
        }
        let qty = pir
            .qty_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let consumed = pir
            .consumed_qty_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let open_qty = (qty - consumed).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let Some(period_date) = parse_iso_date(Some(&pir.period_date)) else {
            continue;
        };
        let part_id = PartId::new(&pir.part_id);
        let plant_id = PlantId::new(&pir.plant);
        let mode = pir.consumption_mode.trim().to_ascii_lowercase();
        let (bwd, fwd) = match mode.as_str() {
            "1" | "backward" | "backward_only" => (i64::from(pir.bwd_days), 0),
            "3" | "forward" | "forward_only" => (0, i64::from(pir.fwd_days)),
            "0" | "none" => (0, 0),
            _ => (i64::from(pir.bwd_days), i64::from(pir.fwd_days)),
        };
        for p in &mut mrp_input.parts {
            if p.part_id == part_id
                && p.plant == plant_id
                && matches!(
                    p.planning_strategy,
                    PlanningStrategy::PlanningWithFinalAssembly40 { .. }
                )
            {
                p.planning_strategy = PlanningStrategy::PlanningWithFinalAssembly40 {
                    backward_days: bwd,
                    forward_days: fwd,
                };
            }
        }
        mrp_input.independent_demands.push(IndependentDemand {
            id: pir.pir_id,
            part_id,
            plant: plant_id,
            source: DemandSource::Forecast,
            due_date: period_date,
            qty: open_qty,
        });
    }

    for sl in db.list_mrp_source_lists(company, None, None)? {
        mrp_input.source_list.push(SourceListEntry {
            part_id: PartId::new(&sl.part_id),
            plant: PlantId::new(&sl.plant),
            vendor_id: sl.vendor_id,
            valid_from: parse_iso_date(Some(&sl.valid_from)),
            valid_to: parse_iso_date(Some(&sl.valid_to)),
            is_fixed: sl.fixed_vendor,
            is_blocked: sl.blocked,
            mrp_relevant: Some("1".to_string()),
            block_reason: None,
        });
    }

    for qr in db.list_mrp_quota_arrangements(company, None, None)? {
        let items = parse_quota_items_from_payload(&qr.payload_json);
        if !items.is_empty() {
            mrp_input.quota_arrangements.push(QuotaArrangement {
                quota_number: qr.id,
                part_id: PartId::new(&qr.part_id),
                plant: PlantId::new(&qr.plant),
                valid_from: parse_iso_date(Some(&qr.valid_from)),
                valid_to: parse_iso_date(Some(&qr.valid_to)),
                items,
            });
        }
    }

    for plo in &master_plos {
        if plo.firmed && matches!(plo.status, PlannedOrderStatus::Firmed) {
            let kind = match plo.kind {
                MasterPlannedOrderKind::Make => PlannedOrderKind::Make,
                MasterPlannedOrderKind::Buy | MasterPlannedOrderKind::Subcontract => {
                    PlannedOrderKind::Buy
                }
                MasterPlannedOrderKind::Transfer => PlannedOrderKind::Transfer {
                    source_plant: plo
                        .source_plant
                        .clone()
                        .unwrap_or_else(|| default_plant.clone()),
                },
            };
            let est_unit = items_by_id
                .get(&plo.part_id)
                .map(|i| i.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO);
            mrp_input.firmed_planned_orders.push(PlannedOrder {
                id: plo.id.clone(),
                part_id: plo.part_id.clone(),
                plant: plo.plant_id.clone(),
                kind,
                llc: 0,
                start_date: plo.start_date,
                due_date: plo.due_date,
                qty: plo.qty,
                estimated_cost: (plo.qty * est_unit).round_dp(2),
            });
            mrp_input.firmed_order_segments.insert(
                plo.id.clone(),
                parse_planning_segment(plo.segment.as_deref()),
            );
        }
    }

    let mut wc_effective_caps: BTreeMap<String, u32> = BTreeMap::new();
    let mut ops_wcs: Vec<WorkCenter> = Vec::with_capacity(master_wcs.len());
    let mut wc_ext_map: BTreeMap<String, WorkCenterExtensions> = BTreeMap::new();
    let mut known_wc_ids: BTreeSet<String> = BTreeSet::new();

    for wc in &master_wcs {
        let cal = mrp_input
            .plant_calendars
            .get(&wc.plant_id)
            .cloned()
            .unwrap_or_else(|| default_calendar.clone());
        let (ops_wc, ext) = master_wc_to_ops(wc, currency, cal);
        let eff_cap = ext.effective_daily_capacity_minutes(ops_wc.daily_capacity_minutes);
        wc_effective_caps.insert(wc.id.clone(), eff_cap);
        known_wc_ids.insert(wc.id.clone());
        wc_ext_map.insert(wc.id.clone(), ext);
        ops_wcs.push(ops_wc);
    }

    let pm_outages = parse_pm_outages(db, company, planning_date, store_override, &wc_effective_caps)?;

    let aps_config = if !ops_wcs.is_empty() || !master_routings.is_empty() {
        for rt in &master_routings {
            for op in &rt.ops {
                if known_wc_ids.insert(op.work_center_id.clone()) {
                    let cal = mrp_input
                        .plant_calendars
                        .get(&rt.plant_id)
                        .cloned()
                        .unwrap_or_else(|| default_calendar.clone());
                    ops_wcs.push(WorkCenter {
                        id: WorkCenterId::new(&op.work_center_id),
                        plant: rt.plant_id.clone(),
                        name: op.work_center_id.clone(),
                        kind: WorkCenterKind::Cnc,
                        daily_capacity_minutes: 480,
                        labor_rate_per_hr: Decimal::from(65),
                        machine_rate_per_hr: Decimal::from(45),
                        currency,
                        cost_center: None,
                        calendar: cal,
                    });
                }
            }
        }

        let mut primary_routings: BTreeMap<PartId, Routing> = BTreeMap::new();
        let mut cfg = ApsConfig::new(ops_wcs, BTreeMap::new(), open_work_orders)
            .with_pm_outages(pm_outages.clone());
        for (wc_id, ext) in wc_ext_map {
            cfg.set_wc_extensions(wc_id, ext);
        }
        for (wo_id, (priority, is_rush)) in &wo_priority_by_id {
            cfg.set_order_priority(
                wo_id.clone(),
                ApsConfig::priority_rank_from_label(priority, *is_rush),
            );
        }
        for rt in &master_routings {
            if rt.ops.is_empty() {
                continue;
            }
            let ops_rt = master_routing_to_ops(rt);
            primary_routings
                .entry(rt.item_id.clone())
                .or_insert_with(|| ops_rt.clone());
            cfg.add_plant_routing(rt.plant_id.clone(), rt.item_id.clone(), ops_rt);
        }
        cfg.routings = primary_routings;
        Some(cfg)
    } else {
        None
    };

    let mut cm25_wc_overrides: BTreeMap<(String, u32), WorkCenterId> = BTreeMap::new();
    let cm25_events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("cm25".to_string()),
        ..Default::default()
    })?;
    for ev in cm25_events {
        if matches!(
            ev.event_type.as_str(),
            "aps.work_center_override" | "cm25.operation_dispatched"
        ) && let Some(order_id) = ev.payload.get("order_id").and_then(Value::as_str)
            && let Some(wc_id) = ev.payload.get("work_center_id").and_then(Value::as_str)
            && let Some(op_seq) = ev.payload.get("op_seq").and_then(Value::as_u64)
        {
            let order_trimmed = order_id.trim();
            let wc_trimmed = wc_id.trim();
            if !order_trimmed.is_empty() && !wc_trimmed.is_empty() {
                cm25_wc_overrides.insert(
                    (order_trimmed.to_string(), op_seq as u32),
                    WorkCenterId::new(wc_trimmed),
                );
            }
        }
    }

    Ok(HydratedTenantMrp {
        company: company.clone(),
        default_plant,
        currency,
        mrp_input,
        aps_config,
        pm_outages,
        excluded_q_stock_count,
        items_by_id,
        master_pos,
        master_sos,
        master_wcs,
        master_routings,
        active_boms,
        plants,
        wo_priority_by_id,
        cm25_wc_overrides,
    })
}

fn master_so_line_plant(order: &SalesOrderRecord, line: &SalesOrderLineRecord) -> PlantId {
    line.configuration_json
        .as_ref()
        .and_then(|v| v.get("fulfillment_plant_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .unwrap_or_else(|| order.plant_id.clone())
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::{Actor, CustomerId};
    use bomcad_sales::SalesOrderLine;
    use serde_json::json;

    use super::*;

    #[test]
    fn planning_an_event_only_workspace_does_not_initialize_master_data() {
        let db = TenantDb::open_in_memory().expect("tenant");
        let has_master = || db.with_reader(bomcad_master::has_master_schema).unwrap();
        assert!(!has_master());
        let company = CompanyCode::new("US01");
        let day = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let plan = hydrate_live_tenant_mrp(&db, &company, None, day, None).expect("plan");
        assert!(plan.items_by_id.is_empty());
        assert!(!has_master());
    }

    #[test]
    fn mrp_hydration_reconciles_master_store_edits_and_cancellations_over_stale_event_store() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let company = CompanyCode::new("US01");
        let admin = Actor::system_admin("admin-1");
        let order_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let old_due = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let new_due = NaiveDate::from_ymd_opt(2026, 7, 10).unwrap();

        let make_ev_line = |line_no: u32, part: &str, ordered: i64, shipped: i64| SalesOrderLine {
            line_no,
            part_id: PartId::new(part),
            description: part.to_string(),
            ordered_qty: Decimal::from(ordered),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::from(shipped),
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: Decimal::from(100),
            discount_pct: Decimal::ZERO,
            net_unit_price: Decimal::from(100),
            line_total: Decimal::from(ordered * 100),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(PlantId::new("P100")),
            fulfillment_path: None,
            promised_date: Some(old_due),
        };

        // 1. Order present in both EventStore (stale qty/plant/date + 3 already shipped on L1)
        // and MasterStore (updated qty, per-line plant override, swapped SKU on L2, new date).
        SalesOrder::create(
            "SO-SYNC-1",
            company.clone(),
            PlantId::new("P100"),
            CustomerId::new("CUST-1"),
            None,
            None,
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            order_date,
            old_due,
            vec![
                make_ev_line(1, "PART-A", 10, 3),
                make_ev_line(2, "PART-OLD", 5, 0),
            ],
            None,
            &admin,
            &db,
            "sales",
        )
        .expect("create SO-SYNC-1 in event store");

        // 2. Order cancelled in MasterStore while EventStore still shows Created.
        SalesOrder::create(
            "SO-CANCELLED-1",
            company.clone(),
            PlantId::new("P100"),
            CustomerId::new("CUST-1"),
            None,
            None,
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            order_date,
            old_due,
            vec![make_ev_line(1, "PART-CAN", 8, 0)],
            None,
            &admin,
            &db,
            "sales",
        )
        .expect("create SO-CANCELLED-1 in event store");

        // 3. Order archived in MasterStore while EventStore still shows Created.
        SalesOrder::create(
            "SO-ARCHIVED-1",
            company.clone(),
            PlantId::new("P100"),
            CustomerId::new("CUST-1"),
            None,
            None,
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            order_date,
            old_due,
            vec![make_ev_line(1, "PART-ARC", 6, 0)],
            None,
            &admin,
            &db,
            "sales",
        )
        .expect("create SO-ARCHIVED-1 in event store");

        let so_sync_master: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-SYNC-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-1",
            "order_date": "2026-06-01",
            "requested_date": "2026-07-10",
            "currency": Currency::USD,
            "status": SalesOrderStatus::PartiallyShipped,
            "lines": [
                {
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Valve A",
                    "qty_ordered": "15",
                    "qty_shipped": "1",
                    "unit": Unit::Ea,
                    "unit_price": "100.00",
                    "requested_date": "2026-07-10",
                    "configuration_json": { "fulfillment_plant_id": "P200" }
                },
                {
                    "line_no": 2,
                    "item_id": "PART-NEW",
                    "description": "Swapped SKU",
                    "qty_ordered": "7",
                    "qty_shipped": "0",
                    "unit": Unit::Ea,
                    "unit_price": "120.00",
                    "requested_date": "2026-07-10"
                }
            ]
        }))
        .expect("so_sync_master");
        let so_cancelled_master: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-CANCELLED-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-1",
            "order_date": "2026-06-01",
            "requested_date": "2026-06-15",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Cancelled,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-CAN",
                "description": "Cancelled Part",
                "qty_ordered": "8",
                "qty_shipped": "0",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .expect("so_cancelled_master");
        let so_archived_master: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-ARCHIVED-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-1",
            "order_date": "2026-06-01",
            "requested_date": "2026-06-15",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-ARC",
                "description": "Archived Part",
                "qty_ordered": "6",
                "qty_shipped": "0",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .expect("so_archived_master");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &so_sync_master)?;
            MasterStore::create(tx, &so_cancelled_master)?;
            MasterStore::create(tx, &so_archived_master)?;
            MasterStore::archive(tx, EntityKind::SalesOrder, "SO-ARCHIVED-1", 1)?;
            Ok(())
        })
        .expect("seed master store");

        let hydrated =
            hydrate_live_tenant_mrp(&db, &company, Some("P100"), order_date, None).expect("mrp");
        let demands = &hydrated.mrp_input.independent_demands;
        assert_eq!(demands.len(), 2, "only SO-SYNC-1 open lines expected: {demands:?}");

        let d1 = demands
            .iter()
            .find(|d| d.id == "SO-SYNC-1-L1")
            .expect("line 1 demand");
        assert_eq!(d1.part_id, PartId::new("PART-A"));
        assert_eq!(d1.plant, PlantId::new("P200"));
        assert_eq!(d1.due_date, new_due);
        // 15 ordered minus max(ev_shipped=3, master_shipped=1) = 12 open.
        assert_eq!(d1.qty, Decimal::from(12));

        let d2 = demands
            .iter()
            .find(|d| d.id == "SO-SYNC-1-L2")
            .expect("line 2 demand");
        assert_eq!(d2.part_id, PartId::new("PART-NEW"));
        assert_eq!(d2.plant, PlantId::new("P100"));
        assert_eq!(d2.due_date, new_due);
        assert_eq!(d2.qty, Decimal::from(7));
    }

    fn seed_company_and_plants(db: &TenantDb, company: &CompanyCode, plant_ids: &[&str]) {
        use bomcad_master::{BusinessProfile, PostalAddress};
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: company.clone(),
                    legal_name: "MRP Test Co".into(),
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
            for pid in plant_ids {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(*pid),
                        company: company.clone(),
                        name: format!("Plant {pid}"),
                        address: PostalAddress::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "US".into(),
                    },
                )?;
            }
            Ok(())
        })
        .expect("seed company and plants");
    }

    #[test]
    fn mrp_hydration_excludes_draft_pos_from_firm_scheduled_receipts() {
        use bomcad_erp_core::VendorId;
        use bomcad_master::PoLineRecord;
        use bomcad_procure::PoLine;

        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let company = CompanyCode::new("US01");
        let admin = Actor::system_admin("buyer-1");
        let plan_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let due_date = NaiveDate::from_ymd_opt(2026, 6, 20).unwrap();

        // Insert plants in descending order to verify deterministic ascending sort.
        seed_company_and_plants(&db, &company, &["P200", "P100"]);

        let mk_master_po = |id: &str, part: &str, qty: i64, status: PurchaseOrderStatus| {
            PurchaseOrderRecord {
                id: id.into(),
                company: company.clone(),
                plant_id: PlantId::new("P100"),
                vendor_id: VendorId::new("V-1"),
                order_date: plan_date,
                expected_date: Some(due_date),
                currency: Currency::USD,
                is_subcontract: false,
                parent_wo_id: None,
                status,
                lines: vec![PoLineRecord {
                    line_no: 1,
                    item_id: PartId::new(part),
                    description: part.into(),
                    unit_cost: Decimal::from(10),
                    unit: Unit::Ea,
                    qty_ordered: Decimal::from(qty),
                    qty_received: Decimal::ZERO,
                    require_mtr_cert: false,
                    item_category: "stock".into(),
                    expense_account: None,
                    cost_center: None,
                    vendor_promise_date: Some(due_date),
                    work_order_id: None,
                    wbs_id: None,
                    required_date: None,
                    vendor_confirmed_date: None,
                }],
                landed_cost_charges: Vec::new(),
                required_date: None,
                vendor_confirmed_date: None,
                vendor_ack_status: None,
                carrier: None,
                tracking_number: None,
                expedite_notes: Vec::new(),
            }
        };
        let mk_ev_line = |part: &str, qty: i64| PoLine {
            line_no: 1,
            part_id: PartId::new(part),
            description: part.into(),
            ordered_qty: Decimal::from(qty),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: Decimal::from(10),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(due_date),
        };

        db.with_writer_tx(|tx| {
            for (id, part, qty, status) in [
                ("PO-DRAFT-MASTER", "BRG-100", 10, PurchaseOrderStatus::Draft),
                ("PO-DRAFT-EV", "BRG-100", 12, PurchaseOrderStatus::Draft),
                ("PO-ISSUED-1", "BRG-100", 8, PurchaseOrderStatus::Issued),
                ("PO-ISSUED-MASTER", "BRG-200", 6, PurchaseOrderStatus::Issued),
            ] {
                MasterStore::create(tx, &mk_master_po(id, part, qty, status))?;
            }
            Ok(())
        })
        .expect("seed POs");

        PurchaseOrder::draft(
            "PO-DRAFT-EV",
            company.clone(),
            PlantId::new("P100"),
            VendorId::new("V-1"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![mk_ev_line("BRG-100", 12)],
            &admin,
            &db,
            "procure",
        )
        .expect("draft PO-DRAFT-EV");

        let mut po_issued = PurchaseOrder::draft(
            "PO-ISSUED-1",
            company.clone(),
            PlantId::new("P100"),
            VendorId::new("V-1"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![mk_ev_line("BRG-100", 8)],
            &admin,
            &db,
            "procure",
        )
        .expect("draft PO-ISSUED-1");
        po_issued
            .approve(&admin, &db, "procure")
            .expect("approve PO-ISSUED-1");

        let hydrated =
            hydrate_live_tenant_mrp(&db, &company, None, plan_date, None).expect("hydrate mrp");
        assert_eq!(hydrated.default_plant, PlantId::new("P100"));
        assert_eq!(hydrated.plants[0].plant_id, PlantId::new("P100"));

        let rcpt_ids: BTreeSet<&str> = hydrated
            .mrp_input
            .scheduled_receipts
            .iter()
            .map(|r| r.id.as_str())
            .collect();
        assert!(!rcpt_ids.contains("PO-DRAFT-MASTER-L1"));
        assert!(!rcpt_ids.contains("PO-DRAFT-EV-L1"));
        assert!(rcpt_ids.contains("PO-ISSUED-1-L1"));
        assert!(rcpt_ids.contains("PO-ISSUED-MASTER-L1"));
    }

    #[test]
    fn po_exception_reschedule_pull_in_routes_to_expedite_and_defer_rejects_earlier_date() {
        use crate::mrp_service::exceptions::{ExecuteExceptionRequest, execute_exception};
        use crate::mrp_service::{MrpCaller, MrpError};
        use bomcad_erp_core::VendorId;
        use bomcad_master::PoLineRecord;
        use bomcad_procure::PoLine;

        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let company = CompanyCode::new("US01");
        let admin = Actor::system_admin("planner-1");
        let cur_dt = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let pull_in_dt = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        let defer_dt = NaiveDate::from_ymd_opt(2027, 1, 5).unwrap();

        seed_company_and_plants(&db, &company, &["P100"]);
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PurchaseOrderRecord {
                    id: "PO-GUARD-1".into(),
                    company: company.clone(),
                    plant_id: PlantId::new("P100"),
                    vendor_id: VendorId::new("V-1"),
                    order_date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
                    expected_date: Some(cur_dt),
                    currency: Currency::USD,
                    is_subcontract: false,
                    parent_wo_id: None,
                    status: PurchaseOrderStatus::Issued,
                    lines: vec![PoLineRecord {
                        line_no: 1,
                        item_id: PartId::new("SHAFT-10"),
                        description: "Drive Shaft".into(),
                        unit_cost: Decimal::from(15),
                        unit: Unit::Ea,
                        qty_ordered: Decimal::from(10),
                        qty_received: Decimal::ZERO,
                        require_mtr_cert: false,
                        item_category: "stock".into(),
                        expense_account: None,
                        cost_center: None,
                        vendor_promise_date: Some(cur_dt),
                        work_order_id: None,
                        wbs_id: None,
                        required_date: None,
                        vendor_confirmed_date: Some(cur_dt),
                    }],
                    landed_cost_charges: Vec::new(),
                    required_date: None,
                    vendor_confirmed_date: Some(cur_dt),
                    vendor_ack_status: Some("confirmed".into()),
                    carrier: None,
                    tracking_number: None,
                    expedite_notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed PO-GUARD-1");

        let mut ev_po = PurchaseOrder::draft(
            "PO-GUARD-1",
            company.clone(),
            PlantId::new("P100"),
            VendorId::new("V-1"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 1,
                part_id: PartId::new("SHAFT-10"),
                description: "Drive Shaft".into(),
                ordered_qty: Decimal::from(10),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: Decimal::from(15),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(cur_dt),
            }],
            &admin,
            &db,
            "procure",
        )
        .expect("draft PO-GUARD-1");
        ev_po
            .approve(&admin, &db, "procure")
            .expect("approve PO-GUARD-1");

        let caller = MrpCaller {
            actor: admin,
            is_agent: false,
        };
        let mk_req = |action: &str, target: &str| ExecuteExceptionRequest {
            company: Some("US01".into()),
            exception_code: Some("10".into()),
            reference_id: "PO-GUARD-1".into(),
            action: action.into(),
            target_date: Some(target.into()),
            reason: Some("Schedule adjustment".into()),
            part_id: None,
            plant: Some("P100".into()),
            quantity: None,
            planning_date: Some("2026-12-14".into()),
        };

        // Deferring to an earlier date fails with Validation (422).
        let err = execute_exception(&db, &caller, mk_req("defer", "2026-12-10"))
            .expect_err("defer with earlier target_date should fail");
        assert!(matches!(err, MrpError::Validation(_)));

        // Rescheduling to an earlier date routes to expedite without advancing expected_date.
        execute_exception(&db, &caller, mk_req("reschedule", "2026-12-12"))
            .expect("reschedule pull-in routes to expedite");

        let after_pull_in = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-GUARD-1"))
            .expect("read master PO")
            .expect("PO exists")
            .data;
        assert_eq!(after_pull_in.required_date, Some(pull_in_dt));
        assert_eq!(after_pull_in.expected_date, Some(cur_dt));
        assert_eq!(after_pull_in.vendor_confirmed_date, None);
        assert_eq!(
            after_pull_in.vendor_ack_status.as_deref(),
            Some("expedite_requested")
        );
        assert_eq!(after_pull_in.lines[0].required_date, Some(pull_in_dt));
        assert_eq!(after_pull_in.lines[0].vendor_promise_date, Some(cur_dt));
        assert_eq!(after_pull_in.lines[0].vendor_confirmed_date, None);
        assert_eq!(after_pull_in.expedite_notes.len(), 1);

        let replayed_po = PurchaseOrder::replay_from_store_for_company(&db, &company, "PO-GUARD-1")
            .expect("replay PO");
        assert_eq!(replayed_po.lines[0].expected_delivery, Some(cur_dt));

        let exp_events = db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("po".into()),
                aggregate_id: Some("PO-GUARD-1".into()),
                event_type: Some("po.expedite_requested".into()),
                ..Default::default()
            })
            .expect("query expedite events");
        assert_eq!(exp_events.len(), 1);

        let hydrated = hydrate_live_tenant_mrp(
            &db,
            &company,
            Some("P100"),
            NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
            None,
        )
        .expect("hydrate after pull-in");
        let rcpt = hydrated
            .mrp_input
            .scheduled_receipts
            .iter()
            .find(|r| r.id == "PO-GUARD-1-L1")
            .expect("PO receipt");
        assert_eq!(rcpt.due_date, cur_dt);

        // Deferring to a later date pushes out expected_date cleanly.
        execute_exception(&db, &caller, mk_req("defer", "2027-01-05"))
            .expect("defer to later date");

        let after_defer = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-GUARD-1"))
            .expect("read deferred PO")
            .expect("PO exists")
            .data;
        assert_eq!(after_defer.expected_date, Some(defer_dt));
        assert_eq!(after_defer.lines[0].vendor_promise_date, Some(defer_dt));
        let replayed_deferred =
            PurchaseOrder::replay_from_store_for_company(&db, &company, "PO-GUARD-1")
                .expect("replay deferred PO");
        assert_eq!(replayed_deferred.lines[0].expected_delivery, Some(defer_dt));
    }
}
