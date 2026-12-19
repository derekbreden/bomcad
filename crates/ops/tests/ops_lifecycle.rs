use bomcad_erp_core::{
    accounts, Actor, BusinessCalendar, CompanyCode, Currency, EventFilter, EventStore,
    InMemoryEventStore, PartId, PlantId, Qty, Revision, Role, StorageLocation, Unit, WbsId,
};
use bomcad_ops::{
    compute_job_costing_sheet, CompleteOrderInput, ComponentReservation, CreateWorkOrderInput,
    KitIssueLine, OperationConfirmationInput, OpsEngine, OutsideProcessReceiptInput,
    OutsideProcessSendInput, RemnantReturnInput, ReplacementMaterialInput, Routing, RoutingId,
    RoutingOperation, ScrapAndRemakeInput, SubcontractOperation, WorkCenter, WorkCenterId,
    WorkCenterKind, WorkOrderId, WorkOrderStatus,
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
                    min_send_ahead: None,
                    auto_release_on_confirm: true,
                },
                RoutingOperation {
                    seq: 20,
                    work_center_id: WorkCenterId::new("WC-WIND-01"),
                    description: "Wind copper coils & pot".into(),
                    setup_minutes: Decimal::from(20),
                    run_minutes_per_unit: Decimal::from(30),
                    queue_minutes: Decimal::from(5),
                    linked_plate_or_guide: Some("guides/winding_rev_a.md".into()),
                    min_send_ahead: None,
                    auto_release_on_confirm: true,
                },
                RoutingOperation {
                    seq: 30,
                    work_center_id: WorkCenterId::new("WC-TEST-01"),
                    description: "Final FAT dyno & insulation test".into(),
                    setup_minutes: Decimal::from(10),
                    run_minutes_per_unit: Decimal::from(15),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: Some("guides/fat_motor_100.md".into()),
                    min_send_ahead: None,
                    auto_release_on_confirm: false,
                },
            ],
        })
        .unwrap();

    engine
}

#[test]
fn full_work_order_lifecycle_accounting_and_event_replay() {
    closed_job();
}

#[path = "../../../proofs/model.rs"]
mod model;

#[test]
#[ignore = "runs Lean on demand"]
fn production_agrees_with_lean() {
    let mut cases: serde_json::Value = serde_json::from_str(&model::run("Operations")).unwrap();
    let expected: Vec<[Decimal; 9]> = serde_json::from_value(cases["production"].take()).unwrap();
    assert_eq!(closed_job(), expected);
}

