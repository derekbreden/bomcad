//! Operation-to-operation partial transfer and op-flow enforcement on [`OpsEngine`].

use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, Authorizer, ErpError, ErpResult, EventEnvelope, EventStore, Permission,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::engine::{OpsEngine, WorkOrderOutcome};
use crate::op_flow::{
    ConfirmedOpSlot, OpFlowError, OpFlowSlot, apply_confirm, apply_transfer, input_available,
    op_flow_error, scale_qty, unscale_qty,
};
use crate::work_order::{OperationTransfer, OperationTransferInput, WorkOrder, WorkOrderId};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WoOperationTransferredPayload {
    pub work_order_id: WorkOrderId,
    pub transfer: OperationTransfer,
}

impl OpsEngine {
    /// Cumulative scrap recorded via `record_scrap_and_remake` at routing operation `seq`.
    pub fn scrap_remake_qty_for_op(&self, work_order_id: &WorkOrderId, seq: u32) -> Decimal {
        self.scrap_remake_records
            .get(work_order_id)
            .map(|records| {
                records
                    .iter()
                    .filter(|r| r.seq == seq)
                    .fold(Decimal::ZERO, |acc, r| acc.saturating_add(r.scrap_qty))
            })
            .unwrap_or(Decimal::ZERO)
    }

    /// Builds the ordered scaled-integer [`OpFlowSlot`] chain for `order` along its routing.
    pub fn build_op_flow_slots(
        &self,
        order: &WorkOrder,
        gate_overrides: &BTreeMap<u32, bool>,
    ) -> ErpResult<(u64, Vec<OpFlowSlot>)> {
        let routing = self.routings.get(&order.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", order.routing_id))
        })?;
        let gross_supply = order
            .planned_qty
            .value
            .checked_add(self.qty_remake(&order.id))
            .ok_or_else(|| {
                ErpError::Validation(format!("work order '{}' lot supply overflow", order.id))
            })?;
        let lot_supply = scale_qty(gross_supply).map_err(op_flow_error)?;

