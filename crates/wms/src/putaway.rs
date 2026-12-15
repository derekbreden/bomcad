//! Deterministic directed putaway scoring engine (`PutawayPolicy`, `suggest_putaway_bin`).

use std::collections::BTreeMap;

use bomcad_erp_core::{BinId, LotId, PartId, PlantId, StorageLocation, Unit, WbsId};
use bomcad_ledger::StockBucket;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};

use crate::bin::{AbcClass, BinLocation, BinOccupancy, BinStockSlot, WarehouseZone};
use crate::error::{WmsError, WmsResult};

/// Capacity scoring strategy among bins that fit the incoming load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CapacityStrategy {
    /// Favor tighter utilization fit (preserves large empty bins for larger loads).
    #[default]
    BestFit,
    /// Favor bins with the most remaining headroom.
    MostHeadroom,
}

/// Configurable rules and integer scoring weights for directed putaway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutawayPolicy {
    /// Reject bins already holding a different lot of the same part when `false`.
    pub allow_mixed_lots: bool,
    /// Reject bins already holding a different part when `false`.
    pub allow_mixed_parts: bool,
    /// Prevent non-matching parts from using a bin with `dedicated_part = Some(other)`.
    pub enforce_dedicated_exclusivity: bool,
    /// Prevent two different WBS project stocks from sharing a single `ProjectQZone` bin.
    pub isolate_wbs_in_q_zone: bool,
    /// Allow standard unrestricted goods to overflow into `ColdOrDryBox` when Bulk/Forward are full.
    pub allow_cold_box_overflow: bool,
    /// Reward consolidating into a bin that already holds the exact same `(part, bucket, lot)`.
    pub prefer_same_lot_consolidation: bool,
    pub capacity_strategy: CapacityStrategy,
    pub dedicated_part_bonus: i64,
    pub zone_match_bonus: i64,
    pub preferred_zone_bonus: i64,
    pub abc_exact_bonus: i64,
    pub abc_adjacent_bonus: i64,
    pub same_lot_consolidation_bonus: i64,
    pub empty_bin_bonus: i64,
    pub mixed_lot_penalty: i64,
    pub mixed_part_penalty: i64,
    pub hazmat_exact_bonus: i64,
    pub hazmat_bin_preservation_penalty: i64,
    pub capacity_weight: i64,
}

impl Default for PutawayPolicy {
    fn default() -> Self {
        Self {
            allow_mixed_lots: false,
            allow_mixed_parts: false,
            enforce_dedicated_exclusivity: true,
            isolate_wbs_in_q_zone: true,
            allow_cold_box_overflow: false,
            prefer_same_lot_consolidation: true,
            capacity_strategy: CapacityStrategy::BestFit,
            dedicated_part_bonus: 1_000,
            zone_match_bonus: 300,
            preferred_zone_bonus: 250,
            abc_exact_bonus: 200,
            abc_adjacent_bonus: 80,
            same_lot_consolidation_bonus: 150,
            empty_bin_bonus: 100,
            mixed_lot_penalty: -250,
            mixed_part_penalty: -400,
            hazmat_exact_bonus: 100,
            hazmat_bin_preservation_penalty: -50,
            capacity_weight: 100,
        }
    }
}

/// Incoming putaway request evaluated against warehouse bins and current occupancy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutawayRequest {
    pub plant: PlantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_location: Option<StorageLocation>,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub volume_m3: Decimal,
    pub abc_class: AbcClass,
    #[serde(default)]
    pub is_hazmat: bool,
    #[serde(default)]
    pub requires_cold_or_dry_box: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_zone: Option<WarehouseZone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
}

impl PutawayRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        plant: impl Into<PlantId>,
        part_id: impl Into<PartId>,
        bucket: StockBucket,
        lot_id: Option<LotId>,
        qty: Decimal,
        unit: Unit,
        weight_kg: Decimal,
        volume_m3: Decimal,
        abc_class: AbcClass,
    ) -> Self {
        Self {
            plant: plant.into(),
            storage_location: None,
            part_id: part_id.into(),
            bucket,
            lot_id,
            qty,
            unit,
            weight_kg,
            volume_m3,
            abc_class,
            is_hazmat: false,
            requires_cold_or_dry_box: false,
            preferred_zone: None,
            expiry_date: None,
        }
    }

    pub fn with_storage_location(mut self, loc: impl Into<StorageLocation>) -> Self {
        self.storage_location = Some(loc.into());
        self
    }

    pub fn with_hazmat(mut self, is_hazmat: bool) -> Self {
        self.is_hazmat = is_hazmat;
        self
    }

    pub fn with_cold_or_dry_box(mut self, required: bool) -> Self {
        self.requires_cold_or_dry_box = required;
        self
    }

    pub fn with_preferred_zone(mut self, zone: WarehouseZone) -> Self {
        self.preferred_zone = Some(zone);
        self
    }

    pub fn with_expiry_date(mut self, expiry: NaiveDate) -> Self {
        self.expiry_date = Some(expiry);
        self
    }
}

