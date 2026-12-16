//! SAP S/4HANA MRP extensions: date-effective BOMs (`STPO.DATUV`/`DATUB`), alternative item
//! groups (`ALPGR`/`EWAHR`), phantom blow-through (`SOBSL='50'`/`DUMPS='X'`), quota arrangements
//! (`EQUK`/`EQUP`), source lists (`EORD`), batch shelf-life expiry filtering (`MCHB`/`MCHA.VFDAT`),
//! and unified [`run_sap_mrp_explosion`] built directly on [`crate::run_mrp_v2`].

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{ErpError, ErpResult, PartId, PlantId};
use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::bom::PlantBomEdge;
use crate::engine::run_mrp_v2;
use crate::model::{
    DemandSource, IndependentDemand, MakeOrBuyV2, MrpOutput, MrpPartV2, MrpV2Input,
    PlannedOrderKind, PlanningSegment,
};

// ============================================================================
// 1. Batch Shelf-Life Expiry Filtering (`MCHB` / `MCHA.VFDAT`)
// ============================================================================

/// Shelf-life expiry status of an SAP material batch (`MCHB` / `MCHA.VFDAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchExpiryStatus {
    /// Batch has `vfdat >= as_of` and is eligible for MRP/ATP netting.
    Valid,
    /// Batch has `vfdat < as_of` and MUST be excluded from MRP/ATP nettable supply.
    Expired,
    /// Batch carries no shelf-life expiration date (`VFDAT` empty) and is eligible.
    NoExpiry,
}

/// One SAP batch stock record (`MCHB` joined with `MCHA.VFDAT` and `MCH1.ZZ_*`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchExpiryRecord {
    pub part_id: PartId,
    pub plant: PlantId,
    pub storage_location: String,
    /// Batch number (`CHARG`, e.g. `"B2025-041"`, `"B2026-099"`).
    pub batch_id: String,
    /// Unrestricted batch stock (`MCHB.CLABS`).
    #[serde(with = "rust_decimal::serde::str")]
    pub unrestricted_qty: Decimal,
    /// Quality inspection batch stock (`MCHB.CINSM`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub quality_qty: Decimal,
    /// Blocked batch stock (`MCHB.CSPEM`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub blocked_qty: Decimal,
    /// Shelf-life expiration date (`MCHA.VFDAT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vfdat: Option<NaiveDate>,
    /// Preserved custom heat lot (`MCH1.ZZ_HEAT_LOT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heat_lot: Option<String>,
    /// Preserved mill test certificate URL (`MCHB.ZZ_MILL_CERT_URL`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mill_cert_url: Option<String>,
}

/// Evaluated shelf-life status for one [`BatchExpiryRecord`] as of a given planning date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchExpiryEvaluation {
    pub batch: BatchExpiryRecord,
    pub status: BatchExpiryStatus,
    pub is_expired: bool,
    /// Signed days remaining until `vfdat` (negative when expired).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days_until_expiry: Option<i64>,
    /// Quantity nettable by MRP & ATP (`unrestricted_qty` when valid; strictly `0` when expired).
    #[serde(with = "rust_decimal::serde::str")]
    pub nettable_qty: Decimal,
}

/// Result of [`filter_valid_batches`], segregating valid nettable batches from expired batches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchFilterResult {
    pub as_of: NaiveDate,
    pub valid_batches: Vec<BatchExpiryEvaluation>,
    pub expired_batches: Vec<BatchExpiryEvaluation>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_unrestricted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub nettable_unrestricted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_expired_qty: Decimal,
    /// Nettable unrestricted stock per `(PartId, PlantId)` after excluding expired batches.
    #[serde(skip)]
    pub nettable_by_plant_part: BTreeMap<(PartId, PlantId), Decimal>,
}

/// Returns `true` when `batch` is NOT expired as of `as_of` (`vfdat >= as_of` or `vfdat.is_none()`).
pub fn is_batch_valid_on(batch: &BatchExpiryRecord, as_of: NaiveDate) -> bool {
    is_batch_valid_on_with_mhdrz(batch, as_of, 0)
}

/// Returns `true` when `batch` has at least `min_remaining_days` (`MARA-MHDRZ`) of shelf life
/// remaining on `as_of` (`(vfdat - as_of).num_days() >= min_remaining_days` or `vfdat.is_none()`).
pub fn is_batch_valid_on_with_mhdrz(
    batch: &BatchExpiryRecord,
    as_of: NaiveDate,
    min_remaining_days: u32,
) -> bool {
    batch
        .vfdat
        .is_none_or(|vfdat| (vfdat - as_of).num_days() >= i64::from(min_remaining_days))
}

/// Filters SAP batch records (`MCHB`/`MCHA.VFDAT`) as of `as_of`, strictly excluding any batch
/// where `vfdat < as_of` from MRP & ATP nettable unrestricted supply.
pub fn filter_valid_batches(
    batches: &[BatchExpiryRecord],
    as_of: NaiveDate,
) -> BatchFilterResult {
    filter_valid_batches_with_mhdrz(batches, as_of, 0)
}

/// Filters SAP batch records (`MCHB`/`MCHA.VFDAT`) enforcing `min_remaining_days` (`MARA-MHDRZ`)
/// remaining shelf life on `as_of`.
pub fn filter_valid_batches_with_mhdrz(
    batches: &[BatchExpiryRecord],
    as_of: NaiveDate,
    min_remaining_days: u32,
) -> BatchFilterResult {
    let mut valid_batches = Vec::new();
    let mut expired_batches = Vec::new();
    let mut total_unrestricted = Decimal::ZERO;
    let mut nettable_unrestricted = Decimal::ZERO;
    let mut excluded_expired = Decimal::ZERO;
    let mut nettable_by_plant_part: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();

    for batch in batches {
        let qty = batch.unrestricted_qty.max(Decimal::ZERO);
        total_unrestricted += qty;
        let key = (batch.part_id.clone(), batch.plant.clone());
        nettable_by_plant_part.entry(key.clone()).or_insert(Decimal::ZERO);

        let (status, is_expired, days_until_expiry) = match batch.vfdat {
            Some(vfdat) => {
                let delta = (vfdat - as_of).num_days();
                if delta < i64::from(min_remaining_days) {
                    (BatchExpiryStatus::Expired, true, Some(delta))
                } else {
                    (BatchExpiryStatus::Valid, false, Some(delta))
                }
            }
            None => (BatchExpiryStatus::NoExpiry, false, None),
        };

        if is_expired {
            excluded_expired += qty;
            expired_batches.push(BatchExpiryEvaluation {
                batch: batch.clone(),
                status,
                is_expired: true,
                days_until_expiry,
                nettable_qty: Decimal::ZERO,
            });
        } else {
            nettable_unrestricted += qty;
            *nettable_by_plant_part.entry(key).or_insert(Decimal::ZERO) += qty;
            valid_batches.push(BatchExpiryEvaluation {
                batch: batch.clone(),
                status,
                is_expired: false,
                days_until_expiry,
                nettable_qty: qty,
            });
        }
    }

    BatchFilterResult {
        as_of,
        valid_batches,
        expired_batches,
        total_unrestricted_qty: total_unrestricted,
        nettable_unrestricted_qty: nettable_unrestricted,
        excluded_expired_qty: excluded_expired,
        nettable_by_plant_part,
    }
}

