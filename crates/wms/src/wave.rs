//! Outbound wave planning (`PickWave`) and deterministic FIFO / FEFO pick-path allocation (`plan_wave_picks`).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use bomcad_erp_core::{BinId, CompanyCode, LotId, PartId, PlantId, Qty, Unit};
use bomcad_ledger::StockBucket;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bin::{BinLocation, BinSlotKey, BinStockSlot, PickPathKey, WarehouseZone};
use crate::error::{WmsError, WmsResult};

/// Lifecycle state of an outbound [`PickWave`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaveStatus {
    WaveDraft,
    Released,
    Picking,
    Packed,
    Shipped,
    Cancelled,
}

impl WaveStatus {
    pub fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::WaveDraft, Self::Released)
                | (Self::WaveDraft, Self::Cancelled)
                | (Self::Released, Self::Picking)
                | (Self::Released, Self::Cancelled)
                | (Self::Picking, Self::Packed)
                | (Self::Packed, Self::Shipped)
        )
    }
}

impl fmt::Display for WaveStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::WaveDraft => "wave_draft",
            Self::Released => "released",
            Self::Picking => "picking",
            Self::Packed => "packed",
            Self::Shipped => "shipped",
            Self::Cancelled => "cancelled",
        };
        f.write_str(s)
    }
}

/// Stock selection ordering policy during wave allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AllocationStrategy {
    /// First-In, First-Out: strictly earliest `received_at` first.
    #[default]
    Fifo,
    /// First-Expired, First-Out: strictly earliest non-expired `expiry_date` first,
    /// falling back to earliest `received_at` for ties or non-expiring lots.
    Fefo,
}

/// Origin document feeding a demand line into a [`PickWave`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "order_id", rename_all = "snake_case")]
pub enum WaveDemandSource {
    SalesOrder(String),
    WorkOrderKit(String),
}

impl WaveDemandSource {
    pub fn order_id(&self) -> &str {
        match self {
            Self::SalesOrder(id) | Self::WorkOrderKit(id) => id,
        }
    }
}

/// Single outbound demand line belonging to a [`PickWave`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaveDemandLine {
    pub line_id: String,
    pub source: WaveDemandSource,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(with = "rust_decimal::serde::str")]
    pub requested_qty: Decimal,
    pub unit: Unit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy_override: Option<AllocationStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_lot_id: Option<LotId>,
    /// Minimum acceptable expiry date (lots expiring strictly earlier are excluded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_expiry_date: Option<NaiveDate>,
}

impl WaveDemandLine {
    pub fn new(
        line_id: impl Into<String>,
        source: WaveDemandSource,
        part_id: impl Into<PartId>,
        bucket: StockBucket,
        requested_qty: Decimal,
        unit: Unit,
    ) -> Self {
        Self {
            line_id: line_id.into(),
            source,
            part_id: part_id.into(),
            bucket,
            requested_qty,
            unit,
            strategy_override: None,
            required_lot_id: None,
            min_expiry_date: None,
        }
    }

    pub fn with_strategy(mut self, strategy: AllocationStrategy) -> Self {
        self.strategy_override = Some(strategy);
        self
    }

    pub fn with_required_lot(mut self, lot_id: impl Into<LotId>) -> Self {
        self.required_lot_id = Some(lot_id.into());
        self
    }

    pub fn with_min_expiry_date(mut self, date: NaiveDate) -> Self {
        self.min_expiry_date = Some(date);
        self
    }
}

/// Execution status of an individual [`PickTask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickTaskStatus {
    Open,
    PartiallyPicked,
    Picked,
    Cancelled,
}

/// Directed bin pick instruction ordered along the warehouse aisle/rack/level pick path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickTask {
    pub task_id: String,
    pub wave_id: String,
    pub sequence: u32,
    pub demand_line_id: String,
    pub source: WaveDemandSource,
    pub bin_id: BinId,
    pub bin_barcode: String,
    pub zone: WarehouseZone,
    pub aisle: String,
    pub rack: u32,
    pub level: u32,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub received_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub picked_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_weight_kg: Decimal,
    pub status: PickTaskStatus,
}

