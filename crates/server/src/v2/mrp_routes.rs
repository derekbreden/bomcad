//! Live Multi-Plant MRP II (`MD04` / `MD07`), Forked What-If Simulation, and Planned Order
//! Conversion (`PR` / `PO` / `WO`) routes under `/api/v2/tenants/{tenant}/mrp/*`.
//!
//! Zero frozen boot snapshots: every call hydrates live from `TenantDb` (`events` / `StockLedger`
//! strictly excluding `ProjectQStock` from unrestricted stock, live open POs/WOs/SOs, persistent
//! `pm.*` breakdown outages) and `MasterStore` (`ItemRecord` plant MRP 1-4 parameters, `BomRecord`,
//! `SalesOrderRecord`, `PurchaseOrderRecord`, `WorkOrderRecord`, `PlannedOrderRecord`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, EventEnvelope, EventFilter, EventStore,
    InMemoryEventStore, PartId, Permission, PlantId, Qty, Revision, StorageLocation, Unit,
    VendorId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    BomRecord, CompanyRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore,
    MrpLotSizing, MrpType as MasterMrpType, PlannedOrderKind as MasterPlannedOrderKind,
    PlannedOrderRecord, PlannedOrderStatus, PlanningStrategy as MasterPlanningStrategy,
    PlantMrpSettings, PlantRecord, PoLineRecord, PurchaseOrderRecord, PurchaseOrderStatus,
    PurchaseRequisitionRecord, PurchaseRequisitionStatus, RoutingRecord, SalesOrderRecord,
    SalesOrderStatus, SpecialProcurement, WorkCenterRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mrp::{
    ApsConfig, BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuyV2, MrpInput,
    MrpOutput, MrpPartV2, MrpType, MrpV2Input, PlannedOrder, PlannedOrderKind, PlanningSegment,
    PlanningStrategy, PlantBomEdge, PlantPartKey, PmBreakdownOutage, ScheduledReceipt,
    SupplySource, WhatIfDelta, WhatIfScenario, build_md07_cockpit, filter_mrp_output_by_plant,
    hydrate_scenario_from_store, run_mrp_v2, schedule_finite_capacity,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_sales::{SalesOrder, SalesOrderStatus as CoreSalesOrderStatus};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

// ============================================================================
// Live TenantDb + MasterStore -> MrpV2Input & ApsConfig Hydration
// ============================================================================

struct HydratedTenantMrp {
    company: CompanyCode,
    default_plant: PlantId,
    currency: Currency,
    mrp_v2: MrpV2Input,
    aps_config: Option<ApsConfig>,
    pm_outages: Vec<PmBreakdownOutage>,
    excluded_q_stock_count: usize,
    items_by_id: BTreeMap<PartId, ItemRecord>,
}

fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<T>, ApiV2Err> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(map_erp_err_v2)
}

fn map_master_mrp_type(mt: MasterMrpType, settings: &PlantMrpSettings) -> MrpType {
    match mt {
        MasterMrpType::PD => MrpType::Pd,
        MasterMrpType::VB => MrpType::VbReorderPoint {
            reorder_point: settings.safety_stock.max(Decimal::ZERO),
        },
        MasterMrpType::ND => MrpType::NdNoPlanning,
    }
}

fn map_master_strategy(st: MasterPlanningStrategy) -> PlanningStrategy {
    match st {
        MasterPlanningStrategy::MakeToStock10 => PlanningStrategy::Mts10,
        MasterPlanningStrategy::MakeToOrder20 => PlanningStrategy::Mto20,
        MasterPlanningStrategy::PlanningWithFinalAssembly40 => {
            PlanningStrategy::PlanningWithFinalAssembly40 {
                backward_days: 10,
                forward_days: 10,
            }
        }
    }
}

fn map_master_lot_sizing(settings: &PlantMrpSettings) -> LotSizingRule {
    match settings.lot_sizing {
        MrpLotSizing::EX => LotSizingRule::LotForLot,
        MrpLotSizing::FX => {
            let qty = settings.fixed_lot_size.unwrap_or(Decimal::ONE);
            if qty > Decimal::ZERO {
                LotSizingRule::FixedOrderQty(qty)
            } else {
                LotSizingRule::LotForLot
            }
        }
        MrpLotSizing::PK => {
            let mult = settings
                .rounding_value
                .or(settings.fixed_lot_size)
                .unwrap_or(Decimal::ONE);
            if mult > Decimal::ZERO {
                LotSizingRule::PackMultiple(mult)
            } else {
                LotSizingRule::LotForLot
            }
        }
        MrpLotSizing::WB => LotSizingRule::PeriodOfSupply(5),
        MrpLotSizing::MB => LotSizingRule::PeriodOfSupply(20),
        MrpLotSizing::HB => {
            if let Some(max_lot) = settings.max_lot_size.filter(|v| *v > Decimal::ZERO) {
                LotSizingRule::FixedOrderQty(max_lot)
            } else {
                LotSizingRule::LotForLot
            }
        }
    }
}

