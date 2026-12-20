//! Randomized differential tests comparing `OpsEngine` multi-op shop-floor execution
//! and event replay against `bomcad_erp_kernel::op_flow`.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, Currency, EventStore, InMemoryEventStore, PartId,
    PlantId, Qty, Revision,
};
use bomcad_ops::op_flow::{
    OP_FLOW_SCALE, OpFlowSlot, apply_confirm, apply_remake, apply_transfer, input_available,
};
use bomcad_ops::{
    CreateWorkOrderInput, OperationConfirmationInput, OperationTransferInput,
    OpsEngine, Routing, RoutingId, RoutingOperation, ScrapAndRemakeInput, ScrapCategory,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;

fn day(n: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 6, n).unwrap()
}

#[derive(Debug, Clone)]
enum ShopOp {
    Confirm { idx: usize, good: u64, scrap: u64 },
    SetHold { idx: usize, open: bool },
    Transfer { idx: usize, qty: u64 },
    ScrapAndRemake { idx: usize, qty: u64 },
}

fn shop_op_strategy(num_ops: usize) -> impl Strategy<Value = ShopOp> {
    prop_oneof![
        (0usize..num_ops, 0u64..=6, 0u64..=3)
            .prop_filter("positive confirm", |&(_, g, s)| g + s > 0)
            .prop_map(|(idx, good, scrap)| ShopOp::Confirm { idx, good, scrap }),
        (0usize..num_ops, any::<bool>()).prop_map(|(idx, open)| ShopOp::SetHold { idx, open }),
        (0usize..num_ops, 1u64..=8).prop_map(|(idx, qty)| ShopOp::Transfer { idx, qty }),
        (0usize..num_ops, 1u64..=3).prop_map(|(idx, qty)| ShopOp::ScrapAndRemake { idx, qty }),
    ]
}

