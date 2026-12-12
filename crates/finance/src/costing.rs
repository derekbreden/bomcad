use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    accounts, AccountCode, Actor, Authorizer, CompanyCode, CostCenter, Currency, ErpError,
    ErpResult, EventStore, FiscalPeriod, FxTable, JournalEntry, JournalLine, PartId, Permission,
    WbsId,
};

use crate::gl::{FinanceEngine, PostedJournal};

const UNIT_COST_PRECISION: u32 = 4;

/// Full industrial standard cost-component split (SAP `CK11N` / `OKTZ` cost component structure).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CostComponentBreakdown {
    #[serde(with = "rust_decimal::serde::str")]
    pub material: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub direct_labor: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_overhead: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub landed_subcontract: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total: Decimal,
}

impl CostComponentBreakdown {
    pub fn new(
        material: Decimal,
        direct_labor: Decimal,
        machine_overhead: Decimal,
        landed_subcontract: Decimal,
    ) -> Self {
        Self {
            material,
            direct_labor,
            machine_overhead,
            landed_subcontract,
            total: material + direct_labor + machine_overhead + landed_subcontract,
        }
    }

    pub fn zero() -> Self {
        Self::default()
    }

    pub fn scale(self, factor: Decimal) -> Self {
        Self::new(
            self.material * factor,
            self.direct_labor * factor,
            self.machine_overhead * factor,
            self.landed_subcontract * factor,
        )
    }

    pub fn rounded(self, dp: u32) -> Self {
        let r = |d: Decimal| d.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        Self::new(
            r(self.material),
            r(self.direct_labor),
            r(self.machine_overhead),
            r(self.landed_subcontract),
        )
    }

    fn try_new(
        material: Decimal,
        direct_labor: Decimal,
        machine_overhead: Decimal,
        landed_subcontract: Decimal,
    ) -> ErpResult<Self> {
        let total = material
            .checked_add(direct_labor)
            .and_then(|v| v.checked_add(machine_overhead))
            .and_then(|v| v.checked_add(landed_subcontract))
            .ok_or_else(|| ErpError::Validation("cost component total numeric overflow".into()))?;
        Ok(Self {
            material,
            direct_labor,
            machine_overhead,
            landed_subcontract,
            total,
        })
    }

    fn try_scale(self, factor: Decimal) -> ErpResult<Self> {
        let material = self
            .material
            .checked_mul(factor)
            .ok_or_else(|| ErpError::Validation("material cost rollup numeric overflow".into()))?;
        let direct_labor = self
            .direct_labor
            .checked_mul(factor)
            .ok_or_else(|| ErpError::Validation("direct labor cost rollup numeric overflow".into()))?;
        let machine_overhead = self.machine_overhead.checked_mul(factor).ok_or_else(|| {
            ErpError::Validation("machine overhead cost rollup numeric overflow".into())
        })?;
        let landed_subcontract = self.landed_subcontract.checked_mul(factor).ok_or_else(|| {
            ErpError::Validation("landed/subcontract cost rollup numeric overflow".into())
        })?;
        Self::try_new(material, direct_labor, machine_overhead, landed_subcontract)
    }

    fn try_rounded(self, dp: u32) -> ErpResult<Self> {
        let r = |d: Decimal| d.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        Self::try_new(
            r(self.material),
            r(self.direct_labor),
            r(self.machine_overhead),
            r(self.landed_subcontract),
        )
    }

    fn try_add(self, other: Self) -> ErpResult<Self> {
        let material = self
            .material
            .checked_add(other.material)
            .ok_or_else(|| ErpError::Validation("material cost sum numeric overflow".into()))?;
        let direct_labor = self
            .direct_labor
            .checked_add(other.direct_labor)
            .ok_or_else(|| ErpError::Validation("direct labor cost sum numeric overflow".into()))?;
        let machine_overhead = self
            .machine_overhead
            .checked_add(other.machine_overhead)
            .ok_or_else(|| {
                ErpError::Validation("machine overhead cost sum numeric overflow".into())
            })?;
        let landed_subcontract = self
            .landed_subcontract
            .checked_add(other.landed_subcontract)
            .ok_or_else(|| {
                ErpError::Validation("landed/subcontract cost sum numeric overflow".into())
            })?;
        Self::try_new(material, direct_labor, machine_overhead, landed_subcontract)
    }
}

impl std::ops::Add for CostComponentBreakdown {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::new(
            self.material + other.material,
            self.direct_labor + other.direct_labor,
            self.machine_overhead + other.machine_overhead,
            self.landed_subcontract + other.landed_subcontract,
        )
    }
}

