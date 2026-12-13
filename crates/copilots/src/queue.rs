//! Event-sourced Human Approval Queue with strict RBAC and idempotent execution.
//!
//! Autonomous ERP copilots (`Role::Agent`) can analyze live state, run simulations, and call
//! [`ApprovalQueue::propose`] to enqueue [`ApprovalProposal`] records in `PendingApproval` state.
//! Only authorized human actors holding one of the proposal's `required_human_roles` (or
//! `Role::Admin`) within the proposal's company/plant scope may approve, reject, or execute a
//! proposal. Every transition is persisted immutably to [`EventStore`] (`copilot.proposed`,
//! `copilot.approved`, `copilot.rejected`, `copilot.executed`) and deterministically replayable
//! via [`ApprovalQueue::replay`].

use std::collections::BTreeMap;
use std::sync::Mutex;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use bomcad_erp_core::{
    Actor, Authorizer, Checkpoint, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventId, EventStore, FiscalPeriod, JournalEntry, Money, PartId, PeriodStatus,
    Permission, PlantId, Role, StorageLocation, Unit, VendorId, accounts,
};
use bomcad_finance::{FinanceEngine, MatchedPurchase};
use bomcad_fit::CONTACT_RESIDUE_MM3;
use bomcad_ops::{OpsEngine, WorkOrderId};
use bomcad_procure::{
    MatchTolerance, PoLine, PurchaseOrder, ThreeWayMatchResult, VendorInvoice,
    match_and_post_vendor_invoice,
};
use bomcad_sap_bridge::RescueTransferLeg;

pub const AGGREGATE_TYPE: &str = "copilot_proposal";
pub const EVENT_PROPOSED: &str = "copilot.proposed";
pub const EVENT_APPROVED: &str = "copilot.approved";
pub const EVENT_REJECTED: &str = "copilot.rejected";
pub const EVENT_EXECUTION_CLAIMED: &str = "copilot.execution_claimed";
pub const EVENT_EXECUTION_FAILED: &str = "copilot.execution_failed";
pub const EVENT_EXECUTED: &str = "copilot.executed";

pub const EVENT_STO_CREATED: &str = "sto.created";
pub const EVENT_BOM_SUBSTITUTE_SWAPPED: &str = "bom.substitute_swapped";
pub const EVENT_AP_INVOICE_BLOCKED: &str = "ap.invoice_blocked";
pub const EVENT_SAP_UOM_STANDARDIZED: &str = "sap.master_data_uom_standardized";
pub const EVENT_SAP_BOM_CYCLE_BROKEN: &str = "sap.bom_cycle_broken";
pub const EVENT_SAP_IC_PRICE_ALIGNED: &str = "sap.intercompany_price_aligned";
pub const EVENT_SAP_COUNTERPARTY_CREATED: &str = "sap.counterparty_order_created";
pub const EVENT_SAP_B1_STOCKOUT_RESCUED: &str = "sap.b1_stockout_rescued";

/// Lifecycle status of an autonomous copilot proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    PendingApproval,
    Approved,
    Executed,
    Rejected,
}

/// Identifies which autonomous ERP copilot synthesized a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopilotKind {
    ShortageReschedule,
    InvoiceThreeWayMatch,
    SapDirtyDataRepair,
}

/// Operational urgency / severity of a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalSeverity {
    Info,
    Warning,
    High,
    Critical,
}

/// Target SAP system for dirty-data repair actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SapTargetSystem {
    S4Hana,
    BusinessOne,
}

/// Direction of intercompany transfer-price alignment between SAP Business One and S/4HANA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntercompanyAlignSide {
    AlignB1ToS4,
    AlignS4ToB1,
}

/// Reusable Purchase Order drafting specification embedded in copilot proposals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftPoSpec {
    pub po_id: String,
    pub vendor_id: VendorId,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    pub needed_by: NaiveDate,
    pub lead_days: u32,
    pub expedite: bool,
}

/// Detailed line-level discrepancy reported when an incoming supplier invoice is blocked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceLineDiscrepancy {
    pub invoice_line_no: u32,
    pub po_line_no: u32,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub received_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub po_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_unit_price: Decimal,
    pub price_variance: Money,
    pub issue: String,
}

/// Line specification for synthesizing a missing intercompany counterparty SAP order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterpartyOrderLineSpec {
    pub line_no: u32,
    pub canonical_part_id: PartId,
    pub target_item_code: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_value: Decimal,
    pub unit: String,
    pub warehouse_or_plant: String,
}

/// Structured, executable ERP action payload attached to an [`ApprovalProposal`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ProposalAction {
    DraftPo {
        po_id: String,
        vendor_id: VendorId,
        part_id: PartId,
        description: String,
        #[serde(with = "rust_decimal::serde::str")]
        quantity: Decimal,
        unit: Unit,
        #[serde(with = "rust_decimal::serde::str")]
        unit_price: Decimal,
        currency: Currency,
        functional_currency: Currency,
        #[serde(with = "rust_decimal::serde::str")]
        fx_rate_to_functional: Decimal,
        needed_by: NaiveDate,
        lead_days: u32,
        expedite: bool,
    },
    IntercompanySto {
        sto_id: String,
        from_company: CompanyCode,
        from_plant: PlantId,
        from_storage_location: StorageLocation,
        to_company: CompanyCode,
        to_plant: PlantId,
        to_storage_location: StorageLocation,
        part_id: PartId,
        #[serde(with = "rust_decimal::serde::str")]
        quantity: Decimal,
        unit: Unit,
        estimated_lead_days: u32,
        #[serde(with = "rust_decimal::serde::str")]
        transfer_cost_per_unit: Decimal,
        currency: Currency,
    },
    ApprovedSubstituteSwap {
        parent_part_id: PartId,
        original_part_id: PartId,
        substitute_part_id: PartId,
        plant: PlantId,
        #[serde(with = "rust_decimal::serde::str")]
        qty_per: Decimal,
        measured_min_gap_mm: f64,
        measured_interference_mm3: f64,
        #[serde(with = "rust_decimal::serde::str")]
        cost_delta: Decimal,
        delivery_recovery_days: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft_po: Option<Box<DraftPoSpec>>,
    },
    PostApInvoice {
        invoice_id: String,
        po_id: String,
        vendor_id: VendorId,
        format: String,
        total_invoice_amount: Money,
        total_gr_ir_amount: Money,
        total_ppv: Money,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fiscal_uuid: Option<String>,
        journal_entry_preview: Box<JournalEntry>,
        vendor_invoice: Box<VendorInvoice>,
    },
    BlockInvoiceException {
        invoice_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        po_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vendor_id: Option<VendorId>,
        format: String,
        schema_valid: bool,
        schema_errors: Vec<String>,
        match_block_reasons: Vec<String>,
        line_discrepancies: Vec<InvoiceLineDiscrepancy>,
        remediation_guidance: Vec<String>,
    },
    FixSapUom {
        target_system: SapTargetSystem,
        company: CompanyCode,
        table: String,
        record_key: String,
        part_id: String,
        field: String,
        invalid_uom: String,
        standardized_uom: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_part: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bom_id: Option<String>,
    },
    BreakSapBomCycle {
        target_system: SapTargetSystem,
        company: CompanyCode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plant: Option<PlantId>,
        cycle_path: Vec<String>,
        edge_parent: String,
        edge_child: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bom_id: Option<String>,
    },
    AlignIntercompanyPrice {
        b1_company: CompanyCode,
        b1_po_doc_num: String,
        s4_company: CompanyCode,
        s4_so_vbeln: String,
        part_id: String,
        b1_item_code: String,
        #[serde(with = "rust_decimal::serde::str")]
        current_b1_unit_price: Decimal,
        b1_currency: Currency,
        #[serde(with = "rust_decimal::serde::str")]
        target_unit_price: Decimal,
        s4_currency: Currency,
        align_side: IntercompanyAlignSide,
    },
    CreateCounterpartyOrder {
        source_system: SapTargetSystem,
        source_company: CompanyCode,
        source_doc_num: String,
        target_system: SapTargetSystem,
        target_company: CompanyCode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_plant: Option<PlantId>,
        counterparty_doc_num: String,
        partner_code: String,
        currency: Currency,
        doc_date: NaiveDate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_date: Option<NaiveDate>,
        lines: Vec<CounterpartyOrderLineSpec>,
    },
    RescueB1Stockout {
        b1_company: CompanyCode,
        b1_plant: PlantId,
        b1_doc_num: String,
        customer_code: String,
        canonical_part_id: PartId,
        b1_item_code: String,
        #[serde(with = "rust_decimal::serde::str")]
        shortfall_qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        rescued_qty: Decimal,
        unit: Unit,
        legs: Vec<RescueTransferLeg>,
    },
    /// Human-gated MRP OMDU action rescheduling an open Purchase Order (expedite / defer).
    ReschedulePo {
        po_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line_no: Option<u32>,
        new_expected_delivery: NaiveDate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous_expected_delivery: Option<NaiveDate>,
        reason: String,
    },
    /// Human-gated MRP OMDU action cancelling an unreceived Purchase Order.
    CancelPo {
        po_id: String,
        reason: String,
    },
    /// Human-gated MRP OMDU action rescheduling an open Work Order (expedite / defer).
    RescheduleWo {
        work_order_id: WorkOrderId,
        new_planned_start: NaiveDate,
        new_planned_due: NaiveDate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous_planned_due: Option<NaiveDate>,
        reason: String,
    },
}

/// Canonical approval queue record persisted via `copilot.*` domain events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalProposal {
    pub id: String,
    pub copilot_kind: CopilotKind,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub title: String,
    pub summary: String,
    pub severity: ProposalSeverity,
    pub required_human_roles: Vec<Role>,
    pub proposed_by_actor: String,
    pub proposed_at: DateTime<Utc>,
    pub status: ProposalStatus,
    pub evidence: serde_json::Value,
    pub action_payload: ProposalAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_result: Option<serde_json::Value>,
}

/// Request payload passed into [`ApprovalQueue::propose`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub copilot_kind: CopilotKind,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub title: String,
    pub summary: String,
    pub severity: ProposalSeverity,
    pub required_human_roles: Vec<Role>,
    pub evidence: serde_json::Value,
    pub action_payload: ProposalAction,
}