/// Specific reason an ineligible bin was excluded during putaway evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum RejectionReason {
    Inactive,
    WrongPlantOrLocation,
    IncompatibleZone {
        expected: String,
        actual: WarehouseZone,
    },
    HazmatNotAllowed,
    DedicatedToOtherPart {
        dedicated_part: PartId,
    },
    ExceedsWeightCapacity {
        #[serde(with = "rust_decimal::serde::str")]
        required_kg: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        remaining_kg: Decimal,
    },
    ExceedsVolumeCapacity {
        #[serde(with = "rust_decimal::serde::str")]
        required_m3: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        remaining_m3: Decimal,
    },
    MixedBucketConflict,
    WbsIsolationConflict {
        existing_wbs: WbsId,
        incoming_wbs: WbsId,
    },
    MixedPartCollision {
        existing_parts: Vec<PartId>,
    },
    MixedLotCollision {
        existing_lots: Vec<Option<LotId>>,
    },
}

/// Diagnostic record explaining why a specific bin was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedBin {
    pub bin_id: BinId,
    pub zone: WarehouseZone,
    pub reason: RejectionReason,
}

/// Transparent integer score breakdown for a candidate bin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutawayScoreBreakdown {
    pub dedicated_part: i64,
    pub zone_affinity: i64,
    pub abc_affinity: i64,
    pub consolidation: i64,
    pub hazmat: i64,
    pub capacity: i64,
    pub total: i64,
}

/// Scored eligible bin candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutawayCandidate {
    pub bin: BinLocation,
    pub score: i64,
    pub breakdown: PutawayScoreBreakdown,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_volume_m3: Decimal,
}

/// Output of [`suggest_putaway_bin`]: top recommendation, full ranked list, and rejection audit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutawaySuggestion {
    pub recommended_bin: BinLocation,
    pub score: i64,
    pub breakdown: PutawayScoreBreakdown,
    pub candidates: Vec<PutawayCandidate>,
    pub rejected: Vec<RejectedBin>,
}

pub(crate) fn check_bin_stock(bucket: &StockBucket) -> WmsResult<()> {
    match bucket {
        StockBucket::InTransit
        | StockBucket::AtSubcontractor { .. }
        | StockBucket::VendorConsignmentKStock { .. } => Err(WmsError::Validation(format!(
            "You can’t put {} in a storage bin.",
            bucket.description()
        ))),
        _ => Ok(()),
    }
}