/// Child BOM edge used during multi-level standard cost rollup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomComponent {
    pub child_part: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity_per_parent: Decimal,
    /// Scrap factor as decimal fraction (e.g. `0.05` = 5% scrap => effective qty = qty * 1.05).
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_factor: Decimal,
}

impl BomComponent {
    pub fn new(child_part: impl Into<PartId>, quantity_per_parent: Decimal) -> Self {
        Self {
            child_part: child_part.into(),
            quantity_per_parent,
            scrap_factor: Decimal::ZERO,
        }
    }

    pub fn with_scrap(mut self, scrap_factor: Decimal) -> Self {
        self.scrap_factor = scrap_factor;
        self
    }

    pub fn effective_quantity(&self) -> Decimal {
        self.quantity_per_parent * (Decimal::ONE + self.scrap_factor)
    }

    fn try_effective_quantity(&self) -> ErpResult<Decimal> {
        let mult = Decimal::ONE.checked_add(self.scrap_factor).ok_or_else(|| {
            ErpError::Validation(format!(
                "BOM child '{}' scrap_factor numeric overflow",
                self.child_part
            ))
        })?;
        self.quantity_per_parent.checked_mul(mult).ok_or_else(|| {
            ErpError::Validation(format!(
                "BOM child '{}' effective_quantity numeric overflow",
                self.child_part
            ))
        })
    }
}

/// Manufacturing routing operation contributing labor, machine overhead, and/or subcontract cost.
/// Setup hours are amortized across the part's `costing_lot_size`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingStep {
    pub operation_no: u32,
    pub work_center: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<CostCenter>,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_hours: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_hours_per_unit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub labor_rate_per_hour: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_hours_per_unit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_overhead_rate_per_hour: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub subcontract_cost_per_unit: Decimal,
}

/// Master-data input for standard costing a purchased or manufactured part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartCostInput {
    pub part_id: PartId,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub costing_lot_size: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub purchased_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub landed_cost_per_unit: Decimal,
    #[serde(default)]
    pub bom: Vec<BomComponent>,
    #[serde(default)]
    pub routing: Vec<RoutingStep>,
}

impl PartCostInput {
    pub fn purchased(
        part_id: impl Into<PartId>,
        currency: Currency,
        unit_cost: Decimal,
        landed_cost: Decimal,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            currency,
            costing_lot_size: Decimal::ONE,
            purchased_unit_cost: unit_cost,
            landed_cost_per_unit: landed_cost,
            bom: Vec::new(),
            routing: Vec::new(),
        }
    }

    pub fn manufactured(
        part_id: impl Into<PartId>,
        currency: Currency,
        costing_lot_size: Decimal,
        bom: Vec<BomComponent>,
        routing: Vec<RoutingStep>,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            currency,
            costing_lot_size,
            purchased_unit_cost: Decimal::ZERO,
            landed_cost_per_unit: Decimal::ZERO,
            bom,
            routing,
        }
    }
}

/// Catalog of parts, BOM structures, and routings fed into multi-level standard cost rollup.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CostingCatalog {
    pub parts: BTreeMap<PartId, PartCostInput>,
}

impl CostingCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, part: PartCostInput) {
        self.parts.insert(part.part_id.clone(), part);
    }

    pub fn get(&self, part_id: &PartId) -> Option<&PartCostInput> {
        self.parts.get(part_id)
    }
}

/// Contribution of a direct BOM child to its parent's standard cost rollup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomChildCostContribution {
    pub child_part: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity_per_parent: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_factor: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub effective_quantity: Decimal,
    pub child_rollup: StandardCostRollup,
    pub extended_contribution: CostComponentBreakdown,
}

/// Output of SAP `CK11N`-equivalent multi-level BOM + routing standard cost rollup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandardCostRollup {
    pub part_id: PartId,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub costing_lot_size: Decimal,
    pub as_of: NaiveDate,
    /// Value added at this assembly level (own direct material, routing labor/overhead, subcontract).
    pub own_components: CostComponentBreakdown,
    /// Full rolled-up standard cost split across all BOM levels.
    pub rolled_up: CostComponentBreakdown,
    pub children: Vec<BomChildCostContribution>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_unit_cost: Decimal,
}

/// Request to revalue existing on-hand inventory to a newly released standard cost (`CK40N`/`MR21`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandardCostRevaluationRequest {
    pub revaluation_id: String,
    pub company: CompanyCode,
    pub part_id: PartId,
    pub posting_date: NaiveDate,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub on_hand_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub old_standard_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub new_standard_cost: Decimal,
    pub inventory_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variance_account: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<CostCenter>,
}

