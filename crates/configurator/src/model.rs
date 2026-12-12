use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use bomcad_erp_core::{Currency, Money, PartId, PlantId, Qty, Revision, Unit};
use bomcad_ops::{Routing, WorkCenter, WorkCenterId};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};

use crate::error::{ConfiguratorError, ConfiguratorResult};

/// Declarative domain of a configurable product characteristic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "domain", rename_all = "snake_case")]
pub enum Characteristic {
    /// Discrete set of named option codes (e.g., `IEC80`, `IEC100`, `IEC132`).
    Enum(Vec<String>),
    /// Stepped integer domain `[min, max]` with positive step size.
    IntRange { min: i64, max: i64, step: i64 },
    /// Fixed-point decimal domain `[min, max]` with optional discrete step (`step == 0` for continuous).
    DecimalRange {
        #[serde(with = "rust_decimal::serde::str")]
        min: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        max: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        step: Decimal,
    },
    /// Boolean flag option.
    Bool,
}

impl Characteristic {
    /// Checks whether `value` belongs to this characteristic's domain, returning an error reason if not.
    pub fn validate_value(&self, value: &CharacteristicValue) -> Result<(), String> {
        match (self, value) {
            (Characteristic::Enum(options), CharacteristicValue::Enum(v)) => {
                if options.iter().any(|opt| opt == v) {
                    Ok(())
                } else {
                    Err(format!(
                        "expected one of [{}]",
                        options.join(", ")
                    ))
                }
            }
            (Characteristic::IntRange { min, max, step }, CharacteristicValue::Int(v)) => {
                if *step <= 0 {
                    return Err(format!("invalid integer range step {step} (must be > 0)"));
                }
                if *v < *min || *v > *max {
                    return Err(format!("expected integer in {min}..={max} (step {step})"));
                }
                let offset = (*v as i128) - (*min as i128);
                if offset % (*step as i128) != 0 {
                    return Err(format!(
                        "value {v} is not aligned to step {step} starting from {min}"
                    ));
                }
                Ok(())
            }
            (Characteristic::DecimalRange { min, max, step }, CharacteristicValue::Decimal(v)) => {
                if *step < Decimal::ZERO {
                    return Err(format!("invalid decimal range step {step} (must be >= 0)"));
                }
                if *v < *min || *v > *max {
                    return Err(format!("expected decimal in {min}..={max}"));
                }
                if *step > Decimal::ZERO {
                    let diff = v.checked_sub(*min).ok_or_else(|| {
                        format!(
                            "decimal range offset overflow for value {v} starting from {min}"
                        )
                    })?;
                    let rem = diff.checked_rem(*step).ok_or_else(|| {
                        format!(
                            "decimal range step alignment overflow for value {v} (step {step})"
                        )
                    })?;
                    if !rem.is_zero() {
                        return Err(format!(
                            "value {v} is not aligned to decimal step {step} starting from {min}"
                        ));
                    }
                }
                Ok(())
            }
            (Characteristic::DecimalRange { min, max, step }, CharacteristicValue::Int(v)) => {
                let d = Decimal::from(*v);
                self.validate_value(&CharacteristicValue::Decimal(d))
                    .map_err(|e| format!("{e} (min={min}, max={max}, step={step})"))
            }
            (Characteristic::Bool, CharacteristicValue::Bool(_)) => Ok(()),
            (expected, actual) => Err(format!(
                "type mismatch: expected {}, got {}",
                expected.kind_name(),
                actual.kind_name()
            )),
        }
    }