/// Aggregate queue status counts for executive & server API summaries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSummary {
    pub total: usize,
    pub pending_approval: usize,
    pub approved: usize,
    pub executed: usize,
    pub rejected: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CopilotDecidedPayload {
    proposal_id: String,
    decided_by: String,
    decided_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CopilotExecutedPayload {
    proposal_id: String,
    executed_by: String,
    executed_at: DateTime<Utc>,
    execution_result: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CopilotExecutionClaimedPayload {
    proposal_id: String,
    claimed_by: String,
    claimed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CopilotExecutionFailedPayload {
    proposal_id: String,
    failed_by: String,
    failed_at: DateTime<Utc>,
    error: String,
}

/// Event-sourced Human Approval Queue enforcing strict RBAC and idempotent execution.
#[derive(Debug, Clone)]
pub struct ApprovalQueue {
    writer_id: String,
    proposals: BTreeMap<String, ApprovalProposal>,
}

impl Default for ApprovalQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalQueue {
    pub fn new() -> Self {
        Self {
            writer_id: "bomcad-copilots".to_string(),
            proposals: BTreeMap::new(),
        }
    }

    pub fn with_writer_id(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
            proposals: BTreeMap::new(),
        }
    }

    pub fn writer_id(&self) -> &str {
        &self.writer_id
    }

    /// Deterministically replays every `copilot.*` event from `store` to rebuild the queue state.
    pub fn replay(store: &dyn EventStore) -> ErpResult<Self> {
        let mut queue = Self::new();
        let events = store.query(&EventFilter {
            aggregate_type: Some(AGGREGATE_TYPE.to_string()),
            ..Default::default()
        })?;

        for ev in events {
            match ev.event_type.as_str() {
                EVENT_PROPOSED => {
                    let prop: ApprovalProposal = serde_json::from_value(ev.payload)?;
                    // Never allow a duplicate `copilot.proposed` event to resurrect a rejected/executed
                    // proposal or overwrite its `required_human_roles`.
                    queue.proposals.entry(prop.id.clone()).or_insert(prop);
                }
                EVENT_APPROVED => {
                    let dec: CopilotDecidedPayload = serde_json::from_value(ev.payload)?;
                    if let Some(prop) = queue.proposals.get_mut(&dec.proposal_id)
                        && prop.status == ProposalStatus::PendingApproval
                    {
                        prop.status = ProposalStatus::Approved;
                        prop.decided_by = Some(dec.decided_by);
                        prop.decided_at = Some(dec.decided_at);
                        prop.decision_note = dec.decision_note;
                    }
                }
                EVENT_REJECTED => {
                    let dec: CopilotDecidedPayload = serde_json::from_value(ev.payload)?;
                    if let Some(prop) = queue.proposals.get_mut(&dec.proposal_id)
                        && prop.status == ProposalStatus::PendingApproval
                    {
                        prop.status = ProposalStatus::Rejected;
                        prop.decided_by = Some(dec.decided_by);
                        prop.decided_at = Some(dec.decided_at);
                        prop.decision_note = dec.decision_note;
                    }
                }
                EVENT_EXECUTED => {
                    let ex: CopilotExecutedPayload = serde_json::from_value(ev.payload)?;
                    if let Some(prop) = queue.proposals.get_mut(&ex.proposal_id)
                        && prop.status == ProposalStatus::Approved
                    {
                        prop.status = ProposalStatus::Executed;
                        prop.executed_by = Some(ex.executed_by);
                        prop.executed_at = Some(ex.executed_at);
                        prop.execution_result = Some(ex.execution_result);
                    }
                }
                _ => {}
            }
        }

        Ok(queue)
    }

    /// Enqueues a new copilot proposal in `PendingApproval` state and emits `copilot.proposed`.
    ///
    /// Permits `Role::Agent` and any human role holding `Permission::WriteDraft` within company/plant scope.
    pub fn propose(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        req: ProposalRequest,
    ) -> ErpResult<ApprovalProposal> {
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &req.company,
            req.plant.as_ref(),
        )?;
        verify_action_write_scopes(actor, &req.company, req.plant.as_ref(), &req.action_payload)?;
        validate_action_payload_bounds(&req.company, &req.action_payload)?;

        if req.title.trim().is_empty() {
            return Err(ErpError::Validation("proposal title cannot be empty".into()));
        }

        if req.required_human_roles.contains(&Role::Auditor) {
            return Err(ErpError::Validation(
                "required_human_roles cannot include read-only Role::Auditor".into(),
            ));
        }

        let human_roles: Vec<Role> = req
            .required_human_roles
            .into_iter()
            .filter(|r| *r != Role::Agent && r.permissions().contains(&Permission::WriteDraft))
            .collect();
        if human_roles.is_empty() {
            return Err(ErpError::Validation(
                "required_human_roles must include at least one non-Agent write-capable human role"
                    .into(),
            ));
        }

        let id = req
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("PROP-{}", Uuid::now_v7()));
        if self.proposals.contains_key(&id) {
            return Err(ErpError::Validation(format!(
                "duplicate proposal id '{id}'"
            )));
        }

        let proposal = ApprovalProposal {
            id: id.clone(),
            copilot_kind: req.copilot_kind,
            company: req.company.clone(),
            plant: req.plant.clone(),
            title: req.title,
            summary: req.summary,
            severity: req.severity,
            required_human_roles: human_roles,
            proposed_by_actor: actor.id.clone(),
            proposed_at: Utc::now(),
            status: ProposalStatus::PendingApproval,
            evidence: req.evidence,
            action_payload: req.action_payload,
            decided_by: None,
            decided_at: None,
            decision_note: None,
            executed_by: None,
            executed_at: None,
            execution_result: None,
        };

        let env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            AGGREGATE_TYPE,
            &proposal.id,
            EVENT_PROPOSED,
            serde_json::to_value(&proposal)?,
        );
        // Atomically verify no prior event exists for this proposal ID in the backing EventStore
        // so cross-instance duplicate IDs can never resurrect Rejected/Executed proposals.
        match store.append_expected(AGGREGATE_TYPE, &proposal.id, 0, &[env]) {
            Ok(_) => {}
            Err(ErpError::ConcurrencyConflict { .. }) => {
                return Err(ErpError::Validation(format!(
                    "duplicate proposal id '{id}'"
                )));
            }
            Err(e) => return Err(e),
        }
        self.proposals.insert(id, proposal.clone());
        Ok(proposal)
    }

    /// Approves a `PendingApproval` proposal after enforcing strict human RBAC + company/plant scope.
    ///
    /// Strictly rejects `Role::Agent`-only actors with `ErpError::Unauthorized`.
    pub fn approve(
        &mut self,
        store: &dyn EventStore,
        proposal_id: &str,
        actor: &Actor,
        decision_note: Option<String>,
    ) -> ErpResult<ApprovalProposal> {
        require_human_decision_role(actor, "copilot_approve")?;

        let proposal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| ErpError::NotFound(format!("proposal '{proposal_id}' not found")))?
            .clone();

        verify_human_authority(actor, &proposal, "copilot_approve")?;

        if proposal.status != ProposalStatus::PendingApproval {
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be approved from status {:?}",
                proposal.id, proposal.status
            )));
        }

        let persisted = store.query(&EventFilter {
            aggregate_type: Some(AGGREGATE_TYPE.to_string()),
            aggregate_id: Some(proposal.id.clone()),
            ..Default::default()
        })?;
        let persisted_status = derive_persisted_status(&persisted)?;
        if persisted_status != ProposalStatus::PendingApproval {
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be approved from status {:?}",
                proposal.id, persisted_status
            )));
        }

        let now = Utc::now();
        let payload = CopilotDecidedPayload {
            proposal_id: proposal.id.clone(),
            decided_by: actor.id.clone(),
            decided_at: now,
            decision_note: decision_note.clone(),
        };

        let env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            AGGREGATE_TYPE,
            &proposal.id,
            EVENT_APPROVED,
            serde_json::to_value(&payload)?,
        );
        store.append_expected(AGGREGATE_TYPE, &proposal.id, persisted.len() as u64, &[env])?;

        let updated = self
            .proposals
            .get_mut(proposal_id)
            .expect("proposal verified above");
        updated.status = ProposalStatus::Approved;
        updated.decided_by = Some(actor.id.clone());
        updated.decided_at = Some(now);
        updated.decision_note = decision_note;
        Ok(updated.clone())
    }

    /// Rejects a `PendingApproval` proposal with a reason after enforcing strict human RBAC + scope.
    ///
    /// Strictly rejects `Role::Agent`-only actors with `ErpError::Unauthorized`.
    pub fn reject(
        &mut self,
        store: &dyn EventStore,
        proposal_id: &str,
        actor: &Actor,
        reason: impl Into<String>,
    ) -> ErpResult<ApprovalProposal> {
        require_human_decision_role(actor, "copilot_reject")?;

        let proposal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| ErpError::NotFound(format!("proposal '{proposal_id}' not found")))?
            .clone();

        verify_human_authority(actor, &proposal, "copilot_reject")?;

        if proposal.status != ProposalStatus::PendingApproval {
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be rejected from status {:?}",
                proposal.id, proposal.status
            )));
        }

        let reason = reason.into();
        if reason.trim().is_empty() {
            return Err(ErpError::Validation(
                "rejection reason cannot be empty".into(),
            ));
        }

        let persisted = store.query(&EventFilter {
            aggregate_type: Some(AGGREGATE_TYPE.to_string()),
            aggregate_id: Some(proposal.id.clone()),
            ..Default::default()
        })?;
        let persisted_status = derive_persisted_status(&persisted)?;
        if persisted_status != ProposalStatus::PendingApproval {
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be rejected from status {:?}",
                proposal.id, persisted_status
            )));
        }

        let now = Utc::now();
        let payload = CopilotDecidedPayload {
            proposal_id: proposal.id.clone(),
            decided_by: actor.id.clone(),
            decided_at: now,
            decision_note: Some(reason.clone()),
        };

        let env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            AGGREGATE_TYPE,
            &proposal.id,
            EVENT_REJECTED,
            serde_json::to_value(&payload)?,
        );
        store.append_expected(AGGREGATE_TYPE, &proposal.id, persisted.len() as u64, &[env])?;

        let updated = self
            .proposals
            .get_mut(proposal_id)
            .expect("proposal verified above");
        updated.status = ProposalStatus::Rejected;
        updated.decided_by = Some(actor.id.clone());
        updated.decided_at = Some(now);
        updated.decision_note = Some(reason);
        Ok(updated.clone())
    }

    /// Executes an `Approved` proposal idempotently using the built-in ERP action executor.
    ///
    /// Strictly forbids `Role::Agent`-only actors (`ErpError::Unauthorized`) and strictly prevents
    /// double-execution (`ErpError::Validation("proposal already executed")`) both in memory and
    /// against persisted `copilot.executed` / `copilot.execution_claimed` events in `store`.
    pub fn execute(
        &mut self,
        store: &dyn EventStore,
        proposal_id: &str,
        actor: &Actor,
    ) -> ErpResult<ApprovalProposal> {
        let writer = self.writer_id.clone();
        self.execute_with(store, proposal_id, actor, |proposal| {
            execute_default_action(proposal, actor, store, &writer)
        })
    }

    /// Executes an `Approved` proposal idempotently using a caller-provided execution handler.
    pub fn execute_with<F>(
        &mut self,
        store: &dyn EventStore,
        proposal_id: &str,
        actor: &Actor,
        executor: F,
    ) -> ErpResult<ApprovalProposal>
    where
        F: FnOnce(&ApprovalProposal) -> ErpResult<serde_json::Value>,
    {
        require_human_decision_role(actor, "copilot_execute")?;

        let proposal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| ErpError::NotFound(format!("proposal '{proposal_id}' not found")))?
            .clone();

        verify_human_authority(actor, &proposal, "copilot_execute")?;

        if proposal.status == ProposalStatus::Executed {
            return Err(ErpError::Validation("proposal already executed".into()));
        }
        if proposal.status != ProposalStatus::Approved {
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be executed from status {:?}; human approval is required first",
                proposal.id, proposal.status
            )));
        }

        // Atomically claim execution via optimistic concurrency BEFORE running side effects
        // so concurrent threads/requests cannot race past replay validation (TOCTOU guard).
        let persisted = store.query(&EventFilter {
            aggregate_type: Some(AGGREGATE_TYPE.to_string()),
            aggregate_id: Some(proposal.id.clone()),
            ..Default::default()
        })?;
        let (persisted_status, exec_in_flight) = inspect_persisted_execution_state(&persisted)?;
        if persisted_status == ProposalStatus::Executed || exec_in_flight {
            return Err(ErpError::Validation("proposal already executed".into()));
        }
        if persisted_status != ProposalStatus::Approved {
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be executed from status {:?}; human approval is required first",
                proposal.id, persisted_status
            )));
        }

        let expected_ver = persisted.len() as u64;
        let claim_payload = CopilotExecutionClaimedPayload {
            proposal_id: proposal.id.clone(),
            claimed_by: actor.id.clone(),
            claimed_at: Utc::now(),
        };
        let claim_env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            AGGREGATE_TYPE,
            &proposal.id,
            EVENT_EXECUTION_CLAIMED,
            serde_json::to_value(&claim_payload)?,
        );
        match store.append_expected(AGGREGATE_TYPE, &proposal.id, expected_ver, &[claim_env]) {
            Ok(_) => {}
            Err(ErpError::ConcurrencyConflict { .. }) => {
                return Err(ErpError::Validation("proposal already executed".into()));
            }
            Err(e) => return Err(e),
        }

        let exec_outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            executor(&proposal)
        }));
        let execution_result = match exec_outcome {
            Ok(Ok(res)) => res,
            Ok(Err(err)) => {
                record_execution_failed(store, &proposal, actor, &self.writer_id, &err.to_string());
                return Err(err);
            }
            Err(panic_payload) => {
                let panic_msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                    (*s).to_string()
                } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "unknown panic".to_string()
                };
                let msg = format!("proposal executor panicked: {panic_msg}");
                record_execution_failed(store, &proposal, actor, &self.writer_id, &msg);
                return Err(ErpError::Storage(msg));
            }
        };

        let now = Utc::now();
        let payload = CopilotExecutedPayload {
            proposal_id: proposal.id.clone(),
            executed_by: actor.id.clone(),
            executed_at: now,
            execution_result: execution_result.clone(),
        };

        let env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            &self.writer_id,
            AGGREGATE_TYPE,
            &proposal.id,
            EVENT_EXECUTED,
            serde_json::to_value(&payload)?,
        );
        store.append_expected(AGGREGATE_TYPE, &proposal.id, expected_ver + 1, &[env])?;

        let updated = self
            .proposals
            .get_mut(proposal_id)
            .expect("proposal verified above");
        updated.status = ProposalStatus::Executed;
        updated.executed_by = Some(actor.id.clone());
        updated.executed_at = Some(now);
        updated.execution_result = Some(execution_result);
        Ok(updated.clone())
    }

    pub fn get(&self, proposal_id: &str) -> Option<&ApprovalProposal> {
        self.proposals.get(proposal_id)
    }

    pub fn list(&self) -> Vec<ApprovalProposal> {
        let mut items: Vec<ApprovalProposal> = self.proposals.values().cloned().collect();
        items.sort_by(|a, b| a.proposed_at.cmp(&b.proposed_at).then(a.id.cmp(&b.id)));
        items
    }

    pub fn list_by_status(&self, status: ProposalStatus) -> Vec<ApprovalProposal> {
        self.list()
            .into_iter()
            .filter(|p| p.status == status)
            .collect()
    }

    pub fn list_by_copilot(&self, kind: CopilotKind) -> Vec<ApprovalProposal> {
        self.list()
            .into_iter()
            .filter(|p| p.copilot_kind == kind)
            .collect()
    }

    pub fn list_for_company(&self, company: &CompanyCode) -> Vec<ApprovalProposal> {
        self.list()
            .into_iter()
            .filter(|p| &p.company == company)
            .collect()
    }

    pub fn summary(&self) -> QueueSummary {
        let mut s = QueueSummary {
            total: self.proposals.len(),
            ..QueueSummary::default()
        };
        for p in self.proposals.values() {
            match p.status {
                ProposalStatus::PendingApproval => s.pending_approval += 1,
                ProposalStatus::Approved => s.approved += 1,
                ProposalStatus::Executed => s.executed += 1,
                ProposalStatus::Rejected => s.rejected += 1,
            }
        }
        s
    }

    /// Computes queue status counts strictly scoped to proposals accessible to `actor`.
    pub fn summary_for_actor(&self, actor: &Actor) -> QueueSummary {
        let mut s = QueueSummary::default();
        for p in self.proposals.values() {
            if !p.is_accessible_to(actor) {
                continue;
            }
            s.total += 1;
            match p.status {
                ProposalStatus::PendingApproval => s.pending_approval += 1,
                ProposalStatus::Approved => s.approved += 1,
                ProposalStatus::Executed => s.executed += 1,
                ProposalStatus::Rejected => s.rejected += 1,
            }
        }
        s
    }
}