/// Output of posting a standard-cost inventory revaluation variance journal entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandardCostRevaluationResult {
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub on_hand_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub old_standard_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub new_standard_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_delta: Decimal,
    /// Positive = inventory write-up (Dr Inventory, Cr Variance); negative = write-down (Dr Variance, Cr Inventory).
    #[serde(with = "rust_decimal::serde::str")]
    pub total_revaluation_amount: Decimal,
    pub journal: Option<PostedJournal>,
}

/// Performs a multi-level BOM + routing standard cost rollup (`CK11N`).
pub fn rollup_standard_cost(
    catalog: &CostingCatalog,
    part_id: &PartId,
    as_of: NaiveDate,
) -> ErpResult<StandardCostRollup> {
    rollup_standard_cost_with_fx(catalog, part_id, as_of, None)
}

/// Multi-level BOM + routing standard cost rollup with optional cross-currency conversion via [`FxTable`].
pub fn rollup_standard_cost_with_fx(
    catalog: &CostingCatalog,
    part_id: &PartId,
    as_of: NaiveDate,
    fx_table: Option<&FxTable>,
) -> ErpResult<StandardCostRollup> {
    let mut visiting = BTreeSet::new();
    let mut cache = BTreeMap::new();
    rollup_recursive(catalog, part_id, as_of, fx_table, &mut visiting, &mut cache)
}

fn validate_part_input(input: &PartCostInput) -> ErpResult<()> {
    if input.costing_lot_size <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "part '{}' costing_lot_size must be positive",
            input.part_id
        )));
    }
    if input.purchased_unit_cost < Decimal::ZERO || input.landed_cost_per_unit < Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "part '{}' unit costs must be non-negative",
            input.part_id
        )));
    }
    for comp in &input.bom {
        if comp.quantity_per_parent <= Decimal::ZERO || comp.scrap_factor < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "invalid BOM edge {} -> {}: quantity must be > 0 and scrap >= 0",
                input.part_id, comp.child_part
            )));
        }
    }
    for step in &input.routing {
        if step.setup_hours < Decimal::ZERO
            || step.run_hours_per_unit < Decimal::ZERO
            || step.labor_rate_per_hour < Decimal::ZERO
            || step.machine_hours_per_unit < Decimal::ZERO
            || step.machine_overhead_rate_per_hour < Decimal::ZERO
            || step.subcontract_cost_per_unit < Decimal::ZERO
        {
            return Err(ErpError::Validation(format!(
                "invalid routing step {} on part '{}': values must be non-negative",
                step.operation_no, input.part_id
            )));
        }
    }
    Ok(())
}

