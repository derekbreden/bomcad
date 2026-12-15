//! Automated 3D CAD + Live ERP ECO Blast-Radius Analyzer.
//!
//! Combines real geometric comparison ([`bomcad_compare::compare`]) over before/after 3D
//! [`bomcad_scene::Scene`]s with exact BOM diffs and live ERP scans across [`StockLedger`],
//! open [`PurchaseOrder`]s, and in-flight [`WorkOrder`]s to produce exact fixed-point `Decimal`
//! financial impacts and executable disposition actions.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_compare::{Change, Options as CompareOptions, SolidChange};
use bomcad_erp_core::{
    Actor, Authorizer, Currency, ErpError, ErpResult, LotId, PartId, Permission, PlantId, Qty,
    Revision, SerialNo, StorageLocation, Unit, WbsId,
};
use bomcad_ledger::{StockBucket, StockKey, StockLedger, StockPosition};
use bomcad_ops::{WorkOrder, WorkOrderId, WorkOrderStatus};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_scene::Scene;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::eco::{Eco, EcoId, EcoReason};
use crate::revisions::{Interchangeability, RevisionBomLine, RevisionRegistry};

/// Canonical disposition rationale prefix when a subtractive CNC ECO adds solid material.
pub const SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON: &str =
    "SUBTRACTIVE_REWORK_IMPOSSIBLE: Rev adds solid material";

/// Default added-volume tolerance (mm³) above which subtractive rework is physically impossible.
pub const DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3: f64 = 0.1;

/// Physical manufacturing process governing whether in-flight WIP can be reworked in place
/// when an ECO adds vs removes solid geometry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManufacturingProcessKind {
    /// CNC milling/turning/grinding: material can only be removed, never welded/grown back on.
    /// Any ECO with `added_mm3 > tolerance` on already-machined units MUST scrap those units.
    SubtractiveCnc,
    /// 3D printing / additive manufacturing: already-printed parts cannot be re-grown in place.
    AdditivePrint,
    /// Mechanical/electronic assembly (default for backwards compatibility).
    #[default]
    Assembly,
}

/// Per-operation WIP split for an in-flight work order during an ECO cutover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderOpSplit {
    /// Optional routing operation sequence where the changed geometry is created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affected_op_seq: Option<u32>,
    /// Units already past (or at) the affected operation (already machined/irreversible).
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_past_affected_op: Decimal,
    /// Units still in untouched raw blank / unstarted state (zero-cost cutover to new rev).
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_raw_unstarted: Decimal,
}

/// Evaluated per-operation WIP split breakdown attached to an [`AffectedWorkOrder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderWipSplitResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affected_op_seq: Option<u32>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_past_affected_op: Decimal,
    pub past_op_disposition: WipDisposition,
    #[serde(with = "rust_decimal::serde::str")]
    pub past_op_scrap_writeoff: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub past_op_rework_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_raw_unstarted: Decimal,
    /// Untouched raw blanks cut over at zero cost (`StockDisposition::UseAsIs`).
    pub raw_unstarted_disposition: StockDisposition,
    #[serde(with = "rust_decimal::serde::str")]
    pub replacement_bar_stock_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub replacement_bar_stock_cost: Decimal,
    pub past_op_rationale: String,
    pub raw_unstarted_rationale: String,
}

/// Auto-generated Customer Change Order quote delta quantifying scrap, replacement bar stock,
/// rework, CNC reprogramming/setup fees, and per-unit BOM delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerChangeOrderDelta {
    pub eco_id: EcoId,
    pub part_id: PartId,
    pub from_rev: Revision,
    pub to_rev: Revision,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrapped_wip_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrapped_wip_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub replacement_material_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub replacement_material_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub rework_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub reprogramming_and_setup_fee: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ongoing_unit_cost_delta: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cutover_unstarted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal_cost_delta: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub markup_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_quote_delta: Decimal,
    pub summary: String,
}

// ============================================================================
// 1. 3D Geometric Comparison Delta (Real `bomcad_compare`)
// ============================================================================

/// Structured summary of real 3D geometric changes measured by [`bomcad_compare::compare`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeometryDelta {
    /// True when any solid changed shape, moved, was added, or was removed beyond re-meshing.
    pub shape_changed: bool,
    pub same_count: usize,
    pub remeshed_count: usize,
    pub moved_count: usize,
    pub changed_count: usize,
    pub added_count: usize,
    pub removed_count: usize,
    pub changed_solids: Vec<String>,
    pub moved_solids: Vec<String>,
    pub added_solids: Vec<String>,
    pub removed_solids: Vec<String>,
    pub remeshed_solids: Vec<String>,
    /// Total boolean volume added across closed changed/added solids, mm³ (`None` if open/too large).
    pub added_mm3: Option<f64>,
    /// Total boolean volume removed across closed changed/removed solids, mm³.
    pub removed_mm3: Option<f64>,
    pub precision_mm3: f64,
    /// Farthest surface deviation on shape-changed solids, mm (from `Summary.moved_mm`).
    pub surface_moved_mm: f64,
    /// Maximum displacement across BOTH shape-changed surfaces AND rigidly relocated solids, mm.
    pub moved_mm: f64,
    pub mesh_mm: f64,
    pub size_before: Option<[f64; 3]>,
    pub size_after: Option<[f64; 3]>,
    /// Human-readable comparison summary generated by `bomcad_compare`.
    pub summary_text: String,
    /// Per-solid measurement breakdown from `bomcad_compare`.
    pub solids: Vec<SolidChange>,
    pub computed_solids: usize,
    pub compare_ms: f64,
}

/// Runs real [`bomcad_compare::compare`] on two 3D [`Scene`]s and returns a [`GeometryDelta`].
pub fn compare_geometry(
    before: &Scene,
    after: &Scene,
    options: &CompareOptions,
) -> ErpResult<GeometryDelta> {
    let comparison = bomcad_compare::compare(before, after, options)
        .map_err(|e| ErpError::Validation(format!("3D geometry comparison failed: {e}")))?;
    Ok(geometry_delta_from_comparison(comparison))
}

/// Runs [`bomcad_compare::compare_scenes_with_fallback_options`] on two 3D [`Scene`]s so renamed
/// single-solid/assembly customer revisions (e.g. `Bracket_RevA` vs `Bracket_RevB`) match by
/// closest geometric signature rather than falsely reporting 100% deleted + 100% added.
pub fn compare_geometry_with_fallback(
    before: &Scene,
    after: &Scene,
    options: &CompareOptions,
) -> ErpResult<GeometryDelta> {
    let comparison = bomcad_compare::compare_scenes_with_fallback_options(before, after, options)
        .map_err(|e| ErpError::Validation(format!("3D geometry comparison failed: {e}")))?;
    Ok(geometry_delta_from_comparison(comparison))
}

fn geometry_delta_from_comparison(comparison: bomcad_compare::Comparison) -> GeometryDelta {
    let s = &comparison.summary;
    let max_solid_moved_mm = s
        .solids
        .iter()
        .filter_map(|solid| solid.moved_mm)
        .fold(s.moved_mm, f64::max);

    GeometryDelta {
        shape_changed: s.shape_changed,
        same_count: s.same,
        remeshed_count: s.remeshed,
        moved_count: s.moved,
        changed_count: s.changed,
        added_count: s.added,
        removed_count: s.removed,
        changed_solids: s.names(Change::Changed),
        moved_solids: s.names(Change::Moved),
        added_solids: s.names(Change::Added),
        removed_solids: s.names(Change::Removed),
        remeshed_solids: s.names(Change::Remeshed),
        added_mm3: s.added_mm3,
        removed_mm3: s.removed_mm3,
        precision_mm3: s.precision_mm3,
        surface_moved_mm: s.moved_mm,
        moved_mm: max_solid_moved_mm,
        mesh_mm: s.mesh_mm,
        size_before: s.size_before,
        size_after: s.size_after,
        summary_text: s.words.clone(),
        solids: s.solids.clone(),
        computed_solids: comparison.computed,
        compare_ms: comparison.ms,
    }
}

// ============================================================================
// 2. Exact BOM Line Diff & Cost Delta
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BomDiffKind {
    Added,
    Removed,
    QtyChanged,
    Substituted,
    CostOrRevChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomLineDiff {
    pub kind: BomDiffKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_no: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_designator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_part_id: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_part_id: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_rev: Option<Revision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_rev: Option<Revision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_qty: Option<Qty>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_qty: Option<Qty>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub old_unit_cost: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub new_unit_cost: Option<Decimal>,
    /// Signed extended cost delta (`after_extended - before_extended`).
    #[serde(with = "rust_decimal::serde::str")]
    pub extended_cost_delta: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomDiffSummary {
    pub diffs: Vec<BomLineDiff>,
    pub added_count: usize,
    pub removed_count: usize,
    pub qty_changed_count: usize,
    pub substituted_count: usize,
    pub cost_or_rev_changed_count: usize,
    pub unchanged_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub before_bom_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub after_bom_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub bom_cost_delta: Decimal,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    active_after_parts: BTreeSet<PartId>,
}

impl BomDiffSummary {
    pub fn has_changes(&self) -> bool {
        !self.diffs.is_empty()
    }

    /// Component part IDs completely removed or substituted out of the BOM (excluding any part
    /// still present on another line of `after_bom`).
    pub fn removed_or_replaced_parts(&self) -> BTreeSet<PartId> {
        self.diffs
            .iter()
            .filter(|d| matches!(d.kind, BomDiffKind::Removed | BomDiffKind::Substituted))
            .filter_map(|d| d.old_part_id.clone())
            .filter(|p| !self.active_after_parts.contains(p))
            .collect()
    }
}

fn qtys_equivalent(a: Qty, b: Qty) -> bool {
    if a.unit == b.unit {
        return a.value == b.value;
    }
    match b.convert_to(a.unit) {
        Ok(conv) => a.value == conv.value,
        Err(_) => false,
    }
}

/// Computes an exact line-by-line BOM diff detecting `Added`, `Removed`, `QtyChanged`,
/// `Substituted`, and `CostOrRevChanged` lines plus exact extended cost delta.
pub fn compute_bom_diff(
    before: &[RevisionBomLine],
    after: &[RevisionBomLine],
) -> BomDiffSummary {
    let before_bom_cost: Decimal = before
        .iter()
        .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());
    let after_bom_cost: Decimal = after
        .iter()
        .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());

    let mut matched_before = vec![false; before.len()];
    let mut matched_after = vec![false; after.len()];
    let mut diffs = Vec::new();
    let mut unchanged_count = 0usize;

    // Pass 1: exact (line_no, component_part_id) match.
    for (bi, b) in before.iter().enumerate() {
        if let Some((ai, a)) = after.iter().enumerate().find(|(ai, a)| {
            !matched_after[*ai]
                && a.line_no == b.line_no
                && a.component_part_id == b.component_part_id
        }) {
            matched_before[bi] = true;
            matched_after[ai] = true;
            record_same_part_diff(b, a, &mut diffs, &mut unchanged_count);
        }
    }

    // Pass 2: same component_part_id on a renumbered line.
    for (bi, b) in before.iter().enumerate() {
        if matched_before[bi] {
            continue;
        }
        if let Some((ai, a)) = after
            .iter()
            .enumerate()
            .find(|(ai, a)| !matched_after[*ai] && a.component_part_id == b.component_part_id)
        {
            matched_before[bi] = true;
            matched_after[ai] = true;
            record_same_part_diff(b, a, &mut diffs, &mut unchanged_count);
        }
    }

    // Pass 3a: Substitutions — unmatched before/after sharing a non-empty reference_designator
    // (takes priority over line_no so inserting a new line at an existing line_no never mis-pairs
    // an unrelated component ahead of the true designator match).
    for (bi, b) in before.iter().enumerate() {
        if matched_before[bi] {
            continue;
        }
        let Some(b_desig) = b
            .reference_designator
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        else {
            continue;
        };
        let candidate = after.iter().enumerate().find(|(ai, a)| {
            !matched_after[*ai]
                && a.reference_designator
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|ad| ad == b_desig)
        });
        if let Some((ai, a)) = candidate {
            matched_before[bi] = true;
            matched_after[ai] = true;
            diffs.push(BomLineDiff {
                kind: BomDiffKind::Substituted,
                line_no: Some(a.line_no),
                reference_designator: a
                    .reference_designator
                    .clone()
                    .or_else(|| b.reference_designator.clone()),
                old_part_id: Some(b.component_part_id.clone()),
                new_part_id: Some(a.component_part_id.clone()),
                old_rev: b.component_rev.clone(),
                new_rev: a.component_rev.clone(),
                old_qty: Some(b.qty),
                new_qty: Some(a.qty),
                old_unit_cost: Some(b.unit_cost),
                new_unit_cost: Some(a.unit_cost),
                extended_cost_delta: a.extended_cost() - b.extended_cost(),
            });
        }
    }

    // Pass 3b: Substitutions — remaining unmatched before/after sharing line_no.
    for (bi, b) in before.iter().enumerate() {
        if matched_before[bi] {
            continue;
        }
        let candidate = after
            .iter()
            .enumerate()
            .find(|(ai, a)| !matched_after[*ai] && b.line_no == a.line_no);
        if let Some((ai, a)) = candidate {
            matched_before[bi] = true;
            matched_after[ai] = true;
            diffs.push(BomLineDiff {
                kind: BomDiffKind::Substituted,
                line_no: Some(a.line_no),
                reference_designator: a
                    .reference_designator
                    .clone()
                    .or_else(|| b.reference_designator.clone()),
                old_part_id: Some(b.component_part_id.clone()),
                new_part_id: Some(a.component_part_id.clone()),
                old_rev: b.component_rev.clone(),
                new_rev: a.component_rev.clone(),
                old_qty: Some(b.qty),
                new_qty: Some(a.qty),
                old_unit_cost: Some(b.unit_cost),
                new_unit_cost: Some(a.unit_cost),
                extended_cost_delta: a.extended_cost() - b.extended_cost(),
            });
        }
    }

    // Pass 4: Pure removals.
    for (bi, b) in before.iter().enumerate() {
        if matched_before[bi] {
            continue;
        }
        diffs.push(BomLineDiff {
            kind: BomDiffKind::Removed,
            line_no: Some(b.line_no),
            reference_designator: b.reference_designator.clone(),
            old_part_id: Some(b.component_part_id.clone()),
            new_part_id: None,
            old_rev: b.component_rev.clone(),
            new_rev: None,
            old_qty: Some(b.qty),
            new_qty: None,
            old_unit_cost: Some(b.unit_cost),
            new_unit_cost: None,
            extended_cost_delta: -b.extended_cost(),
        });
    }

    // Pass 5: Pure additions.
    for (ai, a) in after.iter().enumerate() {
        if matched_after[ai] {
            continue;
        }
        diffs.push(BomLineDiff {
            kind: BomDiffKind::Added,
            line_no: Some(a.line_no),
            reference_designator: a.reference_designator.clone(),
            old_part_id: None,
            new_part_id: Some(a.component_part_id.clone()),
            old_rev: None,
            new_rev: a.component_rev.clone(),
            old_qty: None,
            new_qty: Some(a.qty),
            old_unit_cost: None,
            new_unit_cost: Some(a.unit_cost),
            extended_cost_delta: a.extended_cost(),
        });
    }

    diffs.sort_by_key(|d| (d.line_no.unwrap_or(u32::MAX), d.kind));

    let added_count = diffs.iter().filter(|d| d.kind == BomDiffKind::Added).count();
    let removed_count = diffs
        .iter()
        .filter(|d| d.kind == BomDiffKind::Removed)
        .count();
    let qty_changed_count = diffs
        .iter()
        .filter(|d| d.kind == BomDiffKind::QtyChanged)
        .count();
    let substituted_count = diffs
        .iter()
        .filter(|d| d.kind == BomDiffKind::Substituted)
        .count();
    let cost_or_rev_changed_count = diffs
        .iter()
        .filter(|d| d.kind == BomDiffKind::CostOrRevChanged)
        .count();

    let active_after_parts: BTreeSet<PartId> =
        after.iter().map(|l| l.component_part_id.clone()).collect();

    BomDiffSummary {
        diffs,
        added_count,
        removed_count,
        qty_changed_count,
        substituted_count,
        cost_or_rev_changed_count,
        unchanged_count,
        before_bom_cost,
        after_bom_cost,
        bom_cost_delta: after_bom_cost - before_bom_cost,
        active_after_parts,
    }
}