// ============================================================================
// 2. Date-Effective BOM (`STPO.DATUV`/`DATUB`), Phantoms & `ALPGR`/`EWAHR`
// ============================================================================

/// SAP `STPO` BOM edge carrying date effectivity (`DATUV`/`DATUB`), phantom blow-through
/// (`DUMPS='X'`/`SOBSL='50'`), alternative item group (`ALPGR`/`ALPRF`/`EWAHR`/`ALPST`),
/// and change master (`AENNR`) metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateEffectiveBomEdge {
    pub plant: PlantId,
    pub parent: PartId,
    pub child: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_no: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_per: Decimal,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed_qty: bool,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub scrap_rate: Decimal,
    /// Valid-from date (`STPO.DATUV`). Inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    /// Valid-to date (`STPO.DATUB`). Inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    /// Phantom assembly blow-through indicator (`STPO.DUMPS='X'` or `MARC.SOBSL='50'`).
    #[serde(default)]
    pub is_phantom: bool,
    /// Alternative item group key (`STPO.ALPGR`, e.g. `"G1"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_item_group: Option<String>,
    /// Alternative item priority (`STPO.ALPRF`, lower = higher priority).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_priority: Option<u32>,
    /// Alternative item strategy (`STPO.ALPST`, e.g. `"2"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_strategy: Option<String>,
    /// Usage probability percentage (`STPO.EWAHR`, e.g. `70`, `30`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub usage_prob_pct: Option<Decimal>,
    /// Linked Engineering Change Master (`STPO.AENNR`, e.g. `"5000000412"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_number: Option<String>,
}

impl DateEffectiveBomEdge {
    pub fn new(
        plant: impl Into<PlantId>,
        parent: impl Into<PartId>,
        child: impl Into<PartId>,
        qty_per: Decimal,
    ) -> Self {
        Self {
            plant: plant.into(),
            parent: parent.into(),
            child: child.into(),
            item_no: None,
            qty_per,
            fixed_qty: false,
            scrap_rate: Decimal::ZERO,
            valid_from: None,
            valid_to: None,
            is_phantom: false,
            alt_item_group: None,
            alt_priority: None,
            alt_strategy: None,
            usage_prob_pct: None,
            eco_number: None,
        }
    }

    /// Constructs a date-effective co-product / by-product yield edge (`qty_per < 0`, SAP `531`).
    pub fn by_product(
        plant: impl Into<PlantId>,
        parent: impl Into<PartId>,
        child: impl Into<PartId>,
        yield_qty_per: Decimal,
    ) -> Self {
        Self::new(plant, parent, child, -yield_qty_per.abs())
    }

    pub fn is_by_product(&self) -> bool {
        self.qty_per < Decimal::ZERO
    }

    pub fn with_validity(
        mut self,
        valid_from: Option<NaiveDate>,
        valid_to: Option<NaiveDate>,
    ) -> Self {
        self.valid_from = valid_from;
        self.valid_to = valid_to;
        self
    }

    pub fn with_phantom(mut self, is_phantom: bool) -> Self {
        self.is_phantom = is_phantom;
        self
    }

    pub fn with_alt_item_group(
        mut self,
        group: impl Into<String>,
        priority: u32,
        usage_prob_pct: Decimal,
    ) -> Self {
        self.alt_item_group = Some(group.into());
        self.alt_priority = Some(priority);
        self.usage_prob_pct = Some(usage_prob_pct);
        self
    }

    pub fn with_eco_number(mut self, eco: impl Into<String>) -> Self {
        self.eco_number = Some(eco.into());
        self
    }

    /// Returns `true` when `valid_from <= demand_date <= valid_to` (open bounds always pass).
    pub fn is_active_on(&self, demand_date: NaiveDate) -> bool {
        let after_start = self.valid_from.is_none_or(|f| demand_date >= f);
        let before_end = self.valid_to.is_none_or(|t| demand_date <= t);
        after_start && before_end
    }

    pub fn checked_effective_qty_per(&self) -> ErpResult<Decimal> {
        if self.fixed_qty && (self.qty_per <= Decimal::ZERO || !self.scrap_rate.is_zero()) {
            return Err(ErpError::Validation(format!(
                "{} requires a positive batch total with waste included.",
                self.child
            )));
        }
        if self.fixed_qty
            && self
                .alt_item_group
                .as_deref()
                .is_some_and(|g| !g.trim().is_empty())
        {
            return Err(ErpError::Validation(format!(
                "{} needs a required component for a fixed batch quantity.",
                self.child
            )));
        }
        if self.qty_per.is_zero() {
            return Err(ErpError::Validation(format!(
                "BOM edge {} -> {} must have non-zero qty_per, got {}",
                self.parent, self.child, self.qty_per
            )));
        }
        if self.scrap_rate < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "BOM edge {} -> {} must have scrap_rate >= 0, got {}",
                self.parent, self.child, self.scrap_rate
            )));
        }
        if self.qty_per < Decimal::ZERO {
            return Ok(self.qty_per);
        }
        let factor = Decimal::ONE.checked_add(self.scrap_rate).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing scrap factor for BOM edge {} -> {}",
                self.parent, self.child
            ))
        })?;
        self.qty_per.checked_mul(factor).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing effective_qty_per for BOM edge {} -> {}",
                self.parent, self.child
            ))
        })
    }

    /// Converts to a standard [`PlantBomEdge`] for compatibility with core `bomcad-mrp`.
    pub fn to_plant_bom_edge(&self) -> PlantBomEdge {
        PlantBomEdge {
            plant: self.plant.clone(),
            parent: self.parent.clone(),
            child: self.child.clone(),
            qty_per: self.qty_per,
            fixed_qty: self.fixed_qty,
            scrap_rate: self.scrap_rate,
        }
    }
}

