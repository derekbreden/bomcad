use bomcad_erp_core::{
    accounts, Actor, BusinessCalendar, CompanyCode, Currency, EventFilter, EventStore,
    InMemoryEventStore, PartId, PlantId, Qty, Revision, Role, StorageLocation, Unit, WbsId,
};
use bomcad_ops::{
    CompleteOrderInput, ComponentReservation, CreateWorkOrderInput, OperationConfirmationInput,
    OpsEngine, Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind,
    WorkOrderId, WorkOrderStatus,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn setup_engine() -> OpsEngine {
    setup_engine_with_currency(Currency::USD)
}

fn setup_engine_with_currency(currency: Currency) -> OpsEngine {
    let cal = BusinessCalendar::for_country("US", 2026);
    let mut engine = OpsEngine::new("writer-shop-1");

    engine
        .register_work_center(
            WorkCenter::new(
                "WC-3DP-01",
                "US-01",
                "Bambu X1E Bay 1",
                WorkCenterKind::Printer3d,
                960,
                Decimal::from(30),
                Decimal::from(18),
                cal.clone(),
            )
            .with_currency(currency)
            .with_cost_center("CC-ADDITIVE"),
        )
        .unwrap();

    engine
        .register_work_center(
            WorkCenter::new(
                "WC-WIND-01",
                "US-01",
                "Stator Winding Station",
                WorkCenterKind::Winding,
                480,
                Decimal::from(60),
                Decimal::from(30),
                cal.clone(),
            )
            .with_currency(currency)
            .with_cost_center("CC-WINDING"),
        )
        .unwrap();

    engine
        .register_work_center(
            WorkCenter::new(
                "WC-TEST-01",
                "US-01",
                "HiPot & Dyno Test Bench",
                WorkCenterKind::TestBench,
                480,
                Decimal::from(75),
                Decimal::from(45),
                cal,
            )
            .with_currency(currency)
            .with_cost_center("CC-QA-TEST"),
        )
        .unwrap();

    engine
        .register_routing(Routing {
            id: RoutingId::new("RTG-MOTOR-A"),
            part_id: PartId::new("MOTOR-ASSY-100"),
            revision: Revision::new("A"),
            plant: PlantId::new("US-01"),
            operations: vec![
                RoutingOperation {
                    seq: 10,
                    work_center_id: WorkCenterId::new("WC-3DP-01"),
                    description: "Print stator housing".into(),
                    setup_minutes: Decimal::from(15),
                    run_minutes_per_unit: Decimal::from(45),
                    queue_minutes: Decimal::from(10),
                    linked_plate_or_guide: Some("plates/stator_housing_p1.gcode.3mf".into()),
                },
                RoutingOperation {
                    seq: 20,
                    work_center_id: WorkCenterId::new("WC-WIND-01"),
                    description: "Wind copper coils & pot".into(),
                    setup_minutes: Decimal::from(20),
                    run_minutes_per_unit: Decimal::from(30),
                    queue_minutes: Decimal::from(5),
                    linked_plate_or_guide: Some("guides/winding_rev_a.md".into()),
                },
                RoutingOperation {
                    seq: 30,
                    work_center_id: WorkCenterId::new("WC-TEST-01"),
                    description: "Final FAT dyno & insulation test".into(),
                    setup_minutes: Decimal::from(10),
                    run_minutes_per_unit: Decimal::from(15),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: Some("guides/fat_motor_100.md".into()),
                },
            ],
        })
        .unwrap();

    engine
}

#[test]
fn full_work_order_lifecycle_accounting_and_event_replay() {
    let mut engine = setup_engine();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("shop-lead");

    // 10 units planned, explicit standard unit cost = $100.00
    let wo_id = WorkOrderId::new("WO-2026-0001");
    let created = engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(100)),
                planned_start: d(2026, 3, 2),
                planned_due: d(2026, 3, 6),
                git_commit: Some("abc1234deadbeef".into()),
                reservations: vec![
                    ComponentReservation {
                        part_id: PartId::new("COPPER-WIRE-18AWG"),
                        required_qty: Qty::new(Decimal::from(20), Unit::M),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(15), // $300 total
                        storage_location: StorageLocation::new("RAW"),
                        backflush: false,
                    },
                    ComponentReservation {
                        part_id: PartId::new("PETG-CF-FILAMENT"),
                        required_qty: Qty::new(Decimal::from(5), Unit::Kg),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(40), // $200 total
                        storage_location: StorageLocation::new("RAW"),
                        backflush: true, // backflushed on completion!
                    },
                ],
            },
        )
        .unwrap();
    assert_eq!(created.order.status, WorkOrderStatus::Planned);
    assert_eq!(created.events[0].event_type, "wo.created");
    assert_eq!(created.events[0].git_commit.as_deref(), Some("abc1234deadbeef"));

    // Release
    let rel = engine
        .release_work_order(&store, &admin, &wo_id, d(2026, 3, 2))
        .unwrap();
    assert_eq!(rel.order.status, WorkOrderStatus::Released);
    assert_eq!(rel.events[0].event_type, "wo.released");

    // Issue Kit (issues non-backflush COPPER-WIRE = $300)
    let kit = engine
        .issue_kit(&store, &admin, &wo_id, d(2026, 3, 2), None)
        .unwrap();
    assert_eq!(kit.order.status, WorkOrderStatus::Kitted);
    assert_eq!(kit.order.wip_material_cost, Decimal::from(300));
    assert_eq!(kit.journal_entries.len(), 1);
    kit.journal_entries[0].validate_balanced().unwrap();
    assert_eq!(kit.journal_entries[0].lines[0].account.as_str(), accounts::INVENTORY_WIP);
    assert_eq!(kit.journal_entries[0].lines[0].debit, Decimal::from(300));
    assert_eq!(kit.journal_entries[0].lines[1].account.as_str(), accounts::INVENTORY_RAW);
    assert_eq!(kit.journal_entries[0].lines[1].credit, Decimal::from(300));

    // Confirm op 20 (Winding: $60/hr labor, $30/hr machine).
    // 180 min labor = $180, 120 min machine = $60, 1 unit scrapped = $100 scrap variance!
    let op20 = engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::from(30),
                actual_run_minutes: Decimal::from(150),
                actual_labor_minutes: Decimal::from(180),
                actual_machine_minutes: Decimal::from(120),
                good_qty: Decimal::from(9),
                scrap_qty: Decimal::from(1),
                scrap_reason: Some("Insulation nick during coil insertion".into()),
                confirmed_at: d(2026, 3, 4),
            },
        )
        .unwrap();
    assert_eq!(op20.order.status, WorkOrderStatus::InProgress);
    assert_eq!(op20.order.wip_labor_cost, Decimal::from(180));
    assert_eq!(op20.order.wip_machine_cost, Decimal::from(60));
    assert_eq!(op20.order.wip_scrapped_cost, Decimal::from(100));
    assert_eq!(op20.events.len(), 2);
    assert_eq!(op20.events[0].event_type, "wo.operation_confirmed");
    assert_eq!(op20.events[1].event_type, "wo.scrapped");
    op20.journal_entries[0].validate_balanced().unwrap();

    // Confirm op 30 (TestBench: $75/hr labor, $45/hr machine).
    // 120 min labor = $150, 120 min machine = $90
    let op30 = engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 30,
                actual_setup_minutes: Decimal::from(10),
                actual_run_minutes: Decimal::from(110),
                actual_labor_minutes: Decimal::from(120),
                actual_machine_minutes: Decimal::from(120),
                good_qty: Decimal::from(9),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: d(2026, 3, 5),
            },
        )
        .unwrap();
    op30.journal_entries[0].validate_balanced().unwrap();

    // Complete 9 good units (backflushes PETG-CF = $200 first!).
    // Total WIP in: 300 (kit) + 200 (backflush) + 330 (labor) + 150 (machine) = 980
    // Less scrapped WIP: -100 => Remaining WIP before FG receipt = 880
    // Standard FG value for 9 units @ $100 = 900
    // Variance = 880 - 900 = -20 (favorable variance -> CR 5110 MFG_USAGE_VARIANCE for $20!)
    let cmp = engine
        .complete_order(
            &store,
            &admin,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::from(9),
                completion_date: d(2026, 3, 6),
                backflush_remaining: true,
            },
        )
        .unwrap();
    assert_eq!(cmp.order.status, WorkOrderStatus::Completed);
    assert_eq!(cmp.order.completed_qty, Decimal::from(9));
    assert_eq!(cmp.order.scrapped_qty, Decimal::from(1));
    assert_eq!(cmp.order.current_wip_balance(), Decimal::ZERO);
    assert_eq!(cmp.order.variance_posted, Decimal::from(-20));
    assert_eq!(cmp.journal_entries.len(), 2); // backflush kit + completion
    for je in &cmp.journal_entries {
        je.validate_balanced().unwrap();
    }
    let cmp_je = &cmp.journal_entries[1];
    assert!(cmp_je.lines.iter().any(|l| l.account.as_str() == accounts::INVENTORY_FG && l.debit == Decimal::from(900)));
    assert!(cmp_je.lines.iter().any(|l| l.account.as_str() == accounts::INVENTORY_WIP && l.credit == Decimal::from(880)));
    assert!(cmp_je.lines.iter().any(|l| l.account.as_str() == accounts::MFG_USAGE_VARIANCE && l.credit == Decimal::from(20)));

    // Close order
    let closed = engine
        .close_order(&store, &admin, &wo_id, d(2026, 3, 7))
        .unwrap();
    assert_eq!(closed.order.status, WorkOrderStatus::Closed);
    assert_eq!(closed.events[0].event_type, "wo.closed");

    // Verify full event stream and exact replay
    let all_ev = store
        .query(&EventFilter {
            aggregate_type: Some("wo".into()),
            aggregate_id: Some("WO-2026-0001".into()),
            ..Default::default()
        })
        .unwrap();
    let types: Vec<&str> = all_ev.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(
        types,
        vec![
            "wo.created",
            "wo.released",
            "wo.kitted",
            "wo.operation_confirmed",
            "wo.scrapped",
            "wo.operation_confirmed",
            "wo.kitted", // backflush
            "wo.completed",
            "wo.closed",
        ]
    );

    let mut replayed = OpsEngine::new("replay-reader");
    assert_eq!(replayed.replay_orders_from_store(&store, None).unwrap(), 1);
    assert_eq!(replayed.work_order(&wo_id).unwrap(), &closed.order);

    // Check planned vs actual summary
    let summary = closed
        .order
        .time_summary(engine.routing(&RoutingId::new("RTG-MOTOR-A")).unwrap());
    assert_eq!(summary.planned_setup_minutes, Decimal::from(45));
    assert_eq!(summary.actual_setup_minutes, Decimal::from(40));
    assert_eq!(summary.setup_variance_minutes, Decimal::from(-5));
}

