use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use bomcad_erp_core::{BusinessCalendar, PartId, PlantId, WbsId};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bom::{BomEdge, PlantBomEdge};
use crate::sap_extensions::{
    AltItemGroupAllocation, BatchExpiryRecord, DateEffectiveBomEdge, QuotaAllocationResult,
    QuotaArrangement, SourceListEntry,
};

/// Default SAP `OMDU` rescheduling horizon in working days (`100` working days ≈ 4.5 months).
pub const DEFAULT_RESCHEDULING_HORIZON_DAYS: u32 = 100;

fn default_rescheduling_horizon_days() -> u32 {
    DEFAULT_RESCHEDULING_HORIZON_DAYS
}

// ============================================================================
// JSON-safe Serde Helpers for Composite Map Keys
// ============================================================================

mod serde_part_plant_map {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer, V: Serialize>(
        map: &BTreeMap<(PartId, PlantId), V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut nested: BTreeMap<&PlantId, BTreeMap<&PartId, &V>> = BTreeMap::new();
        for ((part, plant), val) in map {
            nested.entry(plant).or_default().insert(part, val);
        }
        nested.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(PartId, PlantId), V>, D::Error> {
        let nested = BTreeMap::<PlantId, BTreeMap<PartId, V>>::deserialize(deserializer)?;
        let mut flat = BTreeMap::new();
        for (plant, by_part) in nested {
            for (part, val) in by_part {
                flat.insert((part, plant.clone()), val);
            }
        }
        Ok(flat)
    }
}

mod serde_part_plant_decimal_map {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<(PartId, PlantId), Decimal>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut nested: BTreeMap<&PlantId, BTreeMap<&PartId, String>> = BTreeMap::new();
        for ((part, plant), val) in map {
            nested
                .entry(plant)
                .or_default()
                .insert(part, val.to_string());
        }
        nested.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(PartId, PlantId), Decimal>, D::Error> {
        let nested = BTreeMap::<PlantId, BTreeMap<PartId, String>>::deserialize(deserializer)?;
        let mut flat = BTreeMap::new();
        for (plant, by_part) in nested {
            for (part, raw) in by_part {
                let dec = raw.parse::<Decimal>().map_err(serde::de::Error::custom)?;
                flat.insert((part, plant.clone()), dec);
            }
        }
        Ok(flat)
    }
}

mod serde_plant_part_key_map {
    use super::*;
    use serde::{Deserializer, Serializer};

    #[derive(Serialize)]
    struct EntryRef<'a, V: Serialize> {
        key: &'a PlantPartKey,
        value: &'a V,
    }

    #[derive(Deserialize)]
    struct EntryOwned<V> {
        key: PlantPartKey,
        value: V,
    }

    pub fn serialize<S: Serializer, V: Serialize>(
        map: &BTreeMap<PlantPartKey, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let entries: Vec<EntryRef<'_, V>> = map
            .iter()
            .map(|(key, value)| EntryRef { key, value })
            .collect();
        entries.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<PlantPartKey, V>, D::Error> {
        let entries = Vec::<EntryOwned<V>>::deserialize(deserializer)?;
        let mut map = BTreeMap::new();
        for e in entries {
            map.insert(e.key, e.value);
        }
        Ok(map)
    }
}

mod serde_plant_part_key_decimal_map {
    use super::*;
    use serde::{Deserializer, Serializer};

    #[derive(Serialize)]
    struct EntryRef<'a> {
        key: &'a PlantPartKey,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
    }

    #[derive(Deserialize)]
    struct EntryOwned {
        key: PlantPartKey,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
    }

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<PlantPartKey, Decimal>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let entries: Vec<EntryRef<'_>> = map
            .iter()
            .map(|(key, &qty)| EntryRef { key, qty })
            .collect();
        entries.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<PlantPartKey, Decimal>, D::Error> {
        let entries = Vec::<EntryOwned>::deserialize(deserializer)?;
        let mut map = BTreeMap::new();
        for e in entries {
            map.insert(e.key, e.qty);
        }
        Ok(map)
    }
}

mod serde_subcontractor_stock_map {
    use super::*;
    use serde::{Deserializer, Serializer};

    #[derive(Serialize)]
    struct EntryRef<'a> {
        part_id: &'a PartId,
        plant_id: &'a PlantId,
        vendor_id: &'a str,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
    }

    #[derive(Deserialize)]
    struct EntryOwned {
        part_id: PartId,
        plant_id: PlantId,
        vendor_id: String,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
    }

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<(PartId, PlantId, String), Decimal>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let entries: Vec<EntryRef<'_>> = map
            .iter()
            .map(|((part_id, plant_id, vendor_id), &qty)| EntryRef {
                part_id,
                plant_id,
                vendor_id,
                qty,
            })
            .collect();
        entries.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(PartId, PlantId, String), Decimal>, D::Error> {
        let entries = Vec::<EntryOwned>::deserialize(deserializer)?;
        let mut map = BTreeMap::new();
        for e in entries {
            map.insert((e.part_id, e.plant_id, e.vendor_id), e.qty);
        }
        Ok(map)
    }
}

// ============================================================================
// Multi-Plant & SAP PP MRP II Planning Dimensions
// ============================================================================

/// SAP PP net-requirements planning segment isolating Make-to-Stock (`PlantUnrestricted`),
/// Make-to-Order (`SalesOrderMto`), Project Q-Stock (`ProjectWbs`), and Subcontractor O-Stock
/// (`SubcontractorOStock`) inventory pools.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanningSegment {
    /// Standard unrestricted plant-level stock pool.
    #[default]
    PlantUnrestricted,
    /// Customer Sales Order Make-to-Order (SAP Strategy `20` / `E`-stock) isolated segment.
    SalesOrderMto(String),
    /// Project WBS Engineer-to-Order (`Q`-stock) isolated segment.
    ProjectWbs(String),
    /// SAP `SOBSL=30` vendor-provided component stock (`MSLB` / `AtSubcontractor` special stock `O`).
    SubcontractorOStock { vendor_id: String },
}

impl PlanningSegment {
    pub fn is_unrestricted(&self) -> bool {
        matches!(self, Self::PlantUnrestricted)
    }

    /// Compact deterministic slug for planned-order IDs.
    pub fn id_slug(&self) -> Option<String> {
        match self {
            Self::PlantUnrestricted => None,
            Self::SalesOrderMto(so) => Some(format!("MTO-{so}")),
            Self::ProjectWbs(wbs) => Some(format!("WBS-{wbs}")),
            Self::SubcontractorOStock { vendor_id } => Some(format!("SUBCON-{vendor_id}")),
        }
    }
}

impl fmt::Display for PlanningSegment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PlantUnrestricted => f.write_str("plant_unrestricted"),
            Self::SalesOrderMto(so) => write!(f, "sales_order_mto:{so}"),
            Self::ProjectWbs(wbs) => write!(f, "project_wbs:{wbs}"),
            Self::SubcontractorOStock { vendor_id } => {
                write!(f, "subcontractor_o_stock:{vendor_id}")
            }
        }
    }
}

/// Composite MRP netting key preventing cross-plant and cross-segment stock teleportation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PlantPartKey {
    pub part_id: PartId,
    pub plant_id: PlantId,
    #[serde(default)]
    pub segment: PlanningSegment,
}

impl PlantPartKey {
    pub fn unrestricted(part_id: impl Into<PartId>, plant_id: impl Into<PlantId>) -> Self {
        Self {
            part_id: part_id.into(),
            plant_id: plant_id.into(),
            segment: PlanningSegment::PlantUnrestricted,
        }
    }

