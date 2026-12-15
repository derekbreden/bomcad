//! Engineering Change Order (ECO) lifecycle state machine, RBAC (`Permission::ApproveEco`),
//! and append-only event sourcing (`eco.drafted`, `eco.analyzed`, `eco.approved`, `eco.implemented`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, PartId, Permission, PlantId, Revision, WbsId,
};
use bomcad_ops::WorkOrderId;
use bomcad_scene::Scene;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::blast_radius::{
    BlastRadiusInput, BlastRadiusReport, DispositionAction, ImpactSource, WipDisposition,
    compute_blast_radius_authorized,
};
use crate::revisions::{
    Interchangeability, PartRevision, RevisionBomLine, RevisionRegistry, RevisionStatus,
};

/// Unique identifier for an Engineering Change Order (e.g. `ECO-2026-0042`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EcoId(pub String);

impl EcoId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for EcoId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for EcoId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for EcoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Canonical ECO lifecycle states:
/// `Draft -> Analyzed -> PendingApproval -> Approved -> Implemented | Rejected`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcoStatus {
    Draft,
    Analyzed,
    PendingApproval,
    Approved,
    Implemented,
    Rejected,
}

impl EcoStatus {
    /// Where a change order stands, as a person says it.
    pub fn words(self) -> &'static str {
        match self {
            Self::Draft => "a draft",
            Self::Analyzed => "analyzed",
            Self::PendingApproval => "waiting for approval",
            Self::Approved => "approved",
            Self::Implemented => "implemented",
            Self::Rejected => "rejected",
        }
    }
}

/// Engineering reason driving cutover urgency and disposition recommendations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcoReason {
    Safety,
    QualityDefect,
    RegulatoryCompliance,
    CustomerRequest,
    DesignImprovement,
    CostReduction,
    SupplierObsolescence,
}

impl EcoReason {
    /// Returns true when existing non-conforming stock/WIP must NOT be used as-is.
    pub fn is_mandatory(self) -> bool {
        matches!(
            self,
            Self::Safety | Self::QualityDefect | Self::RegulatoryCompliance
        )
    }
}

/// Serializable reference to a 3D CAD [`bomcad_scene::Scene`] snapshot pinned to an ECO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneRef {
    pub path: String,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid_count: Option<usize>,
}

impl SceneRef {
    pub fn from_scene(
        path: impl Into<String>,
        scene: &Scene,
        git_commit: Option<String>,
    ) -> Self {
        Self {
            path: path.into(),
            digest: scene.digest.clone(),
            git_commit,
            solid_count: Some(scene.solids.len()),
        }
    }
}

/// Engineering Change Order aggregate tracking revisions, BOM snapshots, 3D scene references,
/// optional ETO WBS linkage, blast-radius analysis, and approval audit trail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Eco {
    pub id: EcoId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub from_rev: Revision,
    pub to_rev: Revision,
    pub title: String,
    pub description: String,
    pub reason: EcoReason,
    pub interchangeability: Interchangeability,
    pub status: EcoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    pub effective_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    pub currency: Currency,
    pub before_bom: Vec<RevisionBomLine>,
    pub after_bom: Vec<RevisionBomLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub before_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub after_unit_cost: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_scene: Option<SceneRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_scene: Option<SceneRef>,
    /// Optional fixed-point rework cost per unit when existing stock/WIP can be reworked in place.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub rework_cost_per_unit: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blast_radius: Option<BlastRadiusReport>,
    pub drafted_by: String,
    pub drafted_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analyzed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implemented_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implemented_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
}

/// Input parameters for drafting a new [`Eco`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftEcoInput {
    pub id: EcoId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub from_rev: Revision,
    pub to_rev: Revision,
    pub title: String,
    pub description: String,
    pub reason: EcoReason,
    pub interchangeability: Interchangeability,
    pub wbs_id: Option<WbsId>,
    pub effective_date: NaiveDate,
    pub serial_from: Option<String>,
    pub git_commit: Option<String>,
    pub currency: Currency,
    pub before_bom: Vec<RevisionBomLine>,
    pub after_bom: Vec<RevisionBomLine>,
    /// Optional explicit before unit cost; defaults to sum of `before_bom` extended costs.
    pub before_unit_cost: Option<Decimal>,
    /// Optional explicit after unit cost; defaults to sum of `after_bom` extended costs.
    pub after_unit_cost: Option<Decimal>,
    pub before_scene: Option<SceneRef>,
    pub after_scene: Option<SceneRef>,
    pub rework_cost_per_unit: Option<Decimal>,
}

/// Result returned by state-transitioning ECO operations.
#[derive(Debug, Clone)]
pub struct EcoOutcome {
    pub eco: Eco,
    pub event: EventEnvelope,
}

