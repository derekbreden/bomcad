//! Copilot 1 — Shortage / Reschedule + Real 3D Substitute Fit Copilot.
//!
//! Analyzes live [`bomcad_mrp::MrpOutput`] shortages and past-due exceptions, runs real branchable
//! [`bomcad_mrp::WhatIfScenario`] simulations (expedite PO, cross-plant intercompany STO rescue,
//! and BOM substitute swaps), verifies every candidate substitute physically in 3D via real
//! [`bomcad_fit::measure`], automatically disqualifies any clashing substitute (recording exact
//! negative `gap_mm` and `interference_mm3`), and enqueues only geometrically verified proposals
//! into [`ApprovalQueue`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_configurator::FitCheckSpec;
use bomcad_erp_core::contracts::{ProposalRecord, ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, ErpError, ErpResult, EventFilter, EventStore, Money, PartId,
    PlantId, Role, StorageLocation, Unit, VendorId,
};
use bomcad_fit::{CONTACT_RESIDUE_MM3, Kind, Meant, Options as FitOptions, State};
use bomcad_mrp::{
    ApsConfig, ApsSchedule, BomChangeDelta, LotSizingRule, MakeOrBuy, MakeOrBuyV2, MrpDiff,
    MrpException, MrpExceptionKind, MrpInput, MrpOutput, MrpPart, MrpPartV2, MrpV2Input,
    WhatIfDelta, WhatIfScenario, apply_what_if_deltas_v2, run_mrp, run_mrp_v2,
    run_what_if_v2_diff_with_aps,
};
use bomcad_query::Prepared;
use bomcad_scene::Scene;

use crate::proposal_bus::{ProposalBus, StageProposalRequest, VerificationContext};
use crate::queue::{
    ApprovalProposal, ApprovalQueue, CopilotKind, DraftPoSpec, ProposalAction, ProposalRequest,
    ProposalSeverity,
};

/// 3D mating fit specification for checking a candidate substitute component against its assembly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubstituteFitSpec {
    pub spec_id: String,
    pub name: String,
    /// Solid name(s) representing the candidate substitute part (`side a`).
    pub substitute_solids: Vec<String>,
    /// Solid name(s) representing the mating housing/enclosure/bracket (`side b`).
    pub mating_solids: Vec<String>,
    /// Minimum required clearance in mm (positive = clearance, negative = intentional press fit).
    pub min_gap_mm: f64,
    /// Optional upper clearance bound in mm (e.g. for fixed/sliding fits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_gap_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_dir: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub travel_mm: Option<f64>,
}

impl SubstituteFitSpec {
    pub fn clearance(
        spec_id: impl Into<String>,
        name: impl Into<String>,
        substitute_solid: impl Into<String>,
        mating_solid: impl Into<String>,
        min_gap_mm: f64,
    ) -> Self {
        Self {
            spec_id: spec_id.into(),
            name: name.into(),
            substitute_solids: vec![substitute_solid.into()],
            mating_solids: vec![mating_solid.into()],
            min_gap_mm,
            max_gap_mm: None,
            pull_dir: None,
            travel_mm: None,
        }
    }

    pub fn with_max_gap(mut self, max_gap_mm: f64) -> Self {
        self.max_gap_mm = Some(max_gap_mm);
        self
    }

    pub fn with_pull(mut self, pull_dir: [f64; 3]) -> Self {
        self.pull_dir = Some(pull_dir);
        self
    }

    pub fn from_configurator_spec(spec: &FitCheckSpec) -> Self {
        Self {
            spec_id: spec.id.clone(),
            name: spec.name.clone(),
            substitute_solids: spec.side_a.clone(),
            mating_solids: spec.side_b.clone(),
            min_gap_mm: spec.min_gap_mm,
            max_gap_mm: spec.max_gap_mm,
            pull_dir: spec.pull_dir,
            travel_mm: None,
        }
    }
}

/// Measured 3D fit result returned by real [`bomcad_fit::measure`] for a single mating pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubstituteFitMeasurement {
    pub spec_id: String,
    pub name: String,
    pub substitute_solids: Vec<String>,
    pub mating_solids: Vec<String>,
    pub passed: bool,
    pub fit_state: String,
    pub gap_mm: f64,
    pub interference_mm3: f64,
    pub min_gap_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_gap_mm: Option<f64>,
    pub summary: String,
    pub reasons: Vec<String>,
}

/// Candidate substitute component submitted to the Shortage Copilot for 3D fit + What-If MRP vetting.
#[derive(Debug, Clone)]
pub struct SubstituteCandidate {
    pub substitute_part_id: PartId,
    pub replaces_part_id: PartId,
    /// Optional parent assembly where `substitute_part_id` replaces `replaces_part_id`.
    /// When `None`, inferred automatically from `mrp_input.bom_edges`.
    pub parent_part_id: Option<PartId>,
    pub description: String,
    pub vendor_id: VendorId,
    pub unit: Unit,
    pub unit_cost: Decimal,
    pub currency: Currency,
    pub fx_rate_to_functional: Decimal,
    pub lead_days: u32,
    pub initial_stock: Decimal,
    /// Closed watertight 3D assembly [`Scene`] mounting the candidate substitute into its mating parts.
    pub assembly_scene: Scene,
    /// Mating fit checks verified via real `bomcad-fit`.
    pub fit_specs: Vec<SubstituteFitSpec>,
}

/// Cross-plant unrestricted stock available for an intercompany/inter-plant STO rescue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossPlantStockOption {
    pub from_company: CompanyCode,
    pub from_plant: PlantId,
    pub from_storage_location: StorageLocation,
    pub to_storage_location: StorageLocation,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub available_qty: Decimal,
    pub unit: Unit,
    pub transit_working_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub transfer_cost_per_unit: Decimal,
    pub currency: Currency,
}

/// Vendor expedite option reducing lead time for an existing shortage component.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpediteOption {
    pub part_id: PartId,
    pub vendor_id: VendorId,
    pub description: String,
    pub unit: Unit,
    pub expedited_lead_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub expedited_unit_price: Decimal,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
}

/// Complete input bundle for running the Shortage / Reschedule + 3D Substitute Fit Copilot.
#[derive(Debug, Clone)]
pub struct ShortageCopilotRequest {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub functional_currency: Currency,
    pub mrp_input: MrpInput,
    /// Optional pre-computed live [`MrpOutput`]; computed via `run_mrp` if omitted.
    pub baseline_mrp: Option<MrpOutput>,
    /// Optional finite-capacity APS configuration passed into every `WhatIfScenario`.
    pub aps_config: Option<ApsConfig>,
    pub cross_plant_options: Vec<CrossPlantStockOption>,
    pub expedite_options: Vec<ExpediteOption>,
    pub substitute_candidates: Vec<SubstituteCandidate>,
    pub fit_options: Option<FitOptions>,
}

/// Full geometric + MRP evaluation of a single candidate substitute component.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubstituteEvaluation {
    pub substitute_part_id: PartId,
    pub replaces_part_id: PartId,
    pub parent_part_id: Option<PartId>,
    pub geometry_verified: bool,
    pub worst_gap_mm: f64,
    pub total_interference_mm3: f64,
    pub fit_checks: Vec<SubstituteFitMeasurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp_diff: Option<MrpDiff>,
    pub delivery_recovery_days: i64,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_delta: Decimal,
}

/// Structured summary returned by [`run_shortage_copilot`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortageCopilotReport {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub shortages_analyzed: usize,
    pub verified_substitutes: Vec<SubstituteEvaluation>,
    pub rejected_substitutes: Vec<SubstituteEvaluation>,
    pub proposals: Vec<ApprovalProposal>,
}

/// Real 3D geometry verification output from [`evaluate_substitute_geometry`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubstituteGeometryEvaluation {
    pub passed: bool,
    pub worst_gap_mm: f64,
    pub total_interference_mm3: f64,
    pub fit_checks: Vec<SubstituteFitMeasurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
}

/// Evaluates ALL explicit [`SubstituteFitSpec`] mating pairs PLUS an automatic all-pairs
/// AABB-filtered interference sweep across every solid in `scene` using real [`bomcad_fit::measure`].
pub fn evaluate_substitute_geometry(
    scene: &Scene,
    fit_specs: &[SubstituteFitSpec],
    fit_options: Option<&FitOptions>,
) -> ErpResult<SubstituteGeometryEvaluation> {
    let default_opts = FitOptions {
        band_mm: None,
        max_edge_mm: 5.0,
        budget: 24_000,
        travel_limit_mm: None,
    };
    let opts = fit_options.unwrap_or(&default_opts);
    let prepared = Prepared::new(Arc::new(scene.clone()));

    let mut fit_checks = Vec::with_capacity(fit_specs.len());
    let mut covered_pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
    for spec in fit_specs {
        let (m, side_a, side_b) = measure_pair_prepared_with_indices(&prepared, spec, opts)?;
        for &a in &side_a {
            for &b in &side_b {
                let pair = if a < b { (a, b) } else { (b, a) };
                covered_pairs.insert(pair);
            }
        }
        fit_checks.push(m);
    }

    let solid_names = prepared.names();
    let n_solids = solid_names.len();
    let all_indices: Vec<usize> = (0..n_solids).collect();
    for i in 0..n_solids {
        let Some([lo_a, hi_a]) = prepared.bounds(i) else {
            continue;
        };
        for j in (i + 1)..n_solids {
            if covered_pairs.contains(&(i, j)) {
                continue;
            }
            let Some([lo_b, hi_b]) = prepared.bounds(j) else {
                continue;
            };
            const AABB_EPS_MM: f64 = 1e-6;
            let aabb_strictly_overlaps = (0..3)
                .all(|k| lo_a[k] < hi_b[k] - AABB_EPS_MM && lo_b[k] < hi_a[k] - AABB_EPS_MM);
            if !aabb_strictly_overlaps {
                continue;
            }

            let around: Vec<usize> = all_indices
                .iter()
                .copied()
                .filter(|&id| id != i && id != j)
                .collect();
            let meant = Meant {
                kind: Kind::Clear,
                gap: Some([0.0, f64::INFINITY]),
                pull: None,
                travel: None,
            };
            let report = bomcad_fit::measure(&prepared, &[i], &[j], &around, &meant, opts).map_err(
                |e| {
                    ErpError::Validation(format!(
                        "bomcad-fit failed on auto interference check ('{}' vs '{}'): {e:#}",
                        solid_names[i], solid_names[j]
                    ))
                },
            )?;

            let interference_mm3 = report.interference_mm3.unwrap_or(0.0);
            let collides = interference_mm3 > CONTACT_RESIDUE_MM3
                || report.state == State::Cuts
                || report.volume_error.is_some();
            if collides {
                let name_i = solid_names[i].clone();
                let name_j = solid_names[j].clone();
                let gap_mm = match &report.least {
                    Some(least) => {
                        if report.state == State::Cuts && least.mm >= 0.0 {
                            -least.mm
                        } else {
                            least.mm
                        }
                    }
                    None => f64::NAN,
                };
                let fit_state = if report.volume_error.is_some() {
                    "unmeasured".to_string()
                } else {
                    "cuts".to_string()
                };
                fit_checks.push(SubstituteFitMeasurement {
                    spec_id: format!("auto_interference_{name_i}_vs_{name_j}"),
                    name: format!("Auto interference sweep: {name_i} vs {name_j}"),
                    substitute_solids: vec![name_i.clone()],
                    mating_solids: vec![name_j.clone()],
                    passed: false,
                    fit_state,
                    gap_mm,
                    interference_mm3,
                    min_gap_mm: 0.0,
                    max_gap_mm: None,
                    summary: report.summary_of(&name_i, &name_j),
                    reasons: report.reasons_of(&name_i, &name_j),
                });
            }
        }
    }

    let passed = !fit_checks.is_empty() && fit_checks.iter().all(|m| m.passed);
    let raw_worst_gap = fit_checks
        .iter()
        .map(|m| m.gap_mm)
        .fold(f64::INFINITY, f64::min);
    let worst_gap_mm = if raw_worst_gap.is_finite() {
        raw_worst_gap
    } else {
        0.0
    };
    let total_interference_mm3: f64 = fit_checks
        .iter()
        .map(|m| m.interference_mm3.max(0.0))
        .sum();

    let rejection_reason = if passed {
        None
    } else if fit_checks.is_empty() {
        Some("Rejected: no 3D fit specifications supplied".to_string())
    } else {
        let failing: Vec<String> = fit_checks
            .iter()
            .filter(|m| !m.passed)
            .map(|m| {
                format!(
                    "{}: state={} gap={:.3}mm (min {:.3}mm) interference={:.2}mm³",
                    m.name, m.fit_state, m.gap_mm, m.min_gap_mm, m.interference_mm3
                )
            })
            .collect();
        Some(format!(
            "Rejected by 3D bomcad-fit verification: {}",
            failing.join("; ")
        ))
    };

    Ok(SubstituteGeometryEvaluation {
        passed,
        worst_gap_mm,
        total_interference_mm3,
        fit_checks,
        rejection_reason,
    })
}