#[test]
fn eto_wbs_multicurrency_unfavorable_variance_balances_exactly() {
    let mut engine = setup_engine_with_currency(Currency::EUR);
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("eu-ops");
    let wo_id = WorkOrderId::new("WO-DE-9001");
    let wbs = WbsId::new("WBS-ATEX-2026-01");

    // EUR transaction currency -> USD functional currency with 4-decimal FX rate 1.0837
    engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("DE01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(3),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: Some(wbs.clone()),
                currency: Currency::EUR,
                functional_currency: Currency::USD,
                fx_rate: Decimal::new(10837, 4), // 1.0837
                standard_unit_cost: Some(Decimal::new(10000, 2)), // 100.00 EUR
                planned_start: d(2026, 4, 1),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![
                    ComponentReservation {
                        part_id: PartId::new("PART-A"),
                        required_qty: Qty::each(3),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::new(3333, 2), // 33.33 -> 99.99 EUR
                        storage_location: StorageLocation::new("Q-PROJ"),
                        backflush: false,
                    },
                    ComponentReservation {
                        part_id: PartId::new("PART-B"),
                        required_qty: Qty::each(3),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::new(2222, 2), // 22.22 -> 66.66 EUR
                        storage_location: StorageLocation::new("Q-PROJ"),
                        backflush: false,
                    },
                    ComponentReservation {
                        part_id: PartId::new("PART-C"),
                        required_qty: Qty::each(3),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::new(1111, 2), // 11.11 -> 33.33 EUR
                        storage_location: StorageLocation::new("Q-PROJ"),
                        backflush: false,
                    },
                ],
            },
        )
        .unwrap();

    engine.release_work_order(&store, &admin, &wo_id, d(2026, 4, 1)).unwrap();
    let kit = engine.issue_kit(&store, &admin, &wo_id, d(2026, 4, 1), None).unwrap();
    // Q-Stock account used for ETO WBS
    assert!(kit.journal_entries[0]
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::INVENTORY_Q_STOCK && l.wbs.as_ref() == Some(&wbs)));
    kit.journal_entries[0].validate_balanced().unwrap();

    // Heavy labor/machine overrun -> unfavorable variance!
    let conf = engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::from(60),
                actual_run_minutes: Decimal::from(180),
                actual_labor_minutes: Decimal::from(240), // 4 hr * 60 = 240 EUR
                actual_machine_minutes: Decimal::from(180), // 3 hr * 30 = 90 EUR
                good_qty: Decimal::from(3),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: d(2026, 4, 3),
            },
        )
        .unwrap();
    conf.journal_entries[0].validate_balanced().unwrap();

    let cmp = engine
        .complete_order(
            &store,
            &admin,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::from(3),
                completion_date: d(2026, 4, 5),
                backflush_remaining: false,
            },
        )
        .unwrap();
    cmp.journal_entries[0].validate_balanced().unwrap();
    // WIP = 199.98 + 240 + 90 = 529.98 EUR; FG = 300.00 EUR; Unfavorable Variance = DR 229.98 EUR
    assert_eq!(cmp.order.variance_posted, Decimal::new(22998, 2));
    assert_eq!(cmp.order.current_wip_balance(), Decimal::ZERO);
    assert_eq!(cmp.order.wip_functional_balance, Decimal::ZERO);
    assert!(cmp.journal_entries[0]
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::INVENTORY_Q_STOCK && l.debit == Decimal::from(300)));
    assert!(cmp.journal_entries[0]
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::MFG_USAGE_VARIANCE && l.debit == Decimal::new(22998, 2)));
}

