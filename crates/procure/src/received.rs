//! Goods receipts as the supplier bills and landed cost that settle them see them.

use std::collections::BTreeMap;

use bomcad_erp_core::{accounts, CompanyCode, ErpResult, EventFilter, EventStore};
use rust_decimal::Decimal;
use serde::Serialize;

use crate::landed_cost::PoLandedCostCapitalizedPayload;
use crate::po::{GoodsReceipt, PoReceivedPayload};

/// A goods receipt and what it credited to GR/IR clearing (2110) in the company's currency:
/// the goods received plus the freight and duty later capitalized onto it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReceivedGoods {
    #[serde(flatten)]
    pub receipt: GoodsReceipt,
    #[serde(with = "rust_decimal::serde::str")]
    pub clearing: Decimal,
}

/// Every goods receipt posted against the company's purchase orders, in posting order.
pub fn received_goods(
    store: &dyn EventStore,
    company: &CompanyCode,
) -> ErpResult<Vec<ReceivedGoods>> {
    let events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    })?;
    let mut capitalized: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut receipts = Vec::new();
    for event in events {
        match event.event_type.as_str() {
            "po.received" => {
                let payload: PoReceivedPayload = serde_json::from_value(event.payload)?;
                let goods = if payload.line_functional_amounts.is_empty() {
                    (payload.receipt.total_value()?.amount
                        * payload.fx_rate_to_functional.unwrap_or(Decimal::ONE))
                    .round_dp(2)
                } else {
                    payload
                        .line_functional_amounts
                        .iter()
                        .map(|(_, amount)| *amount)
                        .sum()
                };
                receipts.push((payload.receipt, goods));
            }
            "po.landed_cost_capitalized" => {
                let payload: PoLandedCostCapitalizedPayload =
                    serde_json::from_value(event.payload)?;
                let to_clearing: Decimal = payload
                    .charge_accruals
                    .iter()
                    .filter(|(_, account, _, _)| account.as_str() == accounts::GR_IR_CLEARING)
                    .map(|(_, _, _, functional)| *functional)
                    .sum();
                *capitalized.entry(payload.gr_id).or_default() += to_clearing;
            }
            _ => {}
        }
    }
    Ok(receipts
        .into_iter()
        .map(|(receipt, goods)| {
            let clearing = goods + capitalized.get(&receipt.gr_id).copied().unwrap_or_default();
            ReceivedGoods { receipt, clearing }
        })
        .collect())
}
