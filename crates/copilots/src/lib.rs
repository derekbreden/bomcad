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

pub mod analyzers;
pub mod invoice_match;
pub mod mrp_hydration;
pub mod mrp_service;
pub mod proposal_bus;
pub mod queue;
pub mod sales_hooks;
pub mod sap_repair;
pub mod service;
pub mod shortage;

pub use sales_hooks::CopilotSalesWorkbenchHooks;

pub use analyzers::{
    CallerExpediteQuoteInput, CallerSubstituteInput, InvoiceMatchAnalyzerInput,
    InvoiceMatchAnalyzerOutput, SapAuditAnalyzerInput, SapAuditAnalyzerOutput,
    ShortageAnalyzerInput, ShortageAnalyzerOutput, run_invoice_match_analyzer,
    run_sap_audit_analyzer, run_shortage_analyzer,
};
pub use mrp_hydration::{HydratedTenantMrp, hydrate_live_tenant_mrp};
pub use service::{
    BatchApproveExecuteOutput, BatchApproveOutput, BatchDecisionInput, CompactSceneInput,
    CompactSolidInput, ListProposalsFilter, ProposalListOutput, ProposalService,
    StageProposalInput, actor_sign_off, confine_tenant_cad_path, open_tenant_books_workspace,
    parse_proposal_status, parse_workspace_area, resolve_company_code, resolve_scene_from_input,
};

pub use invoice_match::{
    IncomingInvoicePayload, InvoiceMatchCopilotReport, InvoiceMatchRequest, parse_idoc_invoic02,
    parse_x12_810, run_invoice_match_copilot, run_invoice_match_copilot_x12_batch,
};
pub use proposal_bus::{
    BankCategorizationItemPayload, BankCategorizationSplitPayload, BankCategorizationsPayload,
    BatchInvoiceItemPayload, BatchInvoiceLinePayload, BatchInvoicesPayload, BlockReleasePayload,
    BomSubstitutePayload, BuildComponentPayload, BuildConversionCostsPayload, BuildPayload,
    CancelPoPayload, CreditReleasePayload, EVENT_ECO_PROPOSAL_RELEASED, EVENT_PROPOSAL_APPROVED,
    EVENT_PROPOSAL_CREATED, EVENT_PROPOSAL_EXECUTED, EVENT_PROPOSAL_EXECUTION_CLAIMED,
    EVENT_PROPOSAL_EXECUTION_FAILED, EVENT_PROPOSAL_REJECTED, EVENT_SAP_REPAIR_APPLIED,
    EcoBomChangePayload, EcoProposalPayload, InvoiceThreeWayBlockPayload, JournalLinePayload,
    JournalPayload, LandedCostEstimatePayload, PROPOSAL_AGGREGATE_TYPE, PricingApprovalPayload,
    ProposalBus, ProposalBusSummary, ProposalKind, ProposalPayload, PurchaseOrderLinePayload,
    PurchaseOrderPayload, QuoteLinePayload, QuotePayload, ReschedulePoPayload, RescheduleWoPayload,
    SapRepairPayload, StageProposalRequest, StockTransferPayload, VendorBillLinePayload,
    VendorBillPayload, VerificationContext, build_proposal_deep_link, execute_books_op_in_vault,
    execute_books_op_on_workspace, execute_bus_proposal_default, execute_bus_proposal_on_tenant,
    execute_proposal, parse_dimensions_value, verify_proposal,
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
    has_human_decision_role, is_agent_only_actor,
};
pub use sap_repair::{
    SapRepairCopilotReport, SapRepairVerification, ShadowMigrationReport, apply_approved_repairs,
    execute_and_apply_sap_repairs, run_sap_repair_copilot, run_sap_repair_from_anomalies,
};
pub use shortage::{
    CrossPlantStockOption, DeterministicShortageReport, DeterministicShortageRequest,
    ExpediteOption, RealPirBreak, RealVendorSourcing, ShortageCopilotReport,
    ShortageCopilotRequest, ShortageRecommendation, SubstituteCandidate, SubstituteEvaluation,
    SubstituteFitMeasurement, SubstituteFitSpec, SubstituteGeometryEvaluation, UnsourcedShortage,
    VerifiedCrossPlantExcess, analyze_shortages_deterministic, evaluate_substitute_geometry,
    measure_pair, run_shortage_copilot, stage_shortage_proposals,
};