    pub fn sales_order(
        part_id: impl Into<PartId>,
        plant_id: impl Into<PlantId>,
        sales_order_id: impl Into<String>,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            plant_id: plant_id.into(),
            segment: PlanningSegment::SalesOrderMto(sales_order_id.into()),
        }
    }

    pub fn project_wbs(
        part_id: impl Into<PartId>,
        plant_id: impl Into<PlantId>,
        wbs_id: impl Into<String>,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            plant_id: plant_id.into(),
            segment: PlanningSegment::ProjectWbs(wbs_id.into()),
        }
    }

    pub fn subcontractor_o_stock(
        part_id: impl Into<PartId>,
        plant_id: impl Into<PlantId>,
        vendor_id: impl Into<String>,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            plant_id: plant_id.into(),
            segment: PlanningSegment::SubcontractorOStock {
                vendor_id: vendor_id.into(),
            },
        }
    }
}

/// SAP MRP 1 planning type (`MARC-DISMM`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MrpType {
    /// Time-phased Material Requirements Planning (`PD`).
    #[default]
    Pd,
    /// Manual Reorder Point Planning (`VB`): triggers replenishment when available stock
    /// (on-hand + firm receipts - open reservations) drops below `reorder_point`.
    VbReorderPoint {
        #[serde(with = "rust_decimal::serde::str")]
        reorder_point: Decimal,
    },
    /// No MRP planning (`ND`): material is excluded from automated planned order generation.
    NdNoPlanning,
}

/// SAP MRP 3 planning strategy group (`MARC-STRGR`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanningStrategy {
    /// Strategy `10`: Make-to-Stock (`MTS`).
    #[default]
    Mts10,
    /// Strategy `20`: Make-to-Order (`MTO`) isolating each Sales Order / WBS in its own segment.
    Mto20,
    /// Strategy `40`: Planning with Final Assembly — consumes Forecast (PIR) against Sales Orders
    /// within `[so_date - backward_days, so_date + forward_days]` working days (backward first,
    /// then forward), preventing Forecast + SO double-counting.
    PlanningWithFinalAssembly40 {
        backward_days: i64,
        forward_days: i64,
    },
}

// ============================================================================
// Core Replenishment & Legacy-Compatible Master Data Types
// ============================================================================

/// Replenishment procurement type for an [`MrpPart`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MakeOrBuy {
    Make,
    Buy,
    Transfer { source_plant: PlantId },
}

/// Extended v2 procurement type carrying explicit `SOBSL=40` STO transit days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MakeOrBuyV2 {
    Make,
    Buy,
    /// Special Procurement Key `SOBSL=40`: cross-plant Stock Transfer Order from `source_plant`
    /// offset backwards by `transit_days` working days.
    Transfer {
        source_plant: PlantId,
        transit_days: u32,
    },
}

impl MakeOrBuyV2 {
    pub fn from_v1(kind: &MakeOrBuy, default_transit_days: u32) -> Self {
        match kind {
            MakeOrBuy::Make => Self::Make,
            MakeOrBuy::Buy => Self::Buy,
            MakeOrBuy::Transfer { source_plant } => Self::Transfer {
                source_plant: source_plant.clone(),
                transit_days: default_transit_days,
            },
        }
    }

    pub fn to_v1(&self) -> MakeOrBuy {
        match self {
            Self::Make => MakeOrBuy::Make,
            Self::Buy => MakeOrBuy::Buy,
            Self::Transfer { source_plant, .. } => MakeOrBuy::Transfer {
                source_plant: source_plant.clone(),
            },
        }
    }
}

/// Lot-sizing policy applied to net requirements during MRP planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LotSizingRule {
    /// Order exact net requirement (`EX`).
    LotForLot,
    /// Emit discrete fixed-size planned orders (`FX`).
    FixedOrderQty(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Round up to the nearest vendor/packaging multiple (e.g. reel of 1000, box of 50).
    PackMultiple(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Combine net requirements across a look-ahead window of `N` working days (`PD`/`WB`).
    PeriodOfSupply(u32),
}

/// Extended SAP MRP II lot-sizing policy supporting `HB` Replenish-to-Maximum-Stock (`MABST`),
/// calendar-aligned ISO weekly (`WB`), and calendar-aligned monthly (`MB`) buckets while keeping
/// [`LotSizingRule`] variants unchanged for backwards compatibility with parallel fast-engine code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LotSizingPolicy {
    /// Exact lot-for-lot (`EX`).
    LotForLot,
    /// Discrete fixed-size planned orders (`FX`).
    FixedOrderQty(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Round up to packaging multiple.
    PackMultiple(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Rolling `N` working-day look-ahead window.
    PeriodOfSupply(u32),
    /// SAP `HB`: Replenish up to `max_stock_level` (`MARC-MABST`) whenever stock drops below threshold.
    ReplenishToMax {
        #[serde(with = "rust_decimal::serde::str")]
        max_stock_level: Decimal,
    },
    /// SAP `WB`: ISO calendar week (Monday–Sunday) lot-sizing bucket aligned via [`BusinessCalendar`].
    WeeklyBucket,
    /// SAP `MB`: Calendar month lot-sizing bucket aligned via [`BusinessCalendar`].
    MonthlyBucket,
}

impl From<LotSizingRule> for LotSizingPolicy {
    fn from(rule: LotSizingRule) -> Self {
        match rule {
            LotSizingRule::LotForLot => Self::LotForLot,
            LotSizingRule::FixedOrderQty(q) => Self::FixedOrderQty(q),
            LotSizingRule::PackMultiple(m) => Self::PackMultiple(m),
            LotSizingRule::PeriodOfSupply(d) => Self::PeriodOfSupply(d),
        }
    }
}

/// Planning master attributes for a single SKU inside a plant (legacy v1-compatible struct).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpPart {
    pub part_id: PartId,
    pub plant: PlantId,
    pub lead_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    pub lot_sizing: LotSizingRule,
    pub make_or_buy: MakeOrBuy,
    /// Standard unit cost (buy price or make unit cost) for spend & what-if delta calculations.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
}

impl MrpPart {
    /// Upgrades this v1 part record into a full SAP MRP 1–4 [`MrpPartV2`].
    pub fn into_v2(self) -> MrpPartV2 {
        MrpPartV2::from(self)
    }
}

/// Optional SAP MRP 1–4 plant material master extensions (`MARC`) attachable to an [`MrpPart`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpPartProfile {
    #[serde(default)]
    pub mrp_type: MrpType,
    /// SAP MRP controller (`DISPO`, e.g. `"M01"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp_controller: Option<String>,
    #[serde(default)]
    pub planning_strategy: PlanningStrategy,
    /// Minimum lot size (`BSTMI`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub min_lot_size: Option<Decimal>,
    /// Maximum lot size (`BSTMA`) splitting large requirements into discrete planned orders.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub max_lot_size: Option<Decimal>,
    /// Safety time in working days (`SHZET`) advancing planned receipt dates ahead of demand.
    #[serde(default)]
    pub safety_time_days: i64,
    /// Goods receipt processing time in working days (`WEBAZ`) added to replenishment lead time.
    #[serde(default)]
    pub gr_processing_days: i64,
    /// Planning time fence in working days (`FXHOR`) protecting near-term schedule stability.
    #[serde(default)]
    pub planning_time_fence_days: i64,
    /// Assembly scrap allowance (`AUSSS`) as a decimal fraction (e.g. `0.10` = 10% scrap).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub assembly_scrap_pct: Decimal,
    /// Phantom assembly blow-through indicator (`SOBSL=50`).
    #[serde(default)]
    pub is_phantom: bool,
    /// Subcontracting vendor (`SOBSL=30`): explodes vendor-provided component demand for Buy parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcontract_vendor: Option<String>,
    /// Effective discontinuation date (`AUSDT`) after which uncovered net requirements redirect to `followup_part`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discontinuation_date: Option<NaiveDate>,
    /// Follow-up replacement SKU (`NFMAT`) receiving redirected demand on/after `discontinuation_date`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followup_part: Option<PartId>,
    /// Optional explicit `SOBSL=40` STO transit days overriding `lead_days`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_transit_days: Option<u32>,
    /// Extended SAP lot-sizing policy (`HB` / `WB` / `MB` / `EX` / `FX`). Overrides `lot_sizing` when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_sizing_policy: Option<LotSizingPolicy>,
    /// SAP `MARC-BSTRF` universal rounding value applied across `EX`/`FX`/`WB`/`MB`/`HB`/`BSTMI`/`BSTMA`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub rounding_value: Option<Decimal>,
    /// SAP `MARA-MHDRZ` minimum remaining shelf life in days required on each demand date.
    #[serde(default)]
    pub min_remaining_shelf_life_days: u32,
}