    /// Enumerates all discrete values in the domain when the domain is finite and reasonably sized.
    pub fn enumerate_values(&self) -> Option<Vec<CharacteristicValue>> {
        match self {
            Characteristic::Enum(opts) => {
                Some(opts.iter().cloned().map(CharacteristicValue::Enum).collect())
            }
            Characteristic::Bool => Some(vec![
                CharacteristicValue::Bool(false),
                CharacteristicValue::Bool(true),
            ]),
            Characteristic::IntRange { min, max, step } => {
                if *step <= 0 || *max < *min {
                    return Some(Vec::new());
                }
                let span = (*max as i128) - (*min as i128);
                let count = (span / (*step as i128)) + 1;
                if count > 4096 {
                    return None;
                }
                let mut out = Vec::with_capacity(count as usize);
                let mut cur = *min;
                while cur <= *max {
                    out.push(CharacteristicValue::Int(cur));
                    match cur.checked_add(*step) {
                        Some(next) => cur = next,
                        None => break,
                    }
                }
                Some(out)
            }
            Characteristic::DecimalRange { min, max, step } => {
                if *step <= Decimal::ZERO || *max < *min {
                    return None;
                }
                let span = max.checked_sub(*min)?;
                let steps = span.checked_div(*step)?.floor().to_i64()?;
                if !(0..=4096).contains(&steps) {
                    return None;
                }
                let mut out = Vec::with_capacity((steps + 1) as usize);
                for k in 0..=steps {
                    let delta = step.checked_mul(Decimal::from(k))?;
                    let val = min.checked_add(delta)?.normalize();
                    if val <= *max {
                        out.push(CharacteristicValue::Decimal(val));
                    }
                }
                Some(out)
            }
        }
    }

    /// Numeric bounds `[min, max]` for numeric characteristics.
    pub fn numeric_bounds(&self) -> Option<(Decimal, Decimal)> {
        match self {
            Characteristic::IntRange { min, max, .. } => {
                Some((Decimal::from(*min), Decimal::from(*max)))
            }
            Characteristic::DecimalRange { min, max, .. } => Some((*min, *max)),
            Characteristic::Enum(_) | Characteristic::Bool => None,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Characteristic::Enum(_) => "enum",
            Characteristic::IntRange { .. } => "int_range",
            Characteristic::DecimalRange { .. } => "decimal_range",
            Characteristic::Bool => "bool",
        }
    }
}

/// Concrete assigned value for a characteristic.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum CharacteristicValue {
    Enum(String),
    Int(i64),
    Decimal(#[serde(with = "rust_decimal::serde::str")] Decimal),
    Bool(bool),
}

impl CharacteristicValue {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Enum(_) => "enum",
            Self::Int(_) => "int",
            Self::Decimal(_) => "decimal",
            Self::Bool(_) => "bool",
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Enum(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_decimal(&self) -> Option<Decimal> {
        match self {
            Self::Int(v) => Some(Decimal::from(*v)),
            Self::Decimal(d) => Some(*d),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        self.as_decimal().and_then(|d| d.to_f64())
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Compares two values, allowing exact numeric equality between `Int` and `Decimal`.
    pub fn semantically_equal(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int(a), Self::Decimal(b)) | (Self::Decimal(b), Self::Int(a)) => {
                Decimal::from(*a) == *b
            }
            (Self::Decimal(a), Self::Decimal(b)) => a == b,
            _ => self == other,
        }
    }
}

impl fmt::Display for CharacteristicValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Enum(s) => f.write_str(s),
            Self::Int(v) => write!(f, "{v}"),
            Self::Decimal(d) => write!(f, "{}", d.normalize()),
            Self::Bool(b) => write!(f, "{b}"),
        }
    }
}

impl From<&str> for CharacteristicValue {
    fn from(s: &str) -> Self {
        Self::Enum(s.to_string())
    }
}

impl From<String> for CharacteristicValue {
    fn from(s: String) -> Self {
        Self::Enum(s)
    }
}

impl From<i64> for CharacteristicValue {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<i32> for CharacteristicValue {
    fn from(v: i32) -> Self {
        Self::Int(v as i64)
    }
}

impl From<Decimal> for CharacteristicValue {
    fn from(v: Decimal) -> Self {
        Self::Decimal(v)
    }
}

impl From<bool> for CharacteristicValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

/// Definition of one named characteristic in a configurable product family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacteristicDef {
    pub name: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub characteristic: Characteristic,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<CharacteristicValue>,
}

impl CharacteristicDef {
    pub fn required(
        name: impl Into<String>,
        label: impl Into<String>,
        characteristic: Characteristic,
    ) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            unit: None,
            characteristic,
            required: true,
            default: None,
        }
    }

    pub fn with_unit(mut self, unit: impl Into<String>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    pub fn with_default(mut self, value: impl Into<CharacteristicValue>) -> Self {
        self.default = Some(value.into());
        self
    }
}

/// Three-valued Kleene logic result for evaluating predicates over partial configurations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriBool {
    True,
    False,
    Unknown,
}

impl std::ops::Not for TriBool {
    type Output = Self;

