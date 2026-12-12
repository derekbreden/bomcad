use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{Money, PartId, Qty};
use bomcad_ops::{Routing, RoutingId, RoutingOperation};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::error::{ConfiguratorError, ConfiguratorResult, ConstraintViolation};
use crate::model::{
    Characteristic, CharacteristicValue, ComparisonOp, ConstraintRule, ExplodedBom,
    ExplodedBomLine, ExplodedManufacturing, PriceBreakdownLine, PricingRule, ProductModel,
    QuotePricing, TriBool,
};

/// User-supplied partial or complete characteristic assignments.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigurationInput {
    pub values: BTreeMap<String, CharacteristicValue>,
}

impl ConfigurationInput {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(
        mut self,
        characteristic: impl Into<String>,
        value: impl Into<CharacteristicValue>,
    ) -> Self {
        self.values.insert(characteristic.into(), value.into());
        self
    }

    pub fn set(
        &mut self,
        characteristic: impl Into<String>,
        value: impl Into<CharacteristicValue>,
    ) -> &mut Self {
        self.values.insert(characteristic.into(), value.into());
        self
    }

    pub fn get(&self, characteristic: &str) -> Option<&CharacteristicValue> {
        self.values.get(characteristic)
    }
}

/// Complete, constraint-validated configuration produced by [`ConfigurationSolver`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolvedConfiguration {
    pub family_code: String,
    pub values: BTreeMap<String, CharacteristicValue>,
    /// Characteristics whose values were automatically deduced by constraint propagation.
    pub propagated: BTreeSet<String>,
    /// Characteristics filled from their model defaults after propagation.
    pub defaulted: BTreeSet<String>,
}

impl SolvedConfiguration {
    pub fn get(&self, name: &str) -> Option<&CharacteristicValue> {
        self.values.get(name)
    }

    pub fn require_str(&self, name: &str) -> ConfiguratorResult<&str> {
        self.values
            .get(name)
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "expected enum/text characteristic '{name}' in solved configuration '{}'",
                    self.family_code
                ))
            })
    }

    pub fn require_int(&self, name: &str) -> ConfiguratorResult<i64> {
        self.values
            .get(name)
            .and_then(|v| v.as_i64())
            .ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "expected integer characteristic '{name}' in solved configuration '{}'",
                    self.family_code
                ))
            })
    }

    pub fn require_f64(&self, name: &str) -> ConfiguratorResult<f64> {
        self.values
            .get(name)
            .and_then(|v| v.as_f64())
            .ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "expected numeric characteristic '{name}' in solved configuration '{}'",
                    self.family_code
                ))
            })
    }

    pub fn require_decimal(&self, name: &str) -> ConfiguratorResult<Decimal> {
        self.values
            .get(name)
            .and_then(|v| v.as_decimal())
            .ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "expected numeric characteristic '{name}' in solved configuration '{}'",
                    self.family_code
                ))
            })
    }

    pub fn require_bool(&self, name: &str) -> ConfiguratorResult<bool> {
        self.values
            .get(name)
            .and_then(|v| v.as_bool())
            .ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "expected bool characteristic '{name}' in solved configuration '{}'",
                    self.family_code
                ))
            })
    }
}

/// An option eliminated during interactive domain pruning, naming the rule responsible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrunedOption {
    pub value: CharacteristicValue,
    pub rule_id: String,
    pub reason: String,
}

/// Surviving and pruned options for a single characteristic given a partial configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableDomain {
    pub characteristic: String,
    pub allowed: Vec<CharacteristicValue>,
    pub pruned: Vec<PrunedOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric_bounds: Option<(Decimal, Decimal)>,
}

/// Real constraint propagation, validation, domain pruning, and Super-BOM/Super-Routing solver.
pub struct ConfigurationSolver;