/// Runs real [`bomcad_fit::measure`] on a pair of solid groups inside `scene`.
pub fn measure_pair(
    scene: &Scene,
    spec: &SubstituteFitSpec,
    options: Option<&FitOptions>,
) -> ErpResult<SubstituteFitMeasurement> {
    let default_opts = FitOptions {
        band_mm: None,
        max_edge_mm: 5.0,
        budget: 24_000,
        travel_limit_mm: None,
    };
    let opts = options.unwrap_or(&default_opts);
    let prepared = Prepared::new(Arc::new(scene.clone()));
    measure_pair_prepared(&prepared, spec, opts)
}

fn measure_pair_prepared(
    prepared: &Prepared,
    spec: &SubstituteFitSpec,
    opts: &FitOptions,
) -> ErpResult<SubstituteFitMeasurement> {
    measure_pair_prepared_with_indices(prepared, spec, opts).map(|(m, _, _)| m)
}

fn measure_pair_prepared_with_indices(
    prepared: &Prepared,
    spec: &SubstituteFitSpec,
    opts: &FitOptions,
) -> ErpResult<(SubstituteFitMeasurement, Vec<usize>, Vec<usize>)> {
    if spec.substitute_solids.is_empty() || spec.mating_solids.is_empty() {
        return Err(ErpError::Validation(format!(
            "fit spec '{}' must specify solids on both substitute and mating sides",
            spec.spec_id
        )));
    }
    let side_a: Vec<usize> = spec
        .substitute_solids
        .iter()
        .map(|name| {
            prepared.one(name).map_err(|e| {
                ErpError::Validation(format!(
                    "substitute solid '{name}' not found in 3D scene for spec '{}': {e:#}",
                    spec.spec_id
                ))
            })
        })
        .collect::<ErpResult<Vec<_>>>()?;
    let side_b: Vec<usize> = spec
        .mating_solids
        .iter()
        .map(|name| {
            prepared.one(name).map_err(|e| {
                ErpError::Validation(format!(
                    "mating solid '{name}' not found in 3D scene for spec '{}': {e:#}",
                    spec.spec_id
                ))
            })
        })
        .collect::<ErpResult<Vec<_>>>()?;
    let around: Vec<usize> = (0..prepared.names().len())
        .filter(|id| !side_a.contains(id) && !side_b.contains(id))
        .collect();

    let kind = if spec.min_gap_mm < 0.0 {
        Kind::Press
    } else if spec.max_gap_mm.is_some() {
        Kind::Fixed
    } else {
        Kind::Clear
    };
    let meant = Meant {
        kind,
        gap: Some([spec.min_gap_mm, spec.max_gap_mm.unwrap_or(f64::INFINITY)]),
        pull: spec.pull_dir,
        travel: spec.travel_mm,
    };

    let report = bomcad_fit::measure(prepared, &side_a, &side_b, &around, &meant, opts).map_err(
        |e| {
            ErpError::Validation(format!(
                "bomcad-fit failed on '{}' ({:?} vs {:?}): {e:#}",
                spec.spec_id, spec.substitute_solids, spec.mating_solids
            ))
        },
    )?;

    let interference_mm3 = report.interference_mm3.unwrap_or(0.0);
    let gap_mm = match &report.least {
        Some(least) => {
            if report.state == State::Cuts && least.mm >= 0.0 {
                -least.mm
            } else {
                least.mm
            }
        }
        None => f64::NAN,
    };

    let (passed, fit_state) = classify_fit(spec, &report, gap_mm, interference_mm3);
    let a_label = spec.substitute_solids.join("+");
    let b_label = spec.mating_solids.join("+");

    Ok((
        SubstituteFitMeasurement {
            spec_id: spec.spec_id.clone(),
            name: spec.name.clone(),
            substitute_solids: spec.substitute_solids.clone(),
            mating_solids: spec.mating_solids.clone(),
            passed,
            fit_state,
            gap_mm,
            interference_mm3,
            min_gap_mm: spec.min_gap_mm,
            max_gap_mm: spec.max_gap_mm,
            summary: report.summary_of(&a_label, &b_label),
            reasons: report.reasons_of(&a_label, &b_label),
        },
        side_a,
        side_b,
    ))
}

fn classify_fit(
    spec: &SubstituteFitSpec,
    report: &bomcad_fit::FitReport,
    gap_mm: f64,
    interference_mm3: f64,
) -> (bool, String) {
    if report.volume_error.is_some() || !gap_mm.is_finite() {
        return (false, "unmeasured".to_string());
    }
    if report.state == State::Cuts
        || (spec.min_gap_mm >= 0.0 && interference_mm3 > CONTACT_RESIDUE_MM3)
    {
        return (false, "cuts".to_string());
    }
    match report.state {
        State::Fits => (true, "fits".to_string()),
        State::Tight => (false, "tight".to_string()),
        State::Loose => (false, "loose".to_string()),
        State::Cuts => (false, "cuts".to_string()),
        State::Unmeasured => {
            // Closed solids farther apart than the local contact band report exact surface
            // distance and interference_mm3 == Some(0.0).
            if report.interference_mm3 == Some(0.0) {
                if gap_mm >= spec.min_gap_mm
                    && spec.max_gap_mm.is_none_or(|hi| gap_mm <= hi)
                {
                    (true, "clear".to_string())
                } else if spec.max_gap_mm.is_some_and(|hi| gap_mm > hi) {
                    (false, "loose".to_string())
                } else {
                    (false, "tight".to_string())
                }
            } else {
                (false, "unmeasured".to_string())
            }
        }
    }
}

