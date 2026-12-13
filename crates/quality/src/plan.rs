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

/// CNC & aerospace characteristic category distinguishing linear/diameter tolerances,
/// GD&T geometric controls, surface finish, and attribute Go/No-Go / visual checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CharacteristicKind {
    #[default]
    LinearDimension,
    Diameter,
    TruePositionGdt,
    FlatnessGdt,
    PerpendicularityGdt,
    RunoutGdt,
    SurfaceFinishRa,
    ThreadPlugGoNoGo,
    VisualFinish,
}

impl CharacteristicKind {
    /// True for attribute Pass/Fail checks (thread Go/No-Go plug/ring gauges, visual finish).
    pub fn is_attribute(self) -> bool {
        matches!(self, Self::ThreadPlugGoNoGo | Self::VisualFinish)
    }

    /// True for GD&T geometric tolerance callouts.
    pub fn is_gdt(self) -> bool {
        matches!(
            self,
            Self::TruePositionGdt
                | Self::FlatnessGdt
                | Self::PerpendicularityGdt
                | Self::RunoutGdt
        )
    }
}

/// Attribute Pass/Fail inspection verdict for Go/No-Go thread gauges, visual finish, and
/// other non-numerical shop-floor checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassFailVerdict {
    pub passed: bool,
    pub gauge_used: String,
    #[serde(default)]
    pub note: String,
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
    #[serde(default)]
    pub kind: CharacteristicKind,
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
    /// Optional GD&T datum reference frame (e.g., `["A", "B", "C"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub datum_refs: Vec<String>,
    /// Optional blueprint zone / balloon location for AS9102 Form 3 traceability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawing_zone: Option<String>,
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
            kind: CharacteristicKind::LinearDimension,
            nominal,
            lower_tol,
            upper_tol,
            unit,
            critical: false,
            measurement_method: None,
            datum_refs: Vec::new(),
            drawing_zone: None,
        }
    }

    /// Creates a [`CharacteristicKind::Diameter`] characteristic with bilateral limits.
    pub fn diameter(
        id: impl Into<String>,
        name: impl Into<String>,
        nominal: Decimal,
        lower_tol: Decimal,
        upper_tol: Decimal,
        unit: Unit,
    ) -> Self {
        Self::bilateral(id, name, nominal, lower_tol, upper_tol, unit)
            .with_kind(CharacteristicKind::Diameter)
    }

    /// Creates a zero-based GD&T geometric tolerance characteristic (`[0, max_tolerance]`) with
    /// optional datum references (e.g., `["A", "B", "C"]`).
    pub fn gdt(
        id: impl Into<String>,
        name: impl Into<String>,
        kind: CharacteristicKind,
        max_tolerance: Decimal,
        unit: Unit,
        datum_refs: Vec<String>,
    ) -> Self {
        Self::bilateral(id, name, Decimal::ZERO, Decimal::ZERO, max_tolerance, unit)
            .with_kind(kind)
            .with_datums(datum_refs)
    }

    /// Creates a Surface Finish Ra maximum ceiling (`[0, max_ra]`).
    pub fn surface_finish_ra(
        id: impl Into<String>,
        name: impl Into<String>,
        max_ra: Decimal,
        unit: Unit,
    ) -> Self {
        Self::bilateral(id, name, Decimal::ZERO, Decimal::ZERO, max_ra, unit)
            .with_kind(CharacteristicKind::SurfaceFinishRa)
    }

    /// Creates an attribute Go/No-Go thread plug/ring gauge check.
    pub fn thread_plug_go_nogo(
        id: impl Into<String>,
        name: impl Into<String>,
        thread_spec: impl Into<String>,
    ) -> Self {
        Self::bilateral(id, name, Decimal::ONE, Decimal::ZERO, Decimal::ZERO, Unit::Ea)
            .with_kind(CharacteristicKind::ThreadPlugGoNoGo)
            .with_method(thread_spec)
    }

    /// Creates an attribute Visual / Finish pass/fail inspection check (e.g., anodize uniformity).
    pub fn visual_finish(
        id: impl Into<String>,
        name: impl Into<String>,
        finish_spec: impl Into<String>,
    ) -> Self {
        Self::bilateral(id, name, Decimal::ONE, Decimal::ZERO, Decimal::ZERO, Unit::Ea)
            .with_kind(CharacteristicKind::VisualFinish)
            .with_method(finish_spec)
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

    pub fn with_kind(mut self, kind: CharacteristicKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn with_datums(mut self, datums: Vec<String>) -> Self {
        self.datum_refs = datums;
        self
    }

    pub fn with_drawing_zone(mut self, zone: impl Into<String>) -> Self {
        self.drawing_zone = Some(zone.into());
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

    /// Evaluates an attribute [`PassFailVerdict`] (Go/No-Go thread plug, visual finish, etc.).
    pub fn evaluate_pass_fail(&self, verdict: &PassFailVerdict) -> ErpResult<CharacteristicEval> {
        if verdict.gauge_used.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "characteristic '{}': attribute PassFailVerdict requires non-empty gauge_used",
                self.id
            )));
        }
        let val = if verdict.passed {
            Decimal::ONE
        } else {
            Decimal::ZERO
        };
        Ok(CharacteristicEval {
            measured_in_plan_unit: Qty::new(val, Unit::Ea),
            min_limit: Decimal::ONE,
            max_limit: Decimal::ONE,
            deviation: val - Decimal::ONE,
            passed: verdict.passed,
        })
    }

    /// Formats a human-readable engineering blueprint specification for AS9102 Form 3 reporting.
    pub fn format_requirement_spec(&self) -> String {
        let datums = if self.datum_refs.is_empty() {
            String::new()
        } else {
            format!(" |{}|", self.datum_refs.join("|"))
        };
        match self.kind {
            CharacteristicKind::LinearDimension => format!(
                "{} +{}/{} {}",
                self.nominal, self.upper_tol, self.lower_tol, self.unit
            ),
            CharacteristicKind::Diameter => format!(
                "DIA {} +{}/{} {}",
                self.nominal, self.upper_tol, self.lower_tol, self.unit
            ),
            CharacteristicKind::TruePositionGdt => {
                format!("TP DIA {} {}{}", self.upper_tol, self.unit, datums)
            }
            CharacteristicKind::FlatnessGdt => {
                format!("FLATNESS {} {}", self.upper_tol, self.unit)
            }
            CharacteristicKind::PerpendicularityGdt => {
                format!("PERP {} {}{}", self.upper_tol, self.unit, datums)
            }
            CharacteristicKind::RunoutGdt => {
                format!("RUNOUT {} {}{}", self.upper_tol, self.unit, datums)
            }
            CharacteristicKind::SurfaceFinishRa => {
                format!("Ra <= {} {}", self.upper_tol, self.unit)
            }
            CharacteristicKind::ThreadPlugGoNoGo => {
                let spec = self
                    .measurement_method
                    .as_deref()
                    .unwrap_or("Thread Plug GO/NO-GO");
                format!("{spec} (PASS/FAIL)")
            }
            CharacteristicKind::VisualFinish => {
                let spec = self.measurement_method.as_deref().unwrap_or("Visual Finish");
                format!("{spec} (PASS/FAIL)")
            }
        }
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
