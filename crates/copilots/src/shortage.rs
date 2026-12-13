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
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, ErpError, ErpResult, EventFilter, EventStore, Money, PartId,
    PlantId, Role, StorageLocation, Unit, VendorId,
};
use bomcad_fit::{CONTACT_RESIDUE_MM3, Kind, Meant, Options as FitOptions, State};
use bomcad_mrp::{
    ApsConfig, ApsSchedule, BomChangeDelta, LotSizingRule, MakeOrBuy, MrpDiff, MrpException,
    MrpExceptionKind, MrpInput, MrpOutput, MrpPart, WhatIfDelta, WhatIfScenario, run_mrp,
};
use bomcad_query::Prepared;
use bomcad_scene::Scene;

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

            let prepared = Prepared::new(Arc::new(cand.assembly_scene.clone()));
            let mut fit_checks = Vec::with_capacity(cand.fit_specs.len());
            let mut covered_pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
            for spec in &cand.fit_specs {
                let (m, side_a, side_b) =
                    measure_pair_prepared_with_indices(&prepared, spec, &fit_opts)?;
                for &a in &side_a {
                    for &b in &side_b {
                        let pair = if a < b { (a, b) } else { (b, a) };
                        covered_pairs.insert(pair);
                    }
                }
                fit_checks.push(m);
            }

            // Automatic all-pairs AABB-filtered interference sweep across all solids in
            // `cand.assembly_scene` not already explicitly checked in `cand.fit_specs`.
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
                    let aabb_strictly_overlaps = (0..3).all(|k| {
                        lo_a[k] < hi_b[k] - AABB_EPS_MM && lo_b[k] < hi_a[k] - AABB_EPS_MM
                    });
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
                    let report =
                        bomcad_fit::measure(&prepared, &[i], &[j], &around, &meant, &fit_opts)
                            .map_err(|e| {
                                ErpError::Validation(format!(
                                    "bomcad-fit failed on auto interference check ('{}' vs '{}'): {e:#}",
                                    solid_names[i], solid_names[j]
                                ))
                            })?;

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

            let geometry_verified = !fit_checks.is_empty() && fit_checks.iter().all(|m| m.passed);
            let worst_gap_mm = fit_checks
                .iter()
                .map(|m| m.gap_mm)
                .fold(f64::INFINITY, f64::min);
            let total_interference_mm3: f64 = fit_checks
                .iter()
                .map(|m| m.interference_mm3.max(0.0))
                .sum();

            if !geometry_verified {
                let failing_details: Vec<String> = fit_checks
                    .iter()
                    .filter(|m| !m.passed)
                    .map(|m| {
                        format!(
                            "{}: state={} gap={:.3}mm (min {:.3}mm) interference={:.2}mm³",
                            m.name, m.fit_state, m.gap_mm, m.min_gap_mm, m.interference_mm3
                        )
                    })
                    .collect();
                let reason = if fit_checks.is_empty() {
                    format!(
                        "Substitute '{}' rejected: no 3D fit specifications supplied",
                        cand.substitute_part_id
                    )
                } else {
                    format!(
                        "Rejected by 3D bomcad-fit verification: {}",
                        failing_details.join("; ")
                    )
                };
                let eval = SubstituteEvaluation {
                    substitute_part_id: cand.substitute_part_id.clone(),
                    replaces_part_id: cand.replaces_part_id.clone(),
                    parent_part_id: resolved_parent,
                    geometry_verified: false,
                    worst_gap_mm: if worst_gap_mm.is_finite() {
                        worst_gap_mm
                    } else {
                        0.0
                    },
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