fn rollup_recursive(
    catalog: &CostingCatalog,
    part_id: &PartId,
    as_of: NaiveDate,
    fx_table: Option<&FxTable>,
    visiting: &mut BTreeSet<PartId>,
    cache: &mut BTreeMap<PartId, StandardCostRollup>,
) -> ErpResult<StandardCostRollup> {
    if let Some(cached) = cache.get(part_id) {
        return Ok(cached.clone());
    }
    if !visiting.insert(part_id.clone()) {
        return Err(ErpError::Validation(format!(
            "circular BOM cycle detected involving part '{part_id}'"
        )));
    }

    let input = catalog.get(part_id).ok_or_else(|| {
        ErpError::NotFound(format!("part '{part_id}' not found in costing catalog"))
    })?;
    validate_part_input(input)?;

    let mut own_material = input.purchased_unit_cost;
    let mut own_labor = Decimal::ZERO;
    let mut own_machine_oh = Decimal::ZERO;
    let mut own_landed_sub = input.landed_cost_per_unit;

    for step in &input.routing {
        let setup_per_unit = step
            .setup_hours
            .checked_div(input.costing_lot_size)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "routing step {} setup_hours division overflow on part '{}'",
                    step.operation_no, input.part_id
                ))
            })?;
        let labor_hours = setup_per_unit
            .checked_add(step.run_hours_per_unit)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "routing step {} labor_hours numeric overflow on part '{}'",
                    step.operation_no, input.part_id
                ))
            })?;
        let step_labor = labor_hours
            .checked_mul(step.labor_rate_per_hour)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "routing step {} labor cost numeric overflow on part '{}'",
                    step.operation_no, input.part_id
                ))
            })?;
        own_labor = own_labor.checked_add(step_labor).ok_or_else(|| {
            ErpError::Validation(format!(
                "accumulated labor cost numeric overflow on part '{}'",
                input.part_id
            ))
        })?;

        if step.machine_overhead_rate_per_hour > Decimal::ZERO {
            let machine_hours = if step.machine_hours_per_unit > Decimal::ZERO {
                setup_per_unit
                    .checked_add(step.machine_hours_per_unit)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "routing step {} machine_hours numeric overflow on part '{}'",
                            step.operation_no, input.part_id
                        ))
                    })?
            } else {
                Decimal::ZERO
            };
            let step_oh = machine_hours
                .checked_mul(step.machine_overhead_rate_per_hour)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "routing step {} machine overhead numeric overflow on part '{}'",
                        step.operation_no, input.part_id
                    ))
                })?;
            own_machine_oh = own_machine_oh.checked_add(step_oh).ok_or_else(|| {
                ErpError::Validation(format!(
                    "accumulated machine overhead numeric overflow on part '{}'",
                    input.part_id
                ))
            })?;
        }

        own_landed_sub = own_landed_sub
            .checked_add(step.subcontract_cost_per_unit)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "accumulated subcontract cost numeric overflow on part '{}'",
                    input.part_id
                ))
            })?;
    }

    // Protect against negative drift (already validated >= 0).
    own_material = own_material.max(Decimal::ZERO);
    let own_components =
        CostComponentBreakdown::try_new(own_material, own_labor, own_machine_oh, own_landed_sub)?
            .try_rounded(UNIT_COST_PRECISION)?;

    let mut children_out = Vec::with_capacity(input.bom.len());
    let mut rolled_accum = own_components;

    for edge in &input.bom {
        let child_rollup =
            rollup_recursive(catalog, &edge.child_part, as_of, fx_table, visiting, cache)?;
        let fx_factor = if child_rollup.currency == input.currency {
            Decimal::ONE
        } else if let Some(table) = fx_table {
            table.rate(child_rollup.currency, input.currency, as_of)?
        } else {
            return Err(ErpError::CurrencyMismatch {
                expected: input.currency,
                actual: child_rollup.currency,
            });
        };

        let effective_qty = edge.try_effective_quantity()?;
        let scale_factor = effective_qty.checked_mul(fx_factor).ok_or_else(|| {
            ErpError::Validation(format!(
                "BOM child '{}' effective_qty * fx_factor numeric overflow on part '{}'",
                edge.child_part, input.part_id
            ))
        })?;
        let extended = child_rollup
            .rolled_up
            .try_scale(scale_factor)?
            .try_rounded(UNIT_COST_PRECISION)?;
        rolled_accum = rolled_accum.try_add(extended)?;

        children_out.push(BomChildCostContribution {
            child_part: edge.child_part.clone(),
            quantity_per_parent: edge.quantity_per_parent,
            scrap_factor: edge.scrap_factor,
            effective_quantity: effective_qty,
            child_rollup,
            extended_contribution: extended,
        });
    }

    let rolled_up = rolled_accum.try_rounded(UNIT_COST_PRECISION)?;
    let result = StandardCostRollup {
        part_id: part_id.clone(),
        currency: input.currency,
        costing_lot_size: input.costing_lot_size,
        as_of,
        own_components,
        rolled_up,
        children: children_out,
        total_unit_cost: rolled_up.total,
    };

    visiting.remove(part_id);
    cache.insert(part_id.clone(), result.clone());
    Ok(result)
}