/// Complete SAP PP MRP 1–4 plant material master record used by [`MrpV2Input`] and [`crate::run_mrp_v2`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpPartV2 {
    pub part_id: PartId,
    pub plant: PlantId,
    pub lead_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    pub lot_sizing: LotSizingRule,
    pub make_or_buy: MakeOrBuyV2,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(default)]
    pub mrp_type: MrpType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp_controller: Option<String>,
    #[serde(default)]
    pub planning_strategy: PlanningStrategy,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub min_lot_size: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub max_lot_size: Option<Decimal>,
    #[serde(default)]
    pub safety_time_days: i64,
    #[serde(default)]
    pub gr_processing_days: i64,
    #[serde(default)]
    pub planning_time_fence_days: i64,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub assembly_scrap_pct: Decimal,
    #[serde(default)]
    pub is_phantom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcontract_vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discontinuation_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followup_part: Option<PartId>,
    /// Extended SAP lot-sizing policy (`HB` / `WB` / `MB`). When `None`, derived from `lot_sizing`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_sizing_policy: Option<LotSizingPolicy>,
    /// SAP `MARC-BSTRF` rounding value multiple applied across lot-sizing policies.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub rounding_value: Option<Decimal>,
    /// SAP `MARA-MHDRZ` minimum remaining shelf-life days required when netting batch stock (`VFDAT`).
    #[serde(default)]
    pub min_remaining_shelf_life_days: u32,
}

impl From<MrpPart> for MrpPartV2 {
    fn from(p: MrpPart) -> Self {
        let mob = MakeOrBuyV2::from_v1(&p.make_or_buy, p.lead_days);
        Self {
            part_id: p.part_id,
            plant: p.plant,
            lead_days: p.lead_days,
            safety_stock: p.safety_stock,
            lot_sizing: p.lot_sizing,
            make_or_buy: mob,
            unit_cost: p.unit_cost,
            mrp_type: MrpType::Pd,
            mrp_controller: None,
            planning_strategy: PlanningStrategy::Mts10,
            min_lot_size: None,
            max_lot_size: None,
            safety_time_days: 0,
            gr_processing_days: 0,
            planning_time_fence_days: 0,
            assembly_scrap_pct: Decimal::ZERO,
            is_phantom: false,
            subcontract_vendor: None,
            discontinuation_date: None,
            followup_part: None,
            lot_sizing_policy: None,
            rounding_value: None,
            min_remaining_shelf_life_days: 0,
        }
    }
}

impl MrpPartV2 {
    pub fn new(
        part_id: impl Into<PartId>,
        plant: impl Into<PlantId>,
        make_or_buy: MakeOrBuyV2,
        lead_days: u32,
        unit_cost: Decimal,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            plant: plant.into(),
            lead_days,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy,
            unit_cost,
            mrp_type: MrpType::Pd,
            mrp_controller: None,
            planning_strategy: PlanningStrategy::Mts10,
            min_lot_size: None,
            max_lot_size: None,
            safety_time_days: 0,
            gr_processing_days: 0,
            planning_time_fence_days: 0,
            assembly_scrap_pct: Decimal::ZERO,
            is_phantom: false,
            subcontract_vendor: None,
            discontinuation_date: None,
            followup_part: None,
            lot_sizing_policy: None,
            rounding_value: None,
            min_remaining_shelf_life_days: 0,
        }
    }

    pub fn apply_profile(&mut self, profile: MrpPartProfile) {
        self.mrp_type = profile.mrp_type;
        self.mrp_controller = profile.mrp_controller;
        self.planning_strategy = profile.planning_strategy;
        self.min_lot_size = profile.min_lot_size;
        self.max_lot_size = profile.max_lot_size;
        self.safety_time_days = profile.safety_time_days;
        self.gr_processing_days = profile.gr_processing_days;
        self.planning_time_fence_days = profile.planning_time_fence_days;
        self.assembly_scrap_pct = profile.assembly_scrap_pct;
        self.is_phantom = profile.is_phantom;
        self.subcontract_vendor = profile.subcontract_vendor;
        self.discontinuation_date = profile.discontinuation_date;
        self.followup_part = profile.followup_part;
        if profile.lot_sizing_policy.is_some() {
            self.lot_sizing_policy = profile.lot_sizing_policy;
        }
        if profile.rounding_value.is_some() {
            self.rounding_value = profile.rounding_value;
        }
        if profile.min_remaining_shelf_life_days > 0 {
            self.min_remaining_shelf_life_days = profile.min_remaining_shelf_life_days;
        }
        if let Some(td) = profile.transfer_transit_days {
            if let MakeOrBuyV2::Transfer { transit_days, .. } = &mut self.make_or_buy {
                *transit_days = td;
            }
        }
    }

    pub fn with_lot_sizing_policy(mut self, policy: LotSizingPolicy) -> Self {
        self.lot_sizing_policy = Some(policy);
        self
    }

    pub fn with_rounding_value(mut self, rounding_value: Decimal) -> Self {
        self.rounding_value = Some(rounding_value);
        self
    }

    pub fn with_min_remaining_shelf_life_days(mut self, days: u32) -> Self {
        self.min_remaining_shelf_life_days = days;
        self
    }

    /// Resolves the effective [`LotSizingPolicy`] (`lot_sizing_policy` if set, else `lot_sizing`).
    pub fn effective_lot_sizing_policy(&self) -> LotSizingPolicy {
        self.lot_sizing_policy
            .unwrap_or_else(|| LotSizingPolicy::from(self.lot_sizing))
    }

    pub fn with_safety_stock(mut self, safety_stock: Decimal) -> Self {
        self.safety_stock = safety_stock;
        self
    }

    pub fn with_lot_sizing(mut self, lot_sizing: LotSizingRule) -> Self {
        self.lot_sizing = lot_sizing;
        self
    }

    pub fn with_mrp_type(mut self, mrp_type: MrpType) -> Self {
        self.mrp_type = mrp_type;
        self
    }

    pub fn with_mrp_controller(mut self, controller: impl Into<String>) -> Self {
        self.mrp_controller = Some(controller.into());
        self
    }

    pub fn with_planning_strategy(mut self, strategy: PlanningStrategy) -> Self {
        self.planning_strategy = strategy;
        self
    }

    pub fn with_min_lot_size(mut self, min_lot_size: Decimal) -> Self {
        self.min_lot_size = Some(min_lot_size);
        self
    }

    pub fn with_max_lot_size(mut self, max_lot_size: Decimal) -> Self {
        self.max_lot_size = Some(max_lot_size);
        self
    }

    pub fn with_safety_time_days(mut self, days: i64) -> Self {
        self.safety_time_days = days;
        self
    }

    pub fn with_gr_processing_days(mut self, days: i64) -> Self {
        self.gr_processing_days = days;
        self
    }

    pub fn with_planning_time_fence_days(mut self, days: i64) -> Self {
        self.planning_time_fence_days = days;
        self
    }

    pub fn with_assembly_scrap_pct(mut self, scrap_pct: Decimal) -> Self {
        self.assembly_scrap_pct = scrap_pct;
        self
    }

    pub fn with_phantom(mut self, is_phantom: bool) -> Self {
        self.is_phantom = is_phantom;
        self
    }

    pub fn with_subcontract_vendor(mut self, vendor: impl Into<String>) -> Self {
        self.subcontract_vendor = Some(vendor.into());
        self
    }

    pub fn with_discontinuation(
        mut self,
        discontinuation_date: NaiveDate,
        followup_part: impl Into<PartId>,
    ) -> Self {
        self.discontinuation_date = Some(discontinuation_date);
        self.followup_part = Some(followup_part.into());
        self
    }

    /// Effective working-day replenishment lead time (transfer transit or lead_days + GR processing).
    pub fn effective_lead_days(&self) -> i64 {
        let base = match self.make_or_buy {
            MakeOrBuyV2::Transfer { transit_days, .. } => transit_days as i64,
            MakeOrBuyV2::Make | MakeOrBuyV2::Buy => self.lead_days as i64,
        };
        base.saturating_add(self.gr_processing_days.max(0))
    }

    pub fn to_v1(&self) -> MrpPart {
        MrpPart {
            part_id: self.part_id.clone(),
            plant: self.plant.clone(),
            lead_days: self.lead_days,
            safety_stock: self.safety_stock,
            lot_sizing: self.lot_sizing,
            make_or_buy: self.make_or_buy.to_v1(),
            unit_cost: self.unit_cost,
        }
    }
}