fn record_same_part_diff(
    b: &RevisionBomLine,
    a: &RevisionBomLine,
    diffs: &mut Vec<BomLineDiff>,
    unchanged_count: &mut usize,
) {
    let qty_same = qtys_equivalent(b.qty, a.qty);
    let rev_same = b.component_rev == a.component_rev;
    let ext_delta = a.extended_cost() - b.extended_cost();
    let cost_same = ext_delta.is_zero() && (b.qty.unit != a.qty.unit || b.unit_cost == a.unit_cost);

    if qty_same && rev_same && cost_same {
        *unchanged_count += 1;
        return;
    }

    let kind = if !qty_same {
        BomDiffKind::QtyChanged
    } else {
        BomDiffKind::CostOrRevChanged
    };

    diffs.push(BomLineDiff {
        kind,
        line_no: Some(a.line_no),
        reference_designator: a
            .reference_designator
            .clone()
            .or_else(|| b.reference_designator.clone()),
        old_part_id: Some(b.component_part_id.clone()),
        new_part_id: Some(a.component_part_id.clone()),
        old_rev: b.component_rev.clone(),
        new_rev: a.component_rev.clone(),
        old_qty: Some(b.qty),
        new_qty: Some(a.qty),
        old_unit_cost: Some(b.unit_cost),
        new_unit_cost: Some(a.unit_cost),
        extended_cost_delta: ext_delta,
    });
}

// ============================================================================
// 3. Dispositions & Affected ERP Entities
// ============================================================================

/// Explains why an ERP record was swept into the ECO blast radius.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactSource {
    /// Directly holds, orders, or manufactures the ECO's primary changed part.
    PrimaryPart,
    /// Parent assembly work order that reserves/consumes the ECO's changed part.
    ConsumesChangedPart,
    /// Stock or PO line for a BOM component removed or substituted out by this ECO.
    RemovedBomComponent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StockDisposition {
    UseAsIs,
    Rework,
    Scrap,
    PhaseInAfterDepletion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoDisposition {
    Keep,
    AmendRevision,
    Cancel,
    ReduceQty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WipDisposition {
    ContinueOldRev,
    ReworkInPlace,
    ScrapWip,
}

/// One affected warehouse stock lot/bucket enumerated from live [`StockLedger`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectedStockItem {
    pub stock_key: StockKey,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    pub impact_source: ImpactSource,
    #[serde(with = "rust_decimal::serde::str")]
    pub on_hand_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub reserved_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub inventory_value: Decimal,
    pub currency: Currency,
    pub recommended_disposition: StockDisposition,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_writeoff: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub rework_cost: Decimal,
    pub rationale: String,
}

fn default_fx_rate_one() -> Decimal {
    Decimal::ONE
}

fn default_currency_usd() -> Currency {
    Currency::USD
}

/// One affected open Purchase Order line enumerated from live [`PurchaseOrder`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectedPoLine {
    pub po_id: String,
    pub line_no: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub vendor_id: bomcad_erp_core::VendorId,
    pub po_status: PoStatus,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    pub impact_source: ImpactSource,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub received_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub po_currency: Currency,
    /// FX rate converting 1 unit of `po_currency` into `functional_currency`.
    #[serde(default = "default_fx_rate_one", with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    /// Open unreceived commitment expressed in `exposure_currency` (the ECO currency).
    #[serde(with = "rust_decimal::serde::str")]
    pub open_exposure: Decimal,
    /// Signed incremental spend in `exposure_currency` if amended to the new revision.
    #[serde(with = "rust_decimal::serde::str")]
    pub amendment_cost_delta: Decimal,
    /// Amended PO line unit price in `po_currency` when `recommended_disposition == AmendRevision`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub amended_unit_price: Option<Decimal>,
    /// Currency in which `open_exposure` and `amendment_cost_delta` are denominated (`eco.currency`).
    #[serde(default = "default_currency_usd")]
    pub exposure_currency: Currency,
    /// Purchase order's functional currency (target currency of `fx_rate_to_functional`).
    pub functional_currency: Currency,
    pub recommended_disposition: PoDisposition,
    pub rationale: String,
}

/// One affected in-flight shop-floor [`WorkOrder`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AffectedWorkOrder {
    pub work_order_id: WorkOrderId,
    pub plant: PlantId,
    pub part_id: PartId,
    pub current_revision: Revision,
    pub status: WorkOrderStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    pub impact_source: ImpactSource,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_balance: Decimal,
    pub currency: Currency,
    pub recommended_disposition: WipDisposition,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_writeoff: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub rework_cost: Decimal,
    pub rationale: String,
    #[serde(default)]
    pub process_kind: ManufacturingProcessKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry_added_mm3: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry_removed_mm3: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wip_split: Option<WorkOrderWipSplitResult>,
}

/// Exact fixed-point financial summary of executing an ECO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinancialImpact {
    pub currency: Currency,
    /// Total book value written off from `StockDisposition::Scrap` + `WipDisposition::ScrapWip`.
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_writeoff: Decimal,
    /// Total rework spend from `StockDisposition::Rework` + `WipDisposition::ReworkInPlace`.
    #[serde(with = "rust_decimal::serde::str")]
    pub rework_cost: Decimal,
    /// Total open PO commitment value across lines needing amendment, reduction, or cancellation.
    #[serde(with = "rust_decimal::serde::str")]
    pub po_exposure: Decimal,
    /// Signed incremental PO spend from amending open PO lines to the new unit cost.
    #[serde(with = "rust_decimal::serde::str")]
    pub po_amendment_cost_delta: Decimal,
    /// Ongoing per-unit standard cost delta (`after_unit_cost - before_unit_cost`).
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost_delta: Decimal,
    /// Exact one-time cash/write-off ECO transition cost:
    /// `scrap_writeoff + rework_cost + po_amendment_cost_delta.max(0)`.
    #[serde(with = "rust_decimal::serde::str")]
    pub total_transition_cost: Decimal,
    /// Gross balance-sheet + open-commitment exposure:
    /// `scrap_writeoff + rework_cost + po_exposure`.
    #[serde(with = "rust_decimal::serde::str")]
    pub total_financial_exposure: Decimal,
}

/// Executable downstream action returned by [`crate::EcmEngine::implement_eco`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action_kind", rename_all = "snake_case")]
pub enum DispositionAction {
    ScrapStock {
        stock_key: StockKey,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
        unit: Unit,
        #[serde(with = "rust_decimal::serde::str")]
        writeoff_value: Decimal,
        reason: String,
    },
    ReworkStock {
        stock_key: StockKey,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
        unit: Unit,
        #[serde(with = "rust_decimal::serde::str")]
        estimated_rework_cost: Decimal,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        adapter_kit: Option<PartId>,
        reason: String,
    },
    PhaseInStock {
        stock_key: StockKey,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
        unit: Unit,
        disposition: StockDisposition,
        reason: String,
    },
    AmendPoLine {
        po_id: String,
        line_no: u32,
        part_id: PartId,
        new_revision: Revision,
        #[serde(with = "rust_decimal::serde::str")]
        open_qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        new_unit_price: Decimal,
        #[serde(default = "default_currency_usd")]
        currency: Currency,
        reason: String,
    },
    ReducePoLine {
        po_id: String,
        line_no: u32,
        part_id: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        new_ordered_qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        reduced_qty: Decimal,
        reason: String,
    },
    CancelPoLine {
        po_id: String,
        line_no: u32,
        part_id: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        cancelled_qty: Decimal,
        reason: String,
    },
    KeepPoLine {
        po_id: String,
        line_no: u32,
        part_id: PartId,
        reason: String,
    },
    ScrapWorkOrderWip {
        work_order_id: WorkOrderId,
        part_id: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        wip_writeoff_value: Decimal,
        reason: String,
    },
    ReworkWorkOrderInPlace {
        work_order_id: WorkOrderId,
        part_id: PartId,
        target_revision: Revision,
        #[serde(with = "rust_decimal::serde::str")]
        estimated_rework_cost: Decimal,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        adapter_kit: Option<PartId>,
        reason: String,
    },
    ContinueWorkOrderOldRev {
        work_order_id: WorkOrderId,
        part_id: PartId,
        current_revision: Revision,
        reason: String,
    },
}

/// Complete 3D geometry + BOM + ERP blast-radius assessment for an [`Eco`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlastRadiusReport {
    pub part_id: PartId,
    pub from_rev: Revision,
    pub to_rev: Revision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default)]
    pub process_kind: ManufacturingProcessKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<GeometryDelta>,
    pub bom_diff: BomDiffSummary,
    pub affected_stock: Vec<AffectedStockItem>,
    pub affected_po_lines: Vec<AffectedPoLine>,
    pub affected_work_orders: Vec<AffectedWorkOrder>,
    pub financial_impact: FinancialImpact,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_change_order_delta: Option<CustomerChangeOrderDelta>,
}

impl BlastRadiusReport {
    pub fn affected_q_stock_count(&self) -> usize {
        self.affected_stock
            .iter()
            .filter(|s| s.bucket.is_project_q())
            .count()
    }

    pub fn affected_unrestricted_stock_count(&self) -> usize {
        self.affected_stock
            .iter()
            .filter(|s| matches!(s.bucket, StockBucket::Unrestricted))
            .count()
    }

    pub fn affected_po_line_count(&self) -> usize {
        self.affected_po_lines.len()
    }

    pub fn affected_work_order_count(&self) -> usize {
        self.affected_work_orders.len()
    }

