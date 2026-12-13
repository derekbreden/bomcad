use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{ErpResult, EventFilter, EventStore, InMemoryEventStore, PartId, PlantId};
use bomcad_ops::WorkCenterId;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::aps::{schedule_finite_capacity, ApsConfig, ApsSchedule, PmBreakdownOutage};
use crate::bom::BomEdge;
use crate::engine::{run_mrp, run_mrp_v2};
use crate::model::{
    IndependentDemand, MrpException, MrpExceptionKind, MrpInput, MrpOutput, MrpPartProfile,
    MrpV2Input, PlanningSegment, PlantPartKey, ScheduledReceipt, SupplySource,
};

/// Structural BOM mutation applied inside a [`WhatIfScenario`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BomChangeDelta {
    AddEdge(BomEdge),
    RemoveEdge {
        parent: PartId,
        child: PartId,
    },
    UpdateQty {
        parent: PartId,
        child: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        new_qty_per: Decimal,
    },
    SubstituteComponent {
        parent: PartId,
        old_child: PartId,
        new_child: PartId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        qty_per: Option<Decimal>,
    },
}

/// Atomic simulation delta applied to a cloned baseline [`MrpInput`] / [`ApsConfig`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhatIfDelta {
    AddRushOrder(IndependentDemand),
    SupplierLeadTimeSpike {
        part_id: PartId,
        extra_lead_days: u32,
    },
    SetLeadTime {
        part_id: PartId,
        lead_days: u32,
    },
    BomChange(BomChangeDelta),
    WorkCenterOutage {
        work_center_id: WorkCenterId,
        start_date: NaiveDate,
        end_date: NaiveDate,
        reduced_capacity_minutes: u32,
    },
    AdjustInitialStock {
        part_id: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        delta_qty: Decimal,
    },
    CancelScheduledReceipt {
        receipt_id: String,
    },
    /// Multi-plant initial stock adjustment targeting strictly `(part_id, plant)`.
    AdjustPlantInitialStock {
        part_id: PartId,
        plant: PlantId,
        #[serde(with = "rust_decimal::serde::str")]
        delta_qty: Decimal,
    },
    /// Applies SAP MRP 1–4 profile overrides to `(part_id, plant)` inside the scenario.
    SetPartProfile {
        part_id: PartId,
        plant: PlantId,
        profile: MrpPartProfile,
    },
    /// Reschedules an open Purchase Order scheduled receipt to `new_due_date`.
    ReschedulePo {
        receipt_id: String,
        new_due_date: NaiveDate,
    },
    /// Cancels an open Purchase Order scheduled receipt (removes it from scenario supply).
    CancelPo {
        receipt_id: String,
    },
    /// Reschedules an open Work Order (updates both MRP scheduled receipts / firmed PLOs and APS).
    RescheduleWo {
        work_order_id: String,
        new_due_date: NaiveDate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_start_date: Option<NaiveDate>,
    },
    /// Shifts an independent demand's due date and/or adjusts its quantity (`qty_delta`).
    DemandShift {
        demand_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_due_date: Option<NaiveDate>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "rust_decimal::serde::str_option"
        )]
        qty_delta: Option<Decimal>,
    },
    /// Work-center capacity outage or partial-day reduction (`0` = full outage).
    CapacityOutage {
        work_center_id: WorkCenterId,
        start_date: NaiveDate,
        end_date: NaiveDate,
        reduced_capacity_minutes: u32,
    },
}

/// Complete live-store hydration result produced by [`hydrate_scenario_from_store`].
#[derive(Debug, Clone)]
pub struct StoreHydration {
    pub mrp_input: MrpInput,
    pub mrp_v2_input: MrpV2Input,
    pub aps_config: Option<ApsConfig>,
    /// Live `ProjectQStock` balances strictly excluded from `PlantUnrestricted` and isolated into
    /// `mrp_v2_input.segment_initial_stock` under `PlanningSegment::ProjectWbs`.
    pub excluded_q_stock_balances: BTreeMap<(PartId, PlantId, String), Decimal>,
    pub hydrated_po_receipt_ids: Vec<String>,
    pub hydrated_pm_outages: Vec<PmBreakdownOutage>,
    pub saw_stock_events: bool,
}

/// Hydrates a baseline [`MrpInput`] with live `StockLedger` balances (strictly excluding
/// `ProjectQStock`, `Quarantine`, `Blocked`, and `InTransit` from unrestricted stock!) and live
/// open Purchase Order scheduled receipts replayed directly from `store` up to `as_of`.
pub fn hydrate_mrp_input_from_store(
    base_input: &MrpInput,
    store: &dyn EventStore,
    as_of: NaiveDate,
) -> ErpResult<MrpInput> {
    let hydrated = hydrate_scenario_from_store(base_input, None, store, as_of)?;
    Ok(hydrated.mrp_input)
}