/// Origin of a firm scheduled receipt (open supply).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupplySource {
    PurchaseOrder,
    WorkOrder,
    StockTransferOrder,
    /// Open Purchase Requisition (`EBAN`) awaiting conversion to PO.
    PurchaseRequisition,
    /// Planned co-product / by-product recovery receipt (`SAP 531`).
    ByProduct531,
}

/// Firm scheduled incoming supply (open PO, released WO, or in-transit STO).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledReceipt {
    pub id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub source: SupplySource,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
}

/// Top-level demand driver.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DemandSource {
    SalesOrder,
    Wbs(WbsId),
    Forecast,
}

/// Independent demand entering MRP at any BOM level (Sales Order, ETO WBS, or Forecast).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndependentDemand {
    pub id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub source: DemandSource,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ReservationSource {
    WorkOrder { work_order_id: String, reservation_id: String },
    Transfer { transfer_id: String },
}

impl ReservationSource {
    pub fn order_id(&self) -> &str {
        match self {
            Self::WorkOrder { work_order_id, .. } => work_order_id,
            Self::Transfer { transfer_id } => transfer_id,
        }
    }

    pub fn reference(&self) -> String {
        match self {
            Self::WorkOrder { work_order_id, reservation_id } => {
                format!("RESB:{work_order_id}:{reservation_id}")
            }
            Self::Transfer { transfer_id } => transfer_id.clone(),
        }
    }
}

/// Components set aside for a build or stock committed to another plant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependentReservation {
    #[serde(flatten)]
    pub source: ReservationSource,
    pub part_id: PartId,
    pub plant: PlantId,
    #[serde(default)]
    pub segment: PlanningSegment,
    pub required_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_qty: Decimal,
}

/// Complete input snapshot for a time-phased MRP run (v1 backwards-compatible signature).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrpInput {
    pub planning_date: NaiveDate,
    pub calendar: BusinessCalendar,
    pub parts: Vec<MrpPart>,
    pub bom_edges: Vec<BomEdge>,
    pub initial_stock: BTreeMap<PartId, Decimal>,
    pub scheduled_receipts: Vec<ScheduledReceipt>,
    pub independent_demands: Vec<IndependentDemand>,
}

impl MrpInput {
    /// Converts this legacy [`MrpInput`] into a full multi-plant SAP PP MRP II [`MrpV2Input`].
    pub fn to_v2(&self) -> MrpV2Input {
        MrpV2Input::from(self)
    }
}

/// Full multi-plant SAP PP MRP II input supporting strict `(PartId, PlantId, PlanningSegment)`
/// stock isolation, SAP MRP 1–4 master attributes, `SOBSL=40` STO transit days, firmed planned
/// orders, `RESB` work-order reservations, and configurable `OMDU` rescheduling horizons.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrpV2Input {
    pub planning_date: NaiveDate,
    pub calendar: BusinessCalendar,
    #[serde(default)]
    pub parts: Vec<MrpPartV2>,
    #[serde(default)]
    pub bom_edges: Vec<BomEdge>,
    #[serde(default)]
    pub plant_bom_edges: Vec<PlantBomEdge>,
    /// Legacy part-only initial stock fallback (never shared across multiple plants).
    #[serde(default)]
    pub initial_stock: BTreeMap<PartId, Decimal>,
    /// Strict per-plant unrestricted stock keyed on `(PartId, PlantId)`.
    #[serde(default, with = "serde_part_plant_decimal_map")]
    pub plant_initial_stock: BTreeMap<(PartId, PlantId), Decimal>,
    /// Strict per-segment initial stock keyed on [`PlantPartKey`].
    #[serde(default, with = "serde_plant_part_key_decimal_map")]
    pub segment_initial_stock: BTreeMap<PlantPartKey, Decimal>,
    #[serde(default)]
    pub scheduled_receipts: Vec<ScheduledReceipt>,
    /// Optional segment override per scheduled receipt ID (defaults to `PlantUnrestricted`).
    #[serde(default)]
    pub receipt_segments: BTreeMap<String, PlanningSegment>,
    #[serde(default)]
    pub independent_demands: Vec<IndependentDemand>,
    /// Optional explicit segment override per independent demand ID.
    #[serde(default)]
    pub demand_segments: BTreeMap<String, PlanningSegment>,
    /// Persistent firmed planned orders preserved untouched across MRP re-runs & inside `FXHOR`.
    #[serde(default)]
    pub firmed_planned_orders: Vec<PlannedOrder>,
    /// Optional segment assignment per firmed planned order ID.
    #[serde(default)]
    pub firmed_order_segments: BTreeMap<String, PlanningSegment>,
    /// Open work-order component reservations (`RESB`).
    #[serde(default)]
    pub wo_reservations: Vec<DependentReservation>,
    /// SAP `OMDU` rescheduling horizon in working days.
    #[serde(default = "default_rescheduling_horizon_days")]
    pub rescheduling_horizon_days: u32,
    /// When true, `DemandSource::Wbs(wbs)` isolates automatically into `PlanningSegment::ProjectWbs`.
    #[serde(default)]
    pub isolate_wbs_segments: bool,
    /// Per-plant factory [`BusinessCalendar`] overrides (defaults to `self.calendar`).
    #[serde(default)]
    pub plant_calendars: BTreeMap<PlantId, BusinessCalendar>,
    /// Live SAP date-effective BOM edges (`STPO.DATUV`/`DATUB` + `ALPGR`/`EWAHR` + by-products)
    /// evaluated natively against each planned order's start/requirement date inside `run_mrp_v2`.
    #[serde(default)]
    pub date_effective_bom: Vec<DateEffectiveBomEdge>,
    /// Batch-tracked stock (`MCHB`/`MCHA.VFDAT`) netted FEFO against `demand_date + MHDRZ`.
    #[serde(default)]
    pub batch_stock: Vec<BatchExpiryRecord>,
    /// SAP `EORD` Source List (`FESKZ='X'` fixed / `NOTKZ='X'` blocked) applied natively to Buy PLOs.
    #[serde(default)]
    pub source_list: Vec<SourceListEntry>,
    /// SAP `EQUK`/`EQUP` Quota Arrangements applied natively to Buy PLOs.
    #[serde(default)]
    pub quota_arrangements: Vec<QuotaArrangement>,
    /// SAP `SOBSL=30` vendor-provided component stock (`AtSubcontractor` / `MSLB` special stock `O`),
    /// keyed by `(component_part_id, plant_id, vendor_id)`.
    #[serde(default, with = "serde_subcontractor_stock_map")]
    pub subcontractor_stock: BTreeMap<(PartId, PlantId, String), Decimal>,
    /// SAP `SOBSL=40` cross-plant in-transit stock keyed by `(part_id, destination_plant_id)`.
    #[serde(default, with = "serde_part_plant_decimal_map")]
    pub in_transit_stock: BTreeMap<(PartId, PlantId), Decimal>,
}