    /// Returns the distinct set of plants touched by any stock, PO, or work-order record in this report.
    pub fn affected_plants(&self) -> BTreeSet<PlantId> {
        let mut plants = BTreeSet::new();
        for item in &self.affected_stock {
            plants.insert(item.plant.clone());
        }
        for po in &self.affected_po_lines {
            if let Some(plant) = &po.plant {
                plants.insert(plant.clone());
            }
        }
        for wo in &self.affected_work_orders {
            plants.insert(wo.plant.clone());
        }
        plants
    }

    /// Identifies impacted open work orders requiring a `Stop-Work Hold` and NC/CAM programs
    /// requiring an `NC Stale` flag on subtractive CNC revision changes.
    pub fn identify_stop_work_and_stale_nc(
        &self,
        eco: &Eco,
        nc_programs: &[NcProgramRef],
    ) -> SubtractiveEcoShopFloorImpact {
        identify_subtractive_stop_work_and_stale_nc(eco, self, nc_programs)
    }

    /// Translates every enumerated stock, PO, and WIP item into concrete executable actions.
    pub fn build_disposition_actions(
        &self,
        to_rev: &Revision,
        after_unit_cost: Decimal,
        interchangeability: &Interchangeability,
    ) -> Vec<DispositionAction> {
        let adapter_kit = match interchangeability {
            Interchangeability::AdapterRequired(kit) => Some(kit.clone()),
            _ => None,
        };
        let mut actions = Vec::with_capacity(
            self.affected_stock.len()
                + self.affected_po_lines.len()
                + self.affected_work_orders.len(),
        );

        for item in &self.affected_stock {
            match item.recommended_disposition {
                StockDisposition::Scrap => actions.push(DispositionAction::ScrapStock {
                    stock_key: item.stock_key.clone(),
                    qty: item.on_hand_qty,
                    unit: item.unit,
                    writeoff_value: item.scrap_writeoff,
                    reason: item.rationale.clone(),
                }),
                StockDisposition::Rework => actions.push(DispositionAction::ReworkStock {
                    stock_key: item.stock_key.clone(),
                    qty: item.on_hand_qty,
                    unit: item.unit,
                    estimated_rework_cost: item.rework_cost,
                    adapter_kit: adapter_kit.clone(),
                    reason: item.rationale.clone(),
                }),
                disp @ (StockDisposition::UseAsIs | StockDisposition::PhaseInAfterDepletion) => {
                    actions.push(DispositionAction::PhaseInStock {
                        stock_key: item.stock_key.clone(),
                        qty: item.on_hand_qty,
                        unit: item.unit,
                        disposition: disp,
                        reason: item.rationale.clone(),
                    });
                }
            }
        }

        let eco_currency = self.financial_impact.currency;
        for po in &self.affected_po_lines {
            match po.recommended_disposition {
                PoDisposition::AmendRevision => {
                    let new_unit_price = if let Some(price) = po.amended_unit_price {
                        price
                    } else if po.open_qty > Decimal::ZERO {
                        let delta_per_po_unit_eco = po.amendment_cost_delta / po.open_qty;
                        let delta_po_ccy = if po.po_currency == eco_currency {
                            delta_per_po_unit_eco
                        } else if po.fx_rate_to_functional > Decimal::ZERO
                            && po.functional_currency == eco_currency
                        {
                            delta_per_po_unit_eco / po.fx_rate_to_functional
                        } else {
                            delta_per_po_unit_eco
                        };
                        round_ccy(
                            (po.unit_price + delta_po_ccy).max(Decimal::ZERO),
                            po.po_currency,
                        )
                    } else if po.po_currency == eco_currency {
                        round_ccy(after_unit_cost, po.po_currency)
                    } else if po.fx_rate_to_functional > Decimal::ZERO
                        && po.functional_currency == eco_currency
                    {
                        round_ccy(after_unit_cost / po.fx_rate_to_functional, po.po_currency)
                    } else {
                        round_ccy(after_unit_cost, po.po_currency)
                    };
                    actions.push(DispositionAction::AmendPoLine {
                        po_id: po.po_id.clone(),
                        line_no: po.line_no,
                        part_id: po.part_id.clone(),
                        new_revision: to_rev.clone(),
                        open_qty: po.open_qty,
                        new_unit_price,
                        currency: po.po_currency,
                        reason: po.rationale.clone(),
                    });
                }
                PoDisposition::ReduceQty => actions.push(DispositionAction::ReducePoLine {
                    po_id: po.po_id.clone(),
                    line_no: po.line_no,
                    part_id: po.part_id.clone(),
                    new_ordered_qty: po.received_qty,
                    reduced_qty: po.open_qty,
                    reason: po.rationale.clone(),
                }),
                PoDisposition::Cancel => actions.push(DispositionAction::CancelPoLine {
                    po_id: po.po_id.clone(),
                    line_no: po.line_no,
                    part_id: po.part_id.clone(),
                    cancelled_qty: po.open_qty,
                    reason: po.rationale.clone(),
                }),
                PoDisposition::Keep => actions.push(DispositionAction::KeepPoLine {
                    po_id: po.po_id.clone(),
                    line_no: po.line_no,
                    part_id: po.part_id.clone(),
                    reason: po.rationale.clone(),
                }),
            }
        }

        for wo in &self.affected_work_orders {
            match wo.recommended_disposition {
                WipDisposition::ScrapWip => actions.push(DispositionAction::ScrapWorkOrderWip {
                    work_order_id: wo.work_order_id.clone(),
                    part_id: wo.part_id.clone(),
                    wip_writeoff_value: wo.scrap_writeoff,
                    reason: wo.rationale.clone(),
                }),
                WipDisposition::ReworkInPlace => {
                    let target_revision = match wo.impact_source {
                        ImpactSource::ConsumesChangedPart => wo.current_revision.clone(),
                        ImpactSource::PrimaryPart | ImpactSource::RemovedBomComponent => {
                            to_rev.clone()
                        }
                    };
                    actions.push(DispositionAction::ReworkWorkOrderInPlace {
                        work_order_id: wo.work_order_id.clone(),
                        part_id: wo.part_id.clone(),
                        target_revision,
                        estimated_rework_cost: wo.rework_cost,
                        adapter_kit: adapter_kit.clone(),
                        reason: wo.rationale.clone(),
                    });
                }
                WipDisposition::ContinueOldRev => {
                    actions.push(DispositionAction::ContinueWorkOrderOldRev {
                        work_order_id: wo.work_order_id.clone(),
                        part_id: wo.part_id.clone(),
                        current_revision: wo.current_revision.clone(),
                        reason: wo.rationale.clone(),
                    });
                }
            }
        }

        actions
    }
}

/// Optional tuning flags for [`compute_blast_radius`].
#[derive(Debug, Clone)]
pub struct BlastRadiusOptions {
    pub compare_options: CompareOptions,
    /// When true, also sweep `Unrestricted` stock and non-WBS PO lines of removed/substituted
    /// BOM components (by default, removed components are swept only for project-dedicated Q-Stock
    /// and WBS-pegged PO lines matching `eco.wbs_id`, preventing false alarms on shared fasteners).
    pub include_unrestricted_removed_components: bool,
    /// When true, open unreceived PO lines for the changed part recommend `Cancel` instead of
    /// `AmendRevision` (e.g. when re-sourcing to a new supplier for the new revision).
    pub cancel_open_pos_for_resourcing: bool,
    /// When true, scan ERP records across all plants in `eco.company` rather than restricting to
    /// `eco.plant`. Defaults to `false` (plant-scoped). Through [`crate::EcmEngine`], callers must
    /// be authorized for every affected plant.
    pub include_all_company_plants: bool,
    /// Explicit base unit of measure for `eco.part_id` used to validate and convert PO line and
    /// work-order reservation quantities. When `None`, inferred from scoped stock/WO records or
    /// defaulted to [`Unit::Ea`].
    pub part_base_unit: Option<Unit>,
    /// Optional revision registry used to determine whether an in-flight work order's revision
    /// precedes or equals `eco.from_rev` in the supersession chain. When `None`, only work orders
    /// at `wo.revision == eco.from_rev` are matched as `PrimaryPart`.
    pub revision_registry: Option<RevisionRegistry>,
    /// Manufacturing process kind governing rework feasibility on 3D geometry additions/removals.
    /// Defaults to [`ManufacturingProcessKind::Assembly`] for backwards compatibility.
    pub process_kind: ManufacturingProcessKind,
    /// Added-volume tolerance (mm³) for [`ManufacturingProcessKind::SubtractiveCnc`].
    /// Defaults to [`DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3`] (0.1 mm³).
    pub subtractive_added_tolerance_mm3: Option<f64>,
    /// Optional routing operation sequence where the changed geometry is produced; used to infer
    /// `qty_past_affected_op` vs `qty_raw_unstarted` from [`WorkOrder::confirmations`] when no
    /// explicit entry exists in [`Self::wip_op_splits`].
    pub affected_op_seq: Option<u32>,
    /// Explicit per-work-order WIP split between units already past the affected operation and
    /// untouched raw blanks at Op 10.
    pub wip_op_splits: BTreeMap<WorkOrderId, WorkOrderOpSplit>,
    /// Optional replacement bar-stock unit cost (in ECO currency) used when scrapping machined
    /// subtractive WIP to quantify replacement material procurement and Customer Change Order Delta.
    pub replacement_bar_stock_unit_cost: Option<Decimal>,
    /// Optional CAM reprogramming & fixture setup fee (in ECO currency) for Customer Change Order Delta.
    pub change_order_setup_reprogram_fee: Option<Decimal>,
    /// Optional markup percentage (e.g. `25` = 25%) applied to subtotal delta in Customer Change Order Delta.
    pub change_order_markup_pct: Option<Decimal>,
    /// When true (default), uses [`compare_geometry_with_fallback`] so renamed customer revision
    /// STEPs (`Bracket_RevA` vs `Bracket_RevB`) match by geometric signature instead of 100% delete+add.
    pub use_name_fallback_compare: bool,
}

impl Default for BlastRadiusOptions {
    fn default() -> Self {
        Self {
            compare_options: CompareOptions::default(),
            include_unrestricted_removed_components: false,
            cancel_open_pos_for_resourcing: false,
            include_all_company_plants: false,
            part_base_unit: None,
            revision_registry: None,
            process_kind: ManufacturingProcessKind::Assembly,
            subtractive_added_tolerance_mm3: None,
            affected_op_seq: None,
            wip_op_splits: BTreeMap::new(),
            replacement_bar_stock_unit_cost: None,
            change_order_setup_reprogram_fee: None,
            change_order_markup_pct: None,
            use_name_fallback_compare: true,
        }
    }
}

/// Live 3D CAD + ERP inputs supplied to the blast-radius analyzer.
pub struct BlastRadiusInput<'a> {
    pub before_scene: Option<&'a Scene>,
    pub after_scene: Option<&'a Scene>,
    pub stock_ledger: &'a StockLedger,
    pub purchase_orders: &'a [PurchaseOrder],
    pub work_orders: &'a [WorkOrder],
    pub options: BlastRadiusOptions,
}

impl<'a> BlastRadiusInput<'a> {
    pub fn with_scenes(
        before_scene: &'a Scene,
        after_scene: &'a Scene,
        stock_ledger: &'a StockLedger,
        purchase_orders: &'a [PurchaseOrder],
        work_orders: &'a [WorkOrder],
    ) -> Self {
        Self {
            before_scene: Some(before_scene),
            after_scene: Some(after_scene),
            stock_ledger,
            purchase_orders,
            work_orders,
            options: BlastRadiusOptions::default(),
        }
    }

    pub fn without_scenes(
        stock_ledger: &'a StockLedger,
        purchase_orders: &'a [PurchaseOrder],
        work_orders: &'a [WorkOrder],
    ) -> Self {
        Self {
            before_scene: None,
            after_scene: None,
            stock_ledger,
            purchase_orders,
            work_orders,
            options: BlastRadiusOptions::default(),
        }
    }
}

fn round_ccy(amount: Decimal, currency: Currency) -> Decimal {
    amount.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
}

fn infer_part_base_unit(eco: &Eco, input: &BlastRadiusInput<'_>) -> Unit {
    if let Some(unit) = input.options.part_base_unit {
        return unit;
    }
    let include_all = input.options.include_all_company_plants;
    if let Some(pos) = input.stock_ledger.positions().find(|p| {
        p.key.company == eco.company
            && (include_all || p.key.plant == eco.plant)
            && p.key.part_id == eco.part_id
    }) {
        return pos.base_unit;
    }
    for wo in input.work_orders {
        if wo.company != eco.company || (!include_all && wo.plant != eco.plant) {
            continue;
        }
        if wo.part_id == eco.part_id {
            return wo.planned_qty.unit;
        }
        if let Some(res) = wo.reservations.iter().find(|r| r.part_id == eco.part_id) {
            return res.required_qty.unit;
        }
    }
    Unit::Ea
}