/// Deterministically chooses the optimal putaway bin matching zone/bucket rules,
/// dedicated-part affinity, ABC velocity class, hazmat compliance, weight/volume capacity,
/// and mixed-lot / mixed-part collision policies.
pub fn suggest_putaway_bin(
    bins: &[BinLocation],
    occupancy: &[BinStockSlot],
    request: &PutawayRequest,
    policy: &PutawayPolicy,
) -> WmsResult<PutawaySuggestion> {
    if request.qty <= Decimal::ZERO {
        return Err(WmsError::Validation(format!(
            "Enter a quantity above zero. You entered {}.",
            request.qty
        )));
    }
    if request.weight_kg < Decimal::ZERO {
        return Err(WmsError::Validation(format!(
            "The weight must be at least zero. You entered {} kg.",
            request.weight_kg
        )));
    }
    if request.volume_m3 < Decimal::ZERO {
        return Err(WmsError::Validation(format!(
            "The volume must be at least zero. You entered {} m³.",
            request.volume_m3
        )));
    }
    check_bin_stock(&request.bucket)?;

    let mut slots_by_bin: BTreeMap<&BinId, Vec<&BinStockSlot>> = BTreeMap::new();
    for slot in occupancy {
        if slot.qty > Decimal::ZERO {
            slots_by_bin.entry(&slot.key.bin_id).or_default().push(slot);
        }
    }

    let mut candidates: Vec<PutawayCandidate> = Vec::new();
    let mut rejected: Vec<RejectedBin> = Vec::new();
    let mut zone_matched_active_count = 0usize;
    let mut zone_matched_hazmat_allowed_count = 0usize;

    for bin in bins {
        if !bin.active {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: RejectionReason::Inactive,
            });
            continue;
        }
        if bin.plant != request.plant {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: RejectionReason::WrongPlantOrLocation,
            });
            continue;
        }
        if let Some(req_loc) = &request.storage_location
            && &bin.storage_location != req_loc
        {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: RejectionReason::WrongPlantOrLocation,
            });
            continue;
        }

        if let Err(expected) = check_zone_compatibility(bin.zone, request, policy) {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: RejectionReason::IncompatibleZone {
                    expected,
                    actual: bin.zone,
                },
            });
            continue;
        }

        zone_matched_active_count += 1;
        if bin.hazmat_allowed {
            zone_matched_hazmat_allowed_count += 1;
        }

        if request.is_hazmat && !bin.hazmat_allowed {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: RejectionReason::HazmatNotAllowed,
            });
            continue;
        }

        if policy.enforce_dedicated_exclusivity
            && let Some(dedicated) = &bin.dedicated_part
            && dedicated != &request.part_id
        {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: RejectionReason::DedicatedToOtherPart {
                    dedicated_part: dedicated.clone(),
                },
            });
            continue;
        }

        let bin_slots = slots_by_bin
            .get(&bin.bin_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let occ = BinOccupancy::compute(bin, bin_slots);

        if request.weight_kg > occ.remaining_weight_kg {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: RejectionReason::ExceedsWeightCapacity {
                    required_kg: request.weight_kg,
                    remaining_kg: occ.remaining_weight_kg,
                },
            });
            continue;
        }
        if request.volume_m3 > occ.remaining_volume_m3 {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: RejectionReason::ExceedsVolumeCapacity {
                    required_m3: request.volume_m3,
                    remaining_m3: occ.remaining_volume_m3,
                },
            });
            continue;
        }

        if let Some(collision) = check_occupancy_collisions(bin_slots, request, policy) {
            rejected.push(RejectedBin {
                bin_id: bin.bin_id.clone(),
                zone: bin.zone,
                reason: collision,
            });
            continue;
        }

        let breakdown = score_bin(bin, bin_slots, &occ, request, policy);
        candidates.push(PutawayCandidate {
            bin: bin.clone(),
            score: breakdown.total,
            breakdown,
            remaining_weight_kg: occ.remaining_weight_kg,
            remaining_volume_m3: occ.remaining_volume_m3,
        });
    }

    if candidates.is_empty() {
        if request.is_hazmat && zone_matched_active_count > 0 && zone_matched_hazmat_allowed_count == 0 {
            return Err(WmsError::HazmatNotAllowed {
                part_id: request.part_id.clone(),
                plant: request.plant.clone(),
                reason: format!(
                    "none of the {zone_matched_active_count} active zone-compatible bins permit hazmat storage"
                ),
            });
        }
        let reason = summarize_rejections(&rejected);
        return Err(WmsError::NoEligiblePutawayBin {
            part_id: request.part_id.clone(),
            reason,
            rejected,
        });
    }

    // Deterministic sort: highest score first, then pick-path order (aisle, rack, level, bin_id).
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.bin.pick_path_key().cmp(&b.bin.pick_path_key()))
    });

    let top = candidates[0].clone();
    Ok(PutawaySuggestion {
        recommended_bin: top.bin,
        score: top.score,
        breakdown: top.breakdown,
        candidates,
        rejected,
    })
}

fn check_zone_compatibility(
    zone: WarehouseZone,
    request: &PutawayRequest,
    policy: &PutawayPolicy,
) -> Result<(), String> {
    if let Some(required) = WarehouseZone::required_for_bucket(&request.bucket) {
        if zone == required {
            return Ok(());
        }
        return Err(required.to_string());
    }

    // Unrestricted stock
    if request.requires_cold_or_dry_box {
        return if zone == WarehouseZone::ColdOrDryBox {
            Ok(())
        } else {
            Err(WarehouseZone::ColdOrDryBox.to_string())
        };
    }

    match zone {
        WarehouseZone::ForwardPick | WarehouseZone::BulkStorage => Ok(()),
        WarehouseZone::ColdOrDryBox if policy.allow_cold_box_overflow => Ok(()),
        _ => Err("forward_pick or bulk_storage".to_string()),
    }
}