impl From<&MrpInput> for MrpV2Input {
    fn from(input: &MrpInput) -> Self {
        Self {
            planning_date: input.planning_date,
            calendar: input.calendar.clone(),
            parts: input.parts.iter().cloned().map(MrpPartV2::from).collect(),
            bom_edges: input.bom_edges.clone(),
            plant_bom_edges: Vec::new(),
            initial_stock: input.initial_stock.clone(),
            plant_initial_stock: BTreeMap::new(),
            segment_initial_stock: BTreeMap::new(),
            scheduled_receipts: input.scheduled_receipts.clone(),
            receipt_segments: BTreeMap::new(),
            independent_demands: input.independent_demands.clone(),
            demand_segments: BTreeMap::new(),
            firmed_planned_orders: Vec::new(),
            firmed_order_segments: BTreeMap::new(),
            wo_reservations: Vec::new(),
            rescheduling_horizon_days: DEFAULT_RESCHEDULING_HORIZON_DAYS,
            isolate_wbs_segments: false,
            plant_calendars: BTreeMap::new(),
            date_effective_bom: Vec::new(),
            batch_stock: Vec::new(),
            source_list: Vec::new(),
            quota_arrangements: Vec::new(),
            subcontractor_stock: BTreeMap::new(),
            in_transit_stock: BTreeMap::new(),
        }
    }
}

impl From<MrpInput> for MrpV2Input {
    fn from(input: MrpInput) -> Self {
        Self::from(&input)
    }
}

impl MrpV2Input {
    pub fn new(planning_date: NaiveDate, calendar: BusinessCalendar) -> Self {
        Self {
            planning_date,
            calendar,
            parts: Vec::new(),
            bom_edges: Vec::new(),
            plant_bom_edges: Vec::new(),
            initial_stock: BTreeMap::new(),
            plant_initial_stock: BTreeMap::new(),
            segment_initial_stock: BTreeMap::new(),
            scheduled_receipts: Vec::new(),
            receipt_segments: BTreeMap::new(),
            independent_demands: Vec::new(),
            demand_segments: BTreeMap::new(),
            firmed_planned_orders: Vec::new(),
            firmed_order_segments: BTreeMap::new(),
            wo_reservations: Vec::new(),
            rescheduling_horizon_days: DEFAULT_RESCHEDULING_HORIZON_DAYS,
            isolate_wbs_segments: false,
            plant_calendars: BTreeMap::new(),
            date_effective_bom: Vec::new(),
            batch_stock: Vec::new(),
            source_list: Vec::new(),
            quota_arrangements: Vec::new(),
            subcontractor_stock: BTreeMap::new(),
            in_transit_stock: BTreeMap::new(),
        }
    }

    pub fn with_part(mut self, part: MrpPartV2) -> Self {
        self.parts.push(part);
        self
    }

    pub fn with_part_profile(
        mut self,
        part_id: &PartId,
        plant_id: &PlantId,
        profile: MrpPartProfile,
    ) -> Self {
        for p in &mut self.parts {
            if &p.part_id == part_id && &p.plant == plant_id {
                p.apply_profile(profile.clone());
            }
        }
        self
    }

    pub fn with_plant_stock(
        mut self,
        part_id: impl Into<PartId>,
        plant_id: impl Into<PlantId>,
        qty: Decimal,
    ) -> Self {
        self.plant_initial_stock
            .insert((part_id.into(), plant_id.into()), qty);
        self
    }

    pub fn with_segment_stock(mut self, key: PlantPartKey, qty: Decimal) -> Self {
        self.segment_initial_stock.insert(key, qty);
        self
    }

    pub fn with_firmed_planned_orders(mut self, orders: Vec<PlannedOrder>) -> Self {
        self.firmed_planned_orders = orders;
        self
    }

    pub fn with_wo_reservations(mut self, reservations: Vec<DependentReservation>) -> Self {
        self.wo_reservations = reservations;
        self
    }

    pub fn with_rescheduling_horizon_days(mut self, days: u32) -> Self {
        self.rescheduling_horizon_days = days;
        self
    }

    pub fn with_isolate_wbs_segments(mut self, isolate: bool) -> Self {
        self.isolate_wbs_segments = isolate;
        self
    }

    pub fn with_plant_calendar(mut self, plant: impl Into<PlantId>, cal: BusinessCalendar) -> Self {
        self.plant_calendars.insert(plant.into(), cal);
        self
    }

    pub fn with_date_effective_bom(mut self, edges: Vec<DateEffectiveBomEdge>) -> Self {
        self.date_effective_bom = edges;
        self
    }

    pub fn with_batch_stock(mut self, batches: Vec<BatchExpiryRecord>) -> Self {
        self.batch_stock = batches;
        self
    }

    pub fn with_source_list(mut self, source_list: Vec<SourceListEntry>) -> Self {
        self.source_list = source_list;
        self
    }

    pub fn with_quota_arrangements(mut self, quotas: Vec<QuotaArrangement>) -> Self {
        self.quota_arrangements = quotas;
        self
    }

    pub fn with_subcontractor_stock(
        mut self,
        part_id: impl Into<PartId>,
        plant_id: impl Into<PlantId>,
        vendor_id: impl Into<String>,
        qty: Decimal,
    ) -> Self {
        self.subcontractor_stock
            .insert((part_id.into(), plant_id.into(), vendor_id.into()), qty);
        self
    }

    pub fn with_in_transit_stock(
        mut self,
        part_id: impl Into<PartId>,
        dest_plant_id: impl Into<PlantId>,
        qty: Decimal,
    ) -> Self {
        self.in_transit_stock
            .insert((part_id.into(), dest_plant_id.into()), qty);
        self
    }
}

// ============================================================================
// MRP Output, Orders, Pegging, Exceptions & Audit Trails
// ============================================================================

/// Generated planned replenishment order kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannedOrderKind {
    Make,
    Buy,
    Transfer { source_plant: PlantId },
}

/// Time-phased replenishment recommendation produced by MRP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedOrder {
    pub id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub kind: PlannedOrderKind,
    pub llc: u32,
    pub start_date: NaiveDate,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_cost: Decimal,
}

/// Generalized supply source reference for multi-level pegging across on-hand stock,
/// open scheduled receipts (PO/WO/PR/STO), and planned orders.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum SupplyRef {
    OnHand,
    ScheduledReceipt(String),
    PlannedOrder(String),
}