/// Hydrates full multi-plant [`MrpV2Input`], legacy [`MrpInput`], and optional [`ApsConfig`]
/// directly from live `stock.*`, `po.*`, and `pm.*` events in `store` up to `as_of`:
///
/// - Live `StockLedger` `Unrestricted` balances populate `plant_initial_stock` per `(PartId, PlantId)`
/// - Live `ProjectQStock(wbs)` balances are **strictly excluded** from `PlantUnrestricted` and
///   isolated into `segment_initial_stock` under `PlanningSegment::ProjectWbs(wbs)`
/// - Live open PO receipts (`Approved` / `PartiallyReceived` with `open_qty > 0`) replace stale
///   static PO entries and drop cancelled / fully received POs
/// - Live open PM breakdowns and maintenance orders inject [`PmBreakdownOutage`]s into [`ApsConfig`]
pub fn hydrate_scenario_from_store(
    base_input: &MrpInput,
    base_aps: Option<&ApsConfig>,
    store: &dyn EventStore,
    as_of: NaiveDate,
) -> ErpResult<StoreHydration> {
    let all_events = store.query(&EventFilter::default())?;

    // 1. Replay live `stock.*` MATDOC balances strictly separated by (PartId, PlantId, Bucket).
    let mut saw_stock_events = false;
    let mut live_unrestricted: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    let mut live_q_stock: BTreeMap<(PartId, PlantId, String), Decimal> = BTreeMap::new();

    for ev in &all_events {
        if ev.aggregate_type != "stock" || !ev.event_type.starts_with("stock.") {
            continue;
        }
        let posting_date = ev
            .payload
            .get("posting_date")
            .and_then(|v| v.as_str())
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .unwrap_or_else(|| ev.occurred_at.date_naive());
        if posting_date > as_of {
            continue;
        }

        if let Some(deltas) = ev.payload.get("layer_deltas").and_then(|v| v.as_array()) {
            saw_stock_events = true;
            for delta in deltas {
                let Some(sk) = delta.get("stock_key") else {
                    continue;
                };
                let Some(part_str) = sk.get("part_id").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(plant_str) = sk.get("plant").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(qty_delta) = parse_json_decimal(delta.get("qty_delta")) else {
                    continue;
                };
                let part_id = PartId::new(part_str);
                let plant_id = PlantId::new(plant_str);
                match classify_stock_bucket(sk.get("bucket"), ev.payload.get("wbs_id")) {
                    ParsedBucket::Unrestricted => {
                        *live_unrestricted
                            .entry((part_id, plant_id))
                            .or_insert(Decimal::ZERO) += qty_delta;
                    }
                    ParsedBucket::ProjectQStock(wbs) => {
                        *live_q_stock
                            .entry((part_id, plant_id, wbs))
                            .or_insert(Decimal::ZERO) += qty_delta;
                    }
                    ParsedBucket::Excluded => {}
                }
            }
        } else if let Some(part_str) = ev.payload.get("part_id").and_then(|v| v.as_str()) {
            // Fallback for compact `stock.balance_ingested` / `StockMovementRequest` payloads.
            let plant_str = ev
                .payload
                .get("plant")
                .and_then(|v| v.as_str())
                .or_else(|| ev.plant.as_ref().map(|p| p.0.as_str()));
            let qty_opt = parse_json_decimal(ev.payload.get("qty_delta"))
                .or_else(|| parse_json_decimal(ev.payload.get("base_qty")))
                .or_else(|| {
                    ev.payload
                        .get("quantity")
                        .and_then(|q| parse_json_decimal(q.get("value")).or_else(|| parse_json_decimal(Some(q))))
                });
            if let (Some(plant_s), Some(qty_delta)) = (plant_str, qty_opt) {
                saw_stock_events = true;
                let part_id = PartId::new(part_str);
                let plant_id = PlantId::new(plant_s);
                match classify_stock_bucket(
                    ev.payload.get("bucket"),
                    ev.payload.get("wbs_id").or_else(|| ev.payload.get("wbs")),
                ) {
                    ParsedBucket::Unrestricted => {
                        *live_unrestricted
                            .entry((part_id, plant_id))
                            .or_insert(Decimal::ZERO) += qty_delta;
                    }
                    ParsedBucket::ProjectQStock(wbs) => {
                        *live_q_stock
                            .entry((part_id, plant_id, wbs))
                            .or_insert(Decimal::ZERO) += qty_delta;
                    }
                    ParsedBucket::Excluded => {}
                }
            }
        }
    }

    // 2. Replay live `po.*` Purchase Order lifecycle for open scheduled receipts.
    struct LivePoLine {
        line_no: u32,
        part_id: PartId,
        ordered_qty: Decimal,
        received_qty: Decimal,
        wbs_id: Option<String>,
        expected_delivery: Option<NaiveDate>,
    }
    struct LivePo {
        id: String,
        plant: PlantId,
        status: String,
        lines: Vec<LivePoLine>,
    }

    let mut live_pos: BTreeMap<String, LivePo> = BTreeMap::new();
    let mut seen_po_ids: BTreeSet<String> = BTreeSet::new();

    for ev in &all_events {
        if ev.aggregate_type != "po" {
            continue;
        }
        if ev.occurred_at.date_naive() > as_of {
            continue;
        }
        let po_id = ev.aggregate_id.clone();
        match ev.event_type.as_str() {
            "po.drafted" => {
                if live_pos.contains_key(&po_id) {
                    continue;
                }
                let plant = ev
                    .payload
                    .get("plant")
                    .and_then(|v| v.as_str())
                    .map(PlantId::new)
                    .or_else(|| ev.plant.clone())
                    .unwrap_or_else(|| PlantId::new("DEFAULT"));
                let status = ev
                    .payload
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("draft")
                    .to_string();
                let mut lines = Vec::new();
                if let Some(arr) = ev.payload.get("lines").and_then(|v| v.as_array()) {
                    for line in arr {
                        let Some(line_no) = line.get("line_no").and_then(|v| v.as_u64()) else {
                            continue;
                        };
                        let Some(part_str) = line.get("part_id").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let Some(ordered_qty) = parse_json_decimal(line.get("ordered_qty")) else {
                            continue;
                        };
                        let received_qty =
                            parse_json_decimal(line.get("received_qty")).unwrap_or(Decimal::ZERO);
                        let wbs_id = line
                            .get("wbs_id")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string);
                        let expected_delivery = line
                            .get("expected_delivery")
                            .and_then(|v| v.as_str())
                            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
                        lines.push(LivePoLine {
                            line_no: line_no as u32,
                            part_id: PartId::new(part_str),
                            ordered_qty,
                            received_qty,
                            wbs_id,
                            expected_delivery,
                        });
                    }
                }
                seen_po_ids.insert(po_id.clone());
                live_pos.insert(
                    po_id.clone(),
                    LivePo {
                        id: po_id,
                        plant,
                        status,
                        lines,
                    },
                );
            }
            "po.approved" => {
                if let Some(po) = live_pos.get_mut(&po_id) {
                    if po.status == "draft" {
                        po.status = "approved".into();
                    }
                }
            }
            "po.received" => {
                if let Some(po) = live_pos.get_mut(&po_id) {
                    if let Some(receipt) = ev.payload.get("receipt") {
                        let receipt_date = receipt
                            .get("receipt_date")
                            .and_then(|v| v.as_str())
                            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                            .unwrap_or_else(|| ev.occurred_at.date_naive());
                        if receipt_date > as_of {
                            continue;
                        }
                        if let Some(glines) = receipt.get("lines").and_then(|v| v.as_array()) {
                            for gl in glines {
                                let Some(line_no) = gl.get("po_line_no").and_then(|v| v.as_u64())
                                else {
                                    continue;
                                };
                                let Some(qty_rcvd) =
                                    parse_json_decimal(gl.get("quantity_received"))
                                else {
                                    continue;
                                };
                                if let Some(l) =
                                    po.lines.iter_mut().find(|l| l.line_no == line_no as u32)
                                {
                                    l.received_qty += qty_rcvd;
                                }
                            }
                        }
                    }
                    if let Some(ns) = ev.payload.get("new_status").and_then(|v| v.as_str()) {
                        po.status = ns.to_string();
                    } else if po.lines.iter().all(|l| l.received_qty >= l.ordered_qty) {
                        po.status = "received".into();
                    } else {
                        po.status = "partially_received".into();
                    }
                }
            }
            "po.updated" => {
                if let Some(po) = live_pos.get_mut(&po_id) {
                    if let Some(st) = ev.payload.get("status").and_then(|v| v.as_str()) {
                        po.status = st.to_string();
                    }
                    let top_delivery = ev
                        .payload
                        .get("expected_delivery")
                        .or_else(|| ev.payload.get("new_expected_delivery"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
                    if let Some(arr) = ev.payload.get("lines").and_then(|v| v.as_array()) {
                        for line in arr {
                            let Some(line_no) = line
                                .get("line_no")
                                .or_else(|| line.get("po_line_no"))
                                .and_then(|v| v.as_u64())
                            else {
                                continue;
                            };
                            if let Some(existing) =
                                po.lines.iter_mut().find(|l| l.line_no == line_no as u32)
                            {
                                if let Some(oq) = parse_json_decimal(line.get("ordered_qty")) {
                                    existing.ordered_qty = oq;
                                }
                                if let Some(ed) = line
                                    .get("expected_delivery")
                                    .or_else(|| line.get("new_expected_delivery"))
                                    .and_then(|v| v.as_str())
                                    .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                                {
                                    existing.expected_delivery = Some(ed);
                                }
                            } else if let (Some(part_str), Some(oq)) = (
                                line.get("part_id").and_then(|v| v.as_str()),
                                parse_json_decimal(line.get("ordered_qty")),
                            ) {
                                po.lines.push(LivePoLine {
                                    line_no: line_no as u32,
                                    part_id: PartId::new(part_str),
                                    ordered_qty: oq,
                                    received_qty: parse_json_decimal(line.get("received_qty"))
                                        .unwrap_or(Decimal::ZERO),
                                    wbs_id: line
                                        .get("wbs_id")
                                        .and_then(|v| v.as_str())
                                        .map(ToString::to_string),
                                    expected_delivery: line
                                        .get("expected_delivery")
                                        .or_else(|| line.get("new_expected_delivery"))
                                        .and_then(|v| v.as_str())
                                        .and_then(|s| {
                                            NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
                                        })
                                        .or(top_delivery),
                                });
                            }
                        }
                    } else if let Some(ed) = top_delivery {
                        for l in &mut po.lines {
                            l.expected_delivery = Some(ed);
                        }
                    }
                }
            }
            "po.rescheduled" => {
                if let Some(po) = live_pos.get_mut(&po_id) {
                    if let Some(arr) = ev.payload.get("lines").and_then(|v| v.as_array()) {
                        for entry in arr {
                            let Some(line_no) = entry
                                .get("line_no")
                                .or_else(|| entry.get("po_line_no"))
                                .and_then(|v| v.as_u64())
                            else {
                                continue;
                            };
                            let Some(new_dt) = entry
                                .get("new_expected_delivery")
                                .or_else(|| entry.get("expected_delivery"))
                                .and_then(|v| v.as_str())
                                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                            else {
                                continue;
                            };
                            if let Some(l) =
                                po.lines.iter_mut().find(|l| l.line_no == line_no as u32)
                            {
                                l.expected_delivery = Some(new_dt);
                            }
                        }
                    } else if let Some(new_dt) = ev
                        .payload
                        .get("new_expected_delivery")
                        .or_else(|| ev.payload.get("expected_delivery"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                    {
                        for l in &mut po.lines {
                            l.expected_delivery = Some(new_dt);
                        }
                    }
                }
            }
            "po.cancelled" => {
                if let Some(po) = live_pos.get_mut(&po_id) {
                    po.status = "cancelled".into();
                }
            }
            "po.closed" => {
                if let Some(po) = live_pos.get_mut(&po_id) {
                    po.status = "closed".into();
                }
            }
            _ => {}
        }
    }

    // 3. Replay live `pm.*` maintenance & breakdown events for persistent work-center outages!
    struct LivePmEquipment {
        work_center_id: WorkCenterId,
        capacity_share: Decimal,
    }
    struct LivePmOrder {
        order_id: String,
        equipment_id: String,
        work_center_id: WorkCenterId,
        plant: PlantId,
        kind: String,
        status: String,
        scheduled_start: NaiveDate,
        scheduled_end: NaiveDate,
        estimated_downtime_minutes: Option<u32>,
        description: String,
    }

    let mut pm_equipment: BTreeMap<String, LivePmEquipment> = BTreeMap::new();
    let mut pm_orders: BTreeMap<String, LivePmOrder> = BTreeMap::new();

    for ev in &all_events {
        if ev.aggregate_type != "pm" {
            continue;
        }
        if ev.occurred_at.date_naive() > as_of {
            continue;
        }
        match ev.event_type.as_str() {
            "pm.equipment_registered" => {
                if let Some(eq) = ev.payload.get("equipment") {
                    if let (Some(eq_id), Some(wc_id)) = (
                        eq.get("equipment_id").and_then(|v| v.as_str()),
                        eq.get("work_center_id").and_then(|v| v.as_str()),
                    ) {
                        let share = parse_json_decimal(eq.get("work_center_capacity_share"))
                            .unwrap_or(Decimal::ONE);
                        pm_equipment.insert(
                            eq_id.to_string(),
                            LivePmEquipment {
                                work_center_id: WorkCenterId::new(wc_id),
                                capacity_share: share,
                            },
                        );
                    }
                }
            }
            "pm.order_created" | "pm.breakdown_reported" => {
                if let Some(ord) = ev.payload.get("order") {
                    if let (Some(oid), Some(eq_id), Some(wc_id), Some(s_str), Some(e_str)) = (
                        ord.get("order_id").and_then(|v| v.as_str()),
                        ord.get("equipment_id").and_then(|v| v.as_str()),
                        ord.get("work_center_id").and_then(|v| v.as_str()),
                        ord.get("scheduled_start").and_then(|v| v.as_str()),
                        ord.get("scheduled_end").and_then(|v| v.as_str()),
                    ) {
                        if let (Ok(s_dt), Ok(e_dt)) = (
                            NaiveDate::parse_from_str(s_str, "%Y-%m-%d"),
                            NaiveDate::parse_from_str(e_str, "%Y-%m-%d"),
                        ) {
                            let plant = ord
                                .get("plant")
                                .and_then(|v| v.as_str())
                                .map(PlantId::new)
                                .or_else(|| ev.plant.clone())
                                .unwrap_or_else(|| PlantId::new("DEFAULT"));
                            let kind = ord
                                .get("kind")
                                .and_then(|v| v.as_str())
                                .unwrap_or(if ev.event_type == "pm.breakdown_reported" {
                                    "breakdown"
                                } else {
                                    "preventive"
                                })
                                .to_string();
                            let status = ord
                                .get("status")
                                .and_then(|v| v.as_str())
                                .unwrap_or("scheduled")
                                .to_string();
                            let description = ord
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("PM outage")
                                .to_string();
                            let estimated_downtime_minutes = ord
                                .get("estimated_downtime_minutes")
                                .or_else(|| ord.get("downtime_minutes"))
                                .or_else(|| ev.payload.get("estimated_downtime_minutes"))
                                .and_then(|v| v.as_u64())
                                .map(|m| m.min(u32::MAX as u64) as u32);
                            pm_orders.insert(
                                oid.to_string(),
                                LivePmOrder {
                                    order_id: oid.to_string(),
                                    equipment_id: eq_id.to_string(),
                                    work_center_id: WorkCenterId::new(wc_id),
                                    plant,
                                    kind,
                                    status,
                                    scheduled_start: s_dt,
                                    scheduled_end: e_dt,
                                    estimated_downtime_minutes,
                                    description,
                                },
                            );
                        }
                    }
                }
            }
            "pm.order_started" => {
                if let Some(oid) = ev.payload.get("order_id").and_then(|v| v.as_str()) {
                    if let Some(ord) = pm_orders.get_mut(oid) {
                        ord.status = "in_progress".into();
                    }
                }
            }
            "pm.order_waiting_parts" => {
                if let Some(oid) = ev.payload.get("order_id").and_then(|v| v.as_str()) {
                    if let Some(ord) = pm_orders.get_mut(oid) {
                        ord.status = "waiting_parts".into();
                    }
                }
            }
            "pm.order_completed" => {
                if let Some(oid) = ev.payload.get("order_id").and_then(|v| v.as_str()) {
                    if let Some(ord) = pm_orders.get_mut(oid) {
                        ord.status = "completed".into();
                    }
                }
            }
            "pm.order_cancelled" => {
                if let Some(oid) = ev.payload.get("order_id").and_then(|v| v.as_str()) {
                    if let Some(ord) = pm_orders.get_mut(oid) {
                        ord.status = "cancelled".into();
                    }
                }
            }
            _ => {}
        }
    }

    let mut hydrated_pm_outages: Vec<PmBreakdownOutage> = Vec::new();
    for ord in pm_orders.values() {
        let is_open = matches!(
            ord.status.as_str(),
            "scheduled" | "in_progress" | "waiting_parts"
        );
        if !is_open || ord.scheduled_end < as_of {
            continue;
        }
        let eq_share = pm_equipment
            .get(&ord.equipment_id)
            .map(|e| e.capacity_share)
            .unwrap_or(Decimal::ONE);
        let wc_id = pm_equipment
            .get(&ord.equipment_id)
            .map(|e| e.work_center_id.clone())
            .unwrap_or_else(|| ord.work_center_id.clone());
        let wc_daily_cap = base_aps
            .and_then(|cfg| {
                cfg.work_centers
                    .iter()
                    .find(|w| w.id == wc_id)
                    .map(|w| match cfg.wc_extensions.get(w.id.0.as_str()) {
                        Some(ext) => ext.effective_daily_capacity_minutes(w.daily_capacity_minutes),
                        None => w.daily_capacity_minutes,
                    })
            })
            .unwrap_or(480)
            .max(1);
        let share = match ord.estimated_downtime_minutes {
            Some(dt_min) if dt_min > 0 && dt_min < wc_daily_cap => {
                let frac = (Decimal::from(dt_min) / Decimal::from(wc_daily_cap)).min(Decimal::ONE);
                (eq_share * frac).min(Decimal::ONE)
            }
            _ => eq_share,
        };
        hydrated_pm_outages.push(PmBreakdownOutage {
            order_id: ord.order_id.clone(),
            equipment_id: ord.equipment_id.clone(),
            work_center_id: wc_id,
            plant: Some(ord.plant.clone()),
            start_date: ord.scheduled_start.max(as_of),
            end_date: ord.scheduled_end,
            capacity_share: share,
            reduced_capacity_minutes: None,
            is_breakdown: ord.kind == "breakdown",
            reason: ord.description.clone(),
        });
    }

    // 4. Construct hydrated `MrpInput` and `MrpV2Input`.
    let mut mrp_input = base_input.clone();
    let mut mrp_v2 = base_input.to_v2();

    // Respect plant/part scoping already applied to `base_input` (e.g. single-plant/company RBAC).
    // When `base_input.parts` is non-empty, only hydrate live stock/POs/PM outages belonging to
    // the in-scope (PartId, PlantId) pairs and plants so out-of-scope plants are never leaked.
    let scope_enforced = !base_input.parts.is_empty();
    let allowed_part_plants: BTreeSet<(PartId, PlantId)> = base_input
        .parts
        .iter()
        .map(|p| (p.part_id.clone(), p.plant.clone()))
        .collect();
    let allowed_plants: BTreeSet<PlantId> = base_input
        .parts
        .iter()
        .map(|p| p.plant.clone())
        .chain(base_input.independent_demands.iter().map(|d| d.plant.clone()))
        .chain(base_input.scheduled_receipts.iter().map(|r| r.plant.clone()))
        .collect();
    let in_scope_part_plant = |part: &PartId, plant: &PlantId| -> bool {
        !scope_enforced || allowed_part_plants.contains(&(part.clone(), plant.clone()))
    };

    if saw_stock_events {
        // Hydrate strict per-plant unrestricted stock (excluding ProjectQStock / Quarantine / Blocked / InTransit!).
        let mut live_by_part_legacy: BTreeMap<PartId, Decimal> = BTreeMap::new();
        // Start from zero for any part/plant that appeared in live stock events so depleted stock is 0!
        let mut live_parts: BTreeSet<PartId> = BTreeSet::new();
        for ((part_id, plant_id), qty) in &live_unrestricted {
            if !in_scope_part_plant(part_id, plant_id) {
                continue;
            }
            mrp_v2
                .plant_initial_stock
                .insert((part_id.clone(), plant_id.clone()), *qty);
            live_parts.insert(part_id.clone());
            *live_by_part_legacy.entry(part_id.clone()).or_insert(Decimal::ZERO) += *qty;
        }
        // Any part that ONLY had Q-stock (no unrestricted stock in live store) must have 0 unrestricted stock!
        for (part_id, plant_id, wbs) in live_q_stock.keys() {
            if !in_scope_part_plant(part_id, plant_id) {
                continue;
            }
            let q_qty = live_q_stock[&(part_id.clone(), plant_id.clone(), wbs.clone())];
            mrp_v2.segment_initial_stock.insert(
                PlantPartKey::project_wbs(part_id.clone(), plant_id.clone(), wbs.clone()),
                q_qty,
            );
            mrp_v2
                .plant_initial_stock
                .entry((part_id.clone(), plant_id.clone()))
                .or_insert(Decimal::ZERO);
            live_parts.insert(part_id.clone());
            live_by_part_legacy
                .entry(part_id.clone())
                .or_insert(Decimal::ZERO);
        }
        for part_id in &live_parts {
            let unrestr = live_by_part_legacy
                .get(part_id)
                .copied()
                .unwrap_or(Decimal::ZERO);
            mrp_input.initial_stock.insert(part_id.clone(), unrestr);
        }
    }

    // Replace/merge open PO scheduled receipts from live store.
    let mut hydrated_po_receipt_ids: Vec<String> = Vec::new();
    if !seen_po_ids.is_empty() {
        let strip_po = |r: &ScheduledReceipt| -> bool {
            if r.source != SupplySource::PurchaseOrder {
                return true;
            }
            // Drop any base PO receipt whose PO ID is now managed by the live EventStore.
            !seen_po_ids
                .iter()
                .any(|pid| r.id == *pid || r.id.starts_with(&format!("{pid}-L")))
        };
        mrp_input.scheduled_receipts.retain(&strip_po);
        mrp_v2.scheduled_receipts.retain(&strip_po);

        for po in live_pos.values() {
            if !matches!(po.status.as_str(), "approved" | "partially_received") {
                continue;
            }
            for line in &po.lines {
                if !in_scope_part_plant(&line.part_id, &po.plant) {
                    continue;
                }
                let open_qty = (line.ordered_qty - line.received_qty).max(Decimal::ZERO);
                if open_qty <= Decimal::ZERO {
                    continue;
                }
                let receipt_id = if po.lines.len() == 1 {
                    po.id.clone()
                } else {
                    format!("{}-L{}", po.id, line.line_no)
                };
                let due_date = line.expected_delivery.unwrap_or(as_of);
                let rec = ScheduledReceipt {
                    id: receipt_id.clone(),
                    part_id: line.part_id.clone(),
                    plant: po.plant.clone(),
                    source: SupplySource::PurchaseOrder,
                    due_date,
                    qty: open_qty,
                };
                if let Some(wbs) = &line.wbs_id {
                    mrp_v2
                        .receipt_segments
                        .insert(receipt_id.clone(), PlanningSegment::ProjectWbs(wbs.clone()));
                    mrp_v2.scheduled_receipts.push(rec);
                } else {
                    mrp_input.scheduled_receipts.push(rec.clone());
                    mrp_v2.scheduled_receipts.push(rec);
                }
                hydrated_po_receipt_ids.push(receipt_id);
            }
        }
    }

    // Filter PM outages to in-scope work centers / plants.
    if scope_enforced {
        let allowed_wcs: BTreeSet<WorkCenterId> = base_aps
            .map(|cfg| cfg.work_centers.iter().map(|wc| wc.id.clone()).collect())
            .unwrap_or_default();
        hydrated_pm_outages.retain(|o| {
            allowed_wcs.contains(&o.work_center_id)
                || o.plant.as_ref().is_some_and(|p| allowed_plants.contains(p))
        });
    }
    let excluded_q_stock_balances = if scope_enforced {
        live_q_stock
            .into_iter()
            .filter(|((part_id, plant_id, _), _)| in_scope_part_plant(part_id, plant_id))
            .collect()
    } else {
        live_q_stock
    };

    // 5. Inject live PM breakdown outages cleanly into `ApsConfig`.
    let aps_config = base_aps.map(|cfg| {
        let mut cloned = cfg.clone();
        for outage in &hydrated_pm_outages {
            cloned.inject_pm_outage(outage.clone());
        }
        cloned
    });

    Ok(StoreHydration {
        mrp_input,
        mrp_v2_input: mrp_v2,
        aps_config,
        excluded_q_stock_balances,
        hydrated_po_receipt_ids,
        hydrated_pm_outages,
        saw_stock_events,
    })
}

enum ParsedBucket {
    Unrestricted,
    ProjectQStock(String),
    Excluded,
}

fn classify_stock_bucket(
    bucket_val: Option<&serde_json::Value>,
    fallback_wbs: Option<&serde_json::Value>,
) -> ParsedBucket {
    let Some(val) = bucket_val else {
        return ParsedBucket::Unrestricted;
    };
    if let Some(s) = val.as_str() {
        return match s {
            "unrestricted" => ParsedBucket::Unrestricted,
            "project_q_stock" => {
                let wbs = fallback_wbs
                    .and_then(|v| v.as_str())
                    .unwrap_or("UNASSIGNED")
                    .to_string();
                ParsedBucket::ProjectQStock(wbs)
            }
            _ => ParsedBucket::Excluded,
        };
    }
    if let Some(obj) = val.as_object() {
        let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        return match kind {
            "unrestricted" => ParsedBucket::Unrestricted,
            "project_q_stock" => {
                let wbs = obj
                    .get("wbs_id")
                    .and_then(|v| v.as_str())
                    .or_else(|| fallback_wbs.and_then(|v| v.as_str()))
                    .unwrap_or("UNASSIGNED")
                    .to_string();
                ParsedBucket::ProjectQStock(wbs)
            }
            _ => ParsedBucket::Excluded,
        };
    }
    ParsedBucket::Excluded
}

fn parse_json_decimal(val: Option<&serde_json::Value>) -> Option<Decimal> {
    let v = val?;
    if let Some(s) = v.as_str() {
        return s.parse::<Decimal>().ok();
    }
    if let Some(i) = v.as_i64() {
        return Some(Decimal::from(i));
    }
    if let Some(f) = v.as_f64() {
        return Decimal::try_from(f).ok();
    }
    None
}

/// Root independent order whose feasible delivery date slipped in the what-if scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelayedRootOrder {
    pub root_demand_id: String,
    pub part_id: PartId,
    pub requested_due_date: NaiveDate,
    pub baseline_feasible_date: NaiveDate,
    pub scenario_feasible_date: NaiveDate,
    pub additional_delay_days: i64,
    pub cause: String,
}

/// Work-center capacity impact comparison between baseline and what-if scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapacityBottleneckDelta {
    pub work_center_id: WorkCenterId,
    #[serde(with = "rust_decimal::serde::str")]
    pub baseline_peak_load_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scenario_peak_load_pct: Decimal,
    pub baseline_overloaded_days: usize,
    pub scenario_overloaded_days: usize,
    pub additional_overloaded_days: i64,
}

/// Structured diff comparing baseline vs. what-if scenario MRP + APS outcomes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrpDiff {
    pub new_shortages: Vec<MrpException>,
    pub resolved_shortages: Vec<MrpException>,
    pub delayed_root_orders: Vec<DelayedRootOrder>,
    #[serde(with = "rust_decimal::serde::str")]
    pub baseline_total_spend: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scenario_total_spend: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub delta_spend: Decimal,
    pub capacity_bottlenecks: Vec<CapacityBottleneckDelta>,
    pub planned_order_count_delta: i64,
}