impl ConfigurationSolver {
    /// Validates inputs, propagates implied values to a fixed point, applies compatible defaults,
    /// verifies every declarative constraint rule, and checks completeness.
    pub fn solve_and_validate(
        model: &ProductModel,
        input: &ConfigurationInput,
    ) -> ConfiguratorResult<SolvedConfiguration> {
        model.validate_definition()?;

        // 1. Validate every supplied value against its characteristic domain.
        let mut values = BTreeMap::new();
        for (name, raw_val) in &input.values {
            let def = model.characteristic(name).ok_or_else(|| {
                ConfiguratorError::UnknownCharacteristic(name.clone(), model.family_code.clone())
            })?;
            let normalized = normalize_for_domain(&def.characteristic, raw_val);
            def.characteristic
                .validate_value(&normalized)
                .map_err(|reason| ConfiguratorError::DomainViolation {
                    characteristic: name.clone(),
                    value: raw_val.to_string(),
                    reason,
                })?;
            values.insert(name.clone(), normalized);
        }

        // 2. Fixed-point constraint propagation.
        let mut propagated = BTreeSet::new();
        let mut domains = initial_domains(model, &values);
        let mut propagation_conflicts = propagate_to_fixed_point(
            model,
            &mut values,
            &mut domains,
            &mut propagated,
        );

        // 3. Apply defaults for still-unassigned characteristics when valid, then re-propagate.
        let mut defaulted = BTreeSet::new();
        let mut applied_default = true;
        while applied_default && propagation_conflicts.is_empty() {
            applied_default = false;
            for def in &model.characteristics {
                if values.contains_key(&def.name) {
                    continue;
                }
                if let Some(default_val) = &def.default {
                    let candidate = normalize_for_domain(&def.characteristic, default_val);
                    let allowed_by_domain = domains
                        .get(&def.name)
                        .is_none_or(|dom| dom.iter().any(|v| v.semantically_equal(&candidate)));
                    if allowed_by_domain {
                        values.insert(def.name.clone(), candidate.clone());
                        domains.insert(def.name.clone(), vec![candidate]);
                        defaulted.insert(def.name.clone());
                        applied_default = true;
                        propagation_conflicts.extend(propagate_to_fixed_point(
                            model,
                            &mut values,
                            &mut domains,
                            &mut propagated,
                        ));
                        break;
                    }
                }
            }
        }

        // 4. Evaluate every declarative constraint rule on the resulting state.
        let mut violations = evaluate_all_rules(model, &values);
        for conflict in propagation_conflicts {
            if !violations.iter().any(|v| v.rule_id == conflict.rule_id) {
                violations.push(conflict);
            }
        }
        if !violations.is_empty() {
            return Err(ConfiguratorError::ConstraintConflict(violations));
        }

        // 5. Check completeness for all required characteristics.
        let missing: Vec<String> = model
            .characteristics
            .iter()
            .filter(|def| def.required && !values.contains_key(&def.name))
            .map(|def| def.name.clone())
            .collect();
        if !missing.is_empty() {
            return Err(ConfiguratorError::IncompleteConfiguration(missing));
        }

        Ok(SolvedConfiguration {
            family_code: model.family_code.clone(),
            values,
            propagated,
            defaulted,
        })
    }