fn build_engine(specs: &[(u32, u64)]) -> OpsEngine {
    let mut engine = OpsEngine::new("ops-prop");
    let cal = BusinessCalendar::standard_mon_fri("STD");
    engine
        .register_work_center(WorkCenter::new(
            "WC-1",
            "US-01",
            "Machining",
            WorkCenterKind::Cnc,
            480,
            Decimal::from(60),
            Decimal::from(40),
            cal,
        ))
        .unwrap();
    let operations = specs
        .iter()
        .map(|&(seq, min_b)| RoutingOperation {
            seq,
            work_center_id: WorkCenterId::new("WC-1"),
            description: format!("Step {seq}"),
            setup_minutes: Decimal::ZERO,
            run_minutes_per_unit: Decimal::from(5),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
            min_send_ahead: if min_b > 0 { Some(Decimal::from(min_b)) } else { None },
            auto_release_on_confirm: false,
        })
        .collect();
    engine
        .register_routing(Routing {
            id: RoutingId::new("RTG-PROP"),
            part_id: PartId::new("PART-PROP"),
            revision: Revision::new("A"),
            plant: PlantId::new("US-01"),
            operations,
        })
        .unwrap();
    engine
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(35))]

    #[test]
    fn ops_engine_matches_verified_kernel_and_replays_identically(
        planned in 2u64..=12,
        min_b0 in 0u64..=5,
        min_b1 in 0u64..=4,
        actions in prop::collection::vec(shop_op_strategy(3), 4..=20),
    ) {
        let specs = [(10u32, min_b0), (20u32, min_b1), (30u32, 0u64)];
        let mut engine = build_engine(&specs);
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("lead");
        let wo_id = WorkOrderId::new("WO-PROP-1");

        engine
            .create_work_order(
                &store,
                &admin,
                CreateWorkOrderInput {
                    id: wo_id.clone(),
                    company: CompanyCode::new("US01"),
                    plant: PlantId::new("US-01"),
                    part_id: PartId::new("PART-PROP"),
                    revision: Revision::new("A"),
                    planned_qty: Qty::each(planned as i64),
                    routing_id: RoutingId::new("RTG-PROP"),
                    wbs_id: None,
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Some(Decimal::from(50)),
                    planned_start: day(1),
                    planned_due: day(20),
                    git_commit: None,
                    reservations: Vec::new(),
                },
            )
            .unwrap();
        engine
            .release_work_order(&store, &admin, &wo_id, day(1))
            .unwrap();

        let mut hold_overrides: BTreeMap<u32, bool> = BTreeMap::new();
        let mut model_supply = planned * OP_FLOW_SCALE;
        let mut model_slots: Vec<OpFlowSlot> = specs
            .iter()
            .map(|&(seq, min_b)| OpFlowSlot {
                seq,
                min_send_ahead: min_b * OP_FLOW_SCALE,
                confirmed_good: 0,
                confirmed_scrap: 0,
                released_to_next: 0,
                inspection_open: true,
            })
            .collect();

        for (step, action) in actions.iter().enumerate() {
            let before = store.latest_seq().unwrap();
            let (eng_ok, kern_ok) = match *action {
                ShopOp::Confirm { idx, good, scrap } => {
                    let seq = specs[idx].0;
                    let er = engine.confirm_operation(
                        &store,
                        &admin,
                        &wo_id,
                        OperationConfirmationInput {
                            seq,
                            actual_setup_minutes: Decimal::ZERO,
                            actual_run_minutes: Decimal::from((good + scrap) * 5),
                            actual_labor_minutes: Decimal::from((good + scrap) * 5),
                            actual_machine_minutes: Decimal::from((good + scrap) * 5),
                            good_qty: Decimal::from(good),
                            scrap_qty: Decimal::from(scrap),
                            scrap_reason: if scrap > 0 { Some("Scrap".into()) } else { None },
                            scrap_category: if scrap > 0 {
                                Some(ScrapCategory::DimensionalOot)
                            } else {
                                None
                            },
                            scrap_reason_code: None,
                            confirmed_at: day(2),
                        },
                    );
                    let avail = input_available(model_supply, &model_slots, idx).unwrap();
                    let kr = apply_confirm(
                        model_slots[idx],
                        avail,
                        good * OP_FLOW_SCALE,
                        scrap * OP_FLOW_SCALE,
                        false,
                    );
                    if let Ok(confirmed) = kr {
                        model_slots[idx] = confirmed.slot();
                    }
                    (er.is_ok(), kr.is_ok())
                }
                ShopOp::SetHold { idx, open } => {
                    let seq = specs[idx].0;
                    hold_overrides.insert(seq, open);
                    model_slots[idx].inspection_open = open;
                    (true, true)
                }
                ShopOp::Transfer { idx, qty } => {
                    let from_seq = specs[idx].0;
                    let to_seq = specs.get(idx + 1).map(|s| s.0);
                    let open = hold_overrides.get(&from_seq).copied().unwrap_or(true);
                    let er = engine.transfer_operation_qty(
                        &store,
                        &admin,
                        &wo_id,
                        OperationTransferInput {
                            from_seq,
                            to_seq,
                            qty: Decimal::from(qty),
                            transferred_at: day(2),
                            gate_open: open,
                            lot_id: None,
                            note: None,
                        },
                    );
                    let avail = input_available(model_supply, &model_slots, idx).unwrap();
                    let kr = apply_transfer(model_slots[idx], avail, qty * OP_FLOW_SCALE);
                    if let Ok(transferred) = kr {
                        model_slots[idx] = transferred.slot();
                    }
                    (er.is_ok(), kr.is_ok())
                }
                ShopOp::ScrapAndRemake { idx, qty } => {
                    let seq = specs[idx].0;
                    let er = engine.record_scrap_and_remake(
                        &store,
                        &admin,
                        &wo_id,
                        &BTreeMap::new(),
                        ScrapAndRemakeInput {
                            seq,
                            scrap_qty: Decimal::from(qty),
                            reason: "Remake".into(),
                            scrap_category: Some(ScrapCategory::ToolBreakageChatter),
                            scrap_reason_code: None,
                            scrap_date: day(3),
                            replacement_materials: Vec::new(),
                            accrued_unit_wip_cost_override: None,
                        },
                    );
                    let avail = input_available(model_supply, &model_slots, idx).unwrap();
                    let kr = apply_confirm(model_slots[idx], avail, 0, qty * OP_FLOW_SCALE, false)
                        .and_then(|c| {
                            apply_remake(model_supply, qty * OP_FLOW_SCALE)
                                .map(|s| (c.slot(), s.lot_supply()))
                        });
                    if let Ok((next_slot, next_sup)) = kr {
                        model_slots[idx] = next_slot;
                        model_supply = next_sup;
                    }
                    (er.is_ok(), kr.is_ok())
                }
            };

            prop_assert_eq!(eng_ok, kern_ok, "step {} action {:?}", step, action);
            if !eng_ok {
                prop_assert_eq!(store.latest_seq().unwrap(), before);
            }

            let order = engine.work_order(&wo_id).unwrap();
            let (eng_supply, eng_slots) = engine.build_op_flow_slots(order, &hold_overrides).unwrap();
            prop_assert_eq!(eng_supply, model_supply);
            prop_assert_eq!(&eng_slots, &model_slots);

            // Exact 4-way partition conservation across all operations.
            let mut avail = eng_supply;
            let mut scrap_sum = 0u64;
            let mut in_proc = 0u64;
            let mut awaiting = 0u64;
            for s in &eng_slots {
                prop_assert!(s.confirmed_good + s.confirmed_scrap <= avail);
                prop_assert!(s.released_to_next <= s.confirmed_good);
                scrap_sum += s.confirmed_scrap;
                in_proc += avail - (s.confirmed_good + s.confirmed_scrap);
                awaiting += s.confirmed_good - s.released_to_next;
                avail = s.released_to_next;
            }
            prop_assert_eq!(avail + scrap_sum + in_proc + awaiting, eng_supply);
        }

        // Full event-log replay must reconstruct the exact same flow state.
        let mut replayed = build_engine(&specs);
        replayed.replay_orders_from_store(&store, None).unwrap();
        let order = replayed.work_order(&wo_id).unwrap();
        let (rep_supply, rep_slots) = replayed.build_op_flow_slots(order, &hold_overrides).unwrap();
        prop_assert_eq!(rep_supply, model_supply);
        prop_assert_eq!(rep_slots, model_slots);
    }
}
