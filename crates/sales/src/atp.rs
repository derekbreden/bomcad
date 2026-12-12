//! Multi-Plant Available-to-Promise (ATP) & Finite-Capacity Capable-to-Promise (CTP) Engine.
//!
//! Directly eliminates the SAP Business One blind-ATP problem: when a regional entity/plant
//! (such as `MX-01` Monterrey) is stocked out locally, the engine automatically evaluates:
//! 1. Local unrestricted stock (projected directly from [`StockLedger`]) and scheduled receipts.
//! 2. Cross-plant transferable stock & scheduled receipts across sibling plants (`US-01`, `DE-01`)
//!    with intercompany STO transit + customs clearance working-day lead times.
//! 3. Finite-capacity manufacturing CTP via [`bomcad_mrp::run_mrp`] and
//!    [`bomcad_mrp::schedule_finite_capacity`] across local or hub plants (respecting BOM
//!    component lead times, open work orders, work-center daily minutes, and machine outages).

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, ErpError, ErpResult, PartId, PlantId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_mrp::{
    ApsConfig, BomEdge, CompactBom, DemandSource, IndependentDemand, MakeOrBuy, MrpInput, MrpPart,
    PlannedOrder, PlannedOrderKind, ScheduledReceipt, run_mrp, schedule_finite_capacity,
};
use bomcad_ops::WorkCenterId;

/// Directed inter-plant or intercompany logistics transfer lane (`from_plant -> to_plant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferLane {
    pub from_plant: PlantId,
    pub from_company: CompanyCode,
    pub to_plant: PlantId,
    pub to_company: CompanyCode,
    /// Working days in physical transit (truck, air, ocean).
    pub transit_working_days: u32,
    /// Additional customs/border clearance working days (0 for domestic transfers).
    pub customs_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub transfer_cost_per_unit: Decimal,
    pub currency: Currency,
    /// Lower value wins ties when promised delivery dates are equal.
    pub priority: u32,
}

impl TransferLane {
    pub fn is_intercompany(&self) -> bool {
        self.from_company != self.to_company
    }

    pub fn total_transit_days(&self) -> u32 {
        self.transit_working_days + self.customs_days
    }
}

/// Real-time inventory, open supply, BOM, and finite work-center capacity state for one plant.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlantInventorySnapshot {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub calendar: BusinessCalendar,
    /// Freely available unrestricted stock (`on_hand - reserved`, excluding Q-stock/Quarantine/Blocked).
    pub unrestricted_available: BTreeMap<PartId, Decimal>,
    /// Open firm scheduled supply receipts (PO, WO, incoming STO) at this plant.
    pub scheduled_receipts: Vec<ScheduledReceipt>,
    /// MRP planning master parts at this plant (needed for CTP manufacturing explosion).
    pub mrp_parts: Vec<MrpPart>,
    /// Multi-level BOM edges for parts manufactured at this plant.
    pub bom_edges: Vec<BomEdge>,
    /// Finite work-center capacity, routings, open work orders, and outages for APS/CTP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aps_config: Option<ApsConfig>,
    /// Internal pick/pack/dispatch handling days at this plant.
    pub shipping_handling_days: u32,
}

impl PlantInventorySnapshot {
    pub fn new(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        calendar: BusinessCalendar,
    ) -> Self {
        Self {
            company: company.into(),
            plant: plant.into(),
            calendar,
            unrestricted_available: BTreeMap::new(),
            scheduled_receipts: Vec::new(),
            mrp_parts: Vec::new(),
            bom_edges: Vec::new(),
            aps_config: None,
            shipping_handling_days: 0,
        }
    }

    /// Populates unrestricted available stock directly from a projected [`StockLedger`],
    /// automatically excluding Project Q-Stock (`1330`), Quarantine (`1340`), In-Transit (`1390`),
    /// and Blocked buckets so customer orders never steal ETO project stock or quarantined lots.
    pub fn from_ledger(
        ledger: &StockLedger,
        plant: impl Into<PlantId>,
        calendar: BusinessCalendar,
    ) -> Self {
        let plant = plant.into();
        let mut unrestricted_available: BTreeMap<PartId, Decimal> = BTreeMap::new();
        for pos in ledger.positions() {
            if pos.key.plant == plant && matches!(pos.key.bucket, StockBucket::Unrestricted) {
                let avail = pos.available();
                if avail > Decimal::ZERO {
                    *unrestricted_available
                        .entry(pos.key.part_id.clone())
                        .or_insert(Decimal::ZERO) += avail;
                }
            }
        }
        Self {
            company: ledger.company.clone(),
            plant,
            calendar,
            unrestricted_available,
            scheduled_receipts: Vec::new(),
            mrp_parts: Vec::new(),
            bom_edges: Vec::new(),
            aps_config: None,
            shipping_handling_days: 0,
        }
    }

