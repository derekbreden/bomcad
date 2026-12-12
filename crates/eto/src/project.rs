//! Hierarchical SAP Project System (PS / WBS) domain model and deterministic EventStore replay.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, CostCenter, Currency, CustomerId, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventStore, Permission, PlantId, Revision, WbsId,
};

use crate::bom::{
    BomFrozenPayload, BomLineMaturity, ProgressiveBom, ProvisionalBomReleasedPayload,
    QStockReceivedPayload,
};
use crate::earned_value::{
    BillingMilestone, DeferredReleasedPayload, EarnedValueMetrics, MilestoneBilledPayload,
    MilestoneStatus, earned_value,
};

/// Canonical industrial ETO execution phases in a WBS tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WbsPhase {
    Engineering,
    LongLeadProcurement,
    Fabrication,
    FactoryAcceptanceTest,
    Commissioning,
}

/// Execution lifecycle state of a single [`WbsElement`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WbsStatus {
    Planned,
    Released,
    InProgress,
    Completed,
    Closed,
}

/// Overall lifecycle status of an [`EtoProject`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    Planning,
    Active,
    FatComplete,
    Commissioned,
    Closed,
}

/// Node in a hierarchical Work Breakdown Structure (`WBS`) tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WbsElement {
    pub id: WbsId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<WbsId>,
    pub code: String,
    pub name: String,
    pub phase: WbsPhase,
    pub status: WbsStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responsible_cost_center: Option<CostCenter>,
    pub planned_start: NaiveDate,
    pub planned_finish: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_start: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_finish: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_budget: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub committed_po_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub billed_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub deferred_revenue_balance: Decimal,
    /// Historical functional-currency deferred revenue balance (IAS 21 / ASC 830 non-monetary).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub deferred_revenue_functional_balance: Decimal,
    /// Physical completion percentage in `[0, 100]`.
    #[serde(with = "rust_decimal::serde::str")]
    pub percent_complete: Decimal,
}

impl WbsElement {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<WbsId>,
        parent_id: Option<WbsId>,
        code: impl Into<String>,
        name: impl Into<String>,
        phase: WbsPhase,
        planned_start: NaiveDate,
        planned_finish: NaiveDate,
        planned_budget: Decimal,
    ) -> Self {
        Self {
            id: id.into(),
            parent_id,
            code: code.into(),
            name: name.into(),
            phase,
            status: WbsStatus::Planned,
            responsible_cost_center: None,
            planned_start,
            planned_finish,
            actual_start: None,
            actual_finish: None,
            planned_budget,
            committed_po_cost: Decimal::ZERO,
            actual_cost: Decimal::ZERO,
            billed_revenue: Decimal::ZERO,
            deferred_revenue_balance: Decimal::ZERO,
            deferred_revenue_functional_balance: Decimal::ZERO,
            percent_complete: Decimal::ZERO,
        }
    }

    pub fn with_cost_center(mut self, cc: impl Into<CostCenter>) -> Self {
        self.responsible_cost_center = Some(cc.into());
        self
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.id.as_str().trim().is_empty() {
            return Err(ErpError::Validation("WBS element id cannot be empty".into()));
        }
        if self.planned_finish < self.planned_start {
            return Err(ErpError::Validation(format!(
                "WBS '{}' planned_finish ({}) precedes planned_start ({})",
                self.id, self.planned_finish, self.planned_start
            )));
        }
        if self.planned_budget < Decimal::ZERO
            || self.committed_po_cost < Decimal::ZERO
            || self.actual_cost < Decimal::ZERO
        {
            return Err(ErpError::Validation(format!(
                "WBS '{}' budget/cost values cannot be negative",
                self.id
            )));
        }
        if self.percent_complete < Decimal::ZERO || self.percent_complete > Decimal::from(100) {
            return Err(ErpError::Validation(format!(
                "WBS '{}' percent_complete must be in [0, 100], got {}",
                self.id, self.percent_complete
            )));
        }
        Ok(())
    }
}