/// Runs the Shortage / Reschedule + 3D Substitute Fit Copilot against live MRP state and
/// enqueues all verified, human-approval-gated proposals into `queue`.
pub fn run_shortage_copilot(
    req: &ShortageCopilotRequest,
    queue: &mut ApprovalQueue,
    store: &dyn EventStore,
    actor: &Actor,
) -> ErpResult<ShortageCopilotReport> {
    let baseline_mrp = match &req.baseline_mrp {
        Some(m) => m.clone(),
        None => run_mrp(&req.mrp_input)?,
    };

    let shortage_exceptions: Vec<&MrpException> = baseline_mrp
        .exceptions
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                MrpExceptionKind::Shortage
                    | MrpExceptionKind::PastDue
                    | MrpExceptionKind::Expedite
                    | MrpExceptionKind::SafetyStockBreach
            )
        })
        .collect();

    // Group shortages by PartId to synthesize targeted remediation proposals per part.
    let mut shortage_by_part: BTreeMap<PartId, Vec<&MrpException>> = BTreeMap::new();
    for ex in &shortage_exceptions {
        shortage_by_part
            .entry(ex.part_id.clone())
            .or_default()
            .push(ex);
    }

    let part_map: BTreeMap<&PartId, &MrpPart> = req
        .mrp_input
        .parts
        .iter()
        .map(|p| (&p.part_id, p))
        .collect();

    let fit_opts = req.fit_options.clone().unwrap_or(FitOptions {
        band_mm: None,
        max_edge_mm: 5.0,
        budget: 24_000,
        travel_limit_mm: None,
    });

    let mut verified_substitutes = Vec::new();
    let mut rejected_substitutes = Vec::new();
    let mut proposals = Vec::new();
    let mut used_po_ids = collect_used_po_ids(&req.company, store, queue)?;

    for (shortage_part, exceptions) in &shortage_by_part {
        let proposals_before_part = proposals.len();
        let needed_qty = compute_shortage_qty(shortage_part, exceptions, &baseline_mrp);
        let earliest_due = exceptions
            .iter()
            .map(|e| e.date)
            .min()
            .unwrap_or(req.mrp_input.planning_date);
        let baseline_unit_cost = part_map
            .get(shortage_part)
            .map(|p| p.unit_cost)
            .unwrap_or(Decimal::ZERO);

        let mut part_rejected_subs: Vec<SubstituteEvaluation> = Vec::new();
        let mut part_verified_subs: Vec<(SubstituteEvaluation, &SubstituteCandidate, PartId, Decimal)> =
            Vec::new();

        // 1. Evaluate EVERY candidate 3D substitute via real `bomcad-fit` BEFORE running MRP swaps.
        for cand in req
            .substitute_candidates
            .iter()
            .filter(|c| &c.replaces_part_id == shortage_part)
        {
            let parent_edge = find_parent_bom_edge(
                &req.mrp_input,
                cand.parent_part_id.as_ref(),
                &cand.replaces_part_id,
            );
            let resolved_parent = cand
                .parent_part_id
                .clone()
                .or_else(|| parent_edge.map(|e| e.parent.clone()));
            let qty_per = parent_edge.map(|e| e.qty_per).unwrap_or(Decimal::ONE);

            let geom = evaluate_substitute_geometry(
                &cand.assembly_scene,
                &cand.fit_specs,
                Some(&fit_opts),
            )?;
            let geometry_verified = geom.passed;
            let worst_gap_mm = geom.worst_gap_mm;
            let total_interference_mm3 = geom.total_interference_mm3;
            let fit_checks = geom.fit_checks;

            if !geometry_verified {
                let reason = geom.rejection_reason.unwrap_or_else(|| {
                    format!(
                        "Substitute '{}' rejected: no 3D fit specifications supplied",
                        cand.substitute_part_id
                    )
                });
                let eval = SubstituteEvaluation {
                    substitute_part_id: cand.substitute_part_id.clone(),
                    replaces_part_id: cand.replaces_part_id.clone(),
                    parent_part_id: resolved_parent,
                    geometry_verified: false,
                    worst_gap_mm,
                    total_interference_mm3,
                    fit_checks,
                    rejection_reason: Some(reason),
                    mrp_diff: None,
                    delivery_recovery_days: 0,
                    cost_delta: Decimal::ZERO,
                };
                part_rejected_subs.push(eval.clone());
                rejected_substitutes.push(eval);
                continue;
            }

            // Geometrically verified! Run real branchable WhatIfScenario substituting this part.
            let Some(parent_id) = resolved_parent.clone() else {
                continue;
            };

            let mut aug_baseline = req.mrp_input.clone();
            if !aug_baseline
                .parts
                .iter()
                .any(|p| p.part_id == cand.substitute_part_id)
            {
                aug_baseline.parts.push(MrpPart {
                    part_id: cand.substitute_part_id.clone(),
                    plant: req.plant.clone(),
                    lead_days: cand.lead_days,
                    safety_stock: Decimal::ZERO,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: MakeOrBuy::Buy,
                    unit_cost: cand.unit_cost,
                });
            }
            if cand.initial_stock > Decimal::ZERO {
                *aug_baseline
                    .initial_stock
                    .entry(cand.substitute_part_id.clone())
                    .or_insert(Decimal::ZERO) += cand.initial_stock;
            }

            let mut scenario = WhatIfScenario::new(
                format!(
                    "sub-{}-for-{}",
                    cand.substitute_part_id, cand.replaces_part_id
                ),
                aug_baseline,
            )
            .change_bom(BomChangeDelta::SubstituteComponent {
                parent: parent_id.clone(),
                old_child: cand.replaces_part_id.clone(),
                new_child: cand.substitute_part_id.clone(),
                qty_per: None,
            });
            if let Some(aps) = &req.aps_config {
                scenario = scenario.with_aps(aps.clone());
            }

            let what_if = scenario.run()?;
            let (scen_input, _) = scenario.materialize();
            let recovery_days = compute_delivery_recovery_days(
                &scenario.baseline_mrp,
                &scen_input,
                &what_if.baseline_mrp,
                &what_if.scenario_mrp,
                what_if.baseline_aps.as_ref(),
                what_if.scenario_aps.as_ref(),
                None,
            );
            let cost_delta = what_if.diff.delta_spend;

            let eval = SubstituteEvaluation {
                substitute_part_id: cand.substitute_part_id.clone(),
                replaces_part_id: cand.replaces_part_id.clone(),
                parent_part_id: Some(parent_id.clone()),
                geometry_verified: true,
                worst_gap_mm,
                total_interference_mm3,
                fit_checks,
                rejection_reason: None,
                mrp_diff: Some(what_if.diff),
                delivery_recovery_days: recovery_days,
                cost_delta,
            };
            verified_substitutes.push(eval.clone());
            part_verified_subs.push((eval, cand, parent_id, qty_per));
        }

        // Enqueue ONLY geometrically verified substitute proposals (with rejected clash evidence attached).
        for (eval, cand, parent_id, qty_per) in part_verified_subs {
            let sub_order_qty = (needed_qty - cand.initial_stock).max(Decimal::ZERO);
            let draft_po = if sub_order_qty > Decimal::ZERO {
                let po_id = allocate_unique_po_id(
                    "PO-SUB",
                    &cand.substitute_part_id,
                    &req.plant,
                    &cand.vendor_id,
                    req.mrp_input.planning_date,
                    &mut used_po_ids,
                );
                Some(Box::new(DraftPoSpec {
                    po_id,
                    vendor_id: cand.vendor_id.clone(),
                    part_id: cand.substitute_part_id.clone(),
                    description: cand.description.clone(),
                    quantity: sub_order_qty,
                    unit: cand.unit,
                    unit_price: cand.unit_cost,
                    currency: cand.currency,
                    functional_currency: req.functional_currency,
                    fx_rate_to_functional: cand.fx_rate_to_functional,
                    needed_by: earliest_due,
                    lead_days: cand.lead_days,
                    expedite: false,
                }))
            } else {
                None
            };

            let severity = if eval.delivery_recovery_days > 0 {
                ProposalSeverity::High
            } else {
                ProposalSeverity::Warning
            };

            let evidence = serde_json::json!({
                "shortage_part_id": shortage_part,
                "shortage_qty": needed_qty.to_string(),
                "verified_substitute": &eval,
                "rejected_clashing_substitutes": &part_rejected_subs,
                "mrp_diff": &eval.mrp_diff,
                "delivery_recovery_days": eval.delivery_recovery_days,
                "cost_delta": eval.cost_delta.to_string(),
            });

            let prop = queue.propose(
                store,
                actor,
                ProposalRequest {
                    id: None,
                    copilot_kind: CopilotKind::ShortageReschedule,
                    company: req.company.clone(),
                    plant: Some(req.plant.clone()),
                    title: format!(
                        "3D-Verified Substitute Swap: {} -> {} on {}",
                        shortage_part, cand.substitute_part_id, parent_id
                    ),
                    summary: format!(
                        "Swap '{}' for 3D-verified substitute '{}' (min gap {:.3} mm, interference {:.2} mm³): recovers {} day(s) of schedule delay with cost delta {} {} ({} clashing substitute(s) auto-rejected).",
                        shortage_part,
                        cand.substitute_part_id,
                        eval.worst_gap_mm,
                        eval.total_interference_mm3,
                        eval.delivery_recovery_days,
                        eval.cost_delta,
                        cand.currency,
                        part_rejected_subs.len(),
                    ),
                    severity,
                    required_human_roles: vec![Role::Engineer],
                    evidence,
                    action_payload: ProposalAction::ApprovedSubstituteSwap {
                        parent_part_id: parent_id,
                        original_part_id: shortage_part.clone(),
                        substitute_part_id: cand.substitute_part_id.clone(),
                        plant: req.plant.clone(),
                        qty_per,
                        measured_min_gap_mm: eval.worst_gap_mm,
                        measured_interference_mm3: eval.total_interference_mm3,
                        cost_delta: eval.cost_delta,
                        delivery_recovery_days: eval.delivery_recovery_days,
                        draft_po,
                    },
                },
            )?;
            proposals.push(prop);
        }

        // 2. Evaluate Cross-Plant STO Rescue options via real branchable `WhatIfScenario`.
        // Enforce actor company/plant scope on every source plant before exposing cross-company stock.
        for opt in req.cross_plant_options.iter().filter(|o| {
            &o.part_id == shortage_part
                && o.available_qty > Decimal::ZERO
                && !(o.from_company == req.company && o.from_plant == req.plant)
                && actor.can_access_scope(&o.from_company, Some(&o.from_plant))
        }) {
            let rescue_qty = opt.available_qty.min(needed_qty);
            if rescue_qty <= Decimal::ZERO {
                continue;
            }
            let arrival_date = req
                .mrp_input
                .calendar
                .add_working_days(req.mrp_input.planning_date, i64::from(opt.transit_working_days));

            let mut scenario = WhatIfScenario::new(
                format!("sto-{}-to-{}-{}", opt.from_plant, req.plant, shortage_part),
                req.mrp_input.clone(),
            )
            .apply(WhatIfDelta::AdjustInitialStock {
                part_id: shortage_part.clone(),
                delta_qty: rescue_qty,
            });
            if let Some(aps) = &req.aps_config {
                scenario = scenario.with_aps(aps.clone());
            }

            let what_if = scenario.run()?;
            let (scen_input, _) = scenario.materialize();
            let recovery_days = compute_delivery_recovery_days(
                &scenario.baseline_mrp,
                &scen_input,
                &what_if.baseline_mrp,
                &what_if.scenario_mrp,
                what_if.baseline_aps.as_ref(),
                what_if.scenario_aps.as_ref(),
                Some(arrival_date),
            );
            let transfer_cost =
                Money::new(rescue_qty * opt.transfer_cost_per_unit, opt.currency).rounded();
            let net_cost_delta = what_if.diff.delta_spend + transfer_cost.amount;

            let sto_id = format!("STO-{}-{}-{}", opt.from_plant, req.plant, shortage_part);
            let evidence = serde_json::json!({
                "shortage_part_id": shortage_part,
                "shortage_qty": needed_qty.to_string(),
                "rescue_qty": rescue_qty.to_string(),
                "from_plant": opt.from_plant,
                "to_plant": req.plant,
                "arrival_date": arrival_date,
                "transfer_cost": transfer_cost,
                "net_cost_delta": net_cost_delta.to_string(),
                "delivery_recovery_days": recovery_days,
                "mrp_diff": &what_if.diff,
                "rejected_clashing_substitutes": &part_rejected_subs,
            });

            let prop = queue.propose(
                store,
                actor,
                ProposalRequest {
                    id: None,
                    copilot_kind: CopilotKind::ShortageReschedule,
                    company: req.company.clone(),
                    plant: Some(req.plant.clone()),
                    title: format!(
                        "Cross-Plant STO Rescue: {} {} of {} from {} -> {}",
                        rescue_qty, opt.unit, shortage_part, opt.from_plant, req.plant
                    ),
                    summary: format!(
                        "Transfer {} {} of '{}' from {}/{} to {} (transit {} wd, arrives {}): resolves {} shortage(s), recovers {} day(s), net cost delta {} {}.",
                        rescue_qty,
                        opt.unit,
                        shortage_part,
                        opt.from_company,
                        opt.from_plant,
                        req.plant,
                        opt.transit_working_days,
                        arrival_date,
                        what_if.diff.resolved_shortages.len(),
                        recovery_days,
                        net_cost_delta,
                        opt.currency,
                    ),
                    severity: ProposalSeverity::High,
                    required_human_roles: vec![Role::Planner, Role::Buyer],
                    evidence,
                    action_payload: ProposalAction::IntercompanySto {
                        sto_id,
                        from_company: opt.from_company.clone(),
                        from_plant: opt.from_plant.clone(),
                        from_storage_location: opt.from_storage_location.clone(),
                        to_company: req.company.clone(),
                        to_plant: req.plant.clone(),
                        to_storage_location: opt.to_storage_location.clone(),
                        part_id: shortage_part.clone(),
                        quantity: rescue_qty,
                        unit: opt.unit,
                        estimated_lead_days: opt.transit_working_days,
                        transfer_cost_per_unit: opt.transfer_cost_per_unit,
                        currency: opt.currency,
                    },
                },
            )?;
            proposals.push(prop);
        }

        // 3. Evaluate Expedite Vendor PO options via real branchable `WhatIfScenario`.
        for exp in req
            .expedite_options
            .iter()
            .filter(|e| &e.part_id == shortage_part)
        {
            let mut scenario = WhatIfScenario::new(
                format!("expedite-{}-{}", exp.part_id, exp.vendor_id),
                req.mrp_input.clone(),
            )
            .apply(WhatIfDelta::SetLeadTime {
                part_id: shortage_part.clone(),
                lead_days: exp.expedited_lead_days,
            });
            if let Some(aps) = &req.aps_config {
                scenario = scenario.with_aps(aps.clone());
            }

            let what_if = scenario.run()?;
            let (scen_input, _) = scenario.materialize();
            let recovery_days = compute_delivery_recovery_days(
                &scenario.baseline_mrp,
                &scen_input,
                &what_if.baseline_mrp,
                &what_if.scenario_mrp,
                what_if.baseline_aps.as_ref(),
                what_if.scenario_aps.as_ref(),
                None,
            );

            let unit_premium = exp.expedited_unit_price - baseline_unit_cost;
            let cost_delta = what_if.diff.delta_spend + (unit_premium * needed_qty);
            let po_id = allocate_unique_po_id(
                "PO-EXP",
                shortage_part,
                &req.plant,
                &exp.vendor_id,
                req.mrp_input.planning_date,
                &mut used_po_ids,
            );

            let evidence = serde_json::json!({
                "shortage_part_id": shortage_part,
                "shortage_qty": needed_qty.to_string(),
                "expedited_lead_days": exp.expedited_lead_days,
                "baseline_unit_cost": baseline_unit_cost.to_string(),
                "expedited_unit_price": exp.expedited_unit_price.to_string(),
                "cost_delta": cost_delta.to_string(),
                "delivery_recovery_days": recovery_days,
                "mrp_diff": &what_if.diff,
                "rejected_clashing_substitutes": &part_rejected_subs,
            });

            let prop = queue.propose(
                store,
                actor,
                ProposalRequest {
                    id: None,
                    copilot_kind: CopilotKind::ShortageReschedule,
                    company: req.company.clone(),
                    plant: Some(req.plant.clone()),
                    title: format!(
                        "Expedite PO: {} {} of {} from {} ({}d lead)",
                        needed_qty, exp.unit, shortage_part, exp.vendor_id, exp.expedited_lead_days
                    ),
                    summary: format!(
                        "Expedite {} {} of '{}' via vendor '{}' ({}d lead @ {} {}): resolves {} shortage(s), recovers {} day(s), cost delta {} {}.",
                        needed_qty,
                        exp.unit,
                        shortage_part,
                        exp.vendor_id,
                        exp.expedited_lead_days,
                        exp.expedited_unit_price,
                        exp.currency,
                        what_if.diff.resolved_shortages.len(),
                        recovery_days,
                        cost_delta,
                        exp.currency,
                    ),
                    severity: ProposalSeverity::High,
                    required_human_roles: vec![Role::Buyer, Role::Planner],
                    evidence,
                    action_payload: ProposalAction::DraftPo {
                        po_id,
                        vendor_id: exp.vendor_id.clone(),
                        part_id: shortage_part.clone(),
                        description: exp.description.clone(),
                        quantity: needed_qty,
                        unit: exp.unit,
                        unit_price: exp.expedited_unit_price,
                        currency: exp.currency,
                        functional_currency: req.functional_currency,
                        fx_rate_to_functional: exp.fx_rate_to_functional,
                        needed_by: earliest_due,
                        lead_days: exp.expedited_lead_days,
                        expedite: true,
                    },
                },
            )?;
            proposals.push(prop);
        }

        // 4. Fallback: if no substitute/STO/expedite option produced a proposal for this shortage,
        //    synthesize a baseline replenishment DraftPo or IntercompanySto from the part master
        //    so every actionable MRP shortage surfaces in the approval queue.
        if proposals.len() == proposals_before_part
            && let Some(part) = part_map.get(shortage_part)
        {
            match &part.make_or_buy {
                MakeOrBuy::Buy => {
                    let fallback_vendor = VendorId::new("V-PRIMARY");
                    let po_id = allocate_unique_po_id(
                        "PO-MRP",
                        shortage_part,
                        &req.plant,
                        &fallback_vendor,
                        req.mrp_input.planning_date,
                        &mut used_po_ids,
                    );
                    let evidence = serde_json::json!({
                        "shortage_part_id": shortage_part,
                        "shortage_qty": needed_qty.to_string(),
                        "needed_by": earliest_due,
                        "baseline_lead_days": part.lead_days,
                        "rejected_clashing_substitutes": &part_rejected_subs,
                    });
                    let prop = queue.propose(
                        store,
                        actor,
                        ProposalRequest {
                            id: None,
                            copilot_kind: CopilotKind::ShortageReschedule,
                            company: req.company.clone(),
                            plant: Some(req.plant.clone()),
                            title: format!(
                                "Replenishment Draft PO: {} EA of {} at {}",
                                needed_qty, shortage_part, req.plant
                            ),
                            summary: format!(
                                "Cover MRP shortage of {} EA for '{}' needed by {} (lead {}d, std cost {} {}).",
                                needed_qty,
                                shortage_part,
                                earliest_due,
                                part.lead_days,
                                part.unit_cost,
                                req.functional_currency,
                            ),
                            severity: ProposalSeverity::High,
                            required_human_roles: vec![Role::Buyer, Role::Planner],
                            evidence,
                            action_payload: ProposalAction::DraftPo {
                                po_id,
                                vendor_id: fallback_vendor,
                                part_id: shortage_part.clone(),
                                description: format!("MRP replenishment for {shortage_part}"),
                                quantity: needed_qty,
                                unit: Unit::Ea,
                                unit_price: part.unit_cost,
                                currency: req.functional_currency,
                                functional_currency: req.functional_currency,
                                fx_rate_to_functional: Decimal::ONE,
                                needed_by: earliest_due,
                                lead_days: part.lead_days,
                                expedite: true,
                            },
                        },
                    )?;
                    proposals.push(prop);
                }
                MakeOrBuy::Transfer { source_plant }
                    if actor.can_access_scope(&req.company, Some(source_plant)) =>
                {
                    let sto_id = format!("STO-MRP-{}-{}-{}", source_plant, req.plant, shortage_part);
                    let evidence = serde_json::json!({
                        "shortage_part_id": shortage_part,
                        "shortage_qty": needed_qty.to_string(),
                        "source_plant": source_plant,
                        "needed_by": earliest_due,
                        "rejected_clashing_substitutes": &part_rejected_subs,
                    });
                    let prop = queue.propose(
                        store,
                        actor,
                        ProposalRequest {
                            id: None,
                            copilot_kind: CopilotKind::ShortageReschedule,
                            company: req.company.clone(),
                            plant: Some(req.plant.clone()),
                            title: format!(
                                "Transfer STO: {} EA of {} from {} -> {}",
                                needed_qty, shortage_part, source_plant, req.plant
                            ),
                            summary: format!(
                                "Transfer {} EA of '{}' from {} to {} to cover MRP shortage due {}.",
                                needed_qty, shortage_part, source_plant, req.plant, earliest_due
                            ),
                            severity: ProposalSeverity::High,
                            required_human_roles: vec![Role::Planner, Role::Buyer],
                            evidence,
                            action_payload: ProposalAction::IntercompanySto {
                                sto_id,
                                from_company: req.company.clone(),
                                from_plant: source_plant.clone(),
                                from_storage_location: StorageLocation::new("FG01"),
                                to_company: req.company.clone(),
                                to_plant: req.plant.clone(),
                                to_storage_location: StorageLocation::new("RAW1"),
                                part_id: shortage_part.clone(),
                                quantity: needed_qty,
                                unit: Unit::Ea,
                                estimated_lead_days: part.lead_days,
                                transfer_cost_per_unit: Decimal::ZERO,
                                currency: req.functional_currency,
                            },
                        },
                    )?;
                    proposals.push(prop);
                }
                MakeOrBuy::Transfer { .. } | MakeOrBuy::Make => {}
            }
        }
    }

    Ok(ShortageCopilotReport {
        company: req.company.clone(),
        plant: req.plant.clone(),
        shortages_analyzed: shortage_by_part.len(),
        verified_substitutes,
        rejected_substitutes,
        proposals,
    })
}

