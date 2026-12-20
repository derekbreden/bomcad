//! Randomized differential tests comparing `LedgerService` FIFO valuation and GL
//! reconciliation against `bomcad_erp_kernel::fifo::deplete`.

use bomcad_erp_core::{
    Actor, Currency, EventStore, InMemoryEventStore, Qty, accounts,
};
use bomcad_erp_kernel::fifo::{FifoLayer, deplete};
use bomcad_ledger::{
    LedgerPolicy, LedgerService, MovementRequest, StockBucket, StockKey, StockLedger,
};
use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;

#[derive(Debug, Clone)]
enum FifoAction {
    Receive { qty: u32, unit_cents: u32 },
    Issue { qty: u32 },
}

fn action_strategy() -> impl Strategy<Value = FifoAction> {
    prop_oneof![
        (1u32..=25, 100u32..=5000).prop_map(|(qty, unit_cents)| FifoAction::Receive {
            qty,
            unit_cents
        }),
        (1u32..=35).prop_map(|qty| FifoAction::Issue { qty }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    #[test]
    fn ledger_fifo_matches_verified_kernel_and_reconciles_gl(
        actions in prop::collection::vec(action_strategy(), 1..=25),
    ) {
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("wh-prop");
        let policy = LedgerPolicy::new(Currency::USD);
        let key = StockKey::new(
            "US01",
            "US-01",
            "RAW",
            "FIFO-PROP",
            StockBucket::Unrestricted,
            None,
            None,
        );
        let base_day = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let mut model_layers: Vec<FifoLayer> = Vec::new();
        let mut model_cogs_cents: u128 = 0;

        for (step, action) in actions.iter().enumerate() {
            let day = base_day + chrono::Duration::days(step as i64);
            let before_seq = store.latest_seq().unwrap();

            match *action {
                FifoAction::Receive { qty, unit_cents } => {
                    let unit_cost = Decimal::new(unit_cents as i64, 2);
                    LedgerService::post_movement(
                        &store,
                        &admin,
                        &policy,
                        MovementRequest::goods_receipt_po(
                            "US01",
                            "US-01",
                            "RAW",
                            "FIFO-PROP",
                            Qty::each(qty as i64),
                            unit_cost,
                            day,
                            &format!("PO-{step}"),
                        ),
                    )
                    .unwrap();
                    model_layers.push(FifoLayer {
                        qty: qty as u128,
                        value: (qty as u128) * (unit_cents as u128),
                    });
                }
                FifoAction::Issue { qty } => {
                    let res = LedgerService::post_movement(
                        &store,
                        &admin,
                        &policy,
                        MovementRequest::sales_delivery(
                            "US01",
                            "US-01",
                            "RAW",
                            "FIFO-PROP",
                            Qty::each(qty as i64),
                            day,
                            &format!("SO-{step}"),
                        ),
                    );
                    match deplete(&model_layers, qty as u128) {
                        Ok(dep) => {
                            prop_assert!(res.is_ok(), "step {step} expected issue ok, got {res:?}");
                            model_cogs_cents += dep.total_value();
                            model_layers = dep
                                .into_slices()
                                .into_iter()
                                .filter(|s| s.remaining_qty > 0)
                                .map(|s| FifoLayer {
                                    qty: s.remaining_qty,
                                    value: s.remaining_value,
                                })
                                .collect();
                        }
                        Err(_) => {
                            prop_assert!(res.is_err(), "step {step} expected over-issue rejection");
                            prop_assert_eq!(store.latest_seq().unwrap(), before_seq);
                        }
                    }
                }
            }

            let ledger = StockLedger::project(&store, &key.company).unwrap();
            let recon = ledger.reconcile();
            prop_assert!(recon.is_reconciled, "step {step} GL/subledger drift: {recon:?}");

            let expected_qty: u128 = model_layers.iter().map(|l| l.qty).sum();
            let expected_val: u128 = model_layers.iter().map(|l| l.value).sum();
            prop_assert_eq!(ledger.on_hand(&key), Decimal::from(expected_qty));
            prop_assert_eq!(
                ledger.total_fifo_layer_value(),
                Decimal::new(expected_val as i64, 2)
            );
            prop_assert_eq!(
                ledger.gl_balance(accounts::COGS),
                Decimal::new(model_cogs_cents as i64, 2)
            );
        }
    }
}