fn check_occupancy_collisions(
    bin_slots: &[&BinStockSlot],
    request: &PutawayRequest,
    policy: &PutawayPolicy,
) -> Option<RejectionReason> {
    if bin_slots.is_empty() {
        return None;
    }

    let mut other_parts: Vec<PartId> = Vec::new();
    let mut other_lots: Vec<Option<LotId>> = Vec::new();

    for slot in bin_slots {
        // Never mix distinct bucket classes (e.g., Unrestricted vs Quarantine).
        match (&slot.key.bucket, &request.bucket) {
            (StockBucket::ProjectQStock(existing_wbs), StockBucket::ProjectQStock(incoming_wbs)) => {
                if policy.isolate_wbs_in_q_zone && existing_wbs != incoming_wbs {
                    return Some(RejectionReason::WbsIsolationConflict {
                        existing_wbs: existing_wbs.clone(),
                        incoming_wbs: incoming_wbs.clone(),
                    });
                }
            }
            (a, b) if a != b => {
                return Some(RejectionReason::MixedBucketConflict);
            }
            _ => {}
        }

        if slot.key.part_id != request.part_id {
            if !other_parts.contains(&slot.key.part_id) {
                other_parts.push(slot.key.part_id.clone());
            }
        } else if slot.key.lot_id != request.lot_id && !other_lots.contains(&slot.key.lot_id) {
            other_lots.push(slot.key.lot_id.clone());
        }
    }

    if !policy.allow_mixed_parts && !other_parts.is_empty() {
        return Some(RejectionReason::MixedPartCollision {
            existing_parts: other_parts,
        });
    }
    if !policy.allow_mixed_lots && !other_lots.is_empty() {
        return Some(RejectionReason::MixedLotCollision {
            existing_lots: other_lots,
        });
    }
    None
}

fn score_bin(
    bin: &BinLocation,
    bin_slots: &[&BinStockSlot],
    occ: &BinOccupancy,
    request: &PutawayRequest,
    policy: &PutawayPolicy,
) -> PutawayScoreBreakdown {
    let dedicated_part = if bin.dedicated_part.as_ref() == Some(&request.part_id) {
        policy.dedicated_part_bonus
    } else {
        0
    };

    let mut zone_affinity = match &request.bucket {
        StockBucket::ProjectQStock(_)
        | StockBucket::Quarantine
        | StockBucket::Blocked
        | StockBucket::CustomerReturns => policy.zone_match_bonus,
        StockBucket::Unrestricted | StockBucket::SalesOrderEStock { .. } => {
            if request.requires_cold_or_dry_box {
                policy.zone_match_bonus
            } else {
                match (request.abc_class, bin.zone) {
                    (AbcClass::A, WarehouseZone::ForwardPick) => policy.zone_match_bonus,
                    (AbcClass::A, WarehouseZone::BulkStorage) => policy.zone_match_bonus / 3,
                    (AbcClass::B, WarehouseZone::ForwardPick) => (policy.zone_match_bonus * 3) / 4,
                    (AbcClass::B, WarehouseZone::BulkStorage) => (policy.zone_match_bonus * 2) / 3,
                    (AbcClass::C, WarehouseZone::BulkStorage) => policy.zone_match_bonus,
                    (AbcClass::C, WarehouseZone::ForwardPick) => policy.zone_match_bonus / 3,
                    (_, WarehouseZone::ColdOrDryBox) => 0,
                    _ => 0,
                }
            }
        }
        StockBucket::InTransit
        | StockBucket::AtSubcontractor { .. }
        | StockBucket::VendorConsignmentKStock { .. } => 0,
    };

    if request.preferred_zone == Some(bin.zone) {
        zone_affinity = zone_affinity.saturating_add(policy.preferred_zone_bonus);
    }

    let abc_affinity = match bin.abc_class.distance(request.abc_class) {
        0 => policy.abc_exact_bonus,
        1 => policy.abc_adjacent_bonus,
        _ => 0,
    };

    let consolidation = if occ.is_empty() {
        policy.empty_bin_bonus
    } else {
        let has_other_part = bin_slots.iter().any(|s| s.key.part_id != request.part_id);
        let has_other_lot = bin_slots
            .iter()
            .any(|s| s.key.part_id == request.part_id && s.key.lot_id != request.lot_id);
        let has_exact_lot = bin_slots
            .iter()
            .any(|s| s.key.part_id == request.part_id && s.key.lot_id == request.lot_id);

        if has_other_part {
            policy.mixed_part_penalty
        } else if has_other_lot {
            policy.mixed_lot_penalty
        } else if has_exact_lot && policy.prefer_same_lot_consolidation {
            policy.same_lot_consolidation_bonus
        } else {
            0
        }
    };

    let hazmat = if request.is_hazmat && bin.hazmat_allowed {
        policy.hazmat_exact_bonus
    } else if !request.is_hazmat && bin.hazmat_allowed {
        policy.hazmat_bin_preservation_penalty
    } else {
        0
    };

    let capacity = score_capacity(bin, occ, request, policy);
    let total = dedicated_part
        .saturating_add(zone_affinity)
        .saturating_add(abc_affinity)
        .saturating_add(consolidation)
        .saturating_add(hazmat)
        .saturating_add(capacity);

    PutawayScoreBreakdown {
        dedicated_part,
        zone_affinity,
        abc_affinity,
        consolidation,
        hazmat,
        capacity,
        total,
    }
}