/// One member's split inside an SAP `ALPGR` alternative item group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AltItemMemberAllocation {
    pub child: PartId,
    pub priority: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub usage_prob_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub allocated_qty: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_number: Option<String>,
}

/// Reconciled `ALPGR` alternative item group allocation whose member quantities ALWAYS sum
/// to exact `total_required_qty` (never double-counting alternative components).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AltItemGroupAllocation {
    pub plant: PlantId,
    pub parent: PartId,
    pub alt_item_group: String,
    pub demand_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_required_qty: Decimal,
    pub allocations: Vec<AltItemMemberAllocation>,
}

/// One exploded non-phantom component requirement from date-effective BOM explosion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplodedComponentRequirement {
    pub plant: PlantId,
    pub parent: PartId,
    pub child: PartId,
    pub level: u32,
    pub demand_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub required_qty: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_item_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_number: Option<String>,
    /// Phantom assembly chain blown through to reach this leaf component (if any).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via_phantoms: Vec<PartId>,
}

/// Complete output of [`explode_date_effective_bom_with_alpgr`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateEffectiveBomExplosion {
    pub demand_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub parent_qty: Decimal,
    /// Non-phantom component requirements (contains ZERO phantom assemblies).
    pub requirements: Vec<ExplodedComponentRequirement>,
    /// Aggregated non-phantom demand quantity per `(PartId, PlantId)`.
    #[serde(skip)]
    pub totals_by_part_plant: BTreeMap<(PartId, PlantId), Decimal>,
    /// Exact `ALPGR` group splits proving sum == exact requirement.
    pub alt_item_allocations: Vec<AltItemGroupAllocation>,
    /// Phantom assemblies blown through (`0` planned orders generated for these).
    pub blown_through_phantoms: BTreeSet<PartId>,
}

impl DateEffectiveBomExplosion {
    /// Returns total exploded requirement quantity for `part_id` across plants (0 if absent).
    pub fn qty_for_part(&self, part_id: &PartId) -> Decimal {
        self.requirements
            .iter()
            .filter(|r| &r.child == part_id)
            .fold(Decimal::ZERO, |acc, r| acc + r.required_qty)
    }
}

/// Splits `total_qty` across positive `weights` using exact arithmetic and Hamilton
/// largest-remainder rounding when `total_qty` is an integer, guaranteeing
/// `sum(result) == total_qty` with zero rounding drift.
pub(crate) fn split_qty_by_weights(total_qty: Decimal, weights: &[Decimal]) -> ErpResult<Vec<Decimal>> {
    if weights.is_empty() {
        return Ok(Vec::new());
    }
    if total_qty <= Decimal::ZERO {
        return Ok(vec![Decimal::ZERO; weights.len()]);
    }
    for w in weights {
        if *w < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "allocation weight/probability cannot be negative, got {w}"
            )));
        }
    }

    let sum_w: Decimal = weights.iter().copied().sum();
    if sum_w <= Decimal::ZERO {
        let mut out = vec![Decimal::ZERO; weights.len()];
        out[0] = total_qty.normalize();
        return Ok(out);
    }

    let raw: Vec<Decimal> = weights
        .iter()
        .map(|w| {
            total_qty
                .checked_mul(*w)
                .and_then(|num| num.checked_div(sum_w))
                .ok_or_else(|| {
                    ErpError::Validation("numeric overflow computing weighted split".into())
                })
        })
        .collect::<ErpResult<Vec<_>>>()?;

    if total_qty.fract().is_zero() {
        if raw.iter().all(|v| v.fract().is_zero()) {
            return Ok(raw.into_iter().map(|v| v.normalize()).collect());
        }
        let mut floors: Vec<Decimal> = raw.iter().map(|v| v.floor()).collect();
        let floor_sum: Decimal = floors.iter().copied().sum();
        let rem_dec = total_qty - floor_sum;
        let rem_units = rem_dec
            .to_string()
            .parse::<usize>()
            .unwrap_or(0)
            .min(weights.len());

        let mut order: Vec<(usize, Decimal)> = raw
            .iter()
            .enumerate()
            .map(|(i, v)| (i, *v - floors[i]))
            .collect();
        // Descending fractional remainder, tie-breaking by lowest index (highest priority).
        order.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        for (idx, _) in order.into_iter().take(rem_units) {
            floors[idx] += Decimal::ONE;
        }
        return Ok(floors.into_iter().map(|v| v.normalize()).collect());
    }

    // Fractional total quantity: round to 6 dp and reconcile exact residual onto first positive weight.
    let mut shares: Vec<Decimal> = raw
        .into_iter()
        .map(|v| v.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven))
        .collect();
    let allocated: Decimal = shares.iter().copied().sum();
    let residual = total_qty - allocated;
    if !residual.is_zero() {
        if let Some(pos) = weights.iter().position(|w| *w > Decimal::ZERO) {
            shares[pos] += residual;
        }
    }
    Ok(shares.into_iter().map(|v| v.normalize()).collect())
}