fn find_parent_bom_edge<'a>(
    input: &'a MrpInput,
    explicit_parent: Option<&PartId>,
    child: &PartId,
) -> Option<&'a bomcad_mrp::BomEdge> {
    if let Some(parent) = explicit_parent {
        input
            .bom_edges
            .iter()
            .find(|e| &e.parent == parent && &e.child == child)
    } else {
        input.bom_edges.iter().find(|e| &e.child == child)
    }
}

fn compute_shortage_qty(
    part_id: &PartId,
    exceptions: &[&MrpException],
    baseline_mrp: &MrpOutput,
) -> Decimal {
    let planned_sum: Decimal = baseline_mrp
        .planned_orders
        .iter()
        .filter(|o| &o.part_id == part_id && o.start_date < baseline_mrp.planning_date)
        .map(|o| o.qty)
        .sum();
    if planned_sum > Decimal::ZERO {
        return planned_sum;
    }
    let exc_max = exceptions
        .iter()
        .map(|e| e.qty.abs())
        .fold(Decimal::ZERO, Decimal::max);
    if exc_max > Decimal::ZERO {
        exc_max
    } else {
        Decimal::ONE
    }
}

fn compute_delivery_recovery_days(
    baseline_input: &MrpInput,
    scenario_input: &MrpInput,
    base_mrp: &MrpOutput,
    scen_mrp: &MrpOutput,
    base_aps: Option<&ApsSchedule>,
    scen_aps: Option<&ApsSchedule>,
    min_supply_arrival: Option<NaiveDate>,
) -> i64 {
    let base_dates = compute_root_feasible_dates(baseline_input, base_mrp, base_aps);
    let scen_dates = compute_root_feasible_dates(scenario_input, scen_mrp, scen_aps);

    let mut all_ids: BTreeSet<&str> = BTreeSet::new();
    for d in &baseline_input.independent_demands {
        all_ids.insert(d.id.as_str());
    }

    let mut best_recovery = 0i64;
    for id in all_ids {
        let Some(&base_dt) = base_dates.get(id) else {
            continue;
        };
        let mut scen_dt = scen_dates.get(id).copied().unwrap_or(base_dt);
        if let Some(arrival) = min_supply_arrival
            && arrival > scen_dt
        {
            scen_dt = arrival;
        }
        let rec = (base_dt - scen_dt).num_days();
        if rec > best_recovery {
            best_recovery = rec;
        }
    }
    best_recovery
}

fn compute_root_feasible_dates(
    input: &MrpInput,
    mrp: &MrpOutput,
    aps: Option<&ApsSchedule>,
) -> BTreeMap<String, NaiveDate> {
    let plo_by_id: BTreeMap<&str, &bomcad_mrp::PlannedOrder> = mrp
        .planned_orders
        .iter()
        .map(|o| (o.id.as_str(), o))
        .collect();

    let mut result = BTreeMap::new();
    for dem in &input.independent_demands {
        let mut feasible = dem.due_date;
        for link in mrp.pegging_for_root_demand(&dem.id) {
            if let Some(plo) = plo_by_id.get(link.planned_order_id.as_str()) {
                if plo.start_date < input.planning_date {
                    let slip_wd = input
                        .calendar
                        .working_days_between(plo.start_date, input.planning_date);
                    let pushed = input.calendar.add_working_days(dem.due_date, slip_wd);
                    if pushed > feasible {
                        feasible = pushed;
                    }
                }
                if let Some(sched) = aps
                    && let Some(ctp) = sched.order_ctps.get(&plo.id)
                    && ctp.ctp_date > plo.due_date
                {
                    let cap_slip = (ctp.ctp_date - plo.due_date).num_days();
                    let pushed = if link.level == 0 {
                        ctp.ctp_date
                    } else {
                        dem.due_date + chrono::Duration::days(cap_slip)
                    };
                    if pushed > feasible {
                        feasible = pushed;
                    }
                }
            }
        }
        result.insert(dem.id.clone(), feasible);
    }
    result
}

fn sanitize_id_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch.to_ascii_uppercase());
            last_sep = false;
        } else if !last_sep && !out.is_empty() {
            out.push('_');
            last_sep = true;
        }
    }
    while out.ends_with('_') || out.ends_with('-') {
        out.pop();
    }
    while out.starts_with('_') || out.starts_with('-') {
        out.remove(0);
    }
    if out.is_empty() {
        "UNKNOWN".to_string()
    } else {
        out
    }
}

fn collect_used_po_ids(
    company: &CompanyCode,
    store: &dyn EventStore,
    queue: &ApprovalQueue,
) -> ErpResult<BTreeSet<String>> {
    let mut used = BTreeSet::new();
    let po_events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    })?;
    for ev in po_events {
        used.insert(ev.aggregate_id);
    }
    for prop in queue.list_for_company(company) {
        match prop.action_payload {
            ProposalAction::DraftPo { po_id, .. } => {
                used.insert(po_id);
            }
            ProposalAction::ApprovedSubstituteSwap {
                draft_po: Some(spec),
                ..
            } => {
                used.insert(spec.po_id);
            }
            _ => {}
        }
    }
    Ok(used)
}

fn allocate_unique_po_id(
    prefix: &str,
    part_id: &PartId,
    plant: &PlantId,
    vendor_id: &VendorId,
    planning_date: NaiveDate,
    used_po_ids: &mut BTreeSet<String>,
) -> String {
    let part_tok = sanitize_id_token(part_id.as_str());
    let plant_tok = sanitize_id_token(plant.as_str());
    let vendor_tok = sanitize_id_token(vendor_id.as_str());
    let date_tok = planning_date.format("%Y%m%d");
    let mut seq: u32 = 1;
    loop {
        let candidate =
            format!("{prefix}-{part_tok}-{plant_tok}-{vendor_tok}-{date_tok}-{seq:02}");
        if used_po_ids.insert(candidate.clone()) {
            return candidate;
        }
        seq += 1;
    }
}

// ============================================================================
// Wave 3 Honest Deterministic Shortage + 3D Fit Analyzer (Zero Fabrication!)
// ============================================================================

/// Real Purchasing Info Record (PIR) quantity price break sourced from master data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RealPirBreak {
    #[serde(with = "rust_decimal::serde::str")]
    pub min_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_time_days: Option<u32>,
}

/// Real vendor + PIR sourcing record for a specific part (NEVER `vendors.first()` or `"V-PRIMARY"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RealVendorSourcing {
    pub vendor_id: VendorId,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    pub lead_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub pir_breaks: Vec<RealPirBreak>,
}