impl FinanceEngine {
    /// Posts a standard-cost inventory revaluation variance journal entry (`CK40N`/`MR21`).
    pub fn post_standard_cost_revaluation(
        &self,
        store: &dyn EventStore,
        actor: &Actor,
        req: &StandardCostRevaluationRequest,
    ) -> ErpResult<StandardCostRevaluationResult> {
        Authorizer::check(actor, Permission::PostJournal, &req.company, None)?;
        if req.revaluation_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "revaluation_id must not be empty".into(),
            ));
        }
        if req.on_hand_qty < Decimal::ZERO
            || req.old_standard_cost < Decimal::ZERO
            || req.new_standard_cost < Decimal::ZERO
        {
            return Err(ErpError::Validation(
                "on_hand_qty and standard costs must be non-negative".into(),
            ));
        }

        let unit_delta = req
            .new_standard_cost
            .checked_sub(req.old_standard_cost)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "standard-cost revaluation unit_delta numeric overflow for part '{}'",
                    req.part_id
                ))
            })?;
        let total_reval = unit_delta
            .checked_mul(req.on_hand_qty)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "standard-cost revaluation total numeric overflow for part '{}'",
                    req.part_id
                ))
            })?
            .round_dp_with_strategy(
                req.currency.minor_units(),
                RoundingStrategy::MidpointNearestEven,
            );

        if total_reval.is_zero() {
            return Ok(StandardCostRevaluationResult {
                part_id: req.part_id.clone(),
                on_hand_qty: req.on_hand_qty,
                old_standard_cost: req.old_standard_cost,
                new_standard_cost: req.new_standard_cost,
                unit_delta,
                total_revaluation_amount: Decimal::ZERO,
                journal: None,
            });
        }

        let variance_account = req
            .variance_account
            .clone()
            .unwrap_or_else(|| AccountCode::from(accounts::MFG_USAGE_VARIANCE));
        let abs_amt = total_reval.abs();

        let (inv_line, var_line) = if total_reval > Decimal::ZERO {
            // Inventory value increases: Dr Inventory, Cr Revaluation Variance
            let mut inv = JournalLine::debit(
                req.inventory_account.clone(),
                abs_amt,
                req.currency,
                format!(
                    "Std cost write-up {} ({} -> {}) x {}",
                    req.part_id, req.old_standard_cost, req.new_standard_cost, req.on_hand_qty
                ),
            )
            .with_part(Some(req.part_id.clone()), None)
            .with_wbs(req.wbs.clone());
            inv.cost_center = req.cost_center.clone();

            let mut var = JournalLine::credit(
                variance_account,
                abs_amt,
                req.currency,
                format!("Std cost revaluation variance (favorable) for {}", req.part_id),
            )
            .with_part(Some(req.part_id.clone()), None)
            .with_wbs(req.wbs.clone());
            var.cost_center = req.cost_center.clone();
            (inv, var)
        } else {
            // Inventory value decreases: Dr Revaluation Variance, Cr Inventory
            let mut var = JournalLine::debit(
                variance_account,
                abs_amt,
                req.currency,
                format!("Std cost revaluation variance (unfavorable) for {}", req.part_id),
            )
            .with_part(Some(req.part_id.clone()), None)
            .with_wbs(req.wbs.clone());
            var.cost_center = req.cost_center.clone();

            let mut inv = JournalLine::credit(
                req.inventory_account.clone(),
                abs_amt,
                req.currency,
                format!(
                    "Std cost write-down {} ({} -> {}) x {}",
                    req.part_id, req.old_standard_cost, req.new_standard_cost, req.on_hand_qty
                ),
            )
            .with_part(Some(req.part_id.clone()), None)
            .with_wbs(req.wbs.clone());
            inv.cost_center = req.cost_center.clone();
            (inv, var)
        };

        let entry = JournalEntry {
            id: format!("STD-REVAL-{}", req.revaluation_id),
            company: req.company.clone(),
            posting_date: req.posting_date,
            document_date: req.posting_date,
            period: FiscalPeriod::from_date(req.posting_date),
            reference: format!("CK40N:{}", req.part_id),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![inv_line, var_line],
            posted_by: actor.id.clone(),
        };

        // Run standard entry validation first (e.g. currency mismatch / COA / duplicate ID checks).
        self.validate_entry_for_posting(store, &entry, false)?;

        // Refuse posting directly to LedgerService-owned inventory control accounts (1300/1310/1320/1330/1340/1390)
        // from FinanceEngine without updating the paired MATDOC stock cost layers, which would break
        // MATDOC-to-ACDOCA reconciliation. Standard-cost inventory revaluation must run via LedgerService.
        if matches!(
            req.inventory_account.as_str(),
            accounts::INVENTORY_RAW
                | accounts::INVENTORY_WIP
                | accounts::INVENTORY_FG
                | accounts::INVENTORY_Q_STOCK
                | accounts::INVENTORY_QUARANTINE
                | accounts::INTERCOMPANY_IN_TRANSIT
        ) {
            return Err(ErpError::Validation(format!(
                "cannot post standard-cost revaluation directly to LedgerService-owned inventory account '{}' via FinanceEngine without updating MATDOC cost layers; use LedgerService::revalue_standard_cost to update stock layers and GL atomically",
                req.inventory_account.as_str()
            )));
        }

        let journal = self.post_journal(store, actor, entry)?;
        Ok(StandardCostRevaluationResult {
            part_id: req.part_id.clone(),
            on_hand_qty: req.on_hand_qty,
            old_standard_cost: req.old_standard_cost,
            new_standard_cost: req.new_standard_cost,
            unit_delta,
            total_revaluation_amount: total_reval,
            journal: Some(journal),
        })
    }
}