fn is_wo_revision_affected(
    part_id: &PartId,
    wo_rev: &Revision,
    eco_from_rev: &Revision,
    registry: Option<&RevisionRegistry>,
) -> bool {
    if wo_rev == eco_from_rev {
        return true;
    }
    let Some(reg) = registry else {
        return false;
    };
    let mut visited: BTreeSet<(PartId, Revision)> = BTreeSet::new();
    let mut cur_part = part_id.clone();
    let mut cur_rev = wo_rev.clone();
    while visited.insert((cur_part.clone(), cur_rev.clone())) {
        let Some(node) = reg.get(&cur_part, &cur_rev) else {
            return false;
        };
        let Some(next_rev) = &node.superseded_by else {
            return false;
        };
        let next_part = node
            .superseded_by_part
            .clone()
            .unwrap_or_else(|| node.part_id.clone());
        if &next_part == part_id && next_rev == eco_from_rev {
            return true;
        }
        cur_part = next_part;
        cur_rev = next_rev.clone();
    }
    false
}

/// Executes the full 3D CAD + BOM + Live ERP blast-radius analysis for `eco`.
pub fn compute_blast_radius(
    eco: &Eco,
    input: &BlastRadiusInput<'_>,
) -> ErpResult<BlastRadiusReport> {
    compute_blast_radius_inner(eco, input, None)
}

pub(crate) fn compute_blast_radius_authorized(
    eco: &Eco,
    input: &BlastRadiusInput<'_>,
    actor: &Actor,
    permission: Permission,
) -> ErpResult<BlastRadiusReport> {
    compute_blast_radius_inner(eco, input, Some((actor, permission)))
}

fn compute_blast_radius_inner(
    eco: &Eco,
    input: &BlastRadiusInput<'_>,
    actor_auth: Option<(&Actor, Permission)>,
) -> ErpResult<BlastRadiusReport> {
    // 1. Real 3D geometric comparison (when both before and after scenes are provided).
    let geometry = match (input.before_scene, input.after_scene) {
        (Some(before), Some(after)) => Some(if input.options.use_name_fallback_compare {
            compare_geometry_with_fallback(before, after, &input.options.compare_options)?
        } else {
            compare_geometry(before, after, &input.options.compare_options)?
        }),
        (None, None) => None,
        _ => {
            return Err(ErpError::Validation(
                "Comparing the models needs both the model before the change and the model after it"
                    .into(),
            ));
        }
    };

    let shape_changed = geometry.as_ref().is_some_and(|g| g.shape_changed);
    let include_all_plants = input.options.include_all_company_plants;
    let part_base_unit = infer_part_base_unit(eco, input);

    // 2. Exact BOM diff & unit cost delta.
    let bom_diff = compute_bom_diff(&eco.before_bom, &eco.after_bom);
    let bom_changed = bom_diff.has_changes();
    let unit_cost_delta = round_ccy(eco.after_unit_cost - eco.before_unit_cost, eco.currency);
    let removed_components = bom_diff.removed_or_replaced_parts();

    // 3. Scan live StockLedger positions (ProjectQStock, Unrestricted, Quarantine, InTransit, Blocked).
    let mut affected_stock = Vec::new();
    for pos in input.stock_ledger.non_zero_positions() {
        if pos.key.company != eco.company
            || (!include_all_plants && pos.key.plant != eco.plant)
            || pos.on_hand <= Decimal::ZERO
        {
            continue;
        }
        let impact_source = if pos.key.part_id == eco.part_id {
            Some(ImpactSource::PrimaryPart)
        } else if removed_components.contains(&pos.key.part_id) {
            let matches_eco_wbs = match (&pos.key.bucket, &eco.wbs_id) {
                (StockBucket::ProjectQStock(w), Some(ew)) => w == ew,
                _ => false,
            };
            if matches_eco_wbs || input.options.include_unrestricted_removed_components {
                Some(ImpactSource::RemovedBomComponent)
            } else {
                None
            }
        } else {
            None
        };

        let Some(impact_source) = impact_source else {
            continue;
        };
        if let Some((actor, perm)) = actor_auth {
            Authorizer::check(actor, perm, &eco.company, Some(&pos.key.plant))?;
        }
        if pos.currency != eco.currency {
            return Err(ErpError::Validation(format!(
                "stock position '{}' at {}/{} currency ({}) does not match ECO '{}' currency ({})",
                pos.key.part_id,
                pos.key.plant,
                pos.key.storage_location,
                pos.currency,
                eco.id,
                eco.currency
            )));
        }

        affected_stock.push(evaluate_stock_position(
            eco,
            pos,
            impact_source,
            shape_changed,
            bom_changed,
            geometry.as_ref(),
            &input.options,
        ));
    }

    // 4. Scan open Purchase Orders.
    let mut affected_po_lines = Vec::new();
    for po in input.purchase_orders {
        if po.company != eco.company || (!include_all_plants && po.plant != eco.plant) {
            continue;
        }
        if !matches!(
            po.status,
            PoStatus::Draft | PoStatus::Approved | PoStatus::PartiallyReceived
        ) {
            continue;
        }
        for line in &po.lines {
            if line.open_qty() <= Decimal::ZERO {
                continue;
            }
            let impact_source = if line.part_id == eco.part_id {
                Some(ImpactSource::PrimaryPart)
            } else if removed_components.contains(&line.part_id) {
                let matches_eco_wbs = eco.wbs_id.is_some() && line.wbs_id == eco.wbs_id;
                if matches_eco_wbs || input.options.include_unrestricted_removed_components {
                    Some(ImpactSource::RemovedBomComponent)
                } else {
                    None
                }
            } else {
                None
            };

            let Some(impact_source) = impact_source else {
                continue;
            };
            if let Some((actor, perm)) = actor_auth {
                Authorizer::check(actor, perm, &eco.company, Some(&po.plant))?;
            }

            if po.fx_rate_to_functional <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PO '{}' fx_rate_to_functional must be positive, got {}",
                    po.id, po.fx_rate_to_functional
                )));
            }
            if po.currency != eco.currency && po.functional_currency != eco.currency {
                return Err(ErpError::Validation(format!(
                    "PO '{}' currency ({}) and functional_currency ({}) do not match ECO currency ({})",
                    po.id, po.currency, po.functional_currency, eco.currency
                )));
            }

            affected_po_lines.push(evaluate_po_line(
                eco,
                po,
                line,
                impact_source,
                shape_changed,
                bom_changed,
                unit_cost_delta,
                part_base_unit,
                input.options.cancel_open_pos_for_resourcing,
            )?);
        }
    }

    // 5. Scan open WIP WorkOrders (both orders producing `eco.part_id` at `from_rev` or an
    //    ancestor revision via registry, and parent-assembly orders reserving `eco.part_id`).
    let mut affected_work_orders = Vec::new();
    let mut seen_wo_ids: BTreeMap<WorkOrderId, ()> = BTreeMap::new();
    for wo in input.work_orders {
        if wo.company != eco.company
            || (!include_all_plants && wo.plant != eco.plant)
            || !wo.status.is_open_for_scheduling()
        {
            continue;
        }
        let impact_source = if wo.part_id == eco.part_id
            && is_wo_revision_affected(
                &eco.part_id,
                &wo.revision,
                &eco.from_rev,
                input.options.revision_registry.as_ref(),
            ) {
            Some(ImpactSource::PrimaryPart)
        } else if wo.part_id != eco.part_id
            && wo.reservations.iter().any(|r| r.part_id == eco.part_id)
        {
            Some(ImpactSource::ConsumesChangedPart)
        } else {
            None
        };

        let Some(impact_source) = impact_source else {
            continue;
        };
        if seen_wo_ids.insert(wo.id.clone(), ()).is_some() {
            continue;
        }
        if let Some((actor, perm)) = actor_auth {
            Authorizer::check(actor, perm, &eco.company, Some(&wo.plant))?;
        }
        if wo.fx_rate <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "work order '{}' fx_rate must be positive, got {}",
                wo.id, wo.fx_rate
            )));
        }
        if wo.functional_currency != eco.currency && wo.currency != eco.currency {
            return Err(ErpError::Validation(format!(
                "work order '{}' currency ({}) and functional_currency ({}) do not match ECO '{}' currency ({})",
                wo.id, wo.currency, wo.functional_currency, eco.id, eco.currency
            )));
        }

        affected_work_orders.push(evaluate_work_order(
            eco,
            wo,
            input.stock_ledger,
            impact_source,
            shape_changed,
            bom_changed,
            part_base_unit,
            geometry.as_ref(),
            &input.options,
        ));
    }

    // 6. Aggregate exact fixed-point financial impact.
    let stock_scrap: Decimal = affected_stock
        .iter()
        .fold(Decimal::ZERO, |acc, s| acc + s.scrap_writeoff);
    let wip_scrap: Decimal = affected_work_orders
        .iter()
        .fold(Decimal::ZERO, |acc, w| acc + w.scrap_writeoff);
    let scrap_writeoff = round_ccy(stock_scrap + wip_scrap, eco.currency);

    let stock_rework: Decimal = affected_stock
        .iter()
        .fold(Decimal::ZERO, |acc, s| acc + s.rework_cost);
    let wip_rework: Decimal = affected_work_orders
        .iter()
        .fold(Decimal::ZERO, |acc, w| acc + w.rework_cost);
    let rework_cost = round_ccy(stock_rework + wip_rework, eco.currency);

    let po_exposure = round_ccy(
        affected_po_lines
            .iter()
            .filter(|p| p.recommended_disposition != PoDisposition::Keep)
            .fold(Decimal::ZERO, |acc, p| acc + p.open_exposure),
        eco.currency,
    );

    let po_amendment_cost_delta = round_ccy(
        affected_po_lines
            .iter()
            .filter(|p| p.recommended_disposition == PoDisposition::AmendRevision)
            .fold(Decimal::ZERO, |acc, p| acc + p.amendment_cost_delta),
        eco.currency,
    );

    let total_transition_cost = round_ccy(
        scrap_writeoff + rework_cost + po_amendment_cost_delta.max(Decimal::ZERO),
        eco.currency,
    );
    let total_financial_exposure =
        round_ccy(scrap_writeoff + rework_cost + po_exposure, eco.currency);

    let should_emit_change_order = eco.reason == EcoReason::CustomerRequest
        || input.options.process_kind == ManufacturingProcessKind::SubtractiveCnc
        || !input.options.wip_op_splits.is_empty()
        || input.options.change_order_setup_reprogram_fee.is_some()
        || input.options.change_order_markup_pct.is_some();

    let customer_change_order_delta = if should_emit_change_order {
        Some(build_customer_change_order_delta(
            eco,
            &affected_work_orders,
            scrap_writeoff,
            rework_cost,
            po_amendment_cost_delta,
            unit_cost_delta,
            &input.options,
        ))
    } else {
        None
    };

    Ok(BlastRadiusReport {
        part_id: eco.part_id.clone(),
        from_rev: eco.from_rev.clone(),
        to_rev: eco.to_rev.clone(),
        wbs_id: eco.wbs_id.clone(),
        process_kind: input.options.process_kind,
        geometry,
        bom_diff,
        affected_stock,
        affected_po_lines,
        affected_work_orders,
        financial_impact: FinancialImpact {
            currency: eco.currency,
            scrap_writeoff,
            rework_cost,
            po_exposure,
            po_amendment_cost_delta,
            unit_cost_delta,
            total_transition_cost,
            total_financial_exposure,
        },
        customer_change_order_delta,
    })
}