    /// Computes surviving valid options and pruned options (with rule explanations) for
    /// `characteristic` given a `partial` configuration.
    pub fn available_options(
        model: &ProductModel,
        partial: &ConfigurationInput,
        characteristic: &str,
    ) -> ConfiguratorResult<AvailableDomain> {
        model.validate_definition()?;

        let target_def = model.characteristic(characteristic).ok_or_else(|| {
            ConfiguratorError::UnknownCharacteristic(
                characteristic.to_string(),
                model.family_code.clone(),
            )
        })?;

        // Validate partial selections (excluding `characteristic` itself so a user can re-pick it).
        let mut base_values = BTreeMap::new();
        for (name, raw_val) in &partial.values {
            let def = model.characteristic(name).ok_or_else(|| {
                ConfiguratorError::UnknownCharacteristic(name.clone(), model.family_code.clone())
            })?;
            let normalized = normalize_for_domain(&def.characteristic, raw_val);
            def.characteristic
                .validate_value(&normalized)
                .map_err(|reason| ConfiguratorError::DomainViolation {
                    characteristic: name.clone(),
                    value: raw_val.to_string(),
                    reason,
                })?;
            if name != characteristic {
                base_values.insert(name.clone(), normalized);
            }
        }

        // Propagate implications of the other fixed selections first.
        let mut base_propagated = BTreeSet::new();
        let mut base_domains = initial_domains(model, &base_values);
        let _ = propagate_to_fixed_point(
            model,
            &mut base_values,
            &mut base_domains,
            &mut base_propagated,
        );
        // Remove target if propagation already pinned it, so we report every candidate's exact reason.
        base_values.remove(characteristic);

        let mut allowed = Vec::new();
        let mut pruned = Vec::new();

        if let Some(candidates) = target_def.characteristic.enumerate_values() {
            for candidate in candidates {
                let mut probe_values = base_values.clone();
                probe_values.insert(characteristic.to_string(), candidate.clone());
                let mut probe_domains = initial_domains(model, &probe_values);
                let mut probe_prop = BTreeSet::new();
                let prop_conflicts = propagate_to_fixed_point(
                    model,
                    &mut probe_values,
                    &mut probe_domains,
                    &mut probe_prop,
                );
                let mut rule_conflicts = evaluate_all_rules(model, &probe_values);
                rule_conflicts.extend(prop_conflicts);

                if let Some(first) = rule_conflicts.into_iter().next() {
                    pruned.push(PrunedOption {
                        value: candidate,
                        rule_id: first.rule_id,
                        reason: first.explanation,
                    });
                } else {
                    allowed.push(candidate);
                }
            }
        }

        // Compute tightened numeric bounds for numeric characteristics.
        let numeric_bounds = target_def.characteristic.numeric_bounds().and_then(|(mut lo, mut hi)| {
            if !allowed.is_empty() {
                let min_v = allowed.iter().filter_map(|v| v.as_decimal()).min()?;
                let max_v = allowed.iter().filter_map(|v| v.as_decimal()).max()?;
                return Some((min_v, max_v));
            }
            for rule in &model.rules {
                if let ConstraintRule::NumericComparison {
                    when,
                    characteristic: rule_char,
                    op,
                    threshold,
                    ..
                } = rule
                    && rule_char == characteristic
                    && when.eval_partial(&base_values) == TriBool::True
                    && let Some(rhs) = threshold.eval_partial(&base_values)
                {
                    match op {
                        ComparisonOp::Gte => lo = lo.max(rhs),
                        ComparisonOp::Gt => lo = lo.max(rhs + Decimal::new(1, 4)),
                        ComparisonOp::Lte => hi = hi.min(rhs),
                        ComparisonOp::Lt => hi = hi.min(rhs - Decimal::new(1, 4)),
                        ComparisonOp::Eq => {
                            lo = lo.max(rhs);
                            hi = hi.min(rhs);
                        }
                        ComparisonOp::Neq => {}
                    }
                }
            }
            (lo <= hi).then_some((lo, hi))
        });

        Ok(AvailableDomain {
            characteristic: characteristic.to_string(),
            allowed,
            pruned,
            numeric_bounds,
        })
    }