#[test]
fn rbac_and_invalid_state_transitions_are_rejected() {
    let mut engine = setup_engine();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let auditor = Actor {
        id: "ext-auditor".into(),
        display_name: "External Auditor".into(),
        roles: vec![Role::Auditor],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };

    let wo_id = WorkOrderId::new("WO-RBAC-1");
    engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(2),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None, // auto-rolled up!
                planned_start: d(2026, 3, 2),
                planned_due: d(2026, 3, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap();

    // Auditor cannot release production order
    assert!(engine
        .release_work_order(&store, &auditor, &wo_id, d(2026, 3, 2))
        .is_err());
    // Cannot kit before release
    assert!(engine
        .issue_kit(&store, &admin, &wo_id, d(2026, 3, 2), None)
        .is_err());
    // Cannot close before complete
    assert!(engine
        .close_order(&store, &admin, &wo_id, d(2026, 3, 2))
        .is_err());
    // Auto-rolled-up standard unit cost should be > 0 from routing operations
    assert!(engine.work_order(&wo_id).unwrap().standard_unit_cost > Decimal::ZERO);
}

#[test]
fn routing_and_work_center_validation() {
    let cal = BusinessCalendar::standard_mon_fri("STD");
    let bad_wc = WorkCenter::new(
        "WC-BAD",
        "US-01",
        "Zero Cap",
        WorkCenterKind::Cnc,
        0,
        Decimal::from(50),
        Decimal::from(50),
        cal.clone(),
    );
    assert!(bad_wc.validate().is_err());

    let bad_routing = Routing {
        id: RoutingId::new("RTG-BAD"),
        part_id: PartId::new("P-1"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-1"),
                description: "Second".into(),
                setup_minutes: Decimal::from(5),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-1"),
                description: "Out of order".into(),
                setup_minutes: Decimal::from(5),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
        ],
    };
    assert!(bad_routing.validate().is_err());

    // Verify all 6 WorkCenterKind variants round-trip through JSON
    for kind in [
        WorkCenterKind::Printer3d,
        WorkCenterKind::Cnc,
        WorkCenterKind::Assembly,
        WorkCenterKind::Winding,
        WorkCenterKind::Wiring,
        WorkCenterKind::TestBench,
    ] {
        let wc = WorkCenter::new("WC-K", "US-01", "Test", kind, 480, Decimal::from(40), Decimal::from(20), cal.clone());
        let json = serde_json::to_string(&wc).unwrap();
        let back: WorkCenter = serde_json::from_str(&json).unwrap();
        assert_eq!(back.kind, kind);
    }
}

proptest::proptest! {
    #[test]
    fn prop_all_work_order_journals_balance_and_wip_zeros_out(
        qty in 1i64..=50,
        std_cost_cents in 100i64..=50_000,
        mat_cost_cents in 50i64..=20_000,
        labor_min in 0i64..=600,
        machine_min in 0i64..=600,
        scrap_ratio in 0u32..=2,
        fx_bps in 5000i64..=20000,
    ) {
        let mut engine = setup_engine_with_currency(Currency::EUR);
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("prop-runner");
        let wo_id = WorkOrderId::new("WO-PROP");
        let scrap = (scrap_ratio as i64).min(qty - 1);
        let good = qty - scrap;
        let fx = Decimal::new(fx_bps, 4);

        engine.create_work_order(&store, &admin, CreateWorkOrderInput {
            id: wo_id.clone(),
            company: CompanyCode::new("DE01"),
            plant: PlantId::new("US-01"),
            part_id: PartId::new("MOTOR-ASSY-100"),
            revision: Revision::new("A"),
            planned_qty: Qty::each(qty),
            routing_id: RoutingId::new("RTG-MOTOR-A"),
            wbs_id: None,
            currency: Currency::EUR,
            functional_currency: Currency::USD,
            fx_rate: fx,
            standard_unit_cost: Some(Decimal::new(std_cost_cents, 2)),
            planned_start: d(2026, 5, 1),
            planned_due: d(2026, 5, 10),
            git_commit: None,
            reservations: vec![ComponentReservation {
                part_id: PartId::new("RAW-MAT"),
                required_qty: Qty::each(qty),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: Decimal::new(mat_cost_cents, 2),
                storage_location: StorageLocation::new("RAW"),
                backflush: false,
            }],
        }).unwrap();

        engine.release_work_order(&store, &admin, &wo_id, d(2026, 5, 1)).unwrap();
        let kit = engine.issue_kit(&store, &admin, &wo_id, d(2026, 5, 1), None).unwrap();
        for je in &kit.journal_entries {
            je.validate_balanced().unwrap();
        }
        let conf = engine.confirm_operation(&store, &admin, &wo_id, OperationConfirmationInput {
            seq: 20,
            actual_setup_minutes: Decimal::from(15),
            actual_run_minutes: Decimal::from(labor_min),
            actual_labor_minutes: Decimal::from(labor_min),
            actual_machine_minutes: Decimal::from(machine_min),
            good_qty: Decimal::from(good),
            scrap_qty: Decimal::from(scrap),
            scrap_reason: None,
            confirmed_at: d(2026, 5, 3),
        }).unwrap();
        for je in &conf.journal_entries {
            je.validate_balanced().unwrap();
        }
        let cmp = engine.complete_order(&store, &admin, &wo_id, CompleteOrderInput {
            good_qty: Decimal::from(good),
            completion_date: d(2026, 5, 5),
            backflush_remaining: true,
        }).unwrap();
        for je in &cmp.journal_entries {
            je.validate_balanced().unwrap();
        }
        proptest::prop_assert_eq!(cmp.order.current_wip_balance(), Decimal::ZERO);
        proptest::prop_assert_eq!(cmp.order.wip_functional_balance, Decimal::ZERO);
    }
}

// ============================================================================
// Wave 8 Pass 5 Permanent Regression Tests
// ============================================================================

#[test]
fn rt5_p5_p0_01_complete_order_is_atomic_on_validation_and_overflow_errors() {
    use bomcad_erp_core::ErpError;

    let mut engine = setup_engine();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("shop-lead");
    let auditor = Actor {
        id: "auditor-ro".into(),
        display_name: "Read Only Auditor".into(),
        roles: vec![Role::Auditor],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };

    let wo_id = WorkOrderId::new("WO-ATOMIC-1");
    engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(5),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(100)),
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 5),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("PETG-CF-FILAMENT"),
                    required_qty: Qty::new(Decimal::from(5), Unit::Kg),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(40),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: true,
                }],
            },
        )
        .unwrap();
    engine
        .release_work_order(&store, &admin, &wo_id, d(2026, 6, 1))
        .unwrap();

    let count_events = || {
        store
            .query(&EventFilter {
                aggregate_type: Some("wo".into()),
                aggregate_id: Some(wo_id.as_str().into()),
                ..Default::default()
            })
            .unwrap()
            .len()
    };
    assert_eq!(count_events(), 2);

    // 1) Negative good_qty with backflush_remaining=true MUST NOT commit wo.kitted or mutate WIP.
    let err_neg = engine
        .complete_order(
            &store,
            &admin,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::from(-1),
                completion_date: d(2026, 6, 3),
                backflush_remaining: true,
            },
        )
        .unwrap_err();
    assert!(matches!(err_neg, ErpError::Validation(_)));
    assert_eq!(count_events(), 2);
    let snap = engine.work_order(&wo_id).unwrap();
    assert_eq!(snap.status, WorkOrderStatus::Released);
    assert_eq!(snap.reservations[0].issued_qty, Decimal::ZERO);
    assert_eq!(snap.wip_material_cost, Decimal::ZERO);
    assert_eq!(snap.wip_functional_balance, Decimal::ZERO);

    // 2) Unauthorized actor with backflush_remaining=true MUST NOT commit wo.kitted.
    let err_rbac = engine
        .complete_order(
            &store,
            &auditor,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::from(5),
                completion_date: d(2026, 6, 3),
                backflush_remaining: true,
            },
        )
        .unwrap_err();
    assert!(matches!(err_rbac, ErpError::Unauthorized { .. }));
    assert_eq!(count_events(), 2);

    // 3) Overflow during FG calculation (good_qty * standard_unit_cost) with valid backflush
    // MUST NOT panic, MUST NOT commit wo.kitted, and MUST leave order untouched.
    let err_ovr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.complete_order(
            &store,
            &admin,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::MAX,
                completion_date: d(2026, 6, 3),
                backflush_remaining: true,
            },
        )
    }))
    .expect("complete_order must not panic on Decimal::MAX * standard_unit_cost")
    .unwrap_err();
    assert!(matches!(err_ovr, ErpError::Validation(_)));
    assert_eq!(count_events(), 2);
    let snap2 = engine.work_order(&wo_id).unwrap();
    assert_eq!(snap2.status, WorkOrderStatus::Released);
    assert_eq!(snap2.reservations[0].issued_qty, Decimal::ZERO);
    assert_eq!(snap2.wip_material_cost, Decimal::ZERO);

    // 4) Subsequent valid completion succeeds atomically and emits clean sequential IDs 0001 & 0002.
    let ok = engine
        .complete_order(
            &store,
            &admin,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::from(5),
                completion_date: d(2026, 6, 3),
                backflush_remaining: true,
            },
        )
        .unwrap();
    assert_eq!(ok.order.status, WorkOrderStatus::Completed);
    assert_eq!(ok.order.current_wip_balance(), Decimal::ZERO);
    assert_eq!(ok.order.wip_functional_balance, Decimal::ZERO);
    assert_eq!(ok.events.len(), 2);
    assert_eq!(ok.journal_entries.len(), 2);
    assert_eq!(ok.journal_entries[0].id, "JE-WO-ATOMIC-1-KIT-0001");
    assert_eq!(ok.journal_entries[1].id, "JE-WO-ATOMIC-1-CMP-0002");
    for je in &ok.journal_entries {
        je.validate_balanced().unwrap();
    }
    assert_eq!(count_events(), 4);
}

