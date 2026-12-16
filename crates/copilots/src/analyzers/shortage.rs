//! Deterministic multi-plant MRP and 3D substitute-fit shortage analyzer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, ErpError, ErpResult, PartId, Permission, PlantId,
    StorageLocation, Unit, VendorId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::PurchaseOrderStatus;
use bomcad_mrp::{DemandSource, IndependentDemand, MakeOrBuyV2, MrpPartV2};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::analyzers::{parse_currency_str, parse_opt_date, parse_opt_decimal};
use crate::mrp_hydration::hydrate_live_tenant_mrp;
use crate::proposal_bus::{ProposalBus, VerificationContext};
use crate::service::{resolve_company_code, resolve_scene_from_input};
use crate::shortage::{
    DeterministicShortageReport, DeterministicShortageV2Request, ExpediteOption, RealPirBreak,
    RealVendorSourcing, SubstituteCandidate, SubstituteFitSpec, VerifiedCrossPlantExcess,
    analyze_shortages_deterministic_v2, stage_shortage_proposals,
};

/// Caller-supplied substitute candidate with an inline scene or confined CAD file path.
#[derive(Debug, Deserialize)]
pub struct CallerSubstituteInput {
    pub substitute_part_id: String,
    pub replaces_part_id: String,
    #[serde(default)]
    pub parent_part_id: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub vendor_id: String,
    #[serde(default)]
    pub unit: Option<String>,
    pub unit_cost: Value,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub fx_rate_to_functional: Option<Value>,
    #[serde(default)]
    pub lead_days: u32,
    #[serde(default)]
    pub initial_stock: Option<Value>,
    #[serde(default)]
    pub scene: Option<Value>,
    #[serde(default)]
    pub cad_path: Option<String>,
    #[serde(default)]
    pub fit_specs: Vec<SubstituteFitSpec>,
}

/// Caller-supplied vendor expedite quote.
#[derive(Debug, Deserialize)]
pub struct CallerExpediteQuoteInput {
    pub part_id: String,
    pub vendor_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    pub expedited_lead_days: u32,
    pub expedited_unit_price: Value,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub fx_rate_to_functional: Option<Value>,
}

/// Request payload for the shortage analyzer.
#[derive(Debug, Default, Deserialize)]
pub struct ShortageAnalyzerInput {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub rush_part_id: Option<String>,
    #[serde(default)]
    pub rush_qty: Option<Value>,
    #[serde(default)]
    pub rush_due_date: Option<String>,
    #[serde(default)]
    pub lead_time_delta_days: Option<u32>,
    #[serde(default)]
    pub substitute_candidates: Vec<CallerSubstituteInput>,
    #[serde(default)]
    pub expedite_quotes: Vec<CallerExpediteQuoteInput>,
    #[serde(default)]
    pub stage_proposals: bool,
}

/// Structured output returned by [`run_shortage_analyzer`].
#[derive(Debug, Serialize)]
pub struct ShortageAnalyzerOutput {
    pub analyzer: &'static str,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub scope_all_plants: bool,
    pub aps_enabled: bool,
    pub excluded_project_q_stock_positions: usize,
    pub report: DeterministicShortageReport,
    pub staged_proposal_ids: Vec<String>,
}