fn build_customer_change_order_delta(
    eco: &Eco,
    affected_work_orders: &[AffectedWorkOrder],
    scrap_writeoff: Decimal,
    rework_cost: Decimal,
    po_amendment_cost_delta: Decimal,
    unit_cost_delta: Decimal,
    options: &BlastRadiusOptions,
) -> CustomerChangeOrderDelta {
    let mut scrapped_wip_qty = Decimal::ZERO;
    let mut replacement_material_qty = Decimal::ZERO;
    let mut replacement_material_cost = Decimal::ZERO;
    let mut cutover_unstarted_qty = Decimal::ZERO;

    for wo in affected_work_orders {
        if wo.impact_source != ImpactSource::PrimaryPart {
            continue;
        }
        if let Some(split) = &wo.wip_split {
            if split.past_op_disposition == WipDisposition::ScrapWip {
                scrapped_wip_qty += split.qty_past_affected_op;
            }
            replacement_material_qty += split.replacement_bar_stock_qty;
            replacement_material_cost += split.replacement_bar_stock_cost;
            cutover_unstarted_qty += split.qty_raw_unstarted;
        } else if wo.recommended_disposition == WipDisposition::ScrapWip {
            scrapped_wip_qty += wo.remaining_qty;
        }
    }

    replacement_material_cost = round_ccy(replacement_material_cost, eco.currency);
    let reprogramming_and_setup_fee = round_ccy(
        options
            .change_order_setup_reprogram_fee
            .unwrap_or(Decimal::ZERO)
            .max(Decimal::ZERO),
        eco.currency,
    );
    let unit_delta_on_cutover = round_ccy(unit_cost_delta * cutover_unstarted_qty, eco.currency);
    let subtotal_cost_delta = round_ccy(
        scrap_writeoff
            + replacement_material_cost
            + rework_cost
            + reprogramming_and_setup_fee
            + po_amendment_cost_delta.max(Decimal::ZERO)
            + unit_delta_on_cutover,
        eco.currency,
    );
    let markup_pct = options
        .change_order_markup_pct
        .unwrap_or(Decimal::ZERO)
        .max(Decimal::ZERO);
    let total_quote_delta = round_ccy(
        subtotal_cost_delta * (Decimal::ONE + markup_pct / Decimal::from(100)),
        eco.currency,
    );
    let summary = format!(
        "ECO '{}' ({} rev '{}' -> '{}'): scrap {} unit(s) ({}), replacement material {} unit(s) ({}), rework {}, reprogram/setup {}, {} unstarted blank(s) zero-cost cutover; quote delta {} {}",
        eco.id,
        eco.part_id,
        eco.from_rev,
        eco.to_rev,
        scrapped_wip_qty.normalize(),
        scrap_writeoff,
        replacement_material_qty.normalize(),
        replacement_material_cost,
        rework_cost,
        reprogramming_and_setup_fee,
        cutover_unstarted_qty.normalize(),
        total_quote_delta,
        eco.currency
    );

    CustomerChangeOrderDelta {
        eco_id: eco.id.clone(),
        part_id: eco.part_id.clone(),
        from_rev: eco.from_rev.clone(),
        to_rev: eco.to_rev.clone(),
        currency: eco.currency,
        scrapped_wip_qty: scrapped_wip_qty.normalize(),
        scrapped_wip_cost: scrap_writeoff,
        replacement_material_qty: replacement_material_qty.normalize(),
        replacement_material_cost,
        rework_cost,
        reprogramming_and_setup_fee,
        ongoing_unit_cost_delta: unit_cost_delta,
        cutover_unstarted_qty: cutover_unstarted_qty.normalize(),
        subtotal_cost_delta,
        markup_pct,
        total_quote_delta,
        summary,
    }
}