    /// Explodes a solved configuration into variant-specific BOM, real `bomcad_ops::Routing`,
    /// itemized pricing/costing/margin, and manufacturing lead time.
    pub fn explode(
        model: &ProductModel,
        solved: &SolvedConfiguration,
    ) -> ConfiguratorResult<ExplodedManufacturing> {
        let currency = model.pricing.currency;
        let round_money = |amount: Decimal| Money::new(amount, currency).rounded();

        // 1. Explode Super-BOM
        let mut bom_lines = Vec::new();
        let mut total_material = Money::zero(currency);
        let mut max_procurement_lead_days = 0u32;

        for item in &model.super_bom {
            if !item.selection.eval_complete(&solved.values) {
                continue;
            }
            let qty_val = item.quantity.evaluate(&solved.values)?;
            if qty_val <= Decimal::ZERO {
                continue;
            }
            if item.unit_cost.currency != currency {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "Super-BOM item {} ('{}') currency {} does not match pricing currency {}",
                    item.item_no, item.part_id, item.unit_cost.currency, currency
                )));
            }
            let ext_amt = item.unit_cost.amount.checked_mul(qty_val).ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "Super-BOM item {} ('{}') extended cost overflow ({} * {qty_val})",
                    item.item_no, item.part_id, item.unit_cost.amount
                ))
            })?;
            let extended = Money::new(ext_amt, currency).rounded();
            total_material = total_material.checked_add(extended)?;
            max_procurement_lead_days = max_procurement_lead_days.max(item.lead_time_days);
            bom_lines.push(ExplodedBomLine {
                item_no: item.item_no,
                part_id: item.part_id.clone(),
                description: item.description.clone(),
                category: item.category.clone(),
                qty: Qty::new(qty_val, item.unit),
                unit_cost: item.unit_cost,
                extended_cost: extended,
                lead_time_days: item.lead_time_days,
                solid_name: item.solid_name.clone(),
            });
        }

        let bom = ExplodedBom {
            family_code: model.family_code.clone(),
            lines: bom_lines,
            total_material_cost: total_material.rounded(),
            max_procurement_lead_days,
        };

        // 2. Explode Super-Routing into a real `bomcad_ops::Routing`
        let mut operations = Vec::new();
        let mut shop_days_acc = Decimal::ZERO;

        for op in &model.super_routing {
            if !op.selection.eval_complete(&solved.values) {
                continue;
            }
            let setup_minutes = op.setup_minutes.evaluate(&solved.values)?.max(Decimal::ZERO);
            let run_minutes = op.run_minutes.evaluate(&solved.values)?.max(Decimal::ZERO);
            let wc = model.work_centers.get(&op.work_center_id).ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "Super-Routing op {} references unknown work center '{}'",
                    op.seq, op.work_center_id
                ))
            })?;
            wc.validate().map_err(|e| {
                ConfiguratorError::InvalidModel(format!(
                    "Super-Routing op {} work center '{}' is invalid: {e}",
                    op.seq, op.work_center_id
                ))
            })?;
            if wc.daily_capacity_minutes == 0 {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "Super-Routing op {} work center '{}' has zero daily_capacity_minutes",
                    op.seq, op.work_center_id
                )));
            }
            let total_op_minutes = setup_minutes
                .checked_add(run_minutes)
                .and_then(|v| v.checked_add(op.queue_minutes))
                .ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "Super-Routing op {} total minutes numeric overflow",
                        op.seq
                    ))
                })?;
            let op_days = total_op_minutes
                .checked_div(Decimal::from(wc.daily_capacity_minutes))
                .ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "Super-Routing op {} shop days division overflow",
                        op.seq
                    ))
                })?;
            shop_days_acc = shop_days_acc.checked_add(op_days).ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "Super-Routing op {} cumulative shop days numeric overflow",
                    op.seq
                ))
            })?;

            operations.push(RoutingOperation {
                seq: op.seq,
                work_center_id: op.work_center_id.clone(),
                description: op.description.clone(),
                setup_minutes,
                run_minutes_per_unit: run_minutes,
                queue_minutes: op.queue_minutes,
                linked_plate_or_guide: op.linked_plate_or_guide.clone(),
            });
        }
        operations.sort_by_key(|o| o.seq);

        let routing = Routing {
            id: RoutingId::new(format!("RTG-{}-CFG", model.family_code)),
            part_id: PartId::new(model.family_code.clone()),
            revision: model.revision.clone(),
            plant: model.plant.clone(),
            operations,
        };
        routing.validate()?;

        let (labor_dec, machine_dec) =
            routing.planned_conversion_cost(Decimal::ONE, &model.work_centers, currency)?;
        let labor_cost = round_money(labor_dec);
        let machine_cost = round_money(machine_dec);
        let conversion_cost = labor_cost.checked_add(machine_cost)?.rounded();
        let total_cost = bom.total_material_cost.checked_add(conversion_cost)?.rounded();

        // 3. Explode Pricing Schedule (base + option adders + formula surcharges + percentage surcharges)
        let base_price = round_money(model.pricing.base_price);
        let mut running_subtotal = base_price.amount;
        let mut breakdown = Vec::new();
        let mut percentage_rules = Vec::new();

        for rule in &model.pricing.rules {
            match rule {
                PricingRule::OptionAdder {
                    id,
                    description,
                    condition,
                    amount,
                } => {
                    if condition.eval_complete(&solved.values) {
                        let line_money = round_money(*amount);
                        running_subtotal = running_subtotal
                            .checked_add(line_money.amount)
                            .ok_or_else(|| {
                                ConfiguratorError::InvalidModel(format!(
                                    "pricing OptionAdder '{id}' subtotal numeric overflow"
                                ))
                            })?;
                        breakdown.push(PriceBreakdownLine {
                            rule_id: id.clone(),
                            description: description.clone(),
                            amount: line_money,
                        });
                    }
                }
                PricingRule::FormulaSurcharge {
                    id,
                    description,
                    condition,
                    expr,
                } => {
                    if condition.eval_complete(&solved.values) {
                        let raw = expr.evaluate(&solved.values)?;
                        let line_money = round_money(raw);
                        running_subtotal = running_subtotal
                            .checked_add(line_money.amount)
                            .ok_or_else(|| {
                                ConfiguratorError::InvalidModel(format!(
                                    "pricing FormulaSurcharge '{id}' subtotal numeric overflow"
                                ))
                            })?;
                        breakdown.push(PriceBreakdownLine {
                            rule_id: id.clone(),
                            description: description.clone(),
                            amount: line_money,
                        });
                    }
                }
                PricingRule::PercentageSurcharge {
                    id,
                    description,
                    condition,
                    percent,
                } => {
                    if condition.eval_complete(&solved.values) {
                        percentage_rules.push((id.clone(), description.clone(), *percent));
                    }
                }
            }
        }

        let subtotal_before_pct = running_subtotal;
        for (id, description, percent) in percentage_rules {
            let surcharge = subtotal_before_pct
                .checked_mul(percent)
                .and_then(|v| v.checked_div(Decimal::from(100)))
                .or_else(|| {
                    subtotal_before_pct
                        .checked_div(Decimal::from(100))
                        .and_then(|v| v.checked_mul(percent))
                })
                .ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "pricing PercentageSurcharge '{id}' numeric overflow ({subtotal_before_pct} * {percent}%)"
                    ))
                })?;
            let line_money = round_money(surcharge);
            running_subtotal = running_subtotal
                .checked_add(line_money.amount)
                .ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "pricing PercentageSurcharge '{id}' subtotal numeric overflow"
                    ))
                })?;
            breakdown.push(PriceBreakdownLine {
                rule_id: id,
                description,
                amount: line_money,
            });
        }

        let list_price = round_money(running_subtotal);
        let gross_margin = list_price.checked_sub(total_cost)?.rounded();
        let margin_percent = if list_price.is_positive() {
            gross_margin
                .amount
                .checked_mul(Decimal::from(100))
                .and_then(|v| v.checked_div(list_price.amount))
                .or_else(|| {
                    gross_margin
                        .amount
                        .checked_div(list_price.amount)
                        .and_then(|v| v.checked_mul(Decimal::from(100)))
                })
                .ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "margin_percent numeric overflow (gross_margin={}, list_price={})",
                        gross_margin.amount, list_price.amount
                    ))
                })?
                .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
        } else {
            Decimal::ZERO
        };

        let pricing = QuotePricing {
            currency,
            base_price,
            breakdown,
            list_price,
            material_cost: bom.total_material_cost,
            labor_cost,
            machine_cost,
            conversion_cost,
            total_cost,
            gross_margin,
            margin_percent,
        };

        let shop_lead_days = if routing.operations.is_empty() {
            0
        } else {
            shop_days_acc
                .ceil()
                .to_u32()
                .ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "shop_lead_days numeric overflow ({shop_days_acc})"
                    ))
                })?
                .max(1)
        };
        let total_lead_days = max_procurement_lead_days
            .checked_add(shop_lead_days)
            .ok_or_else(|| {
                ConfiguratorError::InvalidModel(format!(
                    "total_lead_days u32 overflow ({max_procurement_lead_days} + {shop_lead_days})"
                ))
            })?;

        Ok(ExplodedManufacturing {
            bom,
            routing,
            pricing,
            shop_lead_days,
            total_lead_days,
        })
    }
}

