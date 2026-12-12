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

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, JournalEntry, Money, PartId, Permission, PlantId, Role, StorageLocation, Unit,
    VendorId,
};
use bomcad_fit::CONTACT_RESIDUE_MM3;
use bomcad_procure::{PoLine, PurchaseOrder, VendorInvoice};
use bomcad_sap_bridge::RescueTransferLeg;

pub const AGGREGATE_TYPE: &str = "copilot_proposal";
pub const EVENT_PROPOSED: &str = "copilot.proposed";
pub const EVENT_APPROVED: &str = "copilot.approved";
pub const EVENT_REJECTED: &str = "copilot.rejected";
pub const EVENT_EXECUTED: &str = "copilot.executed";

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
                    queue.proposals.insert(prop.id.clone(), prop);
                }
                EVENT_APPROVED => {
                    let dec: CopilotDecidedPayload = serde_json::from_value(ev.payload)?;
                    if let Some(prop) = queue.proposals.get_mut(&dec.proposal_id) {
                        prop.status = ProposalStatus::Approved;
                        prop.decided_by = Some(dec.decided_by);
                        prop.decided_at = Some(dec.decided_at);
                        prop.decision_note = dec.decision_note;
                    }
                }
                EVENT_REJECTED => {
                    let dec: CopilotDecidedPayload = serde_json::from_value(ev.payload)?;
                    if let Some(prop) = queue.proposals.get_mut(&dec.proposal_id) {
                        prop.status = ProposalStatus::Rejected;
                        prop.decided_by = Some(dec.decided_by);
                        prop.decided_at = Some(dec.decided_at);
                        prop.decision_note = dec.decision_note;
                    }
                }
                EVENT_EXECUTED => {
                    let ex: CopilotExecutedPayload = serde_json::from_value(ev.payload)?;
                    if let Some(prop) = queue.proposals.get_mut(&ex.proposal_id) {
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

        if req.title.trim().is_empty() {
            return Err(ErpError::Validation("proposal title cannot be empty".into()));
        }

        let human_roles: Vec<Role> = req
            .required_human_roles
            .into_iter()
            .filter(|r| *r != Role::Agent)
            .collect();
        if human_roles.is_empty() {
            return Err(ErpError::Validation(
                "required_human_roles must include at least one non-Agent human role".into(),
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
        store.append(&[env])?;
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
        let proposal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| ErpError::NotFound(format!("proposal '{proposal_id}' not found")))?;

        verify_human_authority(actor, proposal, "copilot_approve")?;

        if proposal.status != ProposalStatus::PendingApproval {
            return Err(ErpError::Validation(format!(
                "proposal '{}' cannot be approved from status {:?}",
                proposal.id, proposal.status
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
        store.append(&[env])?;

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
        let proposal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| ErpError::NotFound(format!("proposal '{proposal_id}' not found")))?;

        verify_human_authority(actor, proposal, "copilot_reject")?;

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
        store.append(&[env])?;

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
    /// against persisted `copilot.executed` events in `store`.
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

        // Guard against double-execution even if another queue instance already executed against `store`.
        let prior_execs = store.query(&EventFilter {
            aggregate_type: Some(AGGREGATE_TYPE.to_string()),
            aggregate_id: Some(proposal.id.clone()),
            event_type: Some(EVENT_EXECUTED.to_string()),
            ..Default::default()
        })?;
        if !prior_execs.is_empty() {
            return Err(ErpError::Validation("proposal already executed".into()));
        }

        let execution_result = executor(&proposal)?;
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
        store.append(&[env])?;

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
}

/// Returns `true` when `actor` holds no human roles (empty roles or only `Role::Agent`).
pub fn is_agent_only_actor(actor: &Actor) -> bool {
    actor.roles.is_empty() || actor.roles.iter().all(|r| *r == Role::Agent)
}

/// Strictly enforces that `actor` is NOT `Role::Agent`-only, holds company/plant scope, and holds
/// at least one of `proposal.required_human_roles` (or `Role::Admin`).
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

    if !actor.can_access_scope(&proposal.company, proposal.plant.as_ref()) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: format!("{action_label} (out of company/plant scope)"),
            company: proposal.company.to_string(),
        });
    }

    let has_required_role = actor.roles.iter().any(|role| {
        *role != Role::Agent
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

    Ok(())
}

fn execute_default_action(
    proposal: &ApprovalProposal,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<serde_json::Value> {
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
            let total = Money::new(*quantity * *unit_price, *currency).rounded();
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
            let total_transfer_cost =
                Money::new(*quantity * *transfer_cost_per_unit, *currency).rounded();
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
                "sto.created",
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
            if *measured_interference_mm3 > CONTACT_RESIDUE_MM3 {
                return Err(ErpError::Validation(format!(
                    "refusing to execute substitute swap '{}' -> '{}': non-zero 3D interference ({:.3} mm³)",
                    original_part_id, substitute_part_id, measured_interference_mm3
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
                "bom.substitute_swapped",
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
            ..
        } => {
            journal_entry_preview.validate_balanced()?;
            let result = serde_json::json!({
                "action": "post_ap_invoice",
                "status": "approved_for_ap_posting",
                "invoice_id": invoice_id,
                "po_id": po_id,
                "vendor_id": vendor_id,
                "format": format,
                "journal_entry_id": journal_entry_preview.id,
                "balanced": true,
                "total_invoice_amount": total_invoice_amount,
                "total_gr_ir_amount": total_gr_ir_amount,
                "total_ppv": total_ppv,
                "fiscal_uuid": fiscal_uuid,
            });
            let env = EventEnvelope::new(
                proposal.company.clone(),
                proposal.plant.clone(),
                &actor.id,
                writer_id,
                "ap_invoice",
                invoice_id,
                "ap.invoice_approved_for_posting",
                result.clone(),
            );
            store.append(&[env])?;
            Ok(result)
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
                "ap.invoice_blocked",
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
            ..
        } => Ok(serde_json::json!({
            "action": "fix_sap_uom",
            "status": "approved_for_snapshot_repair",
            "target_system": target_system,
            "company": company,
            "table": table,
            "record_key": record_key,
            "part_id": part_id,
            "field": field,
            "from_uom": invalid_uom,
            "to_uom": standardized_uom,
        })),
        ProposalAction::BreakSapBomCycle {
            target_system,
            company,
            plant,
            cycle_path,
            edge_parent,
            edge_child,
            bom_id,
        } => Ok(serde_json::json!({
            "action": "break_sap_bom_cycle",
            "status": "approved_for_snapshot_repair",
            "target_system": target_system,
            "company": company,
            "plant": plant,
            "cycle_path": cycle_path,
            "removed_edge": format!("{edge_parent} -> {edge_child}"),
            "bom_id": bom_id,
        })),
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
        } => Ok(serde_json::json!({
            "action": "align_intercompany_price",
            "status": "approved_for_snapshot_repair",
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
        })),
        ProposalAction::CreateCounterpartyOrder {
            source_system,
            source_company,
            source_doc_num,
            target_system,
            target_company,
            target_plant,
            counterparty_doc_num,
            currency,
            lines,
            ..
        } => Ok(serde_json::json!({
            "action": "create_counterparty_order",
            "status": "approved_for_snapshot_repair",
            "source_system": source_system,
            "source_company": source_company,
            "source_doc_num": source_doc_num,
            "target_system": target_system,
            "target_company": target_company,
            "target_plant": target_plant,
            "counterparty_doc_num": counterparty_doc_num,
            "currency": currency,
            "line_count": lines.len(),
        })),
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
        } => Ok(serde_json::json!({
            "action": "rescue_b1_stockout",
            "status": "approved_for_snapshot_repair",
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
        })),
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
