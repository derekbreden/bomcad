use std::collections::BTreeMap;
use std::str::FromStr;

use bomcad_erp_core::{
    accounts, Actor, BusinessCalendar, CompanyCode, CostCenter, Currency, ErpError, EventFilter,
    EventStore, InMemoryEventStore, JsonlSqliteStore, PartId, PlantId, Qty, Revision, Role,
    StorageLocation, Unit,
};
use bomcad_maintenance::{
    active_work_center_outages, ChecklistTask, CompleteMaintenanceOrderInput,
    CreateMaintenanceOrderInput, Equipment, EquipmentCategory, EquipmentCriticality, EquipmentId,
    EquipmentStatus, MaintenanceLaborInput, MaintenanceOrderKind, MaintenanceOrderStatus,
    MaintenanceRegistry, PmPlan, PmPlanId, PmTrigger, PmTriggerReason, ReportBreakdownInput,
    SparePartIssueInput, SparePartReservation,
};
use bomcad_mrp::{
    ApsConfig, CapacityExceptionKind, DemandSource, PeggingLink, PlannedOrder, PlannedOrderKind,
    WhatIfDelta,
};
use bomcad_ops::{
    CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation, WorkCenter,
    WorkCenterId, WorkCenterKind, WorkOrderId,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use tempfile::tempdir;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn shop_operator() -> Actor {
    Actor {
        id: "tech-maya".into(),
        display_name: "Maya Maintenance Lead".into(),
        roles: vec![Role::ShopFloorOperator],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    }
}

fn auditor_actor() -> Actor {
    Actor {
        id: "auditor-readonly".into(),
        display_name: "External Auditor".into(),
        roles: vec![Role::Auditor],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    }
}

#[test]
fn dual_trigger_pm_runtime_vs_calendar_cycle_and_spare_reservations() {
    let store = InMemoryEventStore::new();
    let tech = shop_operator();
    let plant = PlantId::new("US-01");
    let company = CompanyCode::new("US01");

    let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-us01");
    reg.set_spare_unit_cost("NOZZLE-04MM-HARDENED", dec("34.50"));
    reg.set_spare_unit_cost("BELT-GT2-XY", dec("18.25"));
    reg.set_spare_unit_cost("HIPOT-PROBE-SEAL", dec("12.00"));

    // 1. Bambu Lab H2C 3D Printer: Dual-trigger PM (90 days OR 250 print hours, whichever hits FIRST)
    let printer = Equipment::new(
        "EQ-3DP-H2C-01",
        company.clone(),
        plant.clone(),
        "WC-3DP-01",
        "Bambu Lab H2C Production Printer #1",
        EquipmentCategory::Printer3d,
        "BAMBU-H2C-2026-001",
        "Bambu Lab",
        d(2026, 1, 1),
        EquipmentCriticality::Critical,
    );
    reg.register_equipment(&store, &tech, printer).unwrap();

    let h2c_plan = PmPlan::new(
        "PM-H2C-250H",
        "EQ-3DP-H2C-01",
        "H2C Hotend Nozzle & XY Belt Service",
        PmTrigger::CombinedFirstDue {
            calendar_interval_days: Some(90),
            runtime_hours_interval: Some(dec("250")),
            cycle_count_interval: None,
        },
        vec![
            ChecklistTask::new(10, "Replace hardened 0.4mm nozzle & hotend sock", true),
            ChecklistTask::new(20, "Inspect and replace XY GT2 timing belts", true),
            ChecklistTask::new(30, "Run resonance compensation & flow calibration", false),
        ],
        120,
        vec![
            (PartId::new("NOZZLE-04MM-HARDENED"), dec("1")),
            (PartId::new("BELT-GT2-XY"), dec("2")),
        ],
        CostCenter::new("CC-MAINT-US01"),
        d(2026, 1, 1),
    );
    reg.register_pm_plan(&store, &tech, h2c_plan).unwrap();

    // 2. Overhead Crane: Dual-trigger quarterly 90-day hi-pot calibration OR 500 hrs OR 2000 lifts
    let crane = Equipment::new(
        "EQ-CRANE-01",
        company.clone(),
        plant.clone(),
        "WC-BAY-01",
        "5-Ton Bay 1 Overhead Bridge Crane",
        EquipmentCategory::OverheadCrane,
        "DEMAG-5T-009",
        "Demag",
        d(2026, 1, 1),
        EquipmentCriticality::Critical,
    );
    reg.register_equipment(&store, &tech, crane).unwrap();

    let crane_plan = PmPlan::new(
        "PM-CRANE-HIPOT-90D",
        "EQ-CRANE-01",
        "Quarterly Crane Hi-Pot & Hoist Brake Calibration",
        PmTrigger::CombinedFirstDue {
            calendar_interval_days: Some(90),
            runtime_hours_interval: Some(dec("500")),
            cycle_count_interval: Some(2000),
        },
        vec![
            ChecklistTask::new(10, "Perform 2.5 kV hi-pot insulation test", true),
            ChecklistTask::new(20, "Verify hoist brake holding torque at 125% load", true),
        ],
        180,
        vec![(PartId::new("HIPOT-PROBE-SEAL"), dec("1"))],
        CostCenter::new("CC-MAINT-US01"),
        d(2026, 1, 1),
    )
    .with_order_kind(MaintenanceOrderKind::Calibration);
    reg.register_pm_plan(&store, &tech, crane_plan).unwrap();

    // 3. Stator Winding Machine: Cycle-count trigger (every 5,000 coil winds)
    let winder = Equipment::new(
        "EQ-WIND-01",
        company.clone(),
        plant.clone(),
        "WC-WIND-01",
        "CNC Needle Stator Winder #1",
        EquipmentCategory::WindingMachine,
        "MARSILLI-NW-44",
        "Marsilli",
        d(2026, 1, 1),
        EquipmentCriticality::Standard,
    );
    reg.register_equipment(&store, &tech, winder).unwrap();

    let winder_plan = PmPlan::new(
        "PM-WIND-5000C",
        "EQ-WIND-01",
        "Wire Tensioner Felt & Nozzle Guide Replacement",
        PmTrigger::CycleCountInterval(5000),
        vec![ChecklistTask::new(10, "Replace ceramic wire guide & tensioner felt", true)],
        60,
        vec![],
        CostCenter::new("CC-MAINT-US01"),
        d(2026, 1, 1),
    );
    reg.register_pm_plan(&store, &tech, winder_plan).unwrap();

    // --- Printer runs heavy production: hits 255 hrs on day 60 (BEFORE 90-day calendar due!) ---
    let r1 = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-3DP-H2C-01"), dec("120"), 48, d(2026, 1, 25))
        .unwrap();
    assert!(r1.spawned_orders.is_empty());
    assert_eq!(r1.equipment.runtime_hours, dec("120"));

    let r2 = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-3DP-H2C-01"), dec("90"), 36, d(2026, 2, 15))
        .unwrap();
    assert!(r2.spawned_orders.is_empty());
    assert_eq!(r2.equipment.runtime_hours, dec("210"));
    assert_eq!(
        reg.pm_plan(&PmPlanId::new("PM-H2C-250H"))
            .unwrap()
            .remaining_hours_until_due(&r2.equipment),
        Some(dec("40"))
    );

    // Crosses 250 hours on 2026-03-02 (60 days < 90-day calendar trigger!)
    let r3 = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-3DP-H2C-01"), dec("45"), 20, d(2026, 3, 2))
        .unwrap();
    assert_eq!(r3.equipment.runtime_hours, dec("255"));
    assert_eq!(r3.equipment.cycle_count, 104);
    assert_eq!(r3.spawned_orders.len(), 1);

    let pm_order = &r3.spawned_orders[0];
    assert_eq!(pm_order.kind, MaintenanceOrderKind::Preventive);
    assert_eq!(pm_order.status, MaintenanceOrderStatus::Scheduled);
    assert_eq!(pm_order.source_plan_id, Some(PmPlanId::new("PM-H2C-250H")));
    assert_eq!(pm_order.estimated_downtime_minutes, 120);
    assert_eq!(pm_order.checklist.len(), 3);
    // Verify runtime trigger fired (NOT calendar)!
    assert_eq!(pm_order.trigger_reasons.len(), 1);
    assert!(matches!(
        pm_order.trigger_reasons[0],
        PmTriggerReason::RuntimeHoursDue {
            hours_since_service,
            interval_hours,
            ..
        } if hours_since_service == dec("255") && interval_hours == dec("250")
    ));
    // Verify nozzle & belt spares were automatically reserved with catalog unit costs!
    assert_eq!(pm_order.spare_reservations.len(), 2);
    assert_eq!(pm_order.spare_reservations[0].part_id, PartId::new("NOZZLE-04MM-HARDENED"));
    assert_eq!(pm_order.spare_reservations[0].reserved_qty, dec("1"));
    assert_eq!(pm_order.spare_reservations[0].unit_cost, dec("34.50"));
    assert_eq!(pm_order.spare_reservations[1].part_id, PartId::new("BELT-GT2-XY"));
    assert_eq!(pm_order.spare_reservations[1].reserved_qty, dec("2"));
    assert_eq!(pm_order.spare_reservations[1].unit_cost, dec("18.25"));

    // Idempotency: re-evaluating or recording another meter reading while PM is open must NOT duplicate!
    let dup_eval = reg.evaluate_due_pm_orders(&store, &tech, d(2026, 3, 3)).unwrap();
    assert!(dup_eval.spawned_orders.is_empty());

    // --- Winder hits 5,000 cycles on day 35 ---
    let w_res = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-WIND-01"), dec("180"), 5120, d(2026, 3, 5))
        .unwrap();
    assert_eq!(w_res.spawned_orders.len(), 1);
    assert!(matches!(
        w_res.spawned_orders[0].trigger_reasons[0],
        PmTriggerReason::CycleCountDue {
            cycles_since_service: 5120,
            interval_cycles: 5000,
            ..
        }
    ));

    // --- Crane lightly used (only 35 hrs, 140 lifts) hits 90-day calendar due on 2026-04-02! ---
    let c_mtr = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-CRANE-01"), dec("35"), 140, d(2026, 3, 20))
        .unwrap();
    assert!(c_mtr.spawned_orders.is_empty());

    let q_eval = reg.evaluate_due_pm_orders(&store, &tech, d(2026, 4, 2)).unwrap();
    assert_eq!(q_eval.spawned_orders.len(), 1);
    let crane_cal_order = &q_eval.spawned_orders[0];
    assert_eq!(crane_cal_order.equipment_id, EquipmentId::new("EQ-CRANE-01"));
    assert_eq!(crane_cal_order.kind, MaintenanceOrderKind::Calibration);
    assert!(matches!(
        crane_cal_order.trigger_reasons[0],
        PmTriggerReason::CalendarDue {
            interval_days: 90,
            ..
        }
    ));

    // --- Start & Complete the H2C PM order: verify balanced GL posting & counter reset ---
    let pm_id = pm_order.order_id.clone();
    let started = reg.start_order(&store, &tech, &pm_id, d(2026, 3, 3)).unwrap();
    assert_eq!(started.equipment.status, EquipmentStatus::ScheduledPm);
    assert_eq!(started.order.status, MaintenanceOrderStatus::InProgress);
    let repeated = reg
        .start_order(&store, &tech, &pm_id, d(2026, 3, 3))
        .unwrap_err();
    assert!(repeated
        .to_string()
        .contains(&format!("Maintenance order {pm_id} is already in progress.")));

    let completed = reg
        .complete_order(
            &store,
            &tech,
            &pm_id,
            CompleteMaintenanceOrderInput {
                completion_date: d(2026, 3, 3),
                actual_downtime_minutes: 115,
                completed_checklist_steps: vec![
                    (10, Some("0.4mm hardened installed, hot tightened at 250C".into())),
                    (20, Some("Belt tension 110 Hz verified".into())),
                    (30, Some("Input shaper pass".into())),
                ],
                spare_issues: vec![],
                auto_issue_reserved_spares: true,
                labor_entries: vec![MaintenanceLaborInput {
                    technician_id: "tech-maya".into(),
                    work_date: d(2026, 3, 3),
                    hours: dec("2.0"),
                    hourly_rate: dec("85.00"),
                    notes: Some("250h PM service".into()),
                }],
                root_cause: None,
                overhead_account: None,
                inventory_account: None,
                labor_account: None,
            },
        )
        .unwrap();

    assert_eq!(completed.order.status, MaintenanceOrderStatus::Completed);
    let closed = reg
        .cancel_order(&store, &tech, &pm_id, d(2026, 3, 4), "Duplicate work")
        .unwrap_err();
    assert!(closed
        .to_string()
        .contains(&format!("Maintenance order {pm_id} is already completed.")));
    assert_eq!(completed.equipment.status, EquipmentStatus::Operational);
    // Parts: 34.50 + 2*18.25 = 71.00; Labor: 2.0 * 85.00 = 170.00; Total = 241.00
    assert_eq!(completed.order.total_parts_cost, dec("71.00"));
    assert_eq!(completed.order.total_labor_cost, dec("170.00"));
    assert_eq!(completed.order.total_maintenance_cost, dec("241.00"));
    assert!(completed.order.checklist.iter().all(|t| t.completed));

    let je = completed.journal_entry.expect("balanced GL entry expected");
    je.validate_balanced().unwrap();
    let dr_5210: Decimal = je
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::MACHINE_OVERHEAD_APPLIED)
        .map(|l| l.debit)
        .sum();
    let cr_1300: Decimal = je
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::INVENTORY_RAW)
        .map(|l| l.credit)
        .sum();
    let cr_5200: Decimal = je
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::DIRECT_LABOR_APPLIED)
        .map(|l| l.credit)
        .sum();
    assert_eq!(dr_5210, dec("241.00"));
    assert_eq!(cr_1300, dec("71.00"));
    assert_eq!(cr_5200, dec("170.00"));

    // Plan baseline reset to 255 hrs / 2026-03-03 -> next PM is not due after +200 hrs, due at +250 hrs (505 hrs)!
    let reset_plan = reg.pm_plan(&PmPlanId::new("PM-H2C-250H")).unwrap();
    assert_eq!(reset_plan.last_completed_hours, dec("255"));
    assert_eq!(reset_plan.last_completed_date, d(2026, 3, 3));

    let r4 = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-3DP-H2C-01"), dec("200"), 80, d(2026, 4, 20))
        .unwrap();
    assert!(r4.spawned_orders.is_empty());

    let r5 = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-3DP-H2C-01"), dec("55"), 20, d(2026, 5, 1))
        .unwrap();
    assert_eq!(r5.spawned_orders.len(), 1);
    assert_eq!(r5.equipment.runtime_hours, dec("510"));
}