/// Complete execution result of a [`WhatIfScenario`].
pub struct WhatIfResult {
    pub scenario_name: String,
    pub baseline_mrp: MrpOutput,
    pub scenario_mrp: MrpOutput,
    pub baseline_aps: Option<ApsSchedule>,
    pub scenario_aps: Option<ApsSchedule>,
    pub diff: MrpDiff,
    /// Optional isolated event-store fork when created via `run_with_store_fork`.
    pub forked_store: Option<InMemoryEventStore>,
}

impl std::fmt::Debug for WhatIfResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhatIfResult")
            .field("scenario_name", &self.scenario_name)
            .field("baseline_mrp", &self.baseline_mrp)
            .field("scenario_mrp", &self.scenario_mrp)
            .field("baseline_aps", &self.baseline_aps)
            .field("scenario_aps", &self.scenario_aps)
            .field("diff", &self.diff)
            .field("has_forked_store", &self.forked_store.is_some())
            .finish()
    }
}

/// Branchable What-If Simulation cloning a baseline [`MrpInput`] + optional [`ApsConfig`],
/// applying deltas, running MRP + finite-capacity APS on both baseline and scenario,
/// and producing an actionable [`MrpDiff`].
#[derive(Debug, Clone)]
pub struct WhatIfScenario {
    pub name: String,
    pub baseline_mrp: MrpInput,
    pub baseline_aps: Option<ApsConfig>,
    pub deltas: Vec<WhatIfDelta>,
}