impl SupplyRef {
    pub fn doc_id(&self) -> &str {
        match self {
            Self::OnHand => "ON_HAND",
            Self::ScheduledReceipt(id) | Self::PlannedOrder(id) => id.as_str(),
        }
    }
}

/// Generalized FIFO pegging link supporting `InitialStock`, `ScheduledReceipt` (PO/WO/PR/STO),
/// and `PlannedOrder` supply documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplyPeggingLink {
    pub supply_ref: SupplyRef,
    pub supply_doc_id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_doc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_part_id: Option<PartId>,
    pub root_demand_id: String,
    pub root_source: DemandSource,
    pub root_part_id: PartId,
    pub root_due_date: NaiveDate,
    pub level: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub pegged_qty: Decimal,
}

/// Planned co-product / by-product recovery receipt (`SAP 531`) emitted from negative BOM edges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByProductPlannedReceipt {
    pub id: String,
    pub source_order_id: String,
    pub parent_part_id: PartId,
    pub part_id: PartId,
    pub plant: PlantId,
    pub segment: PlanningSegment,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
}

/// Audit record emitted when a batch lot (`MCHA-VFDAT`) expires before `demand_date + MHDRZ`
/// during time-phased MRP netting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchExpiryExclusion {
    pub part_id: PartId,
    pub plant: PlantId,
    pub batch_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_qty: Decimal,
    pub vfdat: NaiveDate,
    pub demand_date: NaiveDate,
    pub min_remaining_shelf_life_days: u32,
}

/// Multi-level pegging link tracing a planned order back through parent planned orders
/// to the root independent demand (Sales Order, ETO WBS, or Forecast).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeggingLink {
    pub planned_order_id: String,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_planned_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_part_id: Option<PartId>,
    pub root_demand_id: String,
    pub root_source: DemandSource,
    pub root_part_id: PartId,
    pub root_due_date: NaiveDate,
    pub level: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub pegged_qty: Decimal,
}

/// SAP MD04-style planner exception message category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MrpExceptionKind {
    /// Open supply arrives after a net deficit; bring receipt forward (SAP msg 10).
    Expedite,
    /// Open supply arrives earlier than needed; postpone receipt (SAP msg 15).
    Defer,
    /// Open supply is surplus across the entire planning horizon; cancel (SAP msg 20).
    Cancel,
    /// Order start date or requirement lies before `planning_date` (SAP msg 05/06).
    PastDue,
    /// Requirement cannot be covered on time within lead time.
    Shortage,
    /// Projected available inventory drops below configured safety stock.
    SafetyStockBreach,
}

/// Actionable exception emitted during MRP netting and rescheduling analysis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrpException {
    pub part_id: PartId,
    pub kind: MrpExceptionKind,
    pub reference_id: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    #[serde(default)]
    pub segment: PlanningSegment,
    /// SAP MD07 exception group (`1..=8`).
    #[serde(default)]
    pub sap_exception_group: u8,
}

/// Row classification in a SAP `MD04` Stock/Requirements list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Md04ElementKind {
    Stock,
    ScheduledReceipt(SupplySource),
    IndependentDemand(DemandSource),
    DependentDemand,
    PlannedOrder(PlannedOrderKind),
}

/// Single chronological line item in a part's `MD04` Stock/Requirements list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Md04Row {
    pub date: NaiveDate,
    pub kind: Md04ElementKind,
    pub reference_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub available_qty: Decimal,
    pub exception_kinds: Vec<MrpExceptionKind>,
}

/// Complete `MD04` Stock/Requirements list for one `(PartId, PlantId, PlanningSegment)` SKU pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Md04List {
    pub part_id: PartId,
    pub plant: PlantId,
    pub llc: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    pub rows: Vec<Md04Row>,
    #[serde(default)]
    pub segment: PlanningSegment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp_controller: Option<String>,
}

impl Md04List {
    /// Earliest need and largest uncovered quantity without counting proposed orders as receipts.
    pub fn firm_shortage(&self) -> Option<(NaiveDate, Decimal)> {
        let mut balance = Decimal::ZERO;
        let mut first = None;
        let mut short = Decimal::ZERO;
        let floor = self.safety_stock.max(Decimal::ZERO);
        let today = self.rows.first()?.date;
        let mut firm = self.rows.iter()
            .filter(|row| !matches!(row.kind, Md04ElementKind::PlannedOrder(_)))
            .peekable();
        while let Some(row) = firm.next() {
            let day = row.date.max(today);
            balance += row.change_qty;
            if firm.peek().is_some_and(|next| next.date <= day) {
                continue;
            }
            if balance < floor {
                first.get_or_insert(day);
                short = short.max(floor - balance);
            }
        }
        first.map(|date| (date, short))
    }
}

/// Summary of how a lower-level planned order traces all the way to a root demand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootPegChain {
    pub root_demand_id: String,
    pub root_source: DemandSource,
    pub root_part_id: PartId,
    pub root_due_date: NaiveDate,
    /// Ordered chain of planned order IDs from leaf to root (`[leaf_plo, ..., top_plo]`).
    pub order_chain: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub pegged_qty: Decimal,
}

/// `SOBSL=30` subcontracting planned order metadata linking a Buy planned order to its vendor
/// and exploded vendor-provided (`O`-stock) component requirements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubcontractPlannedOrder {
    pub planned_order_id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub segment: PlanningSegment,
    pub vendor_id: String,
    pub start_date: NaiveDate,
    pub due_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub component_requirements: Vec<(PartId, Decimal)>,
}

/// Audit record of SAP Strategy `40` Forecast (PIR) consumption by a customer Sales Order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForecastConsumption {
    pub part_id: PartId,
    pub plant: PlantId,
    pub sales_order_id: String,
    pub forecast_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub consumed_qty: Decimal,
}

/// Audit record of SAP `DISKZ=1` material discontinuation redirecting demand to a follow-up SKU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscontinuationTransfer {
    pub discontinued_part_id: PartId,
    pub followup_part_id: PartId,
    pub plant: PlantId,
    pub segment: PlanningSegment,
    pub demand_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub transferred_qty: Decimal,
}

/// Iterative `OMDU` rescheduling action applied to an open [`ScheduledReceipt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RescheduledReceipt {
    pub receipt_id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub segment: PlanningSegment,
    pub original_due_date: NaiveDate,
    pub recommended_date: Option<NaiveDate>,
    pub action: MrpExceptionKind,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
}

