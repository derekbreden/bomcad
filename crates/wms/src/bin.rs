//! Warehouse topology: zones, ABC velocity classes, physical bin locations,
//! natural pick-path sorting keys, and bin-level stock occupancy slots.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use bomcad_erp_core::{BinId, LotId, PartId, PlantId, StorageLocation, Unit};
use bomcad_ledger::StockBucket;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::{WmsError, WmsResult};

/// Functional zones inside a BOMCAD warehouse / plant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarehouseZone {
    Receiving,
    BulkStorage,
    ForwardPick,
    ColdOrDryBox,
    ProjectQZone,
    QuarantineZone,
    PackingStage,
    ShippingDock,
}

impl WarehouseZone {
    /// Returns `true` if this zone holds put-away storage inventory.
    pub fn is_storage_zone(self) -> bool {
        matches!(
            self,
            Self::BulkStorage
                | Self::ForwardPick
                | Self::ColdOrDryBox
                | Self::ProjectQZone
                | Self::QuarantineZone
        )
    }

    /// Returns `true` if outbound waves are permitted to allocate picks from this zone.
    pub fn is_pickable(self) -> bool {
        matches!(
            self,
            Self::ForwardPick | Self::BulkStorage | Self::ColdOrDryBox | Self::ProjectQZone
        )
    }

    /// Returns the mandatory zone for special SAP stock buckets, if strictly isolated.
    pub fn required_for_bucket(bucket: &StockBucket) -> Option<Self> {
        match bucket {
            StockBucket::ProjectQStock(_) => Some(Self::ProjectQZone),
            StockBucket::Quarantine | StockBucket::Blocked | StockBucket::CustomerReturns => {
                Some(Self::QuarantineZone)
            }
            StockBucket::Unrestricted
            | StockBucket::InTransit
            | StockBucket::AtSubcontractor { .. }
            | StockBucket::SalesOrderEStock { .. }
            | StockBucket::VendorConsignmentKStock { .. } => None,
        }
    }
}

impl fmt::Display for WarehouseZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Receiving => "receiving",
            Self::BulkStorage => "bulk_storage",
            Self::ForwardPick => "forward_pick",
            Self::ColdOrDryBox => "cold_or_dry_box",
            Self::ProjectQZone => "project_q_zone",
            Self::QuarantineZone => "quarantine_zone",
            Self::PackingStage => "packing_stage",
            Self::ShippingDock => "shipping_dock",
        };
        f.write_str(s)
    }
}

/// ABC inventory velocity classification (`A` = fast-moving, `B` = medium, `C` = slow).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
pub enum AbcClass {
    A,
    #[default]
    B,
    C,
}

impl AbcClass {
    /// Numeric velocity rank (`A=0`, `B=1`, `C=2`) for deterministic distance scoring.
    pub fn rank(self) -> i64 {
        match self {
            Self::A => 0,
            Self::B => 1,
            Self::C => 2,
        }
    }

    /// Absolute class distance between two ABC classes (`0` = exact, `1` = adjacent, `2` = opposite).
    pub fn distance(self, other: Self) -> i64 {
        (self.rank() - other.rank()).abs()
    }
}

impl fmt::Display for AbcClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::A => f.write_str("A"),
            Self::B => f.write_str("B"),
            Self::C => f.write_str("C"),
        }
    }
}

/// Natural alphanumeric segment used to compare aisle identifiers (`A2` < `A10`, `A01` < `B01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NaturalToken {
    Text(String),
    Number(u64),
}