#[test]
fn monotonic_meters_decommission_and_rbac_guardrails() {
    let store = InMemoryEventStore::new();
    let tech = shop_operator();
    let auditor = auditor_actor();
    let plant = PlantId::new("US-01");
    let company = CompanyCode::new("US01");

    let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-guard");
    let eq = Equipment::new(
        "EQ-TEST-01",
        company.clone(),
        plant.clone(),
        "WC-TEST-01",
        "Hi-Pot Dielectric Test Rig",
        EquipmentCategory::TestRig,
        "CHROMA-19052-77",
        "Chroma",
        d(2026, 2, 1),
        EquipmentCriticality::Standard,
    );

    // Auditor cannot register equipment
    let unauth = reg.register_equipment(&store, &auditor, eq.clone()).unwrap_err();
    assert!(matches!(unauth, ErpError::Unauthorized { .. }));

    reg.register_equipment(&store, &tech, eq).unwrap();

    // Negative delta_hours rejected
    let neg_err = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-TEST-01"), dec("-5"), 0, d(2026, 2, 10))
        .unwrap_err();
    assert!(neg_err.to_string().contains("monotonic meter violation"));

    // Reading date before commission_date rejected
    let pre_comm = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-TEST-01"), dec("10"), 5, d(2026, 1, 15))
        .unwrap_err();
    assert!(pre_comm.to_string().contains("precedes commission date"));

    // Valid reading advances meters
    reg.record_meter_reading(&store, &tech, &EquipmentId::new("EQ-TEST-01"), dec("25.5"), 100, d(2026, 2, 15))
        .unwrap();

    // Backdated reading before last_meter_date rejected
    let backdate = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-TEST-01"), dec("5"), 10, d(2026, 2, 14))
        .unwrap_err();
    assert!(backdate.to_string().contains("monotonic meter date violation"));

    // Absolute meter rollback rejected (hours or cycles)
    let rollback_h = reg
        .record_absolute_meter_reading(&store, &tech, &EquipmentId::new("EQ-TEST-01"), dec("20"), 120, d(2026, 2, 20))
        .unwrap_err();
    assert!(rollback_h.to_string().contains("monotonic meter violation"));

    let rollback_c = reg
        .record_absolute_meter_reading(&store, &tech, &EquipmentId::new("EQ-TEST-01"), dec("30"), 99, d(2026, 2, 20))
        .unwrap_err();
    assert!(rollback_c.to_string().contains("monotonic meter violation"));

    // Auditor cannot record meter readings
    let unauth_mtr = reg
        .record_meter_reading(&store, &auditor, &EquipmentId::new("EQ-TEST-01"), dec("2"), 5, d(2026, 2, 20))
        .unwrap_err();
    assert!(matches!(unauth_mtr, ErpError::Unauthorized { .. }));

    // Open order blocks decommissioning
    let mo = reg
        .create_order(
            &store,
            &tech,
            CreateMaintenanceOrderInput {
                order_id: None,
                equipment_id: EquipmentId::new("EQ-TEST-01"),
                kind: MaintenanceOrderKind::Calibration,
                description: "Annual calibration".into(),
                technician_cost_center: CostCenter::new("CC-MAINT-US01"),
                currency: Currency::USD,
                scheduled_start: d(2026, 3, 1),
                scheduled_end: d(2026, 3, 1),
                estimated_downtime_minutes: 60,
                checklist: vec![],
                spare_reservations: vec![],
                created_on: d(2026, 2, 20),
            },
        )
        .unwrap();
    let decom_blocked = reg
        .decommission_equipment(&store, &tech, &EquipmentId::new("EQ-TEST-01"), d(2026, 2, 25), "Retire")
        .unwrap_err();
    assert!(decom_blocked.to_string().contains("open maintenance orders"));

    // Cancel order, then decommission succeeds, and subsequent meter readings fail
    reg.cancel_order(&store, &tech, &mo.order.order_id, d(2026, 2, 25), "Replaced with newer unit")
        .unwrap();
    let decom = reg
        .decommission_equipment(&store, &tech, &EquipmentId::new("EQ-TEST-01"), d(2026, 2, 25), "Retired")
        .unwrap();
    assert_eq!(decom.equipment.status, EquipmentStatus::Decommissioned);

    let after_decom = reg
        .record_meter_reading(&store, &tech, &EquipmentId::new("EQ-TEST-01"), dec("1"), 1, d(2026, 2, 26))
        .unwrap_err();
    assert!(after_decom.to_string().contains("decommissioned"));
}