#[test]
fn rt5_p5_p0_02_unchecked_decimal_overflow_rejected_across_ops_lifecycle() {
    use bomcad_erp_core::ErpError;
    use bomcad_ops::KitIssueLine;

    let mut engine = setup_engine();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("shop-lead");

    // 1) create_work_order: reservation planned_cost overflow (Decimal::MAX * 2)
    let res_mat = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-OVR-MAT"),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(1),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None,
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 5),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("PART-BIG"),
                    required_qty: Qty::new(Decimal::MAX, Unit::Ea),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(2),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
    }))
    .expect("create_work_order must not panic on reservation planned_cost overflow");
    assert!(matches!(res_mat, Err(ErpError::Validation(_))));

    // 2) create_work_order: routing conversion cost overflow (planned_qty = Decimal::MAX)
    let res_rtg = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-OVR-RTG"),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::new(Decimal::MAX, Unit::Ea),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None,
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
    }))
    .expect("create_work_order must not panic on planned_conversion_cost overflow");
    assert!(matches!(res_rtg, Err(ErpError::Validation(_))));
    assert!(store.query(&EventFilter::default()).unwrap().is_empty());

    // 3) issue_kit, confirm_operation, and complete_order overflows (including FX try_with_functional)
    let mut engine = setup_engine_with_currency(Currency::EUR);
    let wo_id = WorkOrderId::new("WO-OVR-FX");
    engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("DE01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::EUR,
                functional_currency: Currency::USD,
                fx_rate: Decimal::from(1000),
                standard_unit_cost: Some(Decimal::MAX / Decimal::from(10)),
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 5),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("RAW-1"),
                    required_qty: Qty::each(10),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(10),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
    engine
        .release_work_order(&store, &admin, &wo_id, d(2026, 6, 1))
        .unwrap();

    // 3a) issue_kit line_qty * unit_cost overflow
    let kit_mul = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.issue_kit(
            &store,
            &admin,
            &wo_id,
            d(2026, 6, 1),
            Some(vec![KitIssueLine {
                part_id: PartId::new("RAW-1"),
                qty: Decimal::MAX,
                actual_unit_cost: Some(Decimal::from(2)),
            }]),
        )
    }))
    .expect("issue_kit must not panic on qty * unit_cost overflow");
    assert!(matches!(kit_mul, Err(ErpError::Validation(_))));

    // 3b) issue_kit functional FX conversion overflow (try_with_functional)
    let kit_fx = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.issue_kit(
            &store,
            &admin,
            &wo_id,
            d(2026, 6, 1),
            Some(vec![KitIssueLine {
                part_id: PartId::new("RAW-1"),
                qty: Decimal::MAX / Decimal::from(100),
                actual_unit_cost: Some(Decimal::ONE),
            }]),
        )
    }))
    .expect("issue_kit must not panic on try_with_functional overflow");
    assert!(matches!(kit_fx, Err(ErpError::Validation(_))));

    // 3c) confirm_operation labor cost overflow
    let conf_mul = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::ZERO,
                actual_labor_minutes: Decimal::MAX,
                actual_machine_minutes: Decimal::ZERO,
                good_qty: Decimal::ZERO,
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: d(2026, 6, 2),
            },
        )
    }))
    .expect("confirm_operation must not panic on minutes * rate overflow");
    assert!(matches!(conf_mul, Err(ErpError::Validation(_))));

    // 3d) confirm_operation functional FX overflow (labor fits in EUR, overflows * 1000 in USD)
    let conf_fx = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::ZERO,
                actual_labor_minutes: Decimal::MAX / Decimal::from(100),
                actual_machine_minutes: Decimal::ZERO,
                good_qty: Decimal::ZERO,
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: d(2026, 6, 2),
            },
        )
    }))
    .expect("confirm_operation must not panic on try_with_functional overflow");
    assert!(matches!(conf_fx, Err(ErpError::Validation(_))));

    // 3e) confirm_operation scrap_qty * standard_unit_cost overflow
    let conf_scrap = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::ZERO,
                actual_labor_minutes: Decimal::ZERO,
                actual_machine_minutes: Decimal::ZERO,
                good_qty: Decimal::ZERO,
                scrap_qty: Decimal::from(20),
                scrap_reason: Some("overflow scrap".into()),
                confirmed_at: d(2026, 6, 2),
            },
        )
    }))
    .expect("confirm_operation must not panic on scrap_qty * standard_unit_cost overflow");
    assert!(matches!(conf_scrap, Err(ErpError::Validation(_))));

    // 3f) complete_order functional FX overflow (fg_tx = MAX/10 fits in EUR, overflows * 1000 in USD)
    let cmp_fx = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.complete_order(
            &store,
            &admin,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::ONE,
                completion_date: d(2026, 6, 3),
                backflush_remaining: false,
            },
        )
    }))
    .expect("complete_order must not panic on try_with_functional overflow");
    assert!(matches!(cmp_fx, Err(ErpError::Validation(_))));
    assert_eq!(engine.work_order(&wo_id).unwrap().status, WorkOrderStatus::Released);
}