/// Complete output of a time-phased multi-plant MRP II run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrpOutput {
    pub planning_date: NaiveDate,
    pub llc_by_part: BTreeMap<PartId, u32>,
    pub planned_orders: Vec<PlannedOrder>,
    pub pegging_links: Vec<PeggingLink>,
    pub exceptions: Vec<MrpException>,
    pub md04: BTreeMap<PartId, Md04List>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_planned_spend: Decimal,
    /// Multi-plant + segment `MD04` lists keyed strictly on [`PlantPartKey`].
    #[serde(default, with = "serde_plant_part_key_map")]
    pub md04_by_key: BTreeMap<PlantPartKey, Md04List>,
    /// Per-`(PartId, PlantId)` Low-Level Code across the combined BOM + STO DAG.
    #[serde(default, with = "serde_part_plant_map")]
    pub llc_by_key: BTreeMap<(PartId, PlantId), u32>,
    /// Planned order IDs that were preserved as firmed (`FXHOR` / user-firmed).
    #[serde(default)]
    pub firmed_order_ids: BTreeSet<String>,
    /// Planning segment of each planned order ID.
    #[serde(default)]
    pub order_segments: BTreeMap<String, PlanningSegment>,
    /// SAP MRP controller (`DISPO`) per `(PartId, PlantId)`.
    #[serde(default, with = "serde_part_plant_map")]
    pub part_controllers: BTreeMap<(PartId, PlantId), String>,
    /// `SOBSL=30` subcontracting planned order details.
    #[serde(default)]
    pub subcontract_orders: Vec<SubcontractPlannedOrder>,
    /// Strategy `40` forecast (PIR) consumption records.
    #[serde(default)]
    pub forecast_consumptions: Vec<ForecastConsumption>,
    /// `DISKZ=1` material discontinuation redirections.
    #[serde(default)]
    pub discontinuation_transfers: Vec<DiscontinuationTransfer>,
    /// Iterative `OMDU` rescheduling outcomes for open scheduled receipts.
    #[serde(default)]
    pub rescheduled_receipts: Vec<RescheduledReceipt>,
    /// Planned co-product / by-product recovery receipts (`SAP 531`) generated from negative BOM edges.
    #[serde(default)]
    pub by_product_receipts: Vec<ByProductPlannedReceipt>,
    /// Live `ALPGR`/`EWAHR` alternative item probability splits applied during BOM explosion.
    #[serde(default)]
    pub alt_item_allocations: Vec<AltItemGroupAllocation>,
    /// Native `EORD` + `EQUK`/`EQUP` vendor sourcing allocations keyed by `(part@plant)` or order ID.
    #[serde(default)]
    pub vendor_sourcing_plans: BTreeMap<String, QuotaAllocationResult>,
    /// Assigned vendor ID per Buy planned order resolved from `EORD` / `EQUK`.
    #[serde(default)]
    pub planned_order_vendors: BTreeMap<String, String>,
    /// Errors recorded when all `EORD` vendors for a Buy material are blocked (`NOTKZ='X'`).
    #[serde(default)]
    pub blocked_sourcing_errors: Vec<String>,
    /// Batch quantities excluded during time-phased `VFDAT` + `MHDRZ` shelf-life netting.
    #[serde(default)]
    pub expired_batch_exclusions: Vec<BatchExpiryExclusion>,
    /// Complete FIFO pegging links across `OnHand`, `ScheduledReceipt` (PO/WO/PR/STO), and `PlannedOrder`.
    #[serde(default)]
    pub supply_pegging_links: Vec<SupplyPeggingLink>,
}

impl MrpOutput {
    pub fn pegging_for_order(&self, planned_order_id: &str) -> Vec<&PeggingLink> {
        self.pegging_links
            .iter()
            .filter(|l| l.planned_order_id == planned_order_id)
            .collect()
    }

    pub fn pegging_for_root_demand(&self, root_demand_id: &str) -> Vec<&PeggingLink> {
        self.pegging_links
            .iter()
            .filter(|l| l.root_demand_id == root_demand_id)
            .collect()
    }

    /// Looks up the exact plant + segment `MD04` Stock/Requirements list.
    pub fn md04_for_key(&self, key: &PlantPartKey) -> Option<&Md04List> {
        self.md04_by_key.get(key)
    }

    /// Looks up the unrestricted `MD04` list for `(part_id, plant_id)`.
    pub fn md04_for_plant_part(&self, part_id: &PartId, plant_id: &PlantId) -> Option<&Md04List> {
        self.md04_by_key
            .get(&PlantPartKey::unrestricted(part_id.clone(), plant_id.clone()))
    }

    /// Returns all planned orders belonging to a specific `plant_id`.
    pub fn planned_orders_for_plant(&self, plant_id: &PlantId) -> Vec<&PlannedOrder> {
        self.planned_orders
            .iter()
            .filter(|o| &o.plant == plant_id)
            .collect()
    }