#[test]
fn unplanned_cnc_breakdown_to_real_mrp_aps_ctp_slip_repair_journal_and_sqlite_replay() {
    let dir = tempdir().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    let tech = shop_operator();
    let admin = Actor::system_admin("admin-ops");
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let cal = BusinessCalendar::for_country("US", 2026);

    // 1. Set up REAL bomcad-ops WorkCenters, Routings, and a firm open WorkOrder!
    let wc_cnc = WorkCenter::new(
        "WC-CNC-01",
        plant.clone(),
        "Haas VF-2SS 5-Axis Mill",
        WorkCenterKind::Cnc,
        480, // 8 hr/day Mon-Fri
        dec("65.00"),
        dec("95.00"),
        cal.clone(),
    );
    let wc_assy = WorkCenter::new(
        "WC-ASSY-01",
        plant.clone(),
        "Drive Assembly Line 1",
        WorkCenterKind::Assembly,
        480,
        dec("55.00"),
        dec("25.00"),
        cal.clone(),
    );

    // Housing requires 480 min on CNC (full shift for qty 10) + 120 min prep on Assembly.
    let rtg_housing = Routing {
        id: RoutingId::new("RTG-HOUSING-A"),
        part_id: PartId::new("HOUSING-CNC"),
        revision: Revision::new("A"),
        plant: plant.clone(),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CNC-01"),
                description: "5-axis rough & finish bore".into(),
                setup_minutes: dec("60"),
                run_minutes_per_unit: dec("42"), // 60 + 42*10 = 480 min = 1 full shift
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("cnc/housing_revA.nc".into()),
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-ASSY-01"),
                description: "Deburr & press bearing seats".into(),
                setup_minutes: dec("20"),
                run_minutes_per_unit: dec("10"), // 120 min
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };

    // Parent Drive Unit assembled on WC-ASSY-01 only (depends via PeggingLink on child HOUSING-CNC!)
    let rtg_drive = Routing {
        id: RoutingId::new("RTG-DRIVE-A"),
        part_id: PartId::new("DRIVE-UNIT"),
        revision: Revision::new("A"),
        plant: plant.clone(),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-ASSY-01"),
            description: "Final drive assembly & torque check".into(),
            setup_minutes: dec("30"),
            run_minutes_per_unit: dec("15"), // 30 + 15*10 = 180 min
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
            min_send_ahead: None,
            auto_release_on_confirm: false,
        }],
    };

    let mut ops = OpsEngine::new("ops-us01");
    ops.register_work_center(wc_cnc.clone()).unwrap();
    ops.register_work_center(wc_assy.clone()).unwrap();
    ops.register_routing(rtg_housing.clone()).unwrap();
    ops.register_routing(rtg_drive.clone()).unwrap();

    // Planning date: Monday 2026-06-08
    let planning_date = d(2026, 6, 8);
    let wo_outcome = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-CNC-101"),
                company: company.clone(),
                plant: plant.clone(),
                part_id: PartId::new("HOUSING-CNC"),
                revision: Revision::new("A"),
                planned_qty: Qty::new(dec("10"), Unit::Ea),
                routing_id: RoutingId::new("RTG-HOUSING-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(dec("125.00")),
                planned_start: d(2026, 6, 8), // Mon
                planned_due: d(2026, 6, 9),   // Tue
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap();
    let wo_released = ops
        .release_work_order(&store, &admin, &wo_outcome.order.id, d(2026, 6, 8))
        .unwrap();

    // Planned orders: child HOUSING-CNC (LLC 1) feeding parent DRIVE-UNIT (LLC 0)
    let planned_orders = vec![
        PlannedOrder {
            id: "PLO-HOUSING-201".into(),
            part_id: PartId::new("HOUSING-CNC"),
            plant: plant.clone(),
            kind: PlannedOrderKind::Make,
            llc: 1,
            start_date: d(2026, 6, 9), // Tue
            due_date: d(2026, 6, 11),  // Thu
            qty: dec("10"),
            estimated_cost: dec("1250.00"),
        },
        PlannedOrder {
            id: "PLO-DRIVE-200".into(),
            part_id: PartId::new("DRIVE-UNIT"),
            plant: plant.clone(),
            kind: PlannedOrderKind::Make,
            llc: 0,
            start_date: d(2026, 6, 9), // Tue
            due_date: d(2026, 6, 11),  // Thu
            qty: dec("10"),
            estimated_cost: dec("4500.00"),
        },
    ];
    let pegging_links = vec![
        PeggingLink {
            planned_order_id: "PLO-HOUSING-201".into(),
            part_id: PartId::new("HOUSING-CNC"),
            parent_planned_order_id: Some("PLO-DRIVE-200".into()),
            parent_part_id: Some(PartId::new("DRIVE-UNIT")),
            root_demand_id: "SO-9001".into(),
            root_source: DemandSource::SalesOrder,
            root_part_id: PartId::new("DRIVE-UNIT"),
            root_due_date: d(2026, 6, 11),
            level: 1,
            pegged_qty: dec("10"),
        },
        PeggingLink {
            planned_order_id: "PLO-DRIVE-200".into(),
            part_id: PartId::new("DRIVE-UNIT"),
            parent_planned_order_id: None,
            parent_part_id: None,
            root_demand_id: "SO-9001".into(),
            root_source: DemandSource::SalesOrder,
            root_part_id: PartId::new("DRIVE-UNIT"),
            root_due_date: d(2026, 6, 11),
            level: 0,
            pegged_qty: dec("10"),
        },
    ];

    let baseline_aps = ApsConfig::new(
        vec![wc_cnc.clone(), wc_assy.clone()],
        BTreeMap::from([
            (PartId::new("HOUSING-CNC"), rtg_housing),
            (PartId::new("DRIVE-UNIT"), rtg_drive),
        ]),
        vec![wo_released.order],
    );

    // 2. Register CNC equipment in MaintenanceRegistry (backed by JsonlSqliteStore)
    let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-us01");
    let cnc_eq = Equipment::new(
        "EQ-CNC-01",
        company.clone(),
        plant.clone(),
        "WC-CNC-01",
        "Haas VF-2SS Spindle Unit",
        EquipmentCategory::CncMill,
        "HAAS-VF2SS-88412",
        "Haas Automation",
        d(2025, 3, 1),
        EquipmentCriticality::Critical,
    )
    .with_initial_meters(dec("1420.5"), 8400);
    reg.register_equipment(&store, &tech, cnc_eq).unwrap();

    // Baseline check: zero outages -> all orders on time!
    let base_impact = reg
        .simulate_breakdown_ctp_impact(
            planning_date,
            &baseline_aps,
            &planned_orders,
            &pegging_links,
            d(2026, 6, 8),
            d(2026, 6, 30),
        )
        .unwrap();
    assert!(base_impact.applied_outages.is_empty());
    assert!(base_impact.delayed_orders.is_empty());
    // With physically accurate intra-day operation precedence:
    // WO-CNC-101 runs 480m CNC on Mon 06-08 then 120m Assy on Tue 06-09 (on time <= 06-09);
    // PLO-HOUSING-201 runs 480m CNC on Tue 06-09 then 120m Assy on Wed 06-10 (on time <= 06-11);
    // PLO-DRIVE-200 runs 180m Assy on Wed 06-10 after child finishes (on time <= 06-11).
    assert_eq!(base_impact.baseline_schedule.order_ctps["WO-CNC-101"].ctp_date, d(2026, 6, 9));
    assert_eq!(base_impact.baseline_schedule.order_ctps["PLO-HOUSING-201"].ctp_date, d(2026, 6, 10));
    assert_eq!(base_impact.baseline_schedule.order_ctps["PLO-DRIVE-200"].ctp_date, d(2026, 6, 10));
    assert!(base_impact.baseline_schedule.order_ctps.values().all(|c| c.on_time));

    // 3. Report unplanned CNC spindle bearing seizure: Mon 2026-06-08 through Wed 2026-06-10 (3 working days down!)
    let brk = reg
        .report_breakdown(
            &store,
            &tech,
            ReportBreakdownInput {
                order_id: Some("MO-BRK-CNC-001".into()),
                equipment_id: EquipmentId::new("EQ-CNC-01"),
                reported_date: d(2026, 6, 8),
                estimated_repair_end: d(2026, 6, 10),
                estimated_downtime_minutes: 1440,
                failure_mode: "Spindle angular-contact bearing seizure (6008-2RS)".into(),
                description: "Spindle thermal trip + 14g vibration spike during roughing pass".into(),
                technician_cost_center: CostCenter::new("CC-MAINT-US01"),
                currency: Currency::USD,
                spare_reservations: vec![
                    SparePartReservation::new(
                        "BRG-SPINDLE-6008",
                        dec("2"),
                        dec("145.00"),
                        StorageLocation::new("SPARES"),
                    ),
                    SparePartReservation::new(
                        "SEAL-SPINDLE-KIT",
                        dec("1"),
                        dec("48.50"),
                        StorageLocation::new("SPARES"),
                    ),
                ],
                waiting_for_parts: true,
            },
        )
        .unwrap();
    assert_eq!(brk.equipment.status, EquipmentStatus::BreakdownDown);
    assert_eq!(brk.order.status, MaintenanceOrderStatus::WaitingParts);
    assert_eq!(brk.order.kind, MaintenanceOrderKind::Breakdown);

    // 4. Export APS outages & verify direct WhatIfDelta compatibility
    let outages = reg.export_aps_outages(d(2026, 6, 8), d(2026, 6, 30));
    assert_eq!(outages.len(), 1);
    assert_eq!(outages[0].work_center_id, WorkCenterId::new("WC-CNC-01"));
    assert_eq!(outages[0].start_date, d(2026, 6, 8));
    assert_eq!(outages[0].end_date, d(2026, 6, 10));
    assert_eq!(outages[0].reduced_capacity_minutes, 0);
    assert!(matches!(
        outages[0].to_what_if_delta(),
        WhatIfDelta::WorkCenterOutage {
            reduced_capacity_minutes: 0,
            ..
        }
    ));

    // 5. Run REAL bomcad-mrp finite-capacity APS impact simulation!
    let impact = reg
        .simulate_breakdown_ctp_impact(
            planning_date,
            &baseline_aps,
            &planned_orders,
            &pegging_links,
            d(2026, 6, 8),
            d(2026, 6, 30),
        )
        .unwrap();

    // Mon 06-08, Tue 06-09, Wed 06-10 are zeroed on WC-CNC-01!
    assert_eq!(
        impact.applied_capacity_overrides.get(&(WorkCenterId::new("WC-CNC-01"), d(2026, 6, 8))),
        Some(&0)
    );
    assert_eq!(
        impact.applied_capacity_overrides.get(&(WorkCenterId::new("WC-CNC-01"), d(2026, 6, 9))),
        Some(&0)
    );
    assert_eq!(
        impact.applied_capacity_overrides.get(&(WorkCenterId::new("WC-CNC-01"), d(2026, 6, 10))),
        Some(&0)
    );

    // All 3 orders (firm WO-CNC-101, child PLO-HOUSING-201, AND parent PLO-DRIVE-200) slip!
    // WO-CNC-101 slips 3 days (Tue 06-09 -> Fri 06-12); PLO-HOUSING-201 & PLO-DRIVE-200 cross the
    // weekend and slip 5 calendar days (Wed 06-10 -> Mon 06-15).
    assert_eq!(impact.delayed_orders.len(), 3);
    assert_eq!(impact.max_slip_days, 5);
    assert_eq!(impact.newly_late_orders, 3);

    let wo_delay = impact
        .delayed_orders
        .iter()
        .find(|o| o.order_id == "WO-CNC-101")
        .unwrap();
    assert_eq!(wo_delay.baseline_ctp_date, d(2026, 6, 9));
    assert_eq!(wo_delay.revised_ctp_date, d(2026, 6, 12)); // Fri
    assert_eq!(wo_delay.slip_days, 3);
    assert!(wo_delay.was_on_time && !wo_delay.still_on_time);
    assert_eq!(wo_delay.revised_delay_days, 3); // 3 days past Tue 06-09 due
    assert_eq!(wo_delay.causing_maintenance_orders, vec![brk.order.order_id.clone()]);

    let housing_delay = impact
        .delayed_orders
        .iter()
        .find(|o| o.order_id == "PLO-HOUSING-201")
        .unwrap();
    assert_eq!(housing_delay.baseline_ctp_date, d(2026, 6, 10));
    assert_eq!(housing_delay.revised_ctp_date, d(2026, 6, 15)); // Mon
    assert_eq!(housing_delay.slip_days, 5);
    assert_eq!(housing_delay.causing_maintenance_orders, vec![brk.order.order_id.clone()]);

    // Parent assembly PLO-DRIVE-200 runs on WC-ASSY-01 only, yet still slips via multi-level pegging
    // AND traces root cause all the way back to MO-BRK-CNC-001!
    let drive_delay = impact
        .delayed_orders
        .iter()
        .find(|o| o.order_id == "PLO-DRIVE-200")
        .unwrap();
    assert_eq!(drive_delay.baseline_ctp_date, d(2026, 6, 10));
    assert_eq!(drive_delay.revised_ctp_date, d(2026, 6, 15)); // Mon
    assert_eq!(drive_delay.slip_days, 5);
    assert_eq!(drive_delay.causing_maintenance_orders, vec![brk.order.order_id.clone()]);

    // Real bomcad-mrp OutageImpact and LateCompletion exceptions must be present!
    assert!(impact
        .outage_exceptions
        .iter()
        .any(|e| e.kind == CapacityExceptionKind::OutageImpact));
    assert!(impact
        .outage_exceptions
        .iter()
        .any(|e| e.kind == CapacityExceptionKind::LateCompletion));

    // 6. Execute repair: WaitingParts -> InProgress -> Issue Bearings -> Book Diagnostics -> Complete!
    let brk_id = brk.order.order_id.clone();
    reg.start_order(&store, &tech, &brk_id, d(2026, 6, 9)).unwrap();

    reg.issue_spares(
        &store,
        &tech,
        &brk_id,
        d(2026, 6, 9),
        vec![SparePartIssueInput {
            part_id: PartId::new("BRG-SPINDLE-6008"),
            qty: dec("2"),
            unit_cost: None, // Uses reservation unit cost $145.00
            storage_location: None,
        }],
    )
    .unwrap();

    reg.book_labor(
        &store,
        &tech,
        &brk_id,
        MaintenanceLaborInput {
            technician_id: "tech-maya".into(),
            work_date: d(2026, 6, 9),
            hours: dec("2.5"),
            hourly_rate: dec("110.00"),
            notes: Some("Spindle cartridge teardown & bearing extraction".into()),
        },
    )
    .unwrap();

    let repaired = reg
        .complete_order(
            &store,
            &tech,
            &brk_id,
            CompleteMaintenanceOrderInput {
                completion_date: d(2026, 6, 10),
                actual_downtime_minutes: 1380,
                completed_checklist_steps: vec![],
                spare_issues: vec![SparePartIssueInput {
                    part_id: PartId::new("SEAL-SPINDLE-KIT"),
                    qty: dec("1"),
                    unit_cost: None, // Uses reservation unit cost $48.50
                    storage_location: None,
                }],
                auto_issue_reserved_spares: false,
                labor_entries: vec![MaintenanceLaborInput {
                    technician_id: "tech-carlos".into(),
                    work_date: d(2026, 6, 10),
                    hours: dec("4.0"),
                    hourly_rate: dec("110.00"),
                    notes: Some("Bearing preload setup, runout <0.003mm & spindle warm-up".into()),
                }],
                root_cause: Some("Coolant labyrinth seal wear allowed mist ingress".into()),
                overhead_account: None,
                inventory_account: None,
                labor_account: None,
            },
        )
        .unwrap();

    assert_eq!(repaired.equipment.status, EquipmentStatus::Operational);
    assert_eq!(repaired.order.status, MaintenanceOrderStatus::Completed);
    // Parts: 2*145.00 (290.00) + 1*48.50 (48.50) = 338.50
    // Labor: 2.5*110.00 (275.00) + 4.0*110.00 (440.00) = 715.00
    // Total: 1053.50
    assert_eq!(repaired.order.total_parts_cost, dec("338.50"));
    assert_eq!(repaired.order.total_labor_cost, dec("715.00"));
    assert_eq!(repaired.order.total_maintenance_cost, dec("1053.50"));

    let je = repaired.journal_entry.expect("maintenance GL journal expected");
    je.validate_balanced().unwrap();
    assert_eq!(je.source_event_id, Some(repaired.events[0].id));
    let dr_overhead: Decimal = je
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::MACHINE_OVERHEAD_APPLIED)
        .map(|l| l.debit)
        .sum();
    let cr_inventory: Decimal = je
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::INVENTORY_RAW)
        .map(|l| l.credit)
        .sum();
    let cr_labor: Decimal = je
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::DIRECT_LABOR_APPLIED)
        .map(|l| l.credit)
        .sum();
    assert_eq!(dr_overhead, dec("1053.50"));
    assert_eq!(cr_inventory, dec("338.50"));
    assert_eq!(cr_labor, dec("715.00"));

    // 7. Capacity restored! APS outages are now empty and all CTP dates recover to baseline!
    assert!(reg.export_aps_outages(d(2026, 6, 8), d(2026, 6, 30)).is_empty());
    let post_repair_impact = reg
        .simulate_breakdown_ctp_impact(
            planning_date,
            &baseline_aps,
            &planned_orders,
            &pegging_links,
            d(2026, 6, 8),
            d(2026, 6, 30),
        )
        .unwrap();
    assert!(post_repair_impact.delayed_orders.is_empty());
    assert_eq!(
        post_repair_impact.impacted_schedule.order_ctps["WO-CNC-101"].ctp_date,
        d(2026, 6, 9)
    );
    assert_eq!(
        post_repair_impact.impacted_schedule.order_ctps["PLO-DRIVE-200"].ctp_date,
        d(2026, 6, 10)
    );

    // 8. Cold reopen JsonlSqliteStore from disk & verify deterministic MaintenanceRegistry::replay!
    drop(store);
    let reopened = JsonlSqliteStore::open(dir.path()).unwrap();
    let pm_events = reopened
        .query(&EventFilter {
            plant: Some(plant.clone()),
            aggregate_type: Some("pm".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(pm_events.len() >= 6);
    assert!(pm_events.iter().all(|e| e.event_type.starts_with("pm.")));

    let replayed = MaintenanceRegistry::replay(&reopened, &plant).unwrap();
    assert_eq!(replayed.all_equipment(), reg.all_equipment());
    assert_eq!(replayed.pm_plans(), reg.pm_plans());
    assert_eq!(replayed.orders(), reg.orders());
    assert_eq!(replayed.journals(), reg.journals());

    let replayed_je = replayed.journal(&je.id).unwrap();
    replayed_je.validate_balanced().unwrap();
    assert_eq!(replayed_je, &je);
}

#[test]
fn partial_day_pm_and_multi_machine_cell_aps_derating() {
    let store = InMemoryEventStore::new();
    let tech = shop_operator();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let cal = BusinessCalendar::for_country("US", 2026);

    // Two identical 3D printers sharing one 480-min/day WorkCenter (each contributes 50% = 240 min/day).
    let wc_cell = WorkCenter::new(
        "WC-3DP-CELL",
        plant.clone(),
        "Dual-Printer Additive Cell",
        WorkCenterKind::Printer3d,
        480,
        dec("35.00"),
        dec("20.00"),
        cal,
    );
    let rtg = Routing {
        id: RoutingId::new("RTG-BRACKET-A"),
        part_id: PartId::new("BRACKET-PA12"),
        revision: Revision::new("A"),
        plant: plant.clone(),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-3DP-CELL"),
            description: "Print batch of 8 brackets".into(),
            setup_minutes: dec("0"),
            run_minutes_per_unit: dec("60"), // 8 * 60 = 480 min = 1 full day on 2-printer cell
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
            min_send_ahead: None,
            auto_release_on_confirm: false,
        }],
    };

    let planned_orders = vec![PlannedOrder {
        id: "PLO-BRK-01".into(),
        part_id: PartId::new("BRACKET-PA12"),
        plant: plant.clone(),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: d(2026, 6, 15), // Mon
        due_date: d(2026, 6, 15),   // Mon
        qty: dec("8"),
        estimated_cost: dec("160.00"),
    }];
    let baseline_aps = ApsConfig::new(
        vec![wc_cell],
        BTreeMap::from([(PartId::new("BRACKET-PA12"), rtg)]),
        vec![],
    );

    let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-cell");
    let p_a = Equipment::new(
        "EQ-3DP-A",
        company.clone(),
        plant.clone(),
        "WC-3DP-CELL",
        "Printer Cell A",
        EquipmentCategory::Printer3d,
        "PRINTER-A-01",
        "Bambu Lab",
        d(2026, 1, 1),
        EquipmentCriticality::Standard,
    )
    .with_capacity_share(dec("0.5"));
    let p_b = Equipment::new(
        "EQ-3DP-B",
        company.clone(),
        plant.clone(),
        "WC-3DP-CELL",
        "Printer Cell B",
        EquipmentCategory::Printer3d,
        "PRINTER-B-02",
        "Bambu Lab",
        d(2026, 1, 1),
        EquipmentCriticality::Standard,
    )
    .with_capacity_share(dec("0.5"));
    reg.register_equipment(&store, &tech, p_a).unwrap();
    reg.register_equipment(&store, &tech, p_b).unwrap();

    // Printer A breaks down Mon 06-15 -> Tue 06-16 (cell drops from 480 -> 240 min/day, NOT 0!)
    reg.report_breakdown(
        &store,
        &tech,
        ReportBreakdownInput {
            order_id: None,
            equipment_id: EquipmentId::new("EQ-3DP-A"),
            reported_date: d(2026, 6, 15),
            estimated_repair_end: d(2026, 6, 16),
            estimated_downtime_minutes: 960,
            failure_mode: "Extruder gear stripped".into(),
            description: "Extruder drive slippage".into(),
            technician_cost_center: CostCenter::new("CC-MAINT-US01"),
            currency: Currency::USD,
            spare_reservations: vec![],
            waiting_for_parts: false,
        },
    )
    .unwrap();

    // Printer B also has a 120-minute scheduled PM on Mon 06-15 -> Mon drops to 480 - 240 - 120 = 120 min!
    let pm_b = reg
        .create_order(
            &store,
            &tech,
            CreateMaintenanceOrderInput {
                order_id: None,
                equipment_id: EquipmentId::new("EQ-3DP-B"),
                kind: MaintenanceOrderKind::Preventive,
                description: "Nozzle swap & bed tramming".into(),
                technician_cost_center: CostCenter::new("CC-MAINT-US01"),
                currency: Currency::USD,
                scheduled_start: d(2026, 6, 15),
                scheduled_end: d(2026, 6, 15),
                estimated_downtime_minutes: 120,
                checklist: vec![],
                spare_reservations: vec![],
                created_on: d(2026, 6, 14),
            },
        )
        .unwrap();

    let impact = reg
        .simulate_breakdown_ctp_impact(
            d(2026, 6, 15),
            &baseline_aps,
            &planned_orders,
            &[],
            d(2026, 6, 15),
            d(2026, 6, 30),
        )
        .unwrap();

    // Verify exact combined derating: Mon = 120 min, Tue = 240 min; remaining 120 min spills onto Wed 06-17!
    assert_eq!(
        impact.applied_capacity_overrides.get(&(WorkCenterId::new("WC-3DP-CELL"), d(2026, 6, 15))),
        Some(&120)
    );
    assert_eq!(
        impact.applied_capacity_overrides.get(&(WorkCenterId::new("WC-3DP-CELL"), d(2026, 6, 16))),
        Some(&240)
    );
    assert_eq!(
        impact.impacted_schedule.order_ctps["PLO-BRK-01"].ctp_date,
        d(2026, 6, 17) // Mon 120 + Tue 240 + Wed 120 = 480 min!
    );

    // Cancel Printer B's PM -> Mon recovers to 240 min -> Mon 240 + Tue 240 = 480 min -> finishes Tue 06-16!
    reg.cancel_order(&store, &tech, &pm_b.order.order_id, d(2026, 6, 15), "Deferred due to Printer A breakdown")
        .unwrap();
    let impact_after_defer = reg
        .simulate_breakdown_ctp_impact(
            d(2026, 6, 15),
            &baseline_aps,
            &planned_orders,
            &[],
            d(2026, 6, 15),
            d(2026, 6, 30),
        )
        .unwrap();
    assert_eq!(
        impact_after_defer
            .applied_capacity_overrides
            .get(&(WorkCenterId::new("WC-3DP-CELL"), d(2026, 6, 15))),
        Some(&240)
    );
    assert_eq!(
        impact_after_defer.impacted_schedule.order_ctps["PLO-BRK-01"].ctp_date,
        d(2026, 6, 16)
    );
}

