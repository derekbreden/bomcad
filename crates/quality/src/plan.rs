use std::collections::BTreeSet;
use std::fmt;

use bomcad_erp_core::{ErpError, ErpResult, PartId, Qty, Revision, Unit};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Unique identifier for an [`InspectionPlan`] (e.g., `IP-STATOR-ATEX-A`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InspectionPlanId(pub String);

impl InspectionPlanId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for InspectionPlanId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for InspectionPlanId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for InspectionPlanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Quality lifecycle inspection gate stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectionStage {
    Incoming,
    InProcess,
    FinalFat,
    Atex,
}

/// BOMCAD automated digital engineering check category linked into quality records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DigitalCheckKind {
    /// Clearance / interference / pull-path CAD fit verification (`bomcad-fit`).
    Fit,
    /// Engineering design-rule check (wall thickness, creepage/clearance, ATEX flamepath).
    Rule,
    /// Sliced print toolpath verification (`bomcad-print`: overhangs, filament, bounds).
    Print,
}

/// Measurable inspection characteristic with nominal target and bilateral tolerances.
///
/// Limits are computed as:
/// - `min_limit = nominal + lower_tol`
/// - `max_limit = nominal + upper_tol`
///
/// For symmetric `±0.05 mm`, `lower_tol = -0.05` and `upper_tol = +0.05`.
/// For unilateral/clearance limits (e.g. `0.20 mm` nominal with `[0.15, 0.30]`),
/// `lower_tol = -0.05` and `upper_tol = +0.10`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Characteristic {
    pub id: String,
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub nominal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub lower_tol: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub upper_tol: Decimal,
    pub unit: Unit,
    #[serde(default)]
    pub critical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_method: Option<String>,
}

/// Result of evaluating one physical measurement against a [`Characteristic`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacteristicEval {
    pub measured_in_plan_unit: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub min_limit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_limit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub deviation: Decimal,
    pub passed: bool,
}

impl Characteristic {
    pub fn bilateral(
        id: impl Into<String>,
        name: impl Into<String>,
        nominal: Decimal,
        lower_tol: Decimal,
        upper_tol: Decimal,
        unit: Unit,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            nominal,
            lower_tol,
            upper_tol,
            unit,
            critical: false,
            measurement_method: None,
        }
    }

    pub fn symmetric(
        id: impl Into<String>,
        name: impl Into<String>,
        nominal: Decimal,
        plus_minus: Decimal,
        unit: Unit,
    ) -> Self {
        let pm = plus_minus.abs();
        Self::bilateral(id, name, nominal, -pm, pm, unit)
    }

    pub fn limits(
        id: impl Into<String>,
        name: impl Into<String>,
        min: Decimal,
        max: Decimal,
        unit: Unit,
    ) -> Self {
        let two = Decimal::from(2);
        let nominal = match min.checked_add(max) {
            Some(sum) => sum / two,
            None => match max.checked_sub(min) {
                Some(diff) => min.saturating_add(diff / two),
                None => (min / two).saturating_add(max / two),
            },
        };
        let lower_tol = min.saturating_sub(nominal);
        let upper_tol = max.saturating_sub(nominal);
        Self::bilateral(id, name, nominal, lower_tol, upper_tol, unit)
    }

    pub fn with_critical(mut self, critical: bool) -> Self {
        self.critical = critical;
        self
    }

    pub fn with_method(mut self, method: impl Into<String>) -> Self {
        self.measurement_method = Some(method.into());
        self
    }

    pub fn min_limit(&self) -> Decimal {
        self.nominal.saturating_add(self.lower_tol)
    }

    pub fn max_limit(&self) -> Decimal {
        self.nominal.saturating_add(self.upper_tol)
    }

    pub fn checked_min_limit(&self) -> ErpResult<Decimal> {
        self.nominal.checked_add(self.lower_tol).ok_or_else(|| {
            ErpError::Validation(format!(
                "characteristic '{}': min_limit numeric overflow ({} + {})",
                self.id, self.nominal, self.lower_tol
            ))
        })
    }

    pub fn checked_max_limit(&self) -> ErpResult<Decimal> {
        self.nominal.checked_add(self.upper_tol).ok_or_else(|| {
            ErpError::Validation(format!(
                "characteristic '{}': max_limit numeric overflow ({} + {})",
                self.id, self.nominal, self.upper_tol
            ))
        })
    }

    pub fn checked_limits(&self) -> ErpResult<(Decimal, Decimal)> {
        Ok((self.checked_min_limit()?, self.checked_max_limit()?))
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.id.trim().is_empty() {
            return Err(ErpError::Validation(
                "characteristic id must not be empty".into(),
            ));
        }
        if self.lower_tol > self.upper_tol {
            return Err(ErpError::Validation(format!(
                "characteristic '{}': lower_tol ({}) > upper_tol ({})",
                self.id, self.lower_tol, self.upper_tol
            )));
        }
        self.checked_limits()?;
        Ok(())
    }

    /// Evaluates a measured [`Qty`] (converting compatible units to `self.unit` first).
    pub fn evaluate(&self, measured: Qty) -> ErpResult<CharacteristicEval> {
        let converted = measured.convert_to(self.unit)?;
        let (min_limit, max_limit) = self.checked_limits()?;
        let deviation = converted.value.checked_sub(self.nominal).ok_or_else(|| {
            ErpError::Validation(format!(
                "characteristic '{}': deviation numeric overflow ({} - {})",
                self.id, converted.value, self.nominal
            ))
        })?;
        let passed = converted.value >= min_limit && converted.value <= max_limit;
        Ok(CharacteristicEval {
            measured_in_plan_unit: converted,
            min_limit,
            max_limit,
            deviation,
            passed,
        })
    }
}

/// Engineering quality specification for a part revision at a specific [`InspectionStage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectionPlan {
    pub id: InspectionPlanId,
    pub part_id: PartId,
    pub revision: Revision,
    pub stage: InspectionStage,
    pub title: String,
    pub characteristics: Vec<Characteristic>,
    #[serde(default)]
    pub required_digital_checks: Vec<DigitalCheckKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atex_certificate_ref: Option<String>,
}

impl InspectionPlan {
    pub fn validate(&self) -> ErpResult<()> {
        if self.id.0.trim().is_empty() {
            return Err(ErpError::Validation(
                "inspection plan id must not be empty".into(),
            ));
        }
        if self.characteristics.is_empty() && self.required_digital_checks.is_empty() {
            return Err(ErpError::Validation(format!(
                "inspection plan '{}' must specify at least one characteristic or required digital check",
                self.id
            )));
        }
        let mut seen = BTreeSet::new();
        for ch in &self.characteristics {
            ch.validate()?;
            if !seen.insert(ch.id.clone()) {
                return Err(ErpError::Validation(format!(
                    "inspection plan '{}' contains duplicate characteristic '{}'",
                    self.id, ch.id
                )));
            }
        }
        Ok(())
    }

    pub fn characteristic(&self, id: &str) -> Option<&Characteristic> {
        self.characteristics.iter().find(|c| c.id == id)
    }
}
