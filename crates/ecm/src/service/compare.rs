//! 3D CAD revision comparison paired with live ERP ECO blast-radius analysis.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_cad_bridge::service::{InlineSceneInput, resolve_scene_with_file_id};
use bomcad_compare::compare_scenes_with_fallback;
use bomcad_erp_core::{PartId, Revision};
use bomcad_ledger::StockLedger;
use bomcad_ledger::inventory_service::{company_currency, enforce_read, resolve_company_code};
use bomcad_ops::{OpsEngine, WorkOrder, WorkOrderId};
use bomcad_platform_db::TenantDb;
use bomcad_procure::PurchaseOrder;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use crate::{
    BlastRadiusInput, BlastRadiusOptions, Eco, EcoId, EcoReason, EcoStatus, Interchangeability,
    RevisionBomLine, SceneRef, WorkOrderOpSplit, compute_blast_radius,
};

use super::{
    ECM_WRITER_ID, EcmCaller, EcmOutcome, EcmServiceError, EcmServiceResult,
    hydrate_open_purchase_orders, parse_opt_decimal, parse_process_kind, resolve_default_plant,
};

fn default_rev_a() -> String {
    "A".to_string()
}

fn default_rev_b() -> String {
    "B".to_string()
}

fn default_eco_reason() -> EcoReason {
    EcoReason::CustomerRequest
}

fn default_interchangeability() -> Interchangeability {
    Interchangeability::NonInterchangeable
}

#[derive(Debug, Deserialize)]
pub struct CompareEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default = "default_rev_a")]
    pub from_rev: String,
    #[serde(default = "default_rev_b")]
    pub to_rev: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_eco_reason")]
    pub reason: EcoReason,
    #[serde(default = "default_interchangeability")]
    pub interchangeability: Interchangeability,
    #[serde(default)]
    pub before_scene: Option<InlineSceneInput>,
    #[serde(default)]
    pub after_scene: Option<InlineSceneInput>,
    #[serde(default)]
    pub before_file_id: Option<String>,
    #[serde(default)]
    pub after_file_id: Option<String>,
    #[serde(default)]
    pub before_path: Option<String>,
    #[serde(default)]
    pub after_path: Option<String>,
    #[serde(default)]
    pub before_bom: Vec<RevisionBomLine>,
    #[serde(default)]
    pub after_bom: Vec<RevisionBomLine>,
    #[serde(default)]
    pub before_unit_cost: Option<String>,
    #[serde(default)]
    pub after_unit_cost: Option<String>,
    #[serde(default)]
    pub process_kind: Option<String>,
    #[serde(default)]
    pub affected_op_seq: Option<u32>,
    #[serde(default)]
    pub wip_op_splits: BTreeMap<WorkOrderId, WorkOrderOpSplit>,
    #[serde(default)]
    pub replacement_bar_stock_unit_cost: Option<String>,
    #[serde(default)]
    pub change_order_setup_reprogram_fee: Option<String>,
    #[serde(default)]
    pub change_order_markup_pct: Option<String>,
    #[serde(default)]
    pub extra_work_orders: Vec<WorkOrder>,
    #[serde(default)]
    pub extra_purchase_orders: Vec<PurchaseOrder>,
}