#[test]
fn overlapping_pm_and_breakdown_waiting_parts_and_multi_plant_replay_isolation() {
    let dir = tempdir().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    let admin = Actor::system_admin("admin-global");
    let us_plant = PlantId::new("US-01");
    let de_plant = PlantId::new("DE-01");

    let mut us_reg = MaintenanceRegistry::new(us_plant.clone(), "pm-us01");
    let mut de_reg = MaintenanceRegistry::new(de_plant.clone(), "pm-de01")
        .with_default_currency(Currency::EUR);

    // Register one asset in US-01 and one in DE-01 inside the SAME JsonlSqliteStore
    let us_cnc = Equipment::new(
        "EQ-US-CNC-02",
        CompanyCode::new("US01"),
        us_plant.clone(),
        "WC-US-CNC-02",
        "DMG Mori 5-Axis Mill",
        EquipmentCategory::CncMill,
        "DMG-US-002",
        "DMG Mori",
        d(2026, 1, 1),
        EquipmentCriticality::Critical,
    );
    us_reg.register_equipment(&store, &admin, us_cnc).unwrap();

    let de_assy = Equipment::new(
        "EQ-DE-ASSY-01",
        CompanyCode::new("DE01"),
        de_plant.clone(),
        "WC-DE-ASSY-01",
        "Munich Torque Assembly Station",
        EquipmentCategory::AssemblyStation,
        "NORD-TS-404",
        "Nordwerk Hydraulics",
        d(2026, 1, 1),
        EquipmentCriticality::Standard,
    );
    de_reg.register_equipment(&store, &admin, de_assy).unwrap();

    // DE-01 has a standalone CalendarIntervalDays(30) plan with 5-day advance call horizon
    let de_plan = PmPlan::new(
        "PM-DE-TORQUE-30D",
        "EQ-DE-ASSY-01",
        "Monthly Torque Wrench Calibration",
        PmTrigger::CalendarIntervalDays(30),
        vec![ChecklistTask::new(10, "Verify +/- 2% torque accuracy", true)],
        45,
        vec![],
        CostCenter::new("CC-MAINT-DE01"),
        d(2026, 1, 1),
    )
    .with_order_kind(MaintenanceOrderKind::Calibration)
    .with_call_horizon_days(5);
    de_reg.register_pm_plan(&store, &admin, de_plan).unwrap();

    // At day 26 (2026-01-27), due date 2026-01-31 is within 5-day call horizon -> spawns scheduled for 01-31!
    let de_eval = de_reg
        .evaluate_due_pm_orders(&store, &admin, d(2026, 1, 27))
        .unwrap();
    assert_eq!(de_eval.spawned_orders.len(), 1);
    assert_eq!(de_eval.spawned_orders[0].scheduled_start, d(2026, 1, 31));
    assert_eq!(de_eval.spawned_orders[0].currency, Currency::EUR);

    // US-01: schedule a PM, then suffer an unplanned breakdown on the SAME machine!
    let pm = us_reg
        .create_order(
            &store,
            &admin,
            CreateMaintenanceOrderInput {
                order_id: None,
                equipment_id: EquipmentId::new("EQ-US-CNC-02"),
                kind: MaintenanceOrderKind::Preventive,
                description: "Way-lube filter swap".into(),
                technician_cost_center: CostCenter::new("CC-MAINT-US01"),
                currency: Currency::USD,
                scheduled_start: d(2026, 6, 12),
                scheduled_end: d(2026, 6, 12),
                estimated_downtime_minutes: 60,
                checklist: vec![],
                spare_reservations: vec![],
                created_on: d(2026, 6, 10),
            },
        )
        .unwrap();

    let brk = us_reg
        .report_breakdown(
            &store,
            &admin,
            ReportBreakdownInput {
                order_id: None,
                equipment_id: EquipmentId::new("EQ-US-CNC-02"),
                reported_date: d(2026, 6, 12), // Fri
                estimated_repair_end: d(2026, 6, 16), // Tue (spans weekend!)
                estimated_downtime_minutes: 1440,
                failure_mode: "Drawbar Belleville spring fracture".into(),
                description: "Tool unclamping fault on spindle".into(),
                technician_cost_center: CostCenter::new("CC-MAINT-US01"),
                currency: Currency::USD,
                spare_reservations: vec![],
                waiting_for_parts: false,
            },
        )
        .unwrap();
    assert_eq!(brk.equipment.status, EquipmentStatus::BreakdownDown);
    assert_eq!(brk.order.status, MaintenanceOrderStatus::InProgress);

    // Verify horizon clipping on weekend-spanning breakdown (clip to Mon 06-15..=06-30)
    let clipped = us_reg.export_aps_outages(d(2026, 6, 15), d(2026, 6, 30));
    assert_eq!(clipped.len(), 1);
    assert_eq!(clipped[0].order_id, brk.order.order_id);
    assert_eq!(clipped[0].start_date, d(2026, 6, 15));
    assert_eq!(clipped[0].end_date, d(2026, 6, 16));

    // Mid-repair: discover broken drawbar, move to WaitingParts and reserve emergency spare
    let waiting = us_reg
        .mark_waiting_parts(
            &store,
            &admin,
            &brk.order.order_id,
            d(2026, 6, 12),
            "Overnighting Belleville stack from DMG Mori",
            vec![SparePartReservation::new(
                "SPRING-BELLEVILLE-STACK",
                dec("1"),
                dec("320.00"),
                StorageLocation::new("SPARES"),
            )],
        )
        .unwrap();
    assert_eq!(waiting.order.status, MaintenanceOrderStatus::WaitingParts);
    assert_eq!(waiting.equipment.status, EquipmentStatus::BreakdownDown);

    // Completing the PM while breakdown is STILL open must keep equipment in BreakdownDown!
    let pm_done = us_reg
        .complete_order(
            &store,
            &admin,
            &pm.order.order_id,
            CompleteMaintenanceOrderInput {
                completion_date: d(2026, 6, 12),
                actual_downtime_minutes: 45,
                completed_checklist_steps: vec![],
                spare_issues: vec![],
                auto_issue_reserved_spares: false,
                labor_entries: vec![],
                root_cause: None,
                overhead_account: None,
                inventory_account: None,
                labor_account: None,
            },
        )
        .unwrap();
    assert_eq!(pm_done.equipment.status, EquipmentStatus::BreakdownDown);
    assert!(pm_done.journal_entry.is_none()); // Zero-cost PM emits no empty journal

    // Parts arrive Monday -> resume & complete breakdown -> equipment returns to Operational!
    us_reg
        .start_order(&store, &admin, &brk.order.order_id, d(2026, 6, 15))
        .unwrap();
    let brk_done = us_reg
        .complete_order(
            &store,
            &admin,
            &brk.order.order_id,
            CompleteMaintenanceOrderInput {
                completion_date: d(2026, 6, 16),
                actual_downtime_minutes: 1200,
                completed_checklist_steps: vec![],
                spare_issues: vec![],
                auto_issue_reserved_spares: true,
                labor_entries: vec![MaintenanceLaborInput {
                    technician_id: "tech-maya".into(),
                    work_date: d(2026, 6, 16),
                    hours: dec("5.0"),
                    hourly_rate: dec("100.00"),
                    notes: Some("Drawbar rebuild & pull-force test".into()),
                }],
                root_cause: Some("Fatigue crack at 18,000 tool-change cycles".into()),
                overhead_account: None,
                inventory_account: None,
                labor_account: None,
            },
        )
        .unwrap();
    assert_eq!(brk_done.equipment.status, EquipmentStatus::Operational);
    assert_eq!(brk_done.order.total_parts_cost, dec("320.00"));
    assert_eq!(brk_done.order.total_labor_cost, dec("500.00"));
    assert_eq!(brk_done.order.total_maintenance_cost, dec("820.00"));
    brk_done.journal_entry.as_ref().unwrap().validate_balanced().unwrap();

    // Replay BOTH plants independently from the SAME shared store and verify zero cross-plant leakage!
    let mut replayed_us = MaintenanceRegistry::replay(&store, &us_plant).unwrap();
    let replayed_de = MaintenanceRegistry::replay(&store, &de_plant).unwrap();

    assert_eq!(replayed_us.all_equipment().len(), 1);
    assert!(replayed_us.equipment(&EquipmentId::new("EQ-US-CNC-02")).is_some());
    assert!(replayed_us.equipment(&EquipmentId::new("EQ-DE-ASSY-01")).is_none());
    assert_eq!(replayed_us.orders(), us_reg.orders());
    assert_eq!(replayed_us.journals(), us_reg.journals());

    assert_eq!(replayed_de.all_equipment().len(), 1);
    assert!(replayed_de.equipment(&EquipmentId::new("EQ-DE-ASSY-01")).is_some());
    assert!(replayed_de.equipment(&EquipmentId::new("EQ-US-CNC-02")).is_none());
    assert_eq!(replayed_de.orders(), de_reg.orders());

    // Continuing to mutate the replayed US registry must generate non-colliding IDs!
    let next_order = replayed_us
        .create_order(
            &store,
            &admin,
            CreateMaintenanceOrderInput {
                order_id: None,
                equipment_id: EquipmentId::new("EQ-US-CNC-02"),
                kind: MaintenanceOrderKind::Calibration,
                description: "Post-repair laser interferometer check".into(),
                technician_cost_center: CostCenter::new("CC-MAINT-US01"),
                currency: Currency::USD,
                scheduled_start: d(2026, 6, 17),
                scheduled_end: d(2026, 6, 17),
                estimated_downtime_minutes: 90,
                checklist: vec![],
                spare_reservations: vec![],
                created_on: d(2026, 6, 16),
            },
        )
        .unwrap();
    assert_eq!(next_order.order.order_id.as_str(), "MO-CAL-0003");
}