impl WhatIfScenario {
    pub fn new(name: impl Into<String>, baseline_mrp: MrpInput) -> Self {
        Self {
            name: name.into(),
            baseline_mrp,
            baseline_aps: None,
            deltas: Vec::new(),
        }
    }

    pub fn with_aps(mut self, aps_config: ApsConfig) -> Self {
        self.baseline_aps = Some(aps_config);
        self
    }

    pub fn apply(mut self, delta: WhatIfDelta) -> Self {
        self.deltas.push(delta);
        self
    }

    pub fn add_rush_order(self, demand: IndependentDemand) -> Self {
        self.apply(WhatIfDelta::AddRushOrder(demand))
    }

    pub fn spike_lead_time(self, part_id: impl Into<PartId>, extra_lead_days: u32) -> Self {
        self.apply(WhatIfDelta::SupplierLeadTimeSpike {
            part_id: part_id.into(),
            extra_lead_days,
        })
    }

    pub fn change_bom(self, change: BomChangeDelta) -> Self {
        self.apply(WhatIfDelta::BomChange(change))
    }

    pub fn add_work_center_outage(
        self,
        work_center_id: impl Into<WorkCenterId>,
        start_date: NaiveDate,
        end_date: NaiveDate,
        reduced_capacity_minutes: u32,
    ) -> Self {
        self.apply(WhatIfDelta::WorkCenterOutage {
            work_center_id: work_center_id.into(),
            start_date,
            end_date,
            reduced_capacity_minutes,
        })
    }