/// Complete Engineer-to-Order project aggregate combining hierarchical WBS elements,
/// a [`ProgressiveBom`], and commercial [`BillingMilestone`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EtoProject {
    pub id: String,
    pub root_wbs: WbsId,
    pub name: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: CustomerId,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate_to_functional: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub contract_value: Decimal,
    pub status: ProjectStatus,
    pub planned_start: NaiveDate,
    pub planned_finish: NaiveDate,
    pub elements: BTreeMap<WbsId, WbsElement>,
    pub milestones: Vec<BillingMilestone>,
    pub progressive_bom: ProgressiveBom,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
}

/// Input bundle for creating a new [`EtoProject`].
#[derive(Debug, Clone)]
pub struct CreateEtoProjectInput {
    pub id: String,
    pub root_wbs: WbsId,
    pub name: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: CustomerId,
    pub currency: Currency,
    pub functional_currency: Currency,
    pub fx_rate_to_functional: Decimal,
    pub contract_value: Decimal,
    pub planned_start: NaiveDate,
    pub planned_finish: NaiveDate,
    pub elements: Vec<WbsElement>,
    pub milestones: Vec<BillingMilestone>,
    pub progressive_bom: ProgressiveBom,
    pub git_commit: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WbsProgressUpdatedPayload {
    project_id: String,
    wbs_id: WbsId,
    #[serde(with = "rust_decimal::serde::str")]
    percent_complete: Decimal,
    status: WbsStatus,
    as_of: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WbsCostRecordedPayload {
    project_id: String,
    wbs_id: WbsId,
    #[serde(with = "rust_decimal::serde::str")]
    cost_delta: Decimal,
    reference: String,
    incurred_date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WbsClosedPayload {
    project_id: String,
    closed_by: String,
    closed_date: NaiveDate,
}

impl EtoProject {
    /// Creates a validated [`EtoProject`] with its hierarchical WBS tree, milestones, and
    /// progressive BOM, persisting a `wbs.created` event to `EventStore`.
    pub fn create(
        input: CreateEtoProjectInput,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<Self> {
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &input.company,
            Some(&input.plant),
        )?;
        if input.id.trim().is_empty() {
            return Err(ErpError::Validation("project id cannot be empty".into()));
        }
        let existing_wbs = store.query(&EventFilter {
            company: Some(input.company.clone()),
            aggregate_type: Some("wbs".to_string()),
            aggregate_id: Some(input.root_wbs.as_str().to_string()),
            event_type: Some("wbs.created".to_string()),
            ..Default::default()
        })?;
        if !existing_wbs.is_empty() {
            return Err(ErpError::Validation(format!(
                "duplicate ETO project root_wbs '{}' for company '{}'",
                input.root_wbs, input.company
            )));
        }
        if input.contract_value < Decimal::ZERO {
            return Err(ErpError::Validation(
                "contract_value cannot be negative".into(),
            ));
        }
        if input.fx_rate_to_functional <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "fx_rate_to_functional must be positive".into(),
            ));
        }
        if input.currency == input.functional_currency
            && input.fx_rate_to_functional != Decimal::ONE
        {
            return Err(ErpError::Validation(
                "fx_rate_to_functional must be 1 when project currency equals functional currency"
                    .into(),
            ));
        }
        if input.planned_finish < input.planned_start {
            return Err(ErpError::Validation(
                "project planned_finish cannot precede planned_start".into(),
            ));
        }
        if input.elements.is_empty() {
            return Err(ErpError::Validation(
                "ETO project must contain at least one WBS element".into(),
            ));
        }

        let mut elements = BTreeMap::new();
        for el in input.elements {
            el.validate()?;
            if elements.insert(el.id.clone(), el).is_some() {
                return Err(ErpError::Validation("duplicate WBS element id".into()));
            }
        }
        validate_wbs_tree(&input.root_wbs, &elements)?;

        let mut ms_ids = BTreeSet::new();
        for ms in &input.milestones {
            ms.validate()?;
            if !elements.contains_key(&ms.wbs_id) {
                return Err(ErpError::NotFound(format!(
                    "milestone '{}' references unknown WBS '{}'",
                    ms.milestone_id, ms.wbs_id
                )));
            }
            if !ms_ids.insert(ms.milestone_id.clone()) {
                return Err(ErpError::Validation(format!(
                    "duplicate milestone_id '{}'",
                    ms.milestone_id
                )));
            }
        }

        for line in &input.progressive_bom.lines {
            line.validate()?;
            if !elements.contains_key(&line.wbs_id) {
                return Err(ErpError::NotFound(format!(
                    "progressive BOM line {} references unknown WBS '{}'",
                    line.line_no, line.wbs_id
                )));
            }
        }

        let project = Self {
            id: input.id,
            root_wbs: input.root_wbs,
            name: input.name,
            company: input.company,
            plant: input.plant,
            customer_id: input.customer_id,
            currency: input.currency,
            functional_currency: input.functional_currency,
            fx_rate_to_functional: input.fx_rate_to_functional,
            contract_value: input.contract_value,
            status: ProjectStatus::Active,
            planned_start: input.planned_start,
            planned_finish: input.planned_finish,
            elements,
            milestones: input.milestones,
            progressive_bom: input.progressive_bom,
            git_commit: input.git_commit,
        };

        let mut env = EventEnvelope::new(
            project.company.clone(),
            Some(project.plant.clone()),
            &actor.id,
            writer_id,
            "wbs",
            project.root_wbs.as_str(),
            "wbs.created",
            serde_json::to_value(&project)?,
        );
        if let Some(sha) = &project.git_commit {
            env = env.with_git_commit(sha.clone());
        }
        store.append(&[env])?;
        Ok(project)
    }

