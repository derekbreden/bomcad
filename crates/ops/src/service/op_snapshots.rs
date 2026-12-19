//! Per-operation progress snapshot projection for work order list responses.

use std::collections::BTreeMap;

use bomcad_master::RoutingRecord;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{OpsEngine, RoutingId, WorkOrder, WorkOrderId};

/// Per-operation confirmation, downstream transfer, and send-ahead snapshot returned on
/// work order listings so shop-floor screens and dispatchers see live WIP at every step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderOperationSnapshot {
    pub seq: u32,
    pub description: String,
    pub work_center_id: String,
    pub setup_minutes: String,
    pub run_minutes_per_unit: String,
    pub confirmed_good_qty: String,
    pub confirmed_scrap_qty: String,
    pub released_to_next_qty: String,
    pub unreleased_good_qty: String,
    pub input_available_qty: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_send_ahead: Option<String>,
    pub auto_release_on_confirm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection_plan_id: Option<String>,
}

/// Builds ordered per-operation snapshots for a work order using live `OpsEngine` confirmations,
/// transfers, scrap-remake counts, and master routing inspection-plan links.
pub fn build_work_order_operation_snapshots(
    ops: &OpsEngine,
    order_opt: Option<&WorkOrder>,
    wo_id: &str,
    routing_id_opt: Option<&str>,
    qty_ordered: Decimal,
    master_routings: &BTreeMap<String, &RoutingRecord>,
) -> Vec<WorkOrderOperationSnapshot> {
    let resolved_routing_id = order_opt
        .map(|o| o.routing_id.as_str())
        .or(routing_id_opt)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(rid_str) = resolved_routing_id else {
        return Vec::new();
    };
    let master_rt = master_routings.get(rid_str).copied();
    let ops_rt = ops.routing(&RoutingId::new(rid_str));

    let wo_key = WorkOrderId::new(wo_id);
    let lot_supply = order_opt
        .map(|o| o.planned_qty.value.saturating_add(ops.qty_remake(&o.id)))
        .unwrap_or(qty_ordered);

    if let Some(rt) = ops_rt {
        let mut out = Vec::with_capacity(rt.operations.len());
        let mut prev_released = lot_supply;
        for (idx, op) in rt.operations.iter().enumerate() {
            let input_available = if idx == 0 { lot_supply } else { prev_released };
            let confirmed_good = order_opt
                .map(|o| o.confirmed_good_qty_for_op(op.seq))
                .unwrap_or(Decimal::ZERO);
            let confirmed_scrap = order_opt
                .map(|o| {
                    o.confirmed_scrap_qty_for_op(op.seq)
                        .saturating_add(ops.scrap_remake_qty_for_op(&wo_key, op.seq))
                })
                .unwrap_or(Decimal::ZERO);
            let released = order_opt
                .map(|o| o.released_to_next_qty_for_op(op.seq))
                .unwrap_or(Decimal::ZERO);
            let unreleased = confirmed_good.saturating_sub(released).max(Decimal::ZERO);
            let inspection_plan_id = master_rt
                .and_then(|mr| mr.ops.iter().find(|mo| mo.op_seq == op.seq))
                .and_then(|mo| mo.inspection_plan_id.clone());

            out.push(WorkOrderOperationSnapshot {
                seq: op.seq,
                description: op.description.clone(),
                work_center_id: op.work_center_id.as_str().to_string(),
                setup_minutes: op.setup_minutes.normalize().to_string(),
                run_minutes_per_unit: op.run_minutes_per_unit.normalize().to_string(),
                confirmed_good_qty: confirmed_good.normalize().to_string(),
                confirmed_scrap_qty: confirmed_scrap.normalize().to_string(),
                released_to_next_qty: released.normalize().to_string(),
                unreleased_good_qty: unreleased.normalize().to_string(),
                input_available_qty: input_available.normalize().to_string(),
                min_send_ahead: op.min_send_ahead.map(|d| d.normalize().to_string()),
                auto_release_on_confirm: op.auto_release_on_confirm,
                inspection_plan_id,
            });
            prev_released = released;
        }
        return out;
    }

    if let Some(mr) = master_rt {
        return mr
            .ops
            .iter()
            .enumerate()
            .map(|(idx, op)| WorkOrderOperationSnapshot {
                seq: op.op_seq,
                description: op.name.clone(),
                work_center_id: op.work_center_id.clone(),
                setup_minutes: op.setup_minutes.normalize().to_string(),
                run_minutes_per_unit: op.run_minutes_per_unit.normalize().to_string(),
                confirmed_good_qty: "0".to_string(),
                confirmed_scrap_qty: "0".to_string(),
                released_to_next_qty: "0".to_string(),
                unreleased_good_qty: "0".to_string(),
                input_available_qty: if idx == 0 {
                    lot_supply.normalize().to_string()
                } else {
                    "0".to_string()
                },
                min_send_ahead: op.min_send_ahead.map(|d| d.normalize().to_string()),
                auto_release_on_confirm: op.auto_release_on_confirm,
                inspection_plan_id: op.inspection_plan_id.clone(),
            })
            .collect();
    }

    Vec::new()
}
