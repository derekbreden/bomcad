use std::collections::BTreeMap;

use bomcad_erp_core::{
    accounts, Actor, Authorizer, CompanyCode, CostCenter, Currency, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventStore, FiscalPeriod, JournalEntry, JournalLine, PartId,
    Permission, PlantId, Qty, Revision, WbsId,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use crate::routing::{Routing, RoutingId};
use crate::work_center::{WorkCenter, WorkCenterId};
use crate::work_order::{
    ComponentReservation, KitIssueLine, OperationConfirmation, OperationConfirmationInput,
    WorkOrder, WorkOrderId, WorkOrderStatus,
};

/// Input payload to create a new planned [`WorkOrder`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWorkOrderInput {
    pub id: WorkOrderId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub revision: Revision,
    pub planned_qty: Qty,
    pub routing_id: RoutingId,
    pub wbs_id: Option<WbsId>,
    pub currency: Currency,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub fx_rate: Decimal,
    /// Optional explicit standard unit cost; if `None`, computed automatically from reservations + routing!
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard_unit_cost: Option<Decimal>,
    pub planned_start: NaiveDate,
    pub planned_due: NaiveDate,
    pub git_commit: Option<String>,
    pub reservations: Vec<ComponentReservation>,
}

/// Input payload to complete a [`WorkOrder`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteOrderInput {
    #[serde(with = "rust_decimal::serde::str")]
    pub good_qty: Decimal,
    pub completion_date: NaiveDate,
    #[serde(default = "default_true")]
    pub backflush_remaining: bool,
}

fn default_true() -> bool {
    true
}