fn normalize_for_domain(
    domain: &Characteristic,
    value: &CharacteristicValue,
) -> CharacteristicValue {
    match (domain, value) {
        (Characteristic::DecimalRange { .. }, CharacteristicValue::Int(i)) => {
            CharacteristicValue::Decimal(Decimal::from(*i))
        }
        (Characteristic::DecimalRange { .. }, CharacteristicValue::Decimal(d)) => {
            CharacteristicValue::Decimal(d.normalize())
        }
        _ => value.clone(),
    }
}

fn initial_domains(
    model: &ProductModel,
    assigned: &BTreeMap<String, CharacteristicValue>,
) -> BTreeMap<String, Vec<CharacteristicValue>> {
    let mut domains = BTreeMap::new();
    for def in &model.characteristics {
        if let Some(val) = assigned.get(&def.name) {
            domains.insert(def.name.clone(), vec![val.clone()]);
        } else if let Some(opts) = def.characteristic.enumerate_values() {
            domains.insert(def.name.clone(), opts);
        }
    }
    domains
}

/// Propagates constraints to a fixed point, pruning discrete domains and promoting singleton
/// domains to assigned values. Returns any rule conflicts that emptied a domain.
fn propagate_to_fixed_point(
    model: &ProductModel,
    values: &mut BTreeMap<String, CharacteristicValue>,
    domains: &mut BTreeMap<String, Vec<CharacteristicValue>>,
    propagated: &mut BTreeSet<String>,
) -> Vec<ConstraintViolation> {
    let mut conflicts = Vec::new();
    let max_passes = model.characteristics.len().saturating_mul(4).max(8);

    for _ in 0..max_passes {
        let mut changed = false;

        for rule in &model.rules {
            match rule {
                ConstraintRule::Requires {
                    id,
                    when,
                    characteristic,
                    allowed_values,
                    explanation,
                } => {
                    if when.eval_partial(values) == TriBool::True
                        && let Some(dom) = domains.get_mut(characteristic)
                    {
                        let before = dom.len();
                        dom.retain(|v| allowed_values.iter().any(|a| v.semantically_equal(a)));
                        if dom.len() < before {
                            changed = true;
                        }
                        if dom.is_empty() {
                            push_unique_conflict(&mut conflicts, rule, id, explanation);
                        }
                    }

                    // Contrapositive pruning: if `characteristic` cannot satisfy `allowed_values`,
                    // prune any candidate of an unassigned variable in `when` that would activate `when`.
                    let target_impossible = match values.get(characteristic) {
                        Some(actual) => !allowed_values.iter().any(|a| actual.semantically_equal(a)),
                        None => domains.get(characteristic).is_some_and(|dom| {
                            !dom.iter()
                                .any(|v| allowed_values.iter().any(|a| v.semantically_equal(a)))
                        }),
                    };
                    if target_impossible {
                        let mut vars = BTreeSet::new();
                        when.collect_characteristics(&mut vars);
                        for var in vars {
                            if values.contains_key(&var) {
                                continue;
                            }
                            if let Some(dom) = domains.get_mut(&var) {
                                let before = dom.len();
                                dom.retain(|cand| {
                                    let mut test = values.clone();
                                    test.insert(var.clone(), cand.clone());
                                    when.eval_partial(&test) != TriBool::True
                                });
                                if dom.len() < before {
                                    changed = true;
                                }
                                if dom.is_empty() {
                                    push_unique_conflict(&mut conflicts, rule, id, explanation);
                                }
                            }
                        }
                    }
                }
                ConstraintRule::Excludes {
                    id,
                    when,
                    excludes,
                    explanation,
                } => {
                    let mut vars = BTreeSet::new();
                    when.collect_characteristics(&mut vars);
                    excludes.collect_characteristics(&mut vars);
                    for var in vars {
                        if values.contains_key(&var) {
                            continue;
                        }
                        if let Some(dom) = domains.get_mut(&var) {
                            let before = dom.len();
                            dom.retain(|cand| {
                                let mut test = values.clone();
                                test.insert(var.clone(), cand.clone());
                                !(when.eval_partial(&test) == TriBool::True
                                    && excludes.eval_partial(&test) == TriBool::True)
                            });
                            if dom.len() < before {
                                changed = true;
                            }
                            if dom.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                        }
                    }
                }
                ConstraintRule::CompatibilityTable {
                    id,
                    characteristics,
                    allowed_tuples,
                    explanation,
                } => {
                    let surviving: Vec<&Vec<CharacteristicValue>> = allowed_tuples
                        .iter()
                        .filter(|row| {
                            characteristics.iter().enumerate().all(|(col, cname)| {
                                let cell = &row[col];
                                if let Some(assigned) = values.get(cname) {
                                    assigned.semantically_equal(cell)
                                } else if let Some(dom) = domains.get(cname) {
                                    dom.iter().any(|d| d.semantically_equal(cell))
                                } else {
                                    true
                                }
                            })
                        })
                        .collect();

                    if surviving.is_empty() {
                        push_unique_conflict(&mut conflicts, rule, id, explanation);
                        continue;
                    }

                    for (col, cname) in characteristics.iter().enumerate() {
                        if let Some(dom) = domains.get_mut(cname) {
                            let before = dom.len();
                            dom.retain(|cand| {
                                surviving
                                    .iter()
                                    .any(|row| row[col].semantically_equal(cand))
                            });
                            if dom.len() < before {
                                changed = true;
                            }
                            if dom.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                        }
                    }
                }
                ConstraintRule::NumericComparison {
                    id,
                    when,
                    characteristic,
                    op,
                    threshold,
                    explanation,
                } => {
                    if when.eval_partial(values) == TriBool::True
                        && let Some(rhs) = threshold.eval_partial(values)
                        && let Some(dom) = domains.get_mut(characteristic)
                    {
                        let before = dom.len();
                        dom.retain(|cand| {
                            cand.as_decimal()
                                .is_some_and(|lhs| op.evaluate(lhs, rhs))
                        });
                        if dom.len() < before {
                            changed = true;
                        }
                        if dom.is_empty() {
                            push_unique_conflict(&mut conflicts, rule, id, explanation);
                        }
                    }

                    // Contrapositive pruning when target & threshold already violate the comparison.
                    if let (Some(lhs), Some(rhs)) = (
                        values.get(characteristic).and_then(|v| v.as_decimal()),
                        threshold.eval_partial(values),
                    ) && !op.evaluate(lhs, rhs)
                    {
                        let mut vars = BTreeSet::new();
                        when.collect_characteristics(&mut vars);
                        for var in vars {
                            if values.contains_key(&var) {
                                continue;
                            }
                            if let Some(dom) = domains.get_mut(&var) {
                                let before = dom.len();
                                dom.retain(|cand| {
                                    let mut test = values.clone();
                                    test.insert(var.clone(), cand.clone());
                                    when.eval_partial(&test) != TriBool::True
                                });
                                if dom.len() < before {
                                    changed = true;
                                }
                                if dom.is_empty() {
                                    push_unique_conflict(&mut conflicts, rule, id, explanation);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Promote any singleton discrete domain to an assigned value.
        for def in &model.characteristics {
            if values.contains_key(&def.name) {
                continue;
            }
            if let Some(dom) = domains.get(&def.name)
                && dom.len() == 1
            {
                values.insert(def.name.clone(), dom[0].clone());
                propagated.insert(def.name.clone());
                changed = true;
            }
        }

        if !changed {
            break;
        }
    }

    conflicts
}

fn push_unique_conflict(
    conflicts: &mut Vec<ConstraintViolation>,
    rule: &ConstraintRule,
    id: &str,
    explanation: &str,
) {
    if !conflicts.iter().any(|c| c.rule_id == id) {
        conflicts.push(ConstraintViolation {
            rule_id: id.to_string(),
            explanation: explanation.to_string(),
            characteristics: rule.referenced_characteristics(),
        });
    }
}

/// Evaluates every declarative constraint rule against the given assignment map, returning all violations.
fn evaluate_all_rules(
    model: &ProductModel,
    values: &BTreeMap<String, CharacteristicValue>,
) -> Vec<ConstraintViolation> {
    let mut violations = Vec::new();
    for rule in &model.rules {
        if let Some(violation) = check_rule(rule, values) {
            violations.push(violation);
        }
    }
    violations
}

fn check_rule(
    rule: &ConstraintRule,
    values: &BTreeMap<String, CharacteristicValue>,
) -> Option<ConstraintViolation> {
    match rule {
        ConstraintRule::Requires {
            id,
            when,
            characteristic,
            allowed_values,
            explanation,
        } => {
            if when.eval_partial(values) == TriBool::True
                && let Some(actual) = values.get(characteristic)
                && !allowed_values.iter().any(|a| actual.semantically_equal(a))
            {
                return Some(ConstraintViolation {
                    rule_id: id.clone(),
                    explanation: format!(
                        "{explanation} (selected {characteristic}={actual}, allowed: [{}])",
                        allowed_values
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    characteristics: rule.referenced_characteristics(),
                });
            }
            None
        }
        ConstraintRule::Excludes {
            id,
            when,
            excludes,
            explanation,
        } => {
            if when.eval_partial(values) == TriBool::True
                && excludes.eval_partial(values) == TriBool::True
            {
                return Some(ConstraintViolation {
                    rule_id: id.clone(),
                    explanation: explanation.clone(),
                    characteristics: rule.referenced_characteristics(),
                });
            }
            None
        }
        ConstraintRule::CompatibilityTable {
            id,
            characteristics,
            allowed_tuples,
            explanation,
        } => {
            let any_assigned = characteristics.iter().any(|c| values.contains_key(c));
            if !any_assigned {
                return None;
            }
            let compatible = allowed_tuples.iter().any(|row| {
                characteristics.iter().enumerate().all(|(col, cname)| {
                    match values.get(cname) {
                        Some(actual) => actual.semantically_equal(&row[col]),
                        None => true,
                    }
                })
            });
            if !compatible {
                let chosen = characteristics
                    .iter()
                    .filter_map(|c| values.get(c).map(|v| format!("{c}={v}")))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Some(ConstraintViolation {
                    rule_id: id.clone(),
                    explanation: format!("{explanation} (incompatible combination: {chosen})"),
                    characteristics: rule.referenced_characteristics(),
                });
            }
            None
        }
        ConstraintRule::NumericComparison {
            id,
            when,
            characteristic,
            op,
            threshold,
            explanation,
        } => {
            if when.eval_partial(values) == TriBool::True
                && let (Some(lhs), Some(rhs)) = (
                    values.get(characteristic).and_then(|v| v.as_decimal()),
                    threshold.eval_partial(values),
                )
                && !op.evaluate(lhs, rhs)
            {
                return Some(ConstraintViolation {
                    rule_id: id.clone(),
                    explanation: format!(
                        "{explanation} (got {characteristic}={lhs}, required {} {rhs})",
                        op.symbol()
                    ),
                    characteristics: rule.referenced_characteristics(),
                });
            }
            None
        }
    }
}