#[test]
fn what_if_scenario_direct_integration_with_exported_outages() {
    use bomcad_mrp::{
        IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart, WhatIfScenario,
    };

    let store = InMemoryEventStore::new();
    let tech = shop_operator();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let cal = BusinessCalendar::for_country("US", 2026);
    let planning_date = d(2026, 6, 8); // Mon

    let wc_cnc = WorkCenter::new(
        "WC-CNC-WI",
        plant.clone(),
        "CNC Cell What-If",
        WorkCenterKind::Cnc,
        480,
        dec("60.00"),
        dec("90.00"),
        cal.clone(),
    );
    let rtg = Routing {
        id: RoutingId::new("RTG-WI-A"),
        part_id: PartId::new("PLATE-AL"),
        revision: Revision::new("A"),
        plant: plant.clone(),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-CNC-WI"),
            description: "Mill aluminum plate".into(),
            setup_minutes: dec("0"),
            run_minutes_per_unit: dec("96"), // qty 5 = 480 min = 1 full day
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
            min_send_ahead: None,
            auto_release_on_confirm: false,
        }],
    };

    let mrp_input = MrpInput {
        planning_date,
        calendar: cal,
        parts: vec![MrpPart {
            part_id: PartId::new("PLATE-AL"),
            plant: plant.clone(),
            lead_days: 1,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Make,
            unit_cost: dec("80.00"),
            ..Default::default()
        }],
        bom_edges: vec![],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-WI-1".into(),
            part_id: PartId::new("PLATE-AL"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 10), // Wed -> MRP start Tue 06-09
            qty: dec("5"),
        }],
        ..Default::default()
    };
    let aps_cfg = ApsConfig::new(
        vec![wc_cnc.clone()],
        BTreeMap::from([(PartId::new("PLATE-AL"), rtg)]),
        vec![],
    );

    let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-wi");
    reg.register_equipment(
        &store,
        &tech,
        Equipment::new(
            "EQ-CNC-WI",
            company,
            plant,
            "WC-CNC-WI",
            "What-If Mill",
            EquipmentCategory::CncMill,
            "CNC-WI-01",
            "Haas",
            d(2026, 1, 1),
            EquipmentCriticality::Critical,
        ),
    )
    .unwrap();

    reg.report_breakdown(
        &store,
        &tech,
        ReportBreakdownInput {
            order_id: None,
            equipment_id: EquipmentId::new("EQ-CNC-WI"),
            reported_date: d(2026, 6, 9),       // Tue
            estimated_repair_end: d(2026, 6, 11), // Thu (3 working days down)
            estimated_downtime_minutes: 1440,
            failure_mode: "Servo amplifier fault".into(),
            description: "X-axis drive tripped".into(),
            technician_cost_center: CostCenter::new("CC-MAINT-US01"),
            currency: Currency::USD,
            spare_reservations: vec![],
            waiting_for_parts: false,
        },
    )
    .unwrap();

    let outages = reg.export_aps_outages_for_work_centers(&[wc_cnc], d(2026, 6, 8), d(2026, 6, 30));
    assert_eq!(outages.len(), 1);

    let mut scenario = WhatIfScenario::new("CNC Breakdown Impact", mrp_input).with_aps(aps_cfg);
    for o in &outages {
        scenario = scenario.apply(o.to_what_if_delta());
    }
    let res = scenario.run().unwrap();
    assert_eq!(res.diff.delayed_root_orders.len(), 1);
    assert_eq!(res.diff.delayed_root_orders[0].root_demand_id, "SO-WI-1");
    assert_eq!(res.diff.delayed_root_orders[0].scenario_feasible_date, d(2026, 6, 12)); // Fri!
}