impl RealVendorSourcing {
    /// Resolves the exact unit price, currency, and lead time for `order_qty` using real PIR tiers.
    pub fn resolve_for_qty(&self, order_qty: Decimal) -> (Decimal, Currency, u32) {
        let best = self
            .pir_breaks
            .iter()
            .filter(|b| order_qty >= b.min_qty && b.unit_price > Decimal::ZERO)
            .max_by_key(|b| b.min_qty);
        match best {
            Some(tier) => (
                tier.unit_price,
                tier.currency,
                tier.lead_time_days.unwrap_or(self.lead_days),
            ),
            None => (self.unit_cost, self.currency, self.lead_days),
        }
    }
}

/// Verified cross-plant excess UNRESTRICTED stock (strictly excluding `ProjectQStock`,
/// `Quarantine`, `Blocked`, `InTransit`, `AtSubcontractor`, and source plant's own requirements).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifiedCrossPlantExcess {
    pub from_company: CompanyCode,
    pub from_plant: PlantId,
    pub from_storage_location: StorageLocation,
    pub to_storage_location: StorageLocation,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub source_unrestricted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub source_reserved_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excess_available_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_project_q_qty: Decimal,
    pub unit: Unit,
    pub transit_working_days: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub transfer_cost_per_unit: Decimal,
    pub currency: Currency,
}

impl VerifiedCrossPlantExcess {
    /// Returns the provably transferable excess quantity (`<= source_unrestricted_qty - source_reserved_qty`).
    pub fn verified_excess_qty(&self) -> Decimal {
        let computed = (self.source_unrestricted_qty - self.source_reserved_qty).max(Decimal::ZERO);
        computed.min(self.excess_available_qty.max(Decimal::ZERO))
    }
}

/// Honest deterministic shortage analysis request (zero synthetic fabrication).
#[derive(Debug, Clone)]
pub struct DeterministicShortageRequest {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub functional_currency: Currency,
    pub mrp_input: MrpInput,
    pub baseline_mrp: Option<MrpOutput>,
    pub aps_config: Option<ApsConfig>,
    /// Authoritative per-part vendor/PIR sourcing (populated strictly from `ItemRecord` / `PurchaseOrder`).
    pub part_vendors: BTreeMap<PartId, RealVendorSourcing>,
    /// Verified excess unrestricted stock at donor plants (excluding `ProjectQStock` and donor demand).
    pub cross_plant_excess: Vec<VerifiedCrossPlantExcess>,
    /// Explicitly quoted vendor expedite options (NEVER synthesized as `lead/3` or `cost*1.12`).
    pub explicit_expedite_quotes: Vec<ExpediteOption>,
    /// Real catalog `approved_substitutes` or caller-supplied 3D candidates with real meshes/scenes.
    pub substitute_candidates: Vec<SubstituteCandidate>,
    pub fit_options: Option<FitOptions>,
    pub tenant_slug: Option<String>,
}

/// Multi-plant SAP PP MRP II + Finite-Capacity APS deterministic shortage analysis request.
///
/// Accepts full [`MrpV2Input`] (plant-isolated stock, `ProjectQStock`/`SalesOrderEStock`/
/// `SubcontractorOStock` segments, `SOBSL=30`/`40`/`50`, `RESB` reservations, `EORD`/`EQUK`,
/// `VFDAT`/`MHDRZ` batch shelf life, and per-plant calendars) plus optional [`ApsConfig`].
#[derive(Debug, Clone)]
pub struct DeterministicShortageV2Request {
    pub company: CompanyCode,
    pub plant: PlantId,
    /// When `true`, analyzes shortages across all plants accessible to `actor` (useful when
    /// caller omits an explicit plant filter); when `false`, focuses strictly on `plant`.
    pub scope_all_plants: bool,
    pub functional_currency: Currency,
    pub mrp_v2: MrpV2Input,
    pub baseline_mrp: Option<MrpOutput>,
    pub aps_config: Option<ApsConfig>,
    /// Authoritative per-part vendor/PIR sourcing (populated strictly from `ItemRecord` / `PurchaseOrder`).
    pub part_vendors: BTreeMap<PartId, RealVendorSourcing>,
    /// Verified excess unrestricted stock at donor plants (excluding `ProjectQStock` and donor demand).
    pub cross_plant_excess: Vec<VerifiedCrossPlantExcess>,
    /// Explicitly quoted vendor expedite options (NEVER synthesized as `lead/3` or `cost*1.12`).
    pub explicit_expedite_quotes: Vec<ExpediteOption>,
    /// Real catalog `approved_substitutes` or caller-supplied 3D candidates with real meshes/scenes.
    pub substitute_candidates: Vec<SubstituteCandidate>,
    pub fit_options: Option<FitOptions>,
    pub tenant_slug: Option<String>,
}

/// Deterministic remediation recommendation ready to be staged into [`ProposalBus`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortageRecommendation {
    pub idempotent_proposal_id: String,
    pub kind: String,
    pub part_id: PartId,
    pub title: String,
    pub summary: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub needed_qty: Decimal,
    pub delivery_recovery_days: i64,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_delta: Decimal,
    pub required_roles: Vec<Role>,
    pub payload: serde_json::Value,
}

/// Honest diagnostic for a real shortage that lacks configured vendor/PIR/substitute/excess stock.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnsourcedShortage {
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub needed_qty: Decimal,
    pub earliest_due: NaiveDate,
    pub reason: String,
}

/// Structured output returned by [`analyze_shortages_deterministic`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeterministicShortageReport {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub planning_date: NaiveDate,
    pub shortages_analyzed: usize,
    pub verified_substitutes: Vec<SubstituteEvaluation>,
    pub rejected_substitutes: Vec<SubstituteEvaluation>,
    pub recommendations: Vec<ShortageRecommendation>,
    pub unsourced_shortages: Vec<UnsourcedShortage>,
    #[serde(default)]
    pub staged_proposals: Vec<ProposalRecord>,
}

/// Pure, honest deterministic Shortage + 3D Fit Analyzer.
///
/// Hard honesty invariants:
/// - **Zero** synthetic `-ALT-FIT` / `-ALT-CLASH` generation when no approved substitutes exist.
/// - **Zero** hardcoded `volttrack_family()` / `soda_dispenser_family()` stubs.
/// - **Zero** invented `lead_time / 3` or `unit_cost * 1.12` fake expedite quotes.
/// - **Zero** `vendors.first()` or `"V-PRIMARY"` fallback vendors.
/// - **Zero** backwards cross-plant transfers (requires `from_plant != plant`, `verified_excess_qty() > 0`,
///   strictly excluding `ProjectQStock` and donor plant requirements, and actor scope on source plant).
/// - Deterministic idempotent proposal IDs so repeat runs never duplicate staged proposals.
pub fn analyze_shortages_deterministic(
    req: &DeterministicShortageRequest,
    actor: &Actor,
) -> ErpResult<DeterministicShortageReport> {
    let v2_req = DeterministicShortageV2Request {
        company: req.company.clone(),
        plant: req.plant.clone(),
        scope_all_plants: false,
        functional_currency: req.functional_currency,
        mrp_v2: req.mrp_input.to_v2(),
        baseline_mrp: req.baseline_mrp.clone(),
        aps_config: req.aps_config.clone(),
        part_vendors: req.part_vendors.clone(),
        cross_plant_excess: req.cross_plant_excess.clone(),
        explicit_expedite_quotes: req.explicit_expedite_quotes.clone(),
        substitute_candidates: req.substitute_candidates.clone(),
        fit_options: req.fit_options.clone(),
        tenant_slug: req.tenant_slug.clone(),
    };
    analyze_shortages_deterministic_v2(&v2_req, actor)
}