/// Result returned by every state-mutating shop-floor operation.
#[derive(Debug, Clone)]
pub struct WorkOrderOutcome {
    pub order: WorkOrder,
    pub journal_entries: Vec<JournalEntry>,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoCreatedPayload {
    order: WorkOrder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoReleasedPayload {
    work_order_id: WorkOrderId,
    release_date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoKittedPayload {
    work_order_id: WorkOrderId,
    issue_date: NaiveDate,
    issued_lines: Vec<IssuedComponentRecord>,
    #[serde(with = "rust_decimal::serde::str")]
    total_material_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    total_functional_cost: Decimal,
    journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IssuedComponentRecord {
    part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    line_cost: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoOperationConfirmedPayload {
    work_order_id: WorkOrderId,
    confirmation: OperationConfirmation,
    #[serde(with = "rust_decimal::serde::str")]
    functional_wip_delta: Decimal,
    journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoScrappedPayload {
    work_order_id: WorkOrderId,
    seq: u32,
    #[serde(with = "rust_decimal::serde::str")]
    scrap_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    scrap_cost: Decimal,
    reason: Option<String>,
    date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoCompletedPayload {
    work_order_id: WorkOrderId,
    #[serde(with = "rust_decimal::serde::str")]
    good_qty: Decimal,
    completion_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    fg_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    usage_variance: Decimal,
    journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WoClosedPayload {
    work_order_id: WorkOrderId,
    close_date: NaiveDate,
}

/// Shop-floor Operations Engine managing work centers, routings, work orders,
/// balanced WIP/Labor/Overhead/Variance journal entries, and `wo.*` event sourcing.
#[derive(Debug, Default)]
pub struct OpsEngine {
    pub writer_id: String,
    work_centers: BTreeMap<WorkCenterId, WorkCenter>,
    routings: BTreeMap<RoutingId, Routing>,
    orders: BTreeMap<WorkOrderId, WorkOrder>,
    journal_seq: u64,
}

impl OpsEngine {
    pub fn new(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
            work_centers: BTreeMap::new(),
            routings: BTreeMap::new(),
            orders: BTreeMap::new(),
            journal_seq: 0,
        }
    }

    pub fn register_work_center(&mut self, wc: WorkCenter) -> ErpResult<()> {
        wc.validate()?;
        self.work_centers.insert(wc.id.clone(), wc);
        Ok(())
    }

    pub fn register_routing(&mut self, routing: Routing) -> ErpResult<()> {
        routing.validate()?;
        for op in &routing.operations {
            if !self.work_centers.contains_key(&op.work_center_id) {
                return Err(ErpError::NotFound(format!(
                    "work center '{}' not registered for routing '{}' op {}",
                    op.work_center_id, routing.id, op.seq
                )));
            }
        }
        self.routings.insert(routing.id.clone(), routing);
        Ok(())
    }

    pub fn work_center(&self, id: &WorkCenterId) -> Option<&WorkCenter> {
        self.work_centers.get(id)
    }

    pub fn work_centers(&self) -> &BTreeMap<WorkCenterId, WorkCenter> {
        &self.work_centers
    }

    pub fn routing(&self, id: &RoutingId) -> Option<&Routing> {
        self.routings.get(id)
    }

    pub fn routings(&self) -> &BTreeMap<RoutingId, Routing> {
        &self.routings
    }

    pub fn work_order(&self, id: &WorkOrderId) -> Option<&WorkOrder> {
        self.orders.get(id)
    }

    pub fn work_orders(&self) -> &BTreeMap<WorkOrderId, WorkOrder> {
        &self.orders
    }

    fn next_journal_id(&mut self, wo_id: &WorkOrderId, suffix: &str) -> String {
        self.journal_seq += 1;
        format!("JE-{}-{}-{:04}", wo_id, suffix, self.journal_seq)
    }

    fn round_ccy(amount: Decimal, currency: Currency) -> Decimal {
        amount.round_dp_with_strategy(currency.minor_units(), RoundingStrategy::MidpointNearestEven)
    }

    fn inventory_material_account(wbs: &Option<WbsId>) -> &'static str {
        if wbs.is_some() {
            accounts::INVENTORY_Q_STOCK
        } else {
            accounts::INVENTORY_RAW
        }
    }

    fn inventory_fg_account(wbs: &Option<WbsId>) -> &'static str {
        if wbs.is_some() {
            accounts::INVENTORY_Q_STOCK
        } else {
            accounts::INVENTORY_FG
        }
    }

    /// Creates a new `Planned` work order and appends `wo.created` into `store`.
    pub fn create_work_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: CreateWorkOrderInput,
    ) -> ErpResult<WorkOrderOutcome> {
        Authorizer::check(actor, Permission::WriteDraft, &input.company, Some(&input.plant))?;
        if self.orders.contains_key(&input.id) {
            return Err(ErpError::Validation(format!(
                "work order '{}' already exists",
                input.id
            )));
        }
        if input.planned_qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "work order planned_qty must be positive".into(),
            ));
        }
        if input.fx_rate <= Decimal::ZERO {
            return Err(ErpError::Validation("fx_rate must be positive".into()));
        }
        if input.planned_due < input.planned_start {
            return Err(ErpError::Validation(
                "planned_due cannot precede planned_start".into(),
            ));
        }
        let routing = self.routings.get(&input.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", input.routing_id))
        })?;

        let standard_unit_cost = match input.standard_unit_cost {
            Some(c) => {
                if c < Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "standard_unit_cost cannot be negative".into(),
                    ));
                }
                c
            }
            None => {
                let mat_total: Decimal = input.reservations.iter().map(|r| r.planned_cost()).sum();
                let (lab_total, mach_total) = routing.planned_conversion_cost(
                    input.planned_qty.value,
                    &self.work_centers,
                    input.currency,
                )?;
                let total_std = mat_total + lab_total + mach_total;
                Self::round_ccy(total_std / input.planned_qty.value, input.currency)
            }
        };

        let order = WorkOrder {
            id: input.id.clone(),
            company: input.company.clone(),
            plant: input.plant.clone(),
            part_id: input.part_id,
            revision: input.revision,
            planned_qty: input.planned_qty,
            completed_qty: Decimal::ZERO,
            scrapped_qty: Decimal::ZERO,
            status: WorkOrderStatus::Planned,
            routing_id: input.routing_id,
            wbs_id: input.wbs_id,
            currency: input.currency,
            functional_currency: input.functional_currency,
            fx_rate: input.fx_rate,
            standard_unit_cost,
            planned_start: input.planned_start,
            planned_due: input.planned_due,
            actual_start: None,
            actual_finish: None,
            git_commit: input.git_commit.clone(),
            reservations: input.reservations,
            confirmations: Vec::new(),
            wip_material_cost: Decimal::ZERO,
            wip_labor_cost: Decimal::ZERO,
            wip_machine_cost: Decimal::ZERO,
            wip_scrapped_cost: Decimal::ZERO,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        };

        let mut ev = EventEnvelope::new(
            order.company.clone(),
            Some(order.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            order.id.as_str(),
            "wo.created",
            serde_json::to_value(WoCreatedPayload {
                order: order.clone(),
            })?,
        );
        if let Some(sha) = &order.git_commit {
            ev = ev.with_git_commit(sha.clone());
        }
        let appended = store.append(&[ev])?;
        self.orders.insert(order.id.clone(), order.clone());

        Ok(WorkOrderOutcome {
            order,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Transitions a `Planned` work order to `Released` and appends `wo.released`.
    pub fn release_work_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        release_date: NaiveDate,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &order.company,
            Some(&order.plant),
        )?;
        if order.status != WorkOrderStatus::Planned {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' must be Planned to release, got {:?}",
                order.status
            )));
        }

        let mut updated = order.clone();
        updated.status = WorkOrderStatus::Released;

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.released",
            serde_json::to_value(WoReleasedPayload {
                work_order_id: updated.id.clone(),
                release_date,
            })?,
        );
        let appended = store.append(&[ev])?;
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Issues reserved components to WIP (`DR 1310 WIP / CR 1300 Raw or 1330 Q-Stock`),
    /// transitions `Released -> Kitted`, and appends `wo.kitted`.
    ///
    /// Pass `lines: None` to issue all remaining non-backflush reservations, or `Some(lines)`
    /// for explicit/partial/over-issue kitting.
    pub fn issue_kit(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        issue_date: NaiveDate,
        lines: Option<Vec<KitIssueLine>>,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        if !matches!(
            order.status,
            WorkOrderStatus::Released | WorkOrderStatus::Kitted | WorkOrderStatus::InProgress
        ) {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' cannot be kitted in status {:?}",
                order.status
            )));
        }

        let mut updated = order.clone();
        let issue_plan: Vec<KitIssueLine> = match lines {
            Some(explicit) => explicit,
            None => updated
                .reservations
                .iter()
                .filter(|r| !r.backflush && r.remaining_qty() > Decimal::ZERO)
                .map(|r| KitIssueLine {
                    part_id: r.part_id.clone(),
                    qty: r.remaining_qty(),
                    actual_unit_cost: None,
                })
                .collect(),
        };

        let mut issued_records = Vec::new();
        let mut cr_lines = Vec::new();
        let mut total_tx = Decimal::ZERO;
        let mut total_fn = Decimal::ZERO;
        let mat_acct = Self::inventory_material_account(&updated.wbs_id);

        for line in issue_plan {
            if line.qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "kit issue qty for '{}' must be positive",
                    line.part_id
                )));
            }
            let res = updated
                .reservations
                .iter_mut()
                .find(|r| r.part_id == line.part_id)
                .ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "component '{}' is not reserved on work order '{}'",
                        line.part_id, updated.id
                    ))
                })?;
            let unit_cost = line.actual_unit_cost.unwrap_or(res.unit_standard_cost);
            if unit_cost < Decimal::ZERO {
                return Err(ErpError::Validation(
                    "component unit cost cannot be negative".into(),
                ));
            }
            res.issued_qty += line.qty;
            let line_tx = Self::round_ccy(line.qty * unit_cost, updated.currency);
            let cr = JournalLine::credit(
                mat_acct,
                line_tx,
                updated.currency,
                format!("Kit issue {} ({}) to {}", line.part_id, line.qty, updated.id),
            )
            .with_functional(updated.functional_currency, updated.fx_rate)
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(line.part_id.clone()), None);

            total_tx += line_tx;
            total_fn += cr.functional_credit;
            if line_tx > Decimal::ZERO {
                cr_lines.push(cr);
            }
            issued_records.push(IssuedComponentRecord {
                part_id: line.part_id,
                qty: line.qty,
                unit_cost,
                line_cost: line_tx,
            });
        }

        if updated.status == WorkOrderStatus::Released {
            updated.status = WorkOrderStatus::Kitted;
        }
        updated.wip_material_cost += total_tx;
        updated.wip_functional_balance += total_fn;

        let mut journal_entries = Vec::new();
        let je_id = if total_tx > Decimal::ZERO {
            let je_id = self.next_journal_id(&updated.id, "KIT");
            let mut dr = JournalLine::debit(
                accounts::INVENTORY_WIP,
                total_tx,
                updated.currency,
                format!("WIP material kit issue for {}", updated.id),
            )
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            dr.functional_currency = updated.functional_currency;
            dr.functional_debit = total_fn;

            let mut je_lines = Vec::with_capacity(1 + cr_lines.len());
            je_lines.push(dr);
            je_lines.extend(cr_lines);

            let je = JournalEntry {
                id: je_id.clone(),
                company: updated.company.clone(),
                posting_date: issue_date,
                document_date: issue_date,
                period: FiscalPeriod::from_date(issue_date),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            journal_entries.push(je);
            Some(je_id)
        } else {
            None
        };

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.kitted",
            serde_json::to_value(WoKittedPayload {
                work_order_id: updated.id.clone(),
                issue_date,
                issued_lines: issued_records,
                total_material_cost: total_tx,
                total_functional_cost: total_fn,
                journal_entry_id: je_id,
            })?,
        );
        if let Some(je) = journal_entries.first_mut() {
            je.source_event_id = Some(ev.id);
        }
        let appended = store.append(&[ev])?;
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries,
            events: appended,
        })
    }

    /// Confirms actual setup/run/labor/machine minutes and optional scrap on an operation.
    /// Generates balanced WIP/Labor/Overhead/Scrap `JournalEntry`, transitions to `InProgress`,
    /// and emits `wo.operation_confirmed` (plus `wo.scrapped` when `scrap_qty > 0`).
    pub fn confirm_operation(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        input: OperationConfirmationInput,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        if !matches!(
            order.status,
            WorkOrderStatus::Released | WorkOrderStatus::Kitted | WorkOrderStatus::InProgress
        ) {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' cannot confirm operations in status {:?}",
                order.status
            )));
        }
        if input.actual_setup_minutes < Decimal::ZERO
            || input.actual_run_minutes < Decimal::ZERO
            || input.actual_labor_minutes < Decimal::ZERO
            || input.actual_machine_minutes < Decimal::ZERO
            || input.good_qty < Decimal::ZERO
            || input.scrap_qty < Decimal::ZERO
        {
            return Err(ErpError::Validation(
                "confirmation durations and quantities must be non-negative".into(),
            ));
        }

        let routing = self.routings.get(&order.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", order.routing_id))
        })?;
        let op = routing.operation(input.seq).ok_or_else(|| {
            ErpError::NotFound(format!(
                "operation seq {} not found on routing '{}'",
                input.seq, routing.id
            ))
        })?;
        let wc = self.work_centers.get(&op.work_center_id).ok_or_else(|| {
            ErpError::NotFound(format!("work center '{}' not found", op.work_center_id))
        })?;

        let labor_cost = WorkCenter::cost_for_minutes(
            input.actual_labor_minutes,
            wc.labor_rate_per_hr,
            order.currency,
        );
        let machine_cost = WorkCenter::cost_for_minutes(
            input.actual_machine_minutes,
            wc.machine_rate_per_hr,
            order.currency,
        );
        let scrap_cost = if input.scrap_qty > Decimal::ZERO {
            Self::round_ccy(input.scrap_qty * order.standard_unit_cost, order.currency)
        } else {
            Decimal::ZERO
        };

        let mut updated = order.clone();
        updated.status = WorkOrderStatus::InProgress;
        if updated.actual_start.is_none() {
            updated.actual_start = Some(input.confirmed_at);
        }
        updated.scrapped_qty += input.scrap_qty;
        updated.wip_labor_cost += labor_cost;
        updated.wip_machine_cost += machine_cost;
        updated.wip_scrapped_cost += scrap_cost;

        let confirmation = OperationConfirmation {
            seq: input.seq,
            work_center_id: wc.id.clone(),
            actual_setup_minutes: input.actual_setup_minutes,
            actual_run_minutes: input.actual_run_minutes,
            actual_labor_minutes: input.actual_labor_minutes,
            actual_machine_minutes: input.actual_machine_minutes,
            good_qty: input.good_qty,
            scrap_qty: input.scrap_qty,
            scrap_reason: input.scrap_reason.clone(),
            labor_cost,
            machine_cost,
            scrap_cost,
            confirmed_at: input.confirmed_at,
            operator_id: actor.id.clone(),
        };
        updated.confirmations.push(confirmation.clone());

        let mut je_lines = Vec::new();
        let mut fn_wip_delta = Decimal::ZERO;
        let cc: Option<CostCenter> = wc.cost_center.clone();

        if labor_cost > Decimal::ZERO {
            let dr = JournalLine::debit(
                accounts::INVENTORY_WIP,
                labor_cost,
                updated.currency,
                format!("Direct labor applied op {} on {}", input.seq, updated.id),
            )
            .with_functional(updated.functional_currency, updated.fx_rate)
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let mut cr = JournalLine::credit(
                accounts::DIRECT_LABOR_APPLIED,
                labor_cost,
                updated.currency,
                format!("Direct labor applied ({} min) on {}", input.actual_labor_minutes, wc.id),
            )
            .with_functional(updated.functional_currency, updated.fx_rate)
            .with_wbs(updated.wbs_id.clone());
            cr.cost_center = cc.clone();
            fn_wip_delta += dr.functional_debit;
            je_lines.push(dr);
            je_lines.push(cr);
        }

        if machine_cost > Decimal::ZERO {
            let dr = JournalLine::debit(
                accounts::INVENTORY_WIP,
                machine_cost,
                updated.currency,
                format!("Machine overhead applied op {} on {}", input.seq, updated.id),
            )
            .with_functional(updated.functional_currency, updated.fx_rate)
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let mut cr = JournalLine::credit(
                accounts::MACHINE_OVERHEAD_APPLIED,
                machine_cost,
                updated.currency,
                format!(
                    "Machine overhead applied ({} min) on {}",
                    input.actual_machine_minutes, wc.id
                ),
            )
            .with_functional(updated.functional_currency, updated.fx_rate)
            .with_wbs(updated.wbs_id.clone());
            cr.cost_center = cc;
            fn_wip_delta += dr.functional_debit;
            je_lines.push(dr);
            je_lines.push(cr);
        }

        if scrap_cost > Decimal::ZERO {
            let dr = JournalLine::debit(
                accounts::SCRAP_CYCLE_VARIANCE,
                scrap_cost,
                updated.currency,
                format!(
                    "Scrap variance ({} units) op {} on {}",
                    input.scrap_qty, input.seq, updated.id
                ),
            )
            .with_functional(updated.functional_currency, updated.fx_rate)
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            let cr = JournalLine::credit(
                accounts::INVENTORY_WIP,
                scrap_cost,
                updated.currency,
                format!("Scrap relieved from WIP op {} on {}", input.seq, updated.id),
            )
            .with_functional(updated.functional_currency, updated.fx_rate)
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            fn_wip_delta -= cr.functional_credit;
            je_lines.push(dr);
            je_lines.push(cr);
        }

        updated.wip_functional_balance += fn_wip_delta;

        let mut journal_entries = Vec::new();
        let je_id = if !je_lines.is_empty() {
            let id = self.next_journal_id(&updated.id, &format!("OP{}", input.seq));
            let je = JournalEntry {
                id: id.clone(),
                company: updated.company.clone(),
                posting_date: input.confirmed_at,
                document_date: input.confirmed_at,
                period: FiscalPeriod::from_date(input.confirmed_at),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            journal_entries.push(je);
            Some(id)
        } else {
            None
        };

        let mut events_to_append = Vec::new();
        let confirm_ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.operation_confirmed",
            serde_json::to_value(WoOperationConfirmedPayload {
                work_order_id: updated.id.clone(),
                confirmation,
                functional_wip_delta: fn_wip_delta,
                journal_entry_id: je_id,
            })?,
        );
        if let Some(je) = journal_entries.first_mut() {
            je.source_event_id = Some(confirm_ev.id);
        }
        events_to_append.push(confirm_ev);

        if input.scrap_qty > Decimal::ZERO {
            let scrap_ev = EventEnvelope::new(
                updated.company.clone(),
                Some(updated.plant.clone()),
                actor.id.clone(),
                self.writer_id.clone(),
                "wo",
                updated.id.as_str(),
                "wo.scrapped",
                serde_json::to_value(WoScrappedPayload {
                    work_order_id: updated.id.clone(),
                    seq: input.seq,
                    scrap_qty: input.scrap_qty,
                    scrap_cost,
                    reason: input.scrap_reason,
                    date: input.confirmed_at,
                })?,
            );
            events_to_append.push(scrap_ev);
        }

        let appended = store.append(&events_to_append)?;
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries,
            events: appended,
        })
    }

    /// Completes a work order, optionally backflushing any remaining `backflush: true` components,
    /// receiving finished goods into `1320 INVENTORY_FG` (or `1330 INVENTORY_Q_STOCK` for WBS),
    /// clearing WIP (`1310`) to zero, and posting manufacturing usage variance (`5110`).
    pub fn complete_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        input: CompleteOrderInput,
    ) -> ErpResult<WorkOrderOutcome> {
        let mut all_journals = Vec::new();
        let mut all_events = Vec::new();

        // Optional backflush of remaining `backflush: true` components before FG receipt.
        if input.backflush_remaining {
            let bf_lines: Vec<KitIssueLine> = {
                let order = self.orders.get(work_order_id).ok_or_else(|| {
                    ErpError::NotFound(format!("work order '{work_order_id}' not found"))
                })?;
                order
                    .reservations
                    .iter()
                    .filter(|r| r.backflush && r.remaining_qty() > Decimal::ZERO)
                    .map(|r| KitIssueLine {
                        part_id: r.part_id.clone(),
                        qty: r.remaining_qty(),
                        actual_unit_cost: None,
                    })
                    .collect()
            };
            if !bf_lines.is_empty() {
                let bf_out = self.issue_kit(
                    store,
                    actor,
                    work_order_id,
                    input.completion_date,
                    Some(bf_lines),
                )?;
                all_journals.extend(bf_out.journal_entries);
                all_events.extend(bf_out.events);
            }
        }

        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(actor, Permission::PostStock, &order.company, Some(&order.plant))?;
        if !matches!(
            order.status,
            WorkOrderStatus::Released | WorkOrderStatus::Kitted | WorkOrderStatus::InProgress
        ) {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' cannot be completed in status {:?}",
                order.status
            )));
        }
        if input.good_qty < Decimal::ZERO {
            return Err(ErpError::Validation(
                "good_qty must be non-negative".into(),
            ));
        }

        let mut updated = order.clone();
        let fg_tx = Self::round_ccy(input.good_qty * updated.standard_unit_cost, updated.currency);
        let fg_fn = Self::round_ccy(fg_tx * updated.fx_rate, updated.functional_currency);

        let wip_tx = updated.current_wip_balance();
        let wip_fn = updated.wip_functional_balance;

        let variance_tx = wip_tx - fg_tx;
        let variance_fn = wip_fn - fg_fn;

        let fg_acct = Self::inventory_fg_account(&updated.wbs_id);
        let mut lines = Vec::new();

        // 1. Finished Goods receipt (DR 1320 / 1330)
        if fg_tx > Decimal::ZERO || fg_fn > Decimal::ZERO {
            let mut fg_line = JournalLine::debit(
                fg_acct,
                fg_tx,
                updated.currency,
                format!("FG receipt ({} {}) from {}", input.good_qty, updated.planned_qty.unit, updated.id),
            )
            .with_wbs(updated.wbs_id.clone())
            .with_part(Some(updated.part_id.clone()), None);
            fg_line.functional_currency = updated.functional_currency;
            fg_line.functional_debit = fg_fn;
            lines.push(fg_line);
        }

        // 2. Relieve remaining WIP balance to exact zero in both tx & functional currencies
        Self::push_signed_line(
            &mut lines,
            accounts::INVENTORY_WIP,
            -wip_tx,
            -wip_fn,
            updated.currency,
            updated.functional_currency,
            &updated.wbs_id,
            Some(updated.part_id.clone()),
            &format!("WIP clearance on completion of {}", updated.id),
        );

        // 3. Post Manufacturing Usage / Efficiency Variance (5110)
        Self::push_signed_line(
            &mut lines,
            accounts::MFG_USAGE_VARIANCE,
            variance_tx,
            variance_fn,
            updated.currency,
            updated.functional_currency,
            &updated.wbs_id,
            Some(updated.part_id.clone()),
            &format!("Mfg usage/rate variance on {}", updated.id),
        );

        updated.completed_qty += input.good_qty;
        updated.actual_finish = Some(input.completion_date);
        updated.status = WorkOrderStatus::Completed;
        updated.wip_completed_fg_cost += fg_tx;
        updated.variance_posted += variance_tx;
        updated.wip_functional_balance = Decimal::ZERO;

        let je_id = if !lines.is_empty() {
            let id = self.next_journal_id(&updated.id, "CMP");
            let je = JournalEntry {
                id: id.clone(),
                company: updated.company.clone(),
                posting_date: input.completion_date,
                document_date: input.completion_date,
                period: FiscalPeriod::from_date(input.completion_date),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines,
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            all_journals.push(je);
            Some(id)
        } else {
            None
        };

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.completed",
            serde_json::to_value(WoCompletedPayload {
                work_order_id: updated.id.clone(),
                good_qty: input.good_qty,
                completion_date: input.completion_date,
                fg_value: fg_tx,
                usage_variance: variance_tx,
                journal_entry_id: je_id,
            })?,
        );
        if let Some(je) = all_journals.last_mut() {
            if je.source_event_id.is_none() {
                je.source_event_id = Some(ev.id);
            }
        }
        let appended = store.append(&[ev])?;
        all_events.extend(appended);
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries: all_journals,
            events: all_events,
        })
    }

    /// Closes a `Completed` work order after verifying WIP has settled to zero, emitting `wo.closed`.
    pub fn close_order(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        close_date: NaiveDate,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check(
            actor,
            Permission::ReleaseProduction,
            &order.company,
            Some(&order.plant),
        )?;
        if order.status != WorkOrderStatus::Completed {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' must be Completed before closing, got {:?}",
                order.status
            )));
        }
        if !order.current_wip_balance().is_zero() || !order.wip_functional_balance.is_zero() {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' has unsettled WIP balance ({} tx / {} fn)",
                order.current_wip_balance(),
                order.wip_functional_balance
            )));
        }

        let mut updated = order.clone();
        updated.status = WorkOrderStatus::Closed;

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.closed",
            serde_json::to_value(WoClosedPayload {
                work_order_id: updated.id.clone(),
                close_date,
            })?,
        );
        let appended = store.append(&[ev])?;
        self.orders.insert(updated.id.clone(), updated.clone());

        Ok(WorkOrderOutcome {
            order: updated,
            journal_entries: Vec::new(),
            events: appended,
        })
    }

    /// Rebuilds all work order states deterministically by replaying `wo.*` events from `store`.
    pub fn replay_orders_from_store(
        &mut self,
        store: &dyn EventStore,
        company: Option<&CompanyCode>,
    ) -> ErpResult<usize> {
        let events = store.query(&EventFilter {
            company: company.cloned(),
            aggregate_type: Some("wo".into()),
            ..Default::default()
        })?;
        self.orders.clear();
        for ev in &events {
            match ev.event_type.as_str() {
                "wo.created" => {
                    let p: WoCreatedPayload = serde_json::from_value(ev.payload.clone())?;
                    self.orders.insert(p.order.id.clone(), p.order);
                }
                "wo.released" => {
                    let p: WoReleasedPayload = serde_json::from_value(ev.payload.clone())?;
                    if let Some(o) = self.orders.get_mut(&p.work_order_id) {
                        o.status = WorkOrderStatus::Released;
                    }
                }
                "wo.kitted" => {
                    let p: WoKittedPayload = serde_json::from_value(ev.payload.clone())?;
                    if let Some(o) = self.orders.get_mut(&p.work_order_id) {
                        for line in p.issued_lines {
                            if let Some(res) =
                                o.reservations.iter_mut().find(|r| r.part_id == line.part_id)
                            {
                                res.issued_qty += line.qty;
                            }
                        }
                        if o.status == WorkOrderStatus::Released {
                            o.status = WorkOrderStatus::Kitted;
                        }
                        o.wip_material_cost += p.total_material_cost;
                        o.wip_functional_balance += p.total_functional_cost;
                    }
                }
                "wo.operation_confirmed" => {
                    let p: WoOperationConfirmedPayload =
                        serde_json::from_value(ev.payload.clone())?;
                    if let Some(o) = self.orders.get_mut(&p.work_order_id) {
                        o.status = WorkOrderStatus::InProgress;
                        if o.actual_start.is_none() {
                            o.actual_start = Some(p.confirmation.confirmed_at);
                        }
                        o.scrapped_qty += p.confirmation.scrap_qty;
                        o.wip_labor_cost += p.confirmation.labor_cost;
                        o.wip_machine_cost += p.confirmation.machine_cost;
                        o.wip_scrapped_cost += p.confirmation.scrap_cost;
                        o.wip_functional_balance += p.functional_wip_delta;
                        o.confirmations.push(p.confirmation);
                    }
                }
                "wo.scrapped" => {
                    // Scrap accounting is applied on wo.operation_confirmed; wo.scrapped is the audit/analytics event.
                }
                "wo.completed" => {
                    let p: WoCompletedPayload = serde_json::from_value(ev.payload.clone())?;
                    if let Some(o) = self.orders.get_mut(&p.work_order_id) {
                        o.completed_qty += p.good_qty;
                        o.actual_finish = Some(p.completion_date);
                        o.status = WorkOrderStatus::Completed;
                        o.wip_completed_fg_cost += p.fg_value;
                        o.variance_posted += p.usage_variance;
                        o.wip_functional_balance = Decimal::ZERO;
                    }
                }
                "wo.closed" => {
                    let p: WoClosedPayload = serde_json::from_value(ev.payload.clone())?;
                    if let Some(o) = self.orders.get_mut(&p.work_order_id) {
                        o.status = WorkOrderStatus::Closed;
                    }
                }
                _ => {}
            }
        }
        Ok(self.orders.len())
    }

    /// Emits positive-only debit/credit line(s) for a signed `(tx, fn)` posting
    /// (positive = Debit, negative = Credit), safely handling rare 1-cent FX rounding sign splits.
    #[allow(clippy::too_many_arguments)]
    fn push_signed_line(
        lines: &mut Vec<JournalLine>,
        account: &str,
        signed_tx: Decimal,
        signed_fn: Decimal,
        tx_ccy: Currency,
        fn_ccy: Currency,
        wbs: &Option<WbsId>,
        part_id: Option<PartId>,
        memo: &str,
    ) {
        if signed_tx.is_zero() && signed_fn.is_zero() {
            return;
        }
        let same_sign_dr = signed_tx >= Decimal::ZERO && signed_fn >= Decimal::ZERO;
        let same_sign_cr = signed_tx <= Decimal::ZERO && signed_fn <= Decimal::ZERO;
        if same_sign_dr {
            let mut l = JournalLine::debit(account, signed_tx, tx_ccy, memo)
                .with_wbs(wbs.clone())
                .with_part(part_id, None);
            l.functional_currency = fn_ccy;
            l.functional_debit = signed_fn;
            lines.push(l);
        } else if same_sign_cr {
            let mut l = JournalLine::credit(account, signed_tx.abs(), tx_ccy, memo)
                .with_wbs(wbs.clone())
                .with_part(part_id, None);
            l.functional_currency = fn_ccy;
            l.functional_credit = signed_fn.abs();
            lines.push(l);
        } else {
            // Opposite signs between tx and fn (can happen only on sub-cent FX rounding boundary).
            if !signed_tx.is_zero() {
                let mut l = if signed_tx > Decimal::ZERO {
                    JournalLine::debit(account, signed_tx, tx_ccy, memo)
                } else {
                    JournalLine::credit(account, signed_tx.abs(), tx_ccy, memo)
                }
                .with_wbs(wbs.clone())
                .with_part(part_id.clone(), None);
                l.functional_currency = fn_ccy;
                l.functional_debit = Decimal::ZERO;
                l.functional_credit = Decimal::ZERO;
                lines.push(l);
            }
            if !signed_fn.is_zero() {
                let mut l = JournalLine::debit(account, Decimal::ZERO, tx_ccy, format!("{memo} (FX rounding)"))
                    .with_wbs(wbs.clone())
                    .with_part(part_id, None);
                l.functional_currency = fn_ccy;
                if signed_fn > Decimal::ZERO {
                    l.functional_debit = signed_fn;
                } else {
                    l.functional_credit = signed_fn.abs();
                }
                lines.push(l);
            }
        }
    }
}