    fn not(self) -> Self::Output {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }
}

impl TriBool {
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            _ => Self::Unknown,
        }
    }

    pub fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::True, _) | (_, Self::True) => Self::True,
            (Self::False, Self::False) => Self::False,
            _ => Self::Unknown,
        }
    }
}

/// Numeric comparison operator used in predicates and numeric constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonOp {
    Lt,
    Lte,
    Eq,
    Neq,
    Gte,
    Gt,
}

impl ComparisonOp {
    pub fn evaluate(self, lhs: Decimal, rhs: Decimal) -> bool {
        match self {
            Self::Lt => lhs < rhs,
            Self::Lte => lhs <= rhs,
            Self::Eq => lhs == rhs,
            Self::Neq => lhs != rhs,
            Self::Gte => lhs >= rhs,
            Self::Gt => lhs > rhs,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Eq => "==",
            Self::Neq => "!=",
            Self::Gte => ">=",
            Self::Gt => ">",
        }
    }

    pub fn negate(self) -> Self {
        match self {
            Self::Lt => Self::Gte,
            Self::Lte => Self::Gt,
            Self::Eq => Self::Neq,
            Self::Neq => Self::Eq,
            Self::Gte => Self::Lt,
            Self::Gt => Self::Lte,
        }
    }
}

/// Numeric expression evaluated over configuration values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "spec", rename_all = "snake_case")]
pub enum NumericExpr {
    Constant(#[serde(with = "rust_decimal::serde::str")] Decimal),
    Characteristic(String),
    Linear {
        #[serde(with = "rust_decimal::serde::str")]
        base: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        scale: Decimal,
        characteristic: String,
    },
}

impl NumericExpr {
    pub fn constant(value: impl Into<Decimal>) -> Self {
        Self::Constant(value.into())
    }

    pub fn eval_partial(
        &self,
        values: &BTreeMap<String, CharacteristicValue>,
    ) -> Option<Decimal> {
        match self {
            Self::Constant(c) => Some(*c),
            Self::Characteristic(name) => values.get(name)?.as_decimal(),
            Self::Linear {
                base,
                scale,
                characteristic,
            } => {
                let x = values.get(characteristic)?.as_decimal()?;
                scale.checked_mul(x).and_then(|prod| base.checked_add(prod))
            }
        }
    }

    pub fn collect_characteristics(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Constant(_) => {}
            Self::Characteristic(c)
            | Self::Linear {
                characteristic: c, ..
            } => {
                out.insert(c.clone());
            }
        }
    }
}

/// Declarative boolean predicate evaluated over assigned characteristics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "args", rename_all = "snake_case")]
pub enum Predicate {
    Always,
    Equals {
        characteristic: String,
        value: CharacteristicValue,
    },
    NotEquals {
        characteristic: String,
        value: CharacteristicValue,
    },
    In {
        characteristic: String,
        values: Vec<CharacteristicValue>,
    },
    Compare {
        characteristic: String,
        cmp: ComparisonOp,
        threshold: NumericExpr,
    },
    And(Vec<Predicate>),
    Or(Vec<Predicate>),
    Not(Box<Predicate>),
}

impl Predicate {
    pub fn eq(characteristic: impl Into<String>, value: impl Into<CharacteristicValue>) -> Self {
        Self::Equals {
            characteristic: characteristic.into(),
            value: value.into(),
        }
    }

    pub fn neq(characteristic: impl Into<String>, value: impl Into<CharacteristicValue>) -> Self {
        Self::NotEquals {
            characteristic: characteristic.into(),
            value: value.into(),
        }
    }

    pub fn is_in(
        characteristic: impl Into<String>,
        values: impl IntoIterator<Item = CharacteristicValue>,
    ) -> Self {
        Self::In {
            characteristic: characteristic.into(),
            values: values.into_iter().collect(),
        }
    }

    pub fn cmp(
        characteristic: impl Into<String>,
        cmp: ComparisonOp,
        threshold: NumericExpr,
    ) -> Self {
        Self::Compare {
            characteristic: characteristic.into(),
            cmp,
            threshold,
        }
    }

    pub fn and(items: Vec<Predicate>) -> Self {
        Self::And(items)
    }

    pub fn or(items: Vec<Predicate>) -> Self {
        Self::Or(items)
    }

    pub fn negate(inner: Predicate) -> Self {
        Self::Not(Box::new(inner))
    }