/// Runs 3D CAD geometry comparison and live ERP blast-radius analysis over stock, POs, and WOs.
pub fn compare_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    req: CompareEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_read(lc, &company)?;
    let plant = resolve_default_plant(db, &company, req.plant.as_deref())?;
    let process_kind = parse_process_kind(req.process_kind.as_deref())?;

    let before_scene = resolve_scene_with_file_id(
        caller.host_roots,
        db,
        &company,
        req.before_file_id.as_deref(),
        req.before_scene,
        req.before_path.as_deref(),
        "before_scene",
    )?;
    let after_scene = resolve_scene_with_file_id(
        caller.host_roots,
        db,
        &company,
        req.after_file_id.as_deref(),
        req.after_scene,
        req.after_path.as_deref(),
        "after_scene",
    )?;

    let comparison = compare_scenes_with_fallback(&before_scene, &after_scene)
        .map_err(|e| EcmServiceError::Validation(format!("3D scene comparison failed: {e}")))?;

    let stock_ledger = StockLedger::project(db, &company)?;
    let currency = company_currency(db, &company)?;
    let purchase_orders =
        hydrate_open_purchase_orders(db, &company, currency, req.extra_purchase_orders)?;

    let mut work_orders = req.extra_work_orders;
    let mut seen_wo_ids: BTreeSet<WorkOrderId> = work_orders.iter().map(|w| w.id.clone()).collect();
    let mut ops = OpsEngine::new(ECM_WRITER_ID);
    if ops.replay_orders_from_store(db, Some(&company)).is_ok() {
        for wo in ops.work_orders().values() {
            if seen_wo_ids.insert(wo.id.clone()) {
                work_orders.push(wo.clone());
            }
        }
    }

    let part_id = PartId::new(
        req.part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| after_scene.solids.first().map(|s| s.name.as_str()))
            .or_else(|| before_scene.solids.first().map(|s| s.name.as_str()))
            .unwrap_or("PART-CAD"),
    );
    let eco_id = EcoId::new(
        req.eco_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ECO-COMPARE"),
    );

    let eco = Eco {
        id: eco_id,
        company: company.clone(),
        plant: plant.clone(),
        part_id: part_id.clone(),
        from_rev: Revision::new(&req.from_rev),
        to_rev: Revision::new(&req.to_rev),
        title: req.title.unwrap_or_else(|| {
            format!(
                "CAD Compare ECO {} ({} -> {})",
                part_id.as_str(),
                req.from_rev,
                req.to_rev
            )
        }),
        description: req
            .description
            .unwrap_or_else(|| comparison.summary.words.clone()),
        reason: req.reason,
        interchangeability: req.interchangeability,
        status: EcoStatus::Draft,
        wbs_id: None,
        effective_date: Utc::now().date_naive(),
        serial_from: None,
        git_commit: None,
        currency,
        before_bom: req.before_bom,
        after_bom: req.after_bom,
        before_unit_cost: parse_opt_decimal(req.before_unit_cost.as_deref(), "before_unit_cost")?
            .unwrap_or(Decimal::ZERO),
        after_unit_cost: parse_opt_decimal(req.after_unit_cost.as_deref(), "after_unit_cost")?
            .unwrap_or(Decimal::ZERO),
        before_scene: Some(SceneRef::from_scene(
            req.before_path.as_deref().unwrap_or("before"),
            &before_scene,
            None,
        )),
        after_scene: Some(SceneRef::from_scene(
            req.after_path.as_deref().unwrap_or("after"),
            &after_scene,
            None,
        )),
        rework_cost_per_unit: None,
        blast_radius: None,
        drafted_by: caller.actor.id.clone(),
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

    let options = BlastRadiusOptions {
        process_kind,
        affected_op_seq: req.affected_op_seq,
        wip_op_splits: req.wip_op_splits,
        replacement_bar_stock_unit_cost: parse_opt_decimal(
            req.replacement_bar_stock_unit_cost.as_deref(),
            "replacement_bar_stock_unit_cost",
        )?,
        change_order_setup_reprogram_fee: parse_opt_decimal(
            req.change_order_setup_reprogram_fee.as_deref(),
            "change_order_setup_reprogram_fee",
        )?,
        change_order_markup_pct: parse_opt_decimal(
            req.change_order_markup_pct.as_deref(),
            "change_order_markup_pct",
        )?,
        use_name_fallback_compare: true,
        ..BlastRadiusOptions::default()
    };

    let mut blast_input = BlastRadiusInput::with_scenes(
        &before_scene,
        &after_scene,
        &stock_ledger,
        &purchase_orders,
        &work_orders,
    );
    blast_input.options = options;

    let blast_radius = compute_blast_radius(&eco, &blast_input)?;

    Ok(EcmOutcome::ok(json!({
        "company": company.as_str(),
        "plant": plant.as_str(),
        "compare_summary": comparison.summary,
        "compare_ms": comparison.ms,
        "computed_solids": comparison.computed,
        "blast_radius": blast_radius,
    })))
}