        let mut slots = Vec::with_capacity(routing.operations.len());
        for op in &routing.operations {
            let confirmed_good =
                scale_qty(order.confirmed_good_qty_for_op(op.seq)).map_err(op_flow_error)?;
            let direct_scrap = order.confirmed_scrap_qty_for_op(op.seq);
            let remake_scrap = self.scrap_remake_qty_for_op(&order.id, op.seq);
            let total_scrap = direct_scrap.checked_add(remake_scrap).ok_or_else(|| {
                ErpError::Validation(format!(
                    "work order '{}' op {} scrap overflow",
                    order.id, op.seq
                ))
            })?;
            let confirmed_scrap = scale_qty(total_scrap).map_err(op_flow_error)?;
            let released_to_next =
                scale_qty(order.released_to_next_qty_for_op(op.seq)).map_err(op_flow_error)?;
            let min_send_ahead = match op.min_send_ahead {
                Some(b) => scale_qty(b).map_err(op_flow_error)?,
                None => 0,
            };
            let inspection_open = gate_overrides.get(&op.seq).copied().unwrap_or(true);
            slots.push(OpFlowSlot {
                seq: op.seq,
                min_send_ahead,
                confirmed_good,
                confirmed_scrap,
                released_to_next,
                inspection_open,
            });
        }
        Ok((lot_supply, slots))
    }

    /// Validates an operation confirmation against [`crate::op_flow::apply_confirm`] and returns
    /// the verified [`ConfirmedOpSlot`] alongside `next_seq`.
    pub(crate) fn validate_confirm_op_flow(
        &self,
        order: &WorkOrder,
        seq: u32,
        good_qty: Decimal,
        scrap_qty: Decimal,
    ) -> ErpResult<(ConfirmedOpSlot, Option<u32>)> {
        let routing = self.routings.get(&order.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", order.routing_id))
        })?;
        let idx = routing
            .operations
            .iter()
            .position(|o| o.seq == seq)
            .ok_or_else(|| op_flow_error(OpFlowError::UnknownOperation { seq }))?;
        let op = &routing.operations[idx];
        let next_seq = routing.operations.get(idx + 1).map(|o| o.seq);

        let (lot_supply, slots) = self.build_op_flow_slots(order, &BTreeMap::new())?;
        let input_avail = input_available(lot_supply, &slots, idx)
            .ok_or_else(|| op_flow_error(OpFlowError::UnknownOperation { seq }))?;
        let good_u64 = scale_qty(good_qty).map_err(op_flow_error)?;
        let scrap_u64 = scale_qty(scrap_qty).map_err(op_flow_error)?;
        let confirmed = apply_confirm(
            slots[idx],
            input_avail,
            good_u64,
            scrap_u64,
            op.auto_release_on_confirm,
        )
        .map_err(op_flow_error)?;
        Ok((confirmed, next_seq))
    }

    /// Releases confirmed good units from `input.from_seq` to the next routing step,
    /// enforcing [`crate::op_flow::apply_transfer`] (QA gate open, send-ahead batch floor with
    /// final/short-lot remainder flush, and `released_to_next <= confirmed_good`).
    /// Emits `wo.operation_transferred` without duplicate GL entries.
    pub fn transfer_operation_qty(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        work_order_id: &WorkOrderId,
        input: OperationTransferInput,
    ) -> ErpResult<WorkOrderOutcome> {
        let order = self.orders.get(work_order_id).ok_or_else(|| {
            ErpError::NotFound(format!("work order '{work_order_id}' not found"))
        })?;
        Authorizer::check_any(
            actor,
            &[Permission::PostStock, Permission::ReleaseProduction],
            &order.company,
            Some(&order.plant),
        )?;
        self.require_quality_release(&order.id)?;
        order
            .require_released("transferring units between operations")
            .map_err(ErpError::Validation)?;
        if let Some(hold) = self.eco_holds.get(work_order_id) {
            return Err(ErpError::Validation(format!(
                "work order '{work_order_id}' is on ECO stop-work hold '{}' ({})",
                hold.eco_id, hold.reason
            )));
        }

        let routing = self.routings.get(&order.routing_id).ok_or_else(|| {
            ErpError::NotFound(format!("routing '{}' not found", order.routing_id))
        })?;
        let idx = routing
            .operations
            .iter()
            .position(|o| o.seq == input.from_seq)
            .ok_or_else(|| op_flow_error(OpFlowError::UnknownOperation { seq: input.from_seq }))?;
        let next_seq = routing.operations.get(idx + 1).map(|o| o.seq);
        if let Some(requested_to) = input.to_seq
            && next_seq != Some(requested_to)
        {
            return Err(ErpError::Validation(format!(
                "Step {} on work order '{}' transfers to {:?}, not step {requested_to}.",
                input.from_seq, order.id, next_seq
            )));
        }

        let mut gate_overrides = BTreeMap::new();
        gate_overrides.insert(input.from_seq, input.gate_open);
        let (lot_supply, slots) = self.build_op_flow_slots(order, &gate_overrides)?;
        let input_avail = input_available(lot_supply, &slots, idx).ok_or_else(|| {
            op_flow_error(OpFlowError::UnknownOperation {
                seq: input.from_seq,
            })
        })?;
        let transfer_u64 = scale_qty(input.qty).map_err(op_flow_error)?;
        let transferred =
            apply_transfer(slots[idx], input_avail, transfer_u64).map_err(op_flow_error)?;
        let verified_qty = unscale_qty(transferred.transferred_qty());
        debug_assert_eq!(transferred.slot().seq, input.from_seq);

        let transfer = OperationTransfer {
            from_seq: input.from_seq,
            to_seq: next_seq,
            qty: verified_qty,
            transferred_at: input.transferred_at,
            operator_id: actor.id.clone(),
            auto_released: false,
            lot_id: input.lot_id,
            note: input.note,
        };

        let mut updated = order.clone();
        updated.transfers.push(transfer.clone());

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "wo",
            updated.id.as_str(),
            "wo.operation_transferred",
            serde_json::to_value(WoOperationTransferredPayload {
                work_order_id: updated.id.clone(),
                transfer,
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
}