#[test]
fn rt3_p2_008_concurrent_meter_readings_and_breakdowns_preserve_all_updates() {
    use std::sync::{Arc, Barrier};

    let store = Arc::new(InMemoryEventStore::new());
    let tech = shop_operator();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let eq_id = EquipmentId::new("EQ-CONC-01");

    let mut setup = MaintenanceRegistry::new(plant.clone(), "pm-setup");
    let mut eq = Equipment::new(
        eq_id.as_str(),
        company,
        plant.clone(),
        "WC-CNC-01",
        "Concurrent Mill",
        EquipmentCategory::CncMill,
        "CNC-CONC-01",
        "DMG Mori",
        d(2026, 1, 1),
        EquipmentCriticality::Critical,
    );
    eq.runtime_hours = dec("100");
    eq.cycle_count = 500;
    setup.register_equipment(store.as_ref(), &tech, eq).unwrap();

    // 1. Two concurrent `record_meter_reading` calls (+10h and +20h on 100h base) MUST replay to 130h!
    let barrier_meter = Arc::new(Barrier::new(2));
    let mut meter_handles = Vec::new();
    for (idx, (dh, dc)) in [(dec("10"), 50u64), (dec("20"), 100u64)]
        .into_iter()
        .enumerate()
    {
        let st = store.clone();
        let bar = barrier_meter.clone();
        let pl = plant.clone();
        let eq_c = eq_id.clone();
        let actor = tech.clone();
        meter_handles.push(std::thread::spawn(move || {
            let mut reg = MaintenanceRegistry::replay(st.as_ref(), &pl)
                .unwrap()
                .with_writer_id(format!("pm-meter-{idx}"));
            bar.wait();
            reg.record_meter_reading(st.as_ref(), &actor, &eq_c, dh, dc, d(2026, 6, 10))
        }));
    }
    for h in meter_handles {
        h.join().unwrap().expect("concurrent meter reading must succeed via OCC retry");
    }

    let after_meters = MaintenanceRegistry::replay(store.as_ref(), &plant).unwrap();
    let eq_after = after_meters.equipment(&eq_id).unwrap();
    assert_eq!(
        eq_after.runtime_hours,
        dec("130"),
        "concurrent +10h and +20h on 100h base must sum to 130h with no lost update"
    );
    assert_eq!(eq_after.cycle_count, 650);
    assert_eq!(after_meters.meter_readings(&eq_id).len(), 2);

    // 2. Two concurrent `report_breakdown` calls MUST generate distinct IDs and preserve BOTH orders!
    let barrier_brk = Arc::new(Barrier::new(2));
    let mut brk_handles = Vec::new();
    for (idx, desc) in ["Spindle bearing seizure", "Coolant pump pressure drop"]
        .into_iter()
        .enumerate()
    {
        let st = store.clone();
        let bar = barrier_brk.clone();
        let pl = plant.clone();
        let eq_c = eq_id.clone();
        let actor = tech.clone();
        brk_handles.push(std::thread::spawn(move || {
            let mut reg = MaintenanceRegistry::replay(st.as_ref(), &pl)
                .unwrap()
                .with_writer_id(format!("pm-brk-{idx}"));
            bar.wait();
            reg.report_breakdown(
                st.as_ref(),
                &actor,
                ReportBreakdownInput {
                    order_id: None,
                    equipment_id: eq_c,
                    reported_date: d(2026, 6, 11),
                    estimated_repair_end: d(2026, 6, 12),
                    estimated_downtime_minutes: 240,
                    failure_mode: format!("Failure mode {idx}"),
                    description: desc.into(),
                    technician_cost_center: CostCenter::new("CC-MAINT-US01"),
                    currency: Currency::USD,
                    spare_reservations: vec![],
                    waiting_for_parts: false,
                },
            )
        }));
    }
    let mut created_ids = Vec::new();
    for h in brk_handles {
        let out = h
            .join()
            .unwrap()
            .expect("concurrent breakdown report must succeed via OCC retry");
        created_ids.push(out.order.order_id);
    }
    assert_ne!(
        created_ids[0], created_ids[1],
        "concurrent report_breakdown calls must never generate duplicate order IDs"
    );

    let after_brks = MaintenanceRegistry::replay(store.as_ref(), &plant).unwrap();
    assert_eq!(
        after_brks.orders().len(),
        2,
        "both concurrent breakdown orders must survive replay without overwriting each other"
    );
}