/// Concrete downstream execution plan emitted by [`EcmEngine::implement_eco`] covering BOM
/// effectivity cutover, work-order revision/quantity updates, replacement bar-stock procurement,
/// Customer Change Order quote delta emission, and ERP disposition actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoImplementationPlan {
    pub eco_id: EcoId,
    pub part_id: PartId,
    pub from_rev: Revision,
    pub to_rev: Revision,
    pub effective_date: NaiveDate,
    pub actions: Vec<EcoPlanAction>,
}

/// One executable step inside an [`EcoImplementationPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "plan_action", rename_all = "snake_case")]
pub enum EcoPlanAction {
    /// Cut over master BOM effectivity from `superseded_rev` to `released_rev` as of `effective_from`.
    UpdateBomEffectivity {
        part_id: PartId,
        superseded_rev: Revision,
        released_rev: Revision,
        effective_from: NaiveDate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        serial_from: Option<String>,
        bom_line_count: usize,
    },
    /// Update an in-flight work order's revision and quantities (accounting for scrapped units,
    /// zero-cost cutover of unstarted blanks, and any replacement quantity).
    UpdateWorkOrderRevisionAndQty {
        work_order_id: WorkOrderId,
        part_id: PartId,
        from_rev: Revision,
        to_rev: Revision,
        #[serde(with = "rust_decimal::serde::str")]
        scrapped_qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        cutover_qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        replacement_qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        new_planned_qty: Decimal,
        reason: String,
    },
    /// Procure replacement raw bar stock / billets for scrapped machined WIP.
    ProcureReplacementBarStock {
        work_order_id: WorkOrderId,
        part_id: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        estimated_cost: Decimal,
        currency: Currency,
        reason: String,
    },
    /// Emit a Customer Change Order quote delta covering scrap, replacement stock, rework,
    /// reprogramming/setup fees, and ongoing BOM delta.
    EmitChangeOrderQuoteDelta {
        eco_id: EcoId,
        part_id: PartId,
        from_rev: Revision,
        to_rev: Revision,
        #[serde(with = "rust_decimal::serde::str")]
        subtotal_cost_delta: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        total_quote_delta: Decimal,
        currency: Currency,
        summary: String,
    },
    /// Execute a stock, PO, or WIP disposition action.
    ExecuteDisposition {
        disposition: DispositionAction,
    },
}

impl Eco {
    /// Builds the concrete [`EcoImplementationPlan`] for this ECO's release and blast radius.
    pub fn build_implementation_plan(
        &self,
        released_revision: &PartRevision,
        disposition_actions: &[DispositionAction],
    ) -> EcoImplementationPlan {
        let mut actions = Vec::new();

        // 1. BOM effectivity cutover
        actions.push(EcoPlanAction::UpdateBomEffectivity {
            part_id: self.part_id.clone(),
            superseded_rev: self.from_rev.clone(),
            released_rev: released_revision.rev.clone(),
            effective_from: released_revision.effective_from,
            serial_from: released_revision.serial_from.clone(),
            bom_line_count: released_revision.bom_lines.len(),
        });

        // 2. Work order revision & quantity cutover + replacement bar-stock procurement
        if let Some(report) = &self.blast_radius {
            for wo in &report.affected_work_orders {
                if wo.impact_source != ImpactSource::PrimaryPart {
                    continue;
                }
                if let Some(split) = &wo.wip_split {
                    let scrapped_qty = if split.past_op_disposition == WipDisposition::ScrapWip {
                        split.qty_past_affected_op
                    } else {
                        Decimal::ZERO
                    };
                    let cutover_qty = if split.past_op_disposition == WipDisposition::ScrapWip {
                        split.qty_raw_unstarted
                    } else {
                        split.qty_past_affected_op + split.qty_raw_unstarted
                    };
                    let replacement_qty = split.replacement_bar_stock_qty;
                    let new_planned_qty = (cutover_qty + replacement_qty).normalize();
                    actions.push(EcoPlanAction::UpdateWorkOrderRevisionAndQty {
                        work_order_id: wo.work_order_id.clone(),
                        part_id: wo.part_id.clone(),
                        from_rev: wo.current_revision.clone(),
                        to_rev: self.to_rev.clone(),
                        scrapped_qty: scrapped_qty.normalize(),
                        cutover_qty: cutover_qty.normalize(),
                        replacement_qty: replacement_qty.normalize(),
                        new_planned_qty,
                        reason: wo.rationale.clone(),
                    });
                    if split.replacement_bar_stock_qty > Decimal::ZERO {
                        actions.push(EcoPlanAction::ProcureReplacementBarStock {
                            work_order_id: wo.work_order_id.clone(),
                            part_id: wo.part_id.clone(),
                            qty: split.replacement_bar_stock_qty.normalize(),
                            estimated_cost: split.replacement_bar_stock_cost,
                            currency: wo.currency,
                            reason: format!(
                                "Replace {} scrapped machined unit(s) on WO '{}' for rev '{}'",
                                split.replacement_bar_stock_qty.normalize(),
                                wo.work_order_id,
                                self.to_rev
                            ),
                        });
                    }
                } else if wo.recommended_disposition != WipDisposition::ContinueOldRev {
                    let scrapped_qty = if wo.recommended_disposition == WipDisposition::ScrapWip {
                        wo.remaining_qty
                    } else {
                        Decimal::ZERO
                    };
                    let cutover_qty = if wo.recommended_disposition == WipDisposition::ScrapWip {
                        Decimal::ZERO
                    } else {
                        wo.remaining_qty
                    };
                    actions.push(EcoPlanAction::UpdateWorkOrderRevisionAndQty {
                        work_order_id: wo.work_order_id.clone(),
                        part_id: wo.part_id.clone(),
                        from_rev: wo.current_revision.clone(),
                        to_rev: self.to_rev.clone(),
                        scrapped_qty: scrapped_qty.normalize(),
                        cutover_qty: cutover_qty.normalize(),
                        replacement_qty: scrapped_qty.normalize(),
                        new_planned_qty: wo.remaining_qty.normalize(),
                        reason: wo.rationale.clone(),
                    });
                }
            }

            // 3. Customer Change Order quote delta
            if let Some(co) = &report.customer_change_order_delta {
                actions.push(EcoPlanAction::EmitChangeOrderQuoteDelta {
                    eco_id: co.eco_id.clone(),
                    part_id: co.part_id.clone(),
                    from_rev: co.from_rev.clone(),
                    to_rev: co.to_rev.clone(),
                    subtotal_cost_delta: co.subtotal_cost_delta,
                    total_quote_delta: co.total_quote_delta,
                    currency: co.currency,
                    summary: co.summary.clone(),
                });
            }
        }

        // 4. Concrete ERP disposition actions
        for disp in disposition_actions {
            actions.push(EcoPlanAction::ExecuteDisposition {
                disposition: disp.clone(),
            });
        }

        EcoImplementationPlan {
            eco_id: self.id.clone(),
            part_id: self.part_id.clone(),
            from_rev: self.from_rev.clone(),
            to_rev: self.to_rev.clone(),
            effective_date: self.effective_date,
            actions,
        }
    }
}