/// Explodes a date-effective BOM (`STPO.DATUV`/`DATUB`) on `demand_date` for `parent_qty`:
/// - Selects ONLY edges where `valid_from <= demand_date <= valid_to`.
/// - Blows straight through phantom assemblies (`is_phantom == true`), emitting **0** requirements
///   for the phantom itself.
/// - Splits `ALPGR` alternative item groups strictly by `EWAHR` usage probability summing to
///   exact required quantity (e.g. `70%/30%` on `20 EA` -> `14 + 6 = 20`, never `40`).
pub fn explode_date_effective_bom_with_alpgr(
    edges: &[DateEffectiveBomEdge],
    demand_date: NaiveDate,
    parent_qty: Decimal,
) -> ErpResult<DateEffectiveBomExplosion> {
    if parent_qty <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "BOM explosion parent_qty must be positive, got {parent_qty}"
        )));
    }

    let active_edges: Vec<&DateEffectiveBomEdge> =
        edges.iter().filter(|e| e.is_active_on(demand_date)).collect();

    // Validate all active edges before exploding.
    for e in &active_edges {
        e.checked_effective_qty_per()?;
    }

    let mut children_set: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    let mut parents_set: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    for e in &active_edges {
        parents_set.insert((e.parent.clone(), e.plant.clone()));
        children_set.insert((e.child.clone(), e.plant.clone()));
    }

    let roots: Vec<(PartId, PlantId)> = parents_set
        .difference(&children_set)
        .cloned()
        .collect();

    if roots.is_empty() && !active_edges.is_empty() {
        return Err(ErpError::Validation(
            "BOM cycle detected: no root parent found among active edges".into(),
        ));
    }

    let phantom_overrides = BTreeSet::new();
    let mut requirements = Vec::new();
    let mut alt_item_allocations = Vec::new();
    let mut blown_through_phantoms = BTreeSet::new();

    for (root_part, root_plant) in roots {
        let mut path = BTreeSet::new();
        path.insert((root_part.clone(), root_plant.clone()));
        explode_recursive(
            &active_edges,
            &phantom_overrides,
            &root_part,
            &root_plant,
            demand_date,
            parent_qty,
            1,
            true,
            &mut Vec::new(),
            &mut path,
            &mut BTreeSet::new(),
            &mut requirements,
            &mut alt_item_allocations,
            &mut blown_through_phantoms,
        )?;
    }

    let mut totals_by_part_plant: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    for r in &requirements {
        *totals_by_part_plant
            .entry((r.child.clone(), r.plant.clone()))
            .or_insert(Decimal::ZERO) += r.required_qty;
    }

    Ok(DateEffectiveBomExplosion {
        demand_date,
        parent_qty,
        requirements,
        totals_by_part_plant,
        alt_item_allocations,
        blown_through_phantoms,
    })
}

/// Single-parent date-effective BOM explosion helper (blowing through phantoms and splitting
/// `ALPGR` groups). When `recurse_non_phantoms == false`, stops after one non-phantom level so
/// time-phased MRP can net intermediate subassemblies against their own inventory first.
#[allow(clippy::too_many_arguments)]
pub fn explode_date_effective_bom_for_parent(
    edges: &[DateEffectiveBomEdge],
    phantom_parts: &BTreeSet<(PartId, PlantId)>,
    parent: &PartId,
    plant: &PlantId,
    demand_date: NaiveDate,
    parent_qty: Decimal,
    recurse_non_phantoms: bool,
) -> ErpResult<DateEffectiveBomExplosion> {
    if parent_qty <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "BOM explosion parent_qty must be positive, got {parent_qty}"
        )));
    }

    let active_edges: Vec<&DateEffectiveBomEdge> =
        edges.iter().filter(|e| e.is_active_on(demand_date)).collect();
    for e in &active_edges {
        e.checked_effective_qty_per()?;
    }

    let mut requirements = Vec::new();
    let mut alt_item_allocations = Vec::new();
    let mut blown_through_phantoms = BTreeSet::new();
    let mut path = BTreeSet::new();
    path.insert((parent.clone(), plant.clone()));

    explode_recursive(
        &active_edges,
        phantom_parts,
        parent,
        plant,
        demand_date,
        parent_qty,
        1,
        recurse_non_phantoms,
        &mut Vec::new(),
        &mut path,
        &mut BTreeSet::new(),
        &mut requirements,
        &mut alt_item_allocations,
        &mut blown_through_phantoms,
    )?;

    let mut totals_by_part_plant: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    for r in &requirements {
        *totals_by_part_plant
            .entry((r.child.clone(), r.plant.clone()))
            .or_insert(Decimal::ZERO) += r.required_qty;
    }

    Ok(DateEffectiveBomExplosion {
        demand_date,
        parent_qty,
        requirements,
        totals_by_part_plant,
        alt_item_allocations,
        blown_through_phantoms,
    })
}