#[test]
fn rt5_p5_p1_01_replay_restores_journal_seq_preventing_id_collisions() {
    use std::collections::BTreeSet;

    use bomcad_erp_core::EventEnvelope;
    use bomcad_ops::KitIssueLine;

    let mut engine = setup_engine();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("shop-lead");
    let wo_id = WorkOrderId::new("WO-REPLAY-SEQ");

    engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(100)),
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 5),
                git_commit: None,
                reservations: vec![
                    ComponentReservation {
                        part_id: PartId::new("COPPER-WIRE"),
                        required_qty: Qty::each(10),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(20),
                        storage_location: StorageLocation::new("RAW"),
                        backflush: false,
                    },
                    ComponentReservation {
                        part_id: PartId::new("PETG-CF"),
                        required_qty: Qty::each(5),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(10),
                        storage_location: StorageLocation::new("RAW"),
                        backflush: true,
                    },
                ],
            },
        )
        .unwrap();
    engine
        .release_work_order(&store, &admin, &wo_id, d(2026, 6, 1))
        .unwrap();

    let mut seen_ids = BTreeSet::new();
    let kit1 = engine
        .issue_kit(
            &store,
            &admin,
            &wo_id,
            d(2026, 6, 1),
            Some(vec![KitIssueLine {
                part_id: PartId::new("COPPER-WIRE"),
                qty: Decimal::from(5),
                actual_unit_cost: None,
            }]),
        )
        .unwrap();
    assert!(seen_ids.insert(kit1.journal_entries[0].id.clone()));

    let conf1 = engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::from(10),
                actual_run_minutes: Decimal::from(50),
                actual_labor_minutes: Decimal::from(60),
                actual_machine_minutes: Decimal::from(60),
                good_qty: Decimal::from(5),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: d(2026, 6, 2),
            },
        )
        .unwrap();
    assert!(seen_ids.insert(conf1.journal_entries[0].id.clone()));

    // Simulate process restart with a fresh OpsEngine replayed from the EventStore.
    let mut restarted = setup_engine();
    assert_eq!(restarted.replay_orders_from_store(&store, None).unwrap(), 1);

    // Post-replay kit, op confirmation, and backflush+completion MUST never reuse prior JE IDs!
    let kit2 = restarted
        .issue_kit(
            &store,
            &admin,
            &wo_id,
            d(2026, 6, 2),
            Some(vec![KitIssueLine {
                part_id: PartId::new("COPPER-WIRE"),
                qty: Decimal::from(5),
                actual_unit_cost: None,
            }]),
        )
        .unwrap();
    assert_eq!(kit2.journal_entries[0].id, "JE-WO-REPLAY-SEQ-KIT-0003");
    assert!(seen_ids.insert(kit2.journal_entries[0].id.clone()));

    let conf2 = restarted
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::from(10),
                actual_run_minutes: Decimal::from(50),
                actual_labor_minutes: Decimal::from(60),
                actual_machine_minutes: Decimal::from(60),
                good_qty: Decimal::from(5),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: d(2026, 6, 3),
            },
        )
        .unwrap();
    assert_eq!(conf2.journal_entries[0].id, "JE-WO-REPLAY-SEQ-OP20-0004");
    assert!(seen_ids.insert(conf2.journal_entries[0].id.clone()));

    let cmp = restarted
        .complete_order(
            &store,
            &admin,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::from(10),
                completion_date: d(2026, 6, 4),
                backflush_remaining: true,
            },
        )
        .unwrap();
    assert_eq!(cmp.journal_entries.len(), 2);
    assert_eq!(cmp.journal_entries[0].id, "JE-WO-REPLAY-SEQ-KIT-0005");
    assert_eq!(cmp.journal_entries[1].id, "JE-WO-REPLAY-SEQ-CMP-0006");
    for je in &cmp.journal_entries {
        assert!(seen_ids.insert(je.id.clone()));
    }

    // Also verify fallback increment when a legacy event carries a non-numeric journal_entry_id.
    let legacy_ev = EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        "legacy",
        "legacy-writer",
        "wo",
        "WO-LEGACY-NONNUM",
        "wo.kitted",
        serde_json::json!({
            "work_order_id": "WO-LEGACY-NONNUM",
            "issue_date": "2026-06-04",
            "issued_lines": [],
            "total_material_cost": "0",
            "total_functional_cost": "0",
            "journal_entry_id": "LEGACY-CUSTOM-NO-NUMBER"
        }),
    );
    store.append(&[legacy_ev]).unwrap();

    let mut restarted2 = setup_engine();
    restarted2.replay_orders_from_store(&store, None).unwrap();
    let wo2 = WorkOrderId::new("WO-REPLAY-SEQ-2");
    restarted2
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo2.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(1),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(50)),
                planned_start: d(2026, 6, 5),
                planned_due: d(2026, 6, 6),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("COPPER-WIRE"),
                    required_qty: Qty::each(1),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(20),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
    restarted2
        .release_work_order(&store, &admin, &wo2, d(2026, 6, 5))
        .unwrap();
    let post_legacy_kit = restarted2
        .issue_kit(&store, &admin, &wo2, d(2026, 6, 5), None)
        .unwrap();
    assert_eq!(
        post_legacy_kit.journal_entries[0].id,
        "JE-WO-REPLAY-SEQ-2-KIT-0008"
    );
}