    /// Evaluates this predicate using 3-valued Kleene logic on a partial assignment.
    pub fn eval_partial(&self, values: &BTreeMap<String, CharacteristicValue>) -> TriBool {
        match self {
            Self::Always => TriBool::True,
            Self::Equals {
                characteristic,
                value,
            } => match values.get(characteristic) {
                Some(actual) => {
                    if actual.semantically_equal(value) {
                        TriBool::True
                    } else {
                        TriBool::False
                    }
                }
                None => TriBool::Unknown,
            },
            Self::NotEquals {
                characteristic,
                value,
            } => match values.get(characteristic) {
                Some(actual) => {
                    if !actual.semantically_equal(value) {
                        TriBool::True
                    } else {
                        TriBool::False
                    }
                }
                None => TriBool::Unknown,
            },
            Self::In {
                characteristic,
                values: allowed,
            } => match values.get(characteristic) {
                Some(actual) => {
                    if allowed.iter().any(|v| actual.semantically_equal(v)) {
                        TriBool::True
                    } else {
                        TriBool::False
                    }
                }
                None => TriBool::Unknown,
            },
            Self::Compare {
                characteristic,
                cmp,
                threshold,
            } => {
                let Some(lhs) = values.get(characteristic).and_then(|v| v.as_decimal()) else {
                    return TriBool::Unknown;
                };
                let Some(rhs) = threshold.eval_partial(values) else {
                    return TriBool::Unknown;
                };
                if cmp.evaluate(lhs, rhs) {
                    TriBool::True
                } else {
                    TriBool::False
                }
            }
            Self::And(list) => list
                .iter()
                .fold(TriBool::True, |acc, p| acc.and(p.eval_partial(values))),
            Self::Or(list) => list
                .iter()
                .fold(TriBool::False, |acc, p| acc.or(p.eval_partial(values))),
            Self::Not(inner) => !inner.eval_partial(values),
        }
    }

    /// Evaluates this predicate on a solved (complete) assignment.
    pub fn eval_complete(&self, values: &BTreeMap<String, CharacteristicValue>) -> bool {
        self.eval_partial(values) == TriBool::True
    }

    pub fn collect_characteristics(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Always => {}
            Self::Equals { characteristic, .. }
            | Self::NotEquals { characteristic, .. }
            | Self::In { characteristic, .. } => {
                out.insert(characteristic.clone());
            }
            Self::Compare {
                characteristic,
                threshold,
                ..
            } => {
                out.insert(characteristic.clone());
                threshold.collect_characteristics(out);
            }
            Self::And(list) | Self::Or(list) => {
                for p in list {
                    p.collect_characteristics(out);
                }
            }
            Self::Not(inner) => inner.collect_characteristics(out),
        }
    }
}

/// Declarative constraint rule enforced by [`crate::solver::ConfigurationSolver`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConstraintRule {
    /// When `when` holds, `characteristic` must take one of `allowed_values`.
    Requires {
        id: String,
        when: Predicate,
        characteristic: String,
        allowed_values: Vec<CharacteristicValue>,
        explanation: String,
    },
    /// Forbids `when` and `excludes` from holding simultaneously.
    Excludes {
        id: String,
        when: Predicate,
        excludes: Predicate,
        explanation: String,
    },
    /// Variant compatibility table: the tuple of values across `characteristics` must match at least one row.
    CompatibilityTable {
        id: String,
        characteristics: Vec<String>,
        allowed_tuples: Vec<Vec<CharacteristicValue>>,
        explanation: String,
    },
    /// When `when` holds, numeric characteristic `characteristic` must satisfy `characteristic <op> threshold`.
    NumericComparison {
        id: String,
        when: Predicate,
        characteristic: String,
        op: ComparisonOp,
        threshold: NumericExpr,
        explanation: String,
    },
}

impl ConstraintRule {
    pub fn id(&self) -> &str {
        match self {
            Self::Requires { id, .. }
            | Self::Excludes { id, .. }
            | Self::CompatibilityTable { id, .. }
            | Self::NumericComparison { id, .. } => id,
        }
    }

    pub fn explanation(&self) -> &str {
        match self {
            Self::Requires { explanation, .. }
            | Self::Excludes { explanation, .. }
            | Self::CompatibilityTable { explanation, .. }
            | Self::NumericComparison { explanation, .. } => explanation,
        }
    }

