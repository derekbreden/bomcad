//! Autonomous Agentic ERP Playbooks & Event-Sourced Human Approval Queue (`bomcad-copilots`).
//!
//! Modules:
//! - [`queue`]: Event-sourced [`ApprovalQueue`] (`copilot.proposed`, `copilot.approved`,
//!   `copilot.rejected`, `copilot.executed`) enforcing strict human RBAC (forbidding `Role::Agent`
//!   from approving, rejecting, or executing), company/plant scope checks, idempotent execution,
//!   and deterministic [`ApprovalQueue::replay`].
//! - [`shortage`]: Copilot 1 — Shortage / Reschedule + Real 3D Substitute Fit Copilot combining
//!   branchable [`bomcad_mrp::WhatIfScenario`] analysis with real [`bomcad_fit::measure`] 3D
//!   clash/clearance verification.
//! - [`invoice_match`]: Copilot 2 — Automated XML / EDI Invoice 3-Way Match Copilot validating
//!   XRechnung UBL 2.1 XML, SAT CFDI 4.0 XML (with OpenSSL CSD signature), ANSI X12 `810`, and
//!   SAP IDoc `INVOIC02` payloads before running real [`bomcad_procure::three_way_match`].
//! - [`sap_repair`]: Copilot 3 — SAP S/4HANA + Business One Dirty-Data Repair Copilot turning
//!   [`ShadowMigrationReport`] anomalies into approved, verifiable snapshot repairs proven by
//!   re-running [`bomcad_sap_bridge::federate_and_audit`].

pub mod invoice_match;
pub mod queue;
pub mod sap_repair;
pub mod shortage;

pub use invoice_match::{
    IncomingInvoicePayload, InvoiceMatchCopilotReport, InvoiceMatchRequest, parse_idoc_invoic02,
    parse_x12_810, run_invoice_match_copilot, run_invoice_match_copilot_x12_batch,
};
pub use queue::{
    AGGREGATE_TYPE, ApprovalProposal, ApprovalQueue, BlockedApInvoiceRecord,
    BomSubstituteSwapRecord, CopilotKind, CopilotOperationsProjection, CounterpartyOrderLineSpec,
    DraftPoSpec, EVENT_AP_INVOICE_BLOCKED, EVENT_APPROVED, EVENT_BOM_SUBSTITUTE_SWAPPED,
    EVENT_EXECUTED, EVENT_EXECUTION_CLAIMED, EVENT_EXECUTION_FAILED, EVENT_PROPOSED,
    EVENT_REJECTED, EVENT_SAP_B1_STOCKOUT_RESCUED, EVENT_SAP_BOM_CYCLE_BROKEN,
    EVENT_SAP_COUNTERPARTY_CREATED, EVENT_SAP_IC_PRICE_ALIGNED, EVENT_SAP_UOM_STANDARDIZED,
    EVENT_STO_CREATED, IntercompanyAlignSide, InvoiceLineDiscrepancy, ProposalAction,
    ProposalRequest, ProposalSeverity, ProposalStatus, QueueSummary, SapRepairMutationRecord,
    SapTargetSystem, StockTransferOrderRecord, action_payload_accessible_to_actor,
    is_agent_only_actor,
};
pub use sap_repair::{
    SapRepairCopilotReport, SapRepairVerification, ShadowMigrationReport, apply_approved_repairs,
    execute_and_apply_sap_repairs, run_sap_repair_copilot, run_sap_repair_from_anomalies,
};
pub use shortage::{
    CrossPlantStockOption, ExpediteOption, ShortageCopilotReport, ShortageCopilotRequest,
    SubstituteCandidate, SubstituteEvaluation, SubstituteFitMeasurement, SubstituteFitSpec,
    measure_pair, run_shortage_copilot,
};