    pub fn with_stock(mut self, part_id: impl Into<PartId>, available_qty: Decimal) -> Self {
        self.unrestricted_available
            .insert(part_id.into(), available_qty.max(Decimal::ZERO));
        self
    }

    pub fn with_scheduled_receipts(mut self, receipts: Vec<ScheduledReceipt>) -> Self {
        self.scheduled_receipts = receipts;
        self
    }

    pub fn with_manufacturing(
        mut self,
        mrp_parts: Vec<MrpPart>,
        bom_edges: Vec<BomEdge>,
        aps_config: Option<ApsConfig>,
    ) -> Self {
        self.mrp_parts = mrp_parts;
        self.bom_edges = bom_edges;
        self.aps_config = aps_config;
        self
    }

    pub fn with_handling_days(mut self, days: u32) -> Self {
        self.shipping_handling_days = days;
        self
    }

    pub fn available_qty(&self, part_id: &PartId) -> Decimal {
        self.unrestricted_available
            .get(part_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    pub fn can_make(&self, part_id: &PartId) -> bool {
        self.mrp_parts
            .iter()
            .any(|p| &p.part_id == part_id && matches!(p.make_or_buy, MakeOrBuy::Make))
    }
}

/// Multi-entity / multi-plant network topology evaluated by [`evaluate_atp_ctp`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GlobalAtpNetwork {
    pub plants: BTreeMap<PlantId, PlantInventorySnapshot>,
    pub lanes: Vec<TransferLane>,
}

impl GlobalAtpNetwork {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_plant(&mut self, snapshot: PlantInventorySnapshot) {
        self.plants.insert(snapshot.plant.clone(), snapshot);
    }

    pub fn add_lane(&mut self, lane: TransferLane) {
        self.lanes.push(lane);
    }

    pub fn incoming_lanes(&self, to_plant: &PlantId) -> Vec<&TransferLane> {
        let mut lanes: Vec<&TransferLane> = self
            .lanes
            .iter()
            .filter(|l| &l.to_plant == to_plant)
            .collect();
        lanes.sort_by(|a, b| {
            a.total_transit_days()
                .cmp(&b.total_transit_days())
                .then_with(|| a.priority.cmp(&b.priority))
                .then_with(|| a.transfer_cost_per_unit.cmp(&b.transfer_cost_per_unit))
                .then_with(|| a.from_plant.cmp(&b.from_plant))
        });
        lanes
    }
}

/// Customer demand query submitted to the Multi-Plant ATP/CTP engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtpQuery {
    pub request_id: String,
    pub part_id: PartId,
    pub requesting_company: CompanyCode,
    pub requesting_plant: PlantId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    /// Planning/order date (today).
    pub request_date: NaiveDate,
    pub requested_delivery_date: NaiveDate,
    /// Allow fulfilling across multiple plants/sources when no single source covers full quantity.
    pub allow_split: bool,
    /// Allow finite-capacity manufacturing CTP evaluation when stock & scheduled receipts fall short.
    pub allow_ctp: bool,
}

/// Top-level fulfillment strategy decided by ATP/CTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FulfillmentPath {
    LocalStock,
    IntercompanySto,
    MakeToOrder,
    Split,
}

/// Granular supply source for one leg of an ATP/CTP fulfillment plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FulfillmentLegKind {
    LocalUnrestricted,
    LocalScheduledReceipt {
        receipt_id: String,
    },
    CrossPlantTransfer {
        is_intercompany: bool,
        transit_working_days: u32,
        customs_days: u32,
    },
    CrossPlantScheduledReceipt {
        receipt_id: String,
        is_intercompany: bool,
        transit_working_days: u32,
        customs_days: u32,
    },
    FiniteCtpMake {
        planned_order_id: String,
        finite_start_date: NaiveDate,
        mfg_completion_date: NaiveDate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bottleneck_work_center: Option<WorkCenterId>,
        transit_days: u32,
    },
}

/// One allocated supply leg contributing toward a customer promise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocationLeg {
    pub source_plant: PlantId,
    pub source_company: CompanyCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    /// Date this leg is ready for customer dispatch at `requesting_plant`.
    pub available_date: NaiveDate,
    pub kind: FulfillmentLegKind,
    pub note: String,
}

/// Exact ATP/CTP delivery promise returned by [`evaluate_atp_ctp`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromiseResult {
    pub part_id: PartId,
    pub requesting_plant: PlantId,
    #[serde(with = "rust_decimal::serde::str")]
    pub requested_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub promised_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub shortage_qty: Decimal,
    pub requested_delivery_date: NaiveDate,
    /// Earliest feasible complete delivery date (`None` if `shortage_qty > 0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promised_date: Option<NaiveDate>,
    pub source_plant: PlantId,
    pub fulfillment_path: FulfillmentPath,
    pub on_time: bool,
    pub legs: Vec<AllocationLeg>,
    pub explanation: String,
}

