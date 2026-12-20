//! Randomized state-machine differential and competing-clerk SQLite race tests
//! for inventory reservation and available-to-promise (ATP) conservation.

use std::sync::Barrier;

use bomcad_erp_core::{
    Actor, Currency, EventStore, InMemoryEventStore, Qty, Unit,
};
use bomcad_erp_kernel::reservation;
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, StockBucket, StockKey,
    StockLedger, StockPosition, ValuationMethod,
};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;

#[derive(Debug, Clone)]
enum ReserveOp {
    Receive { qty: u32, unit_cents: u32 },
    Reserve { qty: u32 },
    Release { qty: u32 },
    IssueUnreserved { qty: u32 },
    FulfillReserved { qty: u32 },
}

fn reserve_op() -> impl Strategy<Value = ReserveOp> {
    prop_oneof![
        (1u32..=15, 200u32..=2500).prop_map(|(qty, unit_cents)| ReserveOp::Receive {
            qty,
            unit_cents
        }),
        (1u32..=10).prop_map(|qty| ReserveOp::Reserve { qty }),
        (1u32..=10).prop_map(|qty| ReserveOp::Release { qty }),
        (1u32..=10).prop_map(|qty| ReserveOp::IssueUnreserved { qty }),
        (1u32..=10).prop_map(|qty| ReserveOp::FulfillReserved { qty }),
    ]
}

fn day(offset: i64) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 4, 1).unwrap() + chrono::Duration::days(offset)
}