/// Multi-plant MRP II + Finite-Capacity APS deterministic Shortage + 3D Fit Analyzer.
///
/// Runs directly over [`MrpV2Input`] and optional [`ApsConfig`] via [`run_mrp_v2`] and
/// [`run_what_if_v2_diff_with_aps`] while strictly enforcing every zero-fabrication invariant.
pub fn analyze_shortages_deterministic_v2(
    req: &DeterministicShortageV2Request,
    actor: &Actor,
) -> ErpResult<DeterministicShortageReport> {
    let baseline_mrp = match &req.baseline_mrp {
        Some(m) => m.clone(),
        None => run_mrp_v2(&req.mrp_v2)?,
    };

    let shortage_exceptions: Vec<&MrpException> = baseline_mrp
        .exceptions
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                MrpExceptionKind::Shortage
                    | MrpExceptionKind::PastDue
                    | MrpExceptionKind::Expedite
                    | MrpExceptionKind::SafetyStockBreach
            )
        })
        .filter(|e| match &e.plant {
            Some(pl) => {
                if req.scope_all_plants {
                    actor.can_access_scope(&req.company, Some(pl))
                } else {
                    pl == &req.plant
                }
            }
            None => true,
        })
        .collect();

    let mut shortages = BTreeMap::new();
    for ex in shortage_exceptions {
        let plant = ex.plant.as_ref().unwrap_or(&req.plant);
        let key = bomcad_mrp::PlantPartKey {
            part_id: ex.part_id.clone(),
            plant_id: plant.clone(),
            segment: ex.segment.clone(),
        };
        if let Some(list) = baseline_mrp.md04_for_key(&key)
            && let Some(need) = list.firm_shortage()
        {
            shortages.insert(key, need);
        }
    }

    let part_map: BTreeMap<(&PartId, &PlantId), &MrpPartV2> = req
        .mrp_v2
        .parts
        .iter()
        .map(|p| ((&p.part_id, &p.plant), p))
        .collect();

    let fit_opts = req.fit_options.clone().unwrap_or(FitOptions {
        band_mm: None,
        max_edge_mm: 5.0,
        budget: 24_000,
        travel_limit_mm: None,
    });

    let date_tok = req.mrp_v2.planning_date.format("%Y%m%d").to_string();
    let co_tok = sanitize_id_token(req.company.as_str());

    let mut verified_substitutes = Vec::new();
    let mut rejected_substitutes = Vec::new();
    let mut recommendations = Vec::new();
    let mut unsourced_shortages = Vec::new();

    for (key, &(earliest_due, needed_qty)) in &shortages {
        let shortage_part = &key.part_id;
        let shortage_plant = &key.plant_id;
        let recs_before = recommendations.len();
        let baseline_unit_cost = part_map
            .get(&(shortage_part, shortage_plant))
            .copied()
            .or_else(|| {
                req.mrp_v2
                    .parts
                    .iter()
                    .find(|p| &p.part_id == shortage_part)
            })
            .map(|p| p.unit_cost)
            .unwrap_or(Decimal::ZERO);
        let part_tok = sanitize_id_token(shortage_part.as_str());
        let pl_tok = sanitize_id_token(shortage_plant.as_str());
        let plant_cal = req
            .mrp_v2
            .plant_calendars
            .get(shortage_plant)
            .unwrap_or(&req.mrp_v2.calendar);

        // 1. Evaluate ONLY real catalog/caller-supplied 3D substitute candidates via real `bomcad-fit`.
        let mut part_rejected = Vec::new();
        for cand in req
            .substitute_candidates
            .iter()
            .filter(|c| &c.replaces_part_id == shortage_part)
        {
            let parent_edge = find_parent_bom_edge_v2(
                &req.mrp_v2,
                shortage_plant,
                cand.parent_part_id.as_ref(),
                &cand.replaces_part_id,
            );
            let resolved_parent = cand
                .parent_part_id
                .clone()
                .or_else(|| parent_edge.as_ref().map(|(p, _)| p.clone()));
            let qty_per = parent_edge
                .as_ref()
                .map(|(_, q)| *q)
                .unwrap_or(Decimal::ONE);

            let geom = evaluate_substitute_geometry(
                &cand.assembly_scene,
                &cand.fit_specs,
                Some(&fit_opts),
            )?;

            if !geom.passed {
                let eval = SubstituteEvaluation {
                    substitute_part_id: cand.substitute_part_id.clone(),
                    replaces_part_id: cand.replaces_part_id.clone(),
                    parent_part_id: resolved_parent,
                    geometry_verified: false,
                    worst_gap_mm: geom.worst_gap_mm,
                    total_interference_mm3: geom.total_interference_mm3,
                    fit_checks: geom.fit_checks,
                    rejection_reason: geom.rejection_reason,
                    mrp_diff: None,
                    delivery_recovery_days: 0,
                    cost_delta: Decimal::ZERO,
                };
                part_rejected.push(eval.clone());
                rejected_substitutes.push(eval);
                continue;
            }

            let Some(parent_id) = resolved_parent.clone() else {
                continue;
            };

            let mut aug = req.mrp_v2.clone();
            if !aug
                .parts
                .iter()
                .any(|p| p.part_id == cand.substitute_part_id && &p.plant == shortage_plant)
            {
                aug.parts.push(MrpPartV2::new(
                    cand.substitute_part_id.clone(),
                    shortage_plant.clone(),
                    MakeOrBuyV2::Buy,
                    cand.lead_days,
                    cand.unit_cost,
                ));
            }
            if cand.initial_stock > Decimal::ZERO {
                *aug.plant_initial_stock
                    .entry((cand.substitute_part_id.clone(), shortage_plant.clone()))
                    .or_insert(Decimal::ZERO) += cand.initial_stock;
            }

            let deltas = [WhatIfDelta::BomChange(BomChangeDelta::SubstituteComponent {
                parent: parent_id.clone(),
                old_child: cand.replaces_part_id.clone(),
                new_child: cand.substitute_part_id.clone(),
                qty_per: None,
            })];
            let what_if = run_what_if_v2_diff_with_aps(
                format!("sub-{}-for-{}", cand.substitute_part_id, cand.replaces_part_id),
                &aug,
                req.aps_config.as_ref(),
                &deltas,
            )?;
            let mut scen_v2 = aug.clone();
            let mut scen_aps_cfg = req.aps_config.clone();
            apply_what_if_deltas_v2(&deltas, &mut scen_v2, &mut scen_aps_cfg);
            let recovery_days = compute_delivery_recovery_days_v2(
                &aug,
                &scen_v2,
                &what_if.baseline_mrp,
                &what_if.scenario_mrp,
                what_if.baseline_aps.as_ref(),
                what_if.scenario_aps.as_ref(),
                None,
            );
            let cost_delta = what_if.diff.delta_spend;

            let eval = SubstituteEvaluation {
                substitute_part_id: cand.substitute_part_id.clone(),
                replaces_part_id: cand.replaces_part_id.clone(),
                parent_part_id: Some(parent_id.clone()),
                geometry_verified: true,
                worst_gap_mm: geom.worst_gap_mm,
                total_interference_mm3: geom.total_interference_mm3,
                fit_checks: geom.fit_checks,
                rejection_reason: None,
                mrp_diff: Some(what_if.diff),
                delivery_recovery_days: recovery_days,
                cost_delta,
            };
            verified_substitutes.push(eval.clone());

            let sub_tok = sanitize_id_token(cand.substitute_part_id.as_str());
            let prop_id = format!("PROP-SH-SUB-{co_tok}-{pl_tok}-{part_tok}-{sub_tok}-{date_tok}");
            recommendations.push(ShortageRecommendation {
                idempotent_proposal_id: prop_id,
                kind: "bom_substitute".to_string(),
                part_id: shortage_part.clone(),
                title: format!(
                    "3D-Verified BOM Substitute: {} -> {} on {}",
                    shortage_part, cand.substitute_part_id, parent_id
                ),
                summary: format!(
                    "Swap '{}' for 3D-verified substitute '{}' (min gap {:.3} mm, interference {:.3} mm³): recovers {} day(s), cost delta {} {}.",
                    shortage_part,
                    cand.substitute_part_id,
                    eval.worst_gap_mm,
                    eval.total_interference_mm3,
                    eval.delivery_recovery_days,
                    eval.cost_delta,
                    cand.currency,
                ),
                needed_qty,
                delivery_recovery_days: recovery_days,
                cost_delta,
                required_roles: vec![Role::Engineer, Role::Admin],
                payload: serde_json::json!({
                    "parent_part_id": parent_id,
                    "original_part_id": shortage_part,
                    "substitute_part_id": cand.substitute_part_id,
                    "plant": shortage_plant,
                    "qty_per": qty_per.to_string(),
                    "measured_min_gap_mm": eval.worst_gap_mm,
                    "measured_interference_mm3": eval.total_interference_mm3,
                    "vendor_id": cand.vendor_id,
                    "unit_cost": cand.unit_cost.to_string(),
                    "currency": cand.currency.as_str(),
                    "delivery_recovery_days": eval.delivery_recovery_days,
                    "cost_delta": eval.cost_delta.to_string(),
                    "fit_checks": eval.fit_checks,
                    "rejected_substitutes": part_rejected,
                }),
            });
        }

        // 2. Evaluate ONLY verified excess unrestricted cross-plant stock (NEVER ProjectQStock or donor shortage).
        for opt in req.cross_plant_excess.iter().filter(|o| {
            &o.part_id == shortage_part
                && !(o.from_company == req.company && &o.from_plant == shortage_plant)
                && o.verified_excess_qty() > Decimal::ZERO
                && actor.can_access_scope(&o.from_company, Some(&o.from_plant))
        }) {
            let excess = opt.verified_excess_qty();
            let rescue_qty = excess.min(needed_qty);
            if rescue_qty <= Decimal::ZERO {
                continue;
            }
            let arrival_date = plant_cal
                .add_working_days(req.mrp_v2.planning_date, i64::from(opt.transit_working_days));
            let deltas = [WhatIfDelta::AdjustPlantInitialStock {
                part_id: shortage_part.clone(),
                plant: shortage_plant.clone(),
                delta_qty: rescue_qty,
            }];
            let what_if = run_what_if_v2_diff_with_aps(
                format!("sto-{}-to-{}-{}", opt.from_plant, shortage_plant, shortage_part),
                &req.mrp_v2,
                req.aps_config.as_ref(),
                &deltas,
            )?;
            let mut scen_v2 = req.mrp_v2.clone();
            let mut scen_aps_cfg = req.aps_config.clone();
            apply_what_if_deltas_v2(&deltas, &mut scen_v2, &mut scen_aps_cfg);
            let recovery_days = compute_delivery_recovery_days_v2(
                &req.mrp_v2,
                &scen_v2,
                &what_if.baseline_mrp,
                &what_if.scenario_mrp,
                what_if.baseline_aps.as_ref(),
                what_if.scenario_aps.as_ref(),
                Some(arrival_date),
            );
            let transfer_cost =
                Money::new(rescue_qty * opt.transfer_cost_per_unit, opt.currency).rounded();
            let net_cost_delta = what_if.diff.delta_spend + transfer_cost.amount;

            let from_tok = sanitize_id_token(opt.from_plant.as_str());
            let prop_id = format!("PROP-SH-STO-{co_tok}-{from_tok}-{pl_tok}-{part_tok}-{date_tok}");
            let sto_id = format!("STO-{from_tok}-{pl_tok}-{part_tok}-{date_tok}");
            recommendations.push(ShortageRecommendation {
                idempotent_proposal_id: prop_id,
                kind: "stock_transfer".to_string(),
                part_id: shortage_part.clone(),
                title: format!(
                    "Transfer {} {} of {} from {} to {}",
                    rescue_qty, opt.unit, shortage_part, opt.from_plant, shortage_plant
                ),
                summary: format!(
                    "{} has {} {} of {} to spare. Transfer {} to {} for arrival on {}.",
                    opt.from_plant, excess, opt.unit, shortage_part, rescue_qty, shortage_plant,
                    arrival_date
                ),
                needed_qty: rescue_qty,
                delivery_recovery_days: recovery_days,
                cost_delta: net_cost_delta,
                required_roles: vec![Role::Planner, Role::WarehouseOperator, Role::Buyer, Role::Admin],
                payload: serde_json::json!({
                    "sto_id": sto_id,
                    "from_company": opt.from_company,
                    "from_plant": opt.from_plant,
                    "from_storage_location": opt.from_storage_location,
                    "to_company": req.company,
                    "to_plant": shortage_plant,
                    "to_storage_location": opt.to_storage_location,
                    "part_id": shortage_part,
                    "quantity": rescue_qty.to_string(),
                    "unit": opt.unit.code(),
                    "source_unrestricted_qty": opt.source_unrestricted_qty.to_string(),
                    "source_reserved_qty": opt.source_reserved_qty.to_string(),
                    "source_excess_qty": excess.to_string(),
                    "excluded_project_q_qty": opt.excluded_project_q_qty.to_string(),
                    "arrival_date": arrival_date.to_string(),
                    "transfer_cost_per_unit": opt.transfer_cost_per_unit.to_string(),
                    "currency": opt.currency.as_str(),
                }),
            });
        }

        // 3. Evaluate ONLY explicitly provided vendor expedite quotes (zero fabricated lead/3 or *1.12).
        for exp in req
            .explicit_expedite_quotes
            .iter()
            .filter(|e| &e.part_id == shortage_part && e.expedited_unit_price > Decimal::ZERO)
        {
            let deltas = [WhatIfDelta::SetLeadTime {
                part_id: shortage_part.clone(),
                lead_days: exp.expedited_lead_days,
            }];
            let what_if = run_what_if_v2_diff_with_aps(
                format!("expedite-{}-{}", exp.part_id, exp.vendor_id),
                &req.mrp_v2,
                req.aps_config.as_ref(),
                &deltas,
            )?;
            let mut scen_v2 = req.mrp_v2.clone();
            let mut scen_aps_cfg = req.aps_config.clone();
            apply_what_if_deltas_v2(&deltas, &mut scen_v2, &mut scen_aps_cfg);
            let recovery_days = compute_delivery_recovery_days_v2(
                &req.mrp_v2,
                &scen_v2,
                &what_if.baseline_mrp,
                &what_if.scenario_mrp,
                what_if.baseline_aps.as_ref(),
                what_if.scenario_aps.as_ref(),
                None,
            );
            let unit_premium = exp.expedited_unit_price - baseline_unit_cost;
            let cost_delta = what_if.diff.delta_spend + (unit_premium * needed_qty);

            let vend_tok = sanitize_id_token(exp.vendor_id.as_str());
            let prop_id = format!("PROP-SH-EXP-{co_tok}-{pl_tok}-{part_tok}-{vend_tok}-{date_tok}");
            let po_id = format!("PO-EXP-{part_tok}-{pl_tok}-{vend_tok}-{date_tok}");
            recommendations.push(ShortageRecommendation {
                idempotent_proposal_id: prop_id,
                kind: "purchase_order".to_string(),
                part_id: shortage_part.clone(),
                title: format!(
                    "Expedited PO (Quoted): {} {} of {} from {}",
                    needed_qty, exp.unit, shortage_part, exp.vendor_id
                ),
                summary: format!(
                    "Vendor-quoted expedite for {} {} of '{}' from '{}' ({}d lead @ {} {}): recovers {} day(s).",
                    needed_qty,
                    exp.unit,
                    shortage_part,
                    exp.vendor_id,
                    exp.expedited_lead_days,
                    exp.expedited_unit_price,
                    exp.currency,
                    recovery_days,
                ),
                needed_qty,
                delivery_recovery_days: recovery_days,
                cost_delta,
                required_roles: vec![Role::Buyer, Role::Planner, Role::Admin],
                payload: serde_json::json!({
                    "po_id": po_id,
                    "vendor_id": exp.vendor_id,
                    "plant": shortage_plant,
                    "currency": exp.currency.as_str(),
                    "functional_currency": req.functional_currency.as_str(),
                    "fx_rate_to_functional": exp.fx_rate_to_functional.to_string(),
                    "needed_by": earliest_due.max(plant_cal.add_working_days(
                        req.mrp_v2.planning_date, i64::from(exp.expedited_lead_days)
                    )).to_string(),
                    "lead_days": exp.expedited_lead_days,
                    "expedite": true,
                    "lines": [{
                        "part_id": shortage_part,
                        "description": exp.description,
                        "quantity": needed_qty.to_string(),
                        "unit": exp.unit.code(),
                        "unit_cost": exp.expedited_unit_price.to_string(),
                    }],
                }),
            });
        }

        // 4. Standard replenishment PO ONLY when real vendor/PIR sourcing exists (NEVER vendors.first() or V-PRIMARY).
        if recommendations.len() == recs_before {
            if let Some(sourcing) = req.part_vendors.get(shortage_part) {
                let (unit_price, ccy, lead_days) = sourcing.resolve_for_qty(needed_qty);
                if unit_price > Decimal::ZERO {
                    let delivery = earliest_due.max(plant_cal.add_working_days(
                        req.mrp_v2.planning_date, i64::from(lead_days),
                    ));
                    let vend_tok = sanitize_id_token(sourcing.vendor_id.as_str());
                    let prop_id =
                        format!("PROP-SH-PO-{co_tok}-{pl_tok}-{part_tok}-{vend_tok}-{date_tok}");
                    let po_id = format!("PO-MRP-{part_tok}-{pl_tok}-{vend_tok}-{date_tok}");
                    recommendations.push(ShortageRecommendation {
                        idempotent_proposal_id: prop_id,
                        kind: "purchase_order".to_string(),
                        part_id: shortage_part.clone(),
                        title: format!(
                            "Order {} {} of {} from {}",
                            needed_qty, sourcing.unit, shortage_part, sourcing.vendor_id
                        ),
                        summary: format!(
                            "{} needs {} {} of {} on {}. {} can supply it by {} at {} {} each.",
                            shortage_plant, needed_qty, sourcing.unit, shortage_part, earliest_due,
                            sourcing.vendor_id, delivery, unit_price, ccy
                        ),
                        needed_qty,
                        delivery_recovery_days: 0,
                        cost_delta: Decimal::ZERO,
                        required_roles: vec![Role::Buyer, Role::Planner, Role::Admin],
                        payload: serde_json::json!({
                            "po_id": po_id,
                            "vendor_id": sourcing.vendor_id,
                            "plant": shortage_plant,
                            "currency": ccy.as_str(),
                            "functional_currency": req.functional_currency.as_str(),
                            "fx_rate_to_functional": sourcing.fx_rate_to_functional.to_string(),
                            "needed_by": delivery.to_string(),
                            "lead_days": lead_days,
                            "expedite": false,
                            "lines": [{
                                "part_id": shortage_part,
                                "description": sourcing.description.clone().unwrap_or_else(|| format!("Replenishment for {shortage_part}")),
                                "quantity": needed_qty.to_string(),
                                "unit": sourcing.unit.code(),
                                "unit_cost": unit_price.to_string(),
                            }],
                        }),
                    });
                } else {
                    unsourced_shortages.push(UnsourcedShortage {
                        part_id: shortage_part.clone(),
                        needed_qty,
                        earliest_due,
                        reason: format!(
                            "Configured vendor '{}' has zero unit cost; set standard cost or PIR price break before staging PO",
                            sourcing.vendor_id
                        ),
                    });
                }
            } else {
                let reason = if !part_rejected.is_empty() {
                    format!(
                        "All {} candidate substitute(s) failed 3D bomcad-fit clearance and no preferred vendor/PIR or excess cross-plant stock is configured",
                        part_rejected.len()
                    )
                } else {
                    "No preferred vendor/PIR, approved 3D substitute, or verified excess cross-plant stock configured for this part".to_string()
                };
                unsourced_shortages.push(UnsourcedShortage {
                    part_id: shortage_part.clone(),
                    needed_qty,
                    earliest_due,
                    reason,
                });
            }
        }
    }

    Ok(DeterministicShortageReport {
        company: req.company.clone(),
        plant: req.plant.clone(),
        planning_date: req.mrp_v2.planning_date,
        shortages_analyzed: shortages.len(),
        verified_substitutes,
        rejected_substitutes,
        recommendations,
        unsourced_shortages,
        staged_proposals: Vec::new(),
    })
}