fn build_mrp_part_v2(
    item: &ItemRecord,
    plant: &PlantId,
    settings: &PlantMrpSettings,
    has_bom_in_plant: bool,
) -> MrpPartV2 {
    let make_or_buy = match settings.special_procurement {
        SpecialProcurement::StoTransfer40 => {
            if let Some(ref src) = settings.source_plant {
                MakeOrBuyV2::Transfer {
                    source_plant: src.clone(),
                    transit_days: settings.lead_time_days,
                }
            } else {
                MakeOrBuyV2::Buy
            }
        }
        SpecialProcurement::Subcontract30 => MakeOrBuyV2::Buy,
        SpecialProcurement::Phantom50 => MakeOrBuyV2::Make,
        SpecialProcurement::None => match item.kind {
            ItemKind::Manufactured | ItemKind::Phantom => MakeOrBuyV2::Make,
            ItemKind::Purchased | ItemKind::RawBarStock | ItemKind::Service | ItemKind::NonInventory => {
                if has_bom_in_plant {
                    MakeOrBuyV2::Make
                } else {
                    MakeOrBuyV2::Buy
                }
            }
        },
    };

    let mut part = MrpPartV2::new(
        item.id.clone(),
        plant.clone(),
        make_or_buy,
        settings.lead_time_days,
        item.standard_unit_cost_6dp,
    );
    part.safety_stock = settings.safety_stock;
    part.lot_sizing = map_master_lot_sizing(settings);
    part.mrp_type = map_master_mrp_type(settings.mrp_type, settings);
    part.mrp_controller = (!settings.mrp_controller.trim().is_empty())
        .then(|| settings.mrp_controller.trim().to_string());
    part.planning_strategy = map_master_strategy(settings.planning_strategy);
    part.min_lot_size = settings.min_lot_size;
    part.max_lot_size = settings.max_lot_size;
    part.safety_time_days = i64::from(settings.safety_time_days);
    part.gr_processing_days = i64::from(settings.gr_processing_days);
    part.planning_time_fence_days = i64::from(settings.planning_time_fence_days);
    // MasterStore stores assembly_scrap_pct as percentage points (e.g. 2.5 = 2.5%);
    // bomcad_mrp expects a decimal fraction (0.025).
    part.assembly_scrap_pct = if settings.assembly_scrap_pct > Decimal::ONE {
        settings.assembly_scrap_pct / Decimal::from(100)
    } else {
        settings.assembly_scrap_pct.max(Decimal::ZERO)
    };
    part.is_phantom = matches!(item.kind, ItemKind::Phantom)
        || matches!(settings.special_procurement, SpecialProcurement::Phantom50);
    part.subcontract_vendor =
        if matches!(settings.special_procurement, SpecialProcurement::Subcontract30) {
            settings
                .preferred_vendor_id
                .as_ref()
                .map(|v| v.as_str().to_string())
                .or_else(|| Some("SUBCONTRACT".to_string()))
        } else {
            None
        };
    part.discontinuation_date = settings.discontinuation_date;
    part.followup_part = settings.followup_item_id.clone();
    part
}

fn parse_planning_segment(raw: Option<&str>) -> PlanningSegment {
    match raw.map(str::trim) {
        None | Some("") | Some("plant_unrestricted") => PlanningSegment::PlantUnrestricted,
        Some(s) if s.starts_with("sales_order_mto:") => {
            PlanningSegment::SalesOrderMto(s.trim_start_matches("sales_order_mto:").to_string())
        }
        Some(s) if s.starts_with("project_wbs:") => {
            PlanningSegment::ProjectWbs(s.trim_start_matches("project_wbs:").to_string())
        }
        Some(s) => PlanningSegment::ProjectWbs(s.to_string()),
    }
}