fn util_bps(post: Decimal, max_cap: Decimal) -> i64 {
    if max_cap <= Decimal::ZERO {
        return 10_000;
    }
    if post <= Decimal::ZERO {
        return 0;
    }
    if post >= max_cap {
        return 10_000;
    }
    let scale = Decimal::from(10_000);
    let ratio = post
        .checked_mul(scale)
        .and_then(|num| num.checked_div(max_cap))
        .or_else(|| post.checked_div(max_cap).and_then(|r| r.checked_mul(scale)));
    match ratio {
        Some(v) => v.trunc().to_i64().unwrap_or(10_000).clamp(0, 10_000),
        None => 10_000,
    }
}

fn score_capacity(
    bin: &BinLocation,
    occ: &BinOccupancy,
    request: &PutawayRequest,
    policy: &PutawayPolicy,
) -> i64 {
    // Compute exact post-putaway utilization ratios in basis points (0..=10000) without panicking.
    let post_weight = occ.used_weight_kg.saturating_add(request.weight_kg);
    let post_vol = occ.used_volume_m3.saturating_add(request.volume_m3);

    let weight_util_bps = util_bps(post_weight, bin.max_weight_kg);
    let vol_util_bps = util_bps(post_vol, bin.max_volume_m3);

    let avg_util_bps = (weight_util_bps + vol_util_bps) / 2;
    let ratio_bps = match policy.capacity_strategy {
        CapacityStrategy::BestFit => avg_util_bps,
        CapacityStrategy::MostHeadroom => 10_000 - avg_util_bps,
    };
    (i128::from(ratio_bps) * i128::from(policy.capacity_weight) / 10_000)
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

fn summarize_rejections(rejected: &[RejectedBin]) -> String {
    if rejected.is_empty() {
        return "no bins configured".to_string();
    }
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for r in rejected {
        let label = match &r.reason {
            RejectionReason::Inactive => "inactive",
            RejectionReason::WrongPlantOrLocation => "wrong_plant_or_location",
            RejectionReason::IncompatibleZone { .. } => "incompatible_zone",
            RejectionReason::HazmatNotAllowed => "hazmat_not_allowed",
            RejectionReason::DedicatedToOtherPart { .. } => "dedicated_to_other_part",
            RejectionReason::ExceedsWeightCapacity { .. } => "exceeds_weight_capacity",
            RejectionReason::ExceedsVolumeCapacity { .. } => "exceeds_volume_capacity",
            RejectionReason::MixedBucketConflict => "mixed_bucket_conflict",
            RejectionReason::WbsIsolationConflict { .. } => "wbs_isolation_conflict",
            RejectionReason::MixedPartCollision { .. } => "mixed_part_collision",
            RejectionReason::MixedLotCollision { .. } => "mixed_lot_collision",
        };
        *counts.entry(label).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}
