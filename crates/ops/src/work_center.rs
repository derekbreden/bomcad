use std::fmt;

use bomcad_erp_core::{BusinessCalendar, CostCenter, Currency, ErpError, ErpResult, PlantId};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

/// Unique identifier for a shop-floor work center (e.g., `WC-3DP-01`, `WC-CNC-02`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkCenterId(pub String);

impl WorkCenterId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for WorkCenterId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for WorkCenterId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for WorkCenterId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Physical shop-floor capability category for a [`WorkCenter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkCenterKind {
    Printer3d,
    Cnc,
    Assembly,
    Winding,
    Wiring,
    TestBench,
}

/// Shop-floor work center with daily capacity, labor/machine costing rates, and business calendar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCenter {
    pub id: WorkCenterId,
    pub plant: PlantId,
    pub name: String,
    pub kind: WorkCenterKind,
    pub daily_capacity_minutes: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub labor_rate_per_hr: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_rate_per_hr: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<CostCenter>,
    pub calendar: BusinessCalendar,
}

impl WorkCenter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<WorkCenterId>,
        plant: impl Into<PlantId>,
        name: impl Into<String>,
        kind: WorkCenterKind,
        daily_capacity_minutes: u32,
        labor_rate_per_hr: Decimal,
        machine_rate_per_hr: Decimal,
        calendar: BusinessCalendar,
    ) -> Self {
        Self {
            id: id.into(),
            plant: plant.into(),
            name: name.into(),
            kind,
            daily_capacity_minutes,
            labor_rate_per_hr,
            machine_rate_per_hr,
            currency: Currency::USD,
            cost_center: None,
            calendar,
        }
    }

    pub fn with_currency(mut self, currency: Currency) -> Self {
        self.currency = currency;
        self
    }

    pub fn with_cost_center(mut self, cost_center: impl Into<CostCenter>) -> Self {
        self.cost_center = Some(cost_center.into());
        self
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.id.0.trim().is_empty() {
            return Err(ErpError::Validation("work center id must not be empty".into()));
        }
        if self.daily_capacity_minutes == 0 {
            return Err(ErpError::Validation(format!(
                "work center '{}' must have daily_capacity_minutes > 0",
                self.id
            )));
        }
        if self.labor_rate_per_hr < Decimal::ZERO || self.machine_rate_per_hr < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "work center '{}' rates must be non-negative",
                self.id
            )));
        }
        Ok(())
    }

    /// Computes exact rounded direct labor cost for `minutes` in this work center's currency.
    pub fn labor_cost(&self, minutes: Decimal) -> Decimal {
        Self::cost_for_minutes(minutes, self.labor_rate_per_hr, self.currency)
    }

    /// Overflow-checked direct labor cost for `minutes` in this work center's currency.
    pub fn checked_labor_cost(&self, minutes: Decimal) -> ErpResult<Decimal> {
        Self::checked_cost_for_minutes(minutes, self.labor_rate_per_hr, self.currency)
    }

    /// Computes exact rounded machine overhead cost for `minutes` in this work center's currency.
    pub fn machine_cost(&self, minutes: Decimal) -> Decimal {
        Self::cost_for_minutes(minutes, self.machine_rate_per_hr, self.currency)
    }

    /// Overflow-checked machine overhead cost for `minutes` in this work center's currency.
    pub fn checked_machine_cost(&self, minutes: Decimal) -> ErpResult<Decimal> {
        Self::checked_cost_for_minutes(minutes, self.machine_rate_per_hr, self.currency)
    }

    /// Computes exact rounded conversion cost for `minutes` in an explicit target `currency`.
    pub fn cost_for_minutes(minutes: Decimal, rate_per_hr: Decimal, currency: Currency) -> Decimal {
        if minutes <= Decimal::ZERO || rate_per_hr <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        let raw = minutes.saturating_mul(rate_per_hr) / Decimal::from(60);
        raw.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
    }

    /// Overflow-checked conversion cost for `minutes` in an explicit target `currency`.
    pub fn checked_cost_for_minutes(
        minutes: Decimal,
        rate_per_hr: Decimal,
        currency: Currency,
    ) -> ErpResult<Decimal> {
        if minutes <= Decimal::ZERO || rate_per_hr <= Decimal::ZERO {
            return Ok(Decimal::ZERO);
        }
        let product = minutes.checked_mul(rate_per_hr).ok_or_else(|| {
            ErpError::Validation(format!(
                "conversion cost numeric overflow ({minutes} min * {rate_per_hr}/hr)"
            ))
        })?;
        let raw = product.checked_div(Decimal::from(60)).ok_or_else(|| {
            ErpError::Validation(format!(
                "conversion cost division overflow ({product} / 60)"
            ))
        })?;
        Ok(raw.round_dp_with_strategy(
            currency.minor_units(),
            RoundingStrategy::MidpointNearestEven,
        ))
    }

    pub fn is_working_day(&self, date: NaiveDate) -> bool {
        self.calendar.is_working_day(date)
    }
}