    /// Returns direct child WBS elements of `parent_id`, sorted by `code`.
    pub fn children_of(&self, parent_id: &WbsId) -> Vec<&WbsElement> {
        let mut kids: Vec<&WbsElement> = self
            .elements
            .values()
            .filter(|e| e.parent_id.as_ref() == Some(parent_id))
            .collect();
        kids.sort_by(|a, b| a.code.cmp(&b.code).then(a.id.cmp(&b.id)));
        kids
    }

    /// Returns `wbs_id` and all descendant WBS element IDs in breadth-first order.
    pub fn subtree_ids(&self, wbs_id: &WbsId) -> Vec<WbsId> {
        let mut out = Vec::new();
        if !self.elements.contains_key(wbs_id) {
            return out;
        }
        let mut queue = VecDeque::new();
        queue.push_back(wbs_id.clone());
        while let Some(cur) = queue.pop_front() {
            out.push(cur.clone());
            for child in self.children_of(&cur) {
                queue.push_back(child.id.clone());
            }
        }
        out
    }

    /// Rolls up planned budget across `wbs_id` and all its descendants.
    pub fn rollup_planned_budget(&self, wbs_id: &WbsId) -> Decimal {
        self.subtree_ids(wbs_id)
            .iter()
            .filter_map(|id| self.elements.get(id))
            .map(|e| e.planned_budget)
            .sum()
    }

    /// Rolls up open PO commitments across `wbs_id` and all its descendants.
    pub fn rollup_committed_cost(&self, wbs_id: &WbsId) -> Decimal {
        self.subtree_ids(wbs_id)
            .iter()
            .filter_map(|id| self.elements.get(id))
            .map(|e| e.committed_po_cost)
            .sum()
    }

    /// Rolls up actual incurred costs across `wbs_id` and all its descendants.
    pub fn rollup_actual_cost(&self, wbs_id: &WbsId) -> Decimal {
        self.subtree_ids(wbs_id)
            .iter()
            .filter_map(|id| self.elements.get(id))
            .map(|e| e.actual_cost)
            .sum()
    }

    /// Updates physical completion (`0..=100`) and lifecycle status on a WBS element.
    #[allow(clippy::too_many_arguments)]
    pub fn update_wbs_progress(
        &mut self,
        wbs_id: &WbsId,
        percent_complete: Decimal,
        status: WbsStatus,
        as_of: NaiveDate,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &self.company,
            Some(&self.plant),
        )?;
        if percent_complete < Decimal::ZERO || percent_complete > Decimal::from(100) {
            return Err(ErpError::Validation(format!(
                "percent_complete must be in [0, 100], got {percent_complete}"
            )));
        }
        if !self.elements.contains_key(wbs_id) {
            return Err(ErpError::NotFound(format!(
                "WBS '{}' not found on project '{}'",
                wbs_id, self.id
            )));
        }