impl PickTask {
    pub fn remaining_qty(&self) -> Decimal {
        (self.planned_qty - self.picked_qty).max(Decimal::ZERO)
    }

    pub fn is_complete(&self) -> bool {
        self.picked_qty >= self.planned_qty && self.status == PickTaskStatus::Picked
    }

    pub fn pick_path_key(&self) -> PickPathKey {
        PickPathKey::new(&self.aisle, self.rack, self.level, &self.bin_id)
    }
}

/// Outbound wave grouping multiple sales orders and/or work-order kits for batched picking,
/// packing into handling units, and shipping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickWave {
    pub wave_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub status: WaveStatus,
    pub allocation_strategy: AllocationStrategy,
    pub planning_date: NaiveDate,
    pub demands: Vec<WaveDemandLine>,
    pub tasks: Vec<PickTask>,
    /// Handling unit LPNs packed for this wave.
    pub handling_units: Vec<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipped_at: Option<DateTime<Utc>>,
}

impl PickWave {
    pub fn new_draft(
        wave_id: impl Into<String>,
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        allocation_strategy: AllocationStrategy,
        planning_date: NaiveDate,
        demands: Vec<WaveDemandLine>,
    ) -> WmsResult<Self> {
        let wave_id = wave_id.into();
        if wave_id.trim().is_empty() {
            return Err(WmsError::Validation("wave_id cannot be empty".into()));
        }
        if demands.is_empty() {
            return Err(WmsError::Validation(format!(
                "wave '{wave_id}' must include at least one demand line"
            )));
        }
        for d in &demands {
            if d.requested_qty <= Decimal::ZERO {
                return Err(WmsError::Validation(format!(
                    "demand line '{}' requested_qty must be positive, got {}",
                    d.line_id, d.requested_qty
                )));
            }
            if !d.bucket.can_issue_or_deliver() {
                return Err(WmsError::Validation(format!(
                    "demand line '{}' cannot pick from non-issuable bucket {}",
                    d.line_id, d.bucket
                )));
            }
        }
        Ok(Self {
            wave_id,
            company: company.into(),
            plant: plant.into(),
            status: WaveStatus::WaveDraft,
            allocation_strategy,
            planning_date,
            demands,
            tasks: Vec::new(),
            handling_units: Vec::new(),
            created_at: Utc::now(),
            released_at: None,
            packed_at: None,
            shipped_at: None,
        })
    }

    pub fn all_tasks_picked(&self) -> bool {
        !self.tasks.is_empty() && self.tasks.iter().all(PickTask::is_complete)
    }

    pub fn total_planned_qty(&self) -> Decimal {
        self.tasks
            .iter()
            .fold(Decimal::ZERO, |acc, t| acc + t.planned_qty)
    }

    pub fn total_picked_qty(&self) -> Decimal {
        self.tasks
            .iter()
            .fold(Decimal::ZERO, |acc, t| acc + t.picked_qty)
    }

    pub fn find_task(&self, task_id: &str) -> Option<&PickTask> {
        self.tasks.iter().find(|t| t.task_id == task_id)
    }

    pub fn find_task_mut(&mut self, task_id: &str) -> Option<&mut PickTask> {
        self.tasks.iter_mut().find(|t| t.task_id == task_id)
    }
}