#[allow(clippy::too_many_arguments)]
fn explode_recursive(
    active_edges: &[&DateEffectiveBomEdge],
    phantom_parts: &BTreeSet<(PartId, PlantId)>,
    parent: &PartId,
    plant: &PlantId,
    demand_date: NaiveDate,
    parent_qty: Decimal,
    level: u32,
    recurse_non_phantoms: bool,
    via_phantoms: &mut Vec<PartId>,
    path: &mut BTreeSet<(PartId, PlantId)>,
    fixed_lines: &mut BTreeSet<usize>,
    requirements: &mut Vec<ExplodedComponentRequirement>,
    alt_item_allocations: &mut Vec<AltItemGroupAllocation>,
    blown_through_phantoms: &mut BTreeSet<PartId>,
) -> ErpResult<()> {
    let outgoing: Vec<&DateEffectiveBomEdge> = active_edges
        .iter()
        .copied()
        .enumerate()
        .filter(|(index, e)| {
            &e.parent == parent && &e.plant == plant && (!e.fixed_qty || fixed_lines.insert(*index))
        })
        .map(|(_, e)| e)
        .collect();

    if outgoing.is_empty() {
        return Ok(());
    }

    let mut regular_edges: Vec<&DateEffectiveBomEdge> = Vec::new();
    let mut grouped_edges: BTreeMap<String, Vec<&DateEffectiveBomEdge>> = BTreeMap::new();

    for e in outgoing {
        if let Some(group) = e
            .alt_item_group
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
        {
            grouped_edges.entry(group.to_string()).or_default().push(e);
        } else {
            regular_edges.push(e);
        }
    }

    // 1. Standard non-ALPGR edges (including phantom blow-through).
    for e in regular_edges {
        let eff_per = e.checked_effective_qty_per()?;
        let count = if e.fixed_qty { Decimal::ONE } else { parent_qty };
        let child_qty = count.checked_mul(eff_per).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow exploding BOM edge {} -> {}",
                e.parent, e.child
            ))
        })?;
        let child_key = (e.child.clone(), e.plant.clone());
        if path.contains(&child_key) {
            return Err(ErpError::Validation(format!(
                "BOM cycle detected involving '{}@{}'",
                e.child, e.plant
            )));
        }
        let is_phantom = e.is_phantom || phantom_parts.contains(&child_key);
        if is_phantom {
            blown_through_phantoms.insert(e.child.clone());
            path.insert(child_key.clone());
            via_phantoms.push(e.child.clone());
            explode_recursive(
                active_edges,
                phantom_parts,
                &e.child,
                &e.plant,
                demand_date,
                child_qty,
                level,
                recurse_non_phantoms,
                via_phantoms,
                path,
                fixed_lines,
                requirements,
                alt_item_allocations,
                blown_through_phantoms,
            )?;
            via_phantoms.pop();
            path.remove(&child_key);
        } else {
            requirements.push(ExplodedComponentRequirement {
                plant: e.plant.clone(),
                parent: e.parent.clone(),
                child: e.child.clone(),
                level,
                demand_date,
                required_qty: child_qty.normalize(),
                alt_item_group: None,
                eco_number: e.eco_number.clone(),
                via_phantoms: via_phantoms.clone(),
            });
            if recurse_non_phantoms {
                path.insert(child_key.clone());
                let mut empty_phantoms = Vec::new();
                explode_recursive(
                    active_edges,
                    phantom_parts,
                    &e.child,
                    &e.plant,
                    demand_date,
                    child_qty,
                    level + 1,
                    true,
                    &mut empty_phantoms,
                    path,
                    fixed_lines,
                    requirements,
                    alt_item_allocations,
                    blown_through_phantoms,
                )?;
                path.remove(&child_key);
            }
        }
    }

    // 2. ALPGR alternative item groups split strictly by EWAHR usage probability.
    for (group_id, mut members) in grouped_edges {
        members.sort_by(|a, b| {
            a.alt_priority
                .unwrap_or(u32::MAX)
                .cmp(&b.alt_priority.unwrap_or(u32::MAX))
                .then_with(|| a.item_no.cmp(&b.item_no))
                .then_with(|| a.child.cmp(&b.child))
        });

        let eff_per_list: Vec<Decimal> = members
            .iter()
            .map(|m| m.checked_effective_qty_per())
            .collect::<ErpResult<Vec<_>>>()?;
        let weights: Vec<Decimal> = members
            .iter()
            .map(|m| m.usage_prob_pct.unwrap_or(Decimal::ZERO))
            .collect();

        let all_same_qty_per = eff_per_list.windows(2).all(|w| w[0] == w[1]);
        let (group_total, member_qtys) = if all_same_qty_per {
            let group_target = parent_qty.checked_mul(eff_per_list[0]).ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow exploding ALPGR '{group_id}' on '{}'",
                    parent
                ))
            })?;
            let split = split_qty_by_weights(group_target, &weights)?;
            (group_target.normalize(), split)
        } else {
            let parent_shares = split_qty_by_weights(parent_qty, &weights)?;
            let mut qtys = Vec::with_capacity(members.len());
            let mut total = Decimal::ZERO;
            for (share, eff) in parent_shares.into_iter().zip(eff_per_list.iter()) {
                let q = share.checked_mul(*eff).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow exploding ALPGR '{group_id}' member on '{}'",
                        parent
                    ))
                })?;
                total += q;
                qtys.push(q.normalize());
            }
            (total.normalize(), qtys)
        };

        let mut member_allocs = Vec::with_capacity(members.len());
        for (edge, allocated_qty) in members.iter().zip(member_qtys.into_iter()) {
            member_allocs.push(AltItemMemberAllocation {
                child: edge.child.clone(),
                priority: edge.alt_priority.unwrap_or(1),
                usage_prob_pct: edge.usage_prob_pct.unwrap_or(Decimal::ZERO),
                allocated_qty,
                eco_number: edge.eco_number.clone(),
            });

            if allocated_qty <= Decimal::ZERO {
                continue;
            }

            let child_key = (edge.child.clone(), edge.plant.clone());
            if path.contains(&child_key) {
                return Err(ErpError::Validation(format!(
                    "BOM cycle detected involving '{}@{}'",
                    edge.child, edge.plant
                )));
            }
            let is_phantom = edge.is_phantom || phantom_parts.contains(&child_key);
            if is_phantom {
                blown_through_phantoms.insert(edge.child.clone());
                path.insert(child_key.clone());
                via_phantoms.push(edge.child.clone());
                explode_recursive(
                    active_edges,
                    phantom_parts,
                    &edge.child,
                    &edge.plant,
                    demand_date,
                    allocated_qty,
                    level,
                    recurse_non_phantoms,
                    via_phantoms,
                    path,
                    fixed_lines,
                    requirements,
                    alt_item_allocations,
                    blown_through_phantoms,
                )?;
                via_phantoms.pop();
                path.remove(&child_key);
            } else {
                requirements.push(ExplodedComponentRequirement {
                    plant: edge.plant.clone(),
                    parent: edge.parent.clone(),
                    child: edge.child.clone(),
                    level,
                    demand_date,
                    required_qty: allocated_qty,
                    alt_item_group: Some(group_id.clone()),
                    eco_number: edge.eco_number.clone(),
                    via_phantoms: via_phantoms.clone(),
                });
                if recurse_non_phantoms {
                    path.insert(child_key.clone());
                    let mut empty_phantoms = Vec::new();
                    explode_recursive(
                        active_edges,
                        phantom_parts,
                        &edge.child,
                        &edge.plant,
                        demand_date,
                        allocated_qty,
                        level + 1,
                        true,
                        &mut empty_phantoms,
                        path,
                        fixed_lines,
                        requirements,
                        alt_item_allocations,
                        blown_through_phantoms,
                    )?;
                    path.remove(&child_key);
                }
            }
        }

        alt_item_allocations.push(AltItemGroupAllocation {
            plant: plant.clone(),
            parent: parent.clone(),
            alt_item_group: group_id,
            demand_date,
            total_required_qty: group_total,
            allocations: member_allocs,
        });
    }

    Ok(())
}

// ============================================================================
// 3. Quota Arrangements (`EQUK`/`EQUP`) & Source Lists (`EORD`)
// ============================================================================