        let payload = WbsProgressUpdatedPayload {
            project_id: self.id.clone(),
            wbs_id: wbs_id.clone(),
            percent_complete,
            status,
            as_of,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "wbs",
            self.root_wbs.as_str(),
            "wbs.progress_updated",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        let ev = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("wbs.progress_updated not appended".into()))?;

        if let Some(el) = self.elements.get_mut(wbs_id) {
            el.percent_complete = percent_complete;
            el.status = status;
            if el.actual_start.is_none() && percent_complete > Decimal::ZERO {
                el.actual_start = Some(as_of);
            }
            if percent_complete == Decimal::from(100) || status == WbsStatus::Completed {
                el.actual_finish = Some(as_of);
            }
        }
        Ok(ev)
    }

    /// Records direct engineering, fabrication, FAT, or commissioning actual cost on a WBS element.
    #[allow(clippy::too_many_arguments)]
    pub fn record_actual_cost(
        &mut self,
        wbs_id: &WbsId,
        cost_delta: Decimal,
        reference: impl Into<String>,
        incurred_date: NaiveDate,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &self.company,
            Some(&self.plant),
        )?;
        if cost_delta <= Decimal::ZERO {
            return Err(ErpError::Validation("cost_delta must be positive".into()));
        }
        if !self.elements.contains_key(wbs_id) {
            return Err(ErpError::NotFound(format!(
                "WBS '{}' not found on project '{}'",
                wbs_id, self.id
            )));
        }

        let payload = WbsCostRecordedPayload {
            project_id: self.id.clone(),
            wbs_id: wbs_id.clone(),
            cost_delta,
            reference: reference.into(),
            incurred_date,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "wbs",
            self.root_wbs.as_str(),
            "wbs.cost_recorded",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        let ev = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("wbs.cost_recorded not appended".into()))?;

        if let Some(el) = self.elements.get_mut(wbs_id) {
            el.actual_cost += cost_delta;
        }
        Ok(ev)
    }

    /// Convenience delegate computing full project Earned Value metrics as of `as_of`.
    pub fn earned_value(&self, as_of: NaiveDate) -> EarnedValueMetrics {
        earned_value(self, as_of)
    }

    /// Closes an ETO project after all billing milestones are billed and no deferred revenue remains.
    pub fn close(
        &mut self,
        closed_date: NaiveDate,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::PostJournal, &self.company, None)?;
        if self.status == ProjectStatus::Closed {
            return Err(ErpError::Validation(format!(
                "project '{}' is already closed",
                self.id
            )));
        }
        let unbilled: Vec<&str> = self
            .milestones
            .iter()
            .filter(|m| m.status != MilestoneStatus::Billed)
            .map(|m| m.milestone_id.as_str())
            .collect();
        if !unbilled.is_empty() {
            return Err(ErpError::Validation(format!(
                "cannot close project '{}' with unbilled milestones: {}",
                self.id,
                unbilled.join(", ")
            )));
        }
        let remaining_deferred: Decimal = self
            .elements
            .values()
            .map(|e| e.deferred_revenue_balance)
            .sum();
        if !remaining_deferred.is_zero() {
            return Err(ErpError::Validation(format!(
                "cannot close project '{}' with remaining deferred revenue balance ({remaining_deferred})",
                self.id
            )));
        }

        let payload = WbsClosedPayload {
            project_id: self.id.clone(),
            closed_by: actor.id.clone(),
            closed_date,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "wbs",
            self.root_wbs.as_str(),
            "wbs.closed",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        let ev = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("wbs.closed not appended".into()))?;

        self.status = ProjectStatus::Closed;
        for el in self.elements.values_mut() {
            el.status = WbsStatus::Closed;
        }
        Ok(ev)
    }

    /// Deterministically replays an [`EtoProject`] from `wbs.*` events in `EventStore` for `company`.
    pub fn replay_from_store_for_company(
        store: &dyn EventStore,
        company: &CompanyCode,
        root_wbs: &WbsId,
    ) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("wbs".to_string()),
            aggregate_id: Some(root_wbs.as_str().to_string()),
            ..Default::default()
        })?;
        Self::replay_events(events, root_wbs)
    }

    /// Deterministically replays an [`EtoProject`] from `wbs.*` events in `EventStore`.
    pub fn replay_from_store(store: &dyn EventStore, root_wbs: &WbsId) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            aggregate_type: Some("wbs".to_string()),
            aggregate_id: Some(root_wbs.as_str().to_string()),
            ..Default::default()
        })?;
        let companies: BTreeSet<CompanyCode> = events.iter().map(|e| e.company.clone()).collect();
        if companies.len() > 1 {
            let names: Vec<String> = companies.into_iter().map(|c| c.to_string()).collect();
            return Err(ErpError::Validation(format!(
                "ambiguous WBS '{root_wbs}' exists in multiple companies ({}); call replay_from_store_for_company",
                names.join(", ")
            )));
        }
        Self::replay_events(events, root_wbs)
    }

    fn replay_events(events: Vec<EventEnvelope>, root_wbs: &WbsId) -> ErpResult<Self> {
        let mut project_opt: Option<Self> = None;
        for ev in events {
            match ev.event_type.as_str() {
                "wbs.created" => {
                    if project_opt.is_some() {
                        continue;
                    }
                    let Ok(created) = serde_json::from_value::<Self>(ev.payload) else {
                        continue;
                    };
                    if created.root_wbs.as_str() != ev.aggregate_id
                        || created.company != ev.company
                        || ev.plant.as_ref() != Some(&created.plant)
                    {
                        continue;
                    }
                    project_opt = Some(created);
                }
                "wbs.provisional_bom_released" => {
                    let Ok(p) = serde_json::from_value::<ProvisionalBomReleasedPayload>(ev.payload)
                    else {
                        continue;
                    };
                    if let Some(proj) = project_opt.as_mut() {
                        if ev.company != proj.company || ev.plant.as_ref() != Some(&proj.plant) {
                            continue;
                        }
                        for snap in p.released_lines {
                            if let Some(line) = proj.progressive_bom.line_mut(snap.line_no) {
                                line.vendor_id = Some(snap.vendor_id);
                                line.released_po_id = Some(snap.po_id);
                                line.released_po_line_no = Some(snap.po_line_no);
                                line.released_qty = snap.released_qty;
                            }
                        }
                        for (wbs_id, commit) in p.committed_by_wbs {
                            if let Some(el) = proj.elements.get_mut(&wbs_id) {
                                el.committed_po_cost += commit;
                            }
                        }
                    }
                }
                "wbs.q_stock_received" => {
                    let Ok(p) = serde_json::from_value::<QStockReceivedPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(proj) = project_opt.as_mut() {
                        if ev.company != proj.company || ev.plant.as_ref() != Some(&proj.plant) {
                            continue;
                        }
                        if let Some(line_no) = p.bom_line_no
                            && let Some(line) = proj.progressive_bom.line_mut(line_no)
                        {
                            line.received_q_stock_qty += p.received_qty;
                        }
                        if let Some(el) = proj.elements.get_mut(&p.wbs_id) {
                            el.committed_po_cost =
                                (el.committed_po_cost - p.commitment_relieved).max(Decimal::ZERO);
                            el.actual_cost += p.actual_cost_delta;
                        }
                    }
                }
                "wbs.bom_frozen" => {
                    let Ok(p) = serde_json::from_value::<BomFrozenPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(proj) = project_opt.as_mut() {
                        if ev.company != proj.company || ev.plant.as_ref() != Some(&proj.plant) {
                            continue;
                        }
                        for old_no in &p.superseded_line_nos {
                            if let Some(old) = proj.progressive_bom.line_mut(*old_no) {
                                old.maturity = BomLineMaturity::Superseded;
                            }
                        }
                        for line in &mut proj.progressive_bom.lines {
                            if p.frozen_line_nos.contains(&line.line_no)
                                && line.maturity != BomLineMaturity::Superseded
                            {
                                line.maturity = BomLineMaturity::EngineeredFrozen;
                                line.frozen_git_commit = Some(p.git_commit.clone());
                            }
                        }
                        for rep in p.added_lines {
                            if proj.progressive_bom.line(rep.line_no).is_none() {
                                proj.progressive_bom.lines.push(rep);
                            }
                        }
                        proj.progressive_bom.revision = p.revision;
                        proj.progressive_bom.git_commit = Some(p.git_commit.clone());
                        proj.git_commit = Some(p.git_commit);
                    }
                }
                "wbs.progress_updated" => {
                    let Ok(p) = serde_json::from_value::<WbsProgressUpdatedPayload>(ev.payload)
                    else {
                        continue;
                    };
                    if let Some(proj) = project_opt.as_mut()
                        && ev.company == proj.company
                        && ev.plant.as_ref() == Some(&proj.plant)
                        && let Some(el) = proj.elements.get_mut(&p.wbs_id)
                    {
                        el.percent_complete = p.percent_complete;
                        el.status = p.status;
                        if el.actual_start.is_none() && p.percent_complete > Decimal::ZERO {
                            el.actual_start = Some(p.as_of);
                        }
                        if p.percent_complete == Decimal::from(100)
                            || p.status == WbsStatus::Completed
                        {
                            el.actual_finish = Some(p.as_of);
                        }
                    }
                }
                "wbs.cost_recorded" => {
                    let Ok(p) = serde_json::from_value::<WbsCostRecordedPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(proj) = project_opt.as_mut()
                        && ev.company == proj.company
                        && ev.plant.as_ref() == Some(&proj.plant)
                        && let Some(el) = proj.elements.get_mut(&p.wbs_id)
                    {
                        el.actual_cost += p.cost_delta;
                    }
                }
                "wbs.milestone_billed" => {
                    let Ok(p) = serde_json::from_value::<MilestoneBilledPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(proj) = project_opt.as_mut() {
                        if ev.company != proj.company || ev.plant.as_ref() != Some(&proj.plant) {
                            continue;
                        }
                        if let Some(ms) = proj
                            .milestones
                            .iter_mut()
                            .find(|m| m.milestone_id == p.milestone_id)
                        {
                            ms.status = MilestoneStatus::Billed;
                            ms.invoice_id = Some(p.invoice_id);
                            ms.journal_entry_id = Some(p.journal_entry_id);
                            ms.billed_date = Some(p.billed_date);
                        }
                        if let Some(el) = proj.elements.get_mut(&p.wbs_id) {
                            el.billed_revenue += p.recognized_revenue_delta;
                            if p.deferred_revenue_delta > Decimal::ZERO {
                                el.deferred_revenue_balance += p.deferred_revenue_delta;
                                el.deferred_revenue_functional_balance +=
                                    p.deferred_revenue_functional_delta;
                            }
                        }
                        if p.deferred_revenue_delta < Decimal::ZERO {
                            let mut to_drain = -p.deferred_revenue_delta;
                            let mut to_drain_fn = -p.deferred_revenue_functional_delta;
                            if let Some(el) = proj.elements.get_mut(&p.wbs_id) {
                                let take = el.deferred_revenue_balance.min(to_drain);
                                let take_fn = if take == el.deferred_revenue_balance {
                                    el.deferred_revenue_functional_balance
                                } else {
                                    el.deferred_revenue_functional_balance.min(to_drain_fn)
                                };
                                el.deferred_revenue_balance -= take;
                                el.deferred_revenue_functional_balance =
                                    (el.deferred_revenue_functional_balance - take_fn)
                                        .max(Decimal::ZERO);
                                to_drain -= take;
                                to_drain_fn = (to_drain_fn - take_fn).max(Decimal::ZERO);
                            }
                            for el in proj.elements.values_mut() {
                                if to_drain <= Decimal::ZERO {
                                    break;
                                }
                                let take = el.deferred_revenue_balance.min(to_drain);
                                let take_fn = if take == el.deferred_revenue_balance {
                                    el.deferred_revenue_functional_balance
                                } else {
                                    el.deferred_revenue_functional_balance.min(to_drain_fn)
                                };
                                el.deferred_revenue_balance -= take;
                                el.deferred_revenue_functional_balance =
                                    (el.deferred_revenue_functional_balance - take_fn)
                                        .max(Decimal::ZERO);
                                to_drain -= take;
                                to_drain_fn = (to_drain_fn - take_fn).max(Decimal::ZERO);
                            }
                        }
                    }
                }
                "wbs.deferred_revenue_released" => {
                    let Ok(p) = serde_json::from_value::<DeferredReleasedPayload>(ev.payload)
                    else {
                        continue;
                    };
                    if let Some(proj) = project_opt.as_mut()
                        && ev.company == proj.company
                        && ev.plant.as_ref() == Some(&proj.plant)
                        && let Some(el) = proj.elements.get_mut(&p.wbs_id)
                    {
                        el.deferred_revenue_balance -= p.amount;
                        el.deferred_revenue_functional_balance =
                            (el.deferred_revenue_functional_balance - p.functional_amount)
                                .max(Decimal::ZERO);
                        el.billed_revenue += p.amount;
                    }
                }
                "wbs.closed" => {
                    let Ok(_p) = serde_json::from_value::<WbsClosedPayload>(ev.payload) else {
                        continue;
                    };
                    if let Some(proj) = project_opt.as_mut() {
                        if ev.company != proj.company || ev.plant.as_ref() != Some(&proj.plant) {
                            continue;
                        }
                        proj.status = ProjectStatus::Closed;
                        for el in proj.elements.values_mut() {
                            el.status = WbsStatus::Closed;
                        }
                    }
                }
                _ => {}
            }
        }

        project_opt.ok_or_else(|| {
            ErpError::NotFound(format!("ETO project root WBS '{root_wbs}' not found in store"))
        })
    }
}