/// Returns `true` when `actor` holds no human roles (empty roles or only `Role::Agent`).
pub fn is_agent_only_actor(actor: &Actor) -> bool {
    actor.roles.is_empty() || actor.roles.iter().all(|r| *r == Role::Agent)
}

/// Returns `true` when `actor` holds at least one non-`Agent` human role carrying
/// `Permission::WriteDraft` (rejecting empty-role, `Role::Agent`-only, and read-only `Role::Auditor`).
pub fn has_human_decision_role(actor: &Actor) -> bool {
    actor
        .roles
        .iter()
        .any(|role| *role != Role::Agent && role.permissions().contains(&Permission::WriteDraft))
}

fn require_human_decision_role(actor: &Actor, action_label: &str) -> ErpResult<()> {
    if is_agent_only_actor(actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!("{action_label} (Role::Agent forbidden; human approval required)"),
            company: "*".to_string(),
        });
    }
    if !has_human_decision_role(actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!(
                "{action_label} (read-only role such as Role::Auditor cannot approve, reject, or execute proposals)"
            ),
            company: "*".to_string(),
        });
    }
    Ok(())
}

fn derive_persisted_status(events: &[EventEnvelope]) -> ErpResult<ProposalStatus> {
    let (status, _) = inspect_persisted_execution_state(events)?;
    Ok(status)
}

fn inspect_persisted_execution_state(
    events: &[EventEnvelope],
) -> ErpResult<(ProposalStatus, bool)> {
    let mut status: Option<ProposalStatus> = None;
    let mut in_flight = false;
    for ev in events {
        match ev.event_type.as_str() {
            EVENT_PROPOSED => {
                if status.is_none() {
                    status = Some(ProposalStatus::PendingApproval);
                }
            }
            EVENT_APPROVED => {
                if status == Some(ProposalStatus::PendingApproval) {
                    status = Some(ProposalStatus::Approved);
                }
            }
            EVENT_REJECTED => {
                if status == Some(ProposalStatus::PendingApproval) {
                    status = Some(ProposalStatus::Rejected);
                }
            }
            EVENT_EXECUTION_CLAIMED => {
                in_flight = true;
            }
            EVENT_EXECUTION_FAILED => {
                in_flight = false;
            }
            EVENT_EXECUTED if status == Some(ProposalStatus::Approved) => {
                status = Some(ProposalStatus::Executed);
                in_flight = false;
            }
            _ => {}
        }
    }
    let st = status.ok_or_else(|| {
        ErpError::NotFound("proposal aggregate has no persisted copilot.proposed event".into())
    })?;
    Ok((st, in_flight))
}

/// Returns `true` iff `actor` is authorized on `(company, plant)` AND on EVERY company/plant
/// referenced inside `action`.
pub fn action_payload_accessible_to_actor(
    actor: &Actor,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    action: &ProposalAction,
) -> bool {
    if !actor.can_access_scope(company, plant) {
        return false;
    }
    match action {
        ProposalAction::DraftPo { .. }
        | ProposalAction::BlockInvoiceException { .. }
        | ProposalAction::ReschedulePo { .. }
        | ProposalAction::CancelPo { .. }
        | ProposalAction::RescheduleWo { .. } => true,
        ProposalAction::IntercompanySto {
            from_company,
            from_plant,
            to_company,
            to_plant,
            ..
        } => {
            actor.can_access_scope(from_company, Some(from_plant))
                && actor.can_access_scope(to_company, Some(to_plant))
        }
        ProposalAction::ApprovedSubstituteSwap { plant: swap_plant, .. } => {
            actor.can_access_scope(company, Some(swap_plant))
        }
        ProposalAction::PostApInvoice {
            vendor_invoice,
            journal_entry_preview,
            ..
        } => {
            actor.can_access_scope(&vendor_invoice.company, plant)
                && actor.can_access_scope(&journal_entry_preview.company, plant)
        }
        ProposalAction::FixSapUom {
            company: target_company,
            ..
        } => actor.can_access_scope(target_company, plant),
        ProposalAction::BreakSapBomCycle {
            company: target_company,
            plant: target_plant,
            ..
        } => actor.can_access_scope(target_company, target_plant.as_ref().or(plant)),
        ProposalAction::AlignIntercompanyPrice {
            b1_company,
            s4_company,
            ..
        } => {
            actor.can_access_scope(b1_company, plant)
                && actor.can_access_scope(s4_company, None)
        }
        ProposalAction::CreateCounterpartyOrder {
            source_company,
            target_company,
            target_plant,
            ..
        } => {
            actor.can_access_scope(source_company, None)
                && actor.can_access_scope(target_company, target_plant.as_ref().or(plant))
        }
        ProposalAction::RescueB1Stockout {
            b1_company,
            b1_plant,
            legs,
            ..
        } => {
            actor.can_access_scope(b1_company, Some(b1_plant))
                && legs.iter().all(|leg| {
                    actor.can_access_scope(&leg.from_company, Some(&leg.from_plant))
                        && actor.can_access_scope(&leg.to_company, Some(&leg.to_plant))
                })
        }
    }
}

impl ApprovalProposal {
    /// Returns `true` iff `actor` holds company/plant scope over the proposal header AND every
    /// company/plant embedded inside `self.action_payload`.
    pub fn is_accessible_to(&self, actor: &Actor) -> bool {
        action_payload_accessible_to_actor(
            actor,
            &self.company,
            self.plant.as_ref(),
            &self.action_payload,
        )
    }
}

/// Validates that `actor` holds `Permission::WriteDraft` across every company/plant referenced
/// inside `action_payload` before enqueuing a proposal.
fn verify_action_write_scopes(
    actor: &Actor,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    action: &ProposalAction,
) -> ErpResult<()> {
    match action {
        ProposalAction::DraftPo { .. }
        | ProposalAction::BlockInvoiceException { .. }
        | ProposalAction::ReschedulePo { .. }
        | ProposalAction::CancelPo { .. }
        | ProposalAction::RescheduleWo { .. } => {
            Authorizer::check(actor, Permission::WriteDraft, company, plant)?;
        }
        ProposalAction::IntercompanySto {
            from_company,
            from_plant,
            to_company,
            to_plant,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, from_company, Some(from_plant))?;
            Authorizer::check(actor, Permission::WriteDraft, to_company, Some(to_plant))?;
        }
        ProposalAction::ApprovedSubstituteSwap { plant: swap_plant, .. } => {
            Authorizer::check(actor, Permission::WriteDraft, company, Some(swap_plant))?;
        }
        ProposalAction::PostApInvoice {
            vendor_invoice,
            journal_entry_preview,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, company, plant)?;
            Authorizer::check(actor, Permission::WriteDraft, &vendor_invoice.company, plant)?;
            Authorizer::check(
                actor,
                Permission::WriteDraft,
                &journal_entry_preview.company,
                plant,
            )?;
        }
        ProposalAction::FixSapUom {
            company: target_company,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, target_company, plant)?;
        }
        ProposalAction::BreakSapBomCycle {
            company: target_company,
            plant: target_plant,
            ..
        } => {
            Authorizer::check(
                actor,
                Permission::WriteDraft,
                target_company,
                target_plant.as_ref().or(plant),
            )?;
        }
        ProposalAction::AlignIntercompanyPrice {
            b1_company,
            s4_company,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, b1_company, plant)?;
            Authorizer::check(actor, Permission::WriteDraft, s4_company, None)?;
        }
        ProposalAction::CreateCounterpartyOrder {
            source_company,
            target_company,
            target_plant,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, source_company, None)?;
            Authorizer::check(
                actor,
                Permission::WriteDraft,
                target_company,
                target_plant.as_ref().or(plant),
            )?;
        }
        ProposalAction::RescueB1Stockout {
            b1_company,
            b1_plant,
            legs,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, b1_company, Some(b1_plant))?;
            for leg in legs {
                Authorizer::check(
                    actor,
                    Permission::WriteDraft,
                    &leg.from_company,
                    Some(&leg.from_plant),
                )?;
                Authorizer::check(
                    actor,
                    Permission::WriteDraft,
                    &leg.to_company,
                    Some(&leg.to_plant),
                )?;
            }
        }
    }
    Ok(())
}