/// Result returned by [`EcmEngine::implement_eco`].
#[derive(Debug, Clone)]
pub struct EcoImplementationResult {
    pub eco: Eco,
    pub released_revision: PartRevision,
    pub superseded_revision: Option<PartRevision>,
    pub disposition_actions: Vec<DispositionAction>,
    pub implementation_plan: EcoImplementationPlan,
    pub event: EventEnvelope,
}

// ============================================================================
// Event Sourcing Payloads (`aggregate_type = "eco"`)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EcoDraftedPayload {
    eco: Eco,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EcoAnalyzedPayload {
    eco_id: EcoId,
    analyzed_by: String,
    analyzed_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_scene: Option<SceneRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after_scene: Option<SceneRef>,
    blast_radius: BlastRadiusReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EcoSubmittedPayload {
    eco_id: EcoId,
    submitted_by: String,
    submitted_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EcoApprovedPayload {
    eco_id: EcoId,
    approved_by: String,
    approved_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EcoRejectedPayload {
    eco_id: EcoId,
    rejected_by: String,
    rejected_at: DateTime<Utc>,
    reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EcoImplementedPayload {
    eco_id: EcoId,
    implemented_by: String,
    implemented_at: DateTime<Utc>,
    released_revision: PartRevision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    superseded_revision: Option<PartRevision>,
    disposition_actions: Vec<DispositionAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    implementation_plan: Option<EcoImplementationPlan>,
}

// ============================================================================
// ECM Engine
// ============================================================================

/// Engineering Change Management engine managing the full ECO lifecycle, RBAC checks,
/// automated 3D + ERP blast-radius analysis, revision cutover, and event sourcing.
#[derive(Debug, Default)]
pub struct EcmEngine {
    pub writer_id: String,
    ecos: BTreeMap<EcoId, Eco>,
    eco_aggregate_ids: BTreeMap<EcoId, String>,
    eco_versions: BTreeMap<String, u64>,
}

impl EcmEngine {
    pub fn new(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
            ecos: BTreeMap::new(),
            eco_aggregate_ids: BTreeMap::new(),
            eco_versions: BTreeMap::new(),
        }
    }

    /// Canonical company-scoped `EventStore` aggregate ID for an ECO (`"{company}:{eco_id}"`).
    pub fn aggregate_id(company: &CompanyCode, eco_id: &EcoId) -> String {
        format!("{}:{}", company.as_str(), eco_id.as_str())
    }

    fn matches_eco_aggregate_id(agg_id: &str, company: &CompanyCode, eco_id: &EcoId) -> bool {
        agg_id == Self::aggregate_id(company, eco_id) || agg_id == eco_id.as_str()
    }

    fn stream_id_for_eco(&self, eco: &Eco) -> String {
        self.eco_aggregate_ids
            .get(&eco.id)
            .cloned()
            .unwrap_or_else(|| Self::aggregate_id(&eco.company, &eco.id))
    }

    pub fn eco(&self, id: &EcoId) -> Option<&Eco> {
        self.ecos.get(id)
    }

    pub fn ecos(&self) -> &BTreeMap<EcoId, Eco> {
        &self.ecos
    }

    /// Drafts a new ECO (`EcoStatus::Draft`) and appends `eco.drafted` into `store`.
    pub fn draft_eco(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: DraftEcoInput,
    ) -> ErpResult<EcoOutcome> {
        Authorizer::check(actor, Permission::WriteDraft, &input.company, Some(&input.plant))?;
        if input.id.as_str().trim().is_empty() {
            return Err(ErpError::Validation("ECO id cannot be empty".into()));
        }
        if self.ecos.contains_key(&input.id) {
            return Err(ErpError::Validation(format!(
                "ECO '{}' already exists",
                input.id
            )));
        }
        if input.part_id.as_str().trim().is_empty() {
            return Err(ErpError::Validation("ECO part_id cannot be empty".into()));
        }
        if input.from_rev == input.to_rev {
            return Err(ErpError::Validation(format!(
                "ECO '{}' from_rev and to_rev must differ ('{}')",
                input.id, input.from_rev
            )));
        }
        if let Some(rc) = input.rework_cost_per_unit
            && rc < Decimal::ZERO
        {
            return Err(ErpError::Validation(format!(
                "ECO '{}' rework_cost_per_unit cannot be negative",
                input.id
            )));
        }

        validate_bom_snapshot(&input.id, &input.part_id, "before_bom", &input.before_bom)?;
        validate_bom_snapshot(&input.id, &input.part_id, "after_bom", &input.after_bom)?;

        let before_bom_sum: Decimal = input
            .before_bom
            .iter()
            .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());
        let after_bom_sum: Decimal = input
            .after_bom
            .iter()
            .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());

        let before_unit_cost = input.before_unit_cost.unwrap_or(before_bom_sum);
        let after_unit_cost = input.after_unit_cost.unwrap_or(after_bom_sum);
        if before_unit_cost < Decimal::ZERO || after_unit_cost < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "ECO '{}' unit costs cannot be negative",
                input.id
            )));
        }

        let now = Utc::now();
        let eco = Eco {
            id: input.id.clone(),
            company: input.company.clone(),
            plant: input.plant.clone(),
            part_id: input.part_id,
            from_rev: input.from_rev,
            to_rev: input.to_rev,
            title: input.title,
            description: input.description,
            reason: input.reason,
            interchangeability: input.interchangeability,
            status: EcoStatus::Draft,
            wbs_id: input.wbs_id,
            effective_date: input.effective_date,
            serial_from: input.serial_from,
            git_commit: input.git_commit.clone(),
            currency: input.currency,
            before_bom: input.before_bom,
            after_bom: input.after_bom,
            before_unit_cost,
            after_unit_cost,
            before_scene: input.before_scene,
            after_scene: input.after_scene,
            rework_cost_per_unit: input.rework_cost_per_unit,
            blast_radius: None,
            drafted_by: actor.id.clone(),
            drafted_at: now,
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

        let agg_id = Self::aggregate_id(&eco.company, &eco.id);
        let mut env = EventEnvelope::new(
            eco.company.clone(),
            Some(eco.plant.clone()),
            &actor.id,
            &self.writer_id,
            "eco",
            agg_id.as_str(),
            "eco.drafted",
            serde_json::to_value(EcoDraftedPayload { eco: eco.clone() })?,
        );
        if let Some(sha) = &eco.git_commit {
            env = env.with_git_commit(sha.clone());
        }
        let appended = store.append_expected("eco", &agg_id, 0, &[env])?;
        let event = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("eco.drafted event was not appended".into()))?;

        self.eco_aggregate_ids.insert(eco.id.clone(), agg_id.clone());
        self.eco_versions.insert(agg_id, 1);
        self.ecos.insert(eco.id.clone(), eco.clone());
        Ok(EcoOutcome { eco, event })
    }

    /// Runs automated 3D (`bomcad_compare`) + BOM + live ERP blast-radius analysis on an ECO,
    /// transitions `Draft | Analyzed -> Analyzed`, and appends `eco.analyzed` into `store`.
    pub fn analyze_blast_radius(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        eco_id: &EcoId,
        input: &BlastRadiusInput<'_>,
    ) -> ErpResult<EcoOutcome> {
        let eco = self
            .ecos
            .get(eco_id)
            .ok_or_else(|| ErpError::NotFound(format!("ECO '{eco_id}' not found")))?;
        authorize_eco_scope(actor, Permission::WriteDraft, eco)?;
        if !matches!(eco.status, EcoStatus::Draft | EcoStatus::Analyzed) {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' cannot be analyzed now: it is {}",
                eco.status.words()
            )));
        }

        let report =
            compute_blast_radius_authorized(eco, input, actor, Permission::WriteDraft)?;
        authorize_report_plants(actor, Permission::WriteDraft, &eco.company, &report)?;
        let before_scene_ref = eco.before_scene.clone().or_else(|| {
            input.before_scene.map(|s| {
                SceneRef::from_scene(
                    format!("{}-rev-{}.mesh", eco.part_id, eco.from_rev),
                    s,
                    None,
                )
            })
        });
        let after_scene_ref = eco.after_scene.clone().or_else(|| {
            input.after_scene.map(|s| {
                SceneRef::from_scene(
                    format!("{}-rev-{}.mesh", eco.part_id, eco.to_rev),
                    s,
                    eco.git_commit.clone(),
                )
            })
        });

        let now = Utc::now();
        let payload = EcoAnalyzedPayload {
            eco_id: eco.id.clone(),
            analyzed_by: actor.id.clone(),
            analyzed_at: now,
            before_scene: before_scene_ref.clone(),
            after_scene: after_scene_ref.clone(),
            blast_radius: report.clone(),
        };

        let agg_id = self.stream_id_for_eco(eco);
        let mut env = EventEnvelope::new(
            eco.company.clone(),
            Some(eco.plant.clone()),
            &actor.id,
            &self.writer_id,
            "eco",
            agg_id.as_str(),
            "eco.analyzed",
            serde_json::to_value(&payload)?,
        );
        if let Some(sha) = &eco.git_commit {
            env = env.with_git_commit(sha.clone());
        }
        let expected_version = self.eco_versions.get(&agg_id).copied().unwrap_or(0);
        let appended = store.append_expected("eco", &agg_id, expected_version, &[env])?;
        let event = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("eco.analyzed event was not appended".into()))?;

        self.eco_versions.insert(agg_id, expected_version + 1);
        let eco_mut = self.ecos.get_mut(eco_id).unwrap();
        eco_mut.status = EcoStatus::Analyzed;
        eco_mut.before_scene = before_scene_ref;
        eco_mut.after_scene = after_scene_ref;
        eco_mut.blast_radius = Some(report);
        eco_mut.analyzed_by = Some(actor.id.clone());
        eco_mut.analyzed_at = Some(now);

        Ok(EcoOutcome {
            eco: eco_mut.clone(),
            event,
        })
    }

    /// Submits an analyzed ECO for Change Control Board approval (`Analyzed -> PendingApproval`)
    /// and appends `eco.submitted`.
    pub fn submit_for_approval(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        eco_id: &EcoId,
    ) -> ErpResult<EcoOutcome> {
        let eco = self
            .ecos
            .get(eco_id)
            .ok_or_else(|| ErpError::NotFound(format!("ECO '{eco_id}' not found")))?;
        authorize_eco_scope(actor, Permission::WriteDraft, eco)?;
        if eco.status != EcoStatus::Analyzed {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' must be analyzed before it is submitted for approval: it is {}",
                eco.status.words()
            )));
        }
        if eco.blast_radius.is_none() {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' has no change-impact analysis yet; analyze it first"
            )));
        }

        let now = Utc::now();
        let payload = EcoSubmittedPayload {
            eco_id: eco.id.clone(),
            submitted_by: actor.id.clone(),
            submitted_at: now,
        };
        let agg_id = self.stream_id_for_eco(eco);
        let env = EventEnvelope::new(
            eco.company.clone(),
            Some(eco.plant.clone()),
            &actor.id,
            &self.writer_id,
            "eco",
            agg_id.as_str(),
            "eco.submitted",
            serde_json::to_value(&payload)?,
        );
        let expected_version = self.eco_versions.get(&agg_id).copied().unwrap_or(0);
        let appended = store.append_expected("eco", &agg_id, expected_version, &[env])?;
        let event = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("eco.submitted event was not appended".into()))?;

        self.eco_versions.insert(agg_id, expected_version + 1);
        let eco_mut = self.ecos.get_mut(eco_id).unwrap();
        eco_mut.status = EcoStatus::PendingApproval;
        eco_mut.submitted_by = Some(actor.id.clone());
        eco_mut.submitted_at = Some(now);

        Ok(EcoOutcome {
            eco: eco_mut.clone(),
            event,
        })
    }

    /// Approves an ECO in `PendingApproval` after enforcing `Permission::ApproveEco`,
    /// transitioning to `Approved` and appending `eco.approved`.
    pub fn approve_eco(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        eco_id: &EcoId,
    ) -> ErpResult<EcoOutcome> {
        let eco = self
            .ecos
            .get(eco_id)
            .ok_or_else(|| ErpError::NotFound(format!("ECO '{eco_id}' not found")))?;
        authorize_eco_scope(actor, Permission::ApproveEco, eco)?;
        if eco.status != EcoStatus::PendingApproval {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' can be approved only while it waits for approval: it is {}",
                eco.status.words()
            )));
        }

        let now = Utc::now();
        let payload = EcoApprovedPayload {
            eco_id: eco.id.clone(),
            approved_by: actor.id.clone(),
            approved_at: now,
        };
        let agg_id = self.stream_id_for_eco(eco);
        let mut env = EventEnvelope::new(
            eco.company.clone(),
            Some(eco.plant.clone()),
            &actor.id,
            &self.writer_id,
            "eco",
            agg_id.as_str(),
            "eco.approved",
            serde_json::to_value(&payload)?,
        );
        if let Some(sha) = &eco.git_commit {
            env = env.with_git_commit(sha.clone());
        }
        let expected_version = self.eco_versions.get(&agg_id).copied().unwrap_or(0);
        let appended = store.append_expected("eco", &agg_id, expected_version, &[env])?;
        let event = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("eco.approved event was not appended".into()))?;

        self.eco_versions.insert(agg_id, expected_version + 1);
        let eco_mut = self.ecos.get_mut(eco_id).unwrap();
        eco_mut.status = EcoStatus::Approved;
        eco_mut.approved_by = Some(actor.id.clone());
        eco_mut.approved_at = Some(now);

        Ok(EcoOutcome {
            eco: eco_mut.clone(),
            event,
        })
    }

    /// Rejects an ECO (`Analyzed | PendingApproval -> Rejected`) after enforcing
    /// `Permission::ApproveEco` and appends `eco.rejected`.
    pub fn reject_eco(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        eco_id: &EcoId,
        reason: impl Into<String>,
    ) -> ErpResult<EcoOutcome> {
        let eco = self
            .ecos
            .get(eco_id)
            .ok_or_else(|| ErpError::NotFound(format!("ECO '{eco_id}' not found")))?;
        authorize_eco_scope(actor, Permission::ApproveEco, eco)?;
        if !matches!(eco.status, EcoStatus::Analyzed | EcoStatus::PendingApproval) {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' cannot be rejected now: it is {}",
                eco.status.words()
            )));
        }

        let reason = reason.into();
        if reason.trim().is_empty() {
            return Err(ErpError::Validation("rejection reason cannot be empty".into()));
        }

        let now = Utc::now();
        let payload = EcoRejectedPayload {
            eco_id: eco.id.clone(),
            rejected_by: actor.id.clone(),
            rejected_at: now,
            reason: reason.clone(),
        };
        let agg_id = self.stream_id_for_eco(eco);
        let env = EventEnvelope::new(
            eco.company.clone(),
            Some(eco.plant.clone()),
            &actor.id,
            &self.writer_id,
            "eco",
            agg_id.as_str(),
            "eco.rejected",
            serde_json::to_value(&payload)?,
        );
        let expected_version = self.eco_versions.get(&agg_id).copied().unwrap_or(0);
        let appended = store.append_expected("eco", &agg_id, expected_version, &[env])?;
        let event = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("eco.rejected event was not appended".into()))?;

        self.eco_versions.insert(agg_id, expected_version + 1);
        let eco_mut = self.ecos.get_mut(eco_id).unwrap();
        eco_mut.status = EcoStatus::Rejected;
        eco_mut.rejected_by = Some(actor.id.clone());
        eco_mut.rejected_at = Some(now);
        eco_mut.rejection_reason = Some(reason);

        Ok(EcoOutcome {
            eco: eco_mut.clone(),
            event,
        })
    }

    /// Implements an `Approved` ECO: releases `to_rev` and supersedes `from_rev` inside
    /// `registry`, transitions `Approved -> Implemented`, emits `eco.implemented` into `store`,
    /// and returns the executable downstream [`DispositionAction`]s.
    pub fn implement_eco(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        eco_id: &EcoId,
        registry: &mut RevisionRegistry,
    ) -> ErpResult<EcoImplementationResult> {
        let eco = self
            .ecos
            .get(eco_id)
            .ok_or_else(|| ErpError::NotFound(format!("ECO '{eco_id}' not found")))?;
        authorize_eco_scope(actor, Permission::ApproveEco, eco)?;
        if eco.status != EcoStatus::Approved {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' must be approved before it is implemented: it is {}",
                eco.status.words()
            )));
        }

        let new_rev = PartRevision {
            part_id: eco.part_id.clone(),
            rev: eco.to_rev.clone(),
            status: RevisionStatus::Released,
            effective_from: eco.effective_date,
            effective_to: None,
            serial_from: eco.serial_from.clone(),
            serial_to: None,
            git_commit: eco.git_commit.clone(),
            bom_lines: eco.after_bom.clone(),
            unit_cost: eco.after_unit_cost,
            supersedes: Some(eco.from_rev.clone()),
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: eco.interchangeability.clone(),
        };

        let mut staged_registry = registry.clone();
        let (released_revision, superseded_revision) =
            staged_registry.release_superseding_revision(&eco.from_rev, new_rev)?;

        let disposition_actions = eco
            .blast_radius
            .as_ref()
            .map(|report| {
                report.build_disposition_actions(
                    &eco.to_rev,
                    eco.after_unit_cost,
                    &eco.interchangeability,
                )
            })
            .unwrap_or_default();
        let implementation_plan =
            eco.build_implementation_plan(&released_revision, &disposition_actions);

        let now = Utc::now();
        let payload = EcoImplementedPayload {
            eco_id: eco.id.clone(),
            implemented_by: actor.id.clone(),
            implemented_at: now,
            released_revision: released_revision.clone(),
            superseded_revision: superseded_revision.clone(),
            disposition_actions: disposition_actions.clone(),
            implementation_plan: Some(implementation_plan.clone()),
        };
        let agg_id = self.stream_id_for_eco(eco);
        let mut env = EventEnvelope::new(
            eco.company.clone(),
            Some(eco.plant.clone()),
            &actor.id,
            &self.writer_id,
            "eco",
            agg_id.as_str(),
            "eco.implemented",
            serde_json::to_value(&payload)?,
        );
        if let Some(sha) = &eco.git_commit {
            env = env.with_git_commit(sha.clone());
        }
        let expected_version = self.eco_versions.get(&agg_id).copied().unwrap_or(0);
        let appended = store.append_expected("eco", &agg_id, expected_version, &[env])?;
        let event = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("eco.implemented event was not appended".into()))?;

        self.eco_versions.insert(agg_id, expected_version + 1);
        *registry = staged_registry;

        let eco_mut = self.ecos.get_mut(eco_id).unwrap();
        eco_mut.status = EcoStatus::Implemented;
        eco_mut.implemented_by = Some(actor.id.clone());
        eco_mut.implemented_at = Some(now);

        Ok(EcoImplementationResult {
            eco: eco_mut.clone(),
            released_revision,
            superseded_revision,
            disposition_actions,
            implementation_plan,
            event,
        })
    }

    /// Deterministically replays all `eco.*` events for `company` from `store` to rebuild
    /// complete [`Eco`] state including blast-radius reports and audit trails.
    pub fn replay_from_store(
        store: &dyn EventStore,
        company: &CompanyCode,
        writer_id: impl Into<String>,
    ) -> ErpResult<Self> {
        let mut events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco".into()),
            ..Default::default()
        })?;
        events.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));

        let mut engine = Self::new(writer_id);
        for ev in events {
            if &ev.company != company {
                continue;
            }
            *engine
                .eco_versions
                .entry(ev.aggregate_id.clone())
                .or_insert(0) += 1;
            match ev.event_type.as_str() {
                "eco.drafted" => {
                    let Ok(p) = serde_json::from_value::<EcoDraftedPayload>(ev.payload) else {
                        continue;
                    };
                    if !Self::matches_eco_aggregate_id(&ev.aggregate_id, &ev.company, &p.eco.id)
                        || p.eco.company != ev.company
                        || ev.plant.as_ref() != Some(&p.eco.plant)
                        || p.eco.status != EcoStatus::Draft
                        || p.eco.blast_radius.is_some()
                        || p.eco.analyzed_by.is_some()
                        || p.eco.analyzed_at.is_some()
                        || p.eco.submitted_by.is_some()
                        || p.eco.submitted_at.is_some()
                        || p.eco.approved_by.is_some()
                        || p.eco.approved_at.is_some()
                        || p.eco.implemented_by.is_some()
                        || p.eco.implemented_at.is_some()
                        || p.eco.rejected_by.is_some()
                        || p.eco.rejected_at.is_some()
                        || p.eco.rejection_reason.is_some()
                    {
                        continue;
                    }
                    if !engine.ecos.contains_key(&p.eco.id) {
                        engine
                            .eco_aggregate_ids
                            .insert(p.eco.id.clone(), ev.aggregate_id.clone());
                        engine.ecos.insert(p.eco.id.clone(), p.eco);
                    }
                }
                "eco.analyzed" => {
                    let Ok(p) = serde_json::from_value::<EcoAnalyzedPayload>(ev.payload) else {
                        continue;
                    };
                    if !engine
                        .eco_aggregate_ids
                        .get(&p.eco_id)
                        .is_some_and(|sid| sid == &ev.aggregate_id)
                    {
                        continue;
                    }
                    if let Some(eco) = engine.ecos.get_mut(&p.eco_id) {
                        if ev.company != eco.company
                            || ev.plant.as_ref() != Some(&eco.plant)
                            || !matches!(eco.status, EcoStatus::Draft | EcoStatus::Analyzed)
                        {
                            continue;
                        }
                        eco.status = EcoStatus::Analyzed;
                        eco.before_scene = p.before_scene;
                        eco.after_scene = p.after_scene;
                        eco.blast_radius = Some(p.blast_radius);
                        eco.analyzed_by = Some(p.analyzed_by);
                        eco.analyzed_at = Some(p.analyzed_at);
                    }
                }
                "eco.submitted" => {
                    let Ok(p) = serde_json::from_value::<EcoSubmittedPayload>(ev.payload) else {
                        continue;
                    };
                    if !engine
                        .eco_aggregate_ids
                        .get(&p.eco_id)
                        .is_some_and(|sid| sid == &ev.aggregate_id)
                    {
                        continue;
                    }
                    if let Some(eco) = engine.ecos.get_mut(&p.eco_id) {
                        if ev.company != eco.company
                            || ev.plant.as_ref() != Some(&eco.plant)
                            || eco.status != EcoStatus::Analyzed
                            || eco.blast_radius.is_none()
                        {
                            continue;
                        }
                        eco.status = EcoStatus::PendingApproval;
                        eco.submitted_by = Some(p.submitted_by);
                        eco.submitted_at = Some(p.submitted_at);
                    }
                }
                "eco.approved" => {
                    let Ok(p) = serde_json::from_value::<EcoApprovedPayload>(ev.payload) else {
                        continue;
                    };
                    if !engine
                        .eco_aggregate_ids
                        .get(&p.eco_id)
                        .is_some_and(|sid| sid == &ev.aggregate_id)
                    {
                        continue;
                    }
                    if let Some(eco) = engine.ecos.get_mut(&p.eco_id) {
                        if ev.company != eco.company
                            || ev.plant.as_ref() != Some(&eco.plant)
                            || eco.status != EcoStatus::PendingApproval
                        {
                            continue;
                        }
                        eco.status = EcoStatus::Approved;
                        eco.approved_by = Some(p.approved_by);
                        eco.approved_at = Some(p.approved_at);
                    }
                }
                "eco.rejected" => {
                    let Ok(p) = serde_json::from_value::<EcoRejectedPayload>(ev.payload) else {
                        continue;
                    };
                    if !engine
                        .eco_aggregate_ids
                        .get(&p.eco_id)
                        .is_some_and(|sid| sid == &ev.aggregate_id)
                    {
                        continue;
                    }
                    if let Some(eco) = engine.ecos.get_mut(&p.eco_id) {
                        if ev.company != eco.company
                            || ev.plant.as_ref() != Some(&eco.plant)
                            || !matches!(
                                eco.status,
                                EcoStatus::Draft
                                    | EcoStatus::Analyzed
                                    | EcoStatus::PendingApproval
                            )
                        {
                            continue;
                        }
                        eco.status = EcoStatus::Rejected;
                        eco.rejected_by = Some(p.rejected_by);
                        eco.rejected_at = Some(p.rejected_at);
                        eco.rejection_reason = Some(p.reason);
                    }
                }
                "eco.implemented" => {
                    let Ok(p) = serde_json::from_value::<EcoImplementedPayload>(ev.payload) else {
                        continue;
                    };
                    if !engine
                        .eco_aggregate_ids
                        .get(&p.eco_id)
                        .is_some_and(|sid| sid == &ev.aggregate_id)
                    {
                        continue;
                    }
                    if let Some(eco) = engine.ecos.get_mut(&p.eco_id) {
                        if ev.company != eco.company
                            || ev.plant.as_ref() != Some(&eco.plant)
                            || eco.status != EcoStatus::Approved
                        {
                            continue;
                        }
                        eco.status = EcoStatus::Implemented;
                        eco.implemented_by = Some(p.implemented_by);
                        eco.implemented_at = Some(p.implemented_at);
                    }
                }
                _ => {}
            }
        }
        Ok(engine)
    }
}