impl Ord for NaturalToken {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => a.cmp(b),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Number(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Number(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for NaturalToken {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Splits an identifier like `"A02"` or `"A10"` into natural alphanumeric tokens for path sorting.
pub fn natural_key(s: &str) -> Vec<NaturalToken> {
    let mut tokens = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            let mut num_str = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() {
                    num_str.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            if let Ok(n) = num_str.parse::<u64>() {
                tokens.push(NaturalToken::Number(n));
            } else {
                tokens.push(NaturalToken::Text(num_str));
            }
        } else {
            let mut text = String::new();
            while let Some(&ch) = chars.peek() {
                if !ch.is_ascii_digit() {
                    text.push(ch.to_ascii_uppercase());
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(NaturalToken::Text(text));
        }
    }
    tokens
}

/// Deterministic walking-path sort key for warehouse bins and pick tasks (`aisle -> rack -> level -> bin_id`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PickPathKey {
    pub aisle_tokens: Vec<NaturalToken>,
    pub aisle_raw: String,
    pub rack: u32,
    pub level: u32,
    pub bin_id: BinId,
}

impl PickPathKey {
    pub fn new(aisle: &str, rack: u32, level: u32, bin_id: &BinId) -> Self {
        Self {
            aisle_tokens: natural_key(aisle),
            aisle_raw: aisle.to_string(),
            rack,
            level,
            bin_id: bin_id.clone(),
        }
    }
}

/// Physical warehouse bin / shelf location with capacity, zone, ABC, hazmat, and dedication rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinLocation {
    pub bin_id: BinId,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    pub zone: WarehouseZone,
    pub aisle: String,
    pub rack: u32,
    pub level: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_volume_m3: Decimal,
    pub abc_class: AbcClass,
    pub hazmat_allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedicated_part: Option<PartId>,
    pub active: bool,
    pub barcode: String,
}

impl BinLocation {
    /// Canonical BOMCAD bin barcode format: `BOMCAD:BIN:<plant>:<bin_id>`.
    pub fn canonical_barcode(plant: &PlantId, bin_id: &BinId) -> String {
        format!("BOMCAD:BIN:{plant}:{bin_id}")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        bin_id: impl Into<BinId>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        zone: WarehouseZone,
        aisle: impl Into<String>,
        rack: u32,
        level: u32,
        max_weight_kg: Decimal,
        max_volume_m3: Decimal,
    ) -> Self {
        let bin_id = bin_id.into();
        let plant = plant.into();
        let barcode = Self::canonical_barcode(&plant, &bin_id);
        Self {
            bin_id,
            plant,
            storage_location: storage_location.into(),
            zone,
            aisle: aisle.into(),
            rack,
            level,
            max_weight_kg,
            max_volume_m3,
            abc_class: AbcClass::B,
            hazmat_allowed: false,
            dedicated_part: None,
            active: true,
            barcode,
        }
    }

    pub fn with_abc_class(mut self, abc_class: AbcClass) -> Self {
        self.abc_class = abc_class;
        self
    }

    pub fn with_hazmat(mut self, hazmat_allowed: bool) -> Self {
        self.hazmat_allowed = hazmat_allowed;
        self
    }

    pub fn with_dedicated_part(mut self, part_id: impl Into<PartId>) -> Self {
        self.dedicated_part = Some(part_id.into());
        self
    }

    pub fn with_active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn with_barcode(mut self, barcode: impl Into<String>) -> Self {
        self.barcode = barcode.into();
        self
    }

    pub fn pick_path_key(&self) -> PickPathKey {
        PickPathKey::new(&self.aisle, self.rack, self.level, &self.bin_id)
    }

    pub fn validate(&self) -> WmsResult<()> {
        if self.bin_id.as_str().trim().is_empty() {
            return Err(WmsError::Validation("bin_id cannot be empty".into()));
        }
        if self.aisle.trim().is_empty() {
            return Err(WmsError::Validation(format!(
                "bin '{}' aisle cannot be empty",
                self.bin_id
            )));
        }
        if self.barcode.trim().is_empty() {
            return Err(WmsError::Validation(format!(
                "bin '{}' barcode cannot be empty",
                self.bin_id
            )));
        }
        if self.max_weight_kg <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "bin '{}' max_weight_kg must be positive, got {}",
                self.bin_id, self.max_weight_kg
            )));
        }
        if self.max_volume_m3 <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "bin '{}' max_volume_m3 must be positive, got {}",
                self.bin_id, self.max_volume_m3
            )));
        }
        Ok(())
    }
}

/// Unique key identifying a stock balance inside a physical bin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BinSlotKey {
    pub bin_id: BinId,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
}

impl BinSlotKey {
    pub fn new(
        bin_id: impl Into<BinId>,
        part_id: impl Into<PartId>,
        bucket: StockBucket,
        lot_id: Option<LotId>,
    ) -> Self {
        Self {
            bin_id: bin_id.into(),
            part_id: part_id.into(),
            bucket,
            lot_id,
        }
    }
}

/// Active stock slot held in a physical bin, tracking quantities, reservations,
/// weight/volume consumption, FIFO receipt date, and FEFO expiry date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinStockSlot {
    pub key: BinSlotKey,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub reserved_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub volume_m3: Decimal,
    pub received_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
    #[serde(default)]
    pub is_hazmat: bool,
}