    pub fn referenced_characteristics(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        match self {
            Self::Requires {
                when,
                characteristic,
                ..
            } => {
                when.collect_characteristics(&mut set);
                set.insert(characteristic.clone());
            }
            Self::Excludes { when, excludes, .. } => {
                when.collect_characteristics(&mut set);
                excludes.collect_characteristics(&mut set);
            }
            Self::CompatibilityTable {
                characteristics, ..
            } => {
                for c in characteristics {
                    set.insert(c.clone());
                }
            }
            Self::NumericComparison {
                when,
                characteristic,
                threshold,
                ..
            } => {
                when.collect_characteristics(&mut set);
                set.insert(characteristic.clone());
                threshold.collect_characteristics(&mut set);
            }
        }
        set.into_iter().collect()
    }
}

/// Parametric formula for Super-BOM quantities, Super-Routing minutes, and formula surcharges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "spec", rename_all = "snake_case")]
pub enum QuantityExpr {
    /// Constant quantity or duration.
    Fixed(#[serde(with = "rust_decimal::serde::str")] Decimal),
    /// Linear formula: `base + per_unit * value(characteristic)`.
    Linear {
        #[serde(with = "rust_decimal::serde::str")]
        base: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        per_unit: Decimal,
        characteristic: String,
    },
    /// Discrete step ceiling: `base + per_step * ceil(value(characteristic) / step_size)`.
    CeilStep {
        #[serde(with = "rust_decimal::serde::str")]
        base: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        per_step: Decimal,
        characteristic: String,
        #[serde(with = "rust_decimal::serde::str")]
        step_size: Decimal,
    },
    /// Multi-characteristic linear combination: `base + sum(coeff_i * value(char_i))`.
    MultiLinear {
        #[serde(with = "rust_decimal::serde::str")]
        base: Decimal,
        terms: Vec<(Decimal, String)>,
    },
}

impl QuantityExpr {
    pub fn fixed(value: impl Into<Decimal>) -> Self {
        Self::Fixed(value.into())
    }

    pub fn linear(
        base: impl Into<Decimal>,
        per_unit: impl Into<Decimal>,
        characteristic: impl Into<String>,
    ) -> Self {
        Self::Linear {
            base: base.into(),
            per_unit: per_unit.into(),
            characteristic: characteristic.into(),
        }
    }

    pub fn collect_characteristics(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Fixed(_) => {}
            Self::Linear { characteristic, .. } | Self::CeilStep { characteristic, .. } => {
                out.insert(characteristic.clone());
            }
            Self::MultiLinear { terms, .. } => {
                for (_, characteristic) in terms {
                    out.insert(characteristic.clone());
                }
            }
        }
    }

    pub fn validate_structure(&self) -> ConfiguratorResult<()> {
        if let Self::CeilStep {
            step_size,
            characteristic,
            ..
        } = self
            && *step_size <= Decimal::ZERO
        {
            return Err(ConfiguratorError::InvalidModel(format!(
                "CeilStep formula for '{characteristic}' step_size must be positive, got {step_size}"
            )));
        }
        Ok(())
    }