/// Allocates bin stock for every demand line in `wave` using strict FIFO (earliest receipt)
/// or FEFO (earliest expiry), respecting existing reservations and bin quantities, and returns
/// [`PickTask`]s sorted in optimal physical pick-path order (`aisle -> rack -> level -> bin_id`).
pub fn plan_wave_picks(
    wave: &PickWave,
    bins: &[BinLocation],
    slots: &[BinStockSlot],
) -> WmsResult<Vec<PickTask>> {
    if wave.demands.is_empty() {
        return Err(WmsError::Validation(format!(
            "wave '{}' has no demand lines to plan",
            wave.wave_id
        )));
    }

    // Index active pickable bins for this wave's plant.
    let mut bin_map: BTreeMap<&BinId, &BinLocation> = BTreeMap::new();
    for b in bins {
        if b.active && b.plant == wave.plant && b.zone.is_pickable() {
            bin_map.insert(&b.bin_id, b);
        }
    }

    // Track remaining unallocated available quantity (in each slot's native unit) across all demands.
    let mut remaining_avail: BTreeMap<BinSlotKey, Decimal> = BTreeMap::new();
    let mut slot_lookup: BTreeMap<BinSlotKey, &BinStockSlot> = BTreeMap::new();
    for s in slots {
        if !bin_map.contains_key(&s.key.bin_id) {
            continue;
        }
        if !s.key.bucket.can_issue_or_deliver() {
            continue;
        }
        let avail = s.available_qty();
        if avail > Decimal::ZERO {
            remaining_avail.insert(s.key.clone(), avail);
            slot_lookup.insert(s.key.clone(), s);
        }
    }

    let mut raw_tasks: Vec<PickTask> = Vec::new();

    for demand in &wave.demands {
        if demand.requested_qty <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "demand line '{}' requested_qty must be positive",
                demand.line_id
            )));
        }
        if !demand.bucket.can_issue_or_deliver() {
            return Err(WmsError::Validation(format!(
                "demand line '{}' cannot pick from bucket {}",
                demand.line_id, demand.bucket
            )));
        }

        let strategy = demand.strategy_override.unwrap_or(wave.allocation_strategy);
        let min_expiry = demand.min_expiry_date.unwrap_or(wave.planning_date);

        // Collect all eligible candidate keys with remaining available qty > 0.
        let mut candidate_keys: Vec<BinSlotKey> = Vec::new();
        for (key, &avail) in &remaining_avail {
            if avail <= Decimal::ZERO {
                continue;
            }
            if key.part_id != demand.part_id || key.bucket != demand.bucket {
                continue;
            }
            if let Some(req_lot) = &demand.required_lot_id
                && key.lot_id.as_ref() != Some(req_lot)
            {
                continue;
            }
            let slot = slot_lookup[key];
            if slot.is_expired_as_of(min_expiry) {
                continue;
            }
            // Verify unit compatibility.
            if slot.unit != demand.unit && Qty::new(avail, slot.unit).convert_to(demand.unit).is_err()
            {
                continue;
            }
            candidate_keys.push(key.clone());
        }

        // Strictly order candidates by FEFO or FIFO, with deterministic tie-breakers.
        candidate_keys.sort_by(|ka, kb| {
            let sa = slot_lookup[ka];
            let sb = slot_lookup[kb];
            let ba = bin_map[&ka.bin_id];
            let bb = bin_map[&kb.bin_id];
            compare_allocation_priority(strategy, sa, ba, sb, bb)
        });

        let mut needed = demand.requested_qty;
        let mut total_avail_in_demand_unit = Decimal::ZERO;

        for key in candidate_keys {
            if needed <= Decimal::ZERO {
                break;
            }
            let slot = slot_lookup[&key];
            let bin = bin_map[&key.bin_id];
            let slot_avail = *remaining_avail.get(&key).unwrap_or(&Decimal::ZERO);
            if slot_avail <= Decimal::ZERO {
                continue;
            }

            let avail_in_demand_unit = if slot.unit == demand.unit {
                slot_avail
            } else {
                Qty::new(slot_avail, slot.unit)
                    .convert_to(demand.unit)?
                    .value
            };
            total_avail_in_demand_unit += avail_in_demand_unit;

            let take_demand_unit = needed.min(avail_in_demand_unit);
            let take_slot_unit = if slot.unit == demand.unit {
                take_demand_unit
            } else {
                Qty::new(take_demand_unit, demand.unit)
                    .convert_to(slot.unit)?
                    .value
            };

            if let Some(rem) = remaining_avail.get_mut(&key) {
                *rem = (*rem - take_slot_unit).max(Decimal::ZERO);
            }
            needed -= take_demand_unit;

            let estimated_weight_kg = if slot.qty > Decimal::ZERO {
                ((slot.weight_kg * take_slot_unit) / slot.qty).round_dp(4)
            } else {
                Decimal::ZERO
            };

            raw_tasks.push(PickTask {
                task_id: String::new(),
                wave_id: wave.wave_id.clone(),
                sequence: 0,
                demand_line_id: demand.line_id.clone(),
                source: demand.source.clone(),
                bin_id: bin.bin_id.clone(),
                bin_barcode: bin.barcode.clone(),
                zone: bin.zone,
                aisle: bin.aisle.clone(),
                rack: bin.rack,
                level: bin.level,
                part_id: demand.part_id.clone(),
                bucket: demand.bucket.clone(),
                lot_id: key.lot_id.clone(),
                received_at: slot.received_at,
                expiry_date: slot.expiry_date,
                unit: demand.unit,
                planned_qty: take_demand_unit,
                picked_qty: Decimal::ZERO,
                estimated_weight_kg,
                status: PickTaskStatus::Open,
            });
        }

        if needed > Decimal::ZERO {
            return Err(WmsError::InsufficientAllocatableStock {
                part_id: demand.part_id.clone(),
                bucket: demand.bucket.to_string(),
                requested: demand.requested_qty,
                available: total_avail_in_demand_unit,
            });
        }
    }

    // Order the entire wave's pick tasks by physical aisle -> rack -> level -> bin_id walk path.
    raw_tasks.sort_by(|a, b| {
        a.pick_path_key()
            .cmp(&b.pick_path_key())
            .then_with(|| a.part_id.cmp(&b.part_id))
            .then_with(|| a.lot_id.cmp(&b.lot_id))
            .then_with(|| a.demand_line_id.cmp(&b.demand_line_id))
    });

    for (idx, task) in raw_tasks.iter_mut().enumerate() {
        let seq = (idx as u32) + 1;
        task.sequence = seq;
        task.task_id = format!("{}-T{:03}", wave.wave_id, seq);
    }

    Ok(raw_tasks)
}