fn evaluate_stock_position(
    eco: &Eco,
    pos: &StockPosition,
    impact_source: ImpactSource,
    shape_changed: bool,
    bom_changed: bool,
    geometry: Option<&GeometryDelta>,
    options: &BlastRadiusOptions,
) -> AffectedStockItem {
    let inventory_value = round_ccy(pos.total_value(), eco.currency).max(Decimal::ZERO);
    let is_eco_wbs = match (&pos.key.bucket, &eco.wbs_id) {
        (StockBucket::ProjectQStock(w), Some(ew)) => w == ew,
        _ => false,
    };
    let is_restricted_bucket = matches!(pos.key.bucket, StockBucket::Quarantine | StockBucket::Blocked);
    let added_mm3 = geometry.and_then(|g| g.added_mm3);
    let tol = options
        .subtractive_added_tolerance_mm3
        .unwrap_or(DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3)
        .max(0.0);
    let subtractive_adds_material = options.process_kind == ManufacturingProcessKind::SubtractiveCnc
        && impact_source == ImpactSource::PrimaryPart
        && added_mm3.is_some_and(|a| a > tol);

    let (disposition, scrap_writeoff, rework_cost, rationale) = match impact_source {
        ImpactSource::RemovedBomComponent => {
            if eco.reason.is_mandatory()
                || matches!(eco.interchangeability, Interchangeability::NonInterchangeable)
                || is_eco_wbs
            {
                (
                    StockDisposition::Scrap,
                    inventory_value,
                    Decimal::ZERO,
                    format!(
                        "Component '{}' removed/substituted in ECO '{}' rev {}; project stock written off",
                        pos.key.part_id, eco.id, eco.to_rev
                    ),
                )
            } else {
                (
                    StockDisposition::PhaseInAfterDepletion,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    format!(
                        "Component '{}' removed in non-mandatory ECO; deplete before phase-in",
                        pos.key.part_id
                    ),
                )
            }
        }
        ImpactSource::PrimaryPart | ImpactSource::ConsumesChangedPart => {
            if !shape_changed && !bom_changed && !eco.reason.is_mandatory() {
                (
                    StockDisposition::UseAsIs,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    "No geometric or BOM shape change; existing stock usable as-is".into(),
                )
            } else {
                let mandatory_for_pos = eco.reason.is_mandatory()
                    || (eco.reason == EcoReason::CustomerRequest
                        && (is_eco_wbs
                            || (eco.wbs_id.is_none()
                                && options.process_kind == ManufacturingProcessKind::SubtractiveCnc)))
                    || (matches!(eco.interchangeability, Interchangeability::NonInterchangeable)
                        && (eco.wbs_id.is_none() || is_eco_wbs || is_restricted_bucket));

                if mandatory_for_pos && subtractive_adds_material {
                    (
                        StockDisposition::Scrap,
                        inventory_value,
                        Decimal::ZERO,
                        format!(
                            "{SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON} ({:.1} mm³ added); existing machined '{}' stock cannot be reworked to rev '{}'",
                            added_mm3.unwrap_or(0.0),
                            pos.key.part_id,
                            eco.to_rev
                        ),
                    )
                } else {
                    match &eco.interchangeability {
                        Interchangeability::DropIn if !mandatory_for_pos => (
                            StockDisposition::PhaseInAfterDepletion,
                            Decimal::ZERO,
                            Decimal::ZERO,
                            format!(
                                "Drop-in revision '{}'; deplete existing '{}' stock before phase-in",
                                eco.to_rev, eco.from_rev
                            ),
                        ),
                        Interchangeability::AdapterRequired(kit) => {
                            if !mandatory_for_pos {
                                (
                                    StockDisposition::UseAsIs,
                                    Decimal::ZERO,
                                    Decimal::ZERO,
                                    format!(
                                        "Non-mandatory ECO; use existing stock as-is for legacy assemblies or pair with adapter '{}' during phase-in",
                                        kit
                                    ),
                                )
                            } else if let Some(rc) = eco.rework_cost_per_unit {
                                let est_rework = round_ccy(rc * pos.on_hand, eco.currency);
                                if est_rework < inventory_value {
                                    (
                                        StockDisposition::Rework,
                                        Decimal::ZERO,
                                        est_rework,
                                        format!(
                                            "Kit/rework existing stock with adapter '{}' (rework {} < book value {})",
                                            kit, est_rework, inventory_value
                                        ),
                                    )
                                } else {
                                    (
                                        StockDisposition::Scrap,
                                        inventory_value,
                                        Decimal::ZERO,
                                        format!(
                                            "Adapter rework cost ({}) >= inventory value ({}); scrap recommended",
                                            est_rework, inventory_value
                                        ),
                                    )
                                }
                            } else {
                                (
                                    StockDisposition::Scrap,
                                    inventory_value,
                                    Decimal::ZERO,
                                    format!(
                                        "Mandatory ECO requires adapter '{}' with no rework routing; scrap stock",
                                        kit
                                    ),
                                )
                            }
                        }
                        _ if mandatory_for_pos => {
                            if let Some(rc) = eco.rework_cost_per_unit {
                                let est_rework = round_ccy(rc * pos.on_hand, eco.currency);
                                if est_rework < inventory_value {
                                    (
                                        StockDisposition::Rework,
                                        Decimal::ZERO,
                                        est_rework,
                                        format!(
                                            "Rework existing stock to rev '{}' (rework {} < book value {})",
                                            eco.to_rev, est_rework, inventory_value
                                        ),
                                    )
                                } else {
                                    (
                                        StockDisposition::Scrap,
                                        inventory_value,
                                        Decimal::ZERO,
                                        format!(
                                            "Estimated rework cost ({}) >= book value ({}); scrap stock",
                                            est_rework, inventory_value
                                        ),
                                    )
                                }
                            } else {
                                (
                                    StockDisposition::Scrap,
                                    inventory_value,
                                    Decimal::ZERO,
                                    format!(
                                        "Rev '{}' stock cannot be reworked to rev '{}' ({}); scrap it",
                                        eco.from_rev,
                                        eco.to_rev,
                                        interchangeability_words(&eco.interchangeability)
                                    ),
                                )
                            }
                        }
                        _ => (
                            StockDisposition::PhaseInAfterDepletion,
                            Decimal::ZERO,
                            Decimal::ZERO,
                            format!(
                                "Non-project unrestricted stock may deplete on legacy builds before rev '{}' phase-in",
                                eco.to_rev
                            ),
                        ),
                    }
                }
            }
        }
    };

    AffectedStockItem {
        stock_key: pos.key.clone(),
        plant: pos.key.plant.clone(),
        storage_location: pos.key.storage_location.clone(),
        part_id: pos.key.part_id.clone(),
        bucket: pos.key.bucket.clone(),
        lot_id: pos.key.lot_id.clone(),
        serial_no: pos.key.serial_no.clone(),
        impact_source,
        on_hand_qty: pos.on_hand,
        reserved_qty: pos.reserved,
        unit: pos.base_unit,
        inventory_value,
        currency: pos.currency,
        recommended_disposition: disposition,
        scrap_writeoff,
        rework_cost,
        rationale,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_po_line(
    eco: &Eco,
    po: &PurchaseOrder,
    line: &PoLine,
    impact_source: ImpactSource,
    shape_changed: bool,
    bom_changed: bool,
    unit_cost_delta: Decimal,
    part_base_unit: Unit,
    cancel_open_pos_for_resourcing: bool,
) -> ErpResult<AffectedPoLine> {
    let base_units_per_po_unit = if impact_source == ImpactSource::PrimaryPart {
        Qty::new(Decimal::ONE, line.unit)
            .convert_to(part_base_unit)
            .map_err(|err| {
                ErpError::Validation(format!(
                    "PO '{}' line {} UoM ({}) cannot be converted to part '{}' base unit ({}): {err}",
                    po.id, line.line_no, line.unit, eco.part_id, part_base_unit
                ))
            })?
            .value
    } else {
        Decimal::ONE
    };

    let open_qty = line.open_qty();
    let open_value_tx = round_ccy(open_qty * line.unit_price, po.currency);
    let open_exposure = if po.currency == eco.currency {
        open_value_tx
    } else {
        round_ccy(open_value_tx * po.fx_rate_to_functional, eco.currency)
    };

    let (disposition, rationale) = match impact_source {
        ImpactSource::RemovedBomComponent => {
            if line.received_qty > Decimal::ZERO {
                (
                    PoDisposition::ReduceQty,
                    format!(
                        "Component '{}' removed from BOM; reduce PO '{}' line {} to received qty {}",
                        line.part_id, po.id, line.line_no, line.received_qty
                    ),
                )
            } else {
                (
                    PoDisposition::Cancel,
                    format!(
                        "Component '{}' removed from BOM with zero receipts; cancel PO '{}' line {}",
                        line.part_id, po.id, line.line_no
                    ),
                )
            }
        }
        ImpactSource::PrimaryPart | ImpactSource::ConsumesChangedPart => {
            if !shape_changed && !bom_changed && !eco.reason.is_mandatory() {
                (
                    PoDisposition::Keep,
                    "No geometric or BOM change; keep open PO line unchanged".into(),
                )
            } else if eco.wbs_id.is_some()
                && !eco.reason.is_mandatory()
                && line.wbs_id != eco.wbs_id
            {
                (
                    PoDisposition::Keep,
                    format!(
                        "ECO '{}' is optional and limited to {}; keep PO '{}' line {}, which is for {}",
                        eco.id,
                        project_words(eco.wbs_id.as_ref()),
                        po.id,
                        line.line_no,
                        project_words(line.wbs_id.as_ref())
                    ),
                )
            } else if cancel_open_pos_for_resourcing && line.received_qty.is_zero() {
                (
                    PoDisposition::Cancel,
                    format!(
                        "ECO requires re-sourcing rev '{}'; cancel unreceived PO '{}' line {}",
                        eco.to_rev, po.id, line.line_no
                    ),
                )
            } else if matches!(eco.interchangeability, Interchangeability::DropIn)
                && !eco.reason.is_mandatory()
            {
                if line.received_qty > Decimal::ZERO {
                    (
                        PoDisposition::Keep,
                        format!(
                            "Drop-in rev '{}'; allow partially received PO '{}' line {} to finish delivery",
                            eco.to_rev, po.id, line.line_no
                        ),
                    )
                } else {
                    (
                        PoDisposition::AmendRevision,
                        format!(
                            "Amend unreceived PO '{}' line {} drawing spec from '{}' to '{}'",
                            po.id, line.line_no, eco.from_rev, eco.to_rev
                        ),
                    )
                }
            } else if line.received_qty > Decimal::ZERO {
                (
                    PoDisposition::ReduceQty,
                    format!(
                        "Partially received PO '{}' line {} cannot mix rev '{}' and '{}'; reduce to {} and reorder remaining {} at rev '{}'",
                        po.id, line.line_no, eco.from_rev, eco.to_rev, line.received_qty, open_qty, eco.to_rev
                    ),
                )
            } else {
                (
                    PoDisposition::AmendRevision,
                    format!(
                        "Amend unreceived PO '{}' line {} to rev '{}' prior to supplier shipment",
                        po.id, line.line_no, eco.to_rev
                    ),
                )
            }
        }
    };

    let (amended_unit_price, amendment_cost_delta) = if disposition == PoDisposition::AmendRevision {
        let delta_per_po_unit_eco = unit_cost_delta * base_units_per_po_unit;
        let delta_per_po_unit_po_ccy = if po.currency == eco.currency {
            delta_per_po_unit_eco
        } else {
            delta_per_po_unit_eco / po.fx_rate_to_functional
        };
        let new_price = round_ccy(
            (line.unit_price + delta_per_po_unit_po_ccy).max(Decimal::ZERO),
            po.currency,
        );
        let actual_price_delta_po_ccy = new_price - line.unit_price;
        let delta_eco = if po.currency == eco.currency {
            round_ccy(open_qty * actual_price_delta_po_ccy, eco.currency)
        } else {
            round_ccy(
                open_qty * actual_price_delta_po_ccy * po.fx_rate_to_functional,
                eco.currency,
            )
        };
        (Some(new_price), delta_eco)
    } else {
        (None, Decimal::ZERO)
    };

    Ok(AffectedPoLine {
        po_id: po.id.clone(),
        line_no: line.line_no,
        plant: Some(po.plant.clone()),
        vendor_id: po.vendor_id.clone(),
        po_status: po.status,
        part_id: line.part_id.clone(),
        wbs_id: line.wbs_id.clone(),
        impact_source,
        ordered_qty: line.ordered_qty,
        received_qty: line.received_qty,
        open_qty,
        unit: line.unit,
        unit_price: line.unit_price,
        po_currency: po.currency,
        fx_rate_to_functional: po.fx_rate_to_functional,
        open_exposure,
        amendment_cost_delta,
        amended_unit_price,
        exposure_currency: eco.currency,
        functional_currency: po.functional_currency,
        recommended_disposition: disposition,
        rationale,
    })
}

#[allow(clippy::too_many_arguments)]
fn evaluate_work_order(
    eco: &Eco,
    wo: &WorkOrder,
    stock_ledger: &StockLedger,
    impact_source: ImpactSource,
    shape_changed: bool,
    bom_changed: bool,
    part_base_unit: Unit,
    geometry: Option<&GeometryDelta>,
    options: &BlastRadiusOptions,
) -> AffectedWorkOrder {
    let remaining_qty = wo.remaining_qty_to_produce();
    let open_fraction = if wo.planned_qty.value > Decimal::ZERO {
        (remaining_qty / wo.planned_qty.value).clamp(Decimal::ZERO, Decimal::ONE)
    } else {
        Decimal::ZERO
    };
    let wo_to_eco_fx = if wo.currency == eco.currency {
        Decimal::ONE
    } else {
        wo.fx_rate
    };
    let (issued_changed_qty, issued_component_value) =
        if impact_source == ImpactSource::ConsumesChangedPart {
            let mut raw_qty = Decimal::ZERO;
            let mut raw_val = Decimal::ZERO;
            for r in wo.reservations.iter().filter(|r| r.part_id == eco.part_id) {
                let issued = r.issued_qty.max(Decimal::ZERO);
                let qty_in_base = Qty::new(issued, r.required_qty.unit)
                    .convert_to(part_base_unit)
                    .map(|q| q.value)
                    .unwrap_or(issued);
                raw_qty += qty_in_base;
                let line_val_eco = if r.unit_standard_cost > Decimal::ZERO {
                    issued * r.unit_standard_cost * wo_to_eco_fx
                } else {
                    qty_in_base * eco.before_unit_cost
                };
                raw_val += line_val_eco;
            }
            let prorated_qty = (raw_qty * open_fraction).normalize();
            let prorated_val =
                round_ccy(raw_val * open_fraction, eco.currency).max(Decimal::ZERO);
            (prorated_qty, prorated_val)
        } else {
            (Decimal::ZERO, Decimal::ZERO)
        };
    let affected_units_for_rework = match impact_source {
        ImpactSource::ConsumesChangedPart => issued_changed_qty,
        ImpactSource::PrimaryPart | ImpactSource::RemovedBomComponent => remaining_qty,
    };
    let raw_wip_balance = if wo.functional_currency == eco.currency {
        if wo.wip_functional_balance > Decimal::ZERO {
            round_ccy(wo.wip_functional_balance, eco.currency)
        } else if wo.current_wip_balance() > Decimal::ZERO {
            round_ccy(wo.current_wip_balance() * wo.fx_rate, eco.currency)
        } else {
            round_ccy(
                stock_ledger.wip_balance_for_order(wo.id.as_str()),
                eco.currency,
            )
        }
    } else {
        // wo.currency == eco.currency && wo.functional_currency != eco.currency
        if wo.current_wip_balance() > Decimal::ZERO {
            round_ccy(wo.current_wip_balance(), eco.currency)
        } else if wo.wip_functional_balance > Decimal::ZERO {
            round_ccy(wo.wip_functional_balance / wo.fx_rate, eco.currency)
        } else {
            round_ccy(
                stock_ledger.wip_balance_for_order(wo.id.as_str()) / wo.fx_rate,
                eco.currency,
            )
        }
    };
    let wip_balance = raw_wip_balance.max(Decimal::ZERO);
    let scrap_basis = match impact_source {
        ImpactSource::ConsumesChangedPart => issued_component_value.min(wip_balance),
        ImpactSource::PrimaryPart | ImpactSource::RemovedBomComponent => wip_balance,
    };

    let is_eco_wbs = match (&wo.wbs_id, &eco.wbs_id) {
        (Some(w), Some(ew)) => w == ew,
        _ => false,
    };
    let must_cutover = eco.reason.is_mandatory()
        || (eco.reason == EcoReason::CustomerRequest
            && (is_eco_wbs
                || (eco.wbs_id.is_none()
                    && (options.process_kind == ManufacturingProcessKind::SubtractiveCnc
                        || options.wip_op_splits.contains_key(&wo.id)))))
        || (matches!(eco.interchangeability, Interchangeability::NonInterchangeable)
            && (eco.wbs_id.is_none() || is_eco_wbs));

    let added_mm3 = geometry.and_then(|g| g.added_mm3);
    let removed_mm3 = geometry.and_then(|g| g.removed_mm3);
    let tol = options
        .subtractive_added_tolerance_mm3
        .unwrap_or(DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3)
        .max(0.0);

    // Resolve per-operation WIP split for primary-part work orders.
    let explicit_or_inferred_split: Option<WorkOrderOpSplit> =
        if impact_source == ImpactSource::PrimaryPart {
            if let Some(split) = options.wip_op_splits.get(&wo.id) {
                Some(WorkOrderOpSplit {
                    affected_op_seq: split.affected_op_seq.or(options.affected_op_seq),
                    qty_past_affected_op: split.qty_past_affected_op.max(Decimal::ZERO),
                    qty_raw_unstarted: split.qty_raw_unstarted.max(Decimal::ZERO),
                })
            } else if let Some(op_seq) = options.affected_op_seq {
                let past = wo
                    .confirmations
                    .iter()
                    .filter(|c| c.seq >= op_seq)
                    .fold(Decimal::ZERO, |acc, c| acc + c.good_qty.max(Decimal::ZERO))
                    .min(remaining_qty)
                    .max(Decimal::ZERO);
                let raw = (remaining_qty - past).max(Decimal::ZERO);
                Some(WorkOrderOpSplit {
                    affected_op_seq: Some(op_seq),
                    qty_past_affected_op: past,
                    qty_raw_unstarted: raw,
                })
            } else if options.process_kind == ManufacturingProcessKind::SubtractiveCnc {
                let is_unstarted = matches!(wo.status, WorkOrderStatus::Planned | WorkOrderStatus::Released)
                    && wip_balance.is_zero()
                    && wo.confirmations.is_empty();
                if is_unstarted {
                    Some(WorkOrderOpSplit {
                        affected_op_seq: None,
                        qty_past_affected_op: Decimal::ZERO,
                        qty_raw_unstarted: remaining_qty,
                    })
                } else {
                    Some(WorkOrderOpSplit {
                        affected_op_seq: None,
                        qty_past_affected_op: remaining_qty,
                        qty_raw_unstarted: Decimal::ZERO,
                    })
                }
            } else {
                None
            }
        } else {
            None
        };

    // Infer replacement raw bar-stock unit cost in ECO currency.
    let bar_stock_unit_cost = options
        .replacement_bar_stock_unit_cost
        .filter(|&c| c >= Decimal::ZERO)
        .unwrap_or_else(|| {
            if wo.planned_qty.value > Decimal::ZERO && !wo.reservations.is_empty() {
                let res_total: Decimal = wo
                    .reservations
                    .iter()
                    .fold(Decimal::ZERO, |acc, r| acc + r.planned_cost() * wo_to_eco_fx);
                let per_unit = round_ccy(res_total / wo.planned_qty.value, eco.currency);
                if per_unit > Decimal::ZERO {
                    return per_unit;
                }
            }
            let after_bom_sum: Decimal = eco
                .after_bom
                .iter()
                .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());
            if after_bom_sum > Decimal::ZERO {
                round_ccy(after_bom_sum, eco.currency)
            } else {
                round_ccy(eco.after_unit_cost, eco.currency)
            }
        });

    let compute_past_op_wip_basis = |qty_past: Decimal, qty_raw: Decimal| -> Decimal {
        let total = qty_past + qty_raw;
        if qty_past <= Decimal::ZERO || scrap_basis.is_zero() {
            return Decimal::ZERO;
        }
        if qty_raw <= Decimal::ZERO || total <= Decimal::ZERO {
            return scrap_basis;
        }
        let frac = (qty_past / total).clamp(Decimal::ZERO, Decimal::ONE);
        let conversion_wip_eco =
            round_ccy((wo.wip_labor_cost + wo.wip_machine_cost) * wo_to_eco_fx, eco.currency);
        let material_wip_eco = round_ccy(wo.wip_material_cost * wo_to_eco_fx, eco.currency);
        if conversion_wip_eco > Decimal::ZERO && material_wip_eco > Decimal::ZERO {
            // Sunk machining labor/machine belongs to the already-machined units; raw billet
            // material is prorated proportionally between machined units and untouched blanks.
            round_ccy(material_wip_eco * frac + conversion_wip_eco, eco.currency).min(scrap_basis)
        } else {
            round_ccy(scrap_basis * frac, eco.currency)
        }
    };

    let mut wip_split_result: Option<WorkOrderWipSplitResult> = None;

    let (disposition, scrap_writeoff, rework_cost, rationale) =
        if !shape_changed && !bom_changed && !eco.reason.is_mandatory() {
            (
                WipDisposition::ContinueOldRev,
                Decimal::ZERO,
                Decimal::ZERO,
                "No geometric or BOM shape change; continue work order on current revision".into(),
            )
        } else if !must_cutover {
            (
                WipDisposition::ContinueOldRev,
                Decimal::ZERO,
                Decimal::ZERO,
                format!(
                    "Non-mandatory or out-of-scope ECO for WO '{}'; continue current rev '{}'",
                    wo.id, wo.revision
                ),
            )
        } else if options.process_kind == ManufacturingProcessKind::SubtractiveCnc
            && impact_source == ImpactSource::PrimaryPart
        {
            let split = explicit_or_inferred_split.unwrap_or(WorkOrderOpSplit {
                affected_op_seq: None,
                qty_past_affected_op: remaining_qty,
                qty_raw_unstarted: Decimal::ZERO,
            });
            let qty_past = split.qty_past_affected_op;
            let qty_raw = split.qty_raw_unstarted;
            let past_wip_basis = compute_past_op_wip_basis(qty_past, qty_raw);
            let added = added_mm3.unwrap_or(0.0);
            let removed = removed_mm3.unwrap_or(0.0);
            let raw_rationale = if qty_raw > Decimal::ZERO {
                format!(
                    "{} untouched raw blank(s) at Op 10 cut over at $0 cost to rev '{}' (UseAsIs)",
                    qty_raw.normalize(),
                    eco.to_rev
                )
            } else {
                "No unstarted raw blanks remaining".into()
            };

            if qty_past <= Decimal::ZERO {
                let rationale = format!(
                    "Subtractive CNC WO '{}' has 0 machined units past affected op; {} raw blank(s) cut over at $0 cost to rev '{}'",
                    wo.id,
                    qty_raw.normalize(),
                    eco.to_rev
                );
                wip_split_result = Some(WorkOrderWipSplitResult {
                    affected_op_seq: split.affected_op_seq,
                    qty_past_affected_op: Decimal::ZERO,
                    past_op_disposition: WipDisposition::ReworkInPlace,
                    past_op_scrap_writeoff: Decimal::ZERO,
                    past_op_rework_cost: Decimal::ZERO,
                    qty_raw_unstarted: qty_raw,
                    raw_unstarted_disposition: StockDisposition::UseAsIs,
                    replacement_bar_stock_qty: Decimal::ZERO,
                    replacement_bar_stock_cost: Decimal::ZERO,
                    past_op_rationale: "No machined units past affected op".into(),
                    raw_unstarted_rationale: raw_rationale,
                });
                (
                    WipDisposition::ReworkInPlace,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    rationale,
                )
            } else if added > tol {
                // Subtractive CNC physical invariant: material CANNOT be machined back on!
                let repl_cost = round_ccy(qty_past * bar_stock_unit_cost, eco.currency);
                let past_rationale = format!(
                    "{SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON} (+{added:.1} mm³ > tol {tol:.2} mm³); scrap {} already-machined unit(s) (write-off {}) + order {} replacement billet(s) ({})",
                    qty_past.normalize(),
                    past_wip_basis,
                    qty_past.normalize(),
                    repl_cost
                );
                let combined_rationale = if qty_raw > Decimal::ZERO {
                    format!("{past_rationale}; {raw_rationale}")
                } else {
                    past_rationale.clone()
                };
                wip_split_result = Some(WorkOrderWipSplitResult {
                    affected_op_seq: split.affected_op_seq,
                    qty_past_affected_op: qty_past,
                    past_op_disposition: WipDisposition::ScrapWip,
                    past_op_scrap_writeoff: past_wip_basis,
                    past_op_rework_cost: Decimal::ZERO,
                    qty_raw_unstarted: qty_raw,
                    raw_unstarted_disposition: StockDisposition::UseAsIs,
                    replacement_bar_stock_qty: qty_past,
                    replacement_bar_stock_cost: repl_cost,
                    past_op_rationale: past_rationale,
                    raw_unstarted_rationale: raw_rationale,
                });
                (
                    WipDisposition::ScrapWip,
                    past_wip_basis,
                    Decimal::ZERO,
                    combined_rationale,
                )
            } else if removed > 0.0 {
                // Pure material removal: subtractive CNC CAN rework in place!
                let est_rework = eco
                    .rework_cost_per_unit
                    .map(|rc| round_ccy(rc * qty_past, eco.currency))
                    .unwrap_or(Decimal::ZERO);
                let past_rationale = format!(
                    "Subtractive CNC rework feasible (added {added:.2} mm³ <= tol {tol:.2} mm³, removed {removed:.1} mm³); rework {} machined unit(s) in place to rev '{}' (rework cost {})",
                    qty_past.normalize(),
                    eco.to_rev,
                    est_rework
                );
                let combined_rationale = if qty_raw > Decimal::ZERO {
                    format!("{past_rationale}; {raw_rationale}")
                } else {
                    past_rationale.clone()
                };
                wip_split_result = Some(WorkOrderWipSplitResult {
                    affected_op_seq: split.affected_op_seq,
                    qty_past_affected_op: qty_past,
                    past_op_disposition: WipDisposition::ReworkInPlace,
                    past_op_scrap_writeoff: Decimal::ZERO,
                    past_op_rework_cost: est_rework,
                    qty_raw_unstarted: qty_raw,
                    raw_unstarted_disposition: StockDisposition::UseAsIs,
                    replacement_bar_stock_qty: Decimal::ZERO,
                    replacement_bar_stock_cost: Decimal::ZERO,
                    past_op_rationale: past_rationale,
                    raw_unstarted_rationale: raw_rationale,
                });
                (
                    WipDisposition::ReworkInPlace,
                    Decimal::ZERO,
                    est_rework,
                    combined_rationale,
                )
            } else {
                // Non-geometric or open-mesh subtractive change: cut over unstarted blanks, evaluate past-op by rework cost
                let (past_disp, past_scrap, past_rework, repl_qty, repl_cost, past_rat) =
                    if let Some(rc) = eco.rework_cost_per_unit {
                        let est = round_ccy(rc * qty_past, eco.currency);
                        if past_wip_basis.is_zero() || est < past_wip_basis {
                            (
                                WipDisposition::ReworkInPlace,
                                Decimal::ZERO,
                                est,
                                Decimal::ZERO,
                                Decimal::ZERO,
                                format!(
                                    "Rework {} machined unit(s) on WO '{}' to rev '{}' (rework {} < WIP basis {})",
                                    qty_past.normalize(),
                                    wo.id,
                                    eco.to_rev,
                                    est,
                                    past_wip_basis
                                ),
                            )
                        } else {
                            let rc_cost = round_ccy(qty_past * bar_stock_unit_cost, eco.currency);
                            (
                                WipDisposition::ScrapWip,
                                past_wip_basis,
                                Decimal::ZERO,
                                qty_past,
                                rc_cost,
                                format!(
                                    "Rework cost ({}) >= WIP basis ({}); scrap {} unit(s) on WO '{}'",
                                    est,
                                    past_wip_basis,
                                    qty_past.normalize(),
                                    wo.id
                                ),
                            )
                        }
                    } else {
                        let rc_cost = round_ccy(qty_past * bar_stock_unit_cost, eco.currency);
                        (
                            WipDisposition::ScrapWip,
                            past_wip_basis,
                            Decimal::ZERO,
                            qty_past,
                            rc_cost,
                            format!(
                                "In-flight subtractive WO '{}' cannot verify rework without closed 3D delta or rework routing; scrap {} unit(s)",
                                wo.id,
                                qty_past.normalize()
                            ),
                        )
                    };
                let combined_rationale = if qty_raw > Decimal::ZERO {
                    format!("{past_rat}; {raw_rationale}")
                } else {
                    past_rat.clone()
                };
                wip_split_result = Some(WorkOrderWipSplitResult {
                    affected_op_seq: split.affected_op_seq,
                    qty_past_affected_op: qty_past,
                    past_op_disposition: past_disp,
                    past_op_scrap_writeoff: past_scrap,
                    past_op_rework_cost: past_rework,
                    qty_raw_unstarted: qty_raw,
                    raw_unstarted_disposition: StockDisposition::UseAsIs,
                    replacement_bar_stock_qty: repl_qty,
                    replacement_bar_stock_cost: repl_cost,
                    past_op_rationale: past_rat,
                    raw_unstarted_rationale: raw_rationale,
                });
                (past_disp, past_scrap, past_rework, combined_rationale)
            }
        } else if options.process_kind == ManufacturingProcessKind::AdditivePrint
            && impact_source == ImpactSource::PrimaryPart
            && shape_changed
            && !(matches!(wo.status, WorkOrderStatus::Planned | WorkOrderStatus::Released)
                && wip_balance.is_zero())
        {
            // Already-printed additive units with added material cannot be re-grown in place.
            let added = added_mm3.unwrap_or(0.0);
            if added > tol || eco.rework_cost_per_unit.is_none() {
                (
                    WipDisposition::ScrapWip,
                    scrap_basis,
                    Decimal::ZERO,
                    format!(
                        "Additive print WO '{}' cannot rework geometry delta in place (+{added:.1} mm³); scrap WIP balance {} and re-slice for rev '{}'",
                        wo.id, scrap_basis, eco.to_rev
                    ),
                )
            } else {
                let rc = eco.rework_cost_per_unit.unwrap_or(Decimal::ZERO);
                let est = round_ccy(rc * affected_units_for_rework, eco.currency);
                if scrap_basis.is_zero() || est < scrap_basis {
                    (
                        WipDisposition::ReworkInPlace,
                        Decimal::ZERO,
                        est,
                        format!(
                            "Post-process additive print WO '{}' in place to rev '{}' (rework {} < WIP basis {})",
                            wo.id, eco.to_rev, est, scrap_basis
                        ),
                    )
                } else {
                    (
                        WipDisposition::ScrapWip,
                        scrap_basis,
                        Decimal::ZERO,
                        format!(
                            "Additive post-processing cost ({}) >= sunk WIP ({}); scrap WO '{}'",
                            est, scrap_basis, wo.id
                        ),
                    )
                }
            }
        } else if matches!(wo.status, WorkOrderStatus::Planned | WorkOrderStatus::Released)
            && wip_balance.is_zero()
        {
            (
                WipDisposition::ReworkInPlace,
                Decimal::ZERO,
                Decimal::ZERO,
                format!(
                    "WO '{}' ({}) has no work in progress yet; switch its BOM and routing to rev '{}'",
                    wo.id,
                    work_order_status_words(wo.status),
                    eco.to_rev
                ),
            )
        } else if impact_source == ImpactSource::ConsumesChangedPart
            && issued_changed_qty <= Decimal::ZERO
        {
            (
                WipDisposition::ReworkInPlace,
                Decimal::ZERO,
                Decimal::ZERO,
                format!(
                    "Parent WO '{}' has zero uncompleted issued qty of changed component '{}'; re-peg component reservation to rev '{}' at $0 cost",
                    wo.id, eco.part_id, eco.to_rev
                ),
            )
        } else if let Some(rc) = eco.rework_cost_per_unit {
            let est_rework = round_ccy(rc * affected_units_for_rework, eco.currency);
            if scrap_basis.is_zero() || est_rework < scrap_basis {
                (
                    WipDisposition::ReworkInPlace,
                    Decimal::ZERO,
                    est_rework,
                    format!(
                        "Rework in-flight WO '{}' in place to rev '{}' (rework {} < WIP basis {})",
                        wo.id, eco.to_rev, est_rework, scrap_basis
                    ),
                )
            } else if impact_source == ImpactSource::ConsumesChangedPart {
                (
                    WipDisposition::ReworkInPlace,
                    scrap_basis,
                    Decimal::ZERO,
                    format!(
                        "Component rework cost ({}) >= issued component value ({}); replace issued '{}' in parent WO '{}' in place without scrapping parent WIP ({})",
                        est_rework, scrap_basis, eco.part_id, wo.id, wip_balance
                    ),
                )
            } else {
                (
                    WipDisposition::ScrapWip,
                    scrap_basis,
                    Decimal::ZERO,
                    format!(
                        "WIP rework cost ({}) >= sunk WIP balance ({}); scrap WO '{}' WIP",
                        est_rework, scrap_basis, wo.id
                    ),
                )
            }
        } else if impact_source == ImpactSource::ConsumesChangedPart {
            (
                WipDisposition::ReworkInPlace,
                scrap_basis,
                Decimal::ZERO,
                format!(
                    "WO '{}' ({}) replaces its issued '{}', which cannot be reworked; write off {} of that component and keep the order's {} of work in progress",
                    wo.id,
                    work_order_status_words(wo.status),
                    eco.part_id,
                    scrap_basis,
                    wip_balance
                ),
            )
        } else {
            (
                WipDisposition::ScrapWip,
                scrap_basis,
                Decimal::ZERO,
                format!(
                    "WO '{}' ({}) cannot be reworked to rev '{}'; scrap its work in progress ({})",
                    wo.id,
                    work_order_status_words(wo.status),
                    eco.to_rev,
                    scrap_basis
                ),
            )
        };

    AffectedWorkOrder {
        work_order_id: wo.id.clone(),
        plant: wo.plant.clone(),
        part_id: wo.part_id.clone(),
        current_revision: wo.revision.clone(),
        status: wo.status,
        wbs_id: wo.wbs_id.clone(),
        impact_source,
        planned_qty: wo.planned_qty.value,
        remaining_qty,
        wip_balance,
        currency: eco.currency,
        recommended_disposition: disposition,
        scrap_writeoff,
        rework_cost,
        rationale,
        process_kind: options.process_kind,
        geometry_added_mm3: added_mm3,
        geometry_removed_mm3: removed_mm3,
        wip_split: wip_split_result,
    }
}

// ============================================================================
// 8. Subtractive CNC ECO Stop-Work Hold & NC-Stale Identification
// ============================================================================

/// Reference to a shop-floor CNC / NC program (G-code / CAM post) tied to a part revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NcProgramRef {
    pub program_id: String,
    pub part_id: PartId,
    pub revision: Revision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_center_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
}