#[test]
fn corrupt_over_reserved_position_fails_closed_instead_of_clamping() {
    let key = StockKey::new(
        "US01",
        "US-01",
        "MAIN",
        "TUBE-700C",
        StockBucket::Unrestricted,
        None,
        None,
    );
    let pos = StockPosition {
        key,
        base_unit: Unit::Ea,
        currency: Currency::USD,
        inventory_class: InventoryClass::Raw,
        valuation_method: ValuationMethod::Fifo,
        on_hand: Decimal::from(1),
        reserved: Decimal::from(2),
        layers: vec![],
    };
    assert!(pos.verified_available().is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn reservation_state_machine_matches_verified_kernel_and_reconciles_gl(
        ops in prop::collection::vec(reserve_op(), 4..=24),
    ) {
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("jo");
        let policy = LedgerPolicy::new(Currency::USD);
        let key = StockKey::new(
            "US01",
            "US-01",
            "MAIN",
            "TUBE-700C",
            StockBucket::Unrestricted,
            None,
            None,
        );

        let mut model_on_hand: u128 = 0;
        let mut model_reserved: u128 = 0;

        for (step, op) in ops.iter().enumerate() {
            let d = day(step as i64);
            let before_seq = store.latest_seq().unwrap();

            match *op {
                ReserveOp::Receive { qty, unit_cents } => {
                    LedgerService::post_movement(
                        &store,
                        &admin,
                        &policy,
                        MovementRequest::goods_receipt_po(
                            "US01",
                            "US-01",
                            "MAIN",
                            "TUBE-700C",
                            Qty::each(qty as i64),
                            Decimal::new(unit_cents as i64, 2),
                            d,
                            &format!("GR-{step}"),
                        ),
                    )
                    .unwrap();
                    model_on_hand += qty as u128;
                }
                ReserveOp::Reserve { qty } => {
                    let res = LedgerService::post_movement(
                        &store,
                        &admin,
                        &policy,
                        MovementRequest::reserve(
                            "US01",
                            "US-01",
                            "MAIN",
                            "TUBE-700C",
                            Qty::each(qty as i64),
                            d,
                            &format!("RES-{step}"),
                        ),
                    );
                    match reservation::reserve(model_on_hand, model_reserved, qty as u128) {
                        Ok(next) => {
                            prop_assert!(res.is_ok(), "step {step} reserve failed: {res:?}");
                            model_on_hand = next.on_hand();
                            model_reserved = next.reserved();
                        }
                        Err(_) => {
                            prop_assert!(res.is_err(), "step {step} invalid reserve passed");
                            prop_assert_eq!(store.latest_seq().unwrap(), before_seq);
                        }
                    }
                }
                ReserveOp::Release { qty } => {
                    let res = LedgerService::post_movement(
                        &store,
                        &admin,
                        &policy,
                        MovementRequest::unreserve(
                            "US01",
                            "US-01",
                            "MAIN",
                            "TUBE-700C",
                            Qty::each(qty as i64),
                            d,
                            &format!("UNRES-{step}"),
                        ),
                    );
                    match reservation::release(model_on_hand, model_reserved, qty as u128) {
                        Ok(next) => {
                            prop_assert!(res.is_ok(), "step {step} release failed: {res:?}");
                            model_on_hand = next.on_hand();
                            model_reserved = next.reserved();
                        }
                        Err(_) => {
                            prop_assert!(res.is_err(), "step {step} invalid release passed");
                            prop_assert_eq!(store.latest_seq().unwrap(), before_seq);
                        }
                    }
                }
                ReserveOp::IssueUnreserved { qty } => {
                    let res = LedgerService::post_movement(
                        &store,
                        &admin,
                        &policy,
                        MovementRequest::sales_delivery(
                            "US01",
                            "US-01",
                            "MAIN",
                            "TUBE-700C",
                            Qty::each(qty as i64),
                            d,
                            &format!("SALE-{step}"),
                        ),
                    );
                    match reservation::issue_unreserved(model_on_hand, model_reserved, qty as u128) {
                        Ok(next) => {
                            prop_assert!(res.is_ok(), "step {step} issue failed: {res:?}");
                            model_on_hand = next.on_hand();
                            model_reserved = next.reserved();
                        }
                        Err(_) => {
                            prop_assert!(res.is_err(), "step {step} invalid issue passed");
                            prop_assert_eq!(store.latest_seq().unwrap(), before_seq);
                        }
                    }
                }
                ReserveOp::FulfillReserved { qty } => {
                    let mut req = MovementRequest::sales_delivery(
                        "US01",
                        "US-01",
                        "MAIN",
                        "TUBE-700C",
                        Qty::each(qty as i64),
                        d,
                        &format!("FULFILL-{step}"),
                    );
                    req.consume_reservation = true;
                    let res = LedgerService::post_movement(&store, &admin, &policy, req);
                    match reservation::fulfill_reserved(model_on_hand, model_reserved, qty as u128) {
                        Ok(next) => {
                            prop_assert!(res.is_ok(), "step {step} fulfill failed: {res:?}");
                            model_on_hand = next.on_hand();
                            model_reserved = next.reserved();
                        }
                        Err(_) => {
                            prop_assert!(res.is_err(), "step {step} invalid fulfill passed");
                            prop_assert_eq!(store.latest_seq().unwrap(), before_seq);
                        }
                    }
                }
            }

            let ledger = StockLedger::project(&store, &key.company).unwrap();
            let expected = reservation::available(model_on_hand, model_reserved).unwrap();
            prop_assert_eq!(ledger.on_hand(&key), Decimal::from(expected.on_hand()));
            prop_assert_eq!(ledger.reserved(&key), Decimal::from(expected.reserved()));
            if let Some(pos) = ledger.position(&key) {
                prop_assert_eq!(pos.verified_available().unwrap(), Decimal::from(expected.available()));
            }
            prop_assert!(ledger.reconcile().is_reconciled);
        }
    }

    #[test]
    fn competing_clerks_cannot_double_promise_jos_last_bike_tube(
        starting_tubes in 1u32..=3u32,
        clerk_a_sells in any::<bool>(),
        clerk_b_sells in any::<bool>(),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("shop.sqlite");
        let db_seed = TenantDb::open(&db_path).unwrap();
        let admin = Actor::system_admin("jo");
        let policy = LedgerPolicy::new(Currency::USD);
        let key = StockKey::new(
            "US01",
            "US-01",
            "MAIN",
            "TUBE-700C",
            StockBucket::Unrestricted,
            None,
            None,
        );

        LedgerService::post_movement(
            &db_seed,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "MAIN",
                "TUBE-700C",
                Qty::each(starting_tubes as i64),
                Decimal::from(8),
                day(0),
                "PO-TUBES",
            ),
        )
        .unwrap();
        drop(db_seed);

        let db_a = TenantDb::open(&db_path).unwrap();
        let db_b = TenantDb::open(&db_path).unwrap();
        let db_c = TenantDb::open(&db_path).unwrap();
        let barrier = Barrier::new(3);

        let make_req = |sell: bool, tag: &str| {
            if sell {
                MovementRequest::sales_delivery(
                    "US01",
                    "US-01",
                    "MAIN",
                    "TUBE-700C",
                    Qty::each(1),
                    day(1),
                    tag,
                )
            } else {
                MovementRequest::reserve(
                    "US01",
                    "US-01",
                    "MAIN",
                    "TUBE-700C",
                    Qty::each(1),
                    day(1),
                    tag,
                )
            }
        };

        let (ra, rb, rc) = std::thread::scope(|scope| {
            let ta = scope.spawn(|| {
                barrier.wait();
                LedgerService::post_movement(&db_a, &admin, &policy, make_req(clerk_a_sells, "CLERK-A"))
            });
            let tb = scope.spawn(|| {
                barrier.wait();
                LedgerService::post_movement(&db_b, &admin, &policy, make_req(clerk_b_sells, "CLERK-B"))
            });
            let tc = scope.spawn(|| {
                barrier.wait();
                LedgerService::post_movement(&db_c, &admin, &policy, make_req(false, "CLERK-C"))
            });
            (ta.join().unwrap(), tb.join().unwrap(), tc.join().unwrap())
        });

        drop(db_a);
        drop(db_b);
        drop(db_c);

        let db = TenantDb::open(&db_path).unwrap();
        db.rebuild_projections().unwrap();
        let ledger = StockLedger::project(&db, &key.company).unwrap();

        let outcomes = [
            (ra.is_ok(), clerk_a_sells),
            (rb.is_ok(), clerk_b_sells),
            (rc.is_ok(), false),
        ];
        let sold: u32 = outcomes.iter().filter(|&&(ok, sell)| ok && sell).count() as u32;
        let reserved: u32 = outcomes.iter().filter(|&&(ok, sell)| ok && !sell).count() as u32;
        let committed = sold + reserved;

        // Never double-promise or oversell past starting_tubes; when starting_tubes == 1, at most 1 clerk wins.
        prop_assert!(committed <= starting_tubes);
        prop_assert!(committed >= 1);
        prop_assert_eq!(ledger.on_hand(&key), Decimal::from(starting_tubes - sold));
        prop_assert_eq!(ledger.reserved(&key), Decimal::from(reserved));
        if let Some(pos) = ledger.position(&key) {
            prop_assert_eq!(
                pos.verified_available().unwrap(),
                Decimal::from(starting_tubes - sold - reserved)
            );
        }
        prop_assert!(ledger.reconcile().is_reconciled);
    }
}
