//! Replays non-stock work-order and non-stock PO WIP events (`1310` / `1315`) so
//! [`crate::StockLedger`] agrees with `OpsEngine` and GL `1310`/`1315` across labor,
//! machine overhead, scrap relief, outside processing, and manufacturing usage variance.

use std::str::FromStr;

use bomcad_erp_core::EventEnvelope;
use rust_decimal::Decimal;
use serde_json::Value;

fn parse_dec(v: Option<&Value>) -> Option<Decimal> {
    let val = v?;
    if let Some(s) = val.as_str() {
        Decimal::from_str(s.trim()).ok()
    } else if let Some(i) = val.as_i64() {
        Some(Decimal::from(i))
    } else if let Some(u) = val.as_u64() {
        Some(Decimal::from(u))
    } else {
        val.as_f64().and_then(Decimal::from_f64_retain)
    }
}

/// Returns `(order_id, wip_1310_delta, subcontractor_wip_1315_delta)` for any non-stock
/// work-order or non-stock PO event that moves GL `1310` / `1315` without a `stock.*` event.
pub(crate) fn extract_non_stock_wip_delta(ev: &EventEnvelope) -> Option<(String, Decimal, Decimal)> {
    if ev.aggregate_type == "wo" {
        match ev.event_type.as_str() {
            "wo.operation_confirmed" => {
                let order_id = ev
                    .payload
                    .get("work_order_id")
                    .and_then(Value::as_str)
                    .filter(|id| *id == ev.aggregate_id)?;
                let delta = parse_dec(ev.payload.get("functional_wip_delta"))?;
                (!delta.is_zero()).then(|| (order_id.to_string(), delta, Decimal::ZERO))
            }
            "wo.received" | "wo.completed" => {
                let order_id = ev
                    .payload
                    .get("work_order_id")
                    .and_then(Value::as_str)
                    .filter(|id| *id == ev.aggregate_id)?;
                // `stock.received` already applies `-fg_value` to `wip_by_order`; here we apply
                // the non-stock WIP adjustments posted by `OpsEngine` (`usage_variance` and
                // completion `scrap_cost`) so `1310` settles to exact $0.00 on completion.
                let variance = parse_dec(ev.payload.get("functional_usage_variance"))
                    .or_else(|| parse_dec(ev.payload.get("usage_variance")))
                    .unwrap_or(Decimal::ZERO);
                let scrap = parse_dec(ev.payload.get("functional_scrap_cost"))
                    .or_else(|| parse_dec(ev.payload.get("scrap_cost")))
                    .unwrap_or(Decimal::ZERO);
                let delta = -(variance + scrap);
                (!delta.is_zero()).then(|| (order_id.to_string(), delta, Decimal::ZERO))
            }
            "wo.scrapped_with_remake" => {
                let order_id = ev
                    .payload
                    .get("record")
                    .and_then(|r| r.get("work_order_id"))
                    .and_then(Value::as_str)
                    .filter(|id| *id == ev.aggregate_id)?;
                let credit = parse_dec(ev.payload.get("functional_wip_credit"))?;
                (!credit.is_zero()).then(|| (order_id.to_string(), -credit, Decimal::ZERO))
            }
            "wo.outside_process_sent" => {
                let rec = ev.payload.get("record")?;
                let order_id = rec
                    .get("work_order_id")
                    .and_then(Value::as_str)
                    .filter(|id| *id == ev.aggregate_id)?;
                let xfer = parse_dec(rec.get("wip_transferred_to_subcontractor"))?;
                (!xfer.is_zero()).then(|| (order_id.to_string(), -xfer, xfer))
            }
            "wo.outside_process_received" => {
                let rec = ev.payload.get("record")?;
                let order_id = rec
                    .get("work_order_id")
                    .and_then(Value::as_str)
                    .filter(|id| *id == ev.aggregate_id)?;
                let ret = parse_dec(rec.get("wip_returned_from_subcontractor"))?;
                (!ret.is_zero()).then(|| (order_id.to_string(), ret, -ret))
            }
            _ => None,
        }
    } else if ev.event_type == "procure.non_stock_received" && ev.reverses.is_none() {
        let acct = ev
            .payload
            .get("expense_account")
            .or_else(|| ev.payload.get("debit_account"))
            .or_else(|| ev.payload.get("gl_account"))
            .and_then(Value::as_str)
            .map(str::trim);
        if acct != Some(bomcad_erp_core::accounts::INVENTORY_WIP) {
            return None;
        }
        let order_id = ev
            .payload
            .get("work_order_id")
            .or_else(|| ev.payload.get("order_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let amt = parse_dec(ev.payload.get("functional_amount"))
            .or_else(|| parse_dec(ev.payload.get("amount")))
            .or_else(|| parse_dec(ev.payload.get("total_cost")))?;
        (amt > Decimal::ZERO).then(|| (order_id.to_string(), amt, Decimal::ZERO))
    } else {
        None
    }
}
