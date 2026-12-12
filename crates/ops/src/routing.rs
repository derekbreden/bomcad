use std::collections::BTreeMap;
use std::fmt;

use bomcad_erp_core::{Currency, ErpError, ErpResult, PartId, PlantId, Revision};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::work_center::{WorkCenter, WorkCenterId};

/// Unique identifier for a manufacturing routing (e.g., `RTG-STATOR-A`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RoutingId(pub String);

impl RoutingId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for RoutingId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for RoutingId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for RoutingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Single step in a manufacturing [`Routing`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingOperation {
    /// Operation sequence number (e.g. 10, 20, 30), strictly ascending within a routing.
    pub seq: u32,
    pub work_center_id: WorkCenterId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_minutes_per_unit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub queue_minutes: Decimal,
    /// Optional link to a BOMCAD print plate (`.gcode.3mf`), CNC program, or assembly guide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_plate_or_guide: Option<String>,
}

impl RoutingOperation {
    /// Capacity-consuming active work-center time (`setup + run_per_unit * qty`).
    pub fn active_minutes(&self, qty: Decimal) -> Decimal {
        self.setup_minutes
            .saturating_add(self.run_minutes_per_unit.saturating_mul(qty))
    }

    /// Overflow-checked active work-center time (`setup + run_per_unit * qty`).
    pub fn checked_active_minutes(&self, qty: Decimal) -> ErpResult<Decimal> {
        let run = self.run_minutes_per_unit.checked_mul(qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "routing operation {} active_minutes multiplication overflow ({} * {})",
                self.seq, self.run_minutes_per_unit, qty
            ))
        })?;
        self.setup_minutes.checked_add(run).ok_or_else(|| {
            ErpError::Validation(format!(
                "routing operation {} active_minutes addition overflow ({} + {})",
                self.seq, self.setup_minutes, run
            ))
        })
    }

    /// Total elapsed operation lead time including queue (`setup + run_per_unit * qty + queue`).
    pub fn total_minutes(&self, qty: Decimal) -> Decimal {
        self.active_minutes(qty).saturating_add(self.queue_minutes)
    }

    /// Overflow-checked total elapsed operation lead time including queue.
    pub fn checked_total_minutes(&self, qty: Decimal) -> ErpResult<Decimal> {
        self.checked_active_minutes(qty)?
            .checked_add(self.queue_minutes)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "routing operation {} total_minutes addition overflow",
                    self.seq
                ))
            })
    }
}

/// Ordered sequence of shop-floor operations required to manufacture a part revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routing {
    pub id: RoutingId,
    pub part_id: PartId,
    pub revision: Revision,
    pub plant: PlantId,
    pub operations: Vec<RoutingOperation>,
}

impl Routing {
    pub fn validate(&self) -> ErpResult<()> {
        if self.id.0.trim().is_empty() {
            return Err(ErpError::Validation("routing id must not be empty".into()));
        }
        if self.operations.is_empty() {
            return Err(ErpError::Validation(format!(
                "routing '{}' must contain at least one operation",
                self.id
            )));
        }
        let mut prev_seq: Option<u32> = None;
        for op in &self.operations {
            if let Some(prev) = prev_seq {
                if op.seq <= prev {
                    return Err(ErpError::Validation(format!(
                        "routing '{}' operation sequences must be strictly increasing ({} after {})",
                        self.id, op.seq, prev
                    )));
                }
            }
            if op.setup_minutes < Decimal::ZERO
                || op.run_minutes_per_unit < Decimal::ZERO
                || op.queue_minutes < Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "routing '{}' op {} has negative duration",
                    self.id, op.seq
                )));
            }
            prev_seq = Some(op.seq);
        }
        Ok(())
    }

    pub fn operation(&self, seq: u32) -> Option<&RoutingOperation> {
        self.operations.iter().find(|o| o.seq == seq)
    }

    pub fn total_active_minutes(&self, qty: Decimal) -> Decimal {
        self.operations
            .iter()
            .fold(Decimal::ZERO, |acc, o| acc.saturating_add(o.active_minutes(qty)))
    }

    pub fn total_lead_minutes(&self, qty: Decimal) -> Decimal {
        self.operations
            .iter()
            .fold(Decimal::ZERO, |acc, o| acc.saturating_add(o.total_minutes(qty)))
    }

    /// Computes planned labor and machine conversion cost across all operations for `qty`.
    pub fn planned_conversion_cost(
        &self,
        qty: Decimal,
        work_centers: &BTreeMap<WorkCenterId, WorkCenter>,
        currency: Currency,
    ) -> ErpResult<(Decimal, Decimal)> {
        let mut total_labor = Decimal::ZERO;
        let mut total_machine = Decimal::ZERO;
        for op in &self.operations {
            let wc = work_centers.get(&op.work_center_id).ok_or_else(|| {
                ErpError::NotFound(format!(
                    "work center '{}' referenced by routing '{}' op {}",
                    op.work_center_id, self.id, op.seq
                ))
            })?;
            if wc.currency != currency {
                return Err(ErpError::CurrencyMismatch {
                    expected: currency,
                    actual: wc.currency,
                });
            }
            let active = op.checked_active_minutes(qty)?;
            let op_labor =
                WorkCenter::checked_cost_for_minutes(active, wc.labor_rate_per_hr, currency)?;
            let op_machine =
                WorkCenter::checked_cost_for_minutes(active, wc.machine_rate_per_hr, currency)?;
            total_labor = total_labor.checked_add(op_labor).ok_or_else(|| {
                ErpError::Validation(format!(
                    "routing '{}' planned labor cost numeric overflow at op {}",
                    self.id, op.seq
                ))
            })?;
            total_machine = total_machine.checked_add(op_machine).ok_or_else(|| {
                ErpError::Validation(format!(
                    "routing '{}' planned machine cost numeric overflow at op {}",
                    self.id, op.seq
                ))
            })?;
        }
        Ok((total_labor, total_machine))
    }
}
