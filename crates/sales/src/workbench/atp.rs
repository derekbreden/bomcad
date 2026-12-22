//! Multi-plant ATP/CTP evaluation and rescue stock transfer staging.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use bomcad_configurator::deserialize_decimal_flex;
use bomcad_erp_core::contracts::{ProposalSource, WorkspaceArea};
use bomcad_erp_core::{PartId, Permission, PlantId, Qty, Unit};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    BomRecord, ItemKind, ItemRecord, PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus,
    RoutingRecord, SalesOrderRecord, WorkCenterRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mrp::{
    ApsConfig, BomEdge, LotSizingRule, MakeOrBuy, MrpPart, PmBreakdownOutage, ScheduledReceipt,
    SupplySource,
};
use bomcad_ops::service::transfers::plant_stock_report;
use bomcad_ops::{
    Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkOrder, WorkOrderId,
    WorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::atp::{
    AtpQuery, FulfillmentLegKind, GlobalAtpNetwork, PlantInventorySnapshot, PromiseResult, TransferLane,
    evaluate_atp_ctp,
};
use crate::workbench::{
    SalesProposalStageInput, SalesWorkbenchHooks, WorkbenchCaller, WorkbenchError, WorkbenchResult,
    check_permission, default_company_currency, default_true_bool, infer_wc_kind, list_all_master,
    normalize_opt_text, parse_optional_date, resolve_company_code,
};

#[derive(Debug, Clone, Deserialize)]
pub struct SalesAtpRequest {
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(
        default,
        alias = "plant",
        alias = "plant_id",
        alias = "requesting_plant"
    )]
    pub requested_plant: Option<String>,
    #[serde(alias = "qty", deserialize_with = "deserialize_decimal_flex")]
    pub qty_requested: Decimal,
    #[serde(default, alias = "requested_delivery_date")]
    pub requested_date: Option<String>,
    #[serde(default = "default_true_bool")]
    pub allow_split: bool,
    #[serde(default = "default_true_bool")]
    pub allow_ctp: bool,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub sales_order_line: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StageRescueStoRequest {
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "source_plant")]
    pub from_plant: String,
    #[serde(alias = "target_plant", alias = "receiving_plant")]
    pub to_plant: String,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(alias = "quantity", deserialize_with = "deserialize_decimal_flex")]
    pub qty: Decimal,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StageRescueStoOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

fn map_wo_status_for_aps(status: MasterWorkOrderStatus) -> WorkOrderStatus {
    match status {
        MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
        MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
        MasterWorkOrderStatus::InProgress | MasterWorkOrderStatus::OnHold => {
            WorkOrderStatus::InProgress
        }
        MasterWorkOrderStatus::Completed => WorkOrderStatus::Completed,
        MasterWorkOrderStatus::Closed | MasterWorkOrderStatus::Cancelled => WorkOrderStatus::Closed,
    }
}

/// Evaluates multi-plant ATP and finite-capacity CTP against live stock, open POs, WOs,
/// STOs, BOMs, routings, work centers, and active PM outages.
pub fn evaluate_sales_atp(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    req: SalesAtpRequest,
) -> WorkbenchResult<Value> {
    let today = bomcad_erp_core::calendar::business_date(Utc::now(), req.utc_offset_minutes);
    evaluate_sales_atp_on(db, caller, req, today).map(|(_, view)| view)
}