fn hydrate_live_tenant_mrp(
    db: &TenantDb,
    company: &CompanyCode,
    requested_plant: Option<&str>,
    planning_date: NaiveDate,
    store_override: Option<&dyn EventStore>,
) -> Result<HydratedTenantMrp, ApiV2Err> {
    let store: &dyn EventStore = store_override.unwrap_or(db);
    let calendar = BusinessCalendar::standard_mon_fri("STD");

    let company_rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    let currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);

    let plants = list_all_master::<PlantRecord>(db, company)?;
    let default_plant = requested_plant
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));

    let items = list_all_master::<ItemRecord>(db, company)?;
    let boms = list_all_master::<BomRecord>(db, company)?;
    let master_sos = list_all_master::<SalesOrderRecord>(db, company)?;
    let master_pos = list_all_master::<PurchaseOrderRecord>(db, company)?;
    let master_wos = list_all_master::<WorkOrderRecord>(db, company)?;
    let master_plos = list_all_master::<PlannedOrderRecord>(db, company)?;
    let master_wcs = list_all_master::<WorkCenterRecord>(db, company)?;
    let master_routings = list_all_master::<RoutingRecord>(db, company)?;

    let mut mrp_v2 = MrpV2Input::new(planning_date, calendar.clone());
    mrp_v2.isolate_wbs_segments = true;

    // 1. BOMs -> PlantBomEdge (tracking which (part, plant) pairs have BOMs).
    let mut bom_parents_by_plant: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    for bom in &boms {
        if let Some(vf) = bom.valid_from
            && planning_date < vf
        {
            continue;
        }
        if let Some(vt) = bom.valid_to
            && planning_date > vt
        {
            continue;
        }
        let base_qty = if bom.base_qty > Decimal::ZERO {
            bom.base_qty
        } else {
            Decimal::ONE
        };
        bom_parents_by_plant.insert((bom.parent_item_id.clone(), bom.plant_id.clone()));
        for line in &bom.lines {
            if line.qty_per <= Decimal::ZERO {
                continue;
            }
            let effective_qty = (line.qty_per / base_qty).normalize();
            let scrap_rate = if line.component_scrap_pct > Decimal::ONE {
                line.component_scrap_pct / Decimal::from(100)
            } else {
                line.component_scrap_pct.max(Decimal::ZERO)
            };
            mrp_v2.plant_bom_edges.push(PlantBomEdge {
                plant: bom.plant_id.clone(),
                parent: bom.parent_item_id.clone(),
                child: line.component_item_id.clone(),
                qty_per: effective_qty,
                scrap_rate,
            });
        }
    }

    // 2. Items + plant MRP parameters -> MrpPartV2.
    let mut items_by_id: BTreeMap<PartId, ItemRecord> = BTreeMap::new();
    let mut registered_part_plants: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    for item in items {
        if item.plant_mrp.is_empty() {
            let plant = default_plant.clone();
            let has_bom = bom_parents_by_plant.contains(&(item.id.clone(), plant.clone()));
            mrp_v2.parts.push(build_mrp_part_v2(
                &item,
                &plant,
                &PlantMrpSettings::default(),
                has_bom,
            ));
            registered_part_plants.insert((item.id.clone(), plant));
        } else {
            for (plant_str, settings) in &item.plant_mrp {
                let plant = PlantId::new(plant_str);
                let has_bom = bom_parents_by_plant.contains(&(item.id.clone(), plant.clone()));
                mrp_v2
                    .parts
                    .push(build_mrp_part_v2(&item, &plant, settings, has_bom));
                registered_part_plants.insert((item.id.clone(), plant));
            }
        }
        items_by_id.insert(item.id.clone(), item);
    }

    // Ensure every part referenced in a BOM exists in `mrp_v2.parts` for that plant.
    for edge in &mrp_v2.plant_bom_edges {
        for (pid, is_parent) in [(&edge.parent, true), (&edge.child, false)] {
            if registered_part_plants.insert((pid.clone(), edge.plant.clone())) {
                if let Some(item) = items_by_id.get(pid) {
                    let settings = item
                        .plant_mrp
                        .get(edge.plant.as_str())
                        .cloned()
                        .unwrap_or_default();
                    mrp_v2.parts.push(build_mrp_part_v2(
                        item,
                        &edge.plant,
                        &settings,
                        is_parent,
                    ));
                } else {
                    mrp_v2.parts.push(MrpPartV2::new(
                        pid.clone(),
                        edge.plant.clone(),
                        if is_parent {
                            MakeOrBuyV2::Make
                        } else {
                            MakeOrBuyV2::Buy
                        },
                        5,
                        Decimal::ZERO,
                    ));
                }
            }
        }
    }

    // 3. Live StockLedger balances — STRICTLY exclude ProjectQStock, Quarantine, Blocked,
    //    InTransit, and AtSubcontractor from PlantUnrestricted!
    let ledger = StockLedger::project(store, company).map_err(map_erp_err_v2)?;
    let mut excluded_q_stock_count = 0usize;
    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO {
            continue;
        }
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                *mrp_v2
                    .plant_initial_stock
                    .entry((pos.key.part_id.clone(), pos.key.plant.clone()))
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::ProjectQStock(wbs) => {
                excluded_q_stock_count += 1;
                let seg_key = PlantPartKey::project_wbs(
                    pos.key.part_id.clone(),
                    pos.key.plant.clone(),
                    wbs.as_str(),
                );
                *mrp_v2
                    .segment_initial_stock
                    .entry(seg_key)
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::Quarantine
            | StockBucket::InTransit
            | StockBucket::Blocked
            | StockBucket::AtSubcontractor { .. }
            | StockBucket::SalesOrderEStock { .. }
            | StockBucket::VendorConsignmentKStock { .. }
            | StockBucket::CustomerReturns => {}
        }
    }

    // 4. Live open Purchase Orders (MasterStore + EventStore `po.*` aggregates).
    let mut seen_po_ids: BTreeSet<String> = BTreeSet::new();
    let po_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut po_agg_ids: BTreeSet<String> = BTreeSet::new();
    for ev in &po_events {
        po_agg_ids.insert(ev.aggregate_id.clone());
    }
    for po_id in po_agg_ids {
        if let Ok(po) = PurchaseOrder::replay_from_store_for_company(store, company, &po_id) {
            seen_po_ids.insert(po.id.clone());
            if matches!(po.status, PoStatus::Approved | PoStatus::PartiallyReceived) {
                for line in &po.lines {
                    let open_qty = line.open_qty();
                    if open_qty <= Decimal::ZERO {
                        continue;
                    }
                    let rcpt_id = format!("{}-L{}", po.id, line.line_no);
                    if let Some(ref wbs) = line.wbs_id {
                        mrp_v2.receipt_segments.insert(
                            rcpt_id.clone(),
                            PlanningSegment::ProjectWbs(wbs.as_str().to_string()),
                        );
                    }
                    mrp_v2.scheduled_receipts.push(ScheduledReceipt {
                        id: rcpt_id,
                        part_id: line.part_id.clone(),
                        plant: po.plant.clone(),
                        source: SupplySource::PurchaseOrder,
                        due_date: line.expected_delivery.unwrap_or(planning_date),
                        qty: open_qty,
                    });
                }
            }
        }
    }
    for po in &master_pos {
        if seen_po_ids.contains(&po.id) {
            continue;
        }
        if !matches!(
            po.status,
            PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived
        ) {
            continue;
        }
        for line in &po.lines {
            let open_qty = line.qty_ordered - line.qty_received;
            if open_qty <= Decimal::ZERO {
                continue;
            }
            mrp_v2.scheduled_receipts.push(ScheduledReceipt {
                id: format!("{}-L{}", po.id, line.line_no),
                part_id: line.item_id.clone(),
                plant: po.plant_id.clone(),
                source: SupplySource::PurchaseOrder,
                due_date: po.expected_date.unwrap_or(planning_date),
                qty: open_qty,
            });
        }
    }

    // 5. Live open Work Orders (MasterStore).
    for wo in &master_wos {
        if !matches!(
            wo.status,
            MasterWorkOrderStatus::Planned
                | MasterWorkOrderStatus::Released
                | MasterWorkOrderStatus::InProgress
        ) {
            continue;
        }
        let open_qty = wo.qty_ordered - wo.qty_completed - wo.qty_scrapped + wo.qty_remake;
        if open_qty <= Decimal::ZERO {
            continue;
        }
        if let Some(ref wbs) = wo.wbs_id {
            mrp_v2.receipt_segments.insert(
                wo.id.clone(),
                PlanningSegment::ProjectWbs(wbs.as_str().to_string()),
            );
        }
        mrp_v2.scheduled_receipts.push(ScheduledReceipt {
            id: wo.id.clone(),
            part_id: wo.item_id.clone(),
            plant: wo.plant_id.clone(),
            source: SupplySource::WorkOrder,
            due_date: wo.due_date,
            qty: open_qty,
        });
    }

    // 6. Live open Sales Orders (EventStore `so.*` + MasterStore `SalesOrderRecord`, deduplicated).
    let mut seen_so_ids: BTreeSet<String> = BTreeSet::new();
    let so_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("so".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut so_agg_ids: BTreeSet<String> = BTreeSet::new();
    for ev in &so_events {
        so_agg_ids.insert(ev.aggregate_id.clone());
    }
    for so_id in so_agg_ids {
        if let Ok(so) = SalesOrder::replay_from_store_for_company(store, company, &so_id) {
            seen_so_ids.insert(so.id.clone());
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
                    let dem_id = format!("{}-L{}", so.id, line.line_no);
                    if registered_part_plants.insert((line.part_id.clone(), so.plant.clone())) {
                        mrp_v2.parts.push(MrpPartV2::new(
                            line.part_id.clone(),
                            so.plant.clone(),
                            MakeOrBuyV2::Make,
                            5,
                            Decimal::ZERO,
                        ));
                    }
                    mrp_v2.independent_demands.push(IndependentDemand {
                        id: dem_id,
                        part_id: line.part_id.clone(),
                        plant: so.plant.clone(),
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
    }
    for so in &master_sos {
        if seen_so_ids.contains(&so.id) {
            continue;
        }
        if matches!(
            so.status,
            SalesOrderStatus::Cancelled
                | SalesOrderStatus::Closed
                | SalesOrderStatus::Shipped
                | SalesOrderStatus::Invoiced
        ) {
            continue;
        }
        for line in &so.lines {
            let open_qty = line.qty_ordered - line.qty_shipped;
            if open_qty <= Decimal::ZERO {
                continue;
            }
            let dem_id = format!("{}-L{}", so.id, line.line_no);
            if registered_part_plants.insert((line.item_id.clone(), so.plant_id.clone())) {
                mrp_v2.parts.push(MrpPartV2::new(
                    line.item_id.clone(),
                    so.plant_id.clone(),
                    MakeOrBuyV2::Make,
                    5,
                    Decimal::ZERO,
                ));
            }
            mrp_v2.independent_demands.push(IndependentDemand {
                id: dem_id,
                part_id: line.item_id.clone(),
                plant: so.plant_id.clone(),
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

    // 7. Firmed Planned Orders from MasterStore.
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
            mrp_v2.firmed_planned_orders.push(PlannedOrder {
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
            mrp_v2
                .firmed_order_segments
                .insert(plo.id.clone(), parse_planning_segment(plo.segment.as_deref()));
        }
    }

    // 8. Persistent `pm.*` breakdown outages + optional APS config from WorkCenterRecord / RoutingRecord.
    let probe_input = MrpInput {
        planning_date,
        calendar: calendar.clone(),
        parts: Vec::new(),
        bom_edges: Vec::new(),
        initial_stock: BTreeMap::new(),
        scheduled_receipts: Vec::new(),
        independent_demands: Vec::new(),
    };
    let hydration =
        hydrate_scenario_from_store(&probe_input, None, store, planning_date).map_err(map_erp_err_v2)?;
    let pm_outages = hydration.hydrated_pm_outages;

    let aps_config = if !master_wcs.is_empty() {
        let work_centers: Vec<WorkCenter> = master_wcs
            .into_iter()
            .map(|wc| WorkCenter {
                id: WorkCenterId::new(wc.id),
                plant: wc.plant_id,
                name: wc.name,
                kind: WorkCenterKind::Cnc,
                daily_capacity_minutes: wc.daily_capacity_minutes.max(1),
                labor_rate_per_hr: wc.labor_rate_per_hr,
                machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
                currency,
                cost_center: None,
                calendar: calendar.clone(),
            })
            .collect();
        let mut routings_map: BTreeMap<PartId, Routing> = BTreeMap::new();
        for rt in master_routings {
            if rt.ops.is_empty() {
                continue;
            }
            let ops = rt
                .ops
                .into_iter()
                .map(|op| RoutingOperation {
                    seq: op.op_seq,
                    work_center_id: WorkCenterId::new(op.work_center_id),
                    description: op.name,
                    setup_minutes: op.setup_minutes,
                    run_minutes_per_unit: op.run_minutes_per_unit,
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                })
                .collect();
            routings_map.insert(
                rt.item_id.clone(),
                Routing {
                    id: RoutingId::new(rt.id),
                    part_id: rt.item_id,
                    revision: rt.revision,
                    plant: rt.plant_id,
                    operations: ops,
                },
            );
        }
        Some(ApsConfig::new(work_centers, routings_map, Vec::new()).with_pm_outages(pm_outages.clone()))
    } else {
        None
    };

    Ok(HydratedTenantMrp {
        company: company.clone(),
        default_plant,
        currency,
        mrp_v2,
        aps_config,
        pm_outages,
        excluded_q_stock_count,
        items_by_id,
    })
}

fn apply_deltas_v2(
    deltas: &[WhatIfDelta],
    mrp: &mut MrpV2Input,
    aps: &mut Option<ApsConfig>,
) {
    for delta in deltas {
        match delta {
            WhatIfDelta::AddRushOrder(dem) => {
                mrp.independent_demands.push(dem.clone());
            }
            WhatIfDelta::SupplierLeadTimeSpike {
                part_id,
                extra_lead_days,
            } => {
                for p in &mut mrp.parts {
                    if &p.part_id == part_id {
                        p.lead_days = p.lead_days.saturating_add(*extra_lead_days);
                    }
                }
            }
            WhatIfDelta::SetLeadTime { part_id, lead_days } => {
                for p in &mut mrp.parts {
                    if &p.part_id == part_id {
                        p.lead_days = *lead_days;
                    }
                }
            }
            WhatIfDelta::BomChange(change) => match change {
                bomcad_mrp::BomChangeDelta::AddEdge(edge) => {
                    mrp.bom_edges.push(edge.clone());
                }
                bomcad_mrp::BomChangeDelta::RemoveEdge { parent, child } => {
                    mrp.bom_edges
                        .retain(|e| !(&e.parent == parent && &e.child == child));
                    mrp.plant_bom_edges
                        .retain(|e| !(&e.parent == parent && &e.child == child));
                }
                bomcad_mrp::BomChangeDelta::UpdateQty {
                    parent,
                    child,
                    new_qty_per,
                } => {
                    for e in &mut mrp.bom_edges {
                        if &e.parent == parent && &e.child == child {
                            e.qty_per = *new_qty_per;
                        }
                    }
                    for e in &mut mrp.plant_bom_edges {
                        if &e.parent == parent && &e.child == child {
                            e.qty_per = *new_qty_per;
                        }
                    }
                }
                bomcad_mrp::BomChangeDelta::SubstituteComponent {
                    parent,
                    old_child,
                    new_child,
                    qty_per,
                } => {
                    for e in &mut mrp.bom_edges {
                        if &e.parent == parent && &e.child == old_child {
                            e.child = new_child.clone();
                            if let Some(q) = qty_per {
                                e.qty_per = *q;
                            }
                        }
                    }
                    for e in &mut mrp.plant_bom_edges {
                        if &e.parent == parent && &e.child == old_child {
                            e.child = new_child.clone();
                            if let Some(q) = qty_per {
                                e.qty_per = *q;
                            }
                        }
                    }
                }
            },
            WhatIfDelta::WorkCenterOutage {
                work_center_id,
                start_date,
                end_date,
                reduced_capacity_minutes,
            } => {
                if let Some(cfg) = aps.as_mut() {
                    cfg.set_outage(
                        work_center_id.clone(),
                        *start_date,
                        *end_date,
                        *reduced_capacity_minutes,
                    );
                }
            }
            WhatIfDelta::AdjustInitialStock { part_id, delta_qty } => {
                let mut touched = false;
                for ((pid, _), qty) in &mut mrp.plant_initial_stock {
                    if pid == part_id {
                        *qty = (*qty + *delta_qty).max(Decimal::ZERO);
                        touched = true;
                    }
                }
                if !touched {
                    let e = mrp
                        .initial_stock
                        .entry(part_id.clone())
                        .or_insert(Decimal::ZERO);
                    *e = (*e + *delta_qty).max(Decimal::ZERO);
                }
            }
            WhatIfDelta::CancelScheduledReceipt { receipt_id } => {
                mrp.scheduled_receipts.retain(|r| &r.id != receipt_id);
            }
            WhatIfDelta::AdjustPlantInitialStock {
                part_id,
                plant,
                delta_qty,
            } => {
                let e = mrp
                    .plant_initial_stock
                    .entry((part_id.clone(), plant.clone()))
                    .or_insert(Decimal::ZERO);
                *e = (*e + *delta_qty).max(Decimal::ZERO);
            }
            WhatIfDelta::SetPartProfile {
                part_id,
                plant,
                profile,
            } => {
                for p in &mut mrp.parts {
                    if &p.part_id == part_id && &p.plant == plant {
                        p.apply_profile(profile.clone());
                    }
                }
            }
        }
    }
}

fn parse_planning_date(raw: Option<&str>) -> Result<NaiveDate, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(Utc::now().date_naive()),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            ApiV2Err::validation(format!(
                "invalid planning_date '{s}'; expected YYYY-MM-DD"
            ))
        }),
    }
}

// ============================================================================
// Query / Request DTOs
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct Md04Query {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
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

fn default_scenario_name() -> String {
    "what-if".to_string()
}

#[derive(Debug, Default, Deserialize)]
pub struct ConvertPlannedOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    /// Target document type: `"pr"` (`purchase_requisition`), `"po"` (`purchase_order`),
    /// or `"wo"` (`work_order`). Defaults to `"wo"` for `Make` and `"pr"` for `Buy`/`Transfer`.
    #[serde(default, alias = "target_kind")]
    pub target: Option<String>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub buyer: Option<String>,
    #[serde(default)]
    pub routing_id: Option<String>,
    /// Optional explicit planned order fields when converting a freshly computed or ad-hoc order.
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub qty: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
}

// ============================================================================
// Route Handlers
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/mrp/md04?plant=&company=`
pub async fn get_mrp_md04(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<Md04Query>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(
        &db,
        &company,
        query.plant.as_deref(),
        planning_date,
        None,
    )?;

    let mut output: MrpOutput = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
    if let Some(ref plant_str) = query.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let plant_id = PlantId::new(*plant_str);
        if !principal.actor.can_access_scope(&company, Some(&plant_id)) {
            return Err(ApiV2Err::forbidden(format!(
                "plant '{plant_str}' is outside caller scope"
            )));
        }
        output = filter_mrp_output_by_plant(&output, &plant_id);
    }

    ok_v2(json!({
        "company": hydrated.company.as_str(),
        "plant_filter": query.plant,
        "planning_date": planning_date,
        "pm_outages": hydrated.pm_outages,
        "excluded_q_stock_pools": hydrated.excluded_q_stock_count,
        "mrp": output,
    }))
}

/// `GET /api/v2/tenants/{tenant}/mrp/md07?controller=&plant=&company=`
pub async fn get_mrp_md07(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<Md07Query>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !principal.actor.can_access_scope(&company, Some(&pid)) {
            return Err(ApiV2Err::forbidden(format!(
                "plant '{pl}' is outside caller scope"
            )));
        }
    }

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(&db, &company, plant_filter, planning_date, None)?;
    let output = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
    let controller_filter = query
        .controller
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cockpit = build_md07_cockpit(&output, controller_filter, plant_filter);

    ok_v2(json!({
        "company": hydrated.company.as_str(),
        "pm_outages": hydrated.pm_outages,
        "cockpit": cockpit,
    }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/what-if`
///
/// Runs a non-mutating forked-store What-If simulation over live `TenantDb` + `MasterStore` state.
pub async fn post_mrp_what_if(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: WhatIfRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;

    // Fork live TenantDb into an isolated in-memory store so simulation NEVER touches production.
    let forked_store = InMemoryEventStore::fork_from(db.as_ref()).map_err(map_erp_err_v2)?;
    let hydrated = hydrate_live_tenant_mrp(
        &db,
        &company,
        req.plant.as_deref(),
        planning_date,
        Some(&forked_store),
    )?;

    let baseline_v2 = hydrated.mrp_v2;
    let baseline_aps_cfg = if req.include_aps {
        hydrated.aps_config
    } else {
        None
    };

    let mut scenario_v2 = baseline_v2.clone();
    let mut scenario_aps_cfg = baseline_aps_cfg.clone();
    apply_deltas_v2(&req.deltas, &mut scenario_v2, &mut scenario_aps_cfg);

    let baseline_mrp = run_mrp_v2(&baseline_v2).map_err(map_erp_err_v2)?;
    let scenario_mrp = run_mrp_v2(&scenario_v2).map_err(map_erp_err_v2)?;

    let baseline_aps = match &baseline_aps_cfg {
        Some(cfg) => Some(
            schedule_finite_capacity(
                baseline_v2.planning_date,
                cfg,
                &baseline_mrp.planned_orders,
                &baseline_mrp.pegging_links,
            )
            .map_err(map_erp_err_v2)?,
        ),
        None => None,
    };
    let scenario_aps = match &scenario_aps_cfg {
        Some(cfg) => Some(
            schedule_finite_capacity(
                scenario_v2.planning_date,
                cfg,
                &scenario_mrp.planned_orders,
                &scenario_mrp.pegging_links,
            )
            .map_err(map_erp_err_v2)?,
        ),
        None => None,
    };

    // Also compute structured What-If delta summary via WhatIfScenario (when single-plant legacy compatible).
    let baseline_orders = baseline_mrp.planned_orders.len();
    let scenario_orders = scenario_mrp.planned_orders.len();
    let baseline_spend: Decimal = baseline_mrp
        .planned_orders
        .iter()
        .map(|o| o.estimated_cost)
        .sum();
    let scenario_spend: Decimal = scenario_mrp
        .planned_orders
        .iter()
        .map(|o| o.estimated_cost)
        .sum();
    let baseline_exceptions = baseline_mrp.exceptions.len();
    let scenario_exceptions = scenario_mrp.exceptions.len();

    // Keep WhatIfScenario::run_with_store_fork wired for callers inspecting fork parity.
    let legacy_base = MrpInput {
        planning_date,
        calendar: baseline_v2.calendar.clone(),
        parts: baseline_v2.parts.iter().map(|p| p.to_v1()).collect(),
        bom_edges: baseline_v2
            .plant_bom_edges
            .iter()
            .map(|e| BomEdge {
                parent: e.parent.clone(),
                child: e.child.clone(),
                qty_per: e.qty_per,
                scrap_rate: e.scrap_rate,
            })
            .collect(),
        initial_stock: BTreeMap::new(),
        scheduled_receipts: baseline_v2.scheduled_receipts.clone(),
        independent_demands: baseline_v2.independent_demands.clone(),
    };
    let mut scenario = WhatIfScenario::new(&req.scenario_name, legacy_base);
    if let Some(cfg) = baseline_aps_cfg {
        scenario = scenario.with_aps(cfg);
    }
    for d in &req.deltas {
        scenario = scenario.apply(d.clone());
    }
    let diff = scenario
        .run_with_store_fork(&forked_store)
        .ok()
        .map(|r| r.diff);

    ok_v2(json!({
        "scenario_name": req.scenario_name,
        "company": hydrated.company.as_str(),
        "planning_date": planning_date,
        "forked_read_only": true,
        "pm_outages": hydrated.pm_outages,
        "summary": {
            "baseline_planned_orders": baseline_orders,
            "scenario_planned_orders": scenario_orders,
            "planned_orders_delta": (scenario_orders as i64) - (baseline_orders as i64),
            "baseline_estimated_spend": baseline_spend.to_string(),
            "scenario_estimated_spend": scenario_spend.to_string(),
            "estimated_spend_delta": (scenario_spend - baseline_spend).to_string(),
            "baseline_exceptions": baseline_exceptions,
            "scenario_exceptions": scenario_exceptions,
        },
        "diff": diff,
        "baseline_mrp": baseline_mrp,
        "scenario_mrp": scenario_mrp,
        "baseline_aps": baseline_aps,
        "scenario_aps": scenario_aps,
    }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/planned-orders/{id}/convert`
///
/// Converts a planned order (stored in `MasterStore` OR computed live from `run_mrp_v2`) into
/// a live `PurchaseRequisition`, `PurchaseOrder`, or `WorkOrder` in `TenantDb` + `MasterStore`.
pub async fn post_convert_planned_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, planned_order_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ConvertPlannedOrderRequest = if body.is_empty() {
        ConvertPlannedOrderRequest::default()
    } else {
        parse_json_body(&body)?
    };

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let hydrated =
        hydrate_live_tenant_mrp(&db, &company, req.plant.as_deref(), planning_date, None)?;

    // 1. Locate the planned order: MasterStore `PlannedOrderRecord` -> live `run_mrp_v2` -> explicit body fields.
    let existing_master = db
        .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, &planned_order_id))
        .map_err(map_erp_err_v2)?;

    if let Some(ref stored) = existing_master
        && stored.data.status == PlannedOrderStatus::Converted
    {
        return Err(ApiV2Err::conflict(format!(
            "planned order '{planned_order_id}' has already been converted to '{}'",
            stored.data.converted_ref.as_deref().unwrap_or("unknown")
        )));
    }

    let (part_id, plant_id, order_kind, qty, start_date, due_date, segment_str) =
        if let Some(ref stored) = existing_master {
            let k = match stored.data.kind {
                MasterPlannedOrderKind::Make => PlannedOrderKind::Make,
                MasterPlannedOrderKind::Buy | MasterPlannedOrderKind::Subcontract => {
                    PlannedOrderKind::Buy
                }
                MasterPlannedOrderKind::Transfer => PlannedOrderKind::Transfer {
                    source_plant: stored
                        .data
                        .source_plant
                        .clone()
                        .unwrap_or_else(|| hydrated.default_plant.clone()),
                },
            };
            (
                stored.data.part_id.clone(),
                stored.data.plant_id.clone(),
                k,
                stored.data.qty,
                stored.data.start_date,
                stored.data.due_date,
                stored.data.segment.clone(),
            )
        } else {
            let live_out = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
            if let Some(plo) = live_out
                .planned_orders
                .iter()
                .find(|p| p.id == planned_order_id)
            {
                let seg = live_out
                    .order_segments
                    .get(&plo.id)
                    .map(|s| s.to_string());
                (
                    plo.part_id.clone(),
                    plo.plant.clone(),
                    plo.kind.clone(),
                    plo.qty,
                    plo.start_date,
                    plo.due_date,
                    seg,
                )
            } else if let (Some(pid_str), Some(qty_str)) = (&req.part_id, &req.qty) {
                let parsed_qty = qty_str.trim().parse::<Decimal>().map_err(|_| {
                    ApiV2Err::validation(format!("invalid qty '{qty_str}'"))
                })?;
                if parsed_qty <= Decimal::ZERO {
                    return Err(ApiV2Err::validation("qty must be positive"));
                }
                let start = parse_planning_date(req.start_date.as_deref())?;
                let due = parse_planning_date(req.due_date.as_deref())?;
                let plant = req
                    .plant
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PlantId::new)
                    .unwrap_or_else(|| hydrated.default_plant.clone());
                let kind = match req
                    .target
                    .as_deref()
                    .unwrap_or("pr")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "wo" | "work_order" => PlannedOrderKind::Make,
                    _ => PlannedOrderKind::Buy,
                };
                (PartId::new(pid_str), plant, kind, parsed_qty, start, due, None)
            } else {
                return Err(ApiV2Err::not_found(format!(
                    "planned order '{planned_order_id}' not found in MasterStore or live MRP output"
                )));
            }
        };

    let target_norm = req
        .target
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match order_kind {
            PlannedOrderKind::Make => "wo".to_string(),
            PlannedOrderKind::Buy | PlannedOrderKind::Transfer { .. } => "pr".to_string(),
        });

    let item_rec = hydrated.items_by_id.get(&part_id);
    let unit = item_rec.map(|i| i.base_unit).unwrap_or(Unit::Ea);
    let unit_cost = item_rec
        .map(|i| i.standard_unit_cost_6dp)
        .unwrap_or(Decimal::ZERO);
    let preferred_vendor = req
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(VendorId::new)
        .or_else(|| {
            item_rec.and_then(|i| {
                i.plant_mrp
                    .get(plant_id.as_str())
                    .and_then(|s| s.preferred_vendor_id.clone())
            })
        });

    let (converted_kind, converted_id, created_doc): (&str, String, Value) =
        match target_norm.as_str() {
            "pr" | "purchase_requisition" => {
                enforce_tenant_write(&principal, &company, Some(&plant_id), Permission::WriteDraft)?;
                let seq = db.next_sequence("PR").map_err(map_erp_err_v2)?;
                let pr_id = format!("PR-{seq:06}");
                let pr_rec = PurchaseRequisitionRecord {
                    id: pr_id.clone(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    item_id: part_id.clone(),
                    qty,
                    unit,
                    needed_date: due_date,
                    source_planned_order_id: Some(planned_order_id.clone()),
                    preferred_vendor_id: preferred_vendor.clone(),
                    buyer: req.buyer.clone().or_else(|| Some(principal.actor.id.clone())),
                    status: PurchaseRequisitionStatus::Open,
                    converted_po_id: None,
                };
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &pr_rec)?;
                    Ok(())
                })
                .map_err(map_erp_err_v2)?;
                let ev = EventEnvelope::new(
                    company.clone(),
                    Some(plant_id.clone()),
                    &principal.actor.id,
                    "v2-mrp-convert",
                    "pr",
                    &pr_id,
                    "pr.created",
                    serde_json::to_value(&pr_rec).unwrap_or(Value::Null),
                );
                db.append(&[ev]).map_err(map_erp_err_v2)?;
                (
                    "purchase_requisition",
                    pr_id,
                    serde_json::to_value(&pr_rec).unwrap_or(Value::Null),
                )
            }
            "po" | "purchase_order" => {
                enforce_tenant_write(&principal, &company, Some(&plant_id), Permission::ApprovePo)?;
                let vendor = preferred_vendor.unwrap_or_else(|| VendorId::new("V-DEFAULT"));
                let seq = db.next_sequence("PO").map_err(map_erp_err_v2)?;
                let po_id = format!("PO-{seq:06}");
                let desc = item_rec
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| part_id.as_str().to_string());
                let po_rec = PurchaseOrderRecord {
                    id: po_id.clone(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    vendor_id: vendor.clone(),
                    order_date: planning_date,
                    expected_date: Some(due_date),
                    currency: hydrated.currency,
                    is_subcontract: false,
                    parent_wo_id: None,
                    status: PurchaseOrderStatus::Issued,
                    lines: vec![PoLineRecord {
                        line_no: 1,
                        item_id: part_id.clone(),
                        description: desc.clone(),
                        unit_cost,
                        unit,
                        qty_ordered: qty,
                        qty_received: Decimal::ZERO,
                        require_mtr_cert: false,
                    }],
                    landed_cost_charges: Vec::new(),
                };
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &po_rec)?;
                    Ok(())
                })
                .map_err(map_erp_err_v2)?;

                // Also emit canonical `po.drafted` + `po.approved` events into TenantDb.
                let po_line = PoLine {
                    line_no: 1,
                    part_id: part_id.clone(),
                    description: desc,
                    ordered_qty: qty,
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit,
                    unit_price: unit_cost,
                    weight_kg_per_unit: None,
                    wbs_id: None,
                    expected_delivery: Some(due_date),
                };
                let mut po_agg = PurchaseOrder::draft(
                    po_id.clone(),
                    company.clone(),
                    plant_id.clone(),
                    vendor,
                    hydrated.currency,
                    hydrated.currency,
                    Decimal::ONE,
                    None,
                    vec![po_line],
                    &principal.actor,
                    db.as_ref(),
                    "v2-mrp-convert",
                )
                .map_err(map_erp_err_v2)?;
                po_agg
                    .approve(&principal.actor, db.as_ref(), "v2-mrp-convert")
                    .map_err(map_erp_err_v2)?;

                (
                    "purchase_order",
                    po_id,
                    serde_json::to_value(&po_rec).unwrap_or(Value::Null),
                )
            }
            "wo" | "work_order" => {
                enforce_tenant_write(
                    &principal,
                    &company,
                    Some(&plant_id),
                    Permission::ReleaseProduction,
                )?;
                let seq = db.next_sequence("WO").map_err(map_erp_err_v2)?;
                let wo_id = format!("WO-{seq:06}");
                let routing_id_str = req
                    .routing_id
                    .clone()
                    .unwrap_or_else(|| format!("RT-{}", part_id.as_str()));

                let wo_rec = WorkOrderRecord {
                    id: wo_id.clone(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    item_id: part_id.clone(),
                    revision: Revision::new("A"),
                    qty_ordered: qty,
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: Some(routing_id_str.clone()),
                    start_date,
                    due_date,
                    status: MasterWorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                };
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &wo_rec)?;
                    Ok(())
                })
                .map_err(map_erp_err_v2)?;

                // Also emit `wo.created` + `wo.released` via OpsEngine into TenantDb so MES/Ops/costing see it immediately.
                let mut ops = OpsEngine::new("v2-mrp-convert");
                let wc_id = WorkCenterId::new(format!("WC-{}-DEFAULT", plant_id.as_str()));
                let _ = ops.register_work_center(WorkCenter {
                    id: wc_id.clone(),
                    plant: plant_id.clone(),
                    name: "Default Shop Work Center".to_string(),
                    kind: WorkCenterKind::Assembly,
                    daily_capacity_minutes: 480,
                    labor_rate_per_hr: Decimal::from(65),
                    machine_rate_per_hr: Decimal::from(45),
                    currency: hydrated.currency,
                    cost_center: None,
                    calendar: BusinessCalendar::standard_mon_fri("STD"),
                });
                let rt_id = RoutingId::new(&routing_id_str);
                let _ = ops.register_routing(Routing {
                    id: rt_id.clone(),
                    part_id: part_id.clone(),
                    revision: Revision::new("A"),
                    plant: plant_id.clone(),
                    operations: vec![RoutingOperation {
                        seq: 10,
                        work_center_id: wc_id,
                        description: format!("Produce {}", part_id.as_str()),
                        setup_minutes: Decimal::from(15),
                        run_minutes_per_unit: Decimal::from(10),
                        queue_minutes: Decimal::ZERO,
                        linked_plate_or_guide: None,
                    }],
                });
                // Build component reservations from BOM if present.
                let reservations: Vec<ComponentReservation> = hydrated
                    .mrp_v2
                    .plant_bom_edges
                    .iter()
                    .filter(|e| e.parent == part_id && e.plant == plant_id)
                    .map(|e| {
                        let comp_cost = hydrated
                            .items_by_id
                            .get(&e.child)
                            .map(|c| c.standard_unit_cost_6dp)
                            .unwrap_or(Decimal::ZERO);
                        let comp_unit = hydrated
                            .items_by_id
                            .get(&e.child)
                            .map(|c| c.base_unit)
                            .unwrap_or(Unit::Ea);
                        ComponentReservation {
                            part_id: e.child.clone(),
                            required_qty: Qty::new((e.qty_per * qty).normalize(), comp_unit),
                            issued_qty: Decimal::ZERO,
                            unit_standard_cost: comp_cost,
                            storage_location: StorageLocation::new("MAIN"),
                            backflush: false,
                        }
                    })
                    .collect();

                let wo_outcome = ops
                    .create_work_order(
                        db.as_ref(),
                        &principal.actor,
                        CreateWorkOrderInput {
                            id: WorkOrderId::new(&wo_id),
                            company: company.clone(),
                            plant: plant_id.clone(),
                            part_id: part_id.clone(),
                            revision: Revision::new("A"),
                            planned_qty: Qty::new(qty, unit),
                            routing_id: rt_id,
                            wbs_id: None,
                            currency: hydrated.currency,
                            functional_currency: hydrated.currency,
                            fx_rate: Decimal::ONE,
                            standard_unit_cost: (unit_cost > Decimal::ZERO).then_some(unit_cost),
                            planned_start: start_date,
                            planned_due: due_date,
                            git_commit: None,
                            reservations,
                        },
                    )
                    .map_err(map_erp_err_v2)?;
                let _ = ops.release_work_order(
                    db.as_ref(),
                    &principal.actor,
                    &wo_outcome.order.id,
                    planning_date,
                );

                (
                    "work_order",
                    wo_id,
                    serde_json::to_value(&wo_rec).unwrap_or(Value::Null),
                )
            }
            other => {
                return Err(ApiV2Err::validation(format!(
                    "unsupported planned order conversion target '{other}'; expected 'pr', 'po', or 'wo'"
                )));
            }
        };

    // Mark/upsert the PlannedOrderRecord as Converted in MasterStore.
    let updated_plo = PlannedOrderRecord {
        id: planned_order_id.clone(),
        company: company.clone(),
        plant_id: plant_id.clone(),
        part_id,
        segment: segment_str,
        kind: match order_kind {
            PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
            PlannedOrderKind::Buy => MasterPlannedOrderKind::Buy,
            PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
        },
        qty,
        start_date,
        due_date,
        firmed: true,
        root_pegging_ref: None,
        source_plant: match order_kind {
            PlannedOrderKind::Transfer { source_plant } => Some(source_plant),
            _ => None,
        },
        status: PlannedOrderStatus::Converted,
        converted_ref: Some(converted_id.clone()),
    };
    db.with_writer_tx(|tx| {
        if let Some(stored) = existing_master {
            MasterStore::update(tx, &updated_plo, stored.version)?;
        } else {
            MasterStore::create(tx, &updated_plo)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mrp.planned_order_converted",
            "company": company.as_str(),
            "planned_order_id": planned_order_id,
            "target_kind": converted_kind,
            "target_id": converted_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "planned_order_id": planned_order_id,
        "converted_kind": converted_kind,
        "converted_id": converted_id,
        "planned_order": updated_plo,
        "document": created_doc,
    }))
}