    pub fn evaluate(
        &self,
        values: &BTreeMap<String, CharacteristicValue>,
    ) -> ConfiguratorResult<Decimal> {
        match self {
            Self::Fixed(v) => Ok(*v),
            Self::Linear {
                base,
                per_unit,
                characteristic,
            } => {
                let x = values
                    .get(characteristic)
                    .and_then(|v| v.as_decimal())
                    .ok_or_else(|| {
                        ConfiguratorError::InvalidModel(format!(
                            "parametric formula requires numeric characteristic '{characteristic}'"
                        ))
                    })?;
                let prod = per_unit.checked_mul(x).ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "Linear formula multiplication overflow for '{characteristic}' ({per_unit} * {x})"
                    ))
                })?;
                let sum = base.checked_add(prod).ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "Linear formula addition overflow for '{characteristic}' ({base} + {prod})"
                    ))
                })?;
                Ok(sum.normalize())
            }
            Self::CeilStep {
                base,
                per_step,
                characteristic,
                step_size,
            } => {
                if *step_size <= Decimal::ZERO {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "CeilStep formula step_size must be positive, got {step_size}"
                    )));
                }
                let x = values
                    .get(characteristic)
                    .and_then(|v| v.as_decimal())
                    .ok_or_else(|| {
                        ConfiguratorError::InvalidModel(format!(
                            "CeilStep formula requires numeric characteristic '{characteristic}'"
                        ))
                    })?;
                let ratio = x.checked_div(*step_size).ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "CeilStep formula division overflow for '{characteristic}' ({x} / {step_size})"
                    ))
                })?;
                let steps = ratio.ceil();
                let prod = per_step.checked_mul(steps).ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "CeilStep formula multiplication overflow for '{characteristic}' ({per_step} * {steps})"
                    ))
                })?;
                let sum = base.checked_add(prod).ok_or_else(|| {
                    ConfiguratorError::InvalidModel(format!(
                        "CeilStep formula addition overflow for '{characteristic}' ({base} + {prod})"
                    ))
                })?;
                Ok(sum.normalize())
            }
            Self::MultiLinear { base, terms } => {
                let mut acc = *base;
                for (coeff, characteristic) in terms {
                    let x = values
                        .get(characteristic)
                        .and_then(|v| v.as_decimal())
                        .ok_or_else(|| {
                            ConfiguratorError::InvalidModel(format!(
                                "MultiLinear formula requires numeric characteristic '{characteristic}'"
                            ))
                        })?;
                    let prod = coeff.checked_mul(x).ok_or_else(|| {
                        ConfiguratorError::InvalidModel(format!(
                            "MultiLinear formula multiplication overflow for '{characteristic}' ({coeff} * {x})"
                        ))
                    })?;
                    acc = acc.checked_add(prod).ok_or_else(|| {
                        ConfiguratorError::InvalidModel(format!(
                            "MultiLinear formula addition overflow for '{characteristic}' ({acc} + {prod})"
                        ))
                    })?;
                }
                Ok(acc.normalize())
            }
        }
    }
}

/// Conditional Super-BOM component with parametric quantity formula.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuperBomItem {
    pub item_no: u32,
    pub part_id: PartId,
    pub description: String,
    pub category: String,
    pub unit: Unit,
    pub selection: Predicate,
    pub quantity: QuantityExpr,
    pub unit_cost: Money,
    pub lead_time_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid_name: Option<String>,
}

/// Conditional Super-Routing operation with parametric setup and run-time formulas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuperRoutingOp {
    pub seq: u32,
    pub work_center_id: WorkCenterId,
    pub description: String,
    pub selection: Predicate,
    pub setup_minutes: QuantityExpr,
    pub run_minutes: QuantityExpr,
    #[serde(with = "rust_decimal::serde::str")]
    pub queue_minutes: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_plate_or_guide: Option<String>,
}

/// Declarative pricing rule applied during quote pricing explosion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PricingRule {
    /// Fixed monetary adder when `condition` matches.
    OptionAdder {
        id: String,
        description: String,
        condition: Predicate,
        #[serde(with = "rust_decimal::serde::str")]
        amount: Decimal,
    },
    /// Formula-computed monetary surcharge when `condition` matches.
    FormulaSurcharge {
        id: String,
        description: String,
        condition: Predicate,
        expr: QuantityExpr,
    },
    /// Percentage surcharge applied to the running subtotal (base + adders + formula surcharges).
    PercentageSurcharge {
        id: String,
        description: String,
        condition: Predicate,
        /// Percentage points (e.g., `25` means `+25%`).
        #[serde(with = "rust_decimal::serde::str")]
        percent: Decimal,
    },
}

/// Base price and ordered pricing rules for a configurable product family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingSchedule {
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub base_price: Decimal,
    pub rules: Vec<PricingRule>,
}

/// Complete declarative configurable product family (characteristics, constraints, Super-BOM, Super-Routing, pricing).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductModel {
    pub family_code: String,
    pub name: String,
    pub description: String,
    pub plant: PlantId,
    pub revision: Revision,
    pub characteristics: Vec<CharacteristicDef>,
    pub rules: Vec<ConstraintRule>,
    pub super_bom: Vec<SuperBomItem>,
    pub super_routing: Vec<SuperRoutingOp>,
    pub work_centers: BTreeMap<WorkCenterId, WorkCenter>,
    pub pricing: PricingSchedule,
}