fn authorize_eco_scope(actor: &Actor, permission: Permission, eco: &Eco) -> ErpResult<()> {
    Authorizer::check(actor, permission, &eco.company, Some(&eco.plant))?;
    if let Some(report) = &eco.blast_radius {
        authorize_report_plants(actor, permission, &eco.company, report)?;
    }
    Ok(())
}

fn authorize_report_plants(
    actor: &Actor,
    permission: Permission,
    company: &CompanyCode,
    report: &BlastRadiusReport,
) -> ErpResult<()> {
    for plant in report.affected_plants() {
        Authorizer::check(actor, permission, company, Some(&plant))?;
    }
    Ok(())
}

fn validate_bom_snapshot(
    eco_id: &EcoId,
    part_id: &PartId,
    label: &str,
    lines: &[RevisionBomLine],
) -> ErpResult<()> {
    let mut seen = BTreeSet::new();
    for line in lines {
        if &line.component_part_id == part_id {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' {label} line {} cannot reference parent part '{part_id}' (BOM self-loop)",
                line.line_no
            )));
        }
        if line.qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' {label} line {} qty must be positive",
                line.line_no
            )));
        }
        if line.unit_cost < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' {label} line {} unit_cost cannot be negative",
                line.line_no
            )));
        }
        if !seen.insert(line.line_no) {
            return Err(ErpError::Validation(format!(
                "ECO '{eco_id}' {label} duplicate line_no {}",
                line.line_no
            )));
        }
    }
    Ok(())
}