#[derive(Debug, Clone)]
struct SupplyBucket {
    source_plant: PlantId,
    source_company: CompanyCode,
    available_qty: Decimal,
    available_date: NaiveDate,
    is_local: bool,
    priority: u32,
    cost_per_unit: Decimal,
    kind: FulfillmentLegKind,
    note: String,
}

#[derive(Debug, Clone)]
struct CtpCandidate {
    mfg_plant: PlantId,
    mfg_company: CompanyCode,
    planned_order_id: String,
    finite_start_date: NaiveDate,
    mfg_completion_date: NaiveDate,
    delivered_date: NaiveDate,
    transit_days: u32,
    priority: u32,
    bottleneck_work_center: Option<WorkCenterId>,
}

/// Evaluates Multi-Plant ATP & Finite-Capacity CTP for a customer order at `query.requesting_plant`.
pub fn evaluate_atp_ctp(network: &GlobalAtpNetwork, query: &AtpQuery) -> ErpResult<PromiseResult> {
    if query.qty <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "ATP query '{}' qty must be positive, got {}",
            query.request_id, query.qty
        )));
    }
    let local_plant = network.plants.get(&query.requesting_plant).ok_or_else(|| {
        ErpError::NotFound(format!(
            "requesting plant '{}' not found in GlobalAtpNetwork",
            query.requesting_plant
        ))
    })?;

    let mut notes: Vec<String> = Vec::new();
    let local_avail = local_plant.available_qty(&query.part_id);
    let local_ready = ready_date_at_plant(local_plant, query.request_date);

    // 1. Fast path: local unrestricted stock covers 100% of demand.
    if local_avail >= query.qty {
        let on_time = local_ready <= query.requested_delivery_date;
        let explanation = format!(
            "Local unrestricted stock at {} ({} available >= {} requested) fulfills order on {}.",
            local_plant.plant, local_avail, query.qty, local_ready
        );
        return Ok(PromiseResult {
            part_id: query.part_id.clone(),
            requesting_plant: query.requesting_plant.clone(),
            requested_qty: query.qty,
            promised_qty: query.qty,
            shortage_qty: Decimal::ZERO,
            requested_delivery_date: query.requested_delivery_date,
            promised_date: Some(local_ready),
            source_plant: local_plant.plant.clone(),
            fulfillment_path: FulfillmentPath::LocalStock,
            on_time,
            legs: vec![AllocationLeg {
                source_plant: local_plant.plant.clone(),
                source_company: local_plant.company.clone(),
                qty: query.qty,
                available_date: local_ready,
                kind: FulfillmentLegKind::LocalUnrestricted,
                note: explanation.clone(),
            }],
            explanation,
        });
    }

    notes.push(format!(
        "Local {} unrestricted stock is {} (short {} of {} requested).",
        local_plant.plant,
        local_avail,
        query.qty - local_avail,
        query.qty
    ));

    // 2. Collect all existing & scheduled supply buckets across local + sibling plants.
    let mut buckets: Vec<SupplyBucket> = Vec::new();

    if local_avail > Decimal::ZERO {
        buckets.push(SupplyBucket {
            source_plant: local_plant.plant.clone(),
            source_company: local_plant.company.clone(),
            available_qty: local_avail,
            available_date: local_ready,
            is_local: true,
            priority: 0,
            cost_per_unit: Decimal::ZERO,
            kind: FulfillmentLegKind::LocalUnrestricted,
            note: format!(
                "{} units local unrestricted at {} ready {}",
                local_avail, local_plant.plant, local_ready
            ),
        });
    }

    for r in &local_plant.scheduled_receipts {
        if r.part_id == query.part_id && r.qty > Decimal::ZERO {
            let ready = ready_date_at_plant(local_plant, r.due_date.max(query.request_date));
            buckets.push(SupplyBucket {
                source_plant: local_plant.plant.clone(),
                source_company: local_plant.company.clone(),
                available_qty: r.qty,
                available_date: ready,
                is_local: true,
                priority: 0,
                cost_per_unit: Decimal::ZERO,
                kind: FulfillmentLegKind::LocalScheduledReceipt {
                    receipt_id: r.id.clone(),
                },
                note: format!(
                    "{} units scheduled receipt {} at {} ready {}",
                    r.qty, r.id, local_plant.plant, ready
                ),
            });
        }
    }

    let incoming_lanes = network.incoming_lanes(&query.requesting_plant);
    for lane in &incoming_lanes {
        let Some(donor) = network.plants.get(&lane.from_plant) else {
            continue;
        };
        let transit_total = lane.total_transit_days();
        let donor_avail = donor.available_qty(&query.part_id);
        if donor_avail > Decimal::ZERO {
            let ship_date = ready_date_at_plant(donor, query.request_date);
            let arrival = local_plant
                .calendar
                .add_working_days(ship_date, i64::from(transit_total));
            buckets.push(SupplyBucket {
                source_plant: donor.plant.clone(),
                source_company: donor.company.clone(),
                available_qty: donor_avail,
                available_date: arrival,
                is_local: false,
                priority: lane.priority,
                cost_per_unit: lane.transfer_cost_per_unit,
                kind: FulfillmentLegKind::CrossPlantTransfer {
                    is_intercompany: lane.is_intercompany(),
                    transit_working_days: lane.transit_working_days,
                    customs_days: lane.customs_days,
                },
                note: format!(
                    "{} units transferable from {} ({}) -> {} in {} working days ({}+{} customs), arriving {}",
                    donor_avail,
                    donor.plant,
                    donor.company,
                    local_plant.plant,
                    transit_total,
                    lane.transit_working_days,
                    lane.customs_days,
                    arrival
                ),
            });
        } else {
            notes.push(format!("Sibling plant {} has 0 unrestricted stock.", donor.plant));
        }

        for r in &donor.scheduled_receipts {
            if r.part_id == query.part_id && r.qty > Decimal::ZERO {
                let ship_date = ready_date_at_plant(donor, r.due_date.max(query.request_date));
                let arrival = local_plant
                    .calendar
                    .add_working_days(ship_date, i64::from(transit_total));
                buckets.push(SupplyBucket {
                    source_plant: donor.plant.clone(),
                    source_company: donor.company.clone(),
                    available_qty: r.qty,
                    available_date: arrival,
                    is_local: false,
                    priority: lane.priority,
                    cost_per_unit: lane.transfer_cost_per_unit,
                    kind: FulfillmentLegKind::CrossPlantScheduledReceipt {
                        receipt_id: r.id.clone(),
                        is_intercompany: lane.is_intercompany(),
                        transit_working_days: lane.transit_working_days,
                        customs_days: lane.customs_days,
                    },
                    note: format!(
                        "{} units donor scheduled receipt {} at {} -> {} arriving {}",
                        r.qty, r.id, donor.plant, local_plant.plant, arrival
                    ),
                });
            }
        }
    }

    buckets.sort_by(|a, b| {
        a.available_date
            .cmp(&b.available_date)
            .then_with(|| (!a.is_local).cmp(&(!b.is_local)))
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| a.cost_per_unit.cmp(&b.cost_per_unit))
            .then_with(|| a.source_plant.cmp(&b.source_plant))
    });

    // 3. Evaluate best single-plant stock/receipt candidate (e.g. full local w/ receipt OR full STO from US-01/DE-01).
    let mut best_single_stock: Option<(NaiveDate, bool, u32, Decimal, PlantId, Vec<AllocationLeg>)> =
        None;

    let mut buckets_by_plant: BTreeMap<PlantId, Vec<&SupplyBucket>> = BTreeMap::new();
    for b in &buckets {
        buckets_by_plant
            .entry(b.source_plant.clone())
            .or_default()
            .push(b);
    }

    for (plant_id, pbuckets) in &buckets_by_plant {
        let mut rem = query.qty;
        let mut legs = Vec::new();
        let mut max_date = query.request_date;
        for b in pbuckets {
            if rem <= Decimal::ZERO {
                break;
            }
            let take = rem.min(b.available_qty);
            if take <= Decimal::ZERO {
                continue;
            }
            rem -= take;
            if b.available_date > max_date {
                max_date = b.available_date;
            }
            legs.push(AllocationLeg {
                source_plant: b.source_plant.clone(),
                source_company: b.source_company.clone(),
                qty: take,
                available_date: b.available_date,
                kind: b.kind.clone(),
                note: b.note.clone(),
            });
        }
        if rem.is_zero() {
            let first = pbuckets[0];
            let cand = (
                max_date,
                !first.is_local,
                first.priority,
                first.cost_per_unit,
                plant_id.clone(),
                legs,
            );
            let replace = match &best_single_stock {
                None => true,
                Some(cur) => {
                    (cand.0, cand.1, cand.2, cand.3, &cand.4)
                        < (cur.0, cur.1, cur.2, cur.3, &cur.4)
                }
            };
            if replace {
                best_single_stock = Some(cand);
            }
        }
    }

    // 4. Evaluate split across stock/receipt buckets (if permitted).
    let mut split_stock_legs: Vec<AllocationLeg> = Vec::new();
    let mut split_rem = query.qty;
    let mut split_max_date = query.request_date;
    if query.allow_split {
        for b in &buckets {
            if split_rem <= Decimal::ZERO {
                break;
            }
            let take = split_rem.min(b.available_qty);
            if take <= Decimal::ZERO {
                continue;
            }
            split_rem -= take;
            if b.available_date > split_max_date {
                split_max_date = b.available_date;
            }
            split_stock_legs.push(AllocationLeg {
                source_plant: b.source_plant.clone(),
                source_company: b.source_company.clone(),
                qty: take,
                available_date: b.available_date,
                kind: b.kind.clone(),
                note: b.note.clone(),
            });
        }
    }

    // 5. Evaluate Finite-Capacity CTP (Make-to-Order) candidates when stock doesn't satisfy on-time
    //    or when there is a global stock shortage.
    let full_ctp = if query.allow_ctp {
        best_ctp_for_qty(network, local_plant, &incoming_lanes, query, query.qty)?
    } else {
        None
    };

    let split_plus_ctp = if query.allow_split && query.allow_ctp && split_rem > Decimal::ZERO && !split_stock_legs.is_empty() {
        best_ctp_for_qty(network, local_plant, &incoming_lanes, query, split_rem)?.map(|ctp| {
            let mut legs = split_stock_legs.clone();
            let final_date = split_max_date.max(ctp.delivered_date);
            legs.push(ctp_to_leg(&ctp, split_rem, &local_plant.plant));
            (final_date, legs, ctp)
        })
    } else {
        None
    };

    // 6. Pick optimal complete promise (earliest promised_date; on tie prefer single source over split,
    //    and stock/STO over MakeToOrder).
    struct CompleteCandidate {
        promised_date: NaiveDate,
        leg_count: usize,
        path_rank: u8, // 0=LocalStock, 1=IntercompanySto, 2=Split, 3=MakeToOrder
        source_plant: PlantId,
        path: FulfillmentPath,
        legs: Vec<AllocationLeg>,
        summary: String,
    }

    let mut candidates: Vec<CompleteCandidate> = Vec::new();

    if let Some((date, is_remote, _prio, _cost, src_plant, legs)) = best_single_stock {
        let path = if !is_remote {
            FulfillmentPath::LocalStock
        } else {
            FulfillmentPath::IntercompanySto
        };
        let summary = if path == FulfillmentPath::LocalStock {
            format!(
                "Fulfilled locally at {} (including scheduled receipts) by {}.",
                src_plant, date
            )
        } else {
            format!(
                "Cross-plant STO from {} -> {} fulfills {} units by {}.",
                src_plant, local_plant.plant, query.qty, date
            )
        };
        candidates.push(CompleteCandidate {
            promised_date: date,
            leg_count: legs.len(),
            path_rank: if path == FulfillmentPath::LocalStock { 0 } else { 1 },
            source_plant: src_plant,
            path,
            legs,
            summary,
        });
    }

    if query.allow_split && split_rem.is_zero() && !split_stock_legs.is_empty() {
        let distinct_plants: std::collections::BTreeSet<&PlantId> =
            split_stock_legs.iter().map(|l| &l.source_plant).collect();
        if distinct_plants.len() > 1 {
            let primary = split_stock_legs
                .iter()
                .max_by(|a, b| a.qty.cmp(&b.qty))
                .map(|l| l.source_plant.clone())
                .unwrap_or_else(|| query.requesting_plant.clone());
            let leg_desc: Vec<String> = split_stock_legs
                .iter()
                .map(|l| format!("{} from {} ({})", l.qty, l.source_plant, l.available_date))
                .collect();
            candidates.push(CompleteCandidate {
                promised_date: split_max_date,
                leg_count: split_stock_legs.len(),
                path_rank: 2,
                source_plant: primary,
                path: FulfillmentPath::Split,
                legs: split_stock_legs.clone(),
                summary: format!(
                    "Multi-plant split fulfillment [{}] completes by {}.",
                    leg_desc.join(" + "),
                    split_max_date
                ),
            });
        }
    }

    if let Some(ctp) = full_ctp {
        let leg = ctp_to_leg(&ctp, query.qty, &local_plant.plant);
        let bn = ctp
            .bottleneck_work_center
            .as_ref()
            .map(|w| format!(" (bottleneck work center: {w})"))
            .unwrap_or_default();
        let transit_str = if ctp.transit_days > 0 {
            format!(" + {}d STO transit to {}", ctp.transit_days, local_plant.plant)
        } else {
            String::new()
        };
        candidates.push(CompleteCandidate {
            promised_date: ctp.delivered_date,
            leg_count: 1,
            path_rank: 3,
            source_plant: ctp.mfg_plant.clone(),
            path: FulfillmentPath::MakeToOrder,
            legs: vec![leg],
            summary: format!(
                "Global stock exhausted; finite-capacity CTP Make-to-Order at {} starts {}, finishes {}{}{} -> promised {}.",
                ctp.mfg_plant,
                ctp.finite_start_date,
                ctp.mfg_completion_date,
                bn,
                transit_str,
                ctp.delivered_date
            ),
        });
    }

    if let Some((final_date, legs, ctp)) = split_plus_ctp {
        let leg_desc: Vec<String> = legs
            .iter()
            .map(|l| format!("{} from {} ({})", l.qty, l.source_plant, l.available_date))
            .collect();
        candidates.push(CompleteCandidate {
            promised_date: final_date,
            leg_count: legs.len(),
            path_rank: 2,
            source_plant: ctp.mfg_plant,
            path: FulfillmentPath::Split,
            legs,
            summary: format!(
                "Split stock + finite CTP [{}] completes by {}.",
                leg_desc.join(" + "),
                final_date
            ),
        });
    }

    candidates.sort_by(|a, b| {
        a.promised_date
            .cmp(&b.promised_date)
            .then_with(|| a.leg_count.cmp(&b.leg_count))
            .then_with(|| a.path_rank.cmp(&b.path_rank))
            .then_with(|| a.source_plant.cmp(&b.source_plant))
    });

    if let Some(best) = candidates.into_iter().next() {
        notes.push(best.summary);
        return Ok(PromiseResult {
            part_id: query.part_id.clone(),
            requesting_plant: query.requesting_plant.clone(),
            requested_qty: query.qty,
            promised_qty: query.qty,
            shortage_qty: Decimal::ZERO,
            requested_delivery_date: query.requested_delivery_date,
            promised_date: Some(best.promised_date),
            source_plant: best.source_plant,
            fulfillment_path: best.path,
            on_time: best.promised_date <= query.requested_delivery_date,
            legs: best.legs,
            explanation: notes.join(" "),
        });
    }

    // 7. Unable to fulfill full quantity: return partial availability (if split) and exact shortage_qty.
    let partial_legs = if query.allow_split {
        split_stock_legs
    } else {
        Vec::new()
    };
    let promised_qty: Decimal = partial_legs.iter().map(|l| l.qty).sum();
    let shortage_qty = (query.qty - promised_qty).max(Decimal::ZERO);
    let path = if partial_legs.len() > 1 {
        FulfillmentPath::Split
    } else if let Some(first) = partial_legs.first() {
        if first.source_plant == query.requesting_plant {
            FulfillmentPath::LocalStock
        } else {
            FulfillmentPath::IntercompanySto
        }
    } else {
        FulfillmentPath::LocalStock
    };
    let source_plant = partial_legs
        .first()
        .map(|l| l.source_plant.clone())
        .unwrap_or_else(|| query.requesting_plant.clone());

    notes.push(format!(
        "Unfulfilled shortage of {} units (promised {} of {}).",
        shortage_qty, promised_qty, query.qty
    ));

    Ok(PromiseResult {
        part_id: query.part_id.clone(),
        requesting_plant: query.requesting_plant.clone(),
        requested_qty: query.qty,
        promised_qty,
        shortage_qty,
        requested_delivery_date: query.requested_delivery_date,
        promised_date: None,
        source_plant,
        fulfillment_path: path,
        on_time: false,
        legs: partial_legs,
        explanation: notes.join(" "),
    })
}