impl ProductModel {
    pub fn characteristic(&self, name: &str) -> Option<&CharacteristicDef> {
        self.characteristics.iter().find(|c| c.name == name)
    }

    pub fn validate_definition(&self) -> ConfiguratorResult<()> {
        let mut by_name: BTreeMap<&str, &CharacteristicDef> = BTreeMap::new();
        for def in &self.characteristics {
            if def.name.trim().is_empty() {
                return Err(ConfiguratorError::InvalidModel(
                    "characteristic name must not be empty".into(),
                ));
            }
            if by_name.insert(def.name.as_str(), def).is_some() {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "duplicate characteristic '{}' in model '{}'",
                    def.name, self.family_code
                )));
            }
            match &def.characteristic {
                Characteristic::Enum(options) => {
                    if options.is_empty() {
                        return Err(ConfiguratorError::InvalidModel(format!(
                            "enum characteristic '{}' in model '{}' must have at least one option",
                            def.name, self.family_code
                        )));
                    }
                }
                Characteristic::IntRange { min, max, step } => {
                    if *step <= 0 {
                        return Err(ConfiguratorError::InvalidModel(format!(
                            "int_range characteristic '{}' in model '{}' must have step > 0, got {step}",
                            def.name, self.family_code
                        )));
                    }
                    if *max < *min {
                        return Err(ConfiguratorError::InvalidModel(format!(
                            "int_range characteristic '{}' in model '{}' has min ({min}) > max ({max})",
                            def.name, self.family_code
                        )));
                    }
                }
                Characteristic::DecimalRange { min, max, step } => {
                    if *step < Decimal::ZERO {
                        return Err(ConfiguratorError::InvalidModel(format!(
                            "decimal_range characteristic '{}' in model '{}' must have step >= 0, got {step}",
                            def.name, self.family_code
                        )));
                    }
                    if *max < *min {
                        return Err(ConfiguratorError::InvalidModel(format!(
                            "decimal_range characteristic '{}' in model '{}' has min ({min}) > max ({max})",
                            def.name, self.family_code
                        )));
                    }
                }
                Characteristic::Bool => {}
            }
            if let Some(default) = &def.default {
                def.characteristic.validate_value(default).map_err(|reason| {
                    ConfiguratorError::DomainViolation {
                        characteristic: def.name.clone(),
                        value: default.to_string(),
                        reason,
                    }
                })?;
            }
        }

        let check_predicate_refs = |pred: &Predicate| -> ConfiguratorResult<()> {
            let mut refs = BTreeSet::new();
            pred.collect_characteristics(&mut refs);
            for referenced in refs {
                if !by_name.contains_key(referenced.as_str()) {
                    return Err(ConfiguratorError::UnknownCharacteristic(
                        referenced,
                        self.family_code.clone(),
                    ));
                }
            }
            Ok(())
        };

        let check_qty_expr = |expr: &QuantityExpr, context: &str| -> ConfiguratorResult<()> {
            expr.validate_structure()?;
            let mut refs = BTreeSet::new();
            expr.collect_characteristics(&mut refs);
            for referenced in refs {
                let def = by_name.get(referenced.as_str()).ok_or_else(|| {
                    ConfiguratorError::UnknownCharacteristic(
                        referenced.clone(),
                        self.family_code.clone(),
                    )
                })?;
                if def.characteristic.numeric_bounds().is_none() {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "{context} formula in model '{}' references non-numeric characteristic '{}' ({})",
                        self.family_code,
                        referenced,
                        def.characteristic.kind_name()
                    )));
                }
            }
            Ok(())
        };

        for rule in &self.rules {
            for referenced in rule.referenced_characteristics() {
                if !by_name.contains_key(referenced.as_str()) {
                    return Err(ConfiguratorError::UnknownCharacteristic(
                        referenced,
                        self.family_code.clone(),
                    ));
                }
            }
            if let ConstraintRule::CompatibilityTable {
                id,
                characteristics,
                allowed_tuples,
                ..
            } = rule
            {
                if characteristics.is_empty() {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "compatibility table '{id}' has no characteristics"
                    )));
                }
                for (row_idx, tuple) in allowed_tuples.iter().enumerate() {
                    if tuple.len() != characteristics.len() {
                        return Err(ConfiguratorError::InvalidModel(format!(
                            "compatibility table '{id}' row {row_idx} has {} entries, expected {}",
                            tuple.len(),
                            characteristics.len()
                        )));
                    }
                }
            }
        }

        for item in &self.super_bom {
            check_predicate_refs(&item.selection)?;
            check_qty_expr(
                &item.quantity,
                &format!("Super-BOM item {} ('{}')", item.item_no, item.part_id),
            )?;
            if item.unit_cost.amount < Decimal::ZERO {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "Super-BOM item {} ('{}') unit_cost cannot be negative: {}",
                    item.item_no, item.part_id, item.unit_cost
                )));
            }
            if item.unit_cost.currency != self.pricing.currency {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "Super-BOM item {} ('{}') currency {} does not match pricing currency {} in model '{}'",
                    item.item_no, item.part_id, item.unit_cost.currency, self.pricing.currency, self.family_code
                )));
            }
        }

        for op in &self.super_routing {
            check_predicate_refs(&op.selection)?;
            check_qty_expr(
                &op.setup_minutes,
                &format!("Super-Routing op {} setup_minutes", op.seq),
            )?;
            check_qty_expr(
                &op.run_minutes,
                &format!("Super-Routing op {} run_minutes", op.seq),
            )?;
            if op.queue_minutes < Decimal::ZERO {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "Super-Routing op {} queue_minutes cannot be negative: {}",
                    op.seq, op.queue_minutes
                )));
            }
            if !self.work_centers.contains_key(&op.work_center_id) {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "Super-Routing op {} references unknown work center '{}' in model '{}'",
                    op.seq, op.work_center_id, self.family_code
                )));
            }
        }

        if self.pricing.base_price < Decimal::ZERO {
            return Err(ConfiguratorError::InvalidModel(format!(
                "pricing base_price cannot be negative in model '{}': {}",
                self.family_code, self.pricing.base_price
            )));
        }
        for rule in &self.pricing.rules {
            match rule {
                PricingRule::OptionAdder { condition, .. }
                | PricingRule::PercentageSurcharge { condition, .. } => {
                    check_predicate_refs(condition)?;
                }
                PricingRule::FormulaSurcharge {
                    id,
                    condition,
                    expr,
                    ..
                } => {
                    check_predicate_refs(condition)?;
                    check_qty_expr(expr, &format!("pricing FormulaSurcharge '{id}'"))?;
                }
            }
        }

        for (wc_id, wc) in &self.work_centers {
            wc.validate().map_err(|e| {
                ConfiguratorError::InvalidModel(format!(
                    "invalid work center '{}' in model '{}': {e}",
                    wc_id, self.family_code
                ))
            })?;
            if wc.currency != self.pricing.currency {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "work center '{}' currency {} does not match pricing currency {} in model '{}'",
                    wc_id, wc.currency, self.pricing.currency, self.family_code
                )));
            }
        }
        Ok(())
    }
}

