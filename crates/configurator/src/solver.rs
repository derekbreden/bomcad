use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{Money, PartId, Qty};
use bomcad_ops::{Routing, RoutingId, RoutingOperation};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::error::{ConfiguratorError, ConfiguratorResult, ConstraintViolation};
use crate::model::{
    Characteristic, CharacteristicValue, ComparisonOp, ConstraintRule, ExplodedBom,
    ExplodedBomLine, ExplodedManufacturing, Predicate, PriceBreakdownLine, PricingRule,
    ProductModel, QuotePricing, TriBool,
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

        // 2. Fixed-point constraint propagation (discrete domains + numeric intervals).
        let mut propagated = BTreeSet::new();
        let mut domains = initial_domains(model, &values);
        let mut intervals = initial_intervals(model, &values);
        let propagation_conflicts = propagate_to_fixed_point(
            model,
            &mut values,
            &mut domains,
            &mut intervals,
            &mut propagated,
        );

        // 3. Tentatively apply defaults for still-unassigned characteristics, committing only when
        //    propagation and full rule evaluation succeed cleanly (skipping incompatible defaults
        //    even on continuous or >4096-value numeric ranges).
        let mut defaulted = BTreeSet::new();
        let mut applied_default = true;
        while applied_default && propagation_conflicts.is_empty() {
            applied_default = false;
            for def in &model.characteristics {
                if values.contains_key(&def.name) {
                    continue;
                }
                let Some(default_val) = &def.default else {
                    continue;
                };
                let candidate = normalize_for_domain(&def.characteristic, default_val);
                let allowed_by_domain = domains
                    .get(&def.name)
                    .is_none_or(|dom| dom.iter().any(|v| v.semantically_equal(&candidate)));
                let allowed_by_interval = intervals
                    .get(&def.name)
                    .is_none_or(|iv| candidate.as_decimal().is_some_and(|d| iv.contains(d)));
                if !allowed_by_domain || !allowed_by_interval {
                    continue;
                }

                let mut trial_values = values.clone();
                let mut trial_domains = domains.clone();
                let mut trial_intervals = intervals.clone();
                let mut trial_propagated = propagated.clone();

                trial_values.insert(def.name.clone(), candidate.clone());
                trial_domains.insert(def.name.clone(), vec![candidate.clone()]);
                if let Some(d) = candidate.as_decimal()
                    && let Some(iv) = trial_intervals.get_mut(&def.name)
                {
                    iv.pin_to(d);
                }

                let trial_prop_conflicts = propagate_to_fixed_point(
                    model,
                    &mut trial_values,
                    &mut trial_domains,
                    &mut trial_intervals,
                    &mut trial_propagated,
                );
                let trial_rule_violations = evaluate_all_rules(model, &trial_values);

                if trial_prop_conflicts.is_empty() && trial_rule_violations.is_empty() {
                    values = trial_values;
                    domains = trial_domains;
                    intervals = trial_intervals;
                    propagated = trial_propagated;
                    defaulted.insert(def.name.clone());
                    applied_default = true;
                    break;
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

        // 5. Check completeness for all required characteristics and active conditional rules.
        let mut missing_set: BTreeSet<String> = model
            .characteristics
            .iter()
            .filter(|def| def.required && !values.contains_key(&def.name))
            .map(|def| def.name.clone())
            .collect();
        let mut extra_conflicts = Vec::new();
        for rule in &model.rules {
            match rule {
                ConstraintRule::Requires {
                    id,
                    when,
                    characteristic,
                    allowed_values,
                    explanation,
                } => {
                    if when.eval_partial(&values) == TriBool::True
                        && !values.contains_key(characteristic)
                    {
                        if allowed_values.is_empty() {
                            extra_conflicts.push(ConstraintViolation {
                                rule_id: id.clone(),
                                explanation: format!(
                                    "{explanation} (no allowed values for required characteristic '{characteristic}')"
                                ),
                                characteristics: rule.referenced_characteristics(),
                            });
                        } else {
                            missing_set.insert(characteristic.clone());
                        }
                    }
                }
                ConstraintRule::NumericComparison {
                    id,
                    when,
                    characteristic,
                    threshold,
                    explanation,
                    ..
                } => {
                    if when.eval_partial(&values) == TriBool::True {
                        let mut rule_missing = false;
                        if !values.contains_key(characteristic) {
                            missing_set.insert(characteristic.clone());
                            rule_missing = true;
                        }
                        let mut thresh_vars = BTreeSet::new();
                        threshold.collect_characteristics(&mut thresh_vars);
                        for v in thresh_vars {
                            if !values.contains_key(&v) {
                                missing_set.insert(v);
                                rule_missing = true;
                            }
                        }
                        if !rule_missing
                            && (values
                                .get(characteristic)
                                .and_then(|v| v.as_decimal())
                                .is_none()
                                || threshold.eval_partial(&values).is_none())
                        {
                            extra_conflicts.push(ConstraintViolation {
                                rule_id: id.clone(),
                                explanation: format!(
                                    "{explanation} (unable to evaluate numeric comparison on '{characteristic}')"
                                ),
                                characteristics: rule.referenced_characteristics(),
                            });
                        }
                    }
                }
                ConstraintRule::CompatibilityTable {
                    characteristics, ..
                } => {
                    if characteristics.iter().any(|c| values.contains_key(c)) {
                        for c in characteristics {
                            if !values.contains_key(c) {
                                missing_set.insert(c.clone());
                            }
                        }
                    }
                }
                ConstraintRule::Excludes { .. } => {}
            }
        }
        if !extra_conflicts.is_empty() {
            return Err(ConfiguratorError::ConstraintConflict(extra_conflicts));
        }
        if !missing_set.is_empty() {
            return Err(ConfiguratorError::IncompleteConfiguration(
                missing_set.into_iter().collect(),
            ));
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

        let mut allowed = Vec::new();
        let mut pruned = Vec::new();

        // Probe each discrete candidate directly from raw `base_values` (without pre-propagating
        // `base_values`) so cascades derived from a forced target value cannot leak into other
        // candidate probes and blame the wrong constraint rule.
        let candidates_opt = target_def.characteristic.enumerate_values();
        let is_enumerated = candidates_opt.is_some();
        if let Some(candidates) = candidates_opt {
            for candidate in candidates {
                let mut probe_values = base_values.clone();
                probe_values.insert(characteristic.to_string(), candidate.clone());
                let mut probe_domains = initial_domains(model, &probe_values);
                let mut probe_intervals = initial_intervals(model, &probe_values);
                let mut probe_prop = BTreeSet::new();
                let prop_conflicts = propagate_to_fixed_point(
                    model,
                    &mut probe_values,
                    &mut probe_domains,
                    &mut probe_intervals,
                    &mut probe_prop,
                );
                let mut rule_conflicts = evaluate_all_rules(model, &probe_values);
                for conflict in prop_conflicts {
                    if !rule_conflicts.iter().any(|v| v.rule_id == conflict.rule_id) {
                        rule_conflicts.push(conflict);
                    }
                }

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

        // Compute step-aligned tightened numeric bounds for numeric characteristics.
        let numeric_bounds = if target_def.characteristic.numeric_bounds().is_none() {
            None
        } else if is_enumerated {
            if allowed.is_empty() {
                None
            } else {
                let min_v = allowed.iter().filter_map(|v| v.as_decimal()).min();
                let max_v = allowed.iter().filter_map(|v| v.as_decimal()).max();
                min_v.zip(max_v)
            }
        } else {
            let mut prop_values = base_values;
            let mut prop_domains = initial_domains(model, &prop_values);
            let mut prop_intervals = initial_intervals(model, &prop_values);
            let mut prop_set = BTreeSet::new();
            let prop_conflicts = propagate_to_fixed_point(
                model,
                &mut prop_values,
                &mut prop_domains,
                &mut prop_intervals,
                &mut prop_set,
            );
            let rule_conflicts = evaluate_all_rules(model, &prop_values);
            if !prop_conflicts.is_empty() || !rule_conflicts.is_empty() {
                None
            } else if let Some(dom) = prop_domains.get(characteristic) {
                let min_v = dom.iter().filter_map(|v| v.as_decimal()).min();
                let max_v = dom.iter().filter_map(|v| v.as_decimal()).max();
                min_v.zip(max_v)
            } else {
                prop_intervals
                    .get(characteristic)
                    .and_then(NumericInterval::bounds)
            }
        };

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
            if item.unit_cost.amount < Decimal::ZERO {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "Super-BOM item {} ('{}') unit_cost cannot be negative: {}",
                    item.item_no, item.part_id, item.unit_cost
                )));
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
            if wc.currency != currency {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "Super-Routing op {} work center '{}' currency {} does not match pricing currency {}",
                    op.seq, op.work_center_id, wc.currency, currency
                )));
            }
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
                min_send_ahead: None,
                auto_release_on_confirm: false,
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
        // Buy-only / purchased variants may match 0 internal routing operations (0 conversion cost,
        // 0 shop lead days); validate non-empty routings through canonical `bomcad_ops::Routing`.
        if !routing.operations.is_empty() {
            routing.validate()?;
        }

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

/// Continuous or step-aligned interval domain tracked for numeric characteristics during
/// constraint propagation (including continuous `DecimalRange` and >4096-value ranges).
#[derive(Debug, Clone, PartialEq, Eq)]
struct NumericInterval {
    lo: Decimal,
    lo_inclusive: bool,
    hi: Decimal,
    hi_inclusive: bool,
    excluded: BTreeSet<Decimal>,
    empty: bool,
}

impl NumericInterval {
    fn empty() -> Self {
        Self {
            lo: Decimal::ONE,
            lo_inclusive: false,
            hi: Decimal::ZERO,
            hi_inclusive: false,
            excluded: BTreeSet::new(),
            empty: true,
        }
    }

    fn from_characteristic(ch: &Characteristic) -> Option<Self> {
        match ch {
            Characteristic::IntRange { min, max, step } => {
                if *step <= 0 || *max < *min {
                    return Some(Self::empty());
                }
                let span = (*max as i128) - (*min as i128);
                let max_aligned = (*min as i128) + (span / (*step as i128)) * (*step as i128);
                Some(Self {
                    lo: Decimal::from(*min),
                    lo_inclusive: true,
                    hi: Decimal::from(max_aligned),
                    hi_inclusive: true,
                    excluded: BTreeSet::new(),
                    empty: false,
                })
            }
            Characteristic::DecimalRange { min, max, step } => {
                if *step < Decimal::ZERO || *max < *min {
                    return Some(Self::empty());
                }
                let hi = if *step > Decimal::ZERO {
                    match align_decimal_down(*min, *max, *step, *max, true) {
                        Some(Some(aligned)) => aligned,
                        Some(None) => return Some(Self::empty()),
                        None => *max,
                    }
                } else {
                    *max
                };
                Some(Self {
                    lo: min.normalize(),
                    lo_inclusive: true,
                    hi: hi.normalize(),
                    hi_inclusive: true,
                    excluded: BTreeSet::new(),
                    empty: false,
                })
            }
            Characteristic::Enum(_) | Characteristic::Bool => None,
        }
    }

    fn pin_to(&mut self, value: Decimal) {
        let v = value.normalize();
        self.lo = v;
        self.lo_inclusive = true;
        self.hi = v;
        self.hi_inclusive = true;
        self.excluded.clear();
        self.empty = false;
    }

    fn is_empty(&self) -> bool {
        self.empty
            || self.lo > self.hi
            || (self.lo == self.hi
                && (!self.lo_inclusive || !self.hi_inclusive || self.excluded.contains(&self.lo)))
    }

    fn contains(&self, value: Decimal) -> bool {
        if self.is_empty() {
            return false;
        }
        let v = value.normalize();
        let ge_lo = v > self.lo || (v == self.lo && self.lo_inclusive);
        let le_hi = v < self.hi || (v == self.hi && self.hi_inclusive);
        ge_lo && le_hi && !self.excluded.contains(&v)
    }

    fn bounds(&self) -> Option<(Decimal, Decimal)> {
        (!self.is_empty()).then_some((self.lo.normalize(), self.hi.normalize()))
    }

    fn singleton_value(&self, ch: &Characteristic) -> Option<CharacteristicValue> {
        if self.is_empty() {
            return None;
        }
        if self.lo == self.hi
            && self.lo_inclusive
            && self.hi_inclusive
            && !self.excluded.contains(&self.lo)
        {
            match ch {
                Characteristic::IntRange { .. } => self
                    .lo
                    .to_i64()
                    .map(CharacteristicValue::Int)
                    .filter(|v| ch.validate_value(v).is_ok()),
                Characteristic::DecimalRange { .. } => {
                    let v = CharacteristicValue::Decimal(self.lo.normalize());
                    ch.validate_value(&v).ok().map(|()| v)
                }
                Characteristic::Enum(_) | Characteristic::Bool => None,
            }
        } else {
            None
        }
    }

    fn is_impossible_for_comparison(&self, op: ComparisonOp, rhs: Decimal) -> bool {
        if self.is_empty() {
            return true;
        }
        let r = rhs.normalize();
        match op {
            ComparisonOp::Gte => self.hi < r || (self.hi == r && !self.hi_inclusive),
            ComparisonOp::Gt => self.hi <= r,
            ComparisonOp::Lte => self.lo > r || (self.lo == r && !self.lo_inclusive),
            ComparisonOp::Lt => self.lo >= r,
            ComparisonOp::Eq => !self.contains(r),
            ComparisonOp::Neq => {
                self.lo == r && self.hi == r && self.lo_inclusive && self.hi_inclusive
            }
        }
    }

    fn tighten_to_finite_set(&mut self, values: &[CharacteristicValue]) {
        let min_v = values.iter().filter_map(|v| v.as_decimal()).min();
        let max_v = values.iter().filter_map(|v| v.as_decimal()).max();
        match (min_v, max_v) {
            (Some(lo), Some(hi)) => {
                let lo_n = lo.normalize();
                let hi_n = hi.normalize();
                if lo_n > self.lo {
                    self.lo = lo_n;
                    self.lo_inclusive = true;
                }
                if hi_n < self.hi {
                    self.hi = hi_n;
                    self.hi_inclusive = true;
                }
                if self.is_empty() {
                    self.empty = true;
                }
            }
            _ => {
                self.empty = true;
            }
        }
    }

    fn apply_constraint(&mut self, ch: &Characteristic, op: ComparisonOp, rhs: Decimal) -> bool {
        if self.empty {
            return false;
        }
        let before = self.clone();
        match op {
            ComparisonOp::Gte => self.tighten_lower(ch, rhs, true),
            ComparisonOp::Gt => self.tighten_lower(ch, rhs, false),
            ComparisonOp::Lte => self.tighten_upper(ch, rhs, true),
            ComparisonOp::Lt => self.tighten_upper(ch, rhs, false),
            ComparisonOp::Eq => {
                self.tighten_lower(ch, rhs, true);
                self.tighten_upper(ch, rhs, true);
            }
            ComparisonOp::Neq => {
                self.excluded.insert(rhs.normalize());
                self.trim_excluded_endpoints(ch);
            }
        }
        if self.is_empty() {
            self.empty = true;
        }
        *self != before
    }

    fn tighten_lower(&mut self, ch: &Characteristic, bound: Decimal, inclusive: bool) {
        if self.empty {
            return;
        }
        match ch {
            Characteristic::IntRange { min, max, step } => {
                if *step <= 0 || *max < *min {
                    self.empty = true;
                    return;
                }
                let max_d = Decimal::from(*max);
                let min_d = Decimal::from(*min);
                if bound > max_d || (bound == max_d && !inclusive) {
                    self.empty = true;
                    return;
                }
                let req_int: i128 = if bound < min_d || (bound == min_d && inclusive) {
                    *min as i128
                } else {
                    let req = if inclusive {
                        bound.ceil().to_i128()
                    } else if bound.fract().is_zero() {
                        bound.to_i128().and_then(|v| v.checked_add(1))
                    } else {
                        bound.ceil().to_i128()
                    };
                    match req {
                        Some(v) => v,
                        None => {
                            self.empty = true;
                            return;
                        }
                    }
                };
                let min_i = *min as i128;
                let max_i = *max as i128;
                let step_i = *step as i128;
                let aligned = if req_int <= min_i {
                    min_i
                } else {
                    let offset = req_int - min_i;
                    let rem = offset % step_i;
                    if rem == 0 {
                        req_int
                    } else {
                        req_int + (step_i - rem)
                    }
                };
                if aligned > max_i {
                    self.empty = true;
                    return;
                }
                let aligned_dec = Decimal::from(aligned);
                if aligned_dec > self.lo {
                    self.lo = aligned_dec;
                    self.lo_inclusive = true;
                }
            }
            Characteristic::DecimalRange { min, max, step } if *step > Decimal::ZERO => {
                if *max < *min || bound > *max || (bound == *max && !inclusive) {
                    self.empty = true;
                    return;
                }
                if bound > *min || (bound == *min && !inclusive) {
                    match align_decimal_up(*min, *max, *step, bound, inclusive) {
                        Some(Some(aligned)) => {
                            if aligned > self.lo {
                                self.lo = aligned;
                                self.lo_inclusive = true;
                            }
                        }
                        Some(None) => {
                            self.empty = true;
                            return;
                        }
                        None => {
                            let b = bound.normalize();
                            if b > self.lo {
                                self.lo = b;
                                self.lo_inclusive = inclusive;
                            } else if b == self.lo && !inclusive {
                                self.lo_inclusive = false;
                            }
                        }
                    }
                }
            }
            Characteristic::DecimalRange { .. } => {
                let b = bound.normalize();
                if b > self.lo {
                    self.lo = b;
                    self.lo_inclusive = inclusive;
                } else if b == self.lo && !inclusive {
                    self.lo_inclusive = false;
                }
            }
            Characteristic::Enum(_) | Characteristic::Bool => {}
        }
        self.trim_excluded_endpoints(ch);
    }

    fn tighten_upper(&mut self, ch: &Characteristic, bound: Decimal, inclusive: bool) {
        if self.empty {
            return;
        }
        match ch {
            Characteristic::IntRange { min, max, step } => {
                if *step <= 0 || *max < *min {
                    self.empty = true;
                    return;
                }
                let min_d = Decimal::from(*min);
                let max_d = Decimal::from(*max);
                if bound < min_d || (bound == min_d && !inclusive) {
                    self.empty = true;
                    return;
                }
                let req_int: i128 = if bound > max_d || (bound == max_d && inclusive) {
                    *max as i128
                } else {
                    let req = if inclusive {
                        bound.floor().to_i128()
                    } else if bound.fract().is_zero() {
                        bound.to_i128().and_then(|v| v.checked_sub(1))
                    } else {
                        bound.floor().to_i128()
                    };
                    match req {
                        Some(v) => v,
                        None => {
                            self.empty = true;
                            return;
                        }
                    }
                };
                let min_i = *min as i128;
                let step_i = *step as i128;
                if req_int < min_i {
                    self.empty = true;
                    return;
                }
                let offset = req_int - min_i;
                let aligned = min_i + (offset / step_i) * step_i;
                let aligned_dec = Decimal::from(aligned);
                if aligned_dec < self.hi {
                    self.hi = aligned_dec;
                    self.hi_inclusive = true;
                }
            }
            Characteristic::DecimalRange { min, max, step } if *step > Decimal::ZERO => {
                if *max < *min || bound < *min || (bound == *min && !inclusive) {
                    self.empty = true;
                    return;
                }
                if bound < *max || (bound == *max && !inclusive) {
                    match align_decimal_down(*min, *max, *step, bound, inclusive) {
                        Some(Some(aligned)) => {
                            if aligned < self.hi {
                                self.hi = aligned;
                                self.hi_inclusive = true;
                            }
                        }
                        Some(None) => {
                            self.empty = true;
                            return;
                        }
                        None => {
                            let b = bound.normalize();
                            if b < self.hi {
                                self.hi = b;
                                self.hi_inclusive = inclusive;
                            } else if b == self.hi && !inclusive {
                                self.hi_inclusive = false;
                            }
                        }
                    }
                }
            }
            Characteristic::DecimalRange { .. } => {
                let b = bound.normalize();
                if b < self.hi {
                    self.hi = b;
                    self.hi_inclusive = inclusive;
                } else if b == self.hi && !inclusive {
                    self.hi_inclusive = false;
                }
            }
            Characteristic::Enum(_) | Characteristic::Bool => {}
        }
        self.trim_excluded_endpoints(ch);
    }

    fn trim_excluded_endpoints(&mut self, ch: &Characteristic) {
        if self.empty {
            return;
        }
        let step_opt = match ch {
            Characteristic::IntRange { step, .. } if *step > 0 => Some(Decimal::from(*step)),
            Characteristic::DecimalRange { step, .. } if *step > Decimal::ZERO => Some(*step),
            _ => None,
        };
        if let Some(step) = step_opt {
            while self.lo <= self.hi && self.excluded.contains(&self.lo) {
                match self.lo.checked_add(step) {
                    Some(next) if next <= self.hi => self.lo = next.normalize(),
                    _ => {
                        self.empty = true;
                        return;
                    }
                }
            }
            while self.lo <= self.hi && self.excluded.contains(&self.hi) {
                match self.hi.checked_sub(step) {
                    Some(prev) if prev >= self.lo => self.hi = prev.normalize(),
                    _ => {
                        self.empty = true;
                        return;
                    }
                }
            }
        } else {
            if self.excluded.contains(&self.lo) {
                self.lo_inclusive = false;
            }
            if self.excluded.contains(&self.hi) {
                self.hi_inclusive = false;
            }
        }
        if self.is_empty() {
            self.empty = true;
        }
    }
}

fn align_decimal_up(
    min: Decimal,
    max: Decimal,
    step: Decimal,
    bound: Decimal,
    inclusive: bool,
) -> Option<Option<Decimal>> {
    let diff = bound.checked_sub(min)?;
    let q = diff.checked_div(step)?;
    let k = if inclusive {
        q.ceil()
    } else if q.fract().is_zero() {
        q.checked_add(Decimal::ONE)?
    } else {
        q.ceil()
    };
    let mut cand = min.checked_add(step.checked_mul(k)?)?;
    while (inclusive && cand < bound) || (!inclusive && cand <= bound) {
        cand = match cand.checked_add(step) {
            Some(next) => next,
            None => return Some(None),
        };
    }
    while let Some(prev) = cand.checked_sub(step) {
        if prev >= min && ((inclusive && prev >= bound) || (!inclusive && prev > bound)) {
            cand = prev;
        } else {
            break;
        }
    }
    if cand > max {
        Some(None)
    } else {
        Some(Some(cand.normalize()))
    }
}

fn align_decimal_down(
    min: Decimal,
    _max: Decimal,
    step: Decimal,
    bound: Decimal,
    inclusive: bool,
) -> Option<Option<Decimal>> {
    let diff = bound.checked_sub(min)?;
    let q = diff.checked_div(step)?;
    let k = if inclusive {
        q.floor()
    } else if q.fract().is_zero() {
        q.checked_sub(Decimal::ONE)?
    } else {
        q.floor()
    };
    if k < Decimal::ZERO {
        return Some(None);
    }
    let mut cand = min.checked_add(step.checked_mul(k)?)?;
    while (inclusive && cand > bound) || (!inclusive && cand >= bound) {
        cand = match cand.checked_sub(step) {
            Some(prev) => prev,
            None => return Some(None),
        };
    }
    while let Some(next) = cand.checked_add(step) {
        if (inclusive && next <= bound) || (!inclusive && next < bound) {
            cand = next;
        } else {
            break;
        }
    }
    if cand < min {
        Some(None)
    } else {
        Some(Some(cand.normalize()))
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

fn initial_intervals(
    model: &ProductModel,
    assigned: &BTreeMap<String, CharacteristicValue>,
) -> BTreeMap<String, NumericInterval> {
    let mut intervals = BTreeMap::new();
    for def in &model.characteristics {
        if let Some(mut iv) = NumericInterval::from_characteristic(&def.characteristic) {
            if let Some(val) = assigned.get(&def.name)
                && let Some(d) = val.as_decimal()
            {
                iv.pin_to(d);
            }
            intervals.insert(def.name.clone(), iv);
        }
    }
    intervals
}

/// Tightens numeric intervals of unassigned characteristics so `pred` cannot evaluate to `True`.
/// Returns `(changed, became_empty)`.
fn tighten_interval_to_falsify_predicate(
    pred: &Predicate,
    model: &ProductModel,
    values: &BTreeMap<String, CharacteristicValue>,
    intervals: &mut BTreeMap<String, NumericInterval>,
) -> (bool, bool) {
    match pred {
        Predicate::Always => (false, false),
        Predicate::Compare {
            characteristic,
            cmp,
            threshold,
        } => {
            if !values.contains_key(characteristic)
                && let Some(rhs) = threshold.eval_partial(values)
                && let Some(def) = model.characteristic(characteristic)
                && let Some(iv) = intervals.get_mut(characteristic)
            {
                let changed = iv.apply_constraint(&def.characteristic, cmp.negate(), rhs);
                return (changed, iv.is_empty());
            }
            (false, false)
        }
        Predicate::Equals {
            characteristic,
            value,
        } => {
            if !values.contains_key(characteristic)
                && let Some(rhs) = value.as_decimal()
                && let Some(def) = model.characteristic(characteristic)
                && let Some(iv) = intervals.get_mut(characteristic)
            {
                let changed = iv.apply_constraint(&def.characteristic, ComparisonOp::Neq, rhs);
                return (changed, iv.is_empty());
            }
            (false, false)
        }
        Predicate::NotEquals {
            characteristic,
            value,
        } => {
            if !values.contains_key(characteristic)
                && let Some(rhs) = value.as_decimal()
                && let Some(def) = model.characteristic(characteristic)
                && let Some(iv) = intervals.get_mut(characteristic)
            {
                let changed = iv.apply_constraint(&def.characteristic, ComparisonOp::Eq, rhs);
                return (changed, iv.is_empty());
            }
            (false, false)
        }
        Predicate::In {
            characteristic,
            values: vals,
        } => {
            if !values.contains_key(characteristic)
                && let Some(def) = model.characteristic(characteristic)
                && let Some(iv) = intervals.get_mut(characteristic)
            {
                let mut changed = false;
                for v in vals {
                    if let Some(rhs) = v.as_decimal()
                        && iv.apply_constraint(&def.characteristic, ComparisonOp::Neq, rhs)
                    {
                        changed = true;
                    }
                }
                return (changed, iv.is_empty());
            }
            (false, false)
        }
        Predicate::Or(items) => {
            let mut changed = false;
            let mut became_empty = false;
            for item in items {
                let (c, e) = tighten_interval_to_falsify_predicate(item, model, values, intervals);
                changed |= c;
                became_empty |= e;
            }
            (changed, became_empty)
        }
        Predicate::And(items) => {
            let mut unknown_idx = None;
            for (idx, item) in items.iter().enumerate() {
                match item.eval_partial(values) {
                    TriBool::False => return (false, false),
                    TriBool::True => {}
                    TriBool::Unknown => {
                        if unknown_idx.is_some() {
                            return (false, false);
                        }
                        unknown_idx = Some(idx);
                    }
                }
            }
            if let Some(idx) = unknown_idx {
                tighten_interval_to_falsify_predicate(&items[idx], model, values, intervals)
            } else {
                (false, false)
            }
        }
        Predicate::Not(inner) => match inner.as_ref() {
            Predicate::Compare {
                characteristic,
                cmp,
                threshold,
            } => {
                if !values.contains_key(characteristic)
                    && let Some(rhs) = threshold.eval_partial(values)
                    && let Some(def) = model.characteristic(characteristic)
                    && let Some(iv) = intervals.get_mut(characteristic)
                {
                    let changed = iv.apply_constraint(&def.characteristic, *cmp, rhs);
                    return (changed, iv.is_empty());
                }
                (false, false)
            }
            Predicate::Equals {
                characteristic,
                value,
            } => {
                if !values.contains_key(characteristic)
                    && let Some(rhs) = value.as_decimal()
                    && let Some(def) = model.characteristic(characteristic)
                    && let Some(iv) = intervals.get_mut(characteristic)
                {
                    let changed = iv.apply_constraint(&def.characteristic, ComparisonOp::Eq, rhs);
                    return (changed, iv.is_empty());
                }
                (false, false)
            }
            _ => (false, false),
        },
    }
}

/// Propagates constraints to a fixed point, pruning both discrete domains and numeric intervals
/// (for continuous `DecimalRange` and >4096-value ranges), and promoting singleton domains/intervals
/// to assigned values. Returns any rule conflicts that emptied a domain or interval.
fn propagate_to_fixed_point(
    model: &ProductModel,
    values: &mut BTreeMap<String, CharacteristicValue>,
    domains: &mut BTreeMap<String, Vec<CharacteristicValue>>,
    intervals: &mut BTreeMap<String, NumericInterval>,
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
                    if when.eval_partial(values) == TriBool::True {
                        if let Some(dom) = domains.get_mut(characteristic) {
                            let before = dom.len();
                            dom.retain(|v| allowed_values.iter().any(|a| v.semantically_equal(a)));
                            if dom.len() < before {
                                changed = true;
                            }
                            if let Some(iv) = intervals.get_mut(characteristic) {
                                iv.tighten_to_finite_set(dom);
                            }
                            if dom.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                        } else if let Some(def) = model.characteristic(characteristic)
                            && let Some(iv) = intervals.get_mut(characteristic)
                        {
                            let mut filtered: Vec<CharacteristicValue> = Vec::new();
                            for a in allowed_values {
                                let norm = normalize_for_domain(&def.characteristic, a);
                                if def.characteristic.validate_value(&norm).is_ok()
                                    && norm.as_decimal().is_some_and(|d| iv.contains(d))
                                    && !filtered.iter().any(|e| e.semantically_equal(&norm))
                                {
                                    filtered.push(norm);
                                }
                            }
                            iv.tighten_to_finite_set(&filtered);
                            changed = true;
                            if filtered.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                            domains.insert(characteristic.clone(), filtered);
                        }
                    }

                    // Contrapositive pruning: if `characteristic` cannot satisfy `allowed_values`,
                    // prune any candidate of an unassigned variable in `when` that would activate `when`.
                    let target_impossible = match values.get(characteristic) {
                        Some(actual) => !allowed_values.iter().any(|a| actual.semantically_equal(a)),
                        None => {
                            if let Some(dom) = domains.get(characteristic) {
                                !dom.iter()
                                    .any(|v| allowed_values.iter().any(|a| v.semantically_equal(a)))
                            } else if let Some(def) = model.characteristic(characteristic)
                                && let Some(iv) = intervals.get(characteristic)
                            {
                                !allowed_values.iter().any(|a| {
                                    let norm = normalize_for_domain(&def.characteristic, a);
                                    def.characteristic.validate_value(&norm).is_ok()
                                        && norm.as_decimal().is_some_and(|d| iv.contains(d))
                                })
                            } else {
                                false
                            }
                        }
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
                                if let Some(iv) = intervals.get_mut(&var) {
                                    iv.tighten_to_finite_set(dom);
                                }
                                if dom.is_empty() {
                                    push_unique_conflict(&mut conflicts, rule, id, explanation);
                                }
                            }
                        }
                        let (iv_changed, iv_empty) =
                            tighten_interval_to_falsify_predicate(when, model, values, intervals);
                        changed |= iv_changed;
                        if iv_empty {
                            push_unique_conflict(&mut conflicts, rule, id, explanation);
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
                            if let Some(iv) = intervals.get_mut(&var) {
                                iv.tighten_to_finite_set(dom);
                            }
                            if dom.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                        }
                    }
                    if when.eval_partial(values) == TriBool::True {
                        let (iv_changed, iv_empty) = tighten_interval_to_falsify_predicate(
                            excludes, model, values, intervals,
                        );
                        changed |= iv_changed;
                        if iv_empty {
                            push_unique_conflict(&mut conflicts, rule, id, explanation);
                        }
                    }
                    if excludes.eval_partial(values) == TriBool::True {
                        let (iv_changed, iv_empty) =
                            tighten_interval_to_falsify_predicate(when, model, values, intervals);
                        changed |= iv_changed;
                        if iv_empty {
                            push_unique_conflict(&mut conflicts, rule, id, explanation);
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
                                } else if let Some(def) = model.characteristic(cname)
                                    && let Some(iv) = intervals.get(cname)
                                {
                                    let norm = normalize_for_domain(&def.characteristic, cell);
                                    def.characteristic.validate_value(&norm).is_ok()
                                        && norm.as_decimal().is_some_and(|d| iv.contains(d))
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
                            if let Some(iv) = intervals.get_mut(cname) {
                                iv.tighten_to_finite_set(dom);
                            }
                            if dom.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                        } else if !values.contains_key(cname)
                            && let Some(def) = model.characteristic(cname)
                            && let Some(iv) = intervals.get_mut(cname)
                        {
                            let mut filtered: Vec<CharacteristicValue> = Vec::new();
                            for row in &surviving {
                                let norm = normalize_for_domain(&def.characteristic, &row[col]);
                                if def.characteristic.validate_value(&norm).is_ok()
                                    && norm.as_decimal().is_some_and(|d| iv.contains(d))
                                    && !filtered.iter().any(|e| e.semantically_equal(&norm))
                                {
                                    filtered.push(norm);
                                }
                            }
                            iv.tighten_to_finite_set(&filtered);
                            changed = true;
                            if filtered.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                            domains.insert(cname.clone(), filtered);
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
                    {
                        if let Some(dom) = domains.get_mut(characteristic) {
                            let before = dom.len();
                            dom.retain(|cand| {
                                cand.as_decimal()
                                    .is_some_and(|lhs| op.evaluate(lhs, rhs))
                            });
                            if dom.len() < before {
                                changed = true;
                            }
                            if let Some(iv) = intervals.get_mut(characteristic) {
                                iv.tighten_to_finite_set(dom);
                            }
                            if dom.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                        } else if let Some(def) = model.characteristic(characteristic)
                            && let Some(iv) = intervals.get_mut(characteristic)
                        {
                            if iv.apply_constraint(&def.characteristic, *op, rhs) {
                                changed = true;
                            }
                            if iv.is_empty() {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                        }
                    }

                    // Contrapositive pruning when target domain/interval & threshold already violate the comparison.
                    if let Some(rhs) = threshold.eval_partial(values) {
                        let cmp_impossible = if let Some(lhs) =
                            values.get(characteristic).and_then(|v| v.as_decimal())
                        {
                            !op.evaluate(lhs, rhs)
                        } else if let Some(dom) = domains.get(characteristic) {
                            !dom.iter()
                                .any(|cand| cand.as_decimal().is_some_and(|lhs| op.evaluate(lhs, rhs)))
                        } else if let Some(iv) = intervals.get(characteristic) {
                            iv.is_impossible_for_comparison(*op, rhs)
                        } else {
                            false
                        };
                        if cmp_impossible {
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
                                    if let Some(iv) = intervals.get_mut(&var) {
                                        iv.tighten_to_finite_set(dom);
                                    }
                                    if dom.is_empty() {
                                        push_unique_conflict(&mut conflicts, rule, id, explanation);
                                    }
                                }
                            }
                            let (iv_changed, iv_empty) = tighten_interval_to_falsify_predicate(
                                when, model, values, intervals,
                            );
                            changed |= iv_changed;
                            if iv_empty {
                                push_unique_conflict(&mut conflicts, rule, id, explanation);
                            }
                        }
                    }
                }
            }
        }

        // Promote any singleton discrete domain or singleton numeric interval to an assigned value.
        for def in &model.characteristics {
            if values.contains_key(&def.name) {
                continue;
            }
            if let Some(dom) = domains.get(&def.name)
                && dom.len() == 1
            {
                let chosen = dom[0].clone();
                if let Some(d) = chosen.as_decimal()
                    && let Some(iv) = intervals.get_mut(&def.name)
                {
                    iv.pin_to(d);
                }
                values.insert(def.name.clone(), chosen);
                propagated.insert(def.name.clone());
                changed = true;
            } else if let Some(iv) = intervals.get(&def.name)
                && let Some(singleton) = iv.singleton_value(&def.characteristic)
            {
                values.insert(def.name.clone(), singleton.clone());
                domains.insert(def.name.clone(), vec![singleton]);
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