fn find_parent_bom_edge_v2(
    input: &MrpV2Input,
    plant: &PlantId,
    explicit_parent: Option<&PartId>,
    child: &PartId,
) -> Option<(PartId, Decimal)> {
    if let Some(parent) = explicit_parent {
        if let Some(de) = input
            .date_effective_bom
            .iter()
            .find(|e| &e.plant == plant && &e.parent == parent && &e.child == child)
        {
            return Some((de.parent.clone(), de.qty_per));
        }
        if let Some(pe) = input
            .plant_bom_edges
            .iter()
            .find(|e| &e.plant == plant && &e.parent == parent && &e.child == child)
        {
            return Some((pe.parent.clone(), pe.qty_per));
        }
        if let Some(e) = input
            .bom_edges
            .iter()
            .find(|e| &e.parent == parent && &e.child == child)
        {
            return Some((e.parent.clone(), e.qty_per));
        }
        return None;
    }

    if let Some(de) = input
        .date_effective_bom
        .iter()
        .find(|e| &e.plant == plant && &e.child == child && e.qty_per > Decimal::ZERO)
    {
        return Some((de.parent.clone(), de.qty_per));
    }
    if let Some(pe) = input
        .plant_bom_edges
        .iter()
        .find(|e| &e.plant == plant && &e.child == child && e.qty_per > Decimal::ZERO)
    {
        return Some((pe.parent.clone(), pe.qty_per));
    }
    input
        .bom_edges
        .iter()
        .find(|e| &e.child == child && e.qty_per > Decimal::ZERO)
        .map(|e| (e.parent.clone(), e.qty_per))
}

fn compute_delivery_recovery_days_v2(
    baseline_input: &MrpV2Input,
    scenario_input: &MrpV2Input,
    base_mrp: &MrpOutput,
    scen_mrp: &MrpOutput,
    base_aps: Option<&ApsSchedule>,
    scen_aps: Option<&ApsSchedule>,
    min_supply_arrival: Option<NaiveDate>,
) -> i64 {
    let base_dates = compute_root_feasible_dates_v2(baseline_input, base_mrp, base_aps);
    let scen_dates = compute_root_feasible_dates_v2(scenario_input, scen_mrp, scen_aps);

    let mut all_ids: BTreeSet<&str> = BTreeSet::new();
    for d in &baseline_input.independent_demands {
        all_ids.insert(d.id.as_str());
    }

    let mut best_recovery = 0i64;
    for id in all_ids {
        let Some(&base_dt) = base_dates.get(id) else {
            continue;
        };
        let mut scen_dt = scen_dates.get(id).copied().unwrap_or(base_dt);
        if let Some(arrival) = min_supply_arrival
            && arrival > scen_dt
        {
            scen_dt = arrival;
        }
        let rec = (base_dt - scen_dt).num_days();
        if rec > best_recovery {
            best_recovery = rec;
        }
    }
    best_recovery
}

fn compute_root_feasible_dates_v2(
    input: &MrpV2Input,
    mrp: &MrpOutput,
    aps: Option<&ApsSchedule>,
) -> BTreeMap<String, NaiveDate> {
    let plo_by_id: BTreeMap<&str, &bomcad_mrp::PlannedOrder> = mrp
        .planned_orders
        .iter()
        .map(|o| (o.id.as_str(), o))
        .collect();

    let mut result = BTreeMap::new();
    for dem in &input.independent_demands {
        let cal = input
            .plant_calendars
            .get(&dem.plant)
            .unwrap_or(&input.calendar);
        let mut feasible = dem.due_date;
        for link in mrp.pegging_for_root_demand(&dem.id) {
            if let Some(plo) = plo_by_id.get(link.planned_order_id.as_str()) {
                if plo.start_date < input.planning_date {
                    let plo_cal = input
                        .plant_calendars
                        .get(&plo.plant)
                        .unwrap_or(cal);
                    let slip_wd = plo_cal.working_days_between(plo.start_date, input.planning_date);
                    let pushed = cal.add_working_days(dem.due_date, slip_wd);
                    if pushed > feasible {
                        feasible = pushed;
                    }
                }
                if let Some(sched) = aps
                    && let Some(ctp) = sched.order_ctps.get(&plo.id)
                    && ctp.ctp_date > plo.due_date
                {
                    let cap_slip = (ctp.ctp_date - plo.due_date).num_days();
                    let pushed = if link.level == 0 {
                        ctp.ctp_date
                    } else {
                        dem.due_date + chrono::Duration::days(cap_slip)
                    };
                    if pushed > feasible {
                        feasible = pushed;
                    }
                }
            }
        }
        result.insert(dem.id.clone(), feasible);
    }
    result
}

/// Stages all verified recommendations from [`DeterministicShortageReport`] into [`ProposalBus`]
/// using deterministic idempotent proposal IDs so repeat runs never duplicate proposals.
pub fn stage_shortage_proposals(
    report: &mut DeterministicShortageReport,
    bus: &mut ProposalBus,
    store: &dyn EventStore,
    actor: &Actor,
    ctx: &VerificationContext<'_>,
    tenant_slug: Option<String>,
) -> ErpResult<Vec<ProposalRecord>> {
    let mut staged = Vec::with_capacity(report.recommendations.len());
    for rec in &report.recommendations {
        let prop = bus.propose_idempotent(
            store,
            actor,
            StageProposalRequest {
                id: Some(rec.idempotent_proposal_id.clone()),
                area: WorkspaceArea::Operations,
                kind: rec.kind.clone(),
                company: report.company.clone(),
                plant: Some(report.plant.clone()),
                title: rec.title.clone(),
                summary: rec.summary.clone(),
                source: ProposalSource::DeterministicAnalyzer,
                required_roles: rec.required_roles.clone(),
                payload: rec.payload.clone(),
                tenant_slug: tenant_slug.clone(),
            },
            ctx,
        )?;
        staged.push(prop);
    }
    report.staged_proposals = staged.clone();
    Ok(staged)
}