/// One resolved BOM line produced by exploding the Super-BOM against a solved configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplodedBomLine {
    pub item_no: u32,
    pub part_id: PartId,
    pub description: String,
    pub category: String,
    pub qty: Qty,
    pub unit_cost: Money,
    pub extended_cost: Money,
    pub lead_time_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid_name: Option<String>,
}

/// Complete variant-specific Bill of Materials exploded from a Super-BOM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplodedBom {
    pub family_code: String,
    pub lines: Vec<ExplodedBomLine>,
    pub total_material_cost: Money,
    pub max_procurement_lead_days: u32,
}

/// One line in the itemized quote price build-up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceBreakdownLine {
    pub rule_id: String,
    pub description: String,
    pub amount: Money,
}

/// Full variant pricing, cost roll-up, and margin analysis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotePricing {
    pub currency: Currency,
    pub base_price: Money,
    pub breakdown: Vec<PriceBreakdownLine>,
    pub list_price: Money,
    pub material_cost: Money,
    pub labor_cost: Money,
    pub machine_cost: Money,
    pub conversion_cost: Money,
    pub total_cost: Money,
    pub gross_margin: Money,
    #[serde(with = "rust_decimal::serde::str")]
    pub margin_percent: Decimal,
}

/// Complete manufacturing and commercial explosion for a solved variant configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplodedManufacturing {
    pub bom: ExplodedBom,
    pub routing: Routing,
    pub pricing: QuotePricing,
    pub shop_lead_days: u32,
    pub total_lead_days: u32,
}