    /// Projects a single-plant view from a full global multi-plant [`MrpOutput`] without ever
    /// dropping cross-plant BOM or STO dependent demand edges during explosion.
    pub fn filter_by_plant(&self, plant_id: &PlantId) -> MrpOutput {
        let planned_orders: Vec<PlannedOrder> = self
            .planned_orders
            .iter()
            .filter(|o| &o.plant == plant_id)
            .cloned()
            .collect();
        let kept_order_ids: BTreeSet<&str> = planned_orders.iter().map(|o| o.id.as_str()).collect();
        let supply_pegging_links: Vec<SupplyPeggingLink> = self
            .supply_pegging_links
            .iter()
            .filter(|l| &l.plant == plant_id)
            .cloned()
            .collect();
        let kept_supply_doc_ids: BTreeSet<&str> = supply_pegging_links
            .iter()
            .map(|l| l.supply_doc_id.as_str())
            .collect();
        let pegging_links: Vec<PeggingLink> = self
            .pegging_links
            .iter()
            .filter(|l| {
                kept_order_ids.contains(l.planned_order_id.as_str())
                    || kept_supply_doc_ids.contains(l.planned_order_id.as_str())
            })
            .cloned()
            .collect();
        let md04_by_key: BTreeMap<PlantPartKey, Md04List> = self
            .md04_by_key
            .iter()
            .filter(|(k, _)| &k.plant_id == plant_id)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut md04: BTreeMap<PartId, Md04List> = BTreeMap::new();
        for (k, v) in &md04_by_key {
            if k.segment.is_unrestricted() || !md04.contains_key(&k.part_id) {
                md04.insert(k.part_id.clone(), v.clone());
            }
        }
        let llc_by_key: BTreeMap<(PartId, PlantId), u32> = self
            .llc_by_key
            .iter()
            .filter(|((_, pl), _)| pl == plant_id)
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        let llc_by_part: BTreeMap<PartId, u32> = llc_by_key
            .iter()
            .map(|((p, _), &l)| (p.clone(), l))
            .collect();
        let exceptions: Vec<MrpException> = self
            .exceptions
            .iter()
            .filter(|e| {
                e.plant
                    .as_ref()
                    .map(|p| p == plant_id)
                    .unwrap_or_else(|| llc_by_part.contains_key(&e.part_id))
            })
            .cloned()
            .collect();
        let total_planned_spend: Decimal = planned_orders.iter().map(|o| o.estimated_cost).sum();
        let firmed_order_ids: BTreeSet<String> = self
            .firmed_order_ids
            .iter()
            .filter(|id| kept_order_ids.contains(id.as_str()))
            .cloned()
            .collect();
        let order_segments: BTreeMap<String, PlanningSegment> = self
            .order_segments
            .iter()
            .filter(|(id, _)| kept_order_ids.contains(id.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let part_controllers: BTreeMap<(PartId, PlantId), String> = self
            .part_controllers
            .iter()
            .filter(|((_, pl), _)| pl == plant_id)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let subcontract_orders: Vec<SubcontractPlannedOrder> = self
            .subcontract_orders
            .iter()
            .filter(|s| &s.plant == plant_id)
            .cloned()
            .collect();
        let forecast_consumptions: Vec<ForecastConsumption> = self
            .forecast_consumptions
            .iter()
            .filter(|fc| &fc.plant == plant_id)
            .cloned()
            .collect();
        let discontinuation_transfers: Vec<DiscontinuationTransfer> = self
            .discontinuation_transfers
            .iter()
            .filter(|dt| &dt.plant == plant_id)
            .cloned()
            .collect();
        let rescheduled_receipts: Vec<RescheduledReceipt> = self
            .rescheduled_receipts
            .iter()
            .filter(|rr| &rr.plant == plant_id)
            .cloned()
            .collect();
        let by_product_receipts: Vec<ByProductPlannedReceipt> = self
            .by_product_receipts
            .iter()
            .filter(|bp| &bp.plant == plant_id)
            .cloned()
            .collect();
        let alt_item_allocations: Vec<AltItemGroupAllocation> = self
            .alt_item_allocations
            .iter()
            .filter(|a| &a.plant == plant_id)
            .cloned()
            .collect();
        let planned_order_vendors: BTreeMap<String, String> = self
            .planned_order_vendors
            .iter()
            .filter(|(id, _)| kept_order_ids.contains(id.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let vendor_sourcing_plans: BTreeMap<String, QuotaAllocationResult> = self
            .vendor_sourcing_plans
            .iter()
            .filter(|(k, _)| kept_order_ids.contains(k.as_str()) || k.ends_with(&format!("@{}", plant_id.0)))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let expired_batch_exclusions: Vec<BatchExpiryExclusion> = self
            .expired_batch_exclusions
            .iter()
            .filter(|e| &e.plant == plant_id)
            .cloned()
            .collect();

        MrpOutput {
            planning_date: self.planning_date,
            llc_by_part,
            planned_orders,
            pegging_links,
            exceptions,
            md04,
            total_planned_spend,
            md04_by_key,
            llc_by_key,
            firmed_order_ids,
            order_segments,
            part_controllers,
            subcontract_orders,
            forecast_consumptions,
            discontinuation_transfers,
            rescheduled_receipts,
            by_product_receipts,
            alt_item_allocations,
            vendor_sourcing_plans,
            planned_order_vendors,
            blocked_sourcing_errors: self.blocked_sourcing_errors.clone(),
            expired_batch_exclusions,
            supply_pegging_links,
        }
    }

    /// Walks parent `PeggingLink` pointers from `planned_order_id` up to its root demand(s).
    pub fn trace_to_roots(&self, planned_order_id: &str) -> Vec<RootPegChain> {
        let mut by_id: BTreeMap<&str, Vec<&PeggingLink>> = BTreeMap::new();
        for link in &self.pegging_links {
            by_id.entry(link.planned_order_id.as_str()).or_default().push(link);
        }
        let mut results = Vec::new();
        let Some(direct) = by_id.get(planned_order_id) else {
            return results;
        };
        for link in direct {
            let mut chain = vec![link.planned_order_id.clone()];
            let mut cur_parent = link.parent_planned_order_id.as_deref();
            let mut guard = 0usize;
            while let Some(pid) = cur_parent {
                guard += 1;
                if guard > 128 {
                    break;
                }
                chain.push(pid.to_string());
                cur_parent = by_id
                    .get(pid)
                    .and_then(|links| {
                        links
                            .iter()
                            .find(|pl| pl.root_demand_id == link.root_demand_id)
                            .or_else(|| links.first())
                    })
                    .and_then(|pl| pl.parent_planned_order_id.as_deref());
            }
            results.push(RootPegChain {
                root_demand_id: link.root_demand_id.clone(),
                root_source: link.root_source.clone(),
                root_part_id: link.root_part_id.clone(),
                root_due_date: link.root_due_date,
                order_chain: chain,
                pegged_qty: link.pegged_qty,
            });
        }
        results
    }

    /// Multi-level recursive upward pegging trace from ANY supply document `doc_id`
    /// (`PurchaseOrder`, `WorkOrder`, `PurchaseRequisition`, `StockTransferOrder`,
    /// `PlannedOrder`, or `"ON_HAND"`) through intermediate parent orders (including `WO`
    /// scheduled receipts consuming `RESB` reservations!) all the way up to every impacted
    /// root Customer Sales Order / ETO WBS / Forecast demand.
    pub fn trace_supply_to_root_demands(&self, doc_id: &str) -> Vec<RootPegChain> {
        if self.supply_pegging_links.is_empty() {
            return self.trace_to_roots(doc_id);
        }
        let mut by_doc: BTreeMap<&str, Vec<&SupplyPeggingLink>> = BTreeMap::new();
        for link in &self.supply_pegging_links {
            by_doc
                .entry(link.supply_doc_id.as_str())
                .or_default()
                .push(link);
        }
        let Some(direct) = by_doc.get(doc_id) else {
            return self.trace_to_roots(doc_id);
        };

        let mut out: Vec<RootPegChain> = Vec::new();
        for link in direct {
            let mut visited: BTreeSet<String> = BTreeSet::new();
            visited.insert(link.supply_doc_id.clone());
            let mut chain = vec![link.supply_doc_id.clone()];
            Self::dfs_supply_roots(
                link,
                link.pegged_qty,
                &by_doc,
                &mut visited,
                &mut chain,
                &mut out,
            );
        }

        // Deduplicate & merge identical `(root_demand_id, order_chain)` entries cleanly.
        let mut merged: Vec<RootPegChain> = Vec::new();
        for item in out {
            if let Some(ex) = merged.iter_mut().find(|m| {
                m.root_demand_id == item.root_demand_id && m.order_chain == item.order_chain
            }) {
                ex.pegged_qty = ex.pegged_qty.saturating_add(item.pegged_qty);
            } else {
                merged.push(item);
            }
        }
        merged
    }

    fn dfs_supply_roots(
        link: &SupplyPeggingLink,
        leaf_pegged_qty: Decimal,
        by_doc: &BTreeMap<&str, Vec<&SupplyPeggingLink>>,
        visited: &mut BTreeSet<String>,
        chain: &mut Vec<String>,
        out: &mut Vec<RootPegChain>,
    ) {
        if chain.len() > 128 {
            out.push(RootPegChain {
                root_demand_id: link.root_demand_id.clone(),
                root_source: link.root_source.clone(),
                root_part_id: link.root_part_id.clone(),
                root_due_date: link.root_due_date,
                order_chain: chain.clone(),
                pegged_qty: leaf_pegged_qty,
            });
            return;
        }
        let Some(parent_id) = link.parent_doc_id.as_deref() else {
            out.push(RootPegChain {
                root_demand_id: link.root_demand_id.clone(),
                root_source: link.root_source.clone(),
                root_part_id: link.root_part_id.clone(),
                root_due_date: link.root_due_date,
                order_chain: chain.clone(),
                pegged_qty: leaf_pegged_qty,
            });
            return;
        };

        if !visited.insert(parent_id.to_string()) {
            out.push(RootPegChain {
                root_demand_id: link.root_demand_id.clone(),
                root_source: link.root_source.clone(),
                root_part_id: link.root_part_id.clone(),
                root_due_date: link.root_due_date,
                order_chain: chain.clone(),
                pegged_qty: leaf_pegged_qty,
            });
            return;
        }

        if let Some(parent_links) = by_doc.get(parent_id) {
            // Prefer parent links matching `link.root_demand_id` when already propagated through
            // planned orders; otherwise follow ALL parent links (e.g. RESB -> WO -> Customer SO!).
            let matching: Vec<&SupplyPeggingLink> = parent_links
                .iter()
                .copied()
                .filter(|pl| pl.root_demand_id == link.root_demand_id)
                .collect();
            let targets = if matching.is_empty() {
                parent_links.as_slice()
            } else {
                matching.as_slice()
            };
            chain.push(parent_id.to_string());
            for pl in targets {
                Self::dfs_supply_roots(pl, leaf_pegged_qty, by_doc, visited, chain, out);
            }
            chain.pop();
        } else {
            // Parent ID has no further supply pegging records; terminate cleanly at `link`'s root.
            chain.push(parent_id.to_string());
            out.push(RootPegChain {
                root_demand_id: link.root_demand_id.clone(),
                root_source: link.root_source.clone(),
                root_part_id: link.root_part_id.clone(),
                root_due_date: link.root_due_date,
                order_chain: chain.clone(),
                pegged_qty: leaf_pegged_qty,
            });
            chain.pop();
        }
        visited.remove(parent_id);
    }
}