fn ready_date_at_plant(plant: &PlantInventorySnapshot, base_date: NaiveDate) -> NaiveDate {
    let start = plant.calendar.next_working_day(base_date);
    plant
        .calendar
        .add_working_days(start, i64::from(plant.shipping_handling_days))
}

fn ctp_to_leg(ctp: &CtpCandidate, qty: Decimal, dest_plant: &PlantId) -> AllocationLeg {
    AllocationLeg {
        source_plant: ctp.mfg_plant.clone(),
        source_company: ctp.mfg_company.clone(),
        qty,
        available_date: ctp.delivered_date,
        kind: FulfillmentLegKind::FiniteCtpMake {
            planned_order_id: ctp.planned_order_id.clone(),
            finite_start_date: ctp.finite_start_date,
            mfg_completion_date: ctp.mfg_completion_date,
            bottleneck_work_center: ctp.bottleneck_work_center.clone(),
            transit_days: ctp.transit_days,
        },
        note: format!(
            "Finite CTP Make-to-Order {} at {} ({} -> {}), delivered to {} on {}",
            ctp.planned_order_id,
            ctp.mfg_plant,
            ctp.finite_start_date,
            ctp.mfg_completion_date,
            dest_plant,
            ctp.delivered_date
        ),
    }
}

fn best_ctp_for_qty(
    network: &GlobalAtpNetwork,
    local_plant: &PlantInventorySnapshot,
    incoming_lanes: &[&TransferLane],
    query: &AtpQuery,
    qty_to_make: Decimal,
) -> ErpResult<Option<CtpCandidate>> {
    let mut best: Option<CtpCandidate> = None;

    // Candidate 1: manufacture directly at requesting_plant.
    if local_plant.can_make(&query.part_id)
        && let Some(cand) = run_plant_finite_ctp(
            local_plant,
            local_plant,
            0,
            0,
            query,
            qty_to_make,
        )?
    {
        best = Some(cand);
    }

    // Candidate 2: manufacture at any connected hub plant and transfer via STO lane.
    for lane in incoming_lanes {
        let Some(hub) = network.plants.get(&lane.from_plant) else {
            continue;
        };
        if !hub.can_make(&query.part_id) {
            continue;
        }
        if let Some(cand) = run_plant_finite_ctp(
            hub,
            local_plant,
            lane.total_transit_days(),
            lane.priority,
            query,
            qty_to_make,
        )? {
            let better = match &best {
                None => true,
                Some(cur) => {
                    (cand.delivered_date, cand.priority, &cand.mfg_plant)
                        < (cur.delivered_date, cur.priority, &cur.mfg_plant)
                }
            };
            if better {
                best = Some(cand);
            }
        }
    }

    Ok(best)
}