    /// Forks a new child scenario inheriting all deltas accumulated so far.
    pub fn branch(&self, new_name: impl Into<String>) -> Self {
        let mut cloned = self.clone();
        cloned.name = new_name.into();
        cloned
    }

    /// Builds the mutated `(MrpInput, Option<ApsConfig>)` without mutating the baseline.
    pub fn materialize(&self) -> (MrpInput, Option<ApsConfig>) {
        let mut mrp = self.baseline_mrp.clone();
        let mut aps = self.baseline_aps.clone();
        apply_deltas_to_legacy(&self.deltas, &mut mrp, &mut aps);
        (mrp, aps)
    }

    /// Runs baseline vs. scenario MRP + optional APS and computes the structured [`MrpDiff`].
    pub fn run(&self) -> ErpResult<WhatIfResult> {
        let baseline_mrp = run_mrp(&self.baseline_mrp)?;
        let (scenario_input, scenario_aps_cfg) = self.materialize();
        let scenario_mrp = run_mrp(&scenario_input)?;

        let baseline_aps = match &self.baseline_aps {
            Some(cfg) => Some(schedule_finite_capacity(
                self.baseline_mrp.planning_date,
                cfg,
                &baseline_mrp.planned_orders,
                &baseline_mrp.pegging_links,
            )?),
            None => None,
        };
        let scenario_aps = match &scenario_aps_cfg {
            Some(cfg) => Some(schedule_finite_capacity(
                scenario_input.planning_date,
                cfg,
                &scenario_mrp.planned_orders,
                &scenario_mrp.pegging_links,
            )?),
            None => None,
        };

        let diff = compute_diff(
            &self.baseline_mrp.to_v2(),
            &scenario_input.to_v2(),
            &baseline_mrp,
            &scenario_mrp,
            baseline_aps.as_ref(),
            scenario_aps.as_ref(),
        );

        Ok(WhatIfResult {
            scenario_name: self.name.clone(),
            baseline_mrp,
            scenario_mrp,
            baseline_aps,
            scenario_aps,
            diff,
            forked_store: None,
        })
    }