/// Validates numeric bounds and checked arithmetic invariants on a [`ProposalAction`] before
/// enqueuing or executing so decimal overflow can never panic after execution claim, and ensures
/// human-reviewed summary/preview fields reconcile strictly with embedded execution payloads.
fn validate_action_payload_bounds(
    proposal_company: &CompanyCode,
    action: &ProposalAction,
) -> ErpResult<()> {
    match action {
        ProposalAction::DraftPo {
            quantity,
            unit_price,
            fx_rate_to_functional,
            ..
        } => {
            if *quantity <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "DraftPo quantity must be positive, got {quantity}"
                )));
            }
            if *unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "DraftPo unit_price cannot be negative, got {unit_price}"
                )));
            }
            if *fx_rate_to_functional <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "DraftPo fx_rate_to_functional must be positive, got {fx_rate_to_functional}"
                )));
            }
            let ext = quantity.checked_mul(*unit_price).ok_or_else(|| {
                ErpError::Validation("DraftPo quantity * unit_price decimal overflow".into())
            })?;
            ext.checked_mul(*fx_rate_to_functional).ok_or_else(|| {
                ErpError::Validation("DraftPo functional extended amount decimal overflow".into())
            })?;
        }
        ProposalAction::IntercompanySto {
            quantity,
            transfer_cost_per_unit,
            ..
        } => {
            if *quantity <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "IntercompanySto quantity must be positive, got {quantity}"
                )));
            }
            if *transfer_cost_per_unit < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "IntercompanySto transfer_cost_per_unit cannot be negative, got {transfer_cost_per_unit}"
                )));
            }
            quantity
                .checked_mul(*transfer_cost_per_unit)
                .ok_or_else(|| {
                    ErpError::Validation(
                        "IntercompanySto quantity * transfer_cost_per_unit decimal overflow".into(),
                    )
                })?;
        }
        ProposalAction::ApprovedSubstituteSwap {
            qty_per,
            measured_min_gap_mm,
            measured_interference_mm3,
            draft_po,
            ..
        } => {
            if *qty_per <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "ApprovedSubstituteSwap qty_per must be positive, got {qty_per}"
                )));
            }
            if !measured_interference_mm3.is_finite()
                || *measured_interference_mm3 < 0.0
                || *measured_interference_mm3 > CONTACT_RESIDUE_MM3
            {
                return Err(ErpError::Validation(format!(
                    "ApprovedSubstituteSwap measured_interference_mm3 must be finite and in 0.0..={CONTACT_RESIDUE_MM3}, got {measured_interference_mm3}"
                )));
            }
            if !measured_min_gap_mm.is_finite() || *measured_min_gap_mm < 0.0 {
                return Err(ErpError::Validation(format!(
                    "ApprovedSubstituteSwap measured_min_gap_mm must be finite and >= 0.0, got {measured_min_gap_mm}"
                )));
            }
            if let Some(spec) = draft_po {
                if spec.quantity <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "ApprovedSubstituteSwap draft_po quantity must be positive, got {}",
                        spec.quantity
                    )));
                }
                if spec.unit_price < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "ApprovedSubstituteSwap draft_po unit_price cannot be negative, got {}",
                        spec.unit_price
                    )));
                }
                if spec.fx_rate_to_functional <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "ApprovedSubstituteSwap draft_po fx_rate_to_functional must be positive, got {}",
                        spec.fx_rate_to_functional
                    )));
                }
                let ext = spec.quantity.checked_mul(spec.unit_price).ok_or_else(|| {
                    ErpError::Validation(
                        "ApprovedSubstituteSwap draft_po quantity * unit_price overflow".into(),
                    )
                })?;
                ext.checked_mul(spec.fx_rate_to_functional).ok_or_else(|| {
                    ErpError::Validation(
                        "ApprovedSubstituteSwap draft_po functional total overflow".into(),
                    )
                })?;
            }
        }
        ProposalAction::CreateCounterpartyOrder { lines, .. } => {
            for line in lines {
                line.quantity.checked_mul(line.unit_price).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "CreateCounterpartyOrder line {} quantity * unit_price overflow",
                        line.line_no
                    ))
                })?;
            }
        }
        ProposalAction::PostApInvoice {
            invoice_id,
            po_id,
            vendor_id,
            total_invoice_amount,
            total_gr_ir_amount,
            total_ppv,
            journal_entry_preview,
            vendor_invoice,
            ..
        } => {
            if vendor_invoice.company != *proposal_company {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice embedded vendor_invoice company '{}' does not match proposal company '{}'",
                    vendor_invoice.company, proposal_company
                )));
            }
            if journal_entry_preview.company != *proposal_company {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice journal_entry_preview company '{}' does not match proposal company '{}'",
                    journal_entry_preview.company, proposal_company
                )));
            }
            if vendor_invoice.invoice_id != *invoice_id {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice embedded vendor_invoice.invoice_id '{}' does not match proposal invoice_id '{}'",
                    vendor_invoice.invoice_id, invoice_id
                )));
            }
            if vendor_invoice.po_id != *po_id {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice embedded vendor_invoice.po_id '{}' does not match proposal po_id '{}'",
                    vendor_invoice.po_id, po_id
                )));
            }
            if vendor_invoice.vendor_id != *vendor_id {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice embedded vendor_invoice.vendor_id '{}' does not match proposal vendor_id '{}'",
                    vendor_invoice.vendor_id, vendor_id
                )));
            }
            if vendor_invoice.currency != total_invoice_amount.currency
                || total_gr_ir_amount.currency != total_invoice_amount.currency
                || total_ppv.currency != total_invoice_amount.currency
            {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice currency mismatch between vendor_invoice ({}), total_invoice_amount ({}), total_gr_ir_amount ({}), and total_ppv ({})",
                    vendor_invoice.currency,
                    total_invoice_amount.currency,
                    total_gr_ir_amount.currency,
                    total_ppv.currency
                )));
            }
            if vendor_invoice.fx_rate_to_functional <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice fx_rate_to_functional must be positive, got {}",
                    vendor_invoice.fx_rate_to_functional
                )));
            }
            if vendor_invoice.lines.is_empty() {
                return Err(ErpError::Validation(
                    "PostApInvoice vendor_invoice must contain at least one line".into(),
                ));
            }
            journal_entry_preview.validate_balanced()?;

            let mut computed_inv_total = Money::zero(vendor_invoice.currency);
            for line in &vendor_invoice.lines {
                if line.invoiced_qty <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "PostApInvoice line {} invoiced_qty must be positive, got {}",
                        line.line_no, line.invoiced_qty
                    )));
                }
                if line.invoiced_unit_price < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "PostApInvoice line {} invoiced_unit_price cannot be negative, got {}",
                        line.line_no, line.invoiced_unit_price
                    )));
                }
                let raw_amt = line
                    .invoiced_qty
                    .checked_mul(line.invoiced_unit_price)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "PostApInvoice line {} invoiced_qty * invoiced_unit_price overflow",
                            line.line_no
                        ))
                    })?;
                let computed_line = Money::new(raw_amt, vendor_invoice.currency).rounded();
                if let Some(explicit) = line.invoiced_amount {
                    let exp = Money::new(explicit, vendor_invoice.currency).rounded();
                    if exp != computed_line {
                        return Err(ErpError::Validation(format!(
                            "PostApInvoice line {} explicit invoiced_amount ({}) does not match qty * unit_price ({})",
                            line.line_no, exp, computed_line
                        )));
                    }
                }
                computed_inv_total = computed_inv_total.checked_add(computed_line)?;
            }
            computed_inv_total = computed_inv_total.rounded();
            let declared_inv = total_invoice_amount.rounded();
            if computed_inv_total != declared_inv {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice embedded vendor_invoice line total ({}) does not match declared total_invoice_amount ({})",
                    computed_inv_total, declared_inv
                )));
            }
            let declared_gr_ir = total_gr_ir_amount.rounded();
            let declared_ppv = total_ppv.rounded();
            let gr_ir_plus_ppv = declared_gr_ir.checked_add(declared_ppv)?.rounded();
            if gr_ir_plus_ppv != declared_inv {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice declared total_gr_ir_amount ({}) + total_ppv ({}) = {} does not match total_invoice_amount ({})",
                    declared_gr_ir, declared_ppv, gr_ir_plus_ppv, declared_inv
                )));
            }

            let mut preview_ap_credit = Decimal::ZERO;
            let mut preview_gr_ir_debit = Decimal::ZERO;
            let mut preview_ppv_net = Decimal::ZERO;
            for line in &journal_entry_preview.lines {
                if line.currency != vendor_invoice.currency {
                    return Err(ErpError::Validation(format!(
                        "PostApInvoice journal_entry_preview line currency ({}) does not match invoice currency ({})",
                        line.currency, vendor_invoice.currency
                    )));
                }
                match line.account.as_str() {
                    accounts::ACCOUNTS_PAYABLE => {
                        preview_ap_credit = preview_ap_credit
                            .checked_add(line.credit)
                            .and_then(|v| v.checked_sub(line.debit))
                            .ok_or_else(|| {
                                ErpError::Validation("PostApInvoice preview AP total overflow".into())
                            })?;
                    }
                    accounts::GR_IR_CLEARING => {
                        preview_gr_ir_debit = preview_gr_ir_debit
                            .checked_add(line.debit)
                            .and_then(|v| v.checked_sub(line.credit))
                            .ok_or_else(|| {
                                ErpError::Validation(
                                    "PostApInvoice preview GR/IR total overflow".into(),
                                )
                            })?;
                    }
                    accounts::PURCHASE_PRICE_VARIANCE => {
                        preview_ppv_net = preview_ppv_net
                            .checked_add(line.debit)
                            .and_then(|v| v.checked_sub(line.credit))
                            .ok_or_else(|| {
                                ErpError::Validation("PostApInvoice preview PPV total overflow".into())
                            })?;
                    }
                    _ => {}
                }
            }
            if Money::new(preview_ap_credit, vendor_invoice.currency).rounded() != declared_inv {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice journal_entry_preview AP credit ({preview_ap_credit}) does not match declared total_invoice_amount ({})",
                    declared_inv.amount
                )));
            }
            if Money::new(preview_gr_ir_debit, vendor_invoice.currency).rounded() != declared_gr_ir {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice journal_entry_preview GR/IR debit ({preview_gr_ir_debit}) does not match declared total_gr_ir_amount ({})",
                    declared_gr_ir.amount
                )));
            }
            if Money::new(preview_ppv_net, vendor_invoice.currency).rounded() != declared_ppv {
                return Err(ErpError::Validation(format!(
                    "PostApInvoice journal_entry_preview PPV ({preview_ppv_net}) does not match declared total_ppv ({})",
                    declared_ppv.amount
                )));
            }
        }
        ProposalAction::RescueB1Stockout { legs, .. } => {
            for leg in legs {
                if leg.transfer_qty <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "RescueB1Stockout leg transfer_qty must be positive, got {}",
                        leg.transfer_qty
                    )));
                }
            }
        }
        ProposalAction::ReschedulePo { po_id, reason, .. } => {
            if po_id.trim().is_empty() {
                return Err(ErpError::Validation("ReschedulePo po_id must not be empty".into()));
            }
            if reason.trim().is_empty() {
                return Err(ErpError::Validation("ReschedulePo reason must not be empty".into()));
            }
        }
        ProposalAction::CancelPo { po_id, reason } => {
            if po_id.trim().is_empty() {
                return Err(ErpError::Validation("CancelPo po_id must not be empty".into()));
            }
            if reason.trim().is_empty() {
                return Err(ErpError::Validation("CancelPo reason must not be empty".into()));
            }
        }
        ProposalAction::RescheduleWo {
            work_order_id,
            new_planned_start,
            new_planned_due,
            reason,
            ..
        } => {
            if work_order_id.as_str().trim().is_empty() {
                return Err(ErpError::Validation(
                    "RescheduleWo work_order_id must not be empty".into(),
                ));
            }
            if new_planned_due < new_planned_start {
                return Err(ErpError::Validation(format!(
                    "RescheduleWo new_planned_due ({new_planned_due}) precedes new_planned_start ({new_planned_start})"
                )));
            }
            if reason.trim().is_empty() {
                return Err(ErpError::Validation("RescheduleWo reason must not be empty".into()));
            }
        }
        _ => {}
    }
    Ok(())
}