#[test]
fn rt5_p5_p1_02_create_work_order_validates_reservations_and_same_currency_fx() {
    use bomcad_erp_core::ErpError;

    let mut engine = setup_engine();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("shop-lead");

    let base_input = |id: &str| CreateWorkOrderInput {
        id: WorkOrderId::new(id),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("MOTOR-ASSY-100"),
        revision: Revision::new("A"),
        planned_qty: Qty::each(5),
        routing_id: RoutingId::new("RTG-MOTOR-A"),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: None,
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 5),
        git_commit: None,
        reservations: vec![ComponentReservation {
            part_id: PartId::new("PART-A"),
            required_qty: Qty::each(5),
            issued_qty: Decimal::ZERO,
            unit_standard_cost: Decimal::from(10),
            storage_location: StorageLocation::new("RAW"),
            backflush: false,
        }],
    };

    // 1) Same currency with fx_rate != 1 must be rejected.
    let mut bad_fx = base_input("WO-BAD-FX");
    bad_fx.fx_rate = Decimal::new(125, 2);
    assert!(matches!(
        engine.create_work_order(&store, &admin, bad_fx),
        Err(ErpError::Validation(_))
    ));

    // 2) Non-positive required_qty must be rejected.
    let mut bad_req = base_input("WO-BAD-REQ");
    bad_req.reservations[0].required_qty = Qty::each(0);
    assert!(matches!(
        engine.create_work_order(&store, &admin, bad_req),
        Err(ErpError::Validation(_))
    ));

    // 3) Non-zero initial issued_qty (positive or negative) must be rejected.
    let mut bad_issued_pos = base_input("WO-BAD-ISS-POS");
    bad_issued_pos.reservations[0].issued_qty = Decimal::ONE;
    assert!(matches!(
        engine.create_work_order(&store, &admin, bad_issued_pos),
        Err(ErpError::Validation(_))
    ));
    let mut bad_issued_neg = base_input("WO-BAD-ISS-NEG");
    bad_issued_neg.reservations[0].issued_qty = Decimal::from(-1);
    assert!(matches!(
        engine.create_work_order(&store, &admin, bad_issued_neg),
        Err(ErpError::Validation(_))
    ));

    // 4) Negative reservation unit_standard_cost must be rejected.
    let mut bad_cost = base_input("WO-BAD-COST");
    bad_cost.reservations[0].unit_standard_cost = Decimal::from(-50);
    assert!(matches!(
        engine.create_work_order(&store, &admin, bad_cost),
        Err(ErpError::Validation(_))
    ));

    // 5) Duplicate part_id reservations must be rejected.
    let mut dup_parts = base_input("WO-DUP-PART");
    dup_parts.reservations.push(ComponentReservation {
        part_id: PartId::new("PART-A"),
        required_qty: Qty::each(3),
        issued_qty: Decimal::ZERO,
        unit_standard_cost: Decimal::from(10),
        storage_location: StorageLocation::new("RAW"),
        backflush: false,
    });
    assert!(matches!(
        engine.create_work_order(&store, &admin, dup_parts),
        Err(ErpError::Validation(_))
    ));

    assert!(engine.work_orders().is_empty());
    assert!(store.query(&EventFilter::default()).unwrap().is_empty());
}