pub fn evaluate_sales_atp_on(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    req: SalesAtpRequest,
    today: NaiveDate,
) -> WorkbenchResult<(PromiseResult, Value)> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let part_id_str = req.part_id.trim();
    if part_id_str.is_empty() {
        return Err(WorkbenchError::Validation(
            "part_id must not be empty".into(),
        ));
    }
    if req.qty_requested <= Decimal::ZERO {
        return Err(WorkbenchError::Validation(
            "qty_requested must be greater than zero".into(),
        ));
    }

    let requested_date = parse_optional_date(req.requested_date.as_deref(), "requested_date")?
        .unwrap_or_else(|| today + Duration::days(7));
    let part_id = PartId::new(part_id_str);
    let ccy = default_company_currency(db, &company);

    let ledger = StockLedger::project(db, &company)?;
    let mut plants = list_all_master::<PlantRecord>(db, &company)?;
    plants.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
    let items = list_all_master::<ItemRecord>(db, &company)?;
    let boms = list_all_master::<BomRecord>(db, &company)?;
    let routings = list_all_master::<RoutingRecord>(db, &company)?;
    let work_centers = list_all_master::<WorkCenterRecord>(db, &company)?;
    let pos = list_all_master::<PurchaseOrderRecord>(db, &company)?;
    let wos = list_all_master::<WorkOrderRecord>(db, &company)?;
    let stos = db.list_stos(&company, None, None)?;
    let stock_report = plant_stock_report(db, caller.actor, &company, None)
        .map_err(|err| WorkbenchError::Internal(err.to_string()))?;
    let pm_outage_rows = db
        .query_pm_outages(&company, None, true)
        .unwrap_or_default();

    let requested_plant = normalize_opt_text(req.requested_plant)
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .or_else(|| ledger.positions().next().map(|p| p.key.plant.clone()))
        .unwrap_or_else(|| PlantId::new("US-01"));

    if !caller
        .actor
        .can_access_scope(&company, Some(&requested_plant))
    {
        return Err(WorkbenchError::Forbidden(format!(
            "plant '{}' is outside caller scope",
            requested_plant.as_str()
        )));
    }

    let mut plant_ids: BTreeSet<PlantId> = BTreeSet::new();
    plant_ids.insert(requested_plant.clone());
    let mut plant_country: BTreeMap<PlantId, String> = BTreeMap::new();
    let mut plant_calendar_code: BTreeMap<PlantId, String> = BTreeMap::new();
    for p in &plants {
        plant_ids.insert(p.plant_id.clone());
        plant_country.insert(p.plant_id.clone(), p.country_iso2.clone());
        plant_calendar_code.insert(p.plant_id.clone(), p.calendar_code.clone());
    }
    for pos_row in ledger.positions() {
        plant_ids.insert(pos_row.key.plant.clone());
    }
    for po in &pos {
        plant_ids.insert(po.plant_id.clone());
    }
    for wo in &wos {
        plant_ids.insert(wo.plant_id.clone());
    }

    let mut receipts = Vec::new();
    let mut all_part_receipts: Vec<Value> = Vec::new();

    for po in &pos {
        if !matches!(po.status, PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived) {
            continue;
        }
        for line in &po.lines {
            let cat = line.item_category.trim().to_ascii_lowercase();
            if cat == "non_stock" || cat == "service" || line.wbs_id.is_some() {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            let due = line
                .vendor_confirmed_date
                .or(po.vendor_confirmed_date)
                .or(line.vendor_promise_date)
                .or(line.required_date)
                .or(po.expected_date)
                .unwrap_or(today + Duration::days(7));
            receipts.push(ScheduledReceipt {
                id: format!("{}-L{}", po.id, line.line_no),
                part_id: line.item_id.clone(),
                plant: po.plant_id.clone(),
                source: SupplySource::PurchaseOrder,
                due_date: due,
                qty: open_qty,
            });
        }
    }

    for sto in &stos {
        let st = sto.status.trim().to_ascii_lowercase();
        if matches!(st.as_str(), "received" | "closed" | "cancelled") {
            continue;
        }
        let ordered = Decimal::from_str(sto.qty_ordered_str.trim()).unwrap_or(Decimal::ZERO);
        let received = Decimal::from_str(sto.qty_received_str.trim()).unwrap_or(Decimal::ZERO);
        let open_qty = (ordered - received).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let recv_plant = PlantId::new(&sto.receiving_plant);
        if !caller.actor.can_access_scope(&company, Some(&recv_plant)) {
            continue;
        }
        let route = stock_report.route(&sto.part_id, &sto.supplying_plant, &sto.receiving_plant, today);
        let due = sto.due_date.as_deref().and_then(|d| d.parse().ok()).unwrap_or(today);
        let moving = Decimal::from_str(sto.qty_in_transit_str.trim()).unwrap_or_default()
            .clamp(Decimal::ZERO, open_qty);
        for (date, qty) in route.receipts(today, due, open_qty, moving) {
            receipts.push(ScheduledReceipt {
                id: sto.sto_id.clone(),
                part_id: PartId::new(&sto.part_id),
                plant: recv_plant.clone(),
                source: SupplySource::StockTransferOrder,
                due_date: date,
                qty,
            });
        }
    }

    plant_ids.retain(|plant| caller.actor.can_access_scope(&company, Some(plant)));
    let orders = list_all_master::<SalesOrderRecord>(db, &company)?;
    if let Some(number) = req.sales_order_line {
        let found = orders.iter().any(|order| {
            Some(order.id.as_str()) == req.sales_order_id.as_deref()
                && order.lines.iter().any(|line| {
                    line.line_no == number && line.item_id == part_id && line.qty_ordered > line.qty_shipped
                })
        });
        if !found {
            return Err(WorkbenchError::Validation(format!(
                "This order no longer has {part_id_str} open on line {number}. Reopen it to check stock."
            )));
        }
    }
    let mut supply = super::supply::Supply::new(&ledger, &wos, receipts, today)
        .for_check(
            &orders,
            &stock_report,
            (req.sales_order_id.as_deref(), req.sales_order_line),
            &part_id,
            &requested_plant,
            requested_date,
        );
    let items_by_id: BTreeMap<PartId, &ItemRecord> =
        items.iter().map(|i| (i.id.clone(), i)).collect();

    let replenish = supply.get(&requested_plant).map_or(Decimal::ZERO, |stock| stock.replenish);
    let mut network = GlobalAtpNetwork::new();
    let mut plant_stocks_summary: Vec<Value> = Vec::new();

    for pid in &plant_ids {
        let country = plant_country
            .get(pid)
            .map(String::as_str)
            .unwrap_or("US");
        let cal_code = plant_calendar_code
            .get(pid)
            .map(String::as_str)
            .unwrap_or("STD");
        let cal = bomcad_ops::service::transfers::TransferRoute::calendar(cal_code, country, today);

        let stock = supply.remove(pid).unwrap_or_default();
        let mut snap = PlantInventorySnapshot::new(company.clone(), pid.clone(), cal.clone());
        snap.unrestricted_available = stock.available;
        let mut p_receipts = Vec::new();
        let mut incoming = Decimal::ZERO;
        let mut uncommitted = Decimal::ZERO;
        for slot in stock.receipts {
            let mut receipt = slot.order;
            if receipt.part_id == part_id {
                incoming += receipt.qty;
                uncommitted += slot.free;
                all_part_receipts.push(json!({
                    "id": receipt.id,
                    "source": receipt.source,
                    "plant": receipt.plant.as_str(),
                    "due_date": receipt.due_date,
                    "open_qty": receipt.qty.normalize().to_string(),
                    "qty": slot.free.normalize().to_string(),
                }));
            }
            if slot.free > Decimal::ZERO {
                receipt.qty = slot.free;
                p_receipts.push(receipt);
            }
        }
        let part_avail = snap.available_qty(&part_id);
        let reserve_used = (req.qty_requested.min(part_avail) - (part_avail - stock.from_reserve))
            .max(Decimal::ZERO);
        let held = stock_report.stock(part_id_str, pid.as_str());
        let arrival = (pid != &requested_plant).then(|| {
            stock_report.route(part_id_str, pid.as_str(), requested_plant.as_str(), today).arrival(today)
        });
        plant_stocks_summary.push(json!({
            "replenishment_qty": stock.replenish.normalize().to_string(),
            "reserved": held.reserved.normalize().to_string(),
            "production_demand": held.production_demand().normalize().to_string(),
            "outbound": held.outbound.normalize().to_string(),
            "safety_stock": held.safety_stock.normalize().to_string(),
            "reserve_used": reserve_used.normalize().to_string(),
            "transferable": held.transferable().min(part_avail).normalize().to_string(),
            "earliest_arrival": arrival,
            "plant": pid.as_str(),
            "available": part_avail.normalize().to_string(),
            "on_hand": stock.on_hand.normalize().to_string(),
            "earlier_demand": stock.prior.normalize().to_string(),
            "incoming_qty": incoming.normalize().to_string(),
            "scheduled_receipt_qty": uncommitted.normalize().to_string(),
        }));
        snap = snap.with_scheduled_receipts(p_receipts);

        let mut bom_edges = Vec::<BomEdge>::new();
        let mut parents_with_bom = BTreeSet::new();
        let candidates: BTreeSet<_> = boms
            .iter()
            .filter(|b| &b.plant_id == pid)
            .map(|b| &b.parent_item_id)
            .collect();
        for parent in candidates {
            let rev = items
                .iter()
                .find(|item| &item.id == parent)
                .and_then(|item| item.revision.as_ref());
            let Some(bom) = bomcad_ops::service::hydration::select_effective_bom(
                &boms,
                &company,
                Some(pid),
                parent,
                rev,
                None,
                requested_date,
            ) else {
                continue;
            };
            for line in &bom.lines {
                if parent == &line.component_item_id
                    || !bomcad_ops::service::hydration::is_bom_line_in_effectivity_window(
                        line,
                        requested_date,
                    )
                {
                    continue;
                }
                parents_with_bom.insert(parent.clone());
                bom_edges.push(BomEdge {
                    parent: parent.clone(),
                    child: line.component_item_id.clone(),
                    qty_per: line.usage(bom.base_qty),
                    fixed_qty: line.fixed_qty,
                    scrap_rate: bomcad_mrp::scrap_fraction(line.component_scrap_pct),
                });
            }
        }

        let mut mrp_parts_map: BTreeMap<PartId, MrpPart> = BTreeMap::new();
        for item in &items {
            let plant_cfg = item.plant_mrp.get(pid.as_str());
            let has_bom = parents_with_bom.contains(&item.id);
            let make_or_buy = match item.kind {
                ItemKind::Manufactured | ItemKind::Phantom => MakeOrBuy::Make,
                _ if has_bom => MakeOrBuy::Make,
                _ => MakeOrBuy::Buy,
            };
            let default_lead = if matches!(make_or_buy, MakeOrBuy::Make) {
                5
            } else {
                7
            };
            let lead_days = plant_cfg
                .map(|c| c.lead_time_days)
                .filter(|d| *d > 0)
                .unwrap_or(default_lead);
            let safety_stock = plant_cfg
                .map(|c| c.safety_stock)
                .unwrap_or(Decimal::ZERO);
            mrp_parts_map.insert(
                item.id.clone(),
                MrpPart {
                    part_id: item.id.clone(),
                    plant: pid.clone(),
                    lead_days,
                    safety_stock,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy,
                    unit_cost: item.standard_unit_cost_6dp,
                    ..Default::default()
                },
            );
        }
        for edge in &bom_edges {
            mrp_parts_map
                .entry(edge.child.clone())
                .or_insert_with(|| MrpPart {
                    part_id: edge.child.clone(),
                    plant: pid.clone(),
                    lead_days: 7,
                    safety_stock: Decimal::ZERO,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: MakeOrBuy::Buy,
                    unit_cost: Decimal::ZERO,
                    ..Default::default()
                });
        }
        let mrp_parts: Vec<MrpPart> = mrp_parts_map.into_values().collect();

        let plant_wcs: Vec<WorkCenter> = work_centers
            .iter()
            .filter(|wc| &wc.plant_id == pid && wc.daily_capacity_minutes > 0)
            .map(|wc| {
                let effective_cap = wc
                    .daily_capacity_minutes
                    .saturating_mul(wc.machine_count.max(1));
                WorkCenter::new(
                    wc.id.clone(),
                    pid.clone(),
                    wc.name.clone(),
                    infer_wc_kind(&wc.name),
                    effective_cap,
                    wc.labor_rate_per_hr,
                    wc.machine_overhead_rate_per_hr,
                    cal.clone(),
                )
                .with_currency(ccy)
            })
            .collect();
        let wc_id_set: BTreeSet<String> = plant_wcs.iter().map(|w| w.id.0.clone()).collect();

        let aps_config = if !plant_wcs.is_empty() {
            let mut aps_routings: BTreeMap<PartId, Routing> = BTreeMap::new();
            for rt in routings.iter().filter(|r| &r.plant_id == pid) {
                let ops: Vec<RoutingOperation> = rt
                    .ops
                    .iter()
                    .filter(|op| wc_id_set.contains(&op.work_center_id))
                    .map(|op| RoutingOperation {
                        seq: op.op_seq,
                        work_center_id: WorkCenterId::new(op.work_center_id.clone()),
                        description: op.name.clone(),
                        setup_minutes: op.setup_minutes,
                        run_minutes_per_unit: op.run_minutes_per_unit,
                        queue_minutes: Decimal::ZERO,
                        min_send_ahead: op.min_send_ahead,
                        auto_release_on_confirm: op.auto_release_on_confirm,
                        linked_plate_or_guide: None,
                    })
                    .collect();
                if !ops.is_empty() {
                    aps_routings.insert(
                        rt.item_id.clone(),
                        Routing {
                            id: RoutingId::new(rt.id.clone()),
                            part_id: rt.item_id.clone(),
                            revision: rt.revision.clone(),
                            plant: pid.clone(),
                            operations: ops,
                        },
                    );
                }
            }

            let open_wos: Vec<WorkOrder> = wos
                .iter()
                .filter(|wo| {
                    &wo.plant_id == pid
                        && !matches!(
                            wo.status,
                            MasterWorkOrderStatus::Completed
                                | MasterWorkOrderStatus::Closed
                                | MasterWorkOrderStatus::Cancelled
                        )
                })
                .map(|wo| {
                    let unit = items_by_id
                        .get(&wo.item_id)
                        .map(|i| i.base_unit)
                        .unwrap_or(Unit::Ea);
                    WorkOrder {
                        id: WorkOrderId::new(&wo.id),
                        company: wo.company.clone(),
                        plant: wo.plant_id.clone(),
                        part_id: wo.item_id.clone(),
                        revision: wo.revision.clone(),
                        planned_qty: Qty::new(wo.qty_ordered, unit),
                        completed_qty: wo.qty_completed,
                        scrapped_qty: wo.qty_scrapped,
                        status: map_wo_status_for_aps(wo.status),
                        routing_id: RoutingId::new(
                            wo.routing_id
                                .clone()
                                .unwrap_or_else(|| format!("RT-{}", wo.item_id.as_str())),
                        ),
                        wbs_id: wo.wbs_id.clone(),
                        currency: ccy,
                        functional_currency: ccy,
                        fx_rate: Decimal::ONE,
                        standard_unit_cost: Decimal::ZERO,
                        planned_start: wo.start_date,
                        planned_due: wo.due_date,
                        actual_start: None,
                        actual_finish: None,
                        git_commit: wo.cad_commit.clone(),
                        reservations: Vec::new(),
                        confirmations: Vec::new(),
                        transfers: Vec::new(),
                        ownership: wo.ownership.clone(),
                        wip_material_cost: wo.actual_material_cost,
                        wip_labor_cost: Decimal::ZERO,
                        wip_machine_cost: Decimal::ZERO,
                        wip_scrapped_cost: Decimal::ZERO,
                        wip_completed_fg_cost: Decimal::ZERO,
                        variance_posted: Decimal::ZERO,
                        wip_functional_balance: Decimal::ZERO,
                    }
                })
                .collect();

            let mut cfg = ApsConfig::new(plant_wcs, aps_routings, open_wos);
            for outage in pm_outage_rows
                .iter()
                .filter(|o| o.active && o.plant == pid.as_str())
            {
                if !wc_id_set.contains(&outage.work_center_id) {
                    continue;
                }
                let start = NaiveDate::parse_from_str(&outage.start_date, "%Y-%m-%d")
                    .unwrap_or(today);
                let dur_hrs = Decimal::from_str(outage.duration_hours_str.trim())
                    .unwrap_or(Decimal::from(8));
                let extra_days = ((dur_hrs / Decimal::from(8)).ceil())
                    .normalize()
                    .to_string()
                    .parse::<i64>()
                    .unwrap_or(1)
                    .max(1)
                    - 1;
                cfg.pm_outages.push(PmBreakdownOutage {
                    order_id: outage.outage_id.clone(),
                    equipment_id: outage.equipment_id.clone(),
                    work_center_id: WorkCenterId::new(outage.work_center_id.clone()),
                    plant: Some(pid.clone()),
                    start_date: start,
                    end_date: start + Duration::days(extra_days),
                    capacity_share: Decimal::ONE,
                    reduced_capacity_minutes: Some(0),
                    is_breakdown: true,
                    reason: "Active PM breakdown outage".to_string(),
                });
            }
            Some(cfg)
        } else {
            None
        };

        snap = snap.with_manufacturing(mrp_parts, bom_edges, aps_config);
        network.add_plant(snap);
    }

    for from_p in &plant_ids {
        if from_p == &requested_plant { continue; }
        let route = stock_report.route(part_id_str, from_p.as_str(), requested_plant.as_str(), today);
        network.add_lane(TransferLane {
            from_plant: from_p.clone(),
            from_company: company.clone(),
            to_plant: requested_plant.clone(),
            to_company: company.clone(),
            transit_working_days: route.transit_days,
            customs_days: route.customs_days,
            transfer_cost_per_unit: Decimal::ZERO,
            currency: ccy,
            priority: if route.preferred { 1 } else { 10 },
        });
    }

    let local_available = network
        .plants
        .get(&requested_plant)
        .map(|p| p.available_qty(&part_id))
        .unwrap_or(Decimal::ZERO);

    let atp_query = AtpQuery {
        request_id: req
            .sales_order_id
            .clone()
            .unwrap_or_else(|| format!("ATP-{}", Utc::now().timestamp_millis())),
        part_id: part_id.clone(),
        requesting_company: company.clone(),
        requesting_plant: requested_plant.clone(),
        qty: req.qty_requested + replenish,
        request_date: today,
        requested_delivery_date: requested_date,
        allow_split: req.allow_split,
        allow_ctp: req.allow_ctp,
    };

    let mut promise = match evaluate_atp_ctp(&network, &atp_query) {
        Ok(res) => res,
        Err(_) if atp_query.allow_ctp => {
            let mut fallback = atp_query.clone();
            fallback.allow_ctp = false;
            evaluate_atp_ctp(&network, &fallback)?
        }
        Err(e) => return Err(WorkbenchError::Erp(e)),
    };

    let recommended_rescue_sto: Option<Value> = promise.legs.iter().find_map(|leg| {
        let FulfillmentLegKind::CrossPlantTransfer { transit_working_days, customs_days, .. } = leg.kind else {
            return None;
        };
        let stock = stock_report.stock(part_id_str, leg.source_plant.as_str());
        let qty = leg.qty.min(stock.transferable());
        if qty <= Decimal::ZERO { return None; }
        Some(json!({
            "from_plant": leg.source_plant.as_str(),
            "to_plant": requested_plant.as_str(),
            "part_id": part_id.as_str(),
            "qty": qty.normalize().to_string(),
            "estimated_arrival_date": leg.available_date,
            "transit_working_days": transit_working_days,
            "customs_days": customs_days,
        }))
    });

    // A shipment has to cover the destination's shortfall before any of it can go to a new buyer.
    if replenish > Decimal::ZERO {
        let mut held = replenish;
        for leg in &mut promise.legs {
            let committed = held.min(leg.qty);
            leg.qty -= committed;
            held -= committed;
        }
        promise.legs.retain(|leg| leg.qty > Decimal::ZERO);
        promise.requested_qty = req.qty_requested;
        promise.promised_qty = (promise.promised_qty - replenish).max(Decimal::ZERO);
        promise.shortage_qty = req.qty_requested - promise.promised_qty;
        promise.explanation = format!(
            "{requested_plant} needs {} for existing commitments and safety stock. {} of {} are available for this order.",
            replenish.normalize(), promise.promised_qty.normalize(), req.qty_requested.normalize(),
        );
    }

    let cross_plant_legs: Vec<_> = promise
        .legs
        .iter()
        .filter(|leg| {
            matches!(
                leg.kind,
                FulfillmentLegKind::CrossPlantTransfer { .. }
                    | FulfillmentLegKind::CrossPlantScheduledReceipt { .. }
            )
        })
        .cloned()
        .collect();

    let ctp_date: Option<NaiveDate> = promise.legs.iter().find_map(|leg| match leg.kind {
        FulfillmentLegKind::FiniteCtpMake {
            mfg_completion_date,
            ..
        } => Some(mfg_completion_date),
        _ => None,
    });

    let rescue_sto_recommended = recommended_rescue_sto.is_some();
    let can_promise_on_time = promise.on_time && promise.shortage_qty.is_zero();

    let view = json!({
        "company": company.as_str(),
        "part_id": part_id.as_str(),
        "requested_plant": requested_plant.as_str(),
        "qty_requested": req.qty_requested.normalize().to_string(),
        "promised_qty": promise.promised_qty.normalize().to_string(),
        "shortage_qty": promise.shortage_qty.normalize().to_string(),
        "requested_date": requested_date,
        "promised_date": promise.promised_date,
        "can_promise_on_time": can_promise_on_time,
        "fulfillment_path": promise.fulfillment_path,
        "source_plant": promise.source_plant.as_str(),
        "local_available": local_available.normalize().to_string(),
        "plant_stocks": plant_stocks_summary,
        "cross_plant_legs": cross_plant_legs,
        "scheduled_receipts": all_part_receipts,
        "ctp_date": ctp_date,
        "legs": promise.legs,
        "rescue_sto_recommended": rescue_sto_recommended,
        "recommended_rescue_sto": recommended_rescue_sto,
        "explanation": promise.explanation,
    });
    Ok((promise, view))
}