fn record_execution_failed(
    store: &dyn EventStore,
    proposal: &ApprovalProposal,
    actor: &Actor,
    writer_id: &str,
    error: &str,
) {
    let fail_payload = CopilotExecutionFailedPayload {
        proposal_id: proposal.id.clone(),
        failed_by: actor.id.clone(),
        failed_at: Utc::now(),
        error: error.to_string(),
    };
    if let Ok(val) = serde_json::to_value(&fail_payload) {
        let fail_env = EventEnvelope::new(
            proposal.company.clone(),
            proposal.plant.clone(),
            &actor.id,
            writer_id,
            AGGREGATE_TYPE,
            &proposal.id,
            EVENT_EXECUTION_FAILED,
            val,
        );
        let _ = store.append(&[fail_env]);
    }
}

/// Strictly enforces action-specific domain permissions and company/plant scopes across ALL
/// [`ProposalAction`] variants (least privilege + Segregation of Duties).
fn verify_action_permissions(actor: &Actor, proposal: &ApprovalProposal) -> ErpResult<()> {
    match &proposal.action_payload {
        ProposalAction::DraftPo { .. } => {
            Authorizer::check(
                actor,
                Permission::WriteDraft,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
        }
        ProposalAction::IntercompanySto {
            from_company,
            from_plant,
            to_company,
            to_plant,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, from_company, Some(from_plant))?;
            Authorizer::check(actor, Permission::WriteDraft, to_company, Some(to_plant))?;
        }
        ProposalAction::ApprovedSubstituteSwap { plant, .. } => {
            Authorizer::check(actor, Permission::ApproveEco, &proposal.company, Some(plant))?;
        }
        ProposalAction::PostApInvoice {
            vendor_invoice,
            journal_entry_preview,
            ..
        } => {
            Authorizer::check(
                actor,
                Permission::PostInvoice,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            Authorizer::check(
                actor,
                Permission::PostJournal,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            Authorizer::check(
                actor,
                Permission::PostInvoice,
                &vendor_invoice.company,
                proposal.plant.as_ref(),
            )?;
            Authorizer::check(
                actor,
                Permission::PostJournal,
                &journal_entry_preview.company,
                proposal.plant.as_ref(),
            )?;
        }
        ProposalAction::BlockInvoiceException { .. } => {
            Authorizer::check(
                actor,
                Permission::WriteDraft,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
        }
        ProposalAction::FixSapUom { company, .. } => {
            Authorizer::check(
                actor,
                Permission::ManageMasterData,
                company,
                proposal.plant.as_ref(),
            )?;
        }
        ProposalAction::BreakSapBomCycle { company, plant, .. } => {
            Authorizer::check(
                actor,
                Permission::ApproveEco,
                company,
                plant.as_ref().or(proposal.plant.as_ref()),
            )?;
        }
        ProposalAction::AlignIntercompanyPrice {
            b1_company,
            s4_company,
            ..
        } => {
            Authorizer::check(
                actor,
                Permission::ManageMasterData,
                b1_company,
                proposal.plant.as_ref(),
            )?;
            Authorizer::check(actor, Permission::ManageMasterData, s4_company, None)?;
        }
        ProposalAction::CreateCounterpartyOrder {
            source_company,
            target_company,
            target_plant,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, source_company, None)?;
            Authorizer::check(
                actor,
                Permission::WriteDraft,
                target_company,
                target_plant.as_ref().or(proposal.plant.as_ref()),
            )?;
        }
        ProposalAction::RescueB1Stockout {
            b1_company,
            b1_plant,
            legs,
            ..
        } => {
            Authorizer::check(actor, Permission::WriteDraft, b1_company, Some(b1_plant))?;
            for leg in legs {
                Authorizer::check(
                    actor,
                    Permission::WriteDraft,
                    &leg.from_company,
                    Some(&leg.from_plant),
                )?;
                Authorizer::check(
                    actor,
                    Permission::WriteDraft,
                    &leg.to_company,
                    Some(&leg.to_plant),
                )?;
            }
        }
        ProposalAction::ReschedulePo { .. } => {
            Authorizer::check(
                actor,
                Permission::WriteDraft,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
        }
        ProposalAction::CancelPo { .. } => {
            Authorizer::check(
                actor,
                Permission::ApprovePo,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
        }
        ProposalAction::RescheduleWo { .. } => {
            Authorizer::check(
                actor,
                Permission::ReleaseProduction,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
        }
    }
    Ok(())
}

/// Strictly enforces that `actor` holds at least one non-Agent write-capable human role (denying
/// `Role::Agent`-only and read-only `Role::Auditor`), holds company/plant scope, holds at least
/// one of `proposal.required_human_roles` (or `Role::Admin`), and holds all mandatory
/// action-specific domain permissions and cross-entity scopes.
fn verify_human_authority(
    actor: &Actor,
    proposal: &ApprovalProposal,
    action_label: &str,
) -> ErpResult<()> {
    if is_agent_only_actor(actor) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!("{action_label} (Role::Agent forbidden; human approval required)"),
            company: proposal.company.to_string(),
        });
    }

    let has_human_write_role = actor
        .roles
        .iter()
        .any(|role| *role != Role::Agent && role.permissions().contains(&Permission::WriteDraft));
    if !has_human_write_role {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!(
                "{action_label} (read-only role such as Role::Auditor cannot approve or execute proposals)"
            ),
            company: proposal.company.to_string(),
        });
    }

    if !actor.can_access_scope(&proposal.company, proposal.plant.as_ref()) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!("{action_label} (out of company/plant scope)"),
            company: proposal.company.to_string(),
        });
    }

    let has_required_role = actor.roles.iter().any(|role| {
        *role != Role::Agent
            && role.permissions().contains(&Permission::WriteDraft)
            && (*role == Role::Admin || proposal.required_human_roles.contains(role))
    });
    if !has_required_role {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!(
                "{action_label} (requires one of {:?} or Admin)",
                proposal.required_human_roles
            ),
            company: proposal.company.to_string(),
        });
    }

    verify_action_permissions(actor, proposal)?;
    Ok(())
}