    /// Forks `source_store` into an isolated [`InMemoryEventStore`], hydrates live `StockLedger`
    /// unrestricted balances (strictly excluding `ProjectQStock`), live open PO receipts, and live
    /// PM breakdown outages from the forked store, and executes baseline vs. scenario MRP II + APS.
    pub fn run_with_store_fork(&self, source_store: &dyn EventStore) -> ErpResult<WhatIfResult> {
        let forked = InMemoryEventStore::fork_from(source_store)?;
        let hydrated = hydrate_scenario_from_store(
            &self.baseline_mrp,
            self.baseline_aps.as_ref(),
            &forked,
            self.baseline_mrp.planning_date,
        )?;

        let base_v2 = hydrated.mrp_v2_input;
        let base_aps_cfg = hydrated.aps_config;

        let mut scen_v2 = base_v2.clone();
        let mut scen_aps_cfg = base_aps_cfg.clone();
        apply_what_if_deltas_v2(&self.deltas, &mut scen_v2, &mut scen_aps_cfg);

        let baseline_mrp = run_mrp_v2(&base_v2)?;
        let scenario_mrp = run_mrp_v2(&scen_v2)?;

        let baseline_aps = match &base_aps_cfg {
            Some(cfg) => Some(schedule_finite_capacity(
                base_v2.planning_date,
                cfg,
                &baseline_mrp.planned_orders,
                &baseline_mrp.pegging_links,
            )?),
            None => None,
        };
        let scenario_aps = match &scen_aps_cfg {
            Some(cfg) => Some(schedule_finite_capacity(
                scen_v2.planning_date,
                cfg,
                &scenario_mrp.planned_orders,
                &scenario_mrp.pegging_links,
            )?),
            None => None,
        };

        let diff = compute_diff(
            &base_v2,
            &scen_v2,
            &baseline_mrp,
            &scenario_mrp,
            baseline_aps.as_ref(),
            scenario_aps.as_ref(),
        );

        Ok(WhatIfResult {
            scenario_name: self.name.clone(),
            baseline_mrp,
            scenario_mrp,
            baseline_aps,
            scenario_aps,
            diff,
            forked_store: Some(forked),
        })
    }
}

/// Executes a pure multi-plant SAP PP MRP II (`MrpV2Input`) What-If comparison without ever
/// downgrading to legacy v1 single-plant stock, returning baseline vs. scenario outputs and [`MrpDiff`].
pub fn run_what_if_v2_diff(
    base_input: &MrpV2Input,
    deltas: &[WhatIfDelta],
) -> ErpResult<WhatIfResult> {
    run_what_if_v2_diff_with_aps("what-if-v2", base_input, None, deltas)
}

/// Executes a pure multi-plant SAP PP MRP II (`MrpV2Input`) + optional finite-capacity APS
/// What-If comparison, returning baseline vs. scenario outputs and a structured [`MrpDiff`].
pub fn run_what_if_v2_diff_with_aps(
    scenario_name: impl Into<String>,
    base_input: &MrpV2Input,
    base_aps: Option<&ApsConfig>,
    deltas: &[WhatIfDelta],
) -> ErpResult<WhatIfResult> {
    let mut scen_input = base_input.clone();
    let mut scen_aps_cfg = base_aps.cloned();
    apply_what_if_deltas_v2(deltas, &mut scen_input, &mut scen_aps_cfg);

    let baseline_mrp = run_mrp_v2(base_input)?;
    let scenario_mrp = run_mrp_v2(&scen_input)?;

    let baseline_aps = match base_aps {
        Some(cfg) => Some(schedule_finite_capacity(
            base_input.planning_date,
            cfg,
            &baseline_mrp.planned_orders,
            &baseline_mrp.pegging_links,
        )?),
        None => None,
    };
    let scenario_aps = match &scen_aps_cfg {
        Some(cfg) => Some(schedule_finite_capacity(
            scen_input.planning_date,
            cfg,
            &scenario_mrp.planned_orders,
            &scenario_mrp.pegging_links,
        )?),
        None => None,
    };

    let diff = compute_diff(
        base_input,
        &scen_input,
        &baseline_mrp,
        &scenario_mrp,
        baseline_aps.as_ref(),
        scenario_aps.as_ref(),
    );

    Ok(WhatIfResult {
        scenario_name: scenario_name.into(),
        baseline_mrp,
        scenario_mrp,
        baseline_aps,
        scenario_aps,
        diff,
        forked_store: None,
    })
}

fn matches_receipt_or_po_id(candidate_id: &str, target_id: &str) -> bool {
    candidate_id == target_id || candidate_id.starts_with(&format!("{target_id}-L"))
}

fn apply_deltas_to_legacy(
    deltas: &[WhatIfDelta],
    mrp: &mut MrpInput,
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
            WhatIfDelta::BomChange(change) => apply_bom_change(change, &mut mrp.bom_edges),
            WhatIfDelta::WorkCenterOutage {
                work_center_id,
                start_date,
                end_date,
                reduced_capacity_minutes,
            }
            | WhatIfDelta::CapacityOutage {
                work_center_id,
                start_date,
                end_date,
                reduced_capacity_minutes,
            } => {
                if let Some(cfg) = aps {
                    cfg.set_outage(
                        work_center_id.clone(),
                        *start_date,
                        *end_date,
                        *reduced_capacity_minutes,
                    );
                }
            }
            WhatIfDelta::AdjustInitialStock { part_id, delta_qty }
            | WhatIfDelta::AdjustPlantInitialStock {
                part_id, delta_qty, ..
            } => {
                let cur = mrp
                    .initial_stock
                    .entry(part_id.clone())
                    .or_insert(Decimal::ZERO);
                *cur = (*cur + *delta_qty).max(Decimal::ZERO);
            }
            WhatIfDelta::CancelScheduledReceipt { receipt_id }
            | WhatIfDelta::CancelPo { receipt_id } => {
                mrp.scheduled_receipts
                    .retain(|r| !matches_receipt_or_po_id(&r.id, receipt_id));
            }
            WhatIfDelta::ReschedulePo {
                receipt_id,
                new_due_date,
            } => {
                for r in &mut mrp.scheduled_receipts {
                    if matches_receipt_or_po_id(&r.id, receipt_id) {
                        r.due_date = *new_due_date;
                    }
                }
            }
            WhatIfDelta::RescheduleWo {
                work_order_id,
                new_due_date,
                new_start_date,
            } => {
                for r in &mut mrp.scheduled_receipts {
                    if r.id == *work_order_id {
                        r.due_date = *new_due_date;
                    }
                }
                if let Some(cfg) = aps {
                    for wo in &mut cfg.open_work_orders {
                        if wo.id.0 == *work_order_id {
                            let shift_days = (*new_due_date - wo.planned_due).num_days();
                            wo.planned_due = *new_due_date;
                            if let Some(s) = new_start_date {
                                wo.planned_start = *s;
                            } else if let Some(shifted) =
                                wo.planned_start.checked_add_signed(chrono::Duration::days(shift_days))
                            {
                                wo.planned_start = shifted;
                            }
                        }
                    }
                }
            }
            WhatIfDelta::DemandShift {
                demand_id,
                new_due_date,
                qty_delta,
            } => {
                for dem in &mut mrp.independent_demands {
                    if dem.id == *demand_id {
                        if let Some(dt) = new_due_date {
                            dem.due_date = *dt;
                        }
                        if let Some(dq) = qty_delta {
                            dem.qty = (dem.qty + *dq).max(Decimal::ZERO);
                        }
                    }
                }
            }
            WhatIfDelta::SetPartProfile { .. } => {}
        }
    }
}