#[test]
fn rt3_p9_p0_01_and_rt4_p9_p1_16_ops_replay_guards_and_routing_currency_mismatch() {
    use bomcad_erp_core::{ErpError, EventEnvelope};

    let mut engine = setup_engine();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("shop-lead");

    let wo_id = WorkOrderId::new("WO-US02-001");
    engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MOTOR-ASSY-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(4),
                routing_id: RoutingId::new("RTG-MOTOR-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(100)),
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap();

    // Inject cross-plant forged mutation, duplicate wo.created, and malformed payload.
    let mut forged_wo = engine.work_orders()[&wo_id].clone();
    forged_wo.status = WorkOrderStatus::Closed;
    store
        .append(&[
            EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-02")),
                "rogue-planner",
                "rogue",
                "wo",
                wo_id.as_str(),
                "wo.closed",
                serde_json::json!({ "work_order_id": wo_id.as_str() }),
            ),
            EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                "rogue-planner",
                "rogue",
                "wo",
                wo_id.as_str(),
                "wo.created",
                serde_json::json!({ "order": forged_wo }),
            ),
            EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                "rogue-planner",
                "rogue",
                "wo",
                wo_id.as_str(),
                "wo.completed",
                serde_json::json!({}),
            ),
        ])
        .unwrap();

    let mut replayed = setup_engine();
    replayed
        .replay_orders_from_store(&store, Some(&CompanyCode::new("US01")))
        .unwrap();
    assert_eq!(replayed.work_orders()[&wo_id].status, WorkOrderStatus::Planned);

    // RT4-P9-P1-16: Routing::planned_conversion_cost rejects mismatched WorkCenter.currency!
    let mut bad_wc = WorkCenter::new(
        "WC-JPY",
        PlantId::new("US-01"),
        "JPY Mill",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(9000),
        Decimal::from(3000),
        BusinessCalendar::standard_mon_fri("US-01"),
    );
    bad_wc.currency = Currency::JPY;
    let mut wcs = std::collections::BTreeMap::new();
    wcs.insert(bad_wc.id.clone(), bad_wc);
    let rtg = Routing {
        id: RoutingId::new("RTG-MIXED-CCY"),
        part_id: PartId::new("P-1"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-JPY"),
            description: "Mill".into(),
            setup_minutes: Decimal::from(30),
            run_minutes_per_unit: Decimal::from(30),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        }],
    };
    let err = rtg
        .planned_conversion_cost(Decimal::ONE, &wcs, Currency::EUR)
        .unwrap_err();
    assert!(matches!(
        err,
        ErpError::CurrencyMismatch {
            expected: Currency::EUR,
            actual: Currency::JPY
        }
    ));
}