fn execute_default_action(
    proposal: &ApprovalProposal,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<serde_json::Value> {
    verify_action_permissions(actor, proposal)?;
    validate_action_payload_bounds(&proposal.company, &proposal.action_payload)?;

    match &proposal.action_payload {
        ProposalAction::DraftPo {
            po_id,
            vendor_id,
            part_id,
            description,
            quantity,
            unit,
            unit_price,
            currency,
            functional_currency,
            fx_rate_to_functional,
            needed_by,
            lead_days,
            expedite,
        } => {
            let total_amt = quantity.checked_mul(*unit_price).ok_or_else(|| {
                ErpError::Validation("DraftPo quantity * unit_price decimal overflow".into())
            })?;
            let total = Money::new(total_amt, *currency).rounded();
            let plant = proposal
                .plant
                .clone()
                .unwrap_or_else(|| PlantId::new("DEFAULT"));
            let po = draft_po_into_store(
                po_id,
                &proposal.company,
                &plant,
                vendor_id,
                part_id,
                description,
                *quantity,
                *unit,
                *unit_price,
                *currency,
                *functional_currency,
                *fx_rate_to_functional,
                *needed_by,
                actor,
                store,
                writer_id,
            )?;
            Ok(serde_json::json!({
                "action": "draft_po",
                "po_id": po.id,
                "status": "drafted",
                "vendor_id": vendor_id,
                "part_id": part_id,
                "quantity": quantity.to_string(),
                "estimated_total": total,
                "lead_days": lead_days,
                "expedite": expedite,
            }))
        }
        ProposalAction::IntercompanySto {
            sto_id,
            from_company,
            from_plant,
            from_storage_location,
            to_company,
            to_plant,
            to_storage_location,
            part_id,
            quantity,
            unit,
            estimated_lead_days,
            transfer_cost_per_unit,
            currency,
        } => {
            Authorizer::check(actor, Permission::WriteDraft, from_company, Some(from_plant))?;
            Authorizer::check(actor, Permission::WriteDraft, to_company, Some(to_plant))?;
            let total_transfer_amt = quantity
                .checked_mul(*transfer_cost_per_unit)
                .ok_or_else(|| {
                    ErpError::Validation(
                        "IntercompanySto quantity * transfer_cost_per_unit decimal overflow".into(),
                    )
                })?;
            let total_transfer_cost = Money::new(total_transfer_amt, *currency).rounded();
            let result = serde_json::json!({
                "action": "intercompany_sto",
                "sto_id": sto_id,
                "status": "created",
                "from_company": from_company,
                "from_plant": from_plant,
                "from_storage_location": from_storage_location,
                "to_company": to_company,
                "to_plant": to_plant,
                "to_storage_location": to_storage_location,
                "part_id": part_id,
                "quantity": quantity.to_string(),
                "unit": unit,
                "estimated_lead_days": estimated_lead_days,
                "total_transfer_cost": total_transfer_cost,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "sto",
                sto_id,
                EVENT_STO_CREATED,
                result.clone(),
            );
            store.append(&[env])?;
            Ok(result)
        }
        ProposalAction::ApprovedSubstituteSwap {
            parent_part_id,
            original_part_id,
            substitute_part_id,
            plant,
            qty_per,
            measured_min_gap_mm,
            measured_interference_mm3,
            cost_delta,
            delivery_recovery_days,
            draft_po,
        } => {
            Authorizer::check(actor, Permission::ApproveEco, &proposal.company, Some(plant))?;
            if !measured_interference_mm3.is_finite()
                || *measured_interference_mm3 < 0.0
                || *measured_interference_mm3 > CONTACT_RESIDUE_MM3
            {
                return Err(ErpError::Validation(format!(
                    "refusing to execute substitute swap '{}' -> '{}': invalid or non-zero 3D interference ({:.3} mm³)",
                    original_part_id, substitute_part_id, measured_interference_mm3
                )));
            }
            if !measured_min_gap_mm.is_finite() || *measured_min_gap_mm < 0.0 {
                return Err(ErpError::Validation(format!(
                    "refusing to execute substitute swap '{}' -> '{}': invalid or negative 3D clearance ({:.3} mm)",
                    original_part_id, substitute_part_id, measured_min_gap_mm
                )));
            }
            let mut drafted_po_id: Option<String> = None;
            if let Some(spec) = draft_po {
                let po = draft_po_into_store(
                    &spec.po_id,
                    &proposal.company,
                    plant,
                    &spec.vendor_id,
                    &spec.part_id,
                    &spec.description,
                    spec.quantity,
                    spec.unit,
                    spec.unit_price,
                    spec.currency,
                    spec.functional_currency,
                    spec.fx_rate_to_functional,
                    spec.needed_by,
                    actor,
                    store,
                    writer_id,
                )?;
                drafted_po_id = Some(po.id);
            }
            let result = serde_json::json!({
                "action": "approved_substitute_swap",
                "status": "applied",
                "parent_part_id": parent_part_id,
                "original_part_id": original_part_id,
                "substitute_part_id": substitute_part_id,
                "plant": plant,
                "qty_per": qty_per.to_string(),
                "measured_min_gap_mm": measured_min_gap_mm,
                "measured_interference_mm3": measured_interference_mm3,
                "cost_delta": cost_delta.to_string(),
                "delivery_recovery_days": delivery_recovery_days,
                "drafted_po_id": drafted_po_id,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                Some(plant.clone()),
                &actor.id,
                writer_id,
                "bom",
                format!("{parent_part_id}:{original_part_id}->{substitute_part_id}"),
                EVENT_BOM_SUBSTITUTE_SWAPPED,
                result.clone(),
            );
            store.append(&[env])?;
            Ok(result)
        }
        ProposalAction::PostApInvoice {
            invoice_id,
            po_id,
            vendor_id,
            format,
            total_invoice_amount,
            total_gr_ir_amount,
            total_ppv,
            fiscal_uuid,
            journal_entry_preview,
            vendor_invoice,
        } => {
            Authorizer::check(
                actor,
                Permission::PostInvoice,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            Authorizer::check(
                actor,
                Permission::PostJournal,
                &proposal.company,
                proposal.plant.as_ref(),
            )?;
            journal_entry_preview.validate_balanced()?;

            let finance = FinanceEngine::new(writer_id);
            for check_period in [
                journal_entry_preview.period,
                FiscalPeriod::from_date(vendor_invoice.posting_date),
            ] {
                let period_status =
                    finance.period_status(store, &journal_entry_preview.company, check_period)?;
                if period_status == PeriodStatus::Closed {
                    return Err(ErpError::ClosedPeriod {
                        company: journal_entry_preview.company.to_string(),
                        period: check_period.key(),
                    });
                }
                if period_status == PeriodStatus::SoftClosed
                    && !actor.has_permission(Permission::ClosePeriod)
                {
                    return Err(ErpError::ClosedPeriod {
                        company: journal_entry_preview.company.to_string(),
                        period: check_period.key(),
                    });
                }
            }

            // Scope default AP journal entry IDs by vendor_id so distinct vendors sharing an
            // invoice number never collide in the GL.
            let default_unscoped_id = format!("JE-INV-{invoice_id}");
            let effective_je_id = if journal_entry_preview.id == default_unscoped_id {
                format!("JE-INV-{vendor_id}-{invoice_id}")
            } else {
                journal_entry_preview.id.clone()
            };

            let journal_version = store.query(&EventFilter {
                aggregate_type: Some("journal".into()),
                aggregate_id: Some(effective_je_id.clone()),
                ..Default::default()
            })?.len() as u64;

            // Pre-validate the GL journal invariants against a non-mutating staging overlay BEFORE
            // touching the Purchase Order so failed GL validation never mutates PO subledger state.
            let mut precheck_entry = (**journal_entry_preview).clone();
            precheck_entry.id = effective_je_id.clone();
            precheck_entry.posting_date = vendor_invoice.posting_date;
            precheck_entry.period = FiscalPeriod::from_date(vendor_invoice.posting_date);
            let dry_staging = StagingEventStore::new(store);
            finance.post_journal(&dry_staging, actor, precheck_entry)?;

            // Read the order version before replay so the final commit rejects a stale match.
            let expected_po_version = store
                .query(&EventFilter {
                    aggregate_type: Some("po".to_string()),
                    aggregate_id: Some(po_id.clone()),
                    ..Default::default()
                })?
                .len() as u64;
            let mut po = PurchaseOrder::replay_from_store_for_company(
                store,
                &proposal.company,
                po_id,
            )?;
            let tol = resolve_approved_tolerance(proposal, &po, vendor_invoice, *total_ppv)?;
            let commit_staging = StagingEventStore::new(store);
            let (bill, po_match_event_id) = match match_and_post_vendor_invoice(
                &mut po,
                vendor_invoice,
                &tol,
                actor,
                &commit_staging,
                writer_id,
            )? {
                ThreeWayMatchResult::Matched {
                    lines: match_lines,
                    mut journal_entry,
                }
                | ThreeWayMatchResult::MatchedWithVariance {
                    lines: match_lines,
                    mut journal_entry,
                    ..
                } => {
                    let mut actual_inv = Money::zero(vendor_invoice.currency);
                    let mut actual_gr_ir = Money::zero(vendor_invoice.currency);
                    let mut actual_ppv = Money::zero(vendor_invoice.currency);
                    for l in &match_lines {
                        actual_inv = actual_inv.checked_add(l.invoice_amount)?;
                        actual_gr_ir = actual_gr_ir.checked_add(l.gr_ir_clearing_amount)?;
                        actual_ppv = actual_ppv.checked_add(l.price_variance)?;
                    }
                    if actual_inv.rounded() != total_invoice_amount.rounded()
                        || actual_gr_ir.rounded() != total_gr_ir_amount.rounded()
                        || actual_ppv.rounded() != total_ppv.rounded()
                    {
                        return Err(ErpError::Validation(format!(
                            "PostApInvoice execution amounts (invoice={}, gr_ir={}, ppv={}) diverged from human-approved proposal totals (invoice={}, gr_ir={}, ppv={})",
                            actual_inv.rounded(),
                            actual_gr_ir.rounded(),
                            actual_ppv.rounded(),
                            total_invoice_amount.rounded(),
                            total_gr_ir_amount.rounded(),
                            total_ppv.rounded()
                        )));
                    }
                    let po_ev_id = journal_entry.source_event_id;
                    journal_entry.id = effective_je_id.clone();
                    commit_staging.rewrite_po_matched_journal_id(&effective_je_id);
                    let purchase = MatchedPurchase {
                        vendor_id: vendor_id.clone(),
                        po_id: po_id.clone(),
                        invoice_number: invoice_id.clone(),
                        due_date: proposal.evidence.get("due_date")
                            .map(|v| serde_json::from_value(v.clone()))
                            .transpose()?.flatten(),
                    };
                    let (bill, events) = finance.prepare_matched_ap_invoice(
                        &commit_staging,
                        actor,
                        journal_entry,
                        purchase,
                        proposal.evidence["seller_name"].as_str(),
                        proposal.evidence["seller_tax_id"].as_str(),
                        vendor_invoice.fx_rate_to_functional,
                    )?;
                    commit_staging.append(&events)?;
                    (bill, po_ev_id)
                }
                ThreeWayMatchResult::Blocked { reasons, .. } => {
                    let summary: Vec<String> = reasons.iter().map(ToString::to_string).collect();
                    return Err(ErpError::Validation(format!(
                        "AP invoice '{}' blocked on execution re-verification against PO '{}': {}",
                        invoice_id,
                        po_id,
                        summary.join("; ")
                    )));
                }
            };

            let staged_batch = commit_staging.into_staged();
            store.append_expected_all(
                &[
                    ("po", po_id, expected_po_version),
                    ("ap", &bill.invoice_id, 0),
                    ("journal", &effective_je_id, journal_version),
                ],
                &staged_batch,
            )?;

            Ok(serde_json::json!({
                "action": "post_ap_invoice",
                "status": "posted",
                "invoice_id": invoice_id,
                "po_id": po_id,
                "vendor_id": vendor_id,
                "format": format,
                "ap_invoice_id": bill.invoice_id,
                "ap_event_id": bill.subledger_event_id,
                "journal_entry_id": bill.journal.entry.id,
                "journal_event_id": bill.journal.event_id,
                "po_match_event_id": po_match_event_id,
                "po_invoice_matched": true,
                "balanced": true,
                "total_invoice_amount": total_invoice_amount,
                "total_gr_ir_amount": total_gr_ir_amount,
                "total_ppv": total_ppv,
                "fiscal_uuid": fiscal_uuid,
            }))
        }
        ProposalAction::BlockInvoiceException {
            invoice_id,
            po_id,
            vendor_id,
            format,
            schema_valid,
            schema_errors,
            match_block_reasons,
            line_discrepancies,
            remediation_guidance,
        } => {
            let result = serde_json::json!({
                "action": "block_invoice_exception",
                "status": "blocked_and_quarantined",
                "invoice_id": invoice_id,
                "po_id": po_id,
                "vendor_id": vendor_id,
                "format": format,
                "schema_valid": schema_valid,
                "schema_error_count": schema_errors.len(),
                "match_block_count": match_block_reasons.len(),
                "discrepancy_count": line_discrepancies.len(),
                "remediation_guidance": remediation_guidance,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "ap_invoice",
                invoice_id,
                EVENT_AP_INVOICE_BLOCKED,
                result.clone(),
            );
            store.append(&[env])?;
            Ok(result)
        }
        ProposalAction::FixSapUom {
            target_system,
            company,
            table,
            record_key,
            part_id,
            field,
            invalid_uom,
            standardized_uom,
            parent_part,
            bom_id,
        } => {
            Authorizer::check(
                actor,
                Permission::ManageMasterData,
                company,
                proposal.plant.as_ref(),
            )?;
            let agg_id = format!("{company}:{table}:{record_key}:{field}");
            let mut result = serde_json::json!({
                "action": "fix_sap_uom",
                "status": "applied",
                "proposal_id": proposal.id,
                "target_system": target_system,
                "company": company,
                "table": table,
                "record_key": record_key,
                "part_id": part_id,
                "field": field,
                "from_uom": invalid_uom,
                "to_uom": standardized_uom,
                "parent_part": parent_part,
                "bom_id": bom_id,
            });
            let env = EventEnvelope::new(
                company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "sap_master_data",
                agg_id,
                EVENT_SAP_UOM_STANDARDIZED,
                result.clone(),
            );
            let appended = store.append(&[env])?;
            if let Some(ev) = appended.first() {
                result["domain_event_id"] = serde_json::json!(ev.id);
            }
            Ok(result)
        }
        ProposalAction::BreakSapBomCycle {
            target_system,
            company,
            plant,
            cycle_path,
            edge_parent,
            edge_child,
            bom_id,
        } => {
            Authorizer::check(
                actor,
                Permission::ApproveEco,
                company,
                plant.as_ref().or(proposal.plant.as_ref()),
            )?;
            let agg_id = format!("{company}:{edge_parent}->{edge_child}");
            let mut result = serde_json::json!({
                "action": "break_sap_bom_cycle",
                "status": "applied",
                "proposal_id": proposal.id,
                "target_system": target_system,
                "company": company,
                "plant": plant,
                "cycle_path": cycle_path,
                "edge_parent": edge_parent,
                "edge_child": edge_child,
                "removed_edge": format!("{edge_parent} -> {edge_child}"),
                "bom_id": bom_id,
            });
            let env = EventEnvelope::new(
                company.clone(),
                plant.clone().or_else(|| proposal.plant.clone()),
                &actor.id,
                writer_id,
                "sap_bom",
                agg_id,
                EVENT_SAP_BOM_CYCLE_BROKEN,
                result.clone(),
            );
            let appended = store.append(&[env])?;
            if let Some(ev) = appended.first() {
                result["domain_event_id"] = serde_json::json!(ev.id);
            }
            Ok(result)
        }
        ProposalAction::AlignIntercompanyPrice {
            b1_company,
            b1_po_doc_num,
            s4_company,
            s4_so_vbeln,
            part_id,
            b1_item_code,
            current_b1_unit_price,
            b1_currency,
            target_unit_price,
            s4_currency,
            align_side,
        } => {
            Authorizer::check(
                actor,
                Permission::ManageMasterData,
                b1_company,
                proposal.plant.as_ref(),
            )?;
            Authorizer::check(actor, Permission::ManageMasterData, s4_company, None)?;
            let agg_id = format!("{b1_company}:{b1_po_doc_num}:{s4_so_vbeln}:{part_id}");
            let mut result = serde_json::json!({
                "action": "align_intercompany_price",
                "status": "applied",
                "proposal_id": proposal.id,
                "b1_company": b1_company,
                "b1_po_doc_num": b1_po_doc_num,
                "s4_company": s4_company,
                "s4_so_vbeln": s4_so_vbeln,
                "part_id": part_id,
                "b1_item_code": b1_item_code,
                "previous_b1_price": current_b1_unit_price.to_string(),
                "b1_currency": b1_currency,
                "target_unit_price": target_unit_price.to_string(),
                "s4_currency": s4_currency,
                "align_side": align_side,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "sap_intercompany",
                agg_id,
                EVENT_SAP_IC_PRICE_ALIGNED,
                result.clone(),
            );
            let appended = store.append(&[env])?;
            if let Some(ev) = appended.first() {
                result["domain_event_id"] = serde_json::json!(ev.id);
            }
            Ok(result)
        }
        ProposalAction::CreateCounterpartyOrder {
            source_system,
            source_company,
            source_doc_num,
            target_system,
            target_company,
            target_plant,
            counterparty_doc_num,
            partner_code,
            currency,
            doc_date,
            due_date,
            lines,
        } => {
            Authorizer::check(actor, Permission::WriteDraft, source_company, None)?;
            Authorizer::check(
                actor,
                Permission::WriteDraft,
                target_company,
                target_plant.as_ref().or(proposal.plant.as_ref()),
            )?;
            let agg_id = format!("{target_company}:{counterparty_doc_num}");
            let mut result = serde_json::json!({
                "action": "create_counterparty_order",
                "status": "created",
                "proposal_id": proposal.id,
                "source_system": source_system,
                "source_company": source_company,
                "source_doc_num": source_doc_num,
                "target_system": target_system,
                "target_company": target_company,
                "target_plant": target_plant,
                "counterparty_doc_num": counterparty_doc_num,
                "partner_code": partner_code,
                "currency": currency,
                "doc_date": doc_date,
                "due_date": due_date,
                "line_count": lines.len(),
                "lines": lines,
            });
            let env = EventEnvelope::new(
                target_company.clone(),
                target_plant.clone().or_else(|| proposal.plant.clone()),
                &actor.id,
                writer_id,
                "sap_intercompany",
                agg_id,
                EVENT_SAP_COUNTERPARTY_CREATED,
                result.clone(),
            );
            let appended = store.append(&[env])?;
            if let Some(ev) = appended.first() {
                result["domain_event_id"] = serde_json::json!(ev.id);
            }
            Ok(result)
        }
        ProposalAction::RescueB1Stockout {
            b1_company,
            b1_plant,
            b1_doc_num,
            customer_code,
            canonical_part_id,
            b1_item_code,
            shortfall_qty,
            rescued_qty,
            unit,
            legs,
        } => {
            Authorizer::check(actor, Permission::WriteDraft, b1_company, Some(b1_plant))?;
            for leg in legs {
                Authorizer::check(
                    actor,
                    Permission::WriteDraft,
                    &leg.from_company,
                    Some(&leg.from_plant),
                )?;
                Authorizer::check(
                    actor,
                    Permission::WriteDraft,
                    &leg.to_company,
                    Some(&leg.to_plant),
                )?;
            }
            let mut sto_ids = Vec::with_capacity(legs.len());
            for (idx, leg) in legs.iter().enumerate() {
                let sto_id = format!(
                    "STO-RESCUE-{}-{}-{}-{}-{}",
                    b1_company,
                    b1_doc_num,
                    canonical_part_id,
                    leg.from_plant,
                    idx + 1
                );
                let sto_payload = serde_json::json!({
                    "action": "intercompany_sto",
                    "sto_id": sto_id,
                    "status": "created",
                    "from_company": leg.from_company,
                    "from_plant": leg.from_plant,
                    "from_storage_location": leg.from_storage_location,
                    "to_company": leg.to_company,
                    "to_plant": leg.to_plant,
                    "to_storage_location": leg.to_warehouse,
                    "part_id": canonical_part_id,
                    "quantity": leg.transfer_qty.to_string(),
                    "unit": leg.unit,
                    "estimated_lead_days": leg.estimated_lead_days,
                    "total_transfer_cost": Money::zero(Currency::USD),
                });
                let sto_env = EventEnvelope::new(
                    b1_company.clone(),
                    Some(b1_plant.clone()),
                    &actor.id,
                    writer_id,
                    "sto",
                    &sto_id,
                    EVENT_STO_CREATED,
                    sto_payload,
                );
                store.append(&[sto_env])?;
                sto_ids.push(sto_id);
            }

            let agg_id = format!("{b1_company}:{b1_doc_num}:{canonical_part_id}");
            let mut result = serde_json::json!({
                "action": "rescue_b1_stockout",
                "status": "applied",
                "proposal_id": proposal.id,
                "b1_company": b1_company,
                "b1_plant": b1_plant,
                "b1_doc_num": b1_doc_num,
                "customer_code": customer_code,
                "canonical_part_id": canonical_part_id,
                "b1_item_code": b1_item_code,
                "shortfall_qty": shortfall_qty.to_string(),
                "rescued_qty": rescued_qty.to_string(),
                "unit": unit,
                "leg_count": legs.len(),
                "sto_ids": sto_ids,
            });
            let env = EventEnvelope::new(
                b1_company.clone(),
                Some(b1_plant.clone()),
                &actor.id,
                writer_id,
                "sap_atp_rescue",
                agg_id,
                EVENT_SAP_B1_STOCKOUT_RESCUED,
                result.clone(),
            );
            let appended = store.append(&[env])?;
            if let Some(ev) = appended.first() {
                result["domain_event_id"] = serde_json::json!(ev.id);
            }
            Ok(result)
        }
        ProposalAction::ReschedulePo {
            po_id,
            line_no,
            new_expected_delivery,
            previous_expected_delivery,
            reason,
        } => {
            let mut po =
                PurchaseOrder::replay_from_store_for_company(store, &proposal.company, po_id)?;
            let ev = match line_no {
                Some(ln) => po.reschedule(
                    &[(*ln, *new_expected_delivery)],
                    reason.clone(),
                    actor,
                    store,
                    writer_id,
                )?,
                None => po.reschedule_all_lines(
                    *new_expected_delivery,
                    reason.clone(),
                    actor,
                    store,
                    writer_id,
                )?,
            };
            Ok(serde_json::json!({
                "action": "reschedule_po",
                "status": "rescheduled",
                "po_id": po.id,
                "line_no": line_no,
                "previous_expected_delivery": previous_expected_delivery,
                "new_expected_delivery": new_expected_delivery,
                "reason": reason,
                "domain_event_id": ev.id,
            }))
        }
        ProposalAction::CancelPo { po_id, reason } => {
            let mut po =
                PurchaseOrder::replay_from_store_for_company(store, &proposal.company, po_id)?;
            let ev = po.cancel(reason.clone(), actor, store, writer_id)?;
            Ok(serde_json::json!({
                "action": "cancel_po",
                "status": "cancelled",
                "po_id": po.id,
                "reason": reason,
                "domain_event_id": ev.id,
            }))
        }
        ProposalAction::RescheduleWo {
            work_order_id,
            new_planned_start,
            new_planned_due,
            previous_planned_due,
            reason,
        } => {
            let mut ops = OpsEngine::new(writer_id);
            ops.replay_orders_from_store(store, Some(&proposal.company))?;
            let outcome = ops.reschedule_work_order(
                store,
                actor,
                work_order_id,
                *new_planned_start,
                *new_planned_due,
                reason.clone(),
            )?;
            Ok(serde_json::json!({
                "action": "reschedule_wo",
                "status": "rescheduled",
                "work_order_id": outcome.order.id,
                "new_planned_start": new_planned_start,
                "new_planned_due": new_planned_due,
                "previous_planned_due": previous_planned_due,
                "reason": reason,
                "domain_event_id": outcome.events.first().map(|e| e.id),
            }))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draft_po_into_store(
    po_id: &str,
    company: &CompanyCode,
    plant: &PlantId,
    vendor_id: &VendorId,
    part_id: &PartId,
    description: &str,
    quantity: Decimal,
    unit: Unit,
    unit_price: Decimal,
    currency: Currency,
    functional_currency: Currency,
    fx_rate_to_functional: Decimal,
    needed_by: NaiveDate,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<PurchaseOrder> {
    let fx = if currency == functional_currency {
        Decimal::ONE
    } else {
        fx_rate_to_functional
    };
    let line = PoLine {
        line_no: 1,
        part_id: part_id.clone(),
        description: description.to_string(),
        ordered_qty: quantity,
        received_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit,
        unit_price,
        weight_kg_per_unit: None,
        wbs_id: None,
        expected_delivery: Some(needed_by),
    };
    PurchaseOrder::draft(
        po_id,
        company.clone(),
        plant.clone(),
        vendor_id.clone(),
        currency,
        functional_currency,
        fx,
        None,
        vec![line],
        actor,
        store,
        writer_id,
    )
}

fn resolve_approved_tolerance(
    proposal: &ApprovalProposal,
    po: &PurchaseOrder,
    vendor_invoice: &VendorInvoice,
    total_ppv: Money,
) -> ErpResult<MatchTolerance> {
    // Hard company AP policy caps: an agent-embedded `proposal.evidence["tolerance"]` can NEVER
    // widen 3-way match tolerances past policy ceilings at execution time.
    let max_policy_qty_pct = Decimal::new(5, 2); // 5%
    let max_policy_price_pct = Decimal::new(5, 2); // 5%
    let max_policy_abs = Decimal::new(50000, 2); // 500.00 in invoice currency

    if let Some(raw_tol) = proposal.evidence.get("tolerance")
        && let Ok(tol) = serde_json::from_value::<MatchTolerance>(raw_tol.clone())
    {
        if tol.qty_pct < Decimal::ZERO
            || tol.price_pct < Decimal::ZERO
            || tol.abs_amount < Decimal::ZERO
        {
            return Err(ErpError::Validation(
                "proposed AP match tolerance cannot be negative".into(),
            ));
        }
        if tol.qty_pct > max_policy_qty_pct
            || tol.price_pct > max_policy_price_pct
            || tol.abs_amount > max_policy_abs
        {
            return Err(ErpError::Validation(format!(
                "proposed AP match tolerance (qty_pct={}, price_pct={}, abs_amount={}) exceeds company AP policy caps (max qty_pct={}, price_pct={}, abs_amount={})",
                tol.qty_pct,
                tol.price_pct,
                tol.abs_amount,
                max_policy_qty_pct,
                max_policy_price_pct,
                max_policy_abs
            )));
        }
        return Ok(tol);
    }
    if total_ppv.is_zero() {
        return Ok(MatchTolerance::strict());
    }
    let mut max_price_pct = Decimal::ZERO;
    let mut max_abs = total_ppv.amount.abs();
    for inv_line in &vendor_invoice.lines {
        if let Some(po_line) = po.lines.iter().find(|l| l.line_no == inv_line.po_line_no)
            && !po_line.unit_price.is_zero()
        {
            let delta_price = inv_line
                .invoiced_unit_price
                .checked_sub(po_line.unit_price)
                .ok_or_else(|| {
                    ErpError::Validation("AP tolerance price delta overflow".into())
                })?;
            let pct = delta_price
                .abs()
                .checked_div(po_line.unit_price)
                .ok_or_else(|| {
                    ErpError::Validation("AP tolerance price ratio division overflow".into())
                })?
                .normalize();
            if pct > max_price_pct {
                max_price_pct = pct;
            }
            let diff = delta_price
                .checked_mul(inv_line.invoiced_qty)
                .ok_or_else(|| {
                    ErpError::Validation("AP tolerance variance amount overflow".into())
                })?
                .abs();
            if diff > max_abs {
                max_abs = diff;
            }
        }
    }
    if max_price_pct > max_policy_price_pct || max_abs > max_policy_abs {
        return Err(ErpError::Validation(format!(
            "computed AP invoice variance (price_pct={}, abs_amount={}) exceeds company AP policy caps (max price_pct={}, abs_amount={})",
            max_price_pct, max_abs, max_policy_price_pct, max_policy_abs
        )));
    }
    MatchTolerance::new(Decimal::ZERO, max_price_pct, max_abs)
}

// ============================================================================
// Downstream EventStore Consumers / Projections (`sto.created`, `bom.substitute_swapped`,
// `ap.invoice_blocked`, and SAP Repair domain mutation events)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockTransferOrderRecord {
    pub event_id: EventId,
    pub sto_id: String,
    pub company: CompanyCode,
    pub from_company: CompanyCode,
    pub from_plant: PlantId,
    pub to_company: CompanyCode,
    pub to_plant: PlantId,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    pub estimated_lead_days: u32,
    pub created_by: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BomSubstituteSwapRecord {
    pub event_id: EventId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub parent_part_id: PartId,
    pub original_part_id: PartId,
    pub substitute_part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_per: Decimal,
    pub measured_min_gap_mm: f64,
    pub measured_interference_mm3: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafted_po_id: Option<String>,
    pub applied_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedApInvoiceRecord {
    pub event_id: EventId,
    pub company: CompanyCode,
    pub invoice_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<VendorId>,
    pub format: String,
    pub schema_valid: bool,
    pub remediation_guidance: Vec<String>,
    pub blocked_by: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SapRepairMutationRecord {
    pub event_id: EventId,
    pub event_type: String,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub aggregate_id: String,
    pub applied_by: String,
    pub payload: serde_json::Value,
}

/// Deterministic projection consuming all operational domain events emitted by executed copilots
/// (`sto.created`, `bom.substitute_swapped`, `ap.invoice_blocked`, and `sap.*` repair mutations).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CopilotOperationsProjection {
    pub stock_transfers: BTreeMap<String, StockTransferOrderRecord>,
    pub substitute_swaps: Vec<BomSubstituteSwapRecord>,
    pub blocked_invoices: BTreeMap<String, BlockedApInvoiceRecord>,
    pub sap_repairs: Vec<SapRepairMutationRecord>,
}

impl CopilotOperationsProjection {
    pub fn replay(store: &dyn EventStore) -> ErpResult<Self> {
        let mut proj = Self::default();
        let all_events = store.query(&EventFilter::default())?;
        for ev in all_events {
            match ev.event_type.as_str() {
                EVENT_STO_CREATED => {
                    let p = &ev.payload;
                    let sto_id = p
                        .get("sto_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&ev.aggregate_id)
                        .to_string();
                    let from_company = p
                        .get("from_company")
                        .and_then(|v| serde_json::from_value::<CompanyCode>(v.clone()).ok())
                        .unwrap_or_else(|| ev.company.clone());
                    let from_plant = p
                        .get("from_plant")
                        .and_then(|v| serde_json::from_value::<PlantId>(v.clone()).ok())
                        .unwrap_or_else(|| PlantId::new("UNKNOWN"));
                    let to_company = p
                        .get("to_company")
                        .and_then(|v| serde_json::from_value::<CompanyCode>(v.clone()).ok())
                        .unwrap_or_else(|| ev.company.clone());
                    let to_plant = p
                        .get("to_plant")
                        .and_then(|v| serde_json::from_value::<PlantId>(v.clone()).ok())
                        .unwrap_or_else(|| PlantId::new("UNKNOWN"));
                    let part_id = p
                        .get("part_id")
                        .and_then(|v| serde_json::from_value::<PartId>(v.clone()).ok())
                        .unwrap_or_else(|| PartId::new("UNKNOWN"));
                    let quantity = p
                        .get("quantity")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok())
                        .unwrap_or(Decimal::ZERO);
                    let unit = p
                        .get("unit")
                        .and_then(|v| serde_json::from_value::<Unit>(v.clone()).ok())
                        .unwrap_or(Unit::Ea);
                    let estimated_lead_days = p
                        .get("estimated_lead_days")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as u32;
                    proj.stock_transfers.insert(
                        sto_id.clone(),
                        StockTransferOrderRecord {
                            event_id: ev.id,
                            sto_id,
                            company: ev.company,
                            from_company,
                            from_plant,
                            to_company,
                            to_plant,
                            part_id,
                            quantity,
                            unit,
                            estimated_lead_days,
                            created_by: ev.actor_id,
                        },
                    );
                }
                EVENT_BOM_SUBSTITUTE_SWAPPED => {
                    let p = &ev.payload;
                    let plant = p
                        .get("plant")
                        .and_then(|v| serde_json::from_value::<PlantId>(v.clone()).ok())
                        .or(ev.plant)
                        .unwrap_or_else(|| PlantId::new("DEFAULT"));
                    let parent_part_id = p
                        .get("parent_part_id")
                        .and_then(|v| serde_json::from_value::<PartId>(v.clone()).ok())
                        .unwrap_or_else(|| PartId::new("UNKNOWN"));
                    let original_part_id = p
                        .get("original_part_id")
                        .and_then(|v| serde_json::from_value::<PartId>(v.clone()).ok())
                        .unwrap_or_else(|| PartId::new("UNKNOWN"));
                    let substitute_part_id = p
                        .get("substitute_part_id")
                        .and_then(|v| serde_json::from_value::<PartId>(v.clone()).ok())
                        .unwrap_or_else(|| PartId::new("UNKNOWN"));
                    let qty_per = p
                        .get("qty_per")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok())
                        .unwrap_or(Decimal::ONE);
                    let measured_min_gap_mm = p
                        .get("measured_min_gap_mm")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    let measured_interference_mm3 = p
                        .get("measured_interference_mm3")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    let drafted_po_id = p
                        .get("drafted_po_id")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned);
                    proj.substitute_swaps.push(BomSubstituteSwapRecord {
                        event_id: ev.id,
                        company: ev.company,
                        plant,
                        parent_part_id,
                        original_part_id,
                        substitute_part_id,
                        qty_per,
                        measured_min_gap_mm,
                        measured_interference_mm3,
                        drafted_po_id,
                        applied_by: ev.actor_id,
                    });
                }
                EVENT_AP_INVOICE_BLOCKED => {
                    let p = &ev.payload;
                    let invoice_id = p
                        .get("invoice_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&ev.aggregate_id)
                        .to_string();
                    let po_id = p
                        .get("po_id")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned);
                    let vendor_id = p
                        .get("vendor_id")
                        .and_then(|v| serde_json::from_value::<VendorId>(v.clone()).ok());
                    let format = p
                        .get("format")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                        .to_string();
                    let schema_valid = p
                        .get("schema_valid")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let remediation_guidance = p
                        .get("remediation_guidance")
                        .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
                        .unwrap_or_default();
                    proj.blocked_invoices.insert(
                        invoice_id.clone(),
                        BlockedApInvoiceRecord {
                            event_id: ev.id,
                            company: ev.company,
                            invoice_id,
                            po_id,
                            vendor_id,
                            format,
                            schema_valid,
                            remediation_guidance,
                            blocked_by: ev.actor_id,
                        },
                    );
                }
                EVENT_SAP_UOM_STANDARDIZED
                | EVENT_SAP_BOM_CYCLE_BROKEN
                | EVENT_SAP_IC_PRICE_ALIGNED
                | EVENT_SAP_COUNTERPARTY_CREATED
                | EVENT_SAP_B1_STOCKOUT_RESCUED => {
                    proj.sap_repairs.push(SapRepairMutationRecord {
                        event_id: ev.id,
                        event_type: ev.event_type,
                        company: ev.company,
                        plant: ev.plant,
                        aggregate_id: ev.aggregate_id,
                        applied_by: ev.actor_id,
                        payload: ev.payload,
                    });
                }
                _ => {}
            }
        }
        Ok(proj)
    }

    pub fn is_invoice_blocked(&self, invoice_id: &str) -> bool {
        self.blocked_invoices.contains_key(invoice_id)
    }

    pub fn active_substitute_for(
        &self,
        parent_part_id: &PartId,
        original_part_id: &PartId,
        plant: &PlantId,
    ) -> Option<&BomSubstituteSwapRecord> {
        self.substitute_swaps.iter().rev().find(|s| {
            &s.parent_part_id == parent_part_id
                && &s.original_part_id == original_part_id
                && &s.plant == plant
        })
    }
}

/// Validate the match, payable and journal against one overlay before committing the batch.
struct StagingEventStore<'a> {
    inner: &'a dyn EventStore,
    staged: Mutex<Vec<EventEnvelope>>,
}

impl<'a> StagingEventStore<'a> {
    fn new(inner: &'a dyn EventStore) -> Self {
        Self {
            inner,
            staged: Mutex::new(Vec::new()),
        }
    }

    fn rewrite_po_matched_journal_id(&self, journal_entry_id: &str) {
        if let Ok(mut guard) = self.staged.lock() {
            for ev in guard.iter_mut() {
                if ev.event_type == "po.invoice_matched"
                    && let Some(obj) = ev.payload.as_object_mut()
                {
                    obj.insert(
                        "journal_entry_id".to_string(),
                        serde_json::Value::String(journal_entry_id.to_string()),
                    );
                }
            }
        }
    }

    fn into_staged(self) -> Vec<EventEnvelope> {
        self.staged
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
    }
}

impl EventStore for StagingEventStore<'_> {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        let mut guard = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(format!("staging lock poisoned: {e}")))?;
        let base_seq = self.inner.latest_seq()? + guard.len() as u64;
        let mut appended = Vec::with_capacity(events.len());
        for (idx, ev) in events.iter().enumerate() {
            if guard.iter().any(|existing| existing.id == ev.id) {
                continue;
            }
            let mut staged_ev = ev.clone();
            staged_ev.seq = Some(base_seq + (idx as u64) + 1);
            guard.push(staged_ev.clone());
            appended.push(staged_ev);
        }
        Ok(appended)
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        let mut out = self.inner.query(filter)?;
        let guard = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(format!("staging lock poisoned: {e}")))?;
        for ev in guard.iter() {
            if filter.matches(ev) {
                out.push(ev.clone());
            }
        }
        if let Some(limit) = filter.limit {
            out.truncate(limit);
        }
        Ok(out)
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        if let Some(ev) = self.inner.get(id)? {
            return Ok(Some(ev));
        }
        let guard = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(format!("staging lock poisoned: {e}")))?;
        Ok(guard.iter().find(|e| e.id == id).cloned())
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        let guard = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(format!("staging lock poisoned: {e}")))?;
        Ok(self.inner.latest_seq()? + guard.len() as u64)
    }

    fn save_checkpoint(&self, _cp: &Checkpoint) -> ErpResult<()> {
        Ok(())
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        self.inner.latest_checkpoint(company)
    }
}