/// Stages a verified inter-plant rescue Stock Transfer Order (`stock_transfer`) into the
/// tenant approval queue.
pub fn stage_rescue_sto(
    db: &TenantDb,
    tenant: &str,
    caller: &WorkbenchCaller<'_>,
    req: StageRescueStoRequest,
    hooks: &dyn SalesWorkbenchHooks,
) -> WorkbenchResult<StageRescueStoOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let from_plant = PlantId::new(req.from_plant.trim());
    let to_plant = PlantId::new(req.to_plant.trim());
    if from_plant.as_str().is_empty() || to_plant.as_str().is_empty() {
        return Err(WorkbenchError::Validation(
            "from_plant and to_plant are required".into(),
        ));
    }
    if from_plant == to_plant {
        return Err(WorkbenchError::Validation(
            "from_plant and to_plant must be distinct plants".into(),
        ));
    }
    if req.part_id.trim().is_empty() {
        return Err(WorkbenchError::Validation(
            "part_id must not be empty".into(),
        ));
    }
    if req.qty <= Decimal::ZERO {
        return Err(WorkbenchError::Validation(
            "qty must be greater than zero".into(),
        ));
    }

    check_permission(
        caller.actor,
        Permission::WriteDraft,
        &company,
        Some(&to_plant),
    )?;
    check_permission(
        caller.actor,
        Permission::WriteDraft,
        &company,
        Some(&from_plant),
    )?;

    let today = bomcad_erp_core::calendar::business_date(Utc::now(), req.utc_offset_minutes);
    let stock = plant_stock_report(db, caller.actor, &company, Some(req.part_id.trim().into()))
        .map_err(|err| WorkbenchError::Internal(err.to_string()))?;
    let due_date = stock.check_request(
        req.part_id.trim(), (from_plant.as_str(), to_plant.as_str()), req.qty, today,
        parse_optional_date(req.due_date.as_deref(), "due_date")?, None,
    ).map_err(WorkbenchError::Validation)?;

    let sto_payload = json!({
        "sto_id": Value::Null,
        "utc_offset_minutes": req.utc_offset_minutes,
        "from_company": company.as_str(),
        "from_plant": from_plant.as_str(),
        "from_storage_location": Value::Null,
        "to_company": company.as_str(),
        "to_plant": to_plant.as_str(),
        "to_storage_location": Value::Null,
        "part_id": req.part_id.trim(),
        "quantity": req.qty,
        "due_date": due_date,
        "segment": normalize_opt_text(req.sales_order_id.clone()),
    });

    let summary = normalize_opt_text(req.reason).unwrap_or_else(|| {
        format!(
            "ATP rescue transfer of {} {} from {} to {}{}",
            req.qty.normalize(),
            req.part_id.trim(),
            from_plant.as_str(),
            to_plant.as_str(),
            req.sales_order_id
                .as_deref()
                .map(|s| format!(" for sales order {s}"))
                .unwrap_or_default()
        )
    });

    let source = if caller.is_agent {
        ProposalSource::ExternalAgent
    } else {
        ProposalSource::Human
    };

    let staged = hooks.stage_proposal(
        db,
        caller.actor,
        SalesProposalStageInput {
            area: WorkspaceArea::Operations,
            kind: "stock_transfer".to_string(),
            company: company.clone(),
            plant: Some(to_plant.clone()),
            title: format!(
                "Rescue STO: {} x {} ({} -> {})",
                req.qty.normalize(),
                req.part_id.trim(),
                from_plant.as_str(),
                to_plant.as_str()
            ),
            summary,
            source,
            required_roles: Vec::new(),
            payload: sto_payload,
            tenant_slug: tenant.to_string(),
        },
    )?;

    let event = json!({
        "kind": "proposal.created",
        "proposal_id": &staged.id,
        "area": &staged.area,
        "proposal_kind": &staged.kind,
        "company": &staged.company,
        "status": &staged.status,
        "actor": &caller.actor.id,
    });

    Ok(StageRescueStoOutcome {
        payload: json!({
            "proposal_id": &staged.id,
            "proposal": &staged.proposal_json,
            "verification": &staged.verification_json,
            "deep_link": &staged.deep_link_json,
            "message": format!("Rescue stock transfer {} staged in Approvals queue", staged.id),
        }),
        events: vec![event],
    })
}