#[test]
fn rt5_p10_p1_01_ops_rejects_mismatched_work_center_currency_on_create_and_confirm() {
    use bomcad_erp_core::ErpError;

    let mut engine = OpsEngine::new("rt5-p10-p1-01");
    let cal = BusinessCalendar::for_country("JP", 2026);
    engine
        .register_work_center(
            WorkCenter::new(
                "WC-JPY-01",
                "JP-01",
                "Tokyo Mill",
                WorkCenterKind::Cnc,
                480,
                Decimal::from(9000),
                Decimal::from(3000),
                cal.clone(),
            )
            .with_currency(Currency::JPY),
        )
        .unwrap();
    engine
        .register_routing(Routing {
            id: RoutingId::new("RTG-JPY-1"),
            part_id: PartId::new("P-MISMATCH"),
            revision: Revision::new("A"),
            plant: PlantId::new("JP-01"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-JPY-01"),
                description: "Mill".into(),
                setup_minutes: Decimal::from(15),
                run_minutes_per_unit: Decimal::from(30),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        })
        .unwrap();

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");

    // 1. create_work_order with explicit standard_unit_cost: Some(_) MUST reject mismatched WC currency.
    let err_create = engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-MISMATCH-1"),
                company: CompanyCode::new("DE01"),
                plant: PlantId::new("JP-01"),
                part_id: PartId::new("P-MISMATCH"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(1),
                routing_id: RoutingId::new("RTG-JPY-1"),
                wbs_id: None,
                currency: Currency::EUR,
                functional_currency: Currency::USD,
                fx_rate: Decimal::new(10837, 4),
                standard_unit_cost: Some(Decimal::from(100)),
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap_err();
    assert!(matches!(
        err_create,
        ErpError::CurrencyMismatch {
            expected: Currency::EUR,
            actual: Currency::JPY
        }
    ));

    // 2. If a work order was created in JPY and the work center is later re-registered with EUR,
    //    confirm_operation MUST reject the currency mismatch instead of posting rates 1:1.
    let wo_id = WorkOrderId::new("WO-JPY-OK");
    engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("JP01"),
                plant: PlantId::new("JP-01"),
                part_id: PartId::new("P-MISMATCH"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(1),
                routing_id: RoutingId::new("RTG-JPY-1"),
                wbs_id: None,
                currency: Currency::JPY,
                functional_currency: Currency::JPY,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(12000)),
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap();
    engine
        .release_work_order(&store, &admin, &wo_id, d(2026, 6, 1))
        .unwrap();

    // Mutate work center currency to EUR after WO creation.
    engine
        .register_work_center(
            WorkCenter::new(
                "WC-JPY-01",
                "JP-01",
                "Tokyo Mill",
                WorkCenterKind::Cnc,
                480,
                Decimal::from(90),
                Decimal::from(30),
                cal,
            )
            .with_currency(Currency::EUR),
        )
        .unwrap();

    let err_conf = engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::from(15),
                actual_run_minutes: Decimal::from(30),
                actual_labor_minutes: Decimal::from(60),
                actual_machine_minutes: Decimal::from(60),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: d(2026, 6, 2),
            },
        )
        .unwrap_err();
    assert!(matches!(
        err_conf,
        ErpError::CurrencyMismatch {
            expected: Currency::JPY,
            actual: Currency::EUR
        }
    ));
}