/// SAP `EORD` Source List entry controlling fixed (`FESKZ='X'`) and blocked (`NOTKZ='X'`) vendors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceListEntry {
    pub part_id: PartId,
    pub plant: PlantId,
    pub vendor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    /// Fixed source indicator (`EORD.FESKZ == 'X'`).
    #[serde(default)]
    pub is_fixed: bool,
    /// Blocked source indicator (`EORD.NOTKZ == 'X'`). Strictly prohibits sourcing to this vendor.
    #[serde(default)]
    pub is_blocked: bool,
    /// MRP relevance (`EORD.AUTET`: `"1"` or `"2"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp_relevant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_reason: Option<String>,
}

impl SourceListEntry {
    pub fn is_effective_on(&self, date: NaiveDate) -> bool {
        let after_start = self.valid_from.is_none_or(|f| date >= f);
        let before_end = self.valid_to.is_none_or(|t| date <= t);
        after_start && before_end
    }
}

/// One vendor allocation line in SAP `EQUP` (Quota Arrangement Item).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaArrangementItem {
    /// Quota item position (`EQUP.QUPOS`, e.g. `1`, `2`).
    pub item_no: u32,
    pub vendor_id: String,
    /// Quota percentage / weight (`EQUP.QUOTE`, e.g. `60`, `40`).
    #[serde(with = "rust_decimal::serde::str")]
    pub quota_pct: Decimal,
    /// Historical quota-allocated quantity (`EQUP.MENGE`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub quota_allocated_qty: Decimal,
    /// Quota base quantity (`EQUP.MNGBA`).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub quota_base_qty: Decimal,
}

/// SAP `EQUK` + `EQUP` Quota Arrangement header & items for a `(part_id, plant)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaArrangement {
    pub quota_number: String,
    pub part_id: PartId,
    pub plant: PlantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    pub items: Vec<QuotaArrangementItem>,
}

impl QuotaArrangement {
    pub fn is_effective_on(&self, date: NaiveDate) -> bool {
        let after_start = self.valid_from.is_none_or(|f| date >= f);
        let before_end = self.valid_to.is_none_or(|t| date <= t);
        after_start && before_end
    }
}

/// Rule explaining how a vendor allocation was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcingDecisionReason {
    /// Split across active non-blocked vendors via `EQUK`/`EQUP` quota percentages.
    QuotaSplit,
    /// Routed 100% to `EORD.FESKZ='X'` fixed active source.
    FixedSourceList,
    /// Routed to sole remaining active non-blocked `EORD` source.
    ActiveSourceList,
}

/// One vendor's allocated net requirement quantity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorQuotaAllocation {
    pub vendor_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub allocated_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub effective_share_pct: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_number: Option<String>,
    pub reason: SourcingDecisionReason,
}

/// Result of [`allocate_by_quota_and_source_list`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaAllocationResult {
    #[serde(with = "rust_decimal::serde::str")]
    pub total_requested_qty: Decimal,
    pub allocations: Vec<VendorQuotaAllocation>,
    /// Vendors excluded because `EORD.NOTKZ='X'` blocked them.
    pub blocked_vendors: Vec<String>,
    /// Fixed vendor applied (`EORD.FESKZ='X'`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_vendor_applied: Option<String>,
}

/// Allocates a net purchase requirement across SAP `EQUK`/`EQUP` quota arrangements and `EORD`
/// source lists:
/// 1. Strictly excludes EVERY vendor with `EORD.NOTKZ='X'` (`is_blocked == true`).
/// 2. Respects an active non-blocked fixed source (`EORD.FESKZ='X'`, `is_fixed == true`).
/// 3. Splits `net_req` cleanly across active quota vendors by `EQUP.QUOTE` (e.g. `60%/40%` on
///    `20 EA` -> `12` / `8`), renormalizing if any quota vendor is blocked by `EORD`.
pub fn allocate_by_quota_and_source_list(
    net_req: Decimal,
    quotas: &[QuotaArrangement],
    source_list: &[SourceListEntry],
) -> ErpResult<QuotaAllocationResult> {
    allocate_by_quota_and_source_list_on(net_req, quotas, source_list, None)
}