fn validate_wbs_tree(root_wbs: &WbsId, elements: &BTreeMap<WbsId, WbsElement>) -> ErpResult<()> {
    let Some(root) = elements.get(root_wbs) else {
        return Err(ErpError::Validation(format!(
            "root WBS '{}' is missing from elements",
            root_wbs
        )));
    };
    if root.parent_id.is_some() {
        return Err(ErpError::Validation(format!(
            "root WBS '{}' must not have a parent_id",
            root_wbs
        )));
    }
    for el in elements.values() {
        if let Some(parent) = &el.parent_id {
            if !elements.contains_key(parent) {
                return Err(ErpError::Validation(format!(
                    "WBS '{}' references unknown parent '{}'",
                    el.id, parent
                )));
            }
            if parent == &el.id {
                return Err(ErpError::Validation(format!(
                    "WBS '{}' cannot be its own parent",
                    el.id
                )));
            }
        } else if &el.id != root_wbs {
            return Err(ErpError::Validation(format!(
                "non-root WBS '{}' must specify a parent_id",
                el.id
            )));
        }
    }
    // Verify every element is reachable from root_wbs (acyclic single-rooted tree).
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(root_wbs.clone());
    while let Some(cur) = queue.pop_front() {
        if !visited.insert(cur.clone()) {
            return Err(ErpError::Validation(format!(
                "cycle detected in WBS tree at '{}'",
                cur
            )));
        }
        for el in elements.values() {
            if el.parent_id.as_ref() == Some(&cur) {
                queue.push_back(el.id.clone());
            }
        }
    }
    if visited.len() != elements.len() {
        return Err(ErpError::Validation(
            "WBS hierarchy contains disconnected elements or a cycle".into(),
        ));
    }
    Ok(())
}

/// Convenience helper for initializing an empty progressive BOM for a project.
pub fn empty_progressive_bom(project_id: impl Into<String>) -> ProgressiveBom {
    ProgressiveBom::new(project_id, Revision::from("01"))
}