fn closed_job() -> Vec<[Decimal; 9]> {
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

    // Confirm op 10 (0 min conversion cost) to advance all 10 units to op 20.
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::ZERO,
                actual_labor_minutes: Decimal::ZERO,
                actual_machine_minutes: Decimal::ZERO,
                good_qty: Decimal::from(10),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 3, 3),
            },
        )
        .unwrap();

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
                scrap_category: None,
                scrap_reason_code: None,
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
                scrap_category: None,
                scrap_reason_code: None,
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
    let duplicate = engine
        .close_order(&store, &admin, &wo_id, d(2026, 3, 6))
        .unwrap_err();
    assert!(
        duplicate
            .to_string()
            .contains("Work order WO-2026-0001 is already closed.")
    );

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
    let order = replayed.work_order(&wo_id).unwrap();
    vec![[
        order.completed_qty,
        order.scrapped_qty,
        order.wip_material_cost,
        order.wip_labor_cost,
        order.wip_machine_cost,
        order.wip_scrapped_cost,
        order.wip_completed_fg_cost,
        order.variance_posted,
        order.current_wip_balance(),
    ]]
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

    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::ZERO,
                actual_labor_minutes: Decimal::ZERO,
                actual_machine_minutes: Decimal::ZERO,
                good_qty: Decimal::from(3),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 4, 2),
            },
        )
        .unwrap();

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
                scrap_category: None,
                scrap_reason_code: None,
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
    let issue = engine
        .issue_kit(&store, &admin, &wo_id, d(2026, 3, 2), None)
        .unwrap_err();
    assert!(
        issue
            .to_string()
            .contains("Release work order WO-RBAC-1 before issuing components.")
    );
    let close = engine
        .close_order(&store, &admin, &wo_id, d(2026, 3, 2))
        .unwrap_err();
    assert!(close.to_string().contains("Complete it before closing it."));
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
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-1"),
                description: "Out of order".into(),
                setup_minutes: Decimal::from(5),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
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
        engine.confirm_operation(&store, &admin, &wo_id, OperationConfirmationInput {
            seq: 10,
            actual_setup_minutes: Decimal::ZERO,
            actual_run_minutes: Decimal::ZERO,
            actual_labor_minutes: Decimal::ZERO,
            actual_machine_minutes: Decimal::ZERO,
            good_qty: Decimal::from(qty),
            scrap_qty: Decimal::ZERO,
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            confirmed_at: d(2026, 5, 2),
        }).unwrap();
        let conf = engine.confirm_operation(&store, &admin, &wo_id, OperationConfirmationInput {
            seq: 20,
            actual_setup_minutes: Decimal::from(15),
            actual_run_minutes: Decimal::from(labor_min),
            actual_labor_minutes: Decimal::from(labor_min),
            actual_machine_minutes: Decimal::from(machine_min),
            good_qty: Decimal::from(good),
            scrap_qty: Decimal::from(scrap),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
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
                scrap_category: None,
                scrap_reason_code: None,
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
                scrap_category: None,
                scrap_reason_code: None,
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
                scrap_category: None,
                scrap_reason_code: None,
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

    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::ZERO,
                actual_labor_minutes: Decimal::ZERO,
                actual_machine_minutes: Decimal::ZERO,
                good_qty: Decimal::from(10),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 6, 1),
            },
        )
        .unwrap();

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
                scrap_category: None,
                scrap_reason_code: None,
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
                scrap_category: None,
                scrap_reason_code: None,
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

    // Work centers must quote their rates in the routing currency.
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
            min_send_ahead: None,
            auto_release_on_confirm: false,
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
                min_send_ahead: None,
                auto_release_on_confirm: false,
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
                scrap_category: None,
                scrap_reason_code: None,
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

