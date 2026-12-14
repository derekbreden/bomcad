use std::fmt;

use bomcad_erp_core::{
    CompanyCode, Currency, LotId, Money, PartId, PlantId, Qty, Revision, SerialNo, WbsId,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Unique identifier for a Non-Conformance Report (e.g., `NCR-2026-0001`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NcrId(pub String);

impl NcrId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for NcrId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for NcrId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for NcrId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Unique identifier for a Corrective & Preventive Action record (e.g., `CAPA-2026-0001`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapaId(pub String);

impl CapaId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for CapaId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for CapaId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for CapaId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NcrSeverity {
    Minor,
    Major,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NcrStatus {
    Open,
    Dispositioned,
    Closed,
}

/// Material Review Board (MRB) disposition decision for quarantined non-conforming material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    UseAsIs,
    Rework,
    Scrap,
    ReturnToVendor,
}

/// Recorded MRB disposition decision on an [`Ncr`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispositionDecision {
    pub disposition: Disposition,
    pub decided_by: String,
    pub decided_at: NaiveDate,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concession_approver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework_routing_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_rma_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub financial_impact: Option<Money>,
}

/// Non-Conformance Report tracking quarantined material, defect evidence, and MRB disposition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ncr {
    pub id: NcrId,
    pub company: CompanyCode,
    pub plant: PlantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection_record_id: Option<String>,
    pub part_id: PartId,
    pub revision: Revision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    pub affected_qty: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    pub currency: Currency,
    /// Source GL inventory account quarantined from (e.g. `1300`, `1310`, `1320`, or `1330`).
    pub source_inventory_account: String,
    pub severity: NcrSeverity,
    pub description: String,
    pub defect_codes: Vec<String>,
    pub status: NcrStatus,
    pub opened_by: String,
    pub opened_at: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposition: Option<DispositionDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capa_id: Option<CapaId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_order_id: Option<String>,
}

impl Ncr {
    pub fn total_quarantined_value(&self) -> Money {
        Money::new(
            self.affected_qty.value.saturating_mul(self.unit_cost),
            self.currency,
        )
        .rounded()
    }

    pub fn checked_total_quarantined_value(&self) -> bomcad_erp_core::ErpResult<Money> {
        let total = self
            .affected_qty
            .value
            .checked_mul(self.unit_cost)
            .ok_or_else(|| {
                bomcad_erp_core::ErpError::Validation(format!(
                    "NCR '{}' total quarantined value numeric overflow ({} * {})",
                    self.id, self.affected_qty.value, self.unit_cost
                ))
            })?;
        Ok(Money::new(total, self.currency).rounded())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapaStatus {
    Open,
    Closed,
}

/// Single corrective action item owned under a [`Capa`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrectiveAction {
    pub action_id: String,
    pub description: String,
    pub owner: String,
    pub due_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<NaiveDate>,
    /// Optional Engineering Change Order ID implementing the permanent CAD/process fix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_eco_id: Option<String>,
}

/// Objective evidence verifying a [`Capa`]'s corrective action permanently eliminated recurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectivenessVerification {
    pub verified_by: String,
    pub verified_at: NaiveDate,
    pub method: String,
    pub effective: bool,
    #[serde(default)]
    pub evidence_inspection_ids: Vec<String>,
    pub notes: String,
}

/// Structured 8D problem-solving fields captured on a [`Capa`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capa8dDisciplines {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d1_team: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d2_problem_statement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d3_containment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d4_root_cause_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d5_chosen_corrective_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d6_implementation_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d7_preventive_measures: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d8_team_recognition: Option<String>,
}

/// Corrective and Preventive Action record linking root cause, corrective actions, and verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capa {
    pub id: CapaId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub ncr_ids: Vec<NcrId>,
    pub root_cause: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub containment_action: Option<String>,
    pub corrective_actions: Vec<CorrectiveAction>,
    #[serde(default)]
    pub preventive_actions: Vec<String>,
    pub status: CapaStatus,
    pub opened_by: String,
    pub opened_at: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<EffectivenessVerification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disciplines_8d: Option<Capa8dDisciplines>,
}