/// Runs deterministic multi-plant MRP and 3D substitute-fit analysis against live tenant state.
pub fn run_shortage_analyzer(
    db: &TenantDb,
    actor: &Actor,
    tenant_slug: &str,
    tenant_dir: &Path,
    workspace_root: Option<&Path>,
    req_body: ShortageAnalyzerInput,
) -> ErpResult<ShortageAnalyzerOutput> {
    let company = resolve_company_code(db, actor, req_body.company.as_deref())?;
    let planning_date = parse_opt_date(req_body.planning_date.as_deref(), "planning_date")?
        .unwrap_or_else(|| bomcad_erp_core::calendar::business_date(Utc::now(), None));

    let explicit_plant = req_body
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let scope_all_plants = explicit_plant.is_none();

    let mut hydrated = hydrate_live_tenant_mrp(db, &company, explicit_plant, planning_date, None)?;
    let target_plant = explicit_plant
        .map(PlantId::new)
        .or_else(|| {
            hydrated
                .plants
                .iter()
                .find(|p| actor.can_access_scope(&company, Some(&p.plant_id)))
                .map(|p| p.plant_id.clone())
        })
        .unwrap_or_else(|| hydrated.default_plant.clone());

    Authorizer::check(actor, Permission::RunSimulation, &company, Some(&target_plant))?;
    if req_body.stage_proposals {
        Authorizer::check(actor, Permission::WriteDraft, &company, Some(&target_plant))?;
    }

    let functional_currency = hydrated.currency;
    let lead_delta = req_body.lead_time_delta_days.unwrap_or(0);
    if lead_delta > 0 {
        for part in &mut hydrated.mrp_input.parts {
            if (scope_all_plants || part.plant == target_plant)
                && (matches!(part.make_or_buy, MakeOrBuyV2::Buy)
                    || part.subcontract_vendor.is_some())
            {
                part.lead_days = part.lead_days.saturating_add(lead_delta);
            }
        }
    }

    let mut rush_demand = None;
    if let (Some(rush_part), Some(rush_qty)) = (
        req_body
            .rush_part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        parse_opt_decimal(req_body.rush_qty.as_ref(), "rush_qty")?,
    ) && rush_qty > Decimal::ZERO
    {
        let due = parse_opt_date(req_body.rush_due_date.as_deref(), "rush_due_date")?
            .unwrap_or_else(|| planning_date + Duration::days(3));
        let rush_pid = PartId::new(rush_part);
        if !hydrated
            .mrp_input
            .parts
            .iter()
            .any(|p| p.part_id == rush_pid && p.plant == target_plant)
        {
            hydrated.mrp_input.parts.push(MrpPartV2::new(
                rush_pid.clone(),
                target_plant.clone(),
                MakeOrBuyV2::Buy,
                5u32.saturating_add(lead_delta),
                hydrated
                    .items_by_id
                    .get(&rush_pid)
                    .map(|i| i.standard_unit_cost_6dp)
                    .unwrap_or(Decimal::ZERO),
            ));
        }
        rush_demand = Some((rush_pid.clone(), rush_qty));
        hydrated
            .mrp_input
            .independent_demands
            .push(IndependentDemand {
                id: format!("ANALYZER-RUSH-{rush_part}"),
                part_id: rush_pid,
                plant: target_plant.clone(),
                source: DemandSource::SalesOrder,
                due_date: due,
                qty: rush_qty,
            });
    }

    let mut part_vendors: BTreeMap<PartId, RealVendorSourcing> = BTreeMap::new();
    for item in hydrated.items_by_id.values() {
        let settings = item
            .plant_mrp
            .get(target_plant.as_str())
            .cloned()
            .or_else(|| {
                item.plant_mrp
                    .values()
                    .find(|s| s.preferred_vendor_id.is_some())
                    .cloned()
            })
            .unwrap_or_default();
        let effective_lead = settings.lead_time_days.saturating_add(lead_delta);

        let vendor_from_settings = settings.preferred_vendor_id.clone().or_else(|| {
            item.plant_mrp
                .values()
                .find_map(|s| s.preferred_vendor_id.clone())
        });
        let vendor_from_po = hydrated
            .master_pos
            .iter()
            .filter(|po| {
                !matches!(po.status, PurchaseOrderStatus::Cancelled)
                    && actor.can_access_scope(&po.company, Some(&po.plant_id))
            })
            .find_map(|po| {
                po.lines
                    .iter()
                    .find(|l| l.item_id == item.id)
                    .map(|l| (po.vendor_id.clone(), l.unit_cost, po.currency))
            });

        if let Some(vid) = vendor_from_settings {
            let pir_breaks = settings
                .pir_price_breaks
                .iter()
                .map(|b| RealPirBreak {
                    min_qty: b.min_qty,
                    unit_price: b.unit_price_6dp,
                    currency: b.currency,
                    lead_time_days: b.lead_time_days,
                })
                .collect();
            part_vendors.insert(
                item.id.clone(),
                RealVendorSourcing {
                    vendor_id: vid,
                    unit: item.base_unit,
                    unit_cost: item.standard_unit_cost_6dp,
                    currency: functional_currency,
                    fx_rate_to_functional: Decimal::ONE,
                    lead_days: effective_lead,
                    description: Some(item.name.clone()),
                    pir_breaks,
                },
            );
        } else if let Some((vid, po_price, po_ccy)) = vendor_from_po {
            let cost = if po_price > Decimal::ZERO {
                po_price
            } else {
                item.standard_unit_cost_6dp
            };
            part_vendors.insert(
                item.id.clone(),
                RealVendorSourcing {
                    vendor_id: vid,
                    unit: item.base_unit,
                    unit_cost: cost,
                    currency: po_ccy,
                    fx_rate_to_functional: Decimal::ONE,
                    lead_days: effective_lead,
                    description: Some(item.name.clone()),
                    pir_breaks: Vec::new(),
                },
            );
        }
    }

    let ledger = StockLedger::project(db, &company)?;
    let mut available_by_location: BTreeMap<(PlantId, PartId, StorageLocation), (Decimal, Unit)> =
        BTreeMap::new();
    let mut plant_q_stock: BTreeMap<(PlantId, PartId), Decimal> = BTreeMap::new();
    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO {
            continue;
        }
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                let key = (pos.key.plant.clone(), pos.key.part_id.clone(), pos.key.storage_location.clone());
                available_by_location.entry(key).or_insert((Decimal::ZERO, pos.base_unit)).0 += pos.available();
            }
            StockBucket::ProjectQStock(_) => {
                *plant_q_stock
                    .entry((pos.key.plant.clone(), pos.key.part_id.clone()))
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::Quarantine
            | StockBucket::Blocked
            | StockBucket::InTransit
            | StockBucket::AtSubcontractor { .. }
            | StockBucket::SalesOrderEStock { .. }
            | StockBucket::VendorConsignmentKStock { .. }
            | StockBucket::CustomerReturns => {}
        }
    }

    let stock = bomcad_ops::service::transfers::plant_stock_report(db, actor, &company, None)
        .map_err(|err| ErpError::Validation(err.to_string()))?;
    let mut cross_plant_excess = Vec::new();
    let mut sources = BTreeMap::new();
    for ((plant, part, location), (available, unit)) in available_by_location {
        let best = sources.entry((plant, part)).or_insert((Decimal::ZERO, location.clone(), unit));
        if available > best.0 {
            *best = (available, location, unit);
        }
    }
    for ((donor_plant, part_id), (available, from_sloc, unit)) in &sources {
        if (!scope_all_plants && donor_plant == &target_plant)
            || !actor.can_access_scope(&company, Some(donor_plant))
        {
            continue;
        }
        let donor = stock.stock(part_id.as_str(), donor_plant.as_str());
        let rush = match &rush_demand {
            Some((part, qty)) if part == part_id && donor_plant == &target_plant => *qty,
            _ => Decimal::ZERO,
        };
        let excess = (donor.transferable() - rush).min(*available).max(Decimal::ZERO);
        let excluded_q = plant_q_stock
            .get(&(donor_plant.clone(), part_id.clone()))
            .copied()
            .unwrap_or(Decimal::ZERO);
        if excess > Decimal::ZERO {
            cross_plant_excess.push(VerifiedCrossPlantExcess {
                from_company: company.clone(),
                from_plant: donor_plant.clone(),
                from_storage_location: from_sloc.clone(),
                to_storage_location: StorageLocation::new("RAW1"),
                part_id: part_id.clone(),
                source_unrestricted_qty: donor.unrestricted,
                source_reserved_qty: donor.reserved,
                excess_available_qty: excess,
                excluded_project_q_qty: excluded_q,
                unit: *unit,
                arrival_by_plant: stock.plant_names.keys()
                    .filter(|dest| dest.as_str() != donor_plant.as_str())
                    .map(|dest| {
                        let route = stock.route(part_id.as_str(), donor_plant.as_str(), dest, planning_date);
                        (PlantId::new(dest), route.arrival(planning_date))
                    }).collect(),
                transfer_cost_per_unit: Decimal::ZERO,
                currency: functional_currency,
            });
        }
    }

    let mut explicit_expedite_quotes = Vec::new();
    for exp in &req_body.expedite_quotes {
        let price = parse_opt_decimal(Some(&exp.expedited_unit_price), "expedited_unit_price")?
            .ok_or_else(|| {
                ErpError::Validation("expedite quote requires expedited_unit_price".into())
            })?;
        let fx = parse_opt_decimal(exp.fx_rate_to_functional.as_ref(), "fx_rate_to_functional")?
            .unwrap_or(Decimal::ONE);
        explicit_expedite_quotes.push(ExpediteOption {
            part_id: PartId::new(exp.part_id.trim()),
            vendor_id: VendorId::new(exp.vendor_id.trim()),
            description: exp
                .description
                .clone()
                .unwrap_or_else(|| format!("Quoted expedite for {}", exp.part_id)),
            unit: exp
                .unit
                .as_deref()
                .and_then(|u| Unit::parse(u).ok())
                .unwrap_or(Unit::Ea),
            expedited_lead_days: exp.expedited_lead_days,
            expedited_unit_price: price,
            currency: parse_currency_str(exp.currency.as_deref(), functional_currency),
            fx_rate_to_functional: fx,
        });
    }

    let mut substitute_candidates = Vec::new();
    let mut seen_sub_pairs: BTreeSet<(PartId, PartId)> = BTreeSet::new();

    for cand in &req_body.substitute_candidates {
        let Some(scene) = resolve_scene_from_input(
            tenant_dir,
            workspace_root,
            cand.scene.as_ref(),
            cand.cad_path.as_deref(),
            "substitute",
        )?
        else {
            return Err(ErpError::Validation(format!(
                "substitute candidate '{}' requires either inline 'scene' or 'cad_path'",
                cand.substitute_part_id
            )));
        };
        let cost = parse_opt_decimal(Some(&cand.unit_cost), "unit_cost")?.ok_or_else(|| {
            ErpError::Validation("substitute candidate requires valid unit_cost".into())
        })?;
        let fx = parse_opt_decimal(cand.fx_rate_to_functional.as_ref(), "fx_rate_to_functional")?
            .unwrap_or(Decimal::ONE);
        let init_stk = parse_opt_decimal(cand.initial_stock.as_ref(), "initial_stock")?
            .unwrap_or(Decimal::ZERO);
        let sub_id = PartId::new(cand.substitute_part_id.trim());
        let rep_id = PartId::new(cand.replaces_part_id.trim());
        seen_sub_pairs.insert((rep_id.clone(), sub_id.clone()));
        substitute_candidates.push(SubstituteCandidate {
            substitute_part_id: sub_id,
            replaces_part_id: rep_id,
            parent_part_id: cand
                .parent_part_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PartId::new),
            description: cand
                .description
                .clone()
                .unwrap_or_else(|| format!("Approved substitute {}", cand.substitute_part_id)),
            vendor_id: VendorId::new(cand.vendor_id.trim()),
            unit: cand
                .unit
                .as_deref()
                .and_then(|u| Unit::parse(u).ok())
                .unwrap_or(Unit::Ea),
            unit_cost: cost,
            currency: parse_currency_str(cand.currency.as_deref(), functional_currency),
            fx_rate_to_functional: fx,
            lead_days: cand.lead_days,
            initial_stock: init_stk,
            assembly_scene: scene,
            fit_specs: cand.fit_specs.clone(),
        });
    }

    for item in hydrated.items_by_id.values() {
        let approved_subs: Vec<&String> = item
            .plant_mrp
            .get(target_plant.as_str())
            .map(|s| s.approved_substitutes.iter().collect())
            .filter(|v: &Vec<&String>| !v.is_empty())
            .unwrap_or_else(|| {
                item.plant_mrp
                    .values()
                    .flat_map(|s| s.approved_substitutes.iter())
                    .collect()
            });
        for sub_code in approved_subs {
            let sub_id = PartId::new(sub_code.trim());
            if sub_id.as_str().is_empty()
                || !seen_sub_pairs.insert((item.id.clone(), sub_id.clone()))
            {
                continue;
            }
            let Some(sub_item) = hydrated.items_by_id.get(&sub_id) else {
                continue;
            };
            let Some(cad_file) = sub_item
                .cad_file
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Ok(Some(scene)) = resolve_scene_from_input(
                tenant_dir,
                workspace_root,
                None,
                Some(cad_file),
                sub_id.as_str(),
            ) else {
                continue;
            };
            if scene.solids.len() < 2 {
                continue;
            }
            let sub_settings = sub_item
                .plant_mrp
                .get(target_plant.as_str())
                .cloned()
                .unwrap_or_default();
            let Some(vendor_id) = sub_settings
                .preferred_vendor_id
                .or_else(|| part_vendors.get(&sub_id).map(|s| s.vendor_id.clone()))
            else {
                continue;
            };
            let a = scene.solids[0].name.clone();
            let b = scene.solids[1].name.clone();
            let sub_stock = hydrated
                .mrp_input
                .plant_initial_stock
                .get(&(sub_id.clone(), target_plant.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            substitute_candidates.push(SubstituteCandidate {
                substitute_part_id: sub_id.clone(),
                replaces_part_id: item.id.clone(),
                parent_part_id: None,
                description: sub_item.name.clone(),
                vendor_id,
                unit: sub_item.base_unit,
                unit_cost: sub_item.standard_unit_cost_6dp,
                currency: functional_currency,
                fx_rate_to_functional: Decimal::ONE,
                lead_days: sub_settings.lead_time_days,
                initial_stock: sub_stock,
                assembly_scene: scene,
                fit_specs: vec![SubstituteFitSpec::clearance(
                    format!("fit-approved-{}", sub_id.as_str()),
                    format!("Approved substitute 3D clearance ({a} vs {b})"),
                    a,
                    b,
                    0.5,
                )],
            });
        }
    }

    let aps_enabled = hydrated.aps_config.is_some();
    let excluded_q_positions = hydrated.excluded_q_stock_count;
    let req = DeterministicShortageV2Request {
        company: company.clone(),
        plant: target_plant.clone(),
        scope_all_plants,
        functional_currency,
        mrp_v2: hydrated.mrp_input,
        baseline_mrp: None,
        aps_config: hydrated.aps_config,
        part_vendors,
        cross_plant_excess,
        explicit_expedite_quotes,
        substitute_candidates,
        fit_options: None,
        tenant_slug: Some(tenant_slug.to_string()),
    };

    let mut report = analyze_shortages_deterministic_v2(&req, actor)?;
    let mut staged_proposal_ids = Vec::new();
    if req_body.stage_proposals && !report.recommendations.is_empty() {
        let ctx = VerificationContext::from_tenant_db(db, &company)?;
        let mut bus = ProposalBus::replay(db)?;
        let staged = stage_shortage_proposals(
            &mut report,
            &mut bus,
            db,
            actor,
            &ctx,
            Some(tenant_slug.to_string()),
        )?;
        staged_proposal_ids = staged.into_iter().map(|p| p.id).collect();
    }

    Ok(ShortageAnalyzerOutput {
        analyzer: "shortage_and_3d_fit",
        company,
        plant: target_plant,
        scope_all_plants,
        aps_enabled,
        excluded_project_q_stock_positions: excluded_q_positions,
        report,
        staged_proposal_ids,
    })
}