#[test]
fn rt3_p2_004_pm_plan_and_aps_bridge_handle_naive_date_max_without_panic() {
    use bomcad_maintenance::{MaintenanceOrderId, WorkCenterOutage};
    use chrono::Duration;

    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let eq = Equipment::new(
        "EQ-DATE-MAX",
        company,
        plant.clone(),
        "WC-MAX",
        "Max Date Mill",
        EquipmentCategory::CncMill,
        "SN-MAX",
        "Haas",
        d(2026, 1, 1),
        EquipmentCriticality::Standard,
    );
    let plan = PmPlan {
        plan_id: PmPlanId::new("PM-MAX-1"),
        equipment_id: EquipmentId::new("EQ-DATE-MAX"),
        name: "Calendar PM".into(),
        order_kind: MaintenanceOrderKind::Preventive,
        trigger: PmTrigger::CalendarIntervalDays(30),
        call_horizon_days: 7,
        last_completed_date: NaiveDate::MAX,
        last_completed_hours: Decimal::ZERO,
        last_completed_cycles: 0,
        estimated_downtime_minutes: 120,
        checklist_tasks: vec![],
        required_spares: vec![],
        technician_cost_center: CostCenter::new("CC-MAINT"),
        active: true,
    };
    assert_eq!(plan.next_calendar_due_date(), None);
    assert!(plan.evaluate_due(&eq, NaiveDate::MAX).is_none());

    let cal = BusinessCalendar::standard_mon_fri("US-01-STD");
    let wc = WorkCenter::new(
        "WC-MAX",
        plant,
        "Max Mill",
        WorkCenterKind::Cnc,
        480,
        dec("50"),
        dec("60"),
        cal,
    );
    let outage = WorkCenterOutage {
        order_id: MaintenanceOrderId::new("MO-MAX-1"),
        equipment_id: EquipmentId::new("EQ-DATE-MAX"),
        work_center_id: WorkCenterId::new("WC-MAX"),
        kind: MaintenanceOrderKind::Breakdown,
        start_date: NaiveDate::MAX - Duration::days(2),
        end_date: NaiveDate::MAX,
        downtime_minutes: 960,
        capacity_share: Decimal::ONE,
        reduced_capacity_minutes: 0,
        reason: "breakdown".into(),
    };
    let lost = outage.daily_lost_minutes_for_work_center(&wc);
    assert!(lost.len() <= 3);
}

#[test]
fn regression_rt3_p3_p0_01_meter_decimal_max_overflow_rejected_without_panic() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("pm-admin");
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-overflow-test");

    let mut eq = Equipment::new(
        "EQ-OVF-1",
        company.clone(),
        plant.clone(),
        "WC-OVF-1",
        "CNC Overflow Mill",
        EquipmentCategory::CncMill,
        "SN-OVF-1",
        "Haas",
        d(2025, 1, 1),
        EquipmentCriticality::Critical,
    );
    eq.runtime_hours = dec("10");
    reg.register_equipment(&store, &admin, eq).unwrap();

    let err = reg
        .record_meter_reading(
            &store,
            &admin,
            &EquipmentId::new("EQ-OVF-1"),
            Decimal::MAX,
            0,
            d(2026, 4, 15),
        )
        .expect_err("Decimal::MAX meter reading on equipment with 10h must return Validation error, never panic");
    assert!(
        matches!(err, ErpError::Validation(_)),
        "expected ErpError::Validation on meter overflow, got {err:?}"
    );
    assert_eq!(
        reg.equipment(&EquipmentId::new("EQ-OVF-1"))
            .unwrap()
            .runtime_hours,
        dec("10")
    );
}

