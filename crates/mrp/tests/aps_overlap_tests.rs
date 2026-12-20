//! Tests for finite-capacity APS overlapping operations with send-ahead batches and
//! non-overtake tail bounds (`end_{k+1} >= end_k + last_batch_qty * run_{k+1}`).

use std::collections::BTreeMap;

use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, PartId, PlantId, Qty, Revision,
};
use bomcad_mrp::{ApsConfig, schedule_finite_capacity};
use bomcad_ops::{
    ExecutionOwnership, Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId,
    WorkCenterKind, WorkOrder, WorkOrderId, WorkOrderStatus,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn ymd(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
}

fn make_wo(id: &str, qty: i64, start: NaiveDate, due: NaiveDate) -> WorkOrder {
    WorkOrder {
        id: WorkOrderId::new(id),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("P100"),
        part_id: PartId::new("SHAFT-200"),
        revision: Revision::new("A"),
        planned_qty: Qty::each(qty),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: RoutingId::new("RTG-OVL"),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: Decimal::from(50),
        planned_start: start,
        planned_due: due,
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: Vec::new(),
        confirmations: Vec::new(),
        transfers: Vec::new(),
        ownership: ExecutionOwnership::Native,
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    }
}

fn two_work_centers() -> Vec<WorkCenter> {
    let cal = BusinessCalendar::standard_mon_fri("STD");
    vec![
        WorkCenter::new(
            "WC-LATHE",
            "P100",
            "CNC Lathe",
            WorkCenterKind::Cnc,
            480,
            Decimal::from(70),
            Decimal::from(50),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-GRIND",
            "P100",
            "Cylindrical Grinder",
            WorkCenterKind::Cnc,
            480,
            Decimal::from(75),
            Decimal::from(55),
            cal,
        ),
    ]
}

#[test]
fn overlap_send_ahead_starts_op2_early_and_compresses_lead_time() {
    let monday = ymd(2026, 6, 1);
    let due = ymd(2026, 6, 12);
    let wo = make_wo("WO-OVL-1", 20, monday, due);

    let build_rtg = |send_ahead: Option<Decimal>| Routing {
        id: RoutingId::new("RTG-OVL"),
        part_id: PartId::new("SHAFT-200"),
        revision: Revision::new("A"),
        plant: PlantId::new("P100"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-LATHE"),
                description: "Turn shaft".into(),
                setup_minutes: Decimal::from(60),
                run_minutes_per_unit: Decimal::from(60),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: send_ahead,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-GRIND"),
                description: "Finish grind".into(),
                setup_minutes: Decimal::from(60),
                run_minutes_per_unit: Decimal::from(60),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };

    let serial_cfg = ApsConfig::new(
        two_work_centers(),
        BTreeMap::from([(PartId::new("SHAFT-200"), build_rtg(None))]),
        vec![wo.clone()],
    );
    let serial = schedule_finite_capacity(monday, &serial_cfg, &[], &[]).unwrap();
    let serial_op20 = serial.operations.iter().find(|o| o.seq == 20).unwrap();
    assert_eq!(serial_op20.start_date, ymd(2026, 6, 3)); // Wednesday

    let overlap_cfg = ApsConfig::new(
        two_work_centers(),
        BTreeMap::from([(PartId::new("SHAFT-200"), build_rtg(Some(Decimal::from(5))))]),
        vec![wo],
    );
    let overlap = schedule_finite_capacity(monday, &overlap_cfg, &[], &[]).unwrap();
    let ov_op10 = overlap.operations.iter().find(|o| o.seq == 10).unwrap();
    let ov_op20 = overlap.operations.iter().find(|o| o.seq == 20).unwrap();

    assert_eq!(ov_op10.overlap_transfer_qty, Some(Decimal::from(5)));
    assert_eq!(ov_op20.overlap_transfer_qty, None);
    // Setup 60 + 5 * 60 = 360 min on Monday -> Op 20 starts Monday (2 days earlier than serial).
    assert_eq!(ov_op20.start_date, monday);
    assert_eq!(ov_op20.end_date, ymd(2026, 6, 4)); // Thursday
    assert!(ov_op20.end_date < serial_op20.end_date);
    let total_op20_min: Decimal = ov_op20.daily_allocations.iter().map(|a| a.minutes).sum();
    assert_eq!(total_op20_min, Decimal::from(1260));
}

#[test]
fn slow_to_fast_overlap_enforces_non_overtake_tail_bound() {
    let monday = ymd(2026, 6, 1);
    let wo = make_wo("WO-OVL-FAST", 20, monday, ymd(2026, 6, 12));

    // Op 10: 20 * 60 = 1200 min -> Mon 480, Tue 480, Wed 240 (ends Wed 240).
    // Send-ahead batch = 5 -> 300 min on Monday.
    // Op 20: FAST! 20 * 10 = 200 min. Without tail bound it would finish Mon; with non-overtake
    // tail bound (`last_batch_qty = 5`, tail = 50 min), Op 20 starts Mon but ends Wed after Op 10!
    let rtg = Routing {
        id: RoutingId::new("RTG-OVL"),
        part_id: PartId::new("SHAFT-200"),
        revision: Revision::new("A"),
        plant: PlantId::new("P100"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-LATHE"),
                description: "Slow rough turn".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(60),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: Some(Decimal::from(5)),
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-GRIND"),
                description: "Fast polish".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };

    let cfg = ApsConfig::new(
        two_work_centers(),
        BTreeMap::from([(PartId::new("SHAFT-200"), rtg)]),
        vec![wo],
    );
    let sched = schedule_finite_capacity(monday, &cfg, &[], &[]).unwrap();
    let op10 = sched.operations.iter().find(|o| o.seq == 10).unwrap();
    let op20 = sched.operations.iter().find(|o| o.seq == 20).unwrap();

    assert_eq!(op10.end_date, ymd(2026, 6, 3)); // Wednesday
    assert_eq!(op20.start_date, monday); // Started early on Monday after first 5-unit batch
    assert_eq!(op20.end_date, ymd(2026, 6, 3)); // Cannot overtake Op 10; tail finishes Wednesday
    assert_eq!(op20.daily_allocations.len(), 2);
    assert_eq!(op20.daily_allocations[0].date, monday);
    assert_eq!(op20.daily_allocations[0].minutes, Decimal::from(150)); // head = 15 * 10
    assert_eq!(op20.daily_allocations[1].date, ymd(2026, 6, 3));
    assert_eq!(op20.daily_allocations[1].minutes, Decimal::from(50)); // tail = 5 * 10
}

#[test]
fn non_divisible_lot_uses_exact_final_remainder_for_tail_bound() {
    let monday = ymd(2026, 6, 1);
    let wo = make_wo("WO-OVL-REM", 13, monday, ymd(2026, 6, 12));

    // Qty 13, batch 5 -> last_batch_qty = 3.
    // Op 10: 13 * 60 = 780 min -> Mon 480, Tue 300. First batch 5 finishes Mon 300.
    // Op 20: 13 * 10 = 130 min -> head = 100 min (Mon), tail = 3 * 10 = 30 min (Tue after Op 10).
    let rtg = Routing {
        id: RoutingId::new("RTG-OVL"),
        part_id: PartId::new("SHAFT-200"),
        revision: Revision::new("A"),
        plant: PlantId::new("P100"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-LATHE"),
                description: "Turn".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(60),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: Some(Decimal::from(5)),
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-GRIND"),
                description: "Polish".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let cfg = ApsConfig::new(
        two_work_centers(),
        BTreeMap::from([(PartId::new("SHAFT-200"), rtg)]),
        vec![wo],
    );
    let sched = schedule_finite_capacity(monday, &cfg, &[], &[]).unwrap();
    let op20 = sched.operations.iter().find(|o| o.seq == 20).unwrap();
    assert_eq!(op20.daily_allocations.len(), 2);
    assert_eq!(op20.daily_allocations[0].minutes, Decimal::from(100));
    assert_eq!(op20.daily_allocations[1].date, ymd(2026, 6, 2));
    assert_eq!(op20.daily_allocations[1].minutes, Decimal::from(30));
}

#[path = "../../../proofs/model.rs"]
mod model;

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct LeanOverlapCase {
    qty: u64,
    batch: u64,
    setup1: u64,
    run1: u64,
    setup2: u64,
    run2: u64,
    last_batch: u64,
    start2: u64,
    end2: u64,
}

#[test]
#[ignore = "runs the Lean shop-floor APS overlap model on demand"]
fn aps_overlap_agrees_with_lean() {
    let mut payload: serde_json::Value = serde_json::from_str(&model::run("ShopFloor")).unwrap();
    let cases: Vec<LeanOverlapCase> = serde_json::from_value(payload["overlap"].take()).unwrap();
    assert!(!cases.is_empty());

    let monday = ymd(2026, 6, 1);
    let cal = BusinessCalendar::standard_mon_fri("STD");
    // 1000-minute shift keeps every Lean continuous-time case inside one shift day so
    // finite daily capacity bounds match the Lean model directly.
    let wcs = vec![
        WorkCenter::new(
            "WC-1",
            "P100",
            "Op 1",
            WorkCenterKind::Cnc,
            1000,
            Decimal::from(60),
            Decimal::from(40),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-2",
            "P100",
            "Op 2",
            WorkCenterKind::Cnc,
            1000,
            Decimal::from(60),
            Decimal::from(40),
            cal,
        ),
    ];

    for c in &cases {
        let kernel_last =
            bomcad_erp_kernel::op_flow::last_batch_qty(u128::from(c.qty), u128::from(c.batch));
        assert_eq!(kernel_last, u128::from(c.last_batch), "{c:?}");

        let wo = make_wo("WO-OVL-LEAN", c.qty as i64, monday, ymd(2026, 6, 12));
        let rtg = Routing {
            id: RoutingId::new("RTG-OVL"),
            part_id: PartId::new("SHAFT-200"),
            revision: Revision::new("A"),
            plant: PlantId::new("P100"),
            operations: vec![
                RoutingOperation {
                    seq: 10,
                    work_center_id: WorkCenterId::new("WC-1"),
                    description: "Op 1".into(),
                    setup_minutes: Decimal::from(c.setup1),
                    run_minutes_per_unit: Decimal::from(c.run1),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead: Some(Decimal::from(c.batch)),
                    auto_release_on_confirm: false,
                },
                RoutingOperation {
                    seq: 20,
                    work_center_id: WorkCenterId::new("WC-2"),
                    description: "Op 2".into(),
                    setup_minutes: Decimal::from(c.setup2),
                    run_minutes_per_unit: Decimal::from(c.run2),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead: None,
                    auto_release_on_confirm: false,
                },
            ],
        };
        let cfg = ApsConfig::new(
            wcs.clone(),
            BTreeMap::from([(PartId::new("SHAFT-200"), rtg)]),
            vec![wo],
        );
        let sched = schedule_finite_capacity(monday, &cfg, &[], &[]).unwrap();
        let op10 = sched.operations.iter().find(|o| o.seq == 10).unwrap();
        let op20 = sched.operations.iter().find(|o| o.seq == 20).unwrap();
        let op10_total: Decimal = op10.daily_allocations.iter().map(|a| a.minutes).sum();
        let op20_total: Decimal = op20.daily_allocations.iter().map(|a| a.minutes).sum();
        assert_eq!(
            op10_total,
            Decimal::from(c.setup1 + c.qty * c.run1),
            "{c:?}"
        );
        assert_eq!(
            op20_total,
            Decimal::from(c.setup2 + c.qty * c.run2),
            "{c:?}"
        );
        // Verify Lean's non-overtake tail bound holds against the scheduled duration.
        assert!(c.end2 >= c.setup1 + c.qty * c.run1 + c.last_batch * c.run2, "{c:?}");
        assert!(c.end2 >= c.start2 + c.setup2 + c.qty * c.run2, "{c:?}");
        assert_eq!(op20.start_date, monday, "{c:?}");
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(40))]

    #[test]
    fn finite_overlap_preserves_minutes_and_non_overtake(
        qty in 1u64..=30,
        batch in 1u64..=15,
        setup1 in 0u64..=30,
        run1 in 1u64..=12,
        setup2 in 0u64..=30,
        run2 in 1u64..=12,
    ) {
        let monday = ymd(2026, 6, 1);
        let wo = make_wo("WO-PROP", qty as i64, monday, ymd(2026, 6, 30));
        let rtg = Routing {
            id: RoutingId::new("RTG-OVL"),
            part_id: PartId::new("SHAFT-200"),
            revision: Revision::new("A"),
            plant: PlantId::new("P100"),
            operations: vec![
                RoutingOperation {
                    seq: 10,
                    work_center_id: WorkCenterId::new("WC-LATHE"),
                    description: "Op 10".into(),
                    setup_minutes: Decimal::from(setup1),
                    run_minutes_per_unit: Decimal::from(run1),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead: Some(Decimal::from(batch)),
                    auto_release_on_confirm: false,
                },
                RoutingOperation {
                    seq: 20,
                    work_center_id: WorkCenterId::new("WC-GRIND"),
                    description: "Op 20".into(),
                    setup_minutes: Decimal::from(setup2),
                    run_minutes_per_unit: Decimal::from(run2),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead: None,
                    auto_release_on_confirm: false,
                },
            ],
        };
        let cfg = ApsConfig::new(
            two_work_centers(),
            BTreeMap::from([(PartId::new("SHAFT-200"), rtg)]),
            vec![wo],
        );
        let sched = schedule_finite_capacity(monday, &cfg, &[], &[]).unwrap();
        let op10 = sched.operations.iter().find(|o| o.seq == 10).unwrap();
        let op20 = sched.operations.iter().find(|o| o.seq == 20).unwrap();
        let sum10: Decimal = op10.daily_allocations.iter().map(|a| a.minutes).sum();
        let sum20: Decimal = op20.daily_allocations.iter().map(|a| a.minutes).sum();
        proptest::prop_assert_eq!(sum10, Decimal::from(setup1 + qty * run1));
        proptest::prop_assert_eq!(sum20, Decimal::from(setup2 + qty * run2));
        proptest::prop_assert!(op20.end_date >= op10.end_date);
        proptest::prop_assert!(op20.start_date >= op10.start_date);
    }
}