/// Actionable shop-floor Stop-Work Hold directive for an impacted open work order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderStopWorkHold {
    pub work_order_id: WorkOrderId,
    pub plant: PlantId,
    pub part_id: PartId,
    pub current_revision: Revision,
    pub target_revision: Revision,
    pub status: WorkOrderStatus,
    pub stop_work_hold: bool,
    pub nc_stale: bool,
    pub requires_cam_reprogram: bool,
    pub recommended_disposition: WipDisposition,
    pub reason: String,
}

/// Stale NC / G-code program flagged for CAM regeneration and operator lockout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleNcProgramFlag {
    pub program_id: String,
    pub part_id: PartId,
    pub program_revision: Revision,
    pub target_revision: Revision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_center_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_seq: Option<u32>,
    pub affected_work_orders: Vec<WorkOrderId>,
    pub reason: String,
}

/// Aggregated shop-floor Stop-Work Hold & Stale NC Program impact for a subtractive rev change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtractiveEcoShopFloorImpact {
    pub eco_id: EcoId,
    pub part_id: PartId,
    pub from_rev: Revision,
    pub to_rev: Revision,
    pub process_kind: ManufacturingProcessKind,
    pub shape_changed: bool,
    pub adds_material: bool,
    pub removes_material: bool,
    pub stop_work_holds: Vec<WorkOrderStopWorkHold>,
    pub stale_nc_programs: Vec<StaleNcProgramFlag>,
}