impl BinStockSlot {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        key: BinSlotKey,
        unit: Unit,
        qty: Decimal,
        weight_kg: Decimal,
        volume_m3: Decimal,
        received_at: DateTime<Utc>,
        expiry_date: Option<NaiveDate>,
    ) -> Self {
        Self {
            key,
            unit,
            qty,
            reserved_qty: Decimal::ZERO,
            weight_kg,
            volume_m3,
            received_at,
            expiry_date,
            is_hazmat: false,
        }
    }

    pub fn with_reserved(mut self, reserved_qty: Decimal) -> Self {
        self.reserved_qty = reserved_qty;
        self
    }

    pub fn with_hazmat(mut self, is_hazmat: bool) -> Self {
        self.is_hazmat = is_hazmat;
        self
    }

    /// Quantity free for new wave allocation (`on_hand - reserved`, floored at 0).
    pub fn available_qty(&self) -> Decimal {
        self.qty
            .checked_sub(self.reserved_qty)
            .unwrap_or(Decimal::ZERO)
            .max(Decimal::ZERO)
    }

    /// Returns `true` if the lot has an expiry date strictly earlier than `as_of`.
    pub fn is_expired_as_of(&self, as_of: NaiveDate) -> bool {
        self.expiry_date.is_some_and(|exp| exp < as_of)
    }
}

/// Aggregated physical utilization metrics for a single [`BinLocation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinOccupancy {
    pub bin_id: BinId,
    #[serde(with = "rust_decimal::serde::str")]
    pub used_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub used_volume_m3: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_volume_m3: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_qty: Decimal,
    pub active_slot_count: usize,
    pub distinct_parts: BTreeSet<PartId>,
}

impl BinOccupancy {
    pub fn compute(bin: &BinLocation, slots: &[&BinStockSlot]) -> Self {
        let mut used_weight_kg = Decimal::ZERO;
        let mut used_volume_m3 = Decimal::ZERO;
        let mut total_qty = Decimal::ZERO;
        let mut active_slot_count = 0usize;
        let mut distinct_parts = BTreeSet::new();

        for s in slots {
            if s.qty > Decimal::ZERO {
                used_weight_kg = used_weight_kg.saturating_add(s.weight_kg);
                used_volume_m3 = used_volume_m3.saturating_add(s.volume_m3);
                total_qty = total_qty.saturating_add(s.qty);
                active_slot_count += 1;
                distinct_parts.insert(s.key.part_id.clone());
            }
        }

        Self {
            bin_id: bin.bin_id.clone(),
            used_weight_kg,
            remaining_weight_kg: bin
                .max_weight_kg
                .checked_sub(used_weight_kg)
                .unwrap_or(Decimal::ZERO)
                .max(Decimal::ZERO),
            used_volume_m3,
            remaining_volume_m3: bin
                .max_volume_m3
                .checked_sub(used_volume_m3)
                .unwrap_or(Decimal::ZERO)
                .max(Decimal::ZERO),
            total_qty,
            active_slot_count,
            distinct_parts,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.active_slot_count == 0
    }
}

/// Indexed collection of [`BinLocation`]s inside a single warehouse plant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarehouseTopology {
    pub plant: PlantId,
    bins: BTreeMap<BinId, BinLocation>,
    barcode_index: BTreeMap<String, BinId>,
}

impl WarehouseTopology {
    pub fn new(plant: impl Into<PlantId>) -> Self {
        Self {
            plant: plant.into(),
            bins: BTreeMap::new(),
            barcode_index: BTreeMap::new(),
        }
    }

    pub fn register_bin(&mut self, bin: BinLocation) -> WmsResult<()> {
        bin.validate()?;
        if bin.plant != self.plant {
            return Err(WmsError::Validation(format!(
                "bin '{}' belongs to plant '{}', expected '{}'",
                bin.bin_id, bin.plant, self.plant
            )));
        }
        if self.bins.contains_key(&bin.bin_id) || self.barcode_index.contains_key(&bin.barcode) {
            return Err(WmsError::DuplicateBin {
                plant: self.plant.clone(),
                bin_id: bin.bin_id,
                barcode: bin.barcode,
            });
        }
        self.barcode_index
            .insert(bin.barcode.clone(), bin.bin_id.clone());
        self.bins.insert(bin.bin_id.clone(), bin);
        Ok(())
    }

    pub fn get(&self, bin_id: &BinId) -> Option<&BinLocation> {
        self.bins.get(bin_id)
    }

    pub fn get_by_barcode(&self, barcode: &str) -> Option<&BinLocation> {
        self.barcode_index
            .get(barcode)
            .and_then(|id| self.bins.get(id))
    }

    pub fn bins(&self) -> impl Iterator<Item = &BinLocation> {
        self.bins.values()
    }

    pub fn bins_vec(&self) -> Vec<BinLocation> {
        self.bins.values().cloned().collect()
    }

    pub fn bins_in_zone(&self, zone: WarehouseZone) -> Vec<&BinLocation> {
        let mut out: Vec<&BinLocation> = self.bins.values().filter(|b| b.zone == zone).collect();
        out.sort_by_key(|b| b.pick_path_key());
        out
    }
}