fn zone_pick_tiebreak_rank(zone: WarehouseZone) -> u8 {
    match zone {
        WarehouseZone::ForwardPick => 0,
        WarehouseZone::ProjectQZone => 1,
        WarehouseZone::ColdOrDryBox => 2,
        WarehouseZone::BulkStorage => 3,
        _ => 4,
    }
}

fn cmp_expiry_option(a: Option<NaiveDate>, b: Option<NaiveDate>) -> Ordering {
    match (a, b) {
        (Some(da), Some(db)) => da.cmp(&db),
        // Lots carrying an expiry date are allocated before non-expiring lots under FEFO.
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_allocation_priority(
    strategy: AllocationStrategy,
    sa: &BinStockSlot,
    ba: &BinLocation,
    sb: &BinStockSlot,
    bb: &BinLocation,
) -> Ordering {
    let primary = match strategy {
        AllocationStrategy::Fefo => cmp_expiry_option(sa.expiry_date, sb.expiry_date)
            .then_with(|| sa.received_at.cmp(&sb.received_at)),
        AllocationStrategy::Fifo => sa
            .received_at
            .cmp(&sb.received_at)
            .then_with(|| cmp_expiry_option(sa.expiry_date, sb.expiry_date)),
    };

    primary
        .then_with(|| zone_pick_tiebreak_rank(ba.zone).cmp(&zone_pick_tiebreak_rank(bb.zone)))
        .then_with(|| ba.pick_path_key().cmp(&bb.pick_path_key()))
        .then_with(|| sa.key.lot_id.cmp(&sb.key.lot_id))
}