/// Identifies every open work order requiring a `Stop-Work Hold` and every NC/CAM program
/// requiring an `NC Stale` flag when a subtractive CNC revision change modifies solid geometry
/// or supersedes an open manufacturing revision.
pub fn identify_subtractive_stop_work_and_stale_nc(
    eco: &Eco,
    report: &BlastRadiusReport,
    nc_programs: &[NcProgramRef],
) -> SubtractiveEcoShopFloorImpact {
    let added_mm3 = report
        .geometry
        .as_ref()
        .and_then(|g| g.added_mm3)
        .unwrap_or(0.0);
    let removed_mm3 = report
        .geometry
        .as_ref()
        .and_then(|g| g.removed_mm3)
        .unwrap_or(0.0);
    let adds_material = added_mm3 > DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3;
    let removes_material = removed_mm3 > DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3;
    let shape_changed = report
        .geometry
        .as_ref()
        .map(|g| g.shape_changed)
        .unwrap_or_else(|| report.from_rev != report.to_rev);

    let is_subtractive = report.process_kind == ManufacturingProcessKind::SubtractiveCnc
        || report
            .affected_work_orders
            .iter()
            .any(|wo| wo.process_kind == ManufacturingProcessKind::SubtractiveCnc);

    let mut stop_work_holds = Vec::new();
    let mut held_wo_ids = Vec::new();

    for wo in &report.affected_work_orders {
        if !wo.status.is_open_for_scheduling() {
            continue;
        }
        let wo_subtractive = is_subtractive || wo.process_kind == ManufacturingProcessKind::SubtractiveCnc;
        let rev_stale = wo.current_revision != report.to_rev;
        let disposition_halts = wo.recommended_disposition != WipDisposition::ContinueOldRev;
        let requires_hold = wo_subtractive
            && rev_stale
            && (shape_changed
                || disposition_halts
                || eco.interchangeability != Interchangeability::DropIn);

        if !requires_hold {
            continue;
        }

        let nc_stale = wo_subtractive && (shape_changed || adds_material || removes_material);
        let reason = if adds_material {
            format!(
                "Stop work on WO '{}' ({}) for {}: rev {} has {:.1} mm³ more material than rev {}, so parts already cut cannot become rev {}, and the NC program is out of date",
                wo.work_order_id,
                work_order_status_words(wo.status),
                eco.id,
                report.to_rev,
                added_mm3,
                report.from_rev,
                report.to_rev
            )
        } else if removes_material {
            format!(
                "Stop work on WO '{}' ({}) for {}: rev {} removes {:.1} mm³ from rev {}; hold it until the NC program is updated to rev {}",
                wo.work_order_id,
                work_order_status_words(wo.status),
                eco.id,
                report.to_rev,
                removed_mm3,
                report.from_rev,
                report.to_rev
            )
        } else {
            format!(
                "Stop work on WO '{}' ({}) for {}: rev {} replaces rev {}; check the NC program, then {}",
                wo.work_order_id,
                work_order_status_words(wo.status),
                eco.id,
                report.to_rev,
                report.from_rev,
                wip_disposition_words(wo.recommended_disposition)
            )
        };

        held_wo_ids.push(wo.work_order_id.clone());
        stop_work_holds.push(WorkOrderStopWorkHold {
            work_order_id: wo.work_order_id.clone(),
            plant: wo.plant.clone(),
            part_id: wo.part_id.clone(),
            current_revision: wo.current_revision.clone(),
            target_revision: report.to_rev.clone(),
            status: wo.status,
            stop_work_hold: true,
            nc_stale,
            requires_cam_reprogram: nc_stale,
            recommended_disposition: wo.recommended_disposition,
            reason,
        });
    }

    let mut stale_nc_programs = Vec::new();
    if is_subtractive && (shape_changed || adds_material || removes_material) {
        for prog in nc_programs {
            if prog.part_id != report.part_id || prog.revision == report.to_rev {
                continue;
            }
            let reason = if adds_material {
                format!(
                    "NC STALE ({}): program '{}' targets rev {} but rev {} adds {:.1} mm³; lock out machine DNC until CAM reposted",
                    eco.id, prog.program_id, prog.revision, report.to_rev, added_mm3
                )
            } else {
                format!(
                    "NC STALE ({}): program '{}' targets rev {} superseded by rev {}; repost CAM toolpath before resuming production",
                    eco.id, prog.program_id, prog.revision, report.to_rev
                )
            };
            stale_nc_programs.push(StaleNcProgramFlag {
                program_id: prog.program_id.clone(),
                part_id: prog.part_id.clone(),
                program_revision: prog.revision.clone(),
                target_revision: report.to_rev.clone(),
                work_center_id: prog.work_center_id.clone(),
                op_seq: prog.op_seq,
                affected_work_orders: held_wo_ids.clone(),
                reason,
            });
        }
    }

    SubtractiveEcoShopFloorImpact {
        eco_id: eco.id.clone(),
        part_id: report.part_id.clone(),
        from_rev: report.from_rev.clone(),
        to_rev: report.to_rev.clone(),
        process_kind: report.process_kind,
        shape_changed,
        adds_material,
        removes_material,
        stop_work_holds,
        stale_nc_programs,
    }
}


fn work_order_status_words(status: WorkOrderStatus) -> &'static str {
    match status {
        WorkOrderStatus::Planned => "planned",
        WorkOrderStatus::Released => "released",
        WorkOrderStatus::Kitted => "kitted",
        WorkOrderStatus::InProgress => "in progress",
        WorkOrderStatus::Completed => "completed",
        WorkOrderStatus::Closed => "closed",
    }
}

fn interchangeability_words(interchangeability: &Interchangeability) -> String {
    match interchangeability {
        Interchangeability::DropIn => "a drop-in replacement".to_string(),
        Interchangeability::AdapterRequired(kit) => format!("fits with adapter kit {kit}"),
        Interchangeability::NonInterchangeable => "not interchangeable".to_string(),
    }
}

fn wip_disposition_words(disposition: WipDisposition) -> &'static str {
    match disposition {
        WipDisposition::ContinueOldRev => "finish it on the old revision",
        WipDisposition::ReworkInPlace => "rework it in place",
        WipDisposition::ScrapWip => "scrap its work in progress",
    }
}

fn project_words(wbs: Option<&WbsId>) -> String {
    match wbs {
        Some(wbs) => format!("project {wbs}"),
        None => "no project".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eco::EcoStatus;
    use bomcad_erp_core::CompanyCode;
    use chrono::{NaiveDate, Utc};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn subtractive_rev_change_flags_open_wos_for_stop_work_hold_and_stale_nc_programs() {
        let part = PartId::new("BRKT-7075");
        let eco = Eco {
            id: EcoId::new("ECO-2026-042"),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("P-US01"),
            part_id: part.clone(),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "Thicken boss wall +2mm".into(),
            description: "Adds solid boss material on subtractive CNC bracket".into(),
            reason: EcoReason::DesignImprovement,
            interchangeability: Interchangeability::NonInterchangeable,
            status: EcoStatus::Analyzed,
            wbs_id: None,
            effective_date: d(2026, 4, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Decimal::from(100),
            after_unit_cost: Decimal::from(105),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
            blast_radius: None,
            drafted_by: "eng-1".into(),
            drafted_at: Utc::now(),
            analyzed_by: None,
            analyzed_at: None,
            submitted_by: None,
            submitted_at: None,
            approved_by: None,
            approved_at: None,
            implemented_by: None,
            implemented_at: None,
            rejected_by: None,
            rejected_at: None,
            rejection_reason: None,
        };

        let report = BlastRadiusReport {
            part_id: part.clone(),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            wbs_id: None,
            process_kind: ManufacturingProcessKind::SubtractiveCnc,
            geometry: Some(GeometryDelta {
                shape_changed: true,
                same_count: 0,
                remeshed_count: 0,
                moved_count: 0,
                changed_count: 1,
                added_count: 0,
                removed_count: 0,
                changed_solids: vec!["BRKT-7075".into()],
                moved_solids: vec![],
                added_solids: vec![],
                removed_solids: vec![],
                remeshed_solids: vec![],
                added_mm3: Some(1250.0),
                removed_mm3: Some(0.0),
                precision_mm3: 0.1,
                surface_moved_mm: 2.0,
                moved_mm: 2.0,
                mesh_mm: 0.05,
                size_before: None,
                size_after: None,
                summary_text: "boss thickened +2mm".into(),
                solids: vec![],
                computed_solids: 1,
                compare_ms: 1.0,
            }),
            bom_diff: compute_bom_diff(&[], &[]),
            affected_stock: vec![],
            affected_po_lines: vec![],
            affected_work_orders: vec![
                AffectedWorkOrder {
                    work_order_id: WorkOrderId::new("WO-OPEN-1"),
                    plant: PlantId::new("P-US01"),
                    part_id: part.clone(),
                    current_revision: Revision::new("A"),
                    status: WorkOrderStatus::InProgress,
                    wbs_id: None,
                    impact_source: ImpactSource::PrimaryPart,
                    planned_qty: Decimal::from(20),
                    remaining_qty: Decimal::from(15),
                    wip_balance: Decimal::from(900),
                    currency: Currency::USD,
                    recommended_disposition: WipDisposition::ScrapWip,
                    scrap_writeoff: Decimal::from(900),
                    rework_cost: Decimal::ZERO,
                    rationale: SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON.into(),
                    process_kind: ManufacturingProcessKind::SubtractiveCnc,
                    geometry_added_mm3: Some(1250.0),
                    geometry_removed_mm3: Some(0.0),
                    wip_split: None,
                },
                AffectedWorkOrder {
                    work_order_id: WorkOrderId::new("WO-DONE-2"),
                    plant: PlantId::new("P-US01"),
                    part_id: part.clone(),
                    current_revision: Revision::new("A"),
                    status: WorkOrderStatus::Completed,
                    wbs_id: None,
                    impact_source: ImpactSource::PrimaryPart,
                    planned_qty: Decimal::from(10),
                    remaining_qty: Decimal::ZERO,
                    wip_balance: Decimal::ZERO,
                    currency: Currency::USD,
                    recommended_disposition: WipDisposition::ContinueOldRev,
                    scrap_writeoff: Decimal::ZERO,
                    rework_cost: Decimal::ZERO,
                    rationale: "already completed".into(),
                    process_kind: ManufacturingProcessKind::SubtractiveCnc,
                    geometry_added_mm3: Some(1250.0),
                    geometry_removed_mm3: Some(0.0),
                    wip_split: None,
                },
            ],
            financial_impact: FinancialImpact {
                currency: Currency::USD,
                scrap_writeoff: Decimal::from(900),
                rework_cost: Decimal::ZERO,
                po_exposure: Decimal::ZERO,
                po_amendment_cost_delta: Decimal::ZERO,
                unit_cost_delta: Decimal::from(5),
                total_transition_cost: Decimal::from(900),
                total_financial_exposure: Decimal::from(900),
            },
            customer_change_order_delta: None,
        };

        let nc_programs = vec![
            NcProgramRef {
                program_id: "O04201-REV-A".into(),
                part_id: part.clone(),
                revision: Revision::new("A"),
                work_center_id: Some("VF-2SS".into()),
                op_seq: Some(10),
                file_path: Some("nc/BRKT-7075_RevA_Op10.nc".into()),
            },
            NcProgramRef {
                program_id: "O04201-REV-B".into(),
                part_id: part,
                revision: Revision::new("B"),
                work_center_id: Some("VF-2SS".into()),
                op_seq: Some(10),
                file_path: Some("nc/BRKT-7075_RevB_Op10.nc".into()),
            },
        ];

        let impact = report.identify_stop_work_and_stale_nc(&eco, &nc_programs);
        assert!(impact.shape_changed);
        assert!(impact.adds_material);
        assert_eq!(impact.stop_work_holds.len(), 1);
        assert_eq!(impact.stop_work_holds[0].work_order_id, WorkOrderId::new("WO-OPEN-1"));
        assert!(impact.stop_work_holds[0].stop_work_hold);
        assert!(impact.stop_work_holds[0].nc_stale);
        assert!(impact.stop_work_holds[0].requires_cam_reprogram);

        assert_eq!(impact.stale_nc_programs.len(), 1);
        assert_eq!(impact.stale_nc_programs[0].program_id, "O04201-REV-A");
        assert_eq!(
            impact.stale_nc_programs[0].affected_work_orders,
            vec![WorkOrderId::new("WO-OPEN-1")]
        );
    }
}