#[cfg(test)]
mod deterministic_analyzer_tests {
    use super::*;
    use bomcad_configurator::{box_solid, finalize_scene};
    use bomcad_erp_core::contracts::ProposalStatus;
    use bomcad_erp_core::{BusinessCalendar, InMemoryEventStore};
    use bomcad_mrp::{BomEdge, DemandSource, IndependentDemand};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn zero_fabrication_shortage_analyzer_honest_unsourced_and_idempotent_staging() {
        let store = InMemoryEventStore::new();
        let mut bus = ProposalBus::new();
        let agent = Actor {
            id: "agent-1".into(),
            display_name: "Agent".into(),
            roles: vec![Role::Agent],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: vec![],
        };

        let mrp_input = MrpInput {
            planning_date: d(2026, 6, 1),
            calendar: BusinessCalendar::standard_mon_fri("US"),
            parts: vec![
                MrpPart {
                    part_id: PartId::new("ASSY-REAL"),
                    plant: PlantId::new("US-01"),
                    lead_days: 2,
                    safety_stock: Decimal::ZERO,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: MakeOrBuy::Make,
                    unit_cost: dec("500"),
                },
                MrpPart {
                    part_id: PartId::new("PART-NO-VENDOR"),
                    plant: PlantId::new("US-01"),
                    lead_days: 20,
                    safety_stock: Decimal::ZERO,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: MakeOrBuy::Buy,
                    unit_cost: dec("100"),
                },
            ],
            bom_edges: vec![BomEdge::new("ASSY-REAL", "PART-NO-VENDOR", Decimal::ONE)],
            initial_stock: BTreeMap::new(),
            scheduled_receipts: vec![],
            independent_demands: vec![IndependentDemand {
                id: "SO-1".into(),
                part_id: PartId::new("ASSY-REAL"),
                plant: PlantId::new("US-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 4),
                qty: dec("5"),
            }],
        };

        // 1. With NO vendor/PIR/substitute/excess stock: MUST NOT fabricate ALT-FIT, V-PRIMARY, or fake 1.12x expedite!
        let req_unsourced = DeterministicShortageRequest {
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            functional_currency: Currency::USD,
            mrp_input: mrp_input.clone(),
            baseline_mrp: None,
            aps_config: None,
            part_vendors: BTreeMap::new(),
            cross_plant_excess: vec![
                // Source plant holds 10 unrestricted, but needs all 10 locally -> excess == 0 -> MUST NOT transfer!
                VerifiedCrossPlantExcess {
                    from_company: CompanyCode::new("DE01"),
                    from_plant: PlantId::new("DE-01"),
                    from_storage_location: StorageLocation::new("FG01"),
                    to_storage_location: StorageLocation::new("RAW1"),
                    part_id: PartId::new("PART-NO-VENDOR"),
                    source_unrestricted_qty: dec("10"),
                    source_reserved_qty: dec("10"),
                    excess_available_qty: dec("10"), // even if caller misreports, verified_excess_qty() recomputes 0!
                    excluded_project_q_qty: dec("50"),
                    unit: Unit::Ea,
                    transit_working_days: 4,
                    transfer_cost_per_unit: dec("5"),
                    currency: Currency::USD,
                },
            ],
            explicit_expedite_quotes: vec![],
            substitute_candidates: vec![],
            fit_options: None,
            tenant_slug: Some("acme".into()),
        };

        let rep1 = analyze_shortages_deterministic(&req_unsourced, &agent).expect("analyze");
        assert_eq!(rep1.shortages_analyzed, 1);
        assert!(rep1.verified_substitutes.is_empty());
        assert!(rep1.rejected_substitutes.is_empty());
        assert!(
            rep1.recommendations.is_empty(),
            "must NOT fabricate V-PRIMARY, ALT-FIT, fake expedite, or zero-excess STO: {:?}",
            rep1.recommendations
        );
        assert_eq!(rep1.unsourced_shortages.len(), 1);
        assert_eq!(
            rep1.unsourced_shortages[0].part_id,
            PartId::new("PART-NO-VENDOR")
        );

        // 2. With real PIR vendor sourcing + real 3D clear substitute -> stages idempotently into ProposalBus!
        let clear_scene = finalize_scene(
            vec![
                box_solid("sub_real", [0.0, 0.0, 0.0], [20.0, 20.0, 20.0], None).unwrap(),
                box_solid("housing", [24.0, 0.0, 0.0], [44.0, 20.0, 20.0], None).unwrap(),
            ],
            serde_json::json!({}),
        )
        .unwrap();
        let mut vendors = BTreeMap::new();
        vendors.insert(
            PartId::new("PART-NO-VENDOR"),
            RealVendorSourcing {
                vendor_id: VendorId::new("V-REAL-SUPPLIER"),
                unit: Unit::Ea,
                unit_cost: dec("100.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                lead_days: 14,
                description: Some("Real supplier part".into()),
                pir_breaks: vec![RealPirBreak {
                    min_qty: dec("5"),
                    unit_price: dec("92.50"),
                    currency: Currency::USD,
                    lead_time_days: Some(10),
                }],
            },
        );
        let req_sourced = DeterministicShortageRequest {
            part_vendors: vendors,
            substitute_candidates: vec![SubstituteCandidate {
                substitute_part_id: PartId::new("CATALOG-SUB-01"),
                replaces_part_id: PartId::new("PART-NO-VENDOR"),
                parent_part_id: Some(PartId::new("ASSY-REAL")),
                description: "Approved catalog substitute".into(),
                vendor_id: VendorId::new("V-REAL-SUPPLIER"),
                unit: Unit::Ea,
                unit_cost: dec("98.00"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                lead_days: 2,
                initial_stock: dec("10"),
                assembly_scene: clear_scene,
                fit_specs: vec![SubstituteFitSpec::clearance(
                    "spec-1",
                    "Real clearance",
                    "sub_real",
                    "housing",
                    2.0,
                )],
            }],
            ..req_unsourced
        };

        let mut rep2 = analyze_shortages_deterministic(&req_sourced, &agent).expect("analyze 2");
        assert_eq!(rep2.verified_substitutes.len(), 1);
        assert_eq!(rep2.recommendations.len(), 1);

        let ctx = VerificationContext::default();
        let staged1 =
            stage_shortage_proposals(&mut rep2, &mut bus, &store, &agent, &ctx, Some("acme".into()))
                .expect("stage 1");
        assert_eq!(staged1.len(), 1);
        assert_eq!(staged1[0].status, ProposalStatus::PendingApproval);

        // Repeat run is 100% idempotent — returns exact same proposal ID without duplicating!
        let staged2 =
            stage_shortage_proposals(&mut rep2, &mut bus, &store, &agent, &ctx, Some("acme".into()))
                .expect("stage 2 idempotent");
        assert_eq!(staged2.len(), 1);
        assert_eq!(staged1[0].id, staged2[0].id);
        assert_eq!(bus.list().len(), 1);
    }

    #[test]
    fn covered_overdue_orders_do_not_trigger_another_purchase() {
        let company = CompanyCode::new("PV01");
        let plant = PlantId::new("US-01");
        let part = PartId::new("CAST");
        let agent = Actor {
            id: "planner".into(),
            display_name: "Planner".into(),
            roles: vec![Role::Agent],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let calendar = BusinessCalendar::standard_mon_fri("US");
        let today = d(2026, 12, 15);
        let mut mrp = MrpV2Input::new(today, calendar.clone());
        mrp.parts.push(
            MrpPartV2::new("CAST", "US-01", MakeOrBuyV2::Buy, 10, dec("48"))
                .with_safety_stock(dec("25")),
        );
        for (date, qty) in [(d(2026, 12, 3), dec("7")), (d(2026, 12, 21), dec("3"))] {
            mrp.independent_demands.push(IndependentDemand {
                id: format!("SO-{date}"),
                part_id: part.clone(),
                plant: plant.clone(),
                source: DemandSource::SalesOrder,
                due_date: date,
                qty,
            });
        }
        let key = (part.clone(), plant.clone());
        mrp.plant_initial_stock.insert(key.clone(), dec("60"));
        let mut request = DeterministicShortageV2Request {
            company,
            plant,
            scope_all_plants: false,
            functional_currency: Currency::USD,
            mrp_v2: mrp,
            baseline_mrp: None,
            aps_config: None,
            part_vendors: BTreeMap::from([(part, RealVendorSourcing {
                vendor_id: VendorId::new("FOUNDRY"),
                unit: Unit::Ea,
                unit_cost: dec("48"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                lead_days: 10,
                description: None,
                pir_breaks: vec![],
            })]),
            cross_plant_excess: vec![],
            explicit_expedite_quotes: vec![],
            substitute_candidates: vec![],
            fit_options: None,
            tenant_slug: None,
        };
        let covered = analyze_shortages_deterministic_v2(&request, &agent).unwrap();
        assert!(covered.recommendations.is_empty());
        assert_eq!(covered.shortages_analyzed, 0);

        request.mrp_v2.plant_initial_stock.insert(key, Decimal::ZERO);
        let short = analyze_shortages_deterministic_v2(&request, &agent).unwrap();
        assert_eq!(short.recommendations.len(), 1);
        let order = &short.recommendations[0];
        assert_eq!(order.needed_qty, dec("35"));
        assert_eq!(
            order.payload["needed_by"],
            calendar.add_working_days(today, 10).to_string()
        );

        request.mrp_v2.scheduled_receipts.push(bomcad_mrp::ScheduledReceipt {
            id: "PO-OPEN".into(),
            part_id: PartId::new("CAST"),
            plant: PlantId::new("US-01"),
            source: bomcad_mrp::SupplySource::PurchaseOrder,
            due_date: today,
            qty: dec("35"),
        });
        let arriving = analyze_shortages_deterministic_v2(&request, &agent).unwrap();
        assert!(arriving.recommendations.is_empty());
    }

    #[test]
    fn multiplant_v2_aps_shortage_analyzer_respects_plant_isolation_and_aps() {
        use bomcad_erp_core::Revision;
        use bomcad_mrp::{DemandSource, IndependentDemand, PlantBomEdge, PlantPartKey};
        use bomcad_ops::{Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind};

        let agent = Actor {
            id: "agent-v2".into(),
            display_name: "Agent V2".into(),
            roles: vec![Role::Agent],
            allowed_companies: vec![CompanyCode::new("PV01")],
            allowed_plants: vec![],
        };

        let cal = BusinessCalendar::standard_mon_fri("US");
        let mut mrp_v2 = MrpV2Input::new(d(2026, 6, 1), cal.clone());
        mrp_v2.isolate_wbs_segments = true;
        mrp_v2.parts = vec![
            MrpPartV2::new("VALVE-ASM", "US-01", MakeOrBuyV2::Make, 2, dec("400")),
            MrpPartV2::new("BODY-CAST", "US-01", MakeOrBuyV2::Buy, 18, dec("120")),
            MrpPartV2::new("BODY-CAST", "DE-01", MakeOrBuyV2::Buy, 10, dec("115")),
        ];
        mrp_v2.plant_bom_edges = vec![PlantBomEdge {
            plant: PlantId::new("US-01"),
            parent: PartId::new("VALVE-ASM"),
            child: PartId::new("BODY-CAST"),
            qty_per: dec("2"),
            scrap_rate: Decimal::ZERO,
        }];
        // ProjectQStock at US-01 must NOT cover unrestricted SO demand; DE-01 has 20 unrestricted excess.
        mrp_v2.segment_initial_stock.insert(
            PlantPartKey::project_wbs("BODY-CAST", "US-01", "WBS-ETO-9"),
            dec("50"),
        );
        mrp_v2
            .plant_initial_stock
            .insert((PartId::new("BODY-CAST"), PlantId::new("DE-01")), dec("20"));
        mrp_v2.independent_demands = vec![IndependentDemand {
            id: "SO-PV-100".into(),
            part_id: PartId::new("VALVE-ASM"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 5),
            qty: dec("4"),
        }];

        let mut routings = BTreeMap::new();
        let rt = Routing {
            id: RoutingId::new("RT-VALVE"),
            part_id: PartId::new("VALVE-ASM"),
            revision: Revision::new("A"),
            plant: PlantId::new("US-01"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CNC-01"),
                description: "Machining".into(),
                setup_minutes: dec("30"),
                run_minutes_per_unit: dec("60"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        };
        routings.insert(PartId::new("VALVE-ASM"), rt.clone());
        let aps = ApsConfig::new(
            vec![WorkCenter::new(
                "WC-CNC-01",
                "US-01",
                "5-Axis Mill",
                WorkCenterKind::Cnc,
                480,
                dec("75"),
                dec("55"),
                cal,
            )],
            routings,
            vec![],
        )
        .with_plant_routing(PlantId::new("US-01"), PartId::new("VALVE-ASM"), rt);

        let req = DeterministicShortageV2Request {
            company: CompanyCode::new("PV01"),
            plant: PlantId::new("US-01"),
            scope_all_plants: false,
            functional_currency: Currency::USD,
            mrp_v2,
            baseline_mrp: None,
            aps_config: Some(aps),
            part_vendors: BTreeMap::new(),
            cross_plant_excess: vec![VerifiedCrossPlantExcess {
                from_company: CompanyCode::new("PV01"),
                from_plant: PlantId::new("DE-01"),
                from_storage_location: StorageLocation::new("FG01"),
                to_storage_location: StorageLocation::new("RAW1"),
                part_id: PartId::new("BODY-CAST"),
                source_unrestricted_qty: dec("20"),
                source_reserved_qty: dec("5"),
                excess_available_qty: dec("15"),
                excluded_project_q_qty: Decimal::ZERO,
                unit: Unit::Ea,
                transit_working_days: 2,
                transfer_cost_per_unit: dec("4"),
                currency: Currency::USD,
            }],
            explicit_expedite_quotes: vec![],
            substitute_candidates: vec![],
            fit_options: None,
            tenant_slug: Some("prairie-valve".into()),
        };

        let rep = analyze_shortages_deterministic_v2(&req, &agent).expect("analyze v2");
        assert_eq!(rep.shortages_analyzed, 1);
        assert_eq!(rep.recommendations.len(), 1);
        assert_eq!(rep.recommendations[0].kind, "stock_transfer");
        assert_eq!(rep.recommendations[0].needed_qty, dec("8"));
        assert!(rep.recommendations[0].delivery_recovery_days > 0);
    }
}