/// Date-aware variant of [`allocate_by_quota_and_source_list`] filtering `EQUK` and `EORD`
/// entries by `as_of` when provided.
pub fn allocate_by_quota_and_source_list_on(
    net_req: Decimal,
    quotas: &[QuotaArrangement],
    source_list: &[SourceListEntry],
    as_of: Option<NaiveDate>,
) -> ErpResult<QuotaAllocationResult> {
    if net_req < Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "quota allocation net_req cannot be negative, got {net_req}"
        )));
    }

    let effective_eord: Vec<&SourceListEntry> = source_list
        .iter()
        .filter(|e| as_of.is_none_or(|d| e.is_effective_on(d)))
        .collect();

    let blocked_set: BTreeSet<String> = effective_eord
        .iter()
        .filter(|e| e.is_blocked)
        .map(|e| e.vendor_id.clone())
        .collect();
    let blocked_vendors: Vec<String> = blocked_set.iter().cloned().collect();

    if net_req.is_zero() {
        return Ok(QuotaAllocationResult {
            total_requested_qty: Decimal::ZERO,
            allocations: Vec::new(),
            blocked_vendors,
            fixed_vendor_applied: None,
        });
    }

    // Check active non-blocked fixed vendor (EORD.FESKZ='X' && !NOTKZ='X').
    let mut fixed_candidates: Vec<&SourceListEntry> = effective_eord
        .iter()
        .copied()
        .filter(|e| e.is_fixed && !blocked_set.contains(&e.vendor_id))
        .collect();
    fixed_candidates.sort_by(|a, b| {
        a.valid_from
            .cmp(&b.valid_from)
            .then_with(|| a.vendor_id.cmp(&b.vendor_id))
    });

    if let Some(fixed) = fixed_candidates.first() {
        return Ok(QuotaAllocationResult {
            total_requested_qty: net_req.normalize(),
            allocations: vec![VendorQuotaAllocation {
                vendor_id: fixed.vendor_id.clone(),
                allocated_qty: net_req.normalize(),
                effective_share_pct: Decimal::from(100),
                quota_number: None,
                reason: SourcingDecisionReason::FixedSourceList,
            }],
            blocked_vendors,
            fixed_vendor_applied: Some(fixed.vendor_id.clone()),
        });
    }

    // Active Quota Arrangement (EQUK/EQUP), strictly filtering out EORD-blocked vendors.
    let active_quota = quotas
        .iter()
        .find(|q| as_of.is_none_or(|d| q.is_effective_on(d)));

    if let Some(quota) = active_quota {
        let mut eligible: Vec<&QuotaArrangementItem> = quota
            .items
            .iter()
            .filter(|i| i.quota_pct > Decimal::ZERO && !blocked_set.contains(&i.vendor_id))
            .collect();
        eligible.sort_by(|a, b| {
            a.item_no
                .cmp(&b.item_no)
                .then_with(|| a.vendor_id.cmp(&b.vendor_id))
        });

        if !eligible.is_empty() {
            let weights: Vec<Decimal> = eligible.iter().map(|i| i.quota_pct).collect();
            let weight_sum: Decimal = weights.iter().copied().sum();
            let split_qtys = split_qty_by_weights(net_req, &weights)?;
            let allocations = eligible
                .into_iter()
                .zip(split_qtys)
                .filter(|(_, qty)| *qty > Decimal::ZERO)
                .map(|(item, qty)| {
                    let eff_pct = (item.quota_pct * Decimal::from(100))
                        .checked_div(weight_sum)
                        .unwrap_or(Decimal::ZERO)
                        .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
                    VendorQuotaAllocation {
                        vendor_id: item.vendor_id.clone(),
                        allocated_qty: qty,
                        effective_share_pct: eff_pct,
                        quota_number: Some(quota.quota_number.clone()),
                        reason: SourcingDecisionReason::QuotaSplit,
                    }
                })
                .collect();

            return Ok(QuotaAllocationResult {
                total_requested_qty: net_req.normalize(),
                allocations,
                blocked_vendors,
                fixed_vendor_applied: None,
            });
        }
    }

    // Fallback to first active non-blocked source list entry if any exists.
    let mut active_sources: Vec<&SourceListEntry> = effective_eord
        .into_iter()
        .filter(|e| !blocked_set.contains(&e.vendor_id))
        .collect();
    active_sources.sort_by(|a, b| a.vendor_id.cmp(&b.vendor_id));

    if let Some(first) = active_sources.first() {
        return Ok(QuotaAllocationResult {
            total_requested_qty: net_req.normalize(),
            allocations: vec![VendorQuotaAllocation {
                vendor_id: first.vendor_id.clone(),
                allocated_qty: net_req.normalize(),
                effective_share_pct: Decimal::from(100),
                quota_number: None,
                reason: SourcingDecisionReason::ActiveSourceList,
            }],
            blocked_vendors,
            fixed_vendor_applied: None,
        });
    }

    if !blocked_vendors.is_empty() {
        return Err(ErpError::Validation(format!(
            "all candidate vendors are blocked by EORD.NOTKZ='X': {}",
            blocked_vendors.join(", ")
        )));
    }

    Ok(QuotaAllocationResult {
        total_requested_qty: net_req.normalize(),
        allocations: Vec::new(),
        blocked_vendors,
        fixed_vendor_applied: None,
    })
}

// ============================================================================
// 4. Unified SAP MRP Explosion (`run_sap_mrp_explosion`)
// ============================================================================

/// Sourcing allocation for Buy planned orders of a `(PartId, PlantId)` after MRP netting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartPlantSourcingPlan {
    pub part_id: PartId,
    pub plant: PlantId,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_buy_qty: Decimal,
    pub result: QuotaAllocationResult,
}

/// Complete input for [`run_sap_mrp_explosion`], extending [`MrpV2Input`] with SAP
/// date-effective BOMs (`STPO`), batch shelf-life records (`MCHB`/`MCHA.VFDAT`),
/// quota arrangements (`EQUK`/`EQUP`), and source lists (`EORD`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapMrpExplosionInput {
    pub base_input: MrpV2Input,
    #[serde(default)]
    pub date_effective_bom: Vec<DateEffectiveBomEdge>,
    #[serde(default)]
    pub batch_records: Vec<BatchExpiryRecord>,
    #[serde(default)]
    pub quota_arrangements: Vec<QuotaArrangement>,
    #[serde(default)]
    pub source_list: Vec<SourceListEntry>,
}

/// Complete output of [`run_sap_mrp_explosion`] combining core [`MrpOutput`] (`run_mrp_v2`) with
/// batch expiry audit, date-effective BOM explosions, `ALPGR` splits, blown-through phantoms,
/// and `EQUK`/`EQUP` + `EORD` vendor sourcing allocations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapMrpExplosionOutput {
    pub mrp_output: MrpOutput,
    pub batch_filter: BatchFilterResult,
    pub bom_explosions: Vec<DateEffectiveBomExplosion>,
    pub alt_item_allocations: Vec<AltItemGroupAllocation>,
    pub blown_through_phantoms: BTreeSet<PartId>,
    pub sourcing_plans: Vec<PartPlantSourcingPlan>,
    pub blocked_sourcing_errors: Vec<String>,
}