#[test]
fn subcontract_operation_min_lot_charge_and_standard_cost_rollup() {
    let mut engine = setup_engine();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("owen");
    let cal = BusinessCalendar::for_country("US", 2026);

    engine
        .register_work_center(
            WorkCenter::new(
                "WC-CNC-02",
                "US-01",
                "Haas VF-2 3-Axis Mill",
                WorkCenterKind::Cnc,
                480,
                Decimal::from(60),
                Decimal::from(45),
                cal.clone(),
            )
            .with_currency(Currency::USD),
        )
        .unwrap();

    engine
        .register_work_center(
            WorkCenter::new(
                "WC-OUTSIDE-ANODIZE",
                "US-01",
                "Outside Anodize Vendor",
                WorkCenterKind::Assembly,
                480,
                Decimal::ZERO,
                Decimal::ZERO,
                cal,
            )
            .with_currency(Currency::USD),
        )
        .unwrap();

    let rtg = Routing {
        id: RoutingId::new("RTG-BRACKET-ANOD"),
        part_id: PartId::new("CNC-BRACKET-01"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CNC-02"),
                description: "3-Axis Mill".into(),
                setup_minutes: Decimal::from(60),
                run_minutes_per_unit: Decimal::from(12),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-OUTSIDE-ANODIZE"),
                description: "Type III Hard Anodize (MIL-A-8625)".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::ZERO,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    engine.register_routing(rtg).unwrap();

    let sub = SubcontractOperation::outside_process(
        "VEND-ANODIZE-01",
        Decimal::from(125), // $125 min lot charge
        Decimal::from(8),   // $8/unit above min lot
    )
    .with_process_spec("MIL-A-8625 Type III Class 2 Black")
    .with_lead_time_days(5);

    engine
        .register_subcontract_operation(&RoutingId::new("RTG-BRACKET-ANOD"), 20, sub.clone())
        .unwrap();

    // 10 parts: 10 * $8 = $80 < $125 min lot -> $125.00 lot total ($12.50/unit)
    assert_eq!(
        engine
            .planned_subcontract_cost(&RoutingId::new("RTG-BRACKET-ANOD"), Decimal::from(10), Currency::USD)
            .unwrap(),
        Decimal::new(12500, 2)
    );
    assert_eq!(
        engine
            .subcontract_cost_per_unit(&RoutingId::new("RTG-BRACKET-ANOD"), 20, Decimal::from(10), Currency::USD)
            .unwrap(),
        Decimal::new(125000, 4)
    );

    // 25 parts: 25 * $8 = $200 > $125 min lot -> $200.00 lot total ($8.00/unit)
    assert_eq!(
        engine
            .planned_subcontract_cost(&RoutingId::new("RTG-BRACKET-ANOD"), Decimal::from(25), Currency::USD)
            .unwrap(),
        Decimal::new(20000, 2)
    );
    assert_eq!(
        engine
            .subcontract_cost_per_unit(&RoutingId::new("RTG-BRACKET-ANOD"), 20, Decimal::from(25), Currency::USD)
            .unwrap(),
        Decimal::new(80000, 4)
    );

    // Standard unit cost rollup on WO automatically incorporates subcontract min-lot charge!
    // WC-CNC-02: labor=$60/hr, machine=$45/hr -> 60 + 10*12 = 180 min = 3 hrs -> labor=$180, machine=$135.
    // Material: 10 * $10 = $100. Outside anodize: $125. Total = $540 / 10 = $54.00/unit.
    let wo_out = engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-SUB-01"),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("CNC-BRACKET-01"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::new("RTG-BRACKET-ANOD"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None,
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 10),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("BAR-6061"),
                    required_qty: Qty::each(10),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(10),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
    assert_eq!(wo_out.order.standard_unit_cost, Decimal::new(5400, 2));
}

#[test]
fn cnc_scrap_at_op2_remake_bar_stock_outside_process_remnant_and_job_costing_sheet() {
    let cal = BusinessCalendar::for_country("US", 2026);
    let mut engine = OpsEngine::new("writer-cnc-job");
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("owen");

    engine
        .register_work_center(
            WorkCenter::new(
                "WC-CNC-MILL",
                "US-01",
                "Haas VF-2SS",
                WorkCenterKind::Cnc,
                480,
                Decimal::from(60), // $60/hr direct labor
                Decimal::from(40), // $40/hr machine overhead
                cal.clone(),
            )
            .with_currency(Currency::USD)
            .with_cost_center("CC-CNC"),
        )
        .unwrap();
    engine
        .register_work_center(
            WorkCenter::new(
                "WC-OUTSIDE",
                "US-01",
                "Outside Anodizing",
                WorkCenterKind::Assembly,
                480,
                Decimal::ZERO,
                Decimal::ZERO,
                cal,
            )
            .with_currency(Currency::USD),
        )
        .unwrap();

    let rtg = Routing {
        id: RoutingId::new("RTG-MANIFOLD-10"),
        part_id: PartId::new("MANIFOLD-6061"),
        revision: Revision::new("B"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CNC-MILL"),
                description: "Op 1: Saw & Rough Mill".into(),
                setup_minutes: Decimal::from(30),
                run_minutes_per_unit: Decimal::from(6),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-CNC-MILL"),
                description: "Op 2: Finish Bore & Tap".into(),
                setup_minutes: Decimal::from(30),
                run_minutes_per_unit: Decimal::from(9),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: true,
            },
            RoutingOperation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-OUTSIDE"),
                description: "Op 3: Hard Anodize".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::ZERO,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    engine.register_routing(rtg).unwrap();
    engine
        .register_subcontract_operation(
            &RoutingId::new("RTG-MANIFOLD-10"),
            30,
            SubcontractOperation::outside_process("VEND-ANOD", Decimal::from(125), Decimal::from(10)),
        )
        .unwrap();

    let wo_id = WorkOrderId::new("WO-CNC-100");
    let bar_part = PartId::new("BAR-6061-2X2");
    // 10 parts * 2.375 in = 23.750 in @ $4.00/in = $95.00 + 4.000 in extra remnant drop issued ($16.00)
    // Reserve 23.75 in initially; issue 27.75 in then return 4.00 in remnant!
    let created = engine
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("MANIFOLD-6061"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::new("RTG-MANIFOLD-10"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::new(6000, 2)), // $60.00 quoted std cost ($600 total)
                planned_start: d(2026, 7, 1),
                planned_due: d(2026, 7, 10),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: bar_part.clone(),
                    required_qty: Qty::new(Decimal::new(23750, 3), Unit::In),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(4), // $4.00/in
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
    assert_eq!(created.order.planned_qty.value, Decimal::from(10));

    // Link customer quote: $1,200.00 quoted revenue vs $600.00 quoted cost (50.00% quoted GM)
    engine
        .link_quoted_revenue(
            &store,
            &admin,
            &wo_id,
            Decimal::from(1200),
            Some(Decimal::from(600)),
            Some("Q-2026-088".into()),
        )
        .unwrap();

    engine.release_work_order(&store, &admin, &wo_id, d(2026, 7, 1)).unwrap();

    // Kit 27.750 in of 6061 bar stock ($111.00) and return 4.000 in usable drop remnant ($16.00) -> net $95.00!
    engine
        .issue_kit(
            &store,
            &admin,
            &wo_id,
            d(2026, 7, 1),
            Some(vec![KitIssueLine {
                part_id: bar_part.clone(),
                qty: Decimal::new(27750, 3),
                actual_unit_cost: None,
            }]),
        )
        .unwrap();
    let rem_out = engine
        .record_remnant_return(
            &store,
            &admin,
            &wo_id,
            RemnantReturnInput {
                part_id: bar_part.clone(),
                remnant_lot_id: Some("REM-6061-04".into()),
                returned_qty: Qty::new(Decimal::from(4), Unit::In),
                unit_cost: None,
                return_date: d(2026, 7, 1),
                note: Some("4-inch saw drop returned to rack".into()),
            },
        )
        .unwrap();
    assert_eq!(rem_out.order.wip_material_cost, Decimal::new(9500, 2)); // $95.00 net
    assert_eq!(rem_out.journal_entries.len(), 1);
    rem_out.journal_entries[0].validate_balanced().unwrap();

    // Op 1 (seq 10): 30 min setup + 30 min run = 60 min labor ($60) + 60 min machine ($40) = $100 for 10 parts ($10/part)
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::from(30),
                actual_run_minutes: Decimal::from(30),
                actual_labor_minutes: Decimal::from(60),
                actual_machine_minutes: Decimal::from(60),
                good_qty: Decimal::from(10),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 7, 2),
            },
        )
        .unwrap();

    // Op 2 (seq 20): 30 min setup + 60 min run = 90 min labor ($90) + 90 min machine ($60) = $150 for 10 parts ($15/part)
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::from(30),
                actual_run_minutes: Decimal::from(60),
                actual_labor_minutes: Decimal::from(90),
                actual_machine_minutes: Decimal::from(90),
                good_qty: Decimal::from(9),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 7, 3),
            },
        )
        .unwrap();

    // SCRAP 1 of 10 parts at Op 2 with automatic remake!
    // Accrued WIP through Op 2 per part = $9.50 material + $10.00 Op 1 + $15.00 Op 2 = $34.50!
    // Explicit replacement requirement: +2.375 in of BAR-6061-2X2!
    let scrap_remake = engine
        .record_scrap_and_remake(
            &store,
            &admin,
            &wo_id,
            &Default::default(),
            ScrapAndRemakeInput {
                seq: 20,
                scrap_qty: Decimal::ONE,
                reason: "Tap broke in M6 blind hole at Op 2".into(),
                scrap_category: None,
                scrap_reason_code: None,
                scrap_date: d(2026, 7, 3),
                replacement_materials: vec![ReplacementMaterialInput {
                    part_id: bar_part.clone(),
                    qty: Qty::new(Decimal::new(2375, 3), Unit::In), // +2.375 in
                    unit_standard_cost: None,
                    storage_location: None,
                }],
                accrued_unit_wip_cost_override: None,
            },
        )
        .unwrap();

    assert_eq!(scrap_remake.events[0].event_type, "wo.scrapped_with_remake");
    assert_eq!(scrap_remake.record.material_wip_written_off, Decimal::new(950, 2)); // $9.50
    assert_eq!(scrap_remake.record.conversion_wip_written_off, Decimal::new(2500, 2)); // $25.00
    assert_eq!(scrap_remake.record.accrued_wip_written_off, Decimal::new(3450, 2)); // $34.50
    assert_eq!(scrap_remake.summary.qty_remake, Decimal::ONE);
    assert_eq!(scrap_remake.summary.target_good_qty, Decimal::from(10));
    assert_eq!(scrap_remake.summary.gross_qty_to_start, Decimal::from(11));
    assert_eq!(scrap_remake.summary.remaining_good_qty_to_deliver, Decimal::from(10));
    assert_eq!(scrap_remake.record.replacement_requirements.len(), 1);
    assert_eq!(
        scrap_remake.record.replacement_requirements[0].additional_qty,
        Qty::new(Decimal::new(2375, 3), Unit::In)
    );
    // Verify balanced DR 5120 Scrap Variance / CR 1310 WIP journal entry!
    let scrap_je = &scrap_remake.journal_entries[0];
    scrap_je.validate_balanced().unwrap();
    assert!(scrap_je
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::SCRAP_CYCLE_VARIANCE && l.debit == Decimal::new(3450, 2)));
    assert!(scrap_je
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::INVENTORY_WIP && l.credit == Decimal::new(3450, 2)));

    // Kit the +2.375 in replacement bar stock ($9.50) and machine the 1 remake part (30 min run -> $30 labor + $20 machine)!
    engine
        .issue_kit(
            &store,
            &admin,
            &wo_id,
            d(2026, 7, 4),
            Some(vec![KitIssueLine {
                part_id: bar_part.clone(),
                qty: Decimal::new(2375, 3),
                actual_unit_cost: None,
            }]),
        )
        .unwrap();
    // Advance the replacement blank through Op 1 (0 extra conversion time) before Op 2 remake.
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::ZERO,
                actual_labor_minutes: Decimal::ZERO,
                actual_machine_minutes: Decimal::ZERO,
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 7, 4),
            },
        )
        .unwrap();
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::from(30),
                actual_labor_minutes: Decimal::from(30),
                actual_machine_minutes: Decimal::from(30),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 7, 4),
            },
        )
        .unwrap();

    // Send all 10 good machined parts to Outside Processing (Op 30 Anodize): DR 1315 / CR 1310
    let send_out = engine
        .send_to_outside_process(
            &store,
            &admin,
            OutsideProcessSendInput {
                work_order_id: wo_id.clone(),
                seq: 30,
                vendor_id: "VEND-ANOD".into(),
                qty: Decimal::from(10),
                transferred_wip_value: Decimal::new(30000, 2),
                sent_date: d(2026, 7, 5),
                po_ref: Some("PO-ANOD-44".into()),
                process_spec: Some("MIL-A-8625 Type III".into()),
            },
        )
        .unwrap();
    assert_eq!(engine.wip_at_subcontractor_balance(&wo_id), Decimal::new(30000, 2));
    assert!(send_out.journal_entries[0]
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::INVENTORY_AT_SUBCONTRACTOR && l.debit == Decimal::new(30000, 2)));

    // Receive all 10 anodized parts back: DR 1310 / CR 1315 ($300) + DR 5020 / CR 2110 ($125 min lot charge)
    let recv_out = engine
        .receive_from_outside_process(
            &store,
            &admin,
            OutsideProcessReceiptInput {
                work_order_id: wo_id.clone(),
                seq: 30,
                vendor_id: "VEND-ANOD".into(),
                qty_received: Decimal::from(10),
                outside_service_cost: Decimal::new(12500, 2),
                release_wip_at_subcontractor: None,
                received_date: d(2026, 7, 8),
                cert_ref: Some("CERT-ANOD-991".into()),
                vendor_invoice_ref: Some("INV-ANOD-772".into()),
            },
        )
        .unwrap();
    assert_eq!(engine.wip_at_subcontractor_balance(&wo_id), Decimal::ZERO);
    assert!(recv_out.journal_entries[0]
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::SUBCONTRACT_COGS && l.debit == Decimal::new(12500, 2)));

    // Complete the job with all 10 good customer-deliverable parts and close it!
    let completed = engine
        .complete_order(
            &store,
            &admin,
            &wo_id,
            CompleteOrderInput {
                good_qty: Decimal::from(10),
                completion_date: d(2026, 7, 9),
                backflush_remaining: false,
            },
        )
        .unwrap();
    assert_eq!(completed.order.completed_qty, Decimal::from(10));
    assert_eq!(completed.order.current_wip_balance(), Decimal::ZERO);
    engine.close_order(&store, &admin, &wo_id, d(2026, 7, 9)).unwrap();

    // Compute full Quoted-vs-Actual Job Costing Sheet from live EventStore!
    let wo_final = engine.work_order(&wo_id).unwrap();
    let sheet = compute_job_costing_sheet(wo_final, &store).unwrap();

    // Material: gross $111.00 + $9.50 = $120.50; remnant credit $16.00; net actual material = $104.50
    assert_eq!(sheet.gross_material_cost, Decimal::new(12050, 2));
    assert_eq!(sheet.remnant_credit_cost, Decimal::new(1600, 2));
    assert_eq!(sheet.actual_material_cost, Decimal::new(10450, 2));
    assert_eq!(sheet.material_lines.len(), 1);

    // Labor: Op 1 ($30 setup + $30 run = $60), Op 2 ($30 setup + $60 run = $90), Remake ($0 setup + $30 run = $30)
    // Total setup = 60 min ($60.00), run = 120 min ($120.00), total labor = 180 min ($180.00)
    // Machine overhead: 180 min @ $40/hr = $120.00
    assert_eq!(sheet.actual_setup_minutes, Decimal::from(60));
    assert_eq!(sheet.actual_run_minutes, Decimal::from(120));
    assert_eq!(sheet.actual_setup_labor_cost, Decimal::new(6000, 2));
    assert_eq!(sheet.actual_run_labor_cost, Decimal::new(12000, 2));
    assert_eq!(sheet.actual_total_labor_cost, Decimal::new(18000, 2));
    assert_eq!(sheet.actual_machine_overhead_cost, Decimal::new(12000, 2));

    // Outside processing = $125.00; Scrap (5120) = $34.50; qty_remake = 1
    assert_eq!(sheet.outside_processing_cost, Decimal::new(12500, 2));
    assert_eq!(sheet.wip_at_subcontractor_balance, Decimal::ZERO);
    assert_eq!(sheet.scrap_cost, Decimal::new(3450, 2));
    assert_eq!(sheet.qty_remake, Decimal::ONE);

    // Total actual cost = $104.50 + $180.00 + $120.00 + $125.00 = $529.50 -> $52.95/unit for 10 good parts!
    assert_eq!(sheet.actual_total_cost, Decimal::new(52950, 2));
    assert_eq!(sheet.actual_unit_cost, Decimal::new(5295, 2));

    // Quoted GM: ($1200 - $600) / $1200 = 50.00%
    assert_eq!(sheet.quoted_gross_margin_pct, Some(Decimal::new(5000, 2)));
    // Actual GM: ($1200 - $529.50) / $1200 = $670.50 / $1200 = 55.88%
    assert_eq!(sheet.actual_gross_margin, Decimal::new(67050, 2));
    assert_eq!(sheet.actual_gross_margin_pct, Some(Decimal::new(5588, 2)));
    // Effective Shop Rate: ($1200 - $104.50 - $125.00) / 3.00 hrs = $970.50 / 3 = $323.50/hr!
    assert_eq!(sheet.total_shop_hours, Decimal::from(3));
    assert_eq!(sheet.effective_shop_rate_per_hr, Some(Decimal::new(32350, 2)));

    // Cold-start replay parity!
    let mut replayed = OpsEngine::new("replay");
    replayed.replay_orders_from_store(&store, Some(&CompanyCode::new("US01"))).unwrap();
    assert_eq!(replayed.work_order(&wo_id), Some(wo_final));
    assert_eq!(replayed.qty_remake(&wo_id), Decimal::ONE);
    assert_eq!(replayed.scrap_remake_records(&wo_id).len(), 1);
    assert_eq!(replayed.remnant_returns(&wo_id).len(), 1);
    assert_eq!(replayed.outside_process_records(&wo_id).len(), 2);
    assert_eq!(
        replayed.compute_job_costing_sheet(&wo_id, &store).unwrap(),
        sheet
    );
}