/// Runs real `bomcad-mrp` explosion + finite-capacity APS scheduling (`schedule_finite_capacity`)
/// at `mfg_plant`, propagating realistic component purchase/subassembly lead times forward from
/// `query.request_date` so CTP never promises before raw material can physically arrive.
fn run_plant_finite_ctp(
    mfg_plant: &PlantInventorySnapshot,
    dest_plant: &PlantInventorySnapshot,
    transit_days: u32,
    priority: u32,
    query: &AtpQuery,
    qty_to_make: Decimal,
) -> ErpResult<Option<CtpCandidate>> {
    let part_map: BTreeMap<&PartId, &MrpPart> = mfg_plant
        .mrp_parts
        .iter()
        .map(|p| (&p.part_id, p))
        .collect();
    let Some(top_part) = part_map.get(&query.part_id).copied() else {
        return Ok(None);
    };

    // Exclude top-level on-hand stock & top-level receipts because `qty_to_make` is the exact
    // net quantity that must be manufactured; preserve all lower-level component stock & receipts!
    let mut initial_stock = mfg_plant.unrestricted_available.clone();
    initial_stock.insert(query.part_id.clone(), Decimal::ZERO);
    let scheduled_receipts: Vec<ScheduledReceipt> = mfg_plant
        .scheduled_receipts
        .iter()
        .filter(|r| r.part_id != query.part_id)
        .cloned()
        .collect();

    let request_wd = mfg_plant.calendar.next_working_day(query.request_date);
    let factory_target_due = if transit_days > 0 {
        dest_plant
            .calendar
            .sub_working_days(query.requested_delivery_date, i64::from(transit_days))
            .max(request_wd)
    } else {
        query.requested_delivery_date.max(request_wd)
    };

    // Run MRP with ASAP due date (`request_wd`) to explode all required BOM subassemblies
    // and net existing component stock cleanly for earliest-possible CTP forward scheduling.
    let mrp_input = MrpInput {
        planning_date: query.request_date,
        calendar: mfg_plant.calendar.clone(),
        parts: mfg_plant.mrp_parts.clone(),
        bom_edges: mfg_plant.bom_edges.clone(),
        initial_stock,
        scheduled_receipts: scheduled_receipts.clone(),
        independent_demands: vec![IndependentDemand {
            id: format!("CTP-{}", query.request_id),
            part_id: query.part_id.clone(),
            plant: mfg_plant.plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: request_wd,
            qty: qty_to_make,
        }],
    };

    let mrp_out = run_mrp(&mrp_input)?;
    let Some(top_plo) = mrp_out
        .planned_orders
        .iter()
        .find(|o| o.part_id == query.part_id && matches!(o.kind, PlannedOrderKind::Make))
    else {
        return Ok(None);
    };

    // Forward-propagate realistic material readiness from `request_wd` across all Buy/Transfer
    // child orders (checking whether earlier firm component scheduled receipts cover the need).
    let mut adjusted_orders: Vec<PlannedOrder> = mrp_out.planned_orders.clone();
    let mut realistic_ready_by_plo: BTreeMap<String, NaiveDate> = BTreeMap::new();

    for plo in &adjusted_orders {
        if !matches!(plo.kind, PlannedOrderKind::Make) {
            let lead = part_map
                .get(&plo.part_id)
                .map(|p| p.lead_days)
                .unwrap_or(0);
            let fresh_arrival = mfg_plant
                .calendar
                .add_working_days(request_wd, i64::from(lead));

            // Check if incoming scheduled receipts for this component arrive sooner than a new PO.
            let mut comp_receipts: Vec<&ScheduledReceipt> = scheduled_receipts
                .iter()
                .filter(|r| r.part_id == plo.part_id && r.due_date > request_wd)
                .collect();
            comp_receipts.sort_by_key(|r| r.due_date);
            let mut covered = Decimal::ZERO;
            let mut receipt_ready: Option<NaiveDate> = None;
            for r in comp_receipts {
                covered += r.qty;
                if covered >= plo.qty {
                    receipt_ready = Some(r.due_date);
                    break;
                }
            }
            let effective_ready = match receipt_ready {
                Some(rd) => rd.min(fresh_arrival),
                None => fresh_arrival,
            };
            realistic_ready_by_plo.insert(plo.id.clone(), effective_ready);
        }
    }

    // Build parent -> child planned order links from pegging.
    let mut child_plos_by_parent: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for link in &mrp_out.pegging_links {
        if let Some(pid) = &link.parent_planned_order_id {
            child_plos_by_parent
                .entry(pid.clone())
                .or_default()
                .push(link.planned_order_id.clone());
        }
    }

    // Order Make planned orders deepest-LLC first so child material readiness propagates upward.
    let part_ids: Vec<PartId> = mfg_plant.mrp_parts.iter().map(|p| p.part_id.clone()).collect();
    let compact_bom = CompactBom::build(&part_ids, &mfg_plant.bom_edges)?;
    let mut make_indices: Vec<usize> = adjusted_orders
        .iter()
        .enumerate()
        .filter(|(_, o)| matches!(o.kind, PlannedOrderKind::Make))
        .map(|(i, _)| i)
        .collect();
    make_indices.sort_by(|&a, &b| {
        let la = compact_bom.llc_of(&adjusted_orders[a].part_id).unwrap_or(0);
        let lb = compact_bom.llc_of(&adjusted_orders[b].part_id).unwrap_or(0);
        lb.cmp(&la)
    });

    for idx in make_indices {
        let plo_id = adjusted_orders[idx].id.clone();
        let mut earliest_start = request_wd;
        if let Some(children) = child_plos_by_parent.get(&plo_id) {
            for cid in children {
                if let Some(&ready) = realistic_ready_by_plo.get(cid)
                    && ready > earliest_start
                {
                    earliest_start = ready;
                }
            }
        }
        adjusted_orders[idx].start_date = earliest_start;
        if adjusted_orders[idx].id == top_plo.id {
            adjusted_orders[idx].due_date = factory_target_due;
        }
        let lead = part_map
            .get(&adjusted_orders[idx].part_id)
            .map(|p| p.lead_days)
            .unwrap_or(0);
        let approx_done = mfg_plant
            .calendar
            .add_working_days(earliest_start, i64::from(lead));
        realistic_ready_by_plo.insert(plo_id, approx_done);
    }

    let (finite_start_date, mfg_completion_date, bottleneck_work_center) =
        if let Some(aps_cfg) = &mfg_plant.aps_config {
            let schedule = schedule_finite_capacity(
                query.request_date,
                aps_cfg,
                &adjusted_orders,
                &mrp_out.pegging_links,
            )?;
            let ctp = schedule.order_ctps.get(&top_plo.id).ok_or_else(|| {
                ErpError::Storage(format!(
                    "APS schedule missing CTP entry for planned order '{}'",
                    top_plo.id
                ))
            })?;
            (
                ctp.finite_start_date,
                ctp.ctp_date,
                ctp.bottleneck_work_center.clone(),
            )
        } else {
            let start = adjusted_orders
                .iter()
                .find(|o| o.id == top_plo.id)
                .map(|o| o.start_date)
                .unwrap_or(query.request_date);
            let done = mfg_plant
                .calendar
                .add_working_days(start, i64::from(top_part.lead_days));
            (start, done, None)
        };

    let ship_ready = mfg_plant.calendar.add_working_days(
        mfg_plant.calendar.next_working_day(mfg_completion_date),
        i64::from(mfg_plant.shipping_handling_days),
    );
    let delivered_date = if transit_days > 0 {
        dest_plant
            .calendar
            .add_working_days(ship_ready, i64::from(transit_days))
    } else {
        ship_ready
    };

    Ok(Some(CtpCandidate {
        mfg_plant: mfg_plant.plant.clone(),
        mfg_company: mfg_plant.company.clone(),
        planned_order_id: top_plo.id.clone(),
        finite_start_date,
        mfg_completion_date,
        delivered_date,
        transit_days,
        priority,
        bottleneck_work_center,
    }))
}