/// Runs end-to-end SAP-extended time-phased MRP combining:
/// 1. `MCHB`/`MCHA.VFDAT` batch shelf-life filtering (strictly excluding `vfdat < planning_date`).
/// 2. Level-by-level [`run_mrp_v2`] execution with date-effective `STPO.DATUV`/`DATUB` BOM
///    explosion per planned-order due date, phantom blow-through (`0` phantom planned orders),
///    and `ALPGR`/`EWAHR` alternative item splitting.
/// 3. `EORD` (`NOTKZ='X'` / `FESKZ='X'`) + `EQUK`/`EQUP` quota sourcing allocation for every
///    Buy planned order.
pub fn run_sap_mrp_explosion(input: &SapMrpExplosionInput) -> ErpResult<SapMrpExplosionOutput> {
    let planning_date = input.base_input.planning_date;

    // 1. Apply batch shelf-life expiry filter to batch-managed (PartId, PlantId) stock pools.
    let batch_filter = filter_valid_batches(&input.batch_records, planning_date);
    let mut working = input.base_input.clone();
    for ((part_id, plant_id), nettable_qty) in &batch_filter.nettable_by_plant_part {
        working
            .plant_initial_stock
            .insert((part_id.clone(), plant_id.clone()), *nettable_qty);
        // Remove legacy part-only fallback entry for batch-managed parts so expired batches
        // can never sneak back in through `initial_stock`.
        working.initial_stock.remove(part_id);
    }

    // Track phantom parts declared via MARC.SOBSL='50' (`MrpPartV2.is_phantom`).
    let phantom_parts: BTreeSet<(PartId, PlantId)> = working
        .parts
        .iter()
        .filter(|p| p.is_phantom)
        .map(|p| (p.part_id.clone(), p.plant.clone()))
        .collect();

    // Identify parent (part, plant) keys governed by date_effective_bom so static edges don't
    // double-explode them.
    let governed_parents: BTreeSet<(PartId, PlantId)> = input
        .date_effective_bom
        .iter()
        .map(|e| (e.parent.clone(), e.plant.clone()))
        .collect();
    if !governed_parents.is_empty() {
        working
            .plant_bom_edges
            .retain(|e| !governed_parents.contains(&(e.parent.clone(), e.plant.clone())));
        working
            .bom_edges
            .retain(|e| !governed_parents.iter().any(|(p, _)| p == &e.parent));
    }

    // Ensure every non-phantom child in date_effective_bom has a part master entry in `working`.
    let mut registered_parts: BTreeSet<(PartId, PlantId)> = working
        .parts
        .iter()
        .map(|p| (p.part_id.clone(), p.plant.clone()))
        .collect();
    for e in &input.date_effective_bom {
        let key = (e.child.clone(), e.plant.clone());
        if !e.is_phantom && !phantom_parts.contains(&key) && registered_parts.insert(key) {
            working.parts.push(MrpPartV2::new(
                e.child.clone(),
                e.plant.clone(),
                MakeOrBuyV2::Buy,
                0,
                Decimal::ZERO,
            ));
        }
    }

    // 2. Iteratively run `run_mrp_v2` and explode date-effective BOMs level-by-level until
    //    no new planned orders with outgoing date-effective BOM edges remain.
    let mut exploded_order_ids: BTreeSet<String> = BTreeSet::new();
    let mut bom_explosions: Vec<DateEffectiveBomExplosion> = Vec::new();
    let mut alt_item_allocations: Vec<AltItemGroupAllocation> = Vec::new();
    let mut blown_through_phantoms: BTreeSet<PartId> = BTreeSet::new();

    const MAX_BOM_DEPTH: usize = 32;
    let mut final_output = run_mrp_v2(&working)?;

    for _depth in 0..MAX_BOM_DEPTH {
        let mut injected_any = false;
        let mut new_demands: Vec<(IndependentDemand, Option<PlanningSegment>)> = Vec::new();

        for order in &final_output.planned_orders {
            if exploded_order_ids.contains(&order.id) {
                continue;
            }
            let parent_key = (order.part_id.clone(), order.plant.clone());
            if !governed_parents.contains(&parent_key) {
                continue;
            }
            exploded_order_ids.insert(order.id.clone());

            let explosion = explode_date_effective_bom_for_parent(
                &input.date_effective_bom,
                &phantom_parts,
                &order.part_id,
                &order.plant,
                order.due_date,
                order.qty,
                false,
            )?;

            blown_through_phantoms.extend(explosion.blown_through_phantoms.iter().cloned());
            alt_item_allocations.extend(explosion.alt_item_allocations.iter().cloned());

            let parent_seg = final_output.order_segments.get(&order.id).cloned();

            for (idx, req) in explosion.requirements.iter().enumerate() {
                if req.required_qty <= Decimal::ZERO {
                    continue;
                }
                let dep_id = format!("SAP-DEP:{}:{}:{idx}", order.id, req.child);
                new_demands.push((
                    IndependentDemand {
                        id: dep_id,
                        part_id: req.child.clone(),
                        plant: req.plant.clone(),
                        source: DemandSource::SalesOrder,
                        due_date: order.start_date,
                        qty: req.required_qty,
                    },
                    parent_seg.clone(),
                ));
                injected_any = true;
            }

            bom_explosions.push(explosion);
        }

        if !injected_any {
            break;
        }

        for (dem, seg_opt) in new_demands {
            if let Some(seg) = seg_opt {
                if !seg.is_unrestricted() {
                    working.demand_segments.insert(dem.id.clone(), seg);
                }
            }
            working.independent_demands.push(dem);
        }

        final_output = run_mrp_v2(&working)?;
    }

    // 3. Allocate Buy planned orders across EQUK/EQUP quotas and EORD source lists.
    let mut buy_totals: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    for po in &final_output.planned_orders {
        if matches!(po.kind, PlannedOrderKind::Buy) {
            *buy_totals
                .entry((po.part_id.clone(), po.plant.clone()))
                .or_insert(Decimal::ZERO) += po.qty;
        }
    }

    let mut sourcing_plans = Vec::new();
    let mut blocked_sourcing_errors = Vec::new();

    for ((part_id, plant), total_buy_qty) in buy_totals {
        let part_quotas: Vec<QuotaArrangement> = input
            .quota_arrangements
            .iter()
            .filter(|q| q.part_id == part_id && q.plant == plant)
            .cloned()
            .collect();
        let part_eord: Vec<SourceListEntry> = input
            .source_list
            .iter()
            .filter(|e| e.part_id == part_id && e.plant == plant)
            .cloned()
            .collect();

        if part_quotas.is_empty() && part_eord.is_empty() {
            continue;
        }

        match allocate_by_quota_and_source_list_on(
            total_buy_qty,
            &part_quotas,
            &part_eord,
            Some(planning_date),
        ) {
            Ok(result) => {
                sourcing_plans.push(PartPlantSourcingPlan {
                    part_id,
                    plant,
                    total_buy_qty,
                    result,
                });
            }
            Err(err) => {
                blocked_sourcing_errors.push(format!("{}@{}: {err}", part_id, plant));
            }
        }
    }

    Ok(SapMrpExplosionOutput {
        mrp_output: final_output,
        batch_filter,
        bom_explosions,
        alt_item_allocations,
        blown_through_phantoms,
        sourcing_plans,
        blocked_sourcing_errors,
    })
}