#[test]
fn regression_rt3_p4_p0_05_agent_and_auditor_cannot_mutate_equipment_or_pm_plans() {
    let store = InMemoryEventStore::new();
    let tech = shop_operator();
    let auditor = auditor_actor();
    let agent = Actor {
        id: "copilot-agent".into(),
        display_name: "Autonomous Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-rbac-rt3-p4");

    let spindle = Equipment::new(
        "EQ-CNC-SPINDLE-01",
        company.clone(),
        plant.clone(),
        "WC-CNC-01",
        "5-Axis CNC Spindle",
        EquipmentCategory::CncMill,
        "SN-SPINDLE-01",
        "Haas",
        d(2025, 1, 1),
        EquipmentCriticality::Critical,
    );

    // Neither Role::Agent nor Role::Auditor may register equipment.
    assert!(matches!(
        reg.register_equipment(&store, &agent, spindle.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        reg.register_equipment(&store, &auditor, spindle.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    assert_eq!(store.query(&EventFilter::default()).unwrap().len(), 0);

    // Authorized shop floor operator registers the equipment.
    reg.register_equipment(&store, &tech, spindle).unwrap();
    let events_after_eq = store.query(&EventFilter::default()).unwrap().len();

    let safety_plan = PmPlan::new(
        PmPlanId::new("PM-SPINDLE-SAFETY"),
        EquipmentId::new("EQ-CNC-SPINDLE-01"),
        "Spindle Bearing Safety Inspection",
        PmTrigger::RuntimeHoursInterval(dec("250")),
        vec![ChecklistTask::new(1, "Check spindle runout <= 0.005 mm", true)],
        90,
        Vec::new(),
        "CC-US-MAINT",
        d(2026, 1, 1),
    );

    // Neither Role::Agent nor Role::Auditor may register a PM plan.
    assert!(matches!(
        reg.register_pm_plan(&store, &agent, safety_plan.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        reg.register_pm_plan(&store, &auditor, safety_plan.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    assert_eq!(
        store.query(&EventFilter::default()).unwrap().len(),
        events_after_eq
    );

    // Authorized shop floor operator registers the active safety plan.
    reg.register_pm_plan(&store, &tech, safety_plan.clone())
        .unwrap();
    let events_after_plan = store.query(&EventFilter::default()).unwrap().len();

    // Neither Role::Agent nor Role::Auditor may update or deactivate a safety PM plan.
    let mut deactivated = safety_plan.clone();
    deactivated.active = false;
    assert!(matches!(
        reg.update_pm_plan(&store, &agent, deactivated.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        reg.update_pm_plan(&store, &auditor, deactivated),
        Err(ErpError::Unauthorized { .. })
    ));
    assert_eq!(
        store.query(&EventFilter::default()).unwrap().len(),
        events_after_plan
    );
    assert!(
        reg.pm_plan(&PmPlanId::new("PM-SPINDLE-SAFETY"))
            .unwrap()
            .active,
        "safety PM plan must remain active after unauthorized update attempts"
    );
}

#[test]
fn rt4_p3_p1_02_meter_auth_before_oracle_scoped_pm_eval_replay_hardening_and_spare_guards() {
    use bomcad_erp_core::{EventEnvelope, SerialNo};

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let plant = PlantId::new("SHARED-PM-01");
    let us_planner = Actor {
        id: "us-planner".into(),
        display_name: "US Planner".into(),
        roles: vec![Role::Planner],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![plant.clone()],
    };
    let de_planner = Actor {
        id: "de-planner".into(),
        display_name: "DE Planner".into(),
        roles: vec![Role::Planner],
        allowed_companies: vec![CompanyCode::new("DE01")],
        allowed_plants: vec![plant.clone()],
    };

    let mut reg = MaintenanceRegistry::new(plant.clone(), "pm-rt4-p3");
    let eq_us = Equipment::new(
        "EQ-P3-US-1",
        CompanyCode::new("US01"),
        plant.clone(),
        WorkCenterId::new("WC-US"),
        "US Mill",
        EquipmentCategory::CncMill,
        SerialNo::new("SN-P3-US-1"),
        "Nordwerk Machines",
        d(2026, 1, 1),
        EquipmentCriticality::Critical,
    )
    .with_initial_meters(dec("500"), 1000);
    let eq_de = Equipment::new(
        "EQ-P3-DE-1",
        CompanyCode::new("DE01"),
        plant.clone(),
        WorkCenterId::new("WC-DE"),
        "DE Mill",
        EquipmentCategory::CncMill,
        SerialNo::new("SN-P3-DE-1"),
        "Nordwerk Machines",
        d(2026, 1, 1),
        EquipmentCriticality::Critical,
    )
    .with_initial_meters(dec("500"), 1000);
    reg.register_equipment(&store, &admin, eq_us).unwrap();
    reg.register_equipment(&store, &admin, eq_de).unwrap();

    // 1. Unauthorized actor probing record_absolute_meter_reading with lower meter values MUST get Unauthorized (never monotonic meter oracle!)
    let err_probe = reg
        .record_absolute_meter_reading(
            &store,
            &de_planner,
            &EquipmentId::new("EQ-P3-US-1"),
            dec("100"),
            50,
            d(2026, 2, 1),
        )
        .expect_err("cross-company meter probe must fail with Unauthorized");
    assert!(
        matches!(err_probe, ErpError::Unauthorized { .. }),
        "expected Unauthorized before meter comparison, got {err_probe:?}"
    );

    // 2. Shared plant with due PM plans for BOTH US01 and DE01: us_planner spawns ONLY US01 order (not DoS'd by DE01!)
    let plan_us = PmPlan::new(
        "PM-P3-US",
        "EQ-P3-US-1",
        "US 30d PM",
        PmTrigger::CalendarIntervalDays(30),
        vec![ChecklistTask::new(10, "Inspect spindle", true)],
        30,
        vec![],
        CostCenter::new("CC-US"),
        d(2026, 1, 1),
    );
    let plan_de = PmPlan::new(
        "PM-P3-DE",
        "EQ-P3-DE-1",
        "DE 30d PM",
        PmTrigger::CalendarIntervalDays(30),
        vec![ChecklistTask::new(10, "Inspect spindle", true)],
        30,
        vec![],
        CostCenter::new("CC-DE"),
        d(2026, 1, 1),
    );
    reg.register_pm_plan(&store, &us_planner, plan_us).unwrap();
    reg.register_pm_plan(&store, &de_planner, plan_de).unwrap();

    let eval_us = reg
        .evaluate_due_pm_orders(&store, &us_planner, d(2026, 2, 15))
        .expect("US planner must evaluate due US PM orders without being DoS'd by DE equipment");
    assert_eq!(eval_us.spawned_orders.len(), 1);
    assert_eq!(eval_us.spawned_orders[0].company, CompanyCode::new("US01"));
    let us_order_id = eval_us.spawned_orders[0].order_id.clone();

    // 3. set_spare_unit_cost rejects negative cost & try_set_spare_unit_cost returns Validation error
    reg.set_spare_unit_cost("SPARE-A", dec("25.00"));
    reg.set_spare_unit_cost("SPARE-A", dec("-99.00"));
    assert!(matches!(
        reg.try_set_spare_unit_cost("SPARE-A", dec("-1.00")),
        Err(ErpError::Validation(_))
    ));

    // 4. create_order / report_breakdown / mark_waiting_parts require res.issued_qty == 0
    let mut bad_res = SparePartReservation::new("SPARE-A", dec("2"), dec("25.00"), "SPARES");
    bad_res.issued_qty = dec("1");
    assert!(matches!(
        reg.create_order(
            &store,
            &us_planner,
            CreateMaintenanceOrderInput {
                order_id: Some("MO-BAD-RES-1".into()),
                equipment_id: "EQ-P3-US-1".into(),
                kind: MaintenanceOrderKind::Preventive,
                description: "Bad reservation".into(),
                technician_cost_center: CostCenter::new("CC-US"),
                currency: Currency::USD,
                checklist: vec![],
                estimated_downtime_minutes: 30,
                scheduled_start: d(2026, 2, 16),
                scheduled_end: d(2026, 2, 16),
                spare_reservations: vec![bad_res.clone()],
                created_on: d(2026, 2, 15),
            },
        ),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        reg.report_breakdown(
            &store,
            &us_planner,
            ReportBreakdownInput {
                order_id: Some("BRK-BAD-RES-1".into()),
                equipment_id: "EQ-P3-US-1".into(),
                failure_mode: "Spindle fault".into(),
                description: "Bad reservation".into(),
                technician_cost_center: CostCenter::new("CC-US"),
                currency: Currency::USD,
                estimated_downtime_minutes: 60,
                reported_date: d(2026, 2, 16),
                estimated_repair_end: d(2026, 2, 16),
                spare_reservations: vec![bad_res.clone()],
                waiting_for_parts: false,
            },
        ),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        reg.mark_waiting_parts(
            &store,
            &us_planner,
            &us_order_id,
            d(2026, 2, 16),
            "waiting",
            vec![bad_res],
        ),
        Err(ErpError::Validation(_))
    ));

    // Complete the US order so it becomes terminal.
    reg.complete_order(
        &store,
        &admin,
        &us_order_id,
        CompleteMaintenanceOrderInput {
            completion_date: d(2026, 2, 16),
            actual_downtime_minutes: 20,
            completed_checklist_steps: vec![(10, Some("OK".into()))],
            spare_issues: vec![],
            auto_issue_reserved_spares: false,
            labor_entries: vec![],
            root_cause: Some("Routine".into()),
            overhead_account: None,
            inventory_account: None,
            labor_account: None,
        },
    )
    .unwrap();

    // 5. Replay hardening: cross-tenant equipment overwrite, negative delta_hours, cross-tenant order mutation, and terminal order mutation MUST all fail replay!
    let base_events = store
        .query(&EventFilter {
            plant: Some(plant.clone()),
            aggregate_type: Some("pm".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(!base_events.is_empty(), "expected persisted pm events before tamper replay");

    let test_tampered = |tampered_ev: EventEnvelope, label: &str| {
        let s = InMemoryEventStore::new();
        s.append(&base_events).unwrap();
        s.append(&[tampered_ev]).unwrap();
        let err = MaintenanceRegistry::replay(&s, &plant)
            .expect_err(&format!("{label} must be rejected by apply_event replay"));
        assert!(matches!(err, ErpError::Validation(_)), "{label}: {err:?}");
    };

    // 5a. Cross-tenant overwrite on pm.equipment_registered
    let spoof_eq = Equipment::new(
        "EQ-P3-US-1",
        CompanyCode::new("DE01"),
        plant.clone(),
        WorkCenterId::new("WC-DE"),
        "Hijacked",
        EquipmentCategory::CncMill,
        SerialNo::new("SN-HIJACK"),
        "Fake",
        d(2026, 1, 1),
        EquipmentCriticality::Standard,
    );
    test_tampered(
        EventEnvelope::new(
            CompanyCode::new("DE01"),
            Some(plant.clone()),
            "attacker",
            "forged",
            "pm",
            format!("plant:{plant}"),
            "pm.equipment_registered",
            serde_json::json!({ "equipment": spoof_eq }),
        ),
        "cross-tenant equipment overwrite",
    );

    // 5b. Negative delta_hours on pm.meter_recorded
    test_tampered(
        EventEnvelope::new(
            CompanyCode::new("US01"),
            Some(plant.clone()),
            "attacker",
            "forged",
            "pm",
            format!("plant:{plant}"),
            "pm.meter_recorded",
            serde_json::json!({
                "reading": {
                    "reading_id": "MTR-NEG",
                    "equipment_id": "EQ-P3-US-1",
                    "reading_date": "2026-02-17",
                    "delta_hours": "-50",
                    "delta_cycles": 0,
                    "cumulative_hours": "450",
                    "cumulative_cycles": 1000,
                    "recorded_by": "attacker"
                }
            }),
        ),
        "negative delta_hours on pm.meter_recorded",
    );

    // 5c. Cross-tenant pm.order_started (DE01 targeting US01 order) & terminal order mutation (US01 reopening Completed order)
    test_tampered(
        EventEnvelope::new(
            CompanyCode::new("DE01"),
            Some(plant.clone()),
            "attacker",
            "forged",
            "pm",
            format!("plant:{plant}"),
            "pm.order_started",
            serde_json::json!({
                "order_id": us_order_id,
                "start_date": "2026-02-17"
            }),
        ),
        "cross-tenant order mutation",
    );
    test_tampered(
        EventEnvelope::new(
            CompanyCode::new("US01"),
            Some(plant.clone()),
            "attacker",
            "forged",
            "pm",
            format!("plant:{plant}"),
            "pm.order_cancelled",
            serde_json::json!({
                "order_id": us_order_id,
                "cancel_date": "2026-02-17",
                "reason": "reopen terminal"
            }),
        ),
        "mutation on terminal Completed order",
    );
}

#[test]
fn persistent_breakdown_reported_and_resolved_survives_reload_for_md04_aps() {
    let dir = tempdir().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    let admin = Actor::system_admin("marcus");
    let us_co = CompanyCode::new("US01");
    let de_co = CompanyCode::new("DE01");
    let plant_us = PlantId::new("US-01");
    let plant_de = PlantId::new("DE-01");

    let mut reg_us = MaintenanceRegistry::new(plant_us.clone(), "pm-us-01");
    reg_us
        .register_equipment(
            &store,
            &admin,
            Equipment::new(
                "EQ-VF2-01",
                us_co.clone(),
                plant_us.clone(),
                WorkCenterId::new("WC-CNC-01"),
                "Haas VF-2SS Spindle",
                EquipmentCategory::CncMill,
                "SN-HAAS-VF2-001",
                "Haas Automation",
                d(2024, 1, 15),
                EquipmentCriticality::Critical,
            ),
        )
        .unwrap();

    let mut reg_de = MaintenanceRegistry::new(plant_de.clone(), "pm-de-01");
    reg_de
        .register_equipment(
            &store,
            &admin,
            Equipment::new(
                "EQ-DMG-01",
                de_co.clone(),
                plant_de.clone(),
                WorkCenterId::new("WC-CNC-DE"),
                "DMG Mori 5-Axis",
                EquipmentCategory::CncMill,
                "SN-DMG-5X-001",
                "DMG Mori",
                d(2024, 3, 1),
                EquipmentCriticality::Critical,
            ),
        )
        .unwrap();

    // 1. Report breakdown on Haas VF-2SS (emits canonical `pm.breakdown_reported`).
    let brk = reg_us
        .report_breakdown(
            &store,
            &admin,
            ReportBreakdownInput {
                order_id: None,
                equipment_id: EquipmentId::new("EQ-VF2-01"),
                reported_date: d(2026, 7, 6),
                estimated_repair_end: d(2026, 7, 9),
                estimated_downtime_minutes: 1440,
                failure_mode: "Spindle Bearing Seizure".into(),
                description: "Main spindle cartridge over-temp and locked".into(),
                technician_cost_center: CostCenter::new("CC-MAINT"),
                currency: Currency::USD,
                spare_reservations: vec![],
                waiting_for_parts: false,
            },
        )
        .unwrap();
    assert_eq!(brk.events.len(), 1);
    assert_eq!(brk.events[0].event_type, "pm.breakdown_reported");
    assert_eq!(brk.equipment.status, EquipmentStatus::BreakdownDown);

    // 2. Drop in-memory registry & store to simulate a full server restart!
    let brk_order_id = brk.order.order_id.clone();
    drop(reg_us);
    drop(reg_de);
    drop(store);

    let reopened = JsonlSqliteStore::open(dir.path()).unwrap();

    // MD04 / APS calls `active_work_center_outages` directly against persistent EventStore!
    let us_outages = active_work_center_outages(&reopened, &us_co, d(2026, 7, 7)).unwrap();
    assert_eq!(us_outages.len(), 1);
    assert_eq!(us_outages[0].order_id, brk_order_id);
    assert_eq!(us_outages[0].work_center_id, WorkCenterId::new("WC-CNC-01"));
    assert_eq!(us_outages[0].start_date, d(2026, 7, 6));
    assert_eq!(us_outages[0].end_date, d(2026, 7, 9));
    assert_eq!(us_outages[0].reduced_capacity_minutes, 0);

    // Unresolved breakdown past estimated_repair_end stays active (extended to as_of)!
    let overdue = active_work_center_outages(&reopened, &us_co, d(2026, 7, 12)).unwrap();
    assert_eq!(overdue.len(), 1);
    assert_eq!(overdue[0].end_date, d(2026, 7, 12));

    // Tenant isolation: DE01 has zero outages!
    assert!(active_work_center_outages(&reopened, &de_co, d(2026, 7, 7))
        .unwrap()
        .is_empty());

    // 3. Reload registry and resolve breakdown -> emits canonical `pm.order_completed` + `pm.breakdown_resolved`!
    let mut reloaded_us = MaintenanceRegistry::replay(&reopened, &plant_us).unwrap();
    let resolved = reloaded_us
        .resolve_breakdown(
            &reopened,
            &admin,
            &brk_order_id,
            d(2026, 7, 8),
            960,
            Some("Replaced angular-contact spindle bearing cartridge".into()),
        )
        .unwrap();
    assert_eq!(resolved.equipment.status, EquipmentStatus::Operational);
    assert!(resolved
        .events
        .iter()
        .any(|e| e.event_type == "pm.breakdown_resolved"));

    // 4. After reload & resolution, active_work_center_outages returns empty!
    assert!(active_work_center_outages(&reopened, &us_co, d(2026, 7, 8))
        .unwrap()
        .is_empty());
    assert!(active_work_center_outages(&reopened, &us_co, d(2026, 7, 12))
        .unwrap()
        .is_empty());
}