/// Applies a slice of [`WhatIfDelta`] mutations cleanly to a cloned multi-plant [`MrpV2Input`]
/// and optional [`ApsConfig`].
pub fn apply_what_if_deltas_v2(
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
            WhatIfDelta::BomChange(change) => {
                apply_bom_change(change, &mut mrp.bom_edges);
                apply_bom_change_v2(change, &mut mrp.plant_bom_edges, &mut mrp.date_effective_bom);
            }
            WhatIfDelta::WorkCenterOutage {
                work_center_id,
                start_date,
                end_date,
                reduced_capacity_minutes,
            }
            | WhatIfDelta::CapacityOutage {
                work_center_id,
                start_date,
                end_date,
                reduced_capacity_minutes,
            } => {
                if let Some(cfg) = aps {
                    cfg.set_outage(
                        work_center_id.clone(),
                        *start_date,
                        *end_date,
                        *reduced_capacity_minutes,
                    );
                }
            }
            WhatIfDelta::AdjustInitialStock { part_id, delta_qty } => {
                let mut touched_plant = false;
                for ((pid, _), cur) in &mut mrp.plant_initial_stock {
                    if pid == part_id {
                        *cur = (*cur + *delta_qty).max(Decimal::ZERO);
                        touched_plant = true;
                    }
                }
                if !touched_plant {
                    let cur = mrp
                        .initial_stock
                        .entry(part_id.clone())
                        .or_insert(Decimal::ZERO);
                    *cur = (*cur + *delta_qty).max(Decimal::ZERO);
                }
            }
            WhatIfDelta::AdjustPlantInitialStock {
                part_id,
                plant,
                delta_qty,
            } => {
                let cur = mrp
                    .plant_initial_stock
                    .entry((part_id.clone(), plant.clone()))
                    .or_insert(Decimal::ZERO);
                *cur = (*cur + *delta_qty).max(Decimal::ZERO);
            }
            WhatIfDelta::CancelScheduledReceipt { receipt_id }
            | WhatIfDelta::CancelPo { receipt_id } => {
                mrp.scheduled_receipts
                    .retain(|r| !matches_receipt_or_po_id(&r.id, receipt_id));
            }
            WhatIfDelta::ReschedulePo {
                receipt_id,
                new_due_date,
            } => {
                for r in &mut mrp.scheduled_receipts {
                    if matches_receipt_or_po_id(&r.id, receipt_id) {
                        r.due_date = *new_due_date;
                    }
                }
            }
            WhatIfDelta::RescheduleWo {
                work_order_id,
                new_due_date,
                new_start_date,
            } => {
                for r in &mut mrp.scheduled_receipts {
                    if r.id == *work_order_id {
                        r.due_date = *new_due_date;
                    }
                }
                for fo in &mut mrp.firmed_planned_orders {
                    if fo.id == *work_order_id {
                        let shift_days = (*new_due_date - fo.due_date).num_days();
                        fo.due_date = *new_due_date;
                        if let Some(s) = new_start_date {
                            fo.start_date = *s;
                        } else if let Some(shifted) =
                            fo.start_date.checked_add_signed(chrono::Duration::days(shift_days))
                        {
                            fo.start_date = shifted;
                        }
                    }
                }
                if let Some(cfg) = aps {
                    for wo in &mut cfg.open_work_orders {
                        if wo.id.0 == *work_order_id {
                            let shift_days = (*new_due_date - wo.planned_due).num_days();
                            wo.planned_due = *new_due_date;
                            if let Some(s) = new_start_date {
                                wo.planned_start = *s;
                            } else if let Some(shifted) =
                                wo.planned_start.checked_add_signed(chrono::Duration::days(shift_days))
                            {
                                wo.planned_start = shifted;
                            }
                        }
                    }
                }
            }
            WhatIfDelta::DemandShift {
                demand_id,
                new_due_date,
                qty_delta,
            } => {
                for dem in &mut mrp.independent_demands {
                    if dem.id == *demand_id {
                        if let Some(dt) = new_due_date {
                            dem.due_date = *dt;
                        }
                        if let Some(dq) = qty_delta {
                            dem.qty = (dem.qty + *dq).max(Decimal::ZERO);
                        }
                    }
                }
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

fn apply_bom_change_v2(
    change: &BomChangeDelta,
    plant_bom_edges: &mut Vec<crate::bom::PlantBomEdge>,
    date_effective_bom: &mut Vec<crate::sap_extensions::DateEffectiveBomEdge>,
) {
    match change {
        BomChangeDelta::AddEdge(_) => {}
        BomChangeDelta::RemoveEdge { parent, child } => {
            plant_bom_edges.retain(|e| !(&e.parent == parent && &e.child == child));
            date_effective_bom.retain(|e| !(&e.parent == parent && &e.child == child));
        }
        BomChangeDelta::UpdateQty {
            parent,
            child,
            new_qty_per,
        } => {
            for e in plant_bom_edges.iter_mut() {
                if &e.parent == parent && &e.child == child {
                    e.qty_per = *new_qty_per;
                }
            }
            for e in date_effective_bom.iter_mut() {
                if &e.parent == parent && &e.child == child {
                    e.qty_per = *new_qty_per;
                }
            }
        }
        BomChangeDelta::SubstituteComponent {
            parent,
            old_child,
            new_child,
            qty_per,
        } => {
            for e in plant_bom_edges.iter_mut() {
                if &e.parent == parent && &e.child == old_child {
                    e.child = new_child.clone();
                    if let Some(q) = qty_per {
                        e.qty_per = *q;
                    }
                }
            }
            for e in date_effective_bom.iter_mut() {
                if &e.parent == parent && &e.child == old_child {
                    e.child = new_child.clone();
                    if let Some(q) = qty_per {
                        e.qty_per = *q;
                    }
                }
            }
        }
    }
}

fn apply_bom_change(change: &BomChangeDelta, bom_edges: &mut Vec<BomEdge>) {
    match change {
        BomChangeDelta::AddEdge(edge) => bom_edges.push(edge.clone()),
        BomChangeDelta::RemoveEdge { parent, child } => {
            bom_edges.retain(|e| !(&e.parent == parent && &e.child == child));
        }
        BomChangeDelta::UpdateQty {
            parent,
            child,
            new_qty_per,
        } => {
            for e in bom_edges.iter_mut() {
                if &e.parent == parent && &e.child == child {
                    e.qty_per = *new_qty_per;
                }
            }
        }
        BomChangeDelta::SubstituteComponent {
            parent,
            old_child,
            new_child,
            qty_per,
        } => {
            for e in bom_edges.iter_mut() {
                if &e.parent == parent && &e.child == old_child {
                    e.child = new_child.clone();
                    if let Some(q) = qty_per {
                        e.qty_per = *q;
                    }
                }
            }
        }
    }
}

fn is_shortage_like(kind: MrpExceptionKind) -> bool {
    matches!(
        kind,
        MrpExceptionKind::Shortage | MrpExceptionKind::PastDue | MrpExceptionKind::SafetyStockBreach
    )
}

fn exception_key(e: &MrpException) -> (PartId, Option<PlantId>, MrpExceptionKind, NaiveDate, Decimal) {
    (e.part_id.clone(), e.plant.clone(), e.kind, e.date, e.qty)
}

fn compute_diff(
    baseline_input: &MrpV2Input,
    scenario_input: &MrpV2Input,
    base_mrp: &MrpOutput,
    scen_mrp: &MrpOutput,
    base_aps: Option<&ApsSchedule>,
    scen_aps: Option<&ApsSchedule>,
) -> MrpDiff {
    let base_short_keys: BTreeSet<_> = base_mrp
        .exceptions
        .iter()
        .filter(|e| is_shortage_like(e.kind))
        .map(exception_key)
        .collect();
    let scen_short_keys: BTreeSet<_> = scen_mrp
        .exceptions
        .iter()
        .filter(|e| is_shortage_like(e.kind))
        .map(exception_key)
        .collect();

    let new_shortages: Vec<MrpException> = scen_mrp
        .exceptions
        .iter()
        .filter(|e| is_shortage_like(e.kind) && !base_short_keys.contains(&exception_key(e)))
        .cloned()
        .collect();

    let resolved_shortages: Vec<MrpException> = base_mrp
        .exceptions
        .iter()
        .filter(|e| is_shortage_like(e.kind) && !scen_short_keys.contains(&exception_key(e)))
        .cloned()
        .collect();

    let base_root_dates = root_feasible_dates(baseline_input, base_mrp, base_aps);
    let scen_root_dates = root_feasible_dates(scenario_input, scen_mrp, scen_aps);

    let mut delayed_root_orders = Vec::new();
    for dem in &scenario_input.independent_demands {
        let base_dt = base_root_dates
            .get(&dem.id)
            .map(|(dt, _)| *dt)
            .unwrap_or(dem.due_date);
        let (scen_dt, cause) = scen_root_dates
            .get(&dem.id)
            .cloned()
            .unwrap_or_else(|| (dem.due_date, "On time".into()));

        if scen_dt > base_dt || (scen_dt > dem.due_date && !base_root_dates.contains_key(&dem.id)) {
            let add_delay = (scen_dt - base_dt).num_days().max(0);
            delayed_root_orders.push(DelayedRootOrder {
                root_demand_id: dem.id.clone(),
                part_id: dem.part_id.clone(),
                requested_due_date: dem.due_date,
                baseline_feasible_date: base_dt,
                scenario_feasible_date: scen_dt,
                additional_delay_days: add_delay,
                cause,
            });
        }
    }

    let mut capacity_bottlenecks = Vec::new();
    if let (Some(b_aps), Some(s_aps)) = (base_aps, scen_aps) {
        let mut all_wcs: BTreeSet<WorkCenterId> = BTreeSet::new();
        all_wcs.extend(b_aps.work_center_loads.keys().cloned());
        all_wcs.extend(s_aps.work_center_loads.keys().cloned());
        for wc_id in all_wcs {
            let b_peak = b_aps
                .work_center_loads
                .get(&wc_id)
                .map(|l| l.peak_unconstrained_load_pct)
                .unwrap_or(Decimal::ZERO);
            let s_peak = s_aps
                .work_center_loads
                .get(&wc_id)
                .map(|l| l.peak_unconstrained_load_pct)
                .unwrap_or(Decimal::ZERO);
            let b_ov = b_aps
                .work_center_loads
                .get(&wc_id)
                .map(|l| l.overloaded_days)
                .unwrap_or(0);
            let s_ov = s_aps
                .work_center_loads
                .get(&wc_id)
                .map(|l| l.overloaded_days)
                .unwrap_or(0);
            if s_ov > b_ov || s_peak > b_peak || s_ov > 0 {
                capacity_bottlenecks.push(CapacityBottleneckDelta {
                    work_center_id: wc_id,
                    baseline_peak_load_pct: b_peak,
                    scenario_peak_load_pct: s_peak,
                    baseline_overloaded_days: b_ov,
                    scenario_overloaded_days: s_ov,
                    additional_overloaded_days: (s_ov as i64) - (b_ov as i64),
                });
            }
        }
    }

    let delta_spend = scen_mrp.total_planned_spend - base_mrp.total_planned_spend;
    let planned_order_count_delta =
        (scen_mrp.planned_orders.len() as i64) - (base_mrp.planned_orders.len() as i64);

    MrpDiff {
        new_shortages,
        resolved_shortages,
        delayed_root_orders,
        baseline_total_spend: base_mrp.total_planned_spend,
        scenario_total_spend: scen_mrp.total_planned_spend,
        delta_spend,
        capacity_bottlenecks,
        planned_order_count_delta,
    }
}

fn root_feasible_dates(
    input: &MrpV2Input,
    mrp: &MrpOutput,
    aps: Option<&ApsSchedule>,
) -> BTreeMap<String, (NaiveDate, String)> {
    let mut plo_by_id: BTreeMap<&str, &crate::model::PlannedOrder> = BTreeMap::new();
    for plo in &mrp.planned_orders {
        plo_by_id.insert(plo.id.as_str(), plo);
    }
    let mut rec_by_id: BTreeMap<&str, &ScheduledReceipt> = BTreeMap::new();
    for rec in &input.scheduled_receipts {
        rec_by_id.insert(rec.id.as_str(), rec);
    }

    let mut result: BTreeMap<String, (NaiveDate, String)> = BTreeMap::new();
    for dem in &input.independent_demands {
        let mut feasible = dem.due_date;
        let mut cause = "On time".to_string();

        for link in mrp.pegging_for_root_demand(&dem.id) {
            if let Some(plo) = plo_by_id.get(link.planned_order_id.as_str()) {
                if plo.start_date < input.planning_date {
                    let slip_wd = input
                        .calendar
                        .working_days_between(plo.start_date, input.planning_date);
                    let pushed = input.calendar.add_working_days(dem.due_date, slip_wd);
                    if pushed > feasible {
                        feasible = pushed;
                        cause = format!(
                            "Material shortage on '{}' ({}, start {} < {})",
                            plo.part_id, plo.id, plo.start_date, input.planning_date
                        );
                    }
                }

                if let Some(sched) = aps {
                    if let Some(ctp) = sched.order_ctps.get(&plo.id) {
                        if ctp.ctp_date > plo.due_date {
                            let cap_slip = (ctp.ctp_date - plo.due_date).num_days();
                            let pushed = if link.level == 0 {
                                ctp.ctp_date
                            } else {
                                dem.due_date + chrono::Duration::days(cap_slip)
                            };
                            if pushed > feasible {
                                feasible = pushed;
                                cause = format!(
                                    "Capacity bottleneck on {:?} delaying '{}' ({}) to {}",
                                    ctp.bottleneck_work_center, plo.part_id, plo.id, ctp.ctp_date
                                );
                            }
                        }
                    }
                }
            } else if let Some(rec) = rec_by_id.get(link.planned_order_id.as_str()) {
                if rec.due_date > dem.due_date && rec.due_date > feasible {
                    feasible = rec.due_date;
                    cause = format!(
                        "Late scheduled receipt '{}' ({}) arriving {} after due {}",
                        rec.id, rec.part_id, rec.due_date, dem.due_date
                    );
                }
                if let Some(sched) = aps {
                    if let Some(ctp) = sched.order_ctps.get(&rec.id) {
                        if ctp.ctp_date > dem.due_date && ctp.ctp_date > feasible {
                            feasible = ctp.ctp_date;
                            cause = format!(
                                "Work order '{}' ({}) finite CTP {} past due {}",
                                rec.id, rec.part_id, ctp.ctp_date, dem.due_date
                            );
                        }
                    }
                }
            }
        }

        result.insert(dem.id.clone(), (feasible, cause));
    }
    result
}
