use std::f64::consts::PI;

use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, Currency, CustomerId, ErpError, EventFilter, EventStore,
    InMemoryEventStore, JsonlSqliteStore, LotId, PartId, PlantId, Qty, Revision, Role, SerialNo,
    StorageLocation, Unit, WbsId, accounts,
};
use bomcad_field::{InstalledAsset, RegisterAssetInput, SiteLocation};
use bomcad_fit::Kind as FitKind;
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, MovementType,
    PartValuationConfig, StockBucket, StockKey, StockLedger, ValuationMethod,
};
use bomcad_manifold::Manifold;
use bomcad_mes::{
    ChildLotOrSerial, ClearanceTrafficLight, ClockAction, CompleteOperationInput,
    CompleteSetupInput, CompleteUnitHandoffInput, ComponentScanMetadata, DispatchPriority,
    ExecutionKey, FitOverlayState, MesEngine, MesStation, OperationExecutionStatus, OperationGate,
    PauseOperationInput, QueueItemStatus, ResumeOperationInput, StartOperationInput, StartRunInput,
    StartSetupInput, StartUnattendedSpindleInput, StationId, StationMeasurementInput,
    StationQueueItem, StepFitSpec, TimerPhase, caliper_measurement_mm,
    compute_step_3d_clearance_overlay, hipot_measurement_volts, torque_measurement_nm,
};
use bomcad_ops::{
    CompleteOrderInput, ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId,
    RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId, WorkOrderStatus,
};
use bomcad_quality::{
    Characteristic, DigitalCheckKind, Disposition, DispositionDecision, InspectionPlan,
    InspectionPlanId, InspectionStage, InspectionVerdict, NcrSeverity, NcrStatus, QualityEngine,
};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use tempfile::TempDir;

// ============================================================================
// Test Helpers: Real 3D Watertight Manifold Solids + Actors + Timestamps
// ============================================================================

const SEGMENTS: usize = 64;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn ts(y: i32, m: u32, day: u32, h: u32, min: u32, sec: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, day, h, min, sec).unwrap()
}

fn prism_mesh(r: f64, n: usize, cx: f64, cy: f64, z0: f64, z1: f64) -> (Vec<f64>, Vec<u64>) {
    let mut v = Vec::new();
    for z in [z0, z1] {
        for i in 0..n {
            let a = 2.0 * PI * i as f64 / n as f64;
            v.extend([cx + r * a.cos(), cy + r * a.sin(), z]);
        }
    }
    let n64 = n as u64;
    let mut t = Vec::new();
    for i in 0..n64 {
        let j = (i + 1) % n64;
        t.extend([i, j, n64 + j, i, n64 + j, n64 + i]);
    }
    for k in 1..n64 - 1 {
        t.extend([0, k + 1, k]);
        t.extend([n64, n64 + k, n64 + k + 1]);
    }
    (v, t)
}

fn manifold_from_mesh(mesh: (Vec<f64>, Vec<u64>)) -> Manifold {
    Manifold::from_mesh_f64(&mesh.0, 3, &mesh.1).expect("watertight prism")
}

fn solid_from_manifold(name: &str, m: &Manifold) -> Solid {
    let (v, stride, idx) = m.to_mesh_f64();
    let positions: Vec<[f32; 3]> = v
        .chunks_exact(stride)
        .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
        .collect();
    Solid {
        name: name.to_string(),
        normals: vec![[0.0, 0.0, 1.0]; positions.len()],
        positions,
        indices: idx.iter().map(|&i| i as u32).collect(),
        ..Solid::default()
    }
}

/// Builds a 24 x 24 x 12 mm housing block centered at `(cx, cy)` standing on `z = 0..12`
/// with a through-bore of circumradius `bore_r`.
fn bored_housing(cx: f64, cy: f64, bore_r: f64) -> Manifold {
    Manifold::cube(24.0, 24.0, 12.0, false)
        .translate(cx - 12.0, cy - 12.0, 0.0)
        .difference(&manifold_from_mesh(prism_mesh(
            bore_r, SEGMENTS, cx, cy, -1.0, 13.0,
        )))
}

/// Builds a watertight cylinder pin of circumradius `pin_r` centered at `(cx, cy)` spanning `z = 0..24`.
fn shaft_pin(cx: f64, cy: f64, pin_r: f64) -> Manifold {
    manifold_from_mesh(prism_mesh(pin_r, SEGMENTS, cx, cy, 0.0, 24.0))
}

/// Builds a realistic 3-pair assembly scene in mm (+Z up) containing:
/// 1. `bearing_6204` (r=5.00) in `stator_housing` (bore r=5.25) -> ~0.25 mm sliding clearance (**Green**)
/// 2. `brush_carrier` (r=5.00) in `slip_ring_bore` (bore r=5.17) -> ~0.17 mm near lower limit (**Amber**)
/// 3. `misaligned_shaft` (r=5.06) in `end_bell_bore` (bore r=5.00) -> ~-0.06 mm interference (**Red**)
fn build_reel_assembly_scene() -> Scene {
    let solids = vec![
        solid_from_manifold("bearing_6204", &shaft_pin(0.0, 0.0, 5.00)),
        solid_from_manifold("stator_housing", &bored_housing(0.0, 0.0, 5.25)),
        solid_from_manifold("brush_carrier", &shaft_pin(60.0, 0.0, 5.00)),
        solid_from_manifold("slip_ring_bore", &bored_housing(60.0, 0.0, 5.17)),
        solid_from_manifold("misaligned_shaft", &shaft_pin(120.0, 0.0, 5.06)),
        solid_from_manifold("end_bell_bore", &bored_housing(120.0, 0.0, 5.00)),
    ];
    Scene {
        digest: "sha256:reel_assy_rev_b_test_scene".into(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: serde_json::json!({"assembly": "REEL-ASSY-500", "rev": "B"}),
    }
}

fn shop_operator(id: &str, plant: &str) -> Actor {
    Actor {
        id: id.into(),
        display_name: format!("Operator {id}"),
        roles: vec![Role::ShopFloorOperator],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new(plant)],
    }
}

fn qa_inspector(id: &str) -> Actor {
    Actor {
        id: id.into(),
        display_name: format!("QA Inspector {id}"),
        roles: vec![Role::QualityInspector],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    }
}

fn setup_ops_and_quality() -> (OpsEngine, QualityEngine, Routing, Routing) {
    let cal = BusinessCalendar::for_country("US", 2026);
    let mut ops = OpsEngine::new("ops-us-01");

    ops.register_work_center(
        WorkCenter::new(
            "WC-ASSY-01",
            "US-01",
            "Precision Reel Assembly Cell",
            WorkCenterKind::Assembly,
            480,
            Decimal::from(60),
            Decimal::from(30),
            cal.clone(),
        )
        .with_cost_center("CC-ASSY"),
    )
    .unwrap();

    ops.register_work_center(
        WorkCenter::new(
            "WC-TEST-01",
            "US-01",
            "Hi-Pot & Final Test Bench",
            WorkCenterKind::TestBench,
            480,
            Decimal::from(75),
            Decimal::from(45),
            cal,
        )
        .with_cost_center("CC-TEST"),
    )
    .unwrap();

    let sub_routing = Routing {
        id: RoutingId::new("RTG-SLIPRING-B"),
        part_id: PartId::new("SLIP-RING-ASSY"),
        revision: Revision::new("B"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-ASSY-01"),
            description: "Assemble slip-ring brushes & leads".into(),
            setup_minutes: Decimal::from(5),
            run_minutes_per_unit: Decimal::from(15),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: Some("guides/slip_ring_assy_rev_b.md".into()),
            min_send_ahead: None,
            auto_release_on_confirm: false,
        }],
    };
    ops.register_routing(sub_routing.clone()).unwrap();

    let main_routing = Routing {
        id: RoutingId::new("RTG-REEL-500-B"),
        part_id: PartId::new("REEL-ASSY-500"),
        revision: Revision::new("B"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-ASSY-01"),
                description: "Press/seat 6204 bearing, install slip ring & torque cover".into(),
                setup_minutes: Decimal::from(15),
                run_minutes_per_unit: Decimal::from(45),
                queue_minutes: Decimal::from(5),
                linked_plate_or_guide: Some("guides/reel_step10_bearing.md".into()),
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-TEST-01"),
                description: "In-process 2500V Hi-Pot dielectric insulation check".into(),
                setup_minutes: Decimal::from(10),
                run_minutes_per_unit: Decimal::from(20),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("guides/reel_step20_hipot.md".into()),
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-TEST-01"),
                description: "Final rotational run-in & shipment packout".into(),
                setup_minutes: Decimal::from(5),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("guides/reel_step30_packout.md".into()),
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    ops.register_routing(main_routing.clone()).unwrap();

    let mut quality = QualityEngine::new("qm-us-01");
    quality
        .register_plan(InspectionPlan {
            id: InspectionPlanId::new("IP-REEL-OP10"),
            part_id: PartId::new("REEL-ASSY-500"),
            revision: Revision::new("B"),
            stage: InspectionStage::InProcess,
            title: "Op 10 Bearing Seat Caliper, Cover Torque & 3D Clearance Verification".into(),
            characteristics: vec![
                Characteristic::symmetric(
                    "BORE-DEPTH",
                    "Bearing Seat Depth (mm)",
                    Decimal::new(2500, 2), // 25.00 +/- 0.05 mm
                    Decimal::new(5, 2),
                    Unit::Mm,
                )
                .with_critical(true)
                .with_method("Digital Caliper"),
                Characteristic::limits(
                    "COVER-TORQUE",
                    "End-Bell Bolt Torque (N·m)",
                    Decimal::from(11),
                    Decimal::from(14),
                    Unit::Ea,
                )
                .with_method("Digital Torque Wrench (N·m)"),
            ],
            required_digital_checks: vec![DigitalCheckKind::Fit],
            atex_certificate_ref: None,
        })
        .unwrap();

    quality
        .register_plan(InspectionPlan {
            id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
            part_id: PartId::new("REEL-ASSY-500"),
            revision: Revision::new("B"),
            stage: InspectionStage::InProcess,
            title: "Op 20 Hi-Pot Dielectric Withstand Gate".into(),
            characteristics: vec![Characteristic::limits(
                "HIPOT-WITHSTAND",
                "Dielectric Withstand Voltage (V)",
                Decimal::from(2500),
                Decimal::from(3000),
                Unit::Volt,
            )
            .with_critical(true)
            .with_method("Chroma 19052 Hi-Pot Tester")],
            required_digital_checks: vec![],
            atex_certificate_ref: None,
        })
        .unwrap();

    (ops, quality, sub_routing, main_routing)
}

// ============================================================================
// 1. Full End-to-End Shop-Floor MES Workflow + Real 3D Fit + JsonlSqliteStore Replay
// ============================================================================

#[test]
fn full_shop_floor_mes_workflow_with_3d_fit_genealogy_qa_ncr_mrb_and_jsonl_replay() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(temp.path()).unwrap();

    let admin = Actor::system_admin("plant-mgr");
    let operator = shop_operator("op-maya", "US-01");
    let inspector = qa_inspector("qa-elena");

    let (mut ops, mut quality, sub_routing, main_routing) = setup_ops_and_quality();
    let mut mes = MesEngine::new("mes-kiosk-us01");

    // Create & release sub-assembly work order (for multi-level recursive As-Built tree)
    let wo_sub_id = WorkOrderId::new("WO-2026-8800-SUB");
    let wo_sub_out = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_sub_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("SLIP-RING-ASSY"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: sub_routing.id.clone(),
                wbs_id: Some(WbsId::new("WBS-REEL-2026")),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(140)),
                planned_start: d(2026, 4, 1),
                planned_due: d(2026, 4, 5),
                git_commit: Some("a1b2c3d4e5f6".into()),
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("BRUSH-KIT-01"),
                    required_qty: Qty::each(2),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(18),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
    let wo_sub = ops
        .release_work_order(&store, &admin, &wo_sub_out.order.id, d(2026, 4, 1))
        .unwrap()
        .order;

    // Create & release main work order (1 unit of REEL-ASSY-500)
    let wo_id = WorkOrderId::new("WO-2026-8801");
    let wo_out = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_routing.id.clone(),
                wbs_id: Some(WbsId::new("WBS-REEL-2026")),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(450)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 10),
                git_commit: Some("a1b2c3d4e5f6".into()),
                reservations: vec![
                    ComponentReservation {
                        part_id: PartId::new("BEARING-6204"),
                        required_qty: Qty::each(2),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(24),
                        storage_location: StorageLocation::new("RAW"),
                        backflush: false,
                    },
                    ComponentReservation {
                        part_id: PartId::new("SLIP-RING-ASSY"),
                        required_qty: Qty::each(1),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::from(140),
                        storage_location: StorageLocation::new("WIP"),
                        backflush: false,
                    },
                    ComponentReservation {
                        part_id: PartId::new("GREASE-SYN-200"),
                        required_qty: Qty::new(Decimal::from(100), Unit::G),
                        issued_qty: Decimal::ZERO,
                        unit_standard_cost: Decimal::new(5, 2),
                        storage_location: StorageLocation::new("RAW"),
                        backflush: true,
                    },
                ],
            },
        )
        .unwrap();
    let wo = ops
        .release_work_order(&store, &admin, &wo_out.order.id, d(2026, 4, 2))
        .unwrap()
        .order;

    // Register stations & work orders in MES
    let stn_assy = StationId::new("STN-ASSY-01");
    let stn_test = StationId::new("STN-TEST-01");

    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            stn_assy.clone(),
            "US01",
            "US-01",
            "WC-ASSY-01",
            "Bay 1 3D Touch Kiosk",
            true,
        ),
    )
    .unwrap();
    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            stn_test.clone(),
            "US01",
            "US-01",
            "WC-TEST-01",
            "Hi-Pot & Final Test Kiosk",
            true,
        ),
    )
    .unwrap();
    mes.register_work_order(&store, &admin, wo_sub.clone(), Some(sub_routing.clone()))
        .unwrap();
    mes.register_work_order(&store, &admin, wo.clone(), Some(main_routing.clone()))
        .unwrap();

    // 1. Station Login
    mes.station_login(&store, &operator, &stn_assy, ts(2026, 4, 2, 7, 55, 0))
        .unwrap();
    mes.station_login(&store, &operator, &stn_test, ts(2026, 4, 2, 7, 56, 0))
        .unwrap();
    assert_eq!(
        mes.station(&stn_assy).unwrap().active_operator.as_deref(),
        Some("op-maya")
    );
    assert!(mes.station(&stn_assy).unwrap().touch_kiosk_mode);

    // 2. Dispatch Queue with priority ordering + 3D highlight solids & bomcad-fit overlay specs
    let step10_fits = vec![
        StepFitSpec::new(
            "FIT-BEARING-SEAT",
            "6204 Bearing to Stator Housing Bore",
            vec!["bearing_6204".into()],
            vec!["stator_housing".into()],
            FitKind::Sliding,
        ),
        StepFitSpec::new(
            "FIT-BRUSH-CARRIER",
            "Brush Carrier to Slip-Ring Bore",
            vec!["brush_carrier".into()],
            vec!["slip_ring_bore".into()],
            FitKind::Sliding,
        ),
        StepFitSpec::new(
            "FIT-END-BELL-SHAFT",
            "End-Bell Misaligned Shaft Check",
            vec!["misaligned_shaft".into()],
            vec!["end_bell_bore".into()],
            FitKind::Sliding,
        ),
    ];

    // Enqueue a lower-priority item first, then urgent main op 10 -> queue must sort Urgent first!
    let low_item = StationQueueItem::from_work_order_step(
        &wo_sub,
        sub_routing.operation(10).unwrap(),
        DispatchPriority::Low,
        Some("slip_ring_assy_rev_b.mesh".into()),
        vec!["slip_ring_brush_01".into()],
        vec![],
    );
    let urgent_op10 = StationQueueItem::from_work_order_step(
        &wo,
        main_routing.operation(10).unwrap(),
        DispatchPriority::Urgent,
        Some("reel_assy_rev_b.mesh".into()),
        vec!["bearing_6204".into(), "stator_housing".into(), "slip_ring_assy".into()],
        step10_fits,
    );
    let op20_item = StationQueueItem::from_work_order_step(
        &wo,
        main_routing.operation(20).unwrap(),
        DispatchPriority::Urgent,
        Some("reel_assy_rev_b.mesh".into()),
        vec!["slip_ring_assy".into()],
        vec![],
    );
    let op30_item = StationQueueItem::from_work_order_step(
        &wo,
        main_routing.operation(30).unwrap(),
        DispatchPriority::High,
        Some("reel_assy_rev_b.mesh".into()),
        vec!["reel_housing".into()],
        vec![],
    );

    mes.dispatch_to_station(&store, &admin, &stn_assy, low_item)
        .unwrap();
    mes.dispatch_to_station(&store, &admin, &stn_assy, urgent_op10)
        .unwrap();
    mes.dispatch_to_station(&store, &admin, &stn_test, op20_item)
        .unwrap();
    mes.dispatch_to_station(&store, &admin, &stn_test, op30_item)
        .unwrap();

    let assy_queue = mes.queue_for_station(&stn_assy);
    assert_eq!(assy_queue.len(), 2);
    assert_eq!(assy_queue[0].work_order_id, wo_id);
    assert_eq!(assy_queue[0].priority, DispatchPriority::Urgent);
    assert_eq!(
        assy_queue[0].scene_mesh_filename.as_deref(),
        Some("reel_assy_rev_b.mesh")
    );
    assert_eq!(assy_queue[0].total_target_minutes(), Decimal::from(60));
    assert_eq!(assy_queue[1].work_order_id, wo_sub_id);

    // 3. Start -> Pause -> Resume Live Labor Timer on Op 10
    let parent_sn = SerialNo::new("SN-REEL-2026-001");
    let sub_sn = SerialNo::new("SN-SLIPRING-9001");

    // Bind child brush lot onto sub-assembly first so final tree is truly 2 levels deep!
    mes.bind_component_scan_with_meta(
        &store,
        &operator,
        &wo_sub_id,
        &sub_sn,
        &PartId::new("BRUSH-KIT-01"),
        ChildLotOrSerial::lot("LOT-BRUSH-2604"),
        Qty::each(2),
        "slip_ring_brush_01",
        ComponentScanMetadata {
            revision: Some(Revision::new("A")),
            description: Some("Carbon-Silver Slip-Ring Brush Pair".into()),
            station_id: Some(stn_assy.clone()),
            routing_step_seq: Some(10),
            is_wear_part: true,
            recommended_service_hours: Some(2500),
            bound_at: Some(ts(2026, 4, 2, 7, 58, 0)),
            ..Default::default()
        },
    )
    .unwrap();

    let started = mes
        .start_operation(
            &store,
            &operator,
            StartOperationInput {
                station_id: stn_assy.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: Some(parent_sn.clone()),
                started_at: ts(2026, 4, 2, 8, 0, 0),
                machine_ratio: Some(Decimal::new(8, 1)), // 0.8x machine run ratio
            },
        )
        .unwrap();
    assert_eq!(started.execution.status, OperationExecutionStatus::Running);
    assert_eq!(
        mes.station(&stn_assy).unwrap().active_work_order,
        Some(wo_id.clone())
    );

    // Pause after 25 active minutes
    let paused = mes
        .pause_operation(
            &store,
            &operator,
            PauseOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: Some(parent_sn.clone()),
                paused_at: ts(2026, 4, 2, 8, 25, 0),
                reason: "Torque wrench calibration swap".into(),
                category: bomcad_mes::DowntimeCategory::ToolingChange,
                reason_code: None,
                report_breakdown: false,
            },
        )
        .unwrap();
    assert_eq!(paused.execution.status, OperationExecutionStatus::Paused);
    assert_eq!(paused.execution.actual_labor_minutes, Decimal::from(25));
    assert_eq!(paused.execution.actual_machine_minutes, Decimal::from(20));

    // Resume after a 15-minute pause (08:40)
    let resumed = mes
        .resume_operation(
            &store,
            &operator,
            ResumeOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: Some(parent_sn.clone()),
                resumed_at: ts(2026, 4, 2, 8, 40, 0),
            },
        )
        .unwrap();
    assert_eq!(resumed.execution.status, OperationExecutionStatus::Running);
    assert_eq!(resumed.execution.intervals.len(), 2);
    assert_eq!(
        resumed.execution.elapsed_paused_minutes(None).unwrap(),
        Decimal::from(15)
    );

    // 4. Live REAL `bomcad-fit` 3D Step Clearance Overlay on assembly scene!
    let scene = build_reel_assembly_scene();
    let overlay = mes
        .compute_station_step_overlay(&stn_assy, &wo_id, 10, &scene)
        .unwrap();
    assert_eq!(overlay.scene_digest, scene.digest);
    assert_eq!(overlay.items.len(), 3);
    assert_eq!(overlay.overall_status, ClearanceTrafficLight::Red);
    assert!(overlay.has_red());
    assert!(overlay.has_amber());

    let bearing_fit = overlay.item("FIT-BEARING-SEAT").unwrap();
    assert_eq!(bearing_fit.fit_state, FitOverlayState::Fits);
    assert_eq!(bearing_fit.traffic_light, ClearanceTrafficLight::Green);
    let bearing_mm = bearing_fit.least_clearance_mm.unwrap();
    assert!(
        (bearing_mm - 0.25).abs() < 0.01,
        "expected ~0.25 mm bearing clearance, got {bearing_mm}"
    );
    assert_eq!(bearing_fit.interference_mm3, Some(0.0));

    let brush_fit = overlay.item("FIT-BRUSH-CARRIER").unwrap();
    assert_eq!(brush_fit.fit_state, FitOverlayState::Fits);
    assert_eq!(brush_fit.traffic_light, ClearanceTrafficLight::Amber);
    let brush_mm = brush_fit.least_clearance_mm.unwrap();
    assert!(
        (brush_mm - 0.17).abs() < 0.01,
        "expected ~0.17 mm near-limit clearance, got {brush_mm}"
    );

    let shaft_fit = overlay.item("FIT-END-BELL-SHAFT").unwrap();
    assert_eq!(shaft_fit.fit_state, FitOverlayState::Cuts);
    assert_eq!(shaft_fit.traffic_light, ClearanceTrafficLight::Red);
    assert!(shaft_fit.least_clearance_mm.unwrap() < -0.04);
    assert!(shaft_fit.interference_mm3.unwrap() > 1.0);

    // 5. Barcode Serial / Lot Genealogy Capture + BOM & Duplicate-Serial Rejection
    let brg_sn = SerialNo::new("SN-BRG-7701");
    let bind_brg = mes
        .bind_component_scan(
            &store,
            &operator,
            &wo_id,
            &parent_sn,
            &PartId::new("BEARING-6204"),
            ChildLotOrSerial::lot_and_serial("LOT-BRG-26A", brg_sn.clone()),
            Qty::each(1),
            "bearing_6204",
        )
        .unwrap();
    assert_eq!(bind_brg.events[0].event_type, "mes.genealogy_bound");

    // Scan sub-assembly serial (bringing in nested brush child!)
    mes.bind_component_scan_with_meta(
        &store,
        &operator,
        &wo_id,
        &parent_sn,
        &PartId::new("SLIP-RING-ASSY"),
        ChildLotOrSerial::serial(sub_sn.clone()),
        Qty::each(1),
        "slip_ring_assy",
        ComponentScanMetadata {
            revision: Some(Revision::new("B")),
            description: Some("Rotary Slip-Ring Subassembly".into()),
            station_id: Some(stn_assy.clone()),
            routing_step_seq: Some(10),
            firmware_version: Some("fw-2.4.1".into()),
            calibration_cert: Some("CAL-SR-9001".into()),
            is_wear_part: false,
            bound_at: Some(ts(2026, 4, 2, 8, 46, 0)),
            ..Default::default()
        },
    )
    .unwrap();

    // Scan grease lot (converted cleanly in grams)
    mes.bind_component_scan(
        &store,
        &operator,
        &wo_id,
        &parent_sn,
        &PartId::new("GREASE-SYN-200"),
        ChildLotOrSerial::lot("LOT-GRS-99"),
        Qty::new(Decimal::from(25), Unit::G),
        "bearing_cavity",
    )
    .unwrap();

    // Reject component not in work order BOM
    let err_non_bom = mes
        .bind_component_scan(
            &store,
            &operator,
            &wo_id,
            &parent_sn,
            &PartId::new("UNLISTED-BOLT-M8"),
            ChildLotOrSerial::lot("LOT-BOLT-01"),
            Qty::each(4),
            "bolt_01",
        )
        .unwrap_err();
    assert!(matches!(err_non_bom, ErpError::Validation(_)));
    assert!(err_non_bom.to_string().contains("does not belong to work order"));

    // Reject DUPLICATE SERIAL double-binding across a second parent unit!
    let other_parent_sn = SerialNo::new("SN-REEL-2026-002");
    let err_dup = mes
        .bind_component_scan(
            &store,
            &operator,
            &wo_id,
            &other_parent_sn,
            &PartId::new("BEARING-6204"),
            ChildLotOrSerial::serial(brg_sn.clone()),
            Qty::each(1),
            "bearing_6204",
        )
        .unwrap_err();
    assert!(matches!(err_dup, ErpError::Validation(_)));
    assert!(err_dup.to_string().contains("duplicate serial"));
    assert!(err_dup.to_string().contains("SN-BRG-7701"));

    // Same supplier LOT on a different unit IS allowed!
    mes.bind_component_scan(
        &store,
        &operator,
        &wo_id,
        &other_parent_sn,
        &PartId::new("GREASE-SYN-200"),
        ChildLotOrSerial::lot("LOT-GRS-99"),
        Qty::new(Decimal::from(25), Unit::G),
        "bearing_cavity",
    )
    .unwrap();

    // 6. In-Process QA PASS on Op 10 (with live bomcad-fit DigitalCheckEvidence!)
    let qa_pass = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &operator,
            StationMeasurementInput {
                inspection_id: "INSP-MES-OP10-001".into(),
                station_id: stn_assy.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                next_step_seq: None, // Auto-resolved from routing -> 20!
                plan_id: InspectionPlanId::new("IP-REEL-OP10"),
                parent_serial: Some(parent_sn.clone()),
                lot_id: Some(LotId::new("LOT-REEL-2604")),
                measured_at: ts(2026, 4, 2, 8, 55, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: Some("a1b2c3d4e5f6".into()),
                measurements: vec![
                    caliper_measurement_mm("BORE-DEPTH", 1, Decimal::new(2502, 2), "CAL-MIT-04"),
                    torque_measurement_nm("COVER-TORQUE", 1, Decimal::new(125, 1), "TRQ-STAH-02"),
                ],
                digital_checks: vec![bearing_fit.to_digital_check_evidence(
                    Some("a1b2c3d4e5f6".into()),
                    None,
                )],
                fail_severity: None,
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .unwrap();
    assert_eq!(qa_pass.verdict, InspectionVerdict::Pass);
    assert_eq!(qa_pass.unlocked_next_step_seq, Some(20));
    assert!(qa_pass.ncr.is_none());
    assert!(qa_pass.quarantine_intent.is_none());
    assert_eq!(
        qa_pass.gate,
        OperationGate::Unlocked {
            inspection_record_id: "INSP-MES-OP10-001".into(),
            unlocked_next_step_seq: Some(20),
        }
    );

    // Complete Op 10 at 09:05 -> total active time = 25 + 25 = 50 min vs 60 min target = 120.00% efficiency!
    let completed_op10 = mes
        .complete_operation(
            &store,
            &operator,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: Some(parent_sn.clone()),
                completed_at: ts(2026, 4, 2, 9, 5, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .unwrap();
    assert_eq!(
        completed_op10.execution.status,
        OperationExecutionStatus::Completed
    );
    // No explicit Setup phase was clocked -> honest actuals: 0 setup, 50 run (never fabricated from target!)
    assert_eq!(completed_op10.execution.actual_labor_minutes, Decimal::from(50));
    assert_eq!(completed_op10.execution.actual_setup_minutes, Decimal::ZERO);
    assert_eq!(completed_op10.execution.actual_run_minutes, Decimal::from(50));
    assert_eq!(completed_op10.execution.setup_elapsed_secs, 0);
    assert_eq!(completed_op10.execution.run_elapsed_secs, 3000);
    assert_eq!(completed_op10.execution.actual_machine_minutes, Decimal::from(40)); // 50 * 0.8
    assert_eq!(
        completed_op10.execution.labor_efficiency_pct,
        Some(Decimal::new(12000, 2)) // 120.00%
    );
    assert_eq!(
        completed_op10.execution.machine_efficiency_pct,
        Some(Decimal::new(15000, 2)) // 150.00%
    );

    // Post Op 10 actuals directly into `bomcad-ops` to verify seamless WIP costing handoff!
    let ops_confirm = ops
        .confirm_operation(
            &store,
            &operator,
            &wo_id,
            completed_op10
                .execution
                .to_ops_confirmation_input(d(2026, 4, 2), None),
        )
        .unwrap();
    assert_eq!(ops_confirm.journal_entries.len(), 1);
    ops_confirm.journal_entries[0].validate_balanced().unwrap();

    // 7. Start Op 20 -> Out-of-Tolerance Hi-Pot QA FAILURE -> Auto-NCR + Lock + Quarantine 322 Intent!
    mes.start_operation(
        &store,
        &operator,
        StartOperationInput {
            station_id: stn_test.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            parent_serial: Some(parent_sn.clone()),
            started_at: ts(2026, 4, 2, 9, 15, 0),
            machine_ratio: None,
        },
    )
    .unwrap();

    let qa_fail = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &operator,
            StationMeasurementInput {
                inspection_id: "INSP-MES-OP20-FAIL".into(),
                station_id: stn_test.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
                parent_serial: Some(parent_sn.clone()),
                lot_id: Some(LotId::new("LOT-REEL-2604")),
                measured_at: ts(2026, 4, 2, 9, 30, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: Some("a1b2c3d4e5f6".into()),
                measurements: vec![hipot_measurement_volts(
                    "HIPOT-WITHSTAND",
                    1,
                    Decimal::from(1850), // Out of spec! Min is 2500 V
                    "HIPOT-CHROMA-01",
                )],
                digital_checks: vec![],
                fail_severity: None,
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .unwrap();

    assert_eq!(qa_fail.verdict, InspectionVerdict::Fail);
    let ncr = qa_fail.ncr.expect("auto-opened NCR");
    assert_eq!(ncr.status, NcrStatus::Open);
    assert_eq!(ncr.severity, NcrSeverity::Critical);
    assert_eq!(ncr.source_inventory_account, accounts::INVENTORY_WIP);
    assert!(ncr.defect_codes.contains(&"OOT-HIPOT-WITHSTAND".to_string()));
    assert_eq!(qa_fail.gate, OperationGate::BlockedByNcr(ncr.id.clone()));

    let ncr_je = qa_fail
        .ncr_journal_entry
        .expect("balanced quarantine journal entry");
    ncr_je.validate_balanced().unwrap();
    assert_eq!(ncr_je.lines[0].account.as_str(), accounts::INVENTORY_QUARANTINE);
    assert_eq!(ncr_je.lines[1].account.as_str(), accounts::INVENTORY_WIP);

    let intent = qa_fail
        .quarantine_intent
        .expect("SAP 322 quarantine movement intent");
    assert_eq!(intent.sap_movement_code, "322");
    assert_eq!(intent.movement_type, MovementType::MoveToQuarantine);
    assert_eq!(intent.ncr_id, ncr.id);
    assert_eq!(intent.serial_no, Some(parent_sn.clone()));
    assert_eq!(
        intent.movement_request.dest_bucket,
        Some(StockBucket::Quarantine)
    );
    assert_eq!(
        intent.movement_request.movement_type,
        MovementType::MoveToQuarantine
    );

    // Verify timer auto-paused and execution locked!
    let op20_key = ExecutionKey::new(wo_id.clone(), Some(parent_sn.clone()), 20);
    let op20_locked = mes.execution(&op20_key).unwrap();
    assert_eq!(op20_locked.status, OperationExecutionStatus::BlockedByNcr);
    assert_eq!(op20_locked.actual_labor_minutes, Decimal::from(15));
    assert_eq!(op20_locked.gate, OperationGate::BlockedByNcr(ncr.id.clone()));

    // Verify ALL downstream actions are strictly blocked while NCR is Open!
    assert!(
        mes.resume_operation(
            &store,
            &operator,
            ResumeOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(parent_sn.clone()),
                resumed_at: ts(2026, 4, 2, 9, 35, 0),
            },
        )
        .is_err()
    );
    assert!(
        mes.complete_operation(
            &store,
            &operator,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(parent_sn.clone()),
                completed_at: ts(2026, 4, 2, 9, 40, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .is_err()
    );
    let err_downstream = mes
        .start_operation(
            &store,
            &operator,
            StartOperationInput {
                station_id: stn_test.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 30,
                parent_serial: Some(parent_sn.clone()),
                started_at: ts(2026, 4, 2, 9, 45, 0),
                machine_ratio: None,
            },
        )
        .unwrap_err();
    let blocked = err_downstream.to_string();
    assert!(blocked.contains(ncr.id.as_str()));
    assert!(blocked.contains(&format!("step 20 (serial {parent_sn})")));
    assert!(blocked.contains("Quality must record a decision"));

    // Unlock before QA MRB disposition MUST fail!
    let err_premature_unlock = mes
        .unlock_after_mrb_disposition(
            &store,
            &quality,
            &inspector,
            &wo_id,
            20,
            Some(&parent_sn),
            &ncr.id,
            ts(2026, 4, 2, 9, 50, 0),
        )
        .unwrap_err();
    assert!(
        err_premature_unlock
            .to_string()
            .contains("Quality must record a decision")
    );

    // 8. QA MRB Disposition (Rework) -> Unlock Gate -> Resume, Retest Pass & Complete Op 20 & Op 30!
    let disp_out = quality
        .disposition_ncr(
            &store,
            &inspector,
            &ncr.id,
            DispositionDecision {
                disposition: Disposition::Rework,
                decided_by: inspector.id.clone(),
                decided_at: d(2026, 4, 2),
                rationale: "Re-terminate slip-ring HV lead sleeve and re-run 2500V Hi-Pot".into(),
                concession_approver: None,
                rework_routing_id: Some("RTG-REWORK-HV-SLEEVE".into()),
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();
    assert_eq!(disp_out.ncr.status, NcrStatus::Dispositioned);
    disp_out.journal_entry.unwrap().validate_balanced().unwrap();

    let unlocked = mes
        .unlock_after_mrb_disposition(
            &store,
            &quality,
            &inspector,
            &wo_id,
            20,
            Some(&parent_sn),
            &ncr.id,
            ts(2026, 4, 2, 9, 55, 0),
        )
        .unwrap();
    assert_eq!(unlocked.disposition, Disposition::Rework);
    assert!(unlocked.gate.allows_downstream());
    assert_eq!(
        mes.execution(&op20_key).unwrap().status,
        OperationExecutionStatus::Paused
    );

    // Resume Op 20 after 30-min quarantine hold, re-test passing Hi-Pot (2800V), complete at 10:20
    mes.resume_operation(
        &store,
        &operator,
        ResumeOperationInput {
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            parent_serial: Some(parent_sn.clone()),
            resumed_at: ts(2026, 4, 2, 10, 0, 0),
        },
    )
    .unwrap();

    let qa_retest = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &inspector,
            StationMeasurementInput {
                inspection_id: "INSP-MES-OP20-RETEST-PASS".into(),
                station_id: stn_test.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
                parent_serial: Some(parent_sn.clone()),
                lot_id: Some(LotId::new("LOT-REEL-2604")),
                measured_at: ts(2026, 4, 2, 10, 15, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: Some("a1b2c3d4e5f6".into()),
                measurements: vec![hipot_measurement_volts(
                    "HIPOT-WITHSTAND",
                    1,
                    Decimal::from(2800),
                    "HIPOT-CHROMA-01",
                )],
                digital_checks: vec![],
                fail_severity: None,
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .unwrap();
    assert_eq!(qa_retest.verdict, InspectionVerdict::Pass);
    assert_eq!(qa_retest.unlocked_next_step_seq, Some(30));

    let completed_op20 = mes
        .complete_operation(
            &store,
            &operator,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(parent_sn.clone()),
                completed_at: ts(2026, 4, 2, 10, 20, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .unwrap();
    // 15 min before NCR lock + 20 min rework = 35 min active (excluding 30 min quarantine wait!)
    assert_eq!(completed_op20.execution.actual_labor_minutes, Decimal::from(35));

    // Execute & complete final Op 30 (15 min exact vs 15 min target = 100.00%)
    mes.start_operation(
        &store,
        &operator,
        StartOperationInput {
            station_id: stn_test.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 30,
            parent_serial: Some(parent_sn.clone()),
            started_at: ts(2026, 4, 2, 10, 25, 0),
            machine_ratio: None,
        },
    )
    .unwrap();
    let completed_op30 = mes
        .complete_operation(
            &store,
            &operator,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 30,
                parent_serial: Some(parent_sn.clone()),
                completed_at: ts(2026, 4, 2, 10, 40, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .unwrap();
    assert_eq!(completed_op30.execution.actual_labor_minutes, Decimal::from(15));
    assert_eq!(
        completed_op30.execution.labor_efficiency_pct,
        Some(Decimal::new(10000, 2))
    );

    // 9. Complete Order & Export Frozen Multi-Level `bomcad_field::AsBuiltComponent` Tree!
    let handoff_out = mes
        .complete_unit_and_export_as_built(
            &store,
            &operator,
            CompleteUnitHandoffInput {
                work_order_id: wo_id.clone(),
                parent_serial: parent_sn.clone(),
                parent_lot_id: Some(LotId::new("LOT-REEL-2604")),
                root_node_id: "reel_assy".into(),
                root_solid_names: vec!["reel_housing".into(), "stator_housing".into()],
                assembly_description: "VoltTrack Industrial Cable Reel 500A".into(),
                completed_at: ts(2026, 4, 2, 10, 45, 0),
            },
        )
        .unwrap();

    let handoff = &handoff_out.handoff;
    assert_eq!(handoff.completed_steps, vec![10, 20, 30]);
    // Total labor = 50 + 35 + 15 = 100 min; Total target = 60 + 30 + 15 = 105 min -> 105.00%
    assert_eq!(handoff.total_actual_labor_minutes, Decimal::from(100));
    assert_eq!(handoff.total_target_minutes, Decimal::from(105));
    assert_eq!(handoff.overall_efficiency_pct, Some(Decimal::new(10500, 2)));

    let root = &handoff.as_built_root;
    root.validate().unwrap();
    assert_eq!(root.node_id, "reel_assy");
    assert_eq!(root.serial_no, Some(parent_sn.clone()));
    assert_eq!(root.children.len(), 3);

    // Verify nested sub-assembly child tree (`reel_assy/slip_ring_assy/slip_ring_brush_01`)!
    let sr_node = root
        .children
        .iter()
        .find(|c| c.part_id == PartId::new("SLIP-RING-ASSY"))
        .expect("slip ring child");
    assert_eq!(sr_node.node_id, "reel_assy/slip_ring_assy");
    assert_eq!(sr_node.serial_no, Some(sub_sn.clone()));
    assert_eq!(sr_node.firmware_version.as_deref(), Some("fw-2.4.1"));
    assert_eq!(sr_node.children.len(), 1);
    assert_eq!(
        sr_node.children[0].node_id,
        "reel_assy/slip_ring_assy/slip_ring_brush_01"
    );
    assert_eq!(
        sr_node.children[0].lot_id,
        Some(LotId::new("LOT-BRUSH-2604"))
    );
    assert!(sr_node.children[0].is_wear_part);

    // Prove direct zero-friction handoff into `bomcad-field::InstalledAsset`!
    let field_asset = InstalledAsset::register(
        RegisterAssetInput {
            asset_id: "ASSET-REEL-001".into(),
            serial_no: parent_sn.clone(),
            part_id: wo.part_id.clone(),
            revision: wo.revision.clone(),
            description: "VoltTrack Industrial Cable Reel 500A".into(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            customer_id: CustomerId::new("CUST-ACME-01"),
            sales_order_id: Some("SO-2026-0412".into()),
            wbs_id: wo.wbs_id.clone(),
            site_location: SiteLocation {
                site_name: "Houston Dock 4".into(),
                street: "100 Port Rd".into(),
                city: "Houston".into(),
                state: "TX".into(),
                country_iso2: "US".into(),
                postal_code: "77012".into(),
                coordinates: None,
                operating_environment: Some("Marine Outdoor".into()),
            },
            ship_date: d(2026, 4, 3),
            warranty_end: d(2028, 4, 3),
            git_commit: "a1b2c3d4e5f6".into(),
            assembly_3d_path: "reel_assy_rev_b.mesh".into(),
            as_built_bom: vec![root.clone()],
            certificates: vec![],
        },
        &admin,
        &store,
        "field-us01",
    )
    .unwrap();
    // Clicking a 3D face in `<bomcad-viewer>` resolves the exact shop-floor scanned lot & serial!
    let picked_brush = field_asset.find_components("slip_ring_brush_01@face:3");
    assert_eq!(picked_brush.len(), 1);
    assert_eq!(picked_brush[0].lot_id, Some(LotId::new("LOT-BRUSH-2604")));
    let picked_bearing = field_asset.find_components("bearing_6204@edge:7");
    assert_eq!(picked_bearing.len(), 1);
    assert_eq!(picked_bearing[0].serial_no, Some(brg_sn.clone()));

    // 10. Full `JsonlSqliteStore` Persistence & Cold-Start Replay Verification!
    drop(store);
    let reopened = JsonlSqliteStore::open(temp.path()).unwrap();
    let mes_events = reopened
        .query(&EventFilter {
            company: Some(CompanyCode::new("US01")),
            aggregate_type: Some("mes".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        mes_events.len() >= 18,
        "expected full MES audit trail in JSONL store, got {}",
        mes_events.len()
    );

    let mut replayed_mes = MesEngine::new("mes-replay");
    let replayed_count = replayed_mes
        .replay_from_store(&reopened, Some(&CompanyCode::new("US01")))
        .unwrap();
    assert_eq!(replayed_count, mes_events.len());

    // Exact state parity checks after cold replay from disk JSONL segments
    assert_eq!(replayed_mes.stations(), mes.stations());
    assert_eq!(replayed_mes.executions(), mes.executions());
    assert_eq!(replayed_mes.gates(), mes.gates());
    assert_eq!(replayed_mes.quarantine_intents(), mes.quarantine_intents());
    assert_eq!(
        replayed_mes.genealogy_links_for_parent(&parent_sn),
        mes.genealogy_links_for_parent(&parent_sn)
    );
    assert_eq!(
        replayed_mes.frozen_as_built(&parent_sn),
        mes.frozen_as_built(&parent_sn)
    );
    assert_eq!(
        replayed_mes
            .queue_for_station(&stn_test)
            .iter()
            .map(|q| (q.routing_step_seq, q.status))
            .collect::<Vec<_>>(),
        vec![
            (20, QueueItemStatus::Completed),
            (30, QueueItemStatus::Completed),
        ]
    );

    // Duplicate serial guard MUST STILL hold after cold replay!
    let dup_after_replay = replayed_mes
        .bind_component_scan(
            &reopened,
            &operator,
            &wo_id,
            &SerialNo::new("SN-REEL-2026-999"),
            &PartId::new("BEARING-6204"),
            ChildLotOrSerial::serial(brg_sn),
            Qty::each(1),
            "bearing_6204",
        )
        .unwrap_err();
    assert!(dup_after_replay.to_string().contains("duplicate serial"));

    // Verify QualityEngine & Field asset also replay cleanly from the shared JsonlSqliteStore!
    let mut replayed_qm = QualityEngine::new("qm-replay");
    replayed_qm
        .replay_from_store(&reopened, Some(&CompanyCode::new("US01")))
        .unwrap();
    assert_eq!(replayed_qm.ncr(&ncr.id).unwrap().status, NcrStatus::Dispositioned);
    let replayed_asset = InstalledAsset::replay_from_store(&reopened, &parent_sn).unwrap();
    assert_eq!(replayed_asset.as_built_bom, vec![root.clone()]);
}

// ============================================================================
// 2. Real 3D `bomcad-fit` Overlay Classification (Green / Amber / Red / Press / Clear)
// ============================================================================

#[test]
fn live_3d_clearance_overlay_covers_green_amber_red_press_and_clear_fits() {
    // Construct 4 distinct real 3D mating pairs in one assembly scene:
    // A. Press fit: pin r=5.05 in bore r=5.00 -> -0.05 mm inside Press [-0.20, -0.01] => GREEN!
    // B. Clear fit: pin r=5.00 in bore r=5.80 -> +0.80 mm inside Clear [0.50, inf] => GREEN (max=None)!
    // C. Borderline tight sliding fit: pin r=5.00 in bore r=5.12 -> +0.12 mm vs Sliding [0.15, 0.50]
    //    (0.03 mm below min, within 0.05 mm amber margin) => AMBER (Tight)!
    // D. Severe cut on fixed fit: pin r=5.08 in bore r=5.00 -> -0.08 mm vs Fixed [0.05, 0.30] => RED (Cuts)!
    let scene = Scene {
        digest: "sha256:fit_matrix_scene".into(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids: vec![
            solid_from_manifold("press_pin", &shaft_pin(0.0, 0.0, 5.05)),
            solid_from_manifold("press_bore", &bored_housing(0.0, 0.0, 5.00)),
            solid_from_manifold("clear_pin", &shaft_pin(50.0, 0.0, 5.00)),
            solid_from_manifold("clear_bore", &bored_housing(50.0, 0.0, 5.80)),
            solid_from_manifold("tight_pin", &shaft_pin(100.0, 0.0, 5.00)),
            solid_from_manifold("tight_bore", &bored_housing(100.0, 0.0, 5.12)),
            solid_from_manifold("cut_pin", &shaft_pin(150.0, 0.0, 5.08)),
            solid_from_manifold("cut_bore", &bored_housing(150.0, 0.0, 5.00)),
        ],
        meta: serde_json::Value::Null,
    };

    let specs = vec![
        StepFitSpec::new(
            "PRESS-HUB",
            "Press-Fit Hub",
            vec!["press_pin".into()],
            vec!["press_bore".into()],
            FitKind::Press,
        ),
        StepFitSpec::new(
            "CLEAR-GUARD",
            "Guard Clearance",
            vec!["clear_pin".into()],
            vec!["clear_bore".into()],
            FitKind::Clear,
        ),
        StepFitSpec::new(
            "SLIDE-BORDERLINE",
            "Borderline Tight Slide",
            vec!["tight_pin".into()],
            vec!["tight_bore".into()],
            FitKind::Sliding,
        ),
        StepFitSpec::new(
            "FIXED-CRASH",
            "Interfering Fixed Seat",
            vec!["cut_pin".into()],
            vec!["cut_bore".into()],
            FitKind::Fixed,
        ),
    ];

    let overlay = compute_step_3d_clearance_overlay(&scene, &specs).unwrap();
    assert_eq!(overlay.overall_status, ClearanceTrafficLight::Red);

    let press = overlay.item("PRESS-HUB").unwrap();
    assert_eq!(press.fit_state, FitOverlayState::Fits);
    assert_eq!(press.traffic_light, ClearanceTrafficLight::Green);
    assert!(press.least_clearance_mm.unwrap() < -0.04);

    let clear = overlay.item("CLEAR-GUARD").unwrap();
    assert_eq!(clear.fit_state, FitOverlayState::Fits);
    assert_eq!(clear.traffic_light, ClearanceTrafficLight::Green);
    assert_eq!(clear.target_max_mm, None);
    assert!(clear.least_clearance_mm.unwrap() > 0.75);

    let tight = overlay.item("SLIDE-BORDERLINE").unwrap();
    assert_eq!(tight.fit_state, FitOverlayState::Tight);
    assert_eq!(tight.traffic_light, ClearanceTrafficLight::Amber);

    let cut = overlay.item("FIXED-CRASH").unwrap();
    assert_eq!(cut.fit_state, FitOverlayState::Cuts);
    assert_eq!(cut.traffic_light, ClearanceTrafficLight::Red);

    // JSON round-trip check (proving unbounded `Clear` range serializes cleanly without Infinity!)
    let encoded = serde_json::to_string(&overlay).unwrap();
    let decoded: bomcad_mes::StepClearanceOverlay = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded.items.len(), 4);
    assert_eq!(decoded.item("CLEAR-GUARD").unwrap().target_max_mm, None);

    // Missing solid selector must return NotFound
    let bad_spec = vec![StepFitSpec::new(
        "MISSING",
        "Missing Solid",
        vec!["ghost_part".into()],
        vec!["press_bore".into()],
        FitKind::Fixed,
    )];
    let err = compute_step_3d_clearance_overlay(&scene, &bad_spec).unwrap_err();
    assert!(matches!(err, ErpError::NotFound(_)));
}

// ============================================================================
// 3. RBAC Enforcement Across Roles & Plant Boundaries
// ============================================================================

#[test]
fn rbac_enforces_release_production_or_post_stock_and_plant_scope() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let op_us01 = shop_operator("op-us01", "US-01");
    let op_de01 = shop_operator("op-de01", "DE-01");
    let auditor = Actor {
        id: "auditor-01".into(),
        display_name: "External Auditor".into(),
        roles: vec![Role::Auditor],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    let engineer = Actor {
        id: "eng-01".into(),
        display_name: "Design Engineer".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    let planner = Actor {
        id: "planner-01".into(),
        display_name: "Production Planner".into(),
        roles: vec![Role::Planner], // has ReleaseProduction
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };

    let (mut ops, _qm, _sub, main_rtg) = setup_ops_and_quality();
    let mut mes = MesEngine::new("mes-rbac");
    let stn_id = StationId::new("STN-RBAC-01");

    // Auditor & Engineer cannot register stations
    assert!(matches!(
        mes.register_station(
            &store,
            &auditor,
            MesStation::new(stn_id.clone(), "US01", "US-01", "WC-ASSY-01", "Kiosk", true)
        ),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        mes.register_station(
            &store,
            &engineer,
            MesStation::new(stn_id.clone(), "US01", "US-01", "WC-ASSY-01", "Kiosk", true)
        ),
        Err(ErpError::Unauthorized { .. })
    ));

    // Planner (has ReleaseProduction) CAN register & dispatch
    mes.register_station(
        &store,
        &planner,
        MesStation::new(stn_id.clone(), "US01", "US-01", "WC-ASSY-01", "Kiosk", true),
    )
    .unwrap();

    // Operator scoped to DE-01 cannot log into US-01 station!
    assert!(matches!(
        mes.station_login(&store, &op_de01, &stn_id, ts(2026, 4, 2, 8, 0, 0)),
        Err(ErpError::Unauthorized { .. })
    ));

    let wo = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-RBAC-1"),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(300)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("BEARING-6204"),
                    required_qty: Qty::each(1),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(24),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap()
        .order;
    mes.register_work_order(&store, &planner, wo, Some(main_rtg))
        .unwrap();

    // Authorized US-01 operator logs in and starts operation
    mes.station_login(&store, &op_us01, &stn_id, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();
    mes.start_operation(
        &store,
        &op_us01,
        StartOperationInput {
            station_id: stn_id.clone(),
            work_order_id: WorkOrderId::new("WO-RBAC-1"),
            routing_step_seq: 10,
            parent_serial: Some(SerialNo::new("SN-RBAC-1")),
            started_at: ts(2026, 4, 2, 8, 5, 0),
            machine_ratio: None,
        },
    )
    .unwrap();

    // Auditor cannot pause, complete, or scan genealogy
    assert!(matches!(
        mes.pause_operation(
            &store,
            &auditor,
            PauseOperationInput {
                work_order_id: WorkOrderId::new("WO-RBAC-1"),
                routing_step_seq: 10,
                parent_serial: Some(SerialNo::new("SN-RBAC-1")),
                paused_at: ts(2026, 4, 2, 8, 10, 0),
                reason: "Audit check".into(),
                category: bomcad_mes::DowntimeCategory::QualityHold,
                reason_code: None,
                report_breakdown: false,
            }
        ),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        mes.bind_component_scan(
            &store,
            &engineer,
            &WorkOrderId::new("WO-RBAC-1"),
            &SerialNo::new("SN-RBAC-1"),
            &PartId::new("BEARING-6204"),
            ChildLotOrSerial::serial("SN-BRG-RBAC-1"),
            Qty::each(1),
            "bearing_6204",
        ),
        Err(ErpError::Unauthorized { .. })
    ));
}

// ============================================================================
// 4. MRB Scrap Disposition Permanently Blocks Defective Serial Downstream
// ============================================================================

#[test]
fn mrb_scrap_disposition_permanently_blocks_defective_serial() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-sam", "US-01");
    let inspector = qa_inspector("qa-elena");
    let (mut ops, mut quality, _sub, main_rtg) = setup_ops_and_quality();
    let mut mes = MesEngine::new("mes-scrap");

    let stn_test = StationId::new("STN-TEST-SCRAP");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            stn_test.clone(),
            "US01",
            "US-01",
            "WC-TEST-01",
            "Hi-Pot Bench",
            true,
        ),
    )
    .unwrap();

    let wo_id = WorkOrderId::new("WO-SCRAP-01");
    let wo = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(400)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    mes.register_work_order(&store, &admin, wo, Some(main_rtg))
        .unwrap();
    mes.station_login(&store, &operator, &stn_test, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();

    let bad_sn = SerialNo::new("SN-BAD-SCRAP-01");
    mes.start_operation(
        &store,
        &operator,
        StartOperationInput {
            station_id: stn_test.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            parent_serial: Some(bad_sn.clone()),
            started_at: ts(2026, 4, 2, 8, 5, 0),
            machine_ratio: None,
        },
    )
    .unwrap();

    // Fail Hi-Pot -> auto-NCR & lock
    let fail = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &operator,
            StationMeasurementInput {
                inspection_id: "INSP-SCRAP-01".into(),
                station_id: stn_test.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
                parent_serial: Some(bad_sn.clone()),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 15, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![hipot_measurement_volts(
                    "HIPOT-WITHSTAND",
                    1,
                    Decimal::from(400),
                    "HIPOT-01",
                )],
                digital_checks: vec![],
                fail_severity: None,
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .unwrap();
    let ncr = fail.ncr.unwrap();

    // QA MRB decides Scrap
    quality
        .disposition_ncr(
            &store,
            &inspector,
            &ncr.id,
            DispositionDecision {
                disposition: Disposition::Scrap,
                decided_by: inspector.id.clone(),
                decided_at: d(2026, 4, 2),
                rationale: "Internal winding short to stator core; non-recoverable".into(),
                concession_approver: None,
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();

    let decision = mes
        .unlock_after_mrb_disposition(
            &store,
            &quality,
            &inspector,
            &wo_id,
            20,
            Some(&bad_sn),
            &ncr.id,
            ts(2026, 4, 2, 8, 30, 0),
        )
        .unwrap();
    assert_eq!(
        decision.gate,
        OperationGate::RejectedByMrb {
            ncr_id: ncr.id.clone(),
            disposition: Disposition::Scrap,
        }
    );
    assert!(decision.gate.is_blocked());
    assert!(!decision.gate.allows_downstream());
    assert_eq!(
        decision.gate.to_string(),
        format!(
            "Quality decided to scrap the part under {}. This step cannot be resumed.",
            ncr.id
        )
    );
    assert_eq!(decision.events[0].event_type, "mes.mrb_gate_rejected");

    // Downstream step 30 and As-Built export stay permanently blocked!
    assert!(
        mes.start_operation(
            &store,
            &operator,
            StartOperationInput {
                station_id: stn_test,
                work_order_id: wo_id.clone(),
                routing_step_seq: 30,
                parent_serial: Some(bad_sn.clone()),
                started_at: ts(2026, 4, 2, 8, 35, 0),
                machine_ratio: None,
            },
        )
        .is_err()
    );
    assert!(
        mes.complete_unit_and_export_as_built(
            &store,
            &operator,
            CompleteUnitHandoffInput {
                work_order_id: wo_id,
                parent_serial: bad_sn,
                parent_lot_id: None,
                root_node_id: "reel_assy".into(),
                root_solid_names: vec!["reel_housing".into()],
                assembly_description: "Defective Reel".into(),
                completed_at: ts(2026, 4, 2, 8, 40, 0),
            },
        )
        .is_err()
    );
}

// ============================================================================
// 5. Timer Monotonicity & Station Operating Discipline
// ============================================================================

#[test]
fn timer_monotonicity_station_login_and_logout_guards_are_enforced() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-leo", "US-01");
    let (mut ops, _qm, _sub, main_rtg) = setup_ops_and_quality();
    let mut mes = MesEngine::new("mes-guards");

    let stn = StationId::new("STN-GUARD-01");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn.clone(), "US01", "US-01", "WC-ASSY-01", "Cell 2", false),
    )
    .unwrap();

    let wo_id = WorkOrderId::new("WO-GUARD-01");
    let wo = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    mes.register_work_order(&store, &admin, wo, Some(main_rtg))
        .unwrap();

    // Starting without station login must fail
    let err_no_login = mes
        .start_operation(
            &store,
            &operator,
            StartOperationInput {
                station_id: stn.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 4, 2, 8, 0, 0),
                machine_ratio: None,
            },
        )
        .unwrap_err();
    assert!(
        err_no_login
            .to_string()
            .contains("Sign in at station STN-GUARD-01")
    );

    // Log in and start
    mes.station_login(&store, &operator, &stn, ts(2026, 4, 2, 7, 55, 0))
        .unwrap();
    mes.start_operation(
        &store,
        &operator,
        StartOperationInput {
            station_id: stn.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 10,
            parent_serial: None,
            started_at: ts(2026, 4, 2, 8, 0, 0),
            machine_ratio: None,
        },
    )
    .unwrap();

    // Logging out while operation timer is Running must fail
    assert!(
        mes.station_logout(&store, &operator, &stn, ts(2026, 4, 2, 8, 5, 0))
            .is_err()
    );

    // Pausing BEFORE started_at must fail
    assert!(
        mes.pause_operation(
            &store,
            &operator,
            PauseOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                paused_at: ts(2026, 4, 2, 7, 59, 0),
                reason: "Invalid backdated pause".into(),
                category: bomcad_mes::DowntimeCategory::OtherUnplanned,
                reason_code: None,
                report_breakdown: false,
            },
        )
        .is_err()
    );

    // Valid pause -> logout succeeds cleanly
    mes.pause_operation(
        &store,
        &operator,
        PauseOperationInput {
            work_order_id: wo_id.clone(),
            routing_step_seq: 10,
            parent_serial: None,
            paused_at: ts(2026, 4, 2, 8, 20, 0),
            reason: "Shift handoff".into(),
            category: bomcad_mes::DowntimeCategory::ShiftChange,
            reason_code: None,
            report_breakdown: false,
        },
    )
    .unwrap();
    let restart = mes
        .start_operation(
            &store,
            &operator,
            StartOperationInput {
                station_id: stn.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 4, 2, 8, 20, 30),
                machine_ratio: None,
            },
        )
        .unwrap_err();
    assert!(
        restart.to_string().contains(
            "Work order WO-GUARD-01, step 10 is paused. Resume it at station STN-GUARD-01."
        )
    );
    mes.station_logout(&store, &operator, &stn, ts(2026, 4, 2, 8, 21, 0))
        .unwrap();
    assert!(!mes.station(&stn).unwrap().is_logged_in());

    // Resuming before login fails; next shift logs in, resumes, and completes with overrides
    assert!(
        mes.resume_operation(
            &store,
            &operator,
            ResumeOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                resumed_at: ts(2026, 4, 2, 8, 30, 0),
            },
        )
        .is_err()
    );

    mes.station_login(&store, &operator, &stn, ts(2026, 4, 2, 8, 29, 0))
        .unwrap();
    mes.resume_operation(
        &store,
        &operator,
        ResumeOperationInput {
            work_order_id: wo_id.clone(),
            routing_step_seq: 10,
            parent_serial: None,
            resumed_at: ts(2026, 4, 2, 8, 30, 0),
        },
    )
    .unwrap();
    let done = mes
        .complete_operation(
            &store,
            &operator,
            CompleteOperationInput {
                work_order_id: wo_id,
                routing_step_seq: 10,
                parent_serial: None,
                completed_at: ts(2026, 4, 2, 9, 10, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: Some(Decimal::from(12)),
                actual_machine_minutes_override: Some(Decimal::from(50)),
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .unwrap();
    let resume = mes
        .resume_operation(
            &store,
            &operator,
            ResumeOperationInput {
                work_order_id: done.execution.work_order_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                resumed_at: ts(2026, 4, 2, 9, 11, 0),
            },
        )
        .unwrap_err();
    assert!(
        resume
            .to_string()
            .contains("was completed on 2026-04-02 at 09:10:00 UTC.")
    );
    // 20 + 40 = 60 min active labor, setup override 12 -> run 48, machine override 50
    assert_eq!(done.execution.actual_labor_minutes, Decimal::from(60));
    assert_eq!(done.execution.actual_setup_minutes, Decimal::from(12));
    assert_eq!(done.execution.actual_run_minutes, Decimal::from(48));
    assert_eq!(done.execution.actual_machine_minutes, Decimal::from(50));
    assert_eq!(
        done.execution.labor_efficiency_pct,
        Some(Decimal::new(10000, 2))
    );
    assert_eq!(
        done.execution.machine_efficiency_pct,
        Some(Decimal::new(12000, 2))
    );
}

// ============================================================================
// 6. Generated SAP 322 Quarantine Intent Posts Directly to LedgerService + UseAsIs MRB Unlock
// ============================================================================

#[test]
fn quarantine_322_intent_posts_to_ledger_and_use_as_is_mrb_unlocks_unit() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-nina", "US-01");
    let inspector = qa_inspector("qa-elena");
    let (mut ops, mut quality, _sub, main_rtg) = setup_ops_and_quality();
    let mut mes = MesEngine::new("mes-ledger-322");

    // Seed serialized assembly in WIP stock so the SAP 322 Quarantine intent executes cleanly in LedgerService
    let mut policy = LedgerPolicy::new(Currency::USD).with_writer("ledger-us01");
    policy.register_part(PartValuationConfig::new(
        "REEL-ASSY-500",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: Decimal::from(450),
        },
        InventoryClass::Wip,
        Currency::USD,
    ));
    let sn = SerialNo::new("SN-REEL-Q322-01");
    let wo_id = WorkOrderId::new("WO-Q322-01");
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "WIP",
            "REEL-ASSY-500",
            Qty::each(1),
            Decimal::from(450),
            d(2026, 4, 2),
            "SEED-WIP-Q322",
        )
        .with_serial(sn.clone()),
    )
    .unwrap();

    let stn = StationId::new("STN-Q322-01");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn.clone(), "US01", "US-01", "WC-TEST-01", "Test Bench", true),
    )
    .unwrap();
    let wo = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(450)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 6),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    mes.register_work_order(&store, &admin, wo, Some(main_rtg))
        .unwrap();
    mes.station_login(&store, &operator, &stn, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();
    mes.start_operation(
        &store,
        &operator,
        StartOperationInput {
            station_id: stn.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            parent_serial: Some(sn.clone()),
            started_at: ts(2026, 4, 2, 8, 5, 0),
            machine_ratio: None,
        },
    )
    .unwrap();

    // Fail Hi-Pot slightly below 2500V -> auto-NCR + Quarantine 322 movement intent
    let fail = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &operator,
            StationMeasurementInput {
                inspection_id: "INSP-Q322-01".into(),
                station_id: stn.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
                parent_serial: Some(sn.clone()),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 20, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![hipot_measurement_volts(
                    "HIPOT-WITHSTAND",
                    1,
                    Decimal::from(2480),
                    "HIPOT-02",
                )],
                digital_checks: vec![],
                fail_severity: None,
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .unwrap();
    let ncr = fail.ncr.unwrap();
    let intent = fail.quarantine_intent.unwrap();
    assert_eq!(intent.sap_movement_code, "322");

    // QualityInspector must NOT directly post stock movements; warehouse/shop operator executes the 322 transfer.
    assert!(matches!(
        LedgerService::post_movement(&store, &inspector, &policy, intent.movement_request.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    let posted =
        LedgerService::post_movement(&store, &operator, &policy, intent.movement_request).unwrap();
    let je = posted.journal_entry.expect("322 quarantine GL entry");
    je.validate_balanced().unwrap();
    assert_eq!(je.lines[0].account.as_str(), accounts::INVENTORY_QUARANTINE);
    assert_eq!(je.lines[1].account.as_str(), accounts::INVENTORY_WIP);

    let proj = StockLedger::project(&store, &CompanyCode::new("US01")).unwrap();
    let q_key = StockKey::new(
        "US01",
        "US-01",
        "WIP",
        "REEL-ASSY-500",
        StockBucket::Quarantine,
        None,
        Some(sn.clone()),
    );
    assert_eq!(proj.on_hand(&q_key), Decimal::ONE);

    // QA MRB approves Use-As-Is engineering concession -> unlocks gate and lets unit complete!
    quality
        .disposition_ncr(
            &store,
            &inspector,
            &ncr.id,
            DispositionDecision {
                disposition: Disposition::UseAsIs,
                decided_by: inspector.id.clone(),
                decided_at: d(2026, 4, 2),
                rationale: "2480V meets IEC 60664-1 2.4kV class under customer concession C-2026-11".into(),
                concession_approver: Some("chief-eng-dirk".into()),
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();

    let unlocked = mes
        .unlock_after_mrb_disposition(
            &store,
            &quality,
            &inspector,
            &wo_id,
            20,
            Some(&sn),
            &ncr.id,
            ts(2026, 4, 2, 8, 45, 0),
        )
        .unwrap();
    assert_eq!(
        unlocked.gate,
        OperationGate::UnlockedByMrb {
            ncr_id: ncr.id.clone(),
            disposition: Disposition::UseAsIs,
            decided_by: inspector.id.clone(),
            rework_routing_id: None,
        }
    );

    // Operator completes op 20 directly from Paused after MRB UseAsIs concession
    let done_op20 = mes
        .complete_operation(
            &store,
            &operator,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(sn.clone()),
                completed_at: ts(2026, 4, 2, 8, 50, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .unwrap();
    assert_eq!(done_op20.execution.actual_labor_minutes, Decimal::from(15));

    let handoff = mes
        .complete_unit_and_export_as_built(
            &store,
            &operator,
            CompleteUnitHandoffInput {
                work_order_id: wo_id,
                parent_serial: sn,
                parent_lot_id: None,
                root_node_id: "reel_assy".into(),
                root_solid_names: vec!["reel_housing".into()],
                assembly_description: "Reel 500A (UseAsIs Concession)".into(),
                completed_at: ts(2026, 4, 2, 8, 55, 0),
            },
        )
        .unwrap();
    assert_eq!(handoff.handoff.resolved_ncr_ids, vec![ncr.id]);
}

#[test]
fn rt3_p0_09_blocked_ncr_and_mrb_scrap_gates_cannot_be_overwritten_by_passing_qa_or_replay() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-rt3", "US-01");
    let inspector = qa_inspector("qa-rt3");
    let (mut ops, mut quality, _sub_rtg, main_rtg) = setup_ops_and_quality();
    let mut mes = MesEngine::new("mes-rt3-p0-09");

    let stn_test = StationId::new("STN-RT3-TEST");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn_test.clone(), "US01", "US-01", "WC-TEST-01", "Test Bay", true),
    )
    .unwrap();
    mes.station_login(&store, &operator, &stn_test, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();

    let wo_id = WorkOrderId::new("WO-RT3-P0-09");
    let wo = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    mes.register_work_order(&store, &admin, wo, Some(main_rtg))
        .unwrap();

    let bad_sn = SerialNo::new("SN-DEFECTIVE-01");

    // 1. Fail in-process QA on step 20 -> gate becomes BlockedByNcr.
    let fail = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &inspector,
            StationMeasurementInput {
                inspection_id: "INSP-RT3-FAIL-1".into(),
                station_id: stn_test.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
                parent_serial: Some(bad_sn.clone()),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 10, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![hipot_measurement_volts(
                    "HIPOT-WITHSTAND",
                    1,
                    Decimal::from(400),
                    "HP-1",
                )],
                digital_checks: vec![],
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: Some(Decimal::from(350)),
                source_inventory_account: None,
            },
        )
        .unwrap();
    let ncr = fail.ncr.expect("NCR opened on QA failure");
    assert_eq!(fail.gate, OperationGate::BlockedByNcr(ncr.id.clone()));

    // 2. Re-submitting a passing measurement while BlockedByNcr MUST fail!
    let bypass_while_ncr = mes.record_station_measurement(
        &store,
        &mut quality,
        &inspector,
        StationMeasurementInput {
            inspection_id: "INSP-RT3-PASS-ATTEMPT-1".into(),
            station_id: stn_test.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            next_step_seq: None,
            plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
            parent_serial: Some(bad_sn.clone()),
            lot_id: None,
            measured_at: ts(2026, 4, 2, 8, 15, 0),
            storage_location: StorageLocation::new("WIP"),
            affected_qty: Qty::each(1),
            git_commit: None,
            measurements: vec![hipot_measurement_volts(
                "HIPOT-WITHSTAND",
                1,
                Decimal::from(2600),
                "HP-1",
            )],
            digital_checks: vec![],
            fail_severity: Some(NcrSeverity::Critical),
            ncr_id_override: None,
            unit_cost_override: Some(Decimal::from(350)),
            source_inventory_account: None,
        },
    );
    assert!(
        matches!(bypass_while_ncr, Err(ErpError::Validation(_))),
        "BlockedByNcr gate must reject passing QA re-submission, got {bypass_while_ncr:?}"
    );

    // 3. Apply permanent QA MRB Disposition::Scrap -> gate becomes RejectedByMrb.
    quality
        .disposition_ncr(
            &store,
            &inspector,
            &ncr.id,
            DispositionDecision {
                disposition: Disposition::Scrap,
                decided_by: inspector.id.clone(),
                decided_at: d(2026, 4, 2),
                rationale: "Scrap non-recoverable defective unit".into(),
                concession_approver: None,
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();
    let mrb = mes
        .unlock_after_mrb_disposition(
            &store,
            &quality,
            &inspector,
            &wo_id,
            20,
            Some(&bad_sn),
            &ncr.id,
            ts(2026, 4, 2, 8, 20, 0),
        )
        .unwrap();
    assert_eq!(
        mrb.gate,
        OperationGate::RejectedByMrb {
            ncr_id: ncr.id.clone(),
            disposition: Disposition::Scrap,
        }
    );

    // 4. Re-submitting a passing measurement after MRB Scrap MUST fail!
    let bypass_after_scrap = mes.record_station_measurement(
        &store,
        &mut quality,
        &inspector,
        StationMeasurementInput {
            inspection_id: "INSP-RT3-PASS-ATTEMPT-2".into(),
            station_id: stn_test.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            next_step_seq: None,
            plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
            parent_serial: Some(bad_sn.clone()),
            lot_id: None,
            measured_at: ts(2026, 4, 2, 8, 25, 0),
            storage_location: StorageLocation::new("WIP"),
            affected_qty: Qty::each(1),
            git_commit: None,
            measurements: vec![hipot_measurement_volts(
                "HIPOT-WITHSTAND",
                1,
                Decimal::from(2650),
                "HP-1",
            )],
            digital_checks: vec![],
            fail_severity: Some(NcrSeverity::Critical),
            ncr_id_override: None,
            unit_cost_override: Some(Decimal::from(350)),
            source_inventory_account: None,
        },
    );
    assert!(
        matches!(bypass_after_scrap, Err(ErpError::Validation(_))),
        "RejectedByMrb(Scrap) gate must permanently reject passing QA re-submission, got {bypass_after_scrap:?}"
    );

    // 5. Even if a forged `mes.qa_passed` event exists in store, replay MUST NOT overwrite RejectedByMrb!
    let key = ExecutionKey::new(wo_id.clone(), Some(bad_sn.clone()), 20);
    let forged = bomcad_erp_core::EventEnvelope::new(
        "US01",
        Some(PlantId::new("US-01")),
        "attacker",
        "forged",
        "mes",
        wo_id.as_str(),
        "mes.qa_passed",
        serde_json::json!({
            "key": key.clone(),
            "station_id": stn_test.clone(),
            "inspection_record_id": "INSP-FORGED",
            "gate": OperationGate::Unlocked {
                inspection_record_id: "INSP-FORGED".into(),
                unlocked_next_step_seq: Some(30),
            },
            "measured_at": ts(2026, 4, 2, 8, 30, 0),
        }),
    );
    store.append(&[forged]).unwrap();

    let mut replayed = MesEngine::new("mes-replayed");
    replayed.replay_from_store(&store, None).unwrap();
    let gate_after = replayed
        .operation_gate(&key)
        .expect("gate preserved after replay");
    assert_eq!(
        gate_after,
        &OperationGate::RejectedByMrb {
            ncr_id: ncr.id,
            disposition: Disposition::Scrap,
        },
        "replay must never overwrite RejectedByMrb with forged mes.qa_passed"
    );
    assert!(
        replayed
            .start_operation(
                &store,
                &operator,
                StartOperationInput {
                    station_id: stn_test,
                    work_order_id: wo_id,
                    routing_step_seq: 30,
                    parent_serial: Some(bad_sn),
                    started_at: ts(2026, 4, 2, 8, 35, 0),
                    machine_ratio: None,
                },
            )
            .is_err(),
        "step 30 must remain permanently blocked for scrapped serial after replay"
    );
}

#[test]
fn rt3_p2_008_concurrent_qa_fail_vs_complete_and_replay_guards() {
    use std::sync::{Arc, Barrier};

    let store = Arc::new(InMemoryEventStore::new());
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-race", "US-01");
    let inspector = qa_inspector("qa-race");
    let (mut ops, mut quality_setup, _sub_rtg, main_rtg) = setup_ops_and_quality();
    let mut setup_mes = MesEngine::new("mes-setup");

    let stn_test = StationId::new("STN-RACE-TEST");
    setup_mes
        .register_station(
            store.as_ref(),
            &admin,
            MesStation::new(stn_test.clone(), "US01", "US-01", "WC-TEST-01", "Test Bay", true),
        )
        .unwrap();
    setup_mes
        .station_login(store.as_ref(), &operator, &stn_test, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();

    let wo_id = WorkOrderId::new("WO-RT3-RACE-1");
    let wo = ops
        .create_work_order(
            store.as_ref(),
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    setup_mes
        .register_work_order(store.as_ref(), &admin, wo, Some(main_rtg))
        .unwrap();

    let sn = SerialNo::new("SN-RACE-01");
    setup_mes
        .start_operation(
            store.as_ref(),
            &operator,
            StartOperationInput {
                station_id: stn_test.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(sn.clone()),
                started_at: ts(2026, 4, 2, 8, 5, 0),
                machine_ratio: None,
            },
        )
        .unwrap();

    // 1. Two concurrently replayed MES instances race: QA Fail vs Complete Operation!
    let mut mes_a = MesEngine::new("mes-http-a");
    mes_a.replay_from_store(store.as_ref(), None).unwrap();
    let mut mes_b = MesEngine::new("mes-http-b");
    mes_b.replay_from_store(store.as_ref(), None).unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let store_a = store.clone();
    let bar_a = barrier.clone();
    let stn_a = stn_test.clone();
    let wo_a = wo_id.clone();
    let sn_a = sn.clone();
    let insp_a = inspector.clone();

    let t_qa = std::thread::spawn(move || {
        bar_a.wait();
        mes_a.record_station_measurement(
            store_a.as_ref(),
            &mut quality_setup,
            &insp_a,
            StationMeasurementInput {
                inspection_id: "INSP-RACE-FAIL-1".into(),
                station_id: stn_a,
                work_order_id: wo_a,
                routing_step_seq: 20,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
                parent_serial: Some(sn_a),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 10, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![hipot_measurement_volts(
                    "HIPOT-WITHSTAND",
                    1,
                    Decimal::from(400),
                    "HP-1",
                )],
                digital_checks: vec![],
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: Some(Decimal::from(350)),
                source_inventory_account: None,
            },
        )
    });

    let store_b = store.clone();
    let bar_b = barrier.clone();
    let wo_b = wo_id.clone();
    let sn_b = sn.clone();
    let op_b = operator.clone();

    let t_complete = std::thread::spawn(move || {
        bar_b.wait();
        mes_b.complete_operation(
            store_b.as_ref(),
            &op_b,
            CompleteOperationInput {
                work_order_id: wo_b,
                routing_step_seq: 20,
                parent_serial: Some(sn_b),
                completed_at: ts(2026, 4, 2, 8, 15, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
    });

    let qa_res = t_qa.join().unwrap();
    let comp_res = t_complete.join().unwrap();
    assert_eq!(
        usize::from(qa_res.is_ok()) + usize::from(comp_res.is_ok()),
        1,
        "exactly one of concurrent QA-fail or complete_operation may commit; qa={qa_res:?}, complete={comp_res:?}"
    );
    assert!(
        matches!(qa_res, Err(ErpError::ConcurrencyConflict { .. }))
            || matches!(comp_res, Err(ErpError::ConcurrencyConflict { .. })),
        "losing concurrent writer must receive ConcurrencyConflict"
    );

    let key = ExecutionKey::new(wo_id.clone(), Some(sn.clone()), 20);
    let mut replayed = MesEngine::new("mes-verify");
    replayed.replay_from_store(store.as_ref(), None).unwrap();
    let exec = replayed.execution(&key).expect("execution exists");
    let gate = replayed.operation_gate(&key).cloned().unwrap_or_default();
    assert!(
        !(exec.status == OperationExecutionStatus::Completed
            && matches!(gate, OperationGate::BlockedByNcr(_))),
        "replayed execution must NEVER be Completed while gate is BlockedByNcr"
    );

    // 2. Deterministic replay guard: even if forged `mes.operation_resumed` and
    //    `mes.operation_completed` events appear after `mes.qa_failed_ncr_locked`,
    //    replay MUST keep the execution in `BlockedByNcr`!
    let store2 = InMemoryEventStore::new();
    let (mut ops2, mut quality2, _sub_rtg2, main_rtg2) = setup_ops_and_quality();
    let mut mes2 = MesEngine::new("mes-guard-replay");
    mes2.register_station(
        &store2,
        &admin,
        MesStation::new(stn_test.clone(), "US01", "US-01", "WC-TEST-01", "Test Bay", true),
    )
    .unwrap();
    mes2.station_login(&store2, &operator, &stn_test, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();
    let wo2_id = WorkOrderId::new("WO-RT3-GUARD-2");
    let wo2 = ops2
        .create_work_order(
            &store2,
            &admin,
            CreateWorkOrderInput {
                id: wo2_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg2.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    mes2.register_work_order(&store2, &admin, wo2, Some(main_rtg2))
        .unwrap();
    let sn2 = SerialNo::new("SN-GUARD-02");
    let started = mes2
        .start_operation(
            &store2,
            &operator,
            StartOperationInput {
                station_id: stn_test.clone(),
                work_order_id: wo2_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(sn2.clone()),
                started_at: ts(2026, 4, 2, 8, 5, 0),
                machine_ratio: None,
            },
        )
        .unwrap();

    // Clone a stale instance before QA fail to prove stale complete_operation gets ConcurrencyConflict.
    let mut stale_mes = MesEngine::new("mes-stale");
    stale_mes.replay_from_store(&store2, None).unwrap();

    let qa_fail = mes2
        .record_station_measurement(
            &store2,
            &mut quality2,
            &inspector,
            StationMeasurementInput {
                inspection_id: "INSP-GUARD-FAIL".into(),
                station_id: stn_test.clone(),
                work_order_id: wo2_id.clone(),
                routing_step_seq: 20,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
                parent_serial: Some(sn2.clone()),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 10, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![hipot_measurement_volts(
                    "HIPOT-WITHSTAND",
                    1,
                    Decimal::from(400),
                    "HP-1",
                )],
                digital_checks: vec![],
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: Some(Decimal::from(350)),
                source_inventory_account: None,
            },
        )
        .unwrap();
    assert!(matches!(qa_fail.gate, OperationGate::BlockedByNcr(_)));

    let stale_err = stale_mes
        .complete_operation(
            &store2,
            &operator,
            CompleteOperationInput {
                work_order_id: wo2_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(sn2.clone()),
                completed_at: ts(2026, 4, 2, 8, 15, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .expect_err("stale complete_operation after QA fail must fail with ConcurrencyConflict");
    assert!(matches!(stale_err, ErpError::ConcurrencyConflict { .. }));

    // Inject raw forged `mes.operation_resumed` & `mes.operation_completed` directly into store2.
    let key2 = ExecutionKey::new(wo2_id.clone(), Some(sn2.clone()), 20);
    let mut forged_completed_exec = started.execution;
    forged_completed_exec.status = OperationExecutionStatus::Completed;
    let forged_resume = bomcad_erp_core::EventEnvelope::new(
        "US01",
        Some(PlantId::new("US-01")),
        "attacker",
        "forged",
        "mes",
        wo2_id.as_str(),
        "mes.operation_resumed",
        serde_json::json!({
            "key": key2.clone(),
            "station_id": stn_test.clone(),
            "operator_id": "attacker",
            "resumed_at": ts(2026, 4, 2, 8, 20, 0),
        }),
    )
    .with_occurred_at(ts(2026, 4, 2, 8, 20, 0));
    let forged_complete = bomcad_erp_core::EventEnvelope::new(
        "US01",
        Some(PlantId::new("US-01")),
        "attacker",
        "forged",
        "mes",
        wo2_id.as_str(),
        "mes.operation_completed",
        serde_json::json!({ "execution": forged_completed_exec }),
    )
    .with_occurred_at(ts(2026, 4, 2, 8, 25, 0));
    store2.append(&[forged_resume, forged_complete]).unwrap();

    let mut replayed2 = MesEngine::new("mes-verify-2");
    replayed2.replay_from_store(&store2, None).unwrap();
    assert_eq!(
        replayed2.execution(&key2).unwrap().status,
        OperationExecutionStatus::BlockedByNcr,
        "replay must never overwrite BlockedByNcr to Running or Completed"
    );
    assert_eq!(replayed2.operation_gate(&key2), Some(&qa_fail.gate));
}

#[test]
fn rt3_p2_008_concurrent_bind_component_scan_prevents_duplicate_serial() {
    use std::sync::{Arc, Barrier};

    let store = Arc::new(InMemoryEventStore::new());
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-genealogy", "US-01");
    let (mut ops, _quality, _sub_rtg, main_rtg) = setup_ops_and_quality();
    let mut setup_mes = MesEngine::new("mes-gen-setup");

    let wo_id = WorkOrderId::new("WO-RT3-GEN-RACE");
    let child_part = PartId::new("MOTOR-DRIVE-01");
    let wo = ops
        .create_work_order(
            store.as_ref(),
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(2),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: child_part.clone(),
                    required_qty: Qty::each(2),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(50),
                    storage_location: StorageLocation::new("MAIN"),
                    backflush: false,
                }],
            },
        )
        .unwrap()
        .order;
    setup_mes
        .register_work_order(store.as_ref(), &admin, wo, Some(main_rtg))
        .unwrap();

    // Two concurrent replayed MesEngine instances attempt to bind CHILD-DUP-001 to SN-A and SN-B!
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for parent_name in ["SN-A", "SN-B"] {
        let st = store.clone();
        let bar = barrier.clone();
        let wo_clone = wo_id.clone();
        let part_clone = child_part.clone();
        let op_clone = operator.clone();
        handles.push(std::thread::spawn(move || {
            let mut mes = MesEngine::new(format!("mes-bind-{parent_name}"));
            mes.replay_from_store(st.as_ref(), None).unwrap();
            bar.wait();
            mes.bind_component_scan(
                st.as_ref(),
                &op_clone,
                &wo_clone,
                &SerialNo::new(parent_name),
                &part_clone,
                ChildLotOrSerial::serial("CHILD-DUP-001"),
                Qty::each(1),
                "MOTOR_SOLID",
            )
        }));
    }

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "only 1 concurrent bind_component_scan may claim unique serial CHILD-DUP-001: {results:?}"
    );
    assert!(
        results
            .iter()
            .any(|r| matches!(r, Err(ErpError::ConcurrencyConflict { .. }))),
        "losing duplicate-serial bind must fail with ConcurrencyConflict"
    );

    let mut replayed = MesEngine::new("mes-gen-verify");
    replayed.replay_from_store(store.as_ref(), None).unwrap();
    let sn_a_links = replayed.genealogy_links_for_parent(&SerialNo::new("SN-A"));
    let sn_b_links = replayed.genealogy_links_for_parent(&SerialNo::new("SN-B"));
    assert_eq!(
        sn_a_links.len() + sn_b_links.len(),
        1,
        "CHILD-DUP-001 must appear on exactly one parent after replay"
    );
    assert!(
        replayed
            .genealogy()
            .is_serial_bound(&SerialNo::new("CHILD-DUP-001"))
    );
}

#[test]
fn rt3_p2_007_mes_engine_blocks_cross_company_station_and_work_order_mismatch() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let (mut ops, mut quality, _sub, main_rtg) = setup_ops_and_quality();
    let cal_de = BusinessCalendar::for_country("DE", 2026);
    ops.register_work_center(
        WorkCenter::new(
            "WC-ASSY-DE",
            "DE-01",
            "DE Assembly Cell",
            WorkCenterKind::Assembly,
            480,
            Decimal::from(75),
            Decimal::from(40),
            cal_de,
        )
        .with_currency(Currency::EUR),
    )
    .unwrap();
    let mut de_rtg = main_rtg.clone();
    de_rtg.id = RoutingId::new("RTG-REEL-DE");
    de_rtg.plant = PlantId::new("DE-01");
    for op in &mut de_rtg.operations {
        op.work_center_id = WorkCenterId::new("WC-ASSY-DE");
    }
    ops.register_routing(de_rtg.clone()).unwrap();
    let mut mes = MesEngine::new("mes-scope-guard");

    let stn_us = StationId::new("STN-US-SCOPE");
    let stn_de = StationId::new("STN-DE-SCOPE");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn_us.clone(), "US01", "US-01", "WC-ASSY-01", "US Cell", false),
    )
    .unwrap();
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn_de.clone(), "DE01", "DE-01", "WC-ASSY-DE", "DE Cell", false),
    )
    .unwrap();

    let wo_us_id = WorkOrderId::new("WO-US-SCOPE-1");
    let wo_de_id = WorkOrderId::new("WO-DE-SCOPE-1");
    let wo_us = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_us_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    let wo_de = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_de_id.clone(),
                company: CompanyCode::new("DE01"),
                plant: PlantId::new("DE-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: de_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::EUR,
                functional_currency: Currency::EUR,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    mes.register_work_order(&store, &admin, wo_us, Some(main_rtg))
        .unwrap();
    mes.register_work_order(&store, &admin, wo_de, Some(de_rtg))
        .unwrap();

    let us_op = shop_operator("op-us", "US-01");
    mes.station_login(&store, &us_op, &stn_us, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();

    // 1. US01/US-01 operator attempting to start DE01 work order on US-01 station -> Unauthorized!
    let start_err = mes
        .start_operation(
            &store,
            &us_op,
            StartOperationInput {
                station_id: stn_us.clone(),
                work_order_id: wo_de_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 4, 2, 8, 5, 0),
                machine_ratio: None,
            },
        )
        .expect_err("US operator must not start DE work order on US station");
    assert!(matches!(start_err, ErpError::Unauthorized { .. }), "{start_err:?}");

    // Even global admin cannot start DE01 WO on US01 station (cross-plant/company mismatch -> Validation).
    let mismatch_err = mes
        .start_operation(
            &store,
            &admin,
            StartOperationInput {
                station_id: stn_us.clone(),
                work_order_id: wo_de_id,
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 4, 2, 8, 6, 0),
                machine_ratio: None,
            },
        )
        .expect_err("cross-company WO/station mismatch must fail");
    assert!(matches!(mismatch_err, ErpError::Validation(_)), "{mismatch_err:?}");

    // 2. US01/US-01 quality inspector attempting to record QA on US01 WO using DE01 station -> Unauthorized!
    let us_qa = Actor {
        id: "qa-us".into(),
        display_name: "US QA".into(),
        roles: vec![Role::QualityInspector],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let qa_err = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &us_qa,
            StationMeasurementInput {
                inspection_id: "INSP-CROSS-1".into(),
                station_id: stn_de.clone(),
                work_order_id: wo_us_id.clone(),
                routing_step_seq: 10,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("QP-REEL-FINAL"),
                parent_serial: None,
                lot_id: None,
                measured_at: ts(2026, 4, 2, 9, 0, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                digital_checks: vec![],
                measurements: vec![caliper_measurement_mm(
                    "CH-BORE-DIA",
                    1,
                    Decimal::new(5000, 2),
                    "CAL-01",
                )],
                fail_severity: None,
                unit_cost_override: None,
                ncr_id_override: None,
                source_inventory_account: None,
            },
        )
        .expect_err("US QA must not record measurement on DE station");
    assert!(matches!(qa_err, ErpError::Unauthorized { .. }), "{qa_err:?}");

    // Even an unrestricted admin gets Validation error when station/WO company/plant disagree.
    let qa_mismatch = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &admin,
            StationMeasurementInput {
                inspection_id: "INSP-CROSS-2".into(),
                station_id: stn_de,
                work_order_id: wo_us_id,
                routing_step_seq: 10,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("QP-REEL-FINAL"),
                parent_serial: None,
                lot_id: None,
                measured_at: ts(2026, 4, 2, 9, 1, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                digital_checks: vec![],
                measurements: vec![caliper_measurement_mm(
                    "CH-BORE-DIA",
                    1,
                    Decimal::new(5000, 2),
                    "CAL-01",
                )],
                fail_severity: None,
                unit_cost_override: None,
                ncr_id_override: None,
                source_inventory_account: None,
            },
        )
        .expect_err("cross-company station/WO QA mismatch must fail");
    assert!(matches!(qa_mismatch, ErpError::Validation(_)), "{qa_mismatch:?}");
}

#[test]
fn regression_rt3_p3_p0_07_post_completion_qa_fail_mrb_unlock_blocks_double_completion() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-double", "US-01");
    let inspector = Actor {
        id: "qa-double".into(),
        display_name: "QA Double".into(),
        roles: vec![Role::QualityInspector],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let (mut ops, mut quality, _sub_rtg, main_rtg) = setup_ops_and_quality();
    let mut mes = MesEngine::new("mes-rt3-p0-07a");

    let stn_test = StationId::new("STN-TEST-P07");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn_test.clone(), "US01", "US-01", "WC-TEST-01", "Test Bay", true),
    )
    .unwrap();
    mes.station_login(&store, &operator, &stn_test, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();

    let wo_id = WorkOrderId::new("WO-RT3-P07-DOUBLE");
    let wo = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    mes.register_work_order(&store, &admin, wo, Some(main_rtg))
        .unwrap();

    let sn = SerialNo::new("SN-P07-001");
    mes.start_operation(
        &store,
        &operator,
        StartOperationInput {
            station_id: stn_test.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            parent_serial: Some(sn.clone()),
            started_at: ts(2026, 4, 2, 8, 5, 0),
            machine_ratio: None,
        },
    )
    .unwrap();

    let completed = mes
        .complete_operation(
            &store,
            &operator,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(sn.clone()),
                completed_at: ts(2026, 4, 2, 8, 20, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .unwrap();
    assert_eq!(completed.execution.status, OperationExecutionStatus::Completed);
    assert!(completed.execution.completed_at.is_some());

    // Record a post-completion failing QA measurement on step 20.
    let qa_fail = mes
        .record_station_measurement(
            &store,
            &mut quality,
            &inspector,
            StationMeasurementInput {
                inspection_id: "INSP-P07-POST-FAIL".into(),
                station_id: stn_test.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                next_step_seq: None,
                plan_id: InspectionPlanId::new("IP-REEL-OP20-HIPOT"),
                parent_serial: Some(sn.clone()),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 25, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![hipot_measurement_volts(
                    "HIPOT-WITHSTAND",
                    1,
                    Decimal::from(400),
                    "HP-1",
                )],
                digital_checks: vec![],
                fail_severity: Some(NcrSeverity::Major),
                ncr_id_override: None,
                unit_cost_override: Some(Decimal::from(350)),
                source_inventory_account: None,
            },
        )
        .unwrap();
    let ncr = qa_fail.ncr.expect("NCR created");
    let key = ExecutionKey::new(wo_id.clone(), Some(sn.clone()), 20);
    assert_eq!(mes.execution(&key).unwrap().status, OperationExecutionStatus::BlockedByNcr);

    // Apply MRB UseAsIs and unlock the gate -> MUST restore Completed, never Paused!
    quality
        .disposition_ncr(
            &store,
            &inspector,
            &ncr.id,
            DispositionDecision {
                disposition: Disposition::UseAsIs,
                decided_by: inspector.id.clone(),
                decided_at: d(2026, 4, 2),
                rationale: "Verified dielectric recovery within acceptable margin".into(),
                concession_approver: Some("mrb-chair".into()),
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();
    let unlocked = mes
        .unlock_after_mrb_disposition(
            &store,
            &quality,
            &inspector,
            &wo_id,
            20,
            Some(&sn),
            &ncr.id,
            ts(2026, 4, 2, 8, 40, 0),
        )
        .unwrap();
    assert!(matches!(unlocked.gate, OperationGate::UnlockedByMrb { .. }));
    assert_eq!(
        mes.execution(&key).unwrap().status,
        OperationExecutionStatus::Completed,
        "post-completion MRB unlock must restore Completed status, not Paused"
    );

    // Calling complete_operation a SECOND time MUST fail!
    let double_err = mes
        .complete_operation(
            &store,
            &operator,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(sn.clone()),
                completed_at: ts(2026, 4, 2, 8, 45, 0),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .expect_err("double completion after post-completion QA fail + MRB unlock must be rejected");
    assert!(matches!(double_err, ErpError::Validation(_)));

    // Cold replay MUST preserve Completed status and keep rejecting double completion.
    let mut replayed = MesEngine::new("mes-rt3-p0-07a-replay");
    replayed.replay_from_store(&store, None).unwrap();
    let replayed_exec = replayed.execution(&key).expect("execution exists on replay");
    assert_eq!(replayed_exec.status, OperationExecutionStatus::Completed);
    assert_eq!(replayed_exec.good_qty, Decimal::ONE);
    assert!(replayed_exec.completed_at.is_some());
    assert!(
        replayed
            .complete_operation(
                &store,
                &operator,
                CompleteOperationInput {
                    work_order_id: wo_id,
                    routing_step_seq: 20,
                    parent_serial: Some(sn),
                    completed_at: ts(2026, 4, 2, 8, 50, 0),
                    good_qty: Decimal::ONE,
                    scrap_qty: Decimal::ZERO,
                    actual_setup_minutes_override: None,
                    actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
                },
            )
            .is_err()
    );
}

#[test]
fn regression_rt3_p3_p0_07_concurrent_start_and_resume_station_occ_prevents_dual_running() {
    use std::sync::{Arc, Barrier};

    let store = Arc::new(InMemoryEventStore::new());
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-stn-race", "US-01");
    let (mut ops, _quality, _sub_rtg, main_rtg) = setup_ops_and_quality();
    let mut setup_mes = MesEngine::new("mes-stn-race-setup");

    let stn_id = StationId::new("STN-1");
    setup_mes
        .register_station(
            store.as_ref(),
            &admin,
            MesStation::new(stn_id.clone(), "US01", "US-01", "WC-ASSY-01", "Assembly 1", true),
        )
        .unwrap();
    setup_mes
        .station_login(store.as_ref(), &operator, &stn_id, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();

    let wo1_id = WorkOrderId::new("WO-1");
    let wo2_id = WorkOrderId::new("WO-2");
    for wid in [&wo1_id, &wo2_id] {
        let wo = ops
            .create_work_order(
                store.as_ref(),
                &admin,
                CreateWorkOrderInput {
                    id: wid.clone(),
                    company: CompanyCode::new("US01"),
                    plant: PlantId::new("US-01"),
                    part_id: PartId::new("REEL-ASSY-500"),
                    revision: Revision::new("B"),
                    planned_qty: Qty::each(1),
                    routing_id: main_rtg.id.clone(),
                    wbs_id: None,
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: Some(Decimal::from(350)),
                    planned_start: d(2026, 4, 2),
                    planned_due: d(2026, 4, 5),
                    git_commit: None,
                    reservations: vec![],
                },
            )
            .unwrap()
            .order;
        setup_mes
            .register_work_order(store.as_ref(), &admin, wo, Some(main_rtg.clone()))
            .unwrap();
    }

    // 1) Two threads replay MesEngine from the shared store and concurrently call start_operation on STN-1.
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for (idx, wid) in [wo1_id.clone(), wo2_id.clone()].into_iter().enumerate() {
        let st = store.clone();
        let bar = barrier.clone();
        let op = operator.clone();
        let stn = stn_id.clone();
        handles.push(std::thread::spawn(move || {
            let mut mes = MesEngine::new(format!("mes-race-{idx}"));
            mes.replay_from_store(st.as_ref(), None).unwrap();
            bar.wait();
            let res = mes.start_operation(
                st.as_ref(),
                &op,
                StartOperationInput {
                    station_id: stn,
                    work_order_id: wid.clone(),
                    routing_step_seq: 10,
                    parent_serial: None,
                    started_at: ts(2026, 4, 2, 8, 5, 0),
                    machine_ratio: None,
                },
            );
            (wid, res)
        }));
    }

    let results: Vec<(WorkOrderId, Result<_, ErpError>)> =
        handles.into_iter().map(|h| h.join().unwrap()).collect();
    let ok_count = results.iter().filter(|(_, r)| r.is_ok()).count();
    let conflict_count = results
        .iter()
        .filter(|(_, r)| matches!(r, Err(ErpError::ConcurrencyConflict { .. })))
        .count();
    assert_eq!(ok_count, 1, "exactly 1 concurrent start_operation may claim STN-1: {results:?}");
    assert_eq!(conflict_count, 1, "losing thread must get ConcurrencyConflict: {results:?}");

    let mut replayed = MesEngine::new("mes-stn-race-verify");
    replayed.replay_from_store(store.as_ref(), None).unwrap();
    let running: Vec<&WorkOrderId> = replayed
        .executions()
        .values()
        .filter(|ex| ex.station_id == stn_id && ex.status == OperationExecutionStatus::Running)
        .map(|ex| &ex.work_order_id)
        .collect();
    assert_eq!(
        running.len(),
        1,
        "STN-1 must have strictly 1 Running operation after concurrent starts, got {running:?}"
    );
    let winner = running[0].clone();
    let loser = if winner == wo1_id { wo2_id.clone() } else { wo1_id.clone() };

    // 2) Pause the winner, then race resume_operation(winner) vs start_operation(loser) on STN-1!
    replayed
        .pause_operation(
            store.as_ref(),
            &operator,
            PauseOperationInput {
                work_order_id: winner.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                paused_at: ts(2026, 4, 2, 8, 10, 0),
                reason: "Tool check".into(),
                category: bomcad_mes::DowntimeCategory::ToolingChange,
                reason_code: None,
                report_breakdown: false,
            },
        )
        .unwrap();

    let bar2 = Arc::new(Barrier::new(2));
    let st_a = store.clone();
    let bar_a = bar2.clone();
    let op_a = operator.clone();
    let win_a = winner.clone();
    let t_resume = std::thread::spawn(move || {
        let mut mes = MesEngine::new("mes-race-resume");
        mes.replay_from_store(st_a.as_ref(), None).unwrap();
        bar_a.wait();
        mes.resume_operation(
            st_a.as_ref(),
            &op_a,
            ResumeOperationInput {
                work_order_id: win_a,
                routing_step_seq: 10,
                parent_serial: None,
                resumed_at: ts(2026, 4, 2, 8, 15, 0),
            },
        )
    });

    let st_b = store.clone();
    let bar_b = bar2.clone();
    let op_b = operator.clone();
    let stn_b = stn_id.clone();
    let lose_b = loser.clone();
    let t_start = std::thread::spawn(move || {
        let mut mes = MesEngine::new("mes-race-start-2");
        mes.replay_from_store(st_b.as_ref(), None).unwrap();
        bar_b.wait();
        mes.start_operation(
            st_b.as_ref(),
            &op_b,
            StartOperationInput {
                station_id: stn_b,
                work_order_id: lose_b,
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 4, 2, 8, 15, 0),
                machine_ratio: None,
            },
        )
    });

    let r_res = t_resume.join().unwrap();
    let s_res = t_start.join().unwrap();
    assert_eq!(
        usize::from(r_res.is_ok()) + usize::from(s_res.is_ok()),
        1,
        "exactly 1 of concurrent resume_operation and start_operation may claim STN-1"
    );
    assert!(
        matches!(r_res, Err(ErpError::ConcurrencyConflict { .. }))
            || matches!(s_res, Err(ErpError::ConcurrencyConflict { .. }))
    );

    let mut replayed2 = MesEngine::new("mes-stn-race-verify-2");
    replayed2.replay_from_store(store.as_ref(), None).unwrap();
    let running2: Vec<&WorkOrderId> = replayed2
        .executions()
        .values()
        .filter(|ex| ex.station_id == stn_id && ex.status == OperationExecutionStatus::Running)
        .map(|ex| &ex.work_order_id)
        .collect();
    assert_eq!(
        running2.len(),
        1,
        "STN-1 must have strictly 1 Running operation after concurrent resume vs start, got {running2:?}"
    );
}

#[test]
fn regression_rt3_p3_p0_01_and_p0_06_mes_decimal_overflow_and_qa_ncr_plan_guards() {
    use bomcad_ops::{WorkOrder, WorkOrderStatus};
    use bomcad_quality::PhysicalMeasurement;
    let dec = |s: &str| s.parse::<Decimal>().unwrap();

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("mes-admin");
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let mut mes = MesEngine::new("mes-p3-guard");
    let mut qe = QualityEngine::new("qm-p3-guard");

    let wc = WorkCenterId::new("WC-ASSY-1");
    let stn_id = StationId::new("STN-P3-1");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            stn_id.clone(),
            company.clone(),
            plant.clone(),
            wc.clone(),
            "Assy 1",
            true,
        ),
    )
    .unwrap();
    mes.station_login(&store, &admin, &stn_id, ts(2026, 6, 1, 8, 0, 0))
        .unwrap();

    let rtg = Routing {
        id: RoutingId::new("RTG-P3-CRIT"),
        part_id: PartId::new("PART-CRITICAL"),
        revision: Revision::new("A"),
        plant: plant.clone(),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: wc.clone(),
                description: "Step 10".into(),
                setup_minutes: dec("5"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: wc.clone(),
                description: "Step 20".into(),
                setup_minutes: dec("5"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let wo = WorkOrder {
        id: WorkOrderId::new("WO-P3-1"),
        company: company.clone(),
        plant: plant.clone(),
        part_id: PartId::new("PART-CRITICAL"),
        revision: Revision::new("A"),
        planned_qty: Qty::new(dec("2"), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: rtg.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("100.00"),
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 10),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        transfers: Vec::new(),
        ownership: bomcad_ops::ExecutionOwnership::Native,
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };
    mes.register_work_order(&store, &admin, wo, Some(rtg)).unwrap();

    // Reject an out-of-range machine ratio when the operation starts.
    let ratio_err = mes
        .start_operation(
            &store,
            &admin,
            StartOperationInput {
                station_id: stn_id.clone(),
                work_order_id: WorkOrderId::new("WO-P3-1"),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 6, 1, 8, 5, 0),
                machine_ratio: Some(Decimal::MAX),
            },
        )
        .expect_err("Decimal::MAX machine_ratio must be rejected without panic");
    assert!(matches!(ratio_err, ErpError::Validation(_)));

    // Start cleanly with valid ratio, then attempt complete with good_qty=Decimal::MAX, scrap_qty=1.
    mes.start_operation(
        &store,
        &admin,
        StartOperationInput {
            station_id: stn_id.clone(),
            work_order_id: WorkOrderId::new("WO-P3-1"),
            routing_step_seq: 10,
            parent_serial: None,
            started_at: ts(2026, 6, 1, 8, 5, 0),
            machine_ratio: Some(Decimal::ONE),
        },
    )
    .unwrap();
    let complete_err = mes
        .complete_operation(
            &store,
            &admin,
            CompleteOperationInput {
                work_order_id: WorkOrderId::new("WO-P3-1"),
                routing_step_seq: 10,
                parent_serial: None,
                completed_at: ts(2026, 6, 1, 8, 10, 0),
                good_qty: Decimal::MAX,
                scrap_qty: Decimal::ONE,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            },
        )
        .expect_err("good_qty=Decimal::MAX + scrap_qty=1 must return Validation error, never panic");
    assert!(matches!(complete_err, ErpError::Validation(_)));

    // Register strict plan for PART-CRITICAL and loose plan for OTHER-BRACKET.
    let crit_plan = InspectionPlan {
        id: InspectionPlanId::new("QP-MES-PART-CRITICAL"),
        part_id: PartId::new("PART-CRITICAL"),
        revision: Revision::new("A"),
        stage: InspectionStage::InProcess,
        title: "Critical Bore Plan".into(),
        characteristics: vec![Characteristic::bilateral(
            "CH-BORE",
            "Critical Bore (mm)",
            dec("50.00"),
            dec("-0.05"),
            dec("0.05"),
            Unit::Mm,
        )],
        required_digital_checks: vec![],
        atex_certificate_ref: None,
    };
    let loose_other_plan = InspectionPlan {
        id: InspectionPlanId::new("QP-MES-LOOSE-OTHER"),
        part_id: PartId::new("OTHER-BRACKET"),
        revision: Revision::new("A"),
        stage: InspectionStage::InProcess,
        title: "Loose Other Bracket Plan".into(),
        characteristics: vec![Characteristic::bilateral(
            "CH-LOOSE",
            "Loose Bracket Dim (mm)",
            dec("500.0"),
            dec("-500.0"),
            dec("500.0"),
            Unit::Mm,
        )],
        required_digital_checks: vec![],
        atex_certificate_ref: None,
    };
    qe.register_plan(crit_plan).unwrap();
    qe.register_plan(loose_other_plan).unwrap();

    // (b) Submitting another part's InspectionPlan MUST be rejected with Validation error!
    let wrong_plan_err = mes
        .record_station_measurement(
            &store,
            &mut qe,
            &admin,
            StationMeasurementInput {
                inspection_id: "INSP-WRONG-PLAN".into(),
                station_id: stn_id.clone(),
                work_order_id: WorkOrderId::new("WO-P3-1"),
                routing_step_seq: 10,
                parent_serial: None,
                plan_id: InspectionPlanId::new("QP-MES-LOOSE-OTHER"),
                lot_id: None,
                storage_location: StorageLocation::new("WIP1"),
                affected_qty: Qty::new(Decimal::ONE, Unit::Ea),
                measured_at: ts(2026, 6, 1, 8, 12, 0),
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "CH-LOOSE".into(),
                    sample_no: 1,
                    measured: Qty::new(dec("999.0"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: None,
                    notes: None,
                }],
                digital_checks: vec![],
                next_step_seq: Some(20),
                git_commit: None,
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .expect_err("another part's InspectionPlan must be rejected");
    assert!(matches!(wrong_plan_err, ErpError::Validation(_)));

    // (a) Fail QA on step 10 (parent_serial=None) -> BlockedByNcr active!
    let fail_out = mes
        .record_station_measurement(
            &store,
            &mut qe,
            &admin,
            StationMeasurementInput {
                inspection_id: "INSP-FAIL-10".into(),
                station_id: stn_id.clone(),
                work_order_id: WorkOrderId::new("WO-P3-1"),
                routing_step_seq: 10,
                parent_serial: None,
                plan_id: InspectionPlanId::new("QP-MES-PART-CRITICAL"),
                lot_id: None,
                storage_location: StorageLocation::new("WIP1"),
                affected_qty: Qty::new(Decimal::ONE, Unit::Ea),
                measured_at: ts(2026, 6, 1, 8, 15, 0),
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "CH-BORE".into(),
                    sample_no: 1,
                    measured: Qty::new(dec("55.00"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: None,
                    notes: None,
                }],
                digital_checks: vec![],
                next_step_seq: Some(20),
                git_commit: None,
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .unwrap();
    assert_eq!(fail_out.verdict, InspectionVerdict::Fail);
    assert!(matches!(fail_out.gate, OperationGate::BlockedByNcr(_)));

    // Passing QA on downstream step 20 (parent_serial=None) MUST be rejected by step 10 NCR gate!
    let step20_err = mes
        .record_station_measurement(
            &store,
            &mut qe,
            &admin,
            StationMeasurementInput {
                inspection_id: "INSP-BYPASS-20".into(),
                station_id: stn_id.clone(),
                work_order_id: WorkOrderId::new("WO-P3-1"),
                routing_step_seq: 20,
                parent_serial: None,
                plan_id: InspectionPlanId::new("QP-MES-PART-CRITICAL"),
                lot_id: None,
                storage_location: StorageLocation::new("WIP1"),
                affected_qty: Qty::new(Decimal::ONE, Unit::Ea),
                measured_at: ts(2026, 6, 1, 8, 20, 0),
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "CH-BORE".into(),
                    sample_no: 1,
                    measured: Qty::new(dec("50.00"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: None,
                    notes: None,
                }],
                digital_checks: vec![],
                next_step_seq: None,
                git_commit: None,
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .expect_err("downstream step 20 must be blocked by step 10 NCR lock");
    assert!(matches!(step20_err, ErpError::Validation(_)));

    // Passing QA on step 10 with parent_serial=Some("SN-1") MUST ALSO be blocked by WO-level NCR gate!
    let serial_err = mes
        .record_station_measurement(
            &store,
            &mut qe,
            &admin,
            StationMeasurementInput {
                inspection_id: "INSP-BYPASS-SN".into(),
                station_id: stn_id,
                work_order_id: WorkOrderId::new("WO-P3-1"),
                routing_step_seq: 10,
                parent_serial: Some(SerialNo::new("SN-1")),
                plan_id: InspectionPlanId::new("QP-MES-PART-CRITICAL"),
                lot_id: None,
                storage_location: StorageLocation::new("WIP1"),
                affected_qty: Qty::new(Decimal::ONE, Unit::Ea),
                measured_at: ts(2026, 6, 1, 8, 21, 0),
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "CH-BORE".into(),
                    sample_no: 1,
                    measured: Qty::new(dec("50.00"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: None,
                    notes: None,
                }],
                digital_checks: vec![],
                next_step_seq: Some(20),
                git_commit: None,
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: None,
                source_inventory_account: None,
            },
        )
        .expect_err("serialized step 10 must be blocked by WO-level NCR lock");
    assert!(matches!(serial_err, ErpError::Validation(_)));
}

#[test]
fn regression_rt3_p4_p0_04_cross_station_occ_and_atomic_qa_failure_commit() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let operator = shop_operator("op-rt3-p4", "US-01");
    let inspector = qa_inspector("qa-rt3-p4");
    let (mut ops, mut quality, _sub_rtg, main_rtg) = setup_ops_and_quality();

    let stn_asm_1 = StationId::new("STN-ASM-1");
    let stn_asm_2 = StationId::new("STN-ASM-2");
    let stn_test_1 = StationId::new("STN-TEST-1");
    let wo_id = WorkOrderId::new("WO-RT3-P4-04");
    let sn = SerialNo::new("SN-RT3-P4-01");

    let mut setup = MesEngine::new("mes-setup");
    setup
        .register_station(
            &store,
            &admin,
            MesStation::new(stn_asm_1.clone(), "US01", "US-01", "WC-ASSY-01", "Asm 1", true),
        )
        .unwrap();
    setup
        .register_station(
            &store,
            &admin,
            MesStation::new(stn_asm_2.clone(), "US01", "US-01", "WC-ASSY-01", "Asm 2", true),
        )
        .unwrap();
    setup
        .register_station(
            &store,
            &admin,
            MesStation::new(stn_test_1.clone(), "US01", "US-01", "WC-TEST-01", "Test 1", true),
        )
        .unwrap();
    for stn in [&stn_asm_1, &stn_asm_2, &stn_test_1] {
        setup
            .station_login(&store, &operator, stn, ts(2026, 4, 2, 8, 0, 0))
            .unwrap();
    }

    let wo = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    setup
        .register_work_order(&store, &admin, wo, Some(main_rtg))
        .unwrap();

    // (1) Cross-station OCC split-brain: two replayed instances starting the SAME (WO, SN, step 10)
    //     on sibling stations STN-ASM-1 and STN-ASM-2 -> second MUST fail with ConcurrencyConflict
    //     and only 1 mes.operation_started may be persisted!
    let mut eng_1 = MesEngine::new("mes-asm-1");
    eng_1.replay_from_store(&store, None).unwrap();
    let mut eng_2 = MesEngine::new("mes-asm-2");
    eng_2.replay_from_store(&store, None).unwrap();

    eng_1
        .start_operation(
            &store,
            &operator,
            StartOperationInput {
                station_id: stn_asm_1.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: Some(sn.clone()),
                started_at: ts(2026, 4, 2, 8, 5, 0),
                machine_ratio: None,
            },
        )
        .expect("first station start_operation succeeds");

    let dup_err = eng_2
        .start_operation(
            &store,
            &operator,
            StartOperationInput {
                station_id: stn_asm_2,
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: Some(sn.clone()),
                started_at: ts(2026, 4, 2, 8, 5, 1),
                machine_ratio: None,
            },
        )
        .expect_err("sibling station duplicate start_operation must fail with ConcurrencyConflict");
    assert!(
        matches!(dup_err, ErpError::ConcurrencyConflict { .. }),
        "expected ConcurrencyConflict, got {dup_err:?}"
    );
    let started_step10 = store
        .query(&EventFilter {
            event_type: Some("mes.operation_started".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        started_step10.len(),
        1,
        "must persist strictly 1 mes.operation_started for step 10"
    );

    // (2) Post-NCR cross-station step start: replay eng_qa and eng_step20 BEFORE QA fail.
    //     eng_qa fails step 10 at STN-ASM-1 -> BlockedByNcr; eng_step20 trying to start step 20
    //     at STN-TEST-1 MUST fail with ConcurrencyConflict (and 0 step-20 events persisted).
    let mut eng_qa = MesEngine::new("mes-qa");
    eng_qa.replay_from_store(&store, None).unwrap();
    let mut eng_step20 = MesEngine::new("mes-step20");
    eng_step20.replay_from_store(&store, None).unwrap();

    let qa_fail = eng_qa
        .record_station_measurement(
            &store,
            &mut quality,
            &inspector,
            StationMeasurementInput {
                inspection_id: "INSP-RT3-P4-FAIL-1".into(),
                station_id: stn_asm_1.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                next_step_seq: Some(20),
                plan_id: InspectionPlanId::new("IP-REEL-OP10"),
                parent_serial: Some(sn.clone()),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 10, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![
                    // BORE-DEPTH nominal 25.00 +/- 0.15 -> 30.00 fails!
                    caliper_measurement_mm("BORE-DEPTH", 1, Decimal::from(30), "CAL-1"),
                    torque_measurement_nm("COVER-TORQUE", 1, Decimal::new(125, 1), "TRQ-1"),
                ],
                digital_checks: vec![],
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: Some(Decimal::from(350)),
                source_inventory_account: None,
            },
        )
        .expect("QA failure on step 10 succeeds and locks WO");
    assert_eq!(qa_fail.verdict, InspectionVerdict::Fail);
    assert!(matches!(qa_fail.gate, OperationGate::BlockedByNcr(_)));

    let post_ncr_err = eng_step20
        .start_operation(
            &store,
            &operator,
            StartOperationInput {
                station_id: stn_test_1,
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: Some(sn.clone()),
                started_at: ts(2026, 4, 2, 8, 11, 0),
                machine_ratio: None,
            },
        )
        .expect_err("stale start_operation for step 20 after step 10 NCR lock must fail with ConcurrencyConflict");
    assert!(
        matches!(post_ncr_err, ErpError::ConcurrencyConflict { .. }),
        "expected ConcurrencyConflict, got {post_ncr_err:?}"
    );
    let all_started = store
        .query(&EventFilter {
            event_type: Some("mes.operation_started".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        all_started.len(),
        1,
        "no step 20 mes.operation_started may be persisted after step 10 NCR lock"
    );

    // (3) Atomic QA failure commit: when a concurrent mes.operation_paused commits before
    //     record_station_measurement's atomic append_expected, record_station_measurement MUST
    //     fail with ConcurrencyConflict while leaving ZERO orphaned qm.inspection_recorded and
    //     ZERO orphaned ncr.opened events in EventStore (and leaving `quality` unmutated)!
    let store3 = InMemoryEventStore::new();
    let (mut ops3, mut quality3, _, main_rtg3) = setup_ops_and_quality();
    let mut setup3 = MesEngine::new("mes-atomic-setup");
    setup3
        .register_station(
            &store3,
            &admin,
            MesStation::new(stn_asm_1.clone(), "US01", "US-01", "WC-ASSY-01", "Asm 1", true),
        )
        .unwrap();
    setup3
        .station_login(&store3, &operator, &stn_asm_1, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();
    let wo3_id = WorkOrderId::new("WO-RT3-P4-ATOMIC");
    let wo3 = ops3
        .create_work_order(
            &store3,
            &admin,
            CreateWorkOrderInput {
                id: wo3_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg3.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    setup3
        .register_work_order(&store3, &admin, wo3, Some(main_rtg3))
        .unwrap();
    setup3
        .start_operation(
            &store3,
            &operator,
            StartOperationInput {
                station_id: stn_asm_1.clone(),
                work_order_id: wo3_id.clone(),
                routing_step_seq: 10,
                parent_serial: Some(sn.clone()),
                started_at: ts(2026, 4, 2, 8, 5, 0),
                machine_ratio: None,
            },
        )
        .unwrap();

    // Two concurrently replayed engines: eng_pause pauses WO-3 before eng_qa commits QA fail.
    let mut eng_pause = MesEngine::new("mes-pause");
    eng_pause.replay_from_store(&store3, None).unwrap();
    let mut eng_qa3 = MesEngine::new("mes-qa-stale");
    eng_qa3.replay_from_store(&store3, None).unwrap();

    // Inject concurrent pause between replay and QA fail (even if injected right before append_expected,
    // StagingEventStore ensures 0 QM/NCR events touch store3 before append_expected).
    eng_pause
        .pause_operation(
            &store3,
            &operator,
            PauseOperationInput {
                work_order_id: wo3_id.clone(),
                routing_step_seq: 10,
                parent_serial: Some(sn.clone()),
                paused_at: ts(2026, 4, 2, 8, 8, 0),
                reason: "Concurrent operator pause".into(),
                category: bomcad_mes::DowntimeCategory::OtherUnplanned,
                reason_code: None,
                report_breakdown: false,
            },
        )
        .unwrap();

    let qa_conflict = eng_qa3
        .record_station_measurement(
            &store3,
            &mut quality3,
            &inspector,
            StationMeasurementInput {
                inspection_id: "INSP-ATOMIC-ORPHAN-CHECK".into(),
                station_id: stn_asm_1,
                work_order_id: wo3_id.clone(),
                routing_step_seq: 10,
                next_step_seq: Some(20),
                plan_id: InspectionPlanId::new("IP-REEL-OP10"),
                parent_serial: Some(sn),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 10, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![
                    caliper_measurement_mm("BORE-DEPTH", 1, Decimal::from(30), "CAL-1"),
                    torque_measurement_nm("COVER-TORQUE", 1, Decimal::new(125, 1), "TRQ-1"),
                ],
                digital_checks: vec![],
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: Some(Decimal::from(350)),
                source_inventory_account: None,
            },
        )
        .expect_err("stale QA fail after concurrent pause must fail with ConcurrencyConflict");
    assert!(
        matches!(qa_conflict, ErpError::ConcurrencyConflict { .. }),
        "expected ConcurrencyConflict, got {qa_conflict:?}"
    );

    let qm_events = store3
        .query(&EventFilter {
            event_type: Some("qm.inspection_recorded".into()),
            ..Default::default()
        })
        .unwrap();
    let ncr_events = store3
        .query(&EventFilter {
            event_type: Some("ncr.opened".into()),
            ..Default::default()
        })
        .unwrap();
    let lock_events = store3
        .query(&EventFilter {
            event_type: Some("mes.qa_failed_ncr_locked".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(qm_events.len(), 0, "must leave 0 orphaned qm.inspection_recorded events");
    assert_eq!(ncr_events.len(), 0, "must leave 0 orphaned ncr.opened events");
    assert_eq!(lock_events.len(), 0, "must leave 0 mes.qa_failed_ncr_locked events");
    assert!(
        quality3.inspections().is_empty() && quality3.ncrs().is_empty(),
        "in-memory QualityEngine must remain unmutated on ConcurrencyConflict"
    );

    // (4) Also prove via an intercepting EventStore that `record_station_measurement` NEVER calls
    //     `store.append` directly and handles a concurrent write injected right at `append_expected`
    //     atomically with 0 orphaned `qm.inspection_recorded` / `ncr.opened` events!
    struct MidFlightRejectStore {
        inner: InMemoryEventStore,
        direct_append_calls: std::sync::atomic::AtomicUsize,
    }
    impl EventStore for MidFlightRejectStore {
        fn append(&self, events: &[bomcad_erp_core::EventEnvelope]) -> bomcad_erp_core::ErpResult<Vec<bomcad_erp_core::EventEnvelope>> {
            self.direct_append_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.append(events)
        }
        fn append_expected(
            &self,
            aggregate_type: &str,
            aggregate_id: &str,
            expected_version: u64,
            events: &[bomcad_erp_core::EventEnvelope],
        ) -> bomcad_erp_core::ErpResult<Vec<bomcad_erp_core::EventEnvelope>> {
            // Simulate a concurrent MES event committing right before this atomic batch!
            let injected = bomcad_erp_core::EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                "op-interloper",
                "mes-interloper",
                aggregate_type,
                aggregate_id,
                "mes.operation_paused",
                serde_json::json!({}),
            );
            self.inner.append(&[injected])?;
            self.inner
                .append_expected(aggregate_type, aggregate_id, expected_version, events)
        }
        fn query(&self, filter: &EventFilter) -> bomcad_erp_core::ErpResult<Vec<bomcad_erp_core::EventEnvelope>> {
            self.inner.query(filter)
        }
        fn get(&self, id: bomcad_erp_core::EventId) -> bomcad_erp_core::ErpResult<Option<bomcad_erp_core::EventEnvelope>> {
            self.inner.get(id)
        }
        fn latest_seq(&self) -> bomcad_erp_core::ErpResult<u64> {
            self.inner.latest_seq()
        }
        fn save_checkpoint(&self, cp: &bomcad_erp_core::Checkpoint) -> bomcad_erp_core::ErpResult<()> {
            self.inner.save_checkpoint(cp)
        }
        fn latest_checkpoint(&self, company: &CompanyCode) -> bomcad_erp_core::ErpResult<Option<bomcad_erp_core::Checkpoint>> {
            self.inner.latest_checkpoint(company)
        }
    }

    let intercept = MidFlightRejectStore {
        inner: InMemoryEventStore::new(),
        direct_append_calls: std::sync::atomic::AtomicUsize::new(0),
    };
    let (mut ops4, mut quality4, _, main_rtg4) = setup_ops_and_quality();
    let mut mes4 = MesEngine::new("mes-midflight");
    let stn_mid = StationId::new("STN-MID-1");
    mes4.register_station(
        &intercept.inner,
        &admin,
        MesStation::new(stn_mid.clone(), "US01", "US-01", "WC-ASSY-01", "Mid 1", true),
    )
    .unwrap();
    mes4.station_login(&intercept.inner, &operator, &stn_mid, ts(2026, 4, 2, 8, 0, 0))
        .unwrap();
    let wo4_id = WorkOrderId::new("WO-RT3-P4-MIDFLIGHT");
    let wo4 = ops4
        .create_work_order(
            &intercept.inner,
            &admin,
            CreateWorkOrderInput {
                id: wo4_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(1),
                routing_id: main_rtg4.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(350)),
                planned_start: d(2026, 4, 2),
                planned_due: d(2026, 4, 5),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap()
        .order;
    mes4.register_work_order(&intercept.inner, &admin, wo4, Some(main_rtg4))
        .unwrap();
    mes4.start_operation(
        &intercept.inner,
        &operator,
        StartOperationInput {
            station_id: stn_mid.clone(),
            work_order_id: wo4_id.clone(),
            routing_step_seq: 10,
            parent_serial: Some(SerialNo::new("SN-MID-1")),
            started_at: ts(2026, 4, 2, 8, 5, 0),
            machine_ratio: None,
        },
    )
    .unwrap();

    let mid_err = mes4
        .record_station_measurement(
            &intercept,
            &mut quality4,
            &inspector,
            StationMeasurementInput {
                inspection_id: "INSP-MIDFLIGHT-FAIL".into(),
                station_id: stn_mid,
                work_order_id: wo4_id,
                routing_step_seq: 10,
                next_step_seq: Some(20),
                plan_id: InspectionPlanId::new("IP-REEL-OP10"),
                parent_serial: Some(SerialNo::new("SN-MID-1")),
                lot_id: None,
                measured_at: ts(2026, 4, 2, 8, 10, 0),
                storage_location: StorageLocation::new("WIP"),
                affected_qty: Qty::each(1),
                git_commit: None,
                measurements: vec![
                    caliper_measurement_mm("BORE-DEPTH", 1, Decimal::from(30), "CAL-1"),
                    torque_measurement_nm("COVER-TORQUE", 1, Decimal::new(125, 1), "TRQ-1"),
                ],
                digital_checks: vec![],
                fail_severity: Some(NcrSeverity::Critical),
                ncr_id_override: None,
                unit_cost_override: Some(Decimal::from(350)),
                source_inventory_account: None,
            },
        )
        .expect_err("mid-flight concurrent pause must fail with ConcurrencyConflict");
    assert!(matches!(mid_err, ErpError::ConcurrencyConflict { .. }));
    assert_eq!(
        intercept
            .direct_append_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "record_station_measurement must NEVER call store.append outside atomic append_expected"
    );
    assert_eq!(
        intercept
            .inner
            .query(&EventFilter {
                event_type: Some("qm.inspection_recorded".into()),
                ..Default::default()
            })
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        intercept
            .inner
            .query(&EventFilter {
                event_type: Some("ncr.opened".into()),
                ..Default::default()
            })
            .unwrap()
            .len(),
        0
    );
    assert!(quality4.inspections().is_empty() && quality4.ncrs().is_empty());
}

#[test]
fn rt4_p3_p0_05_cross_tenant_genealogy_as_built_and_routing_isolation() {
    let store = InMemoryEventStore::new();
    let admin_us = Actor {
        id: "op-us".into(),
        display_name: "US Operator".into(),
        roles: vec![Role::ShopFloorOperator],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let admin_de = Actor {
        id: "op-de".into(),
        display_name: "DE Operator".into(),
        roles: vec![Role::ShopFloorOperator],
        allowed_companies: vec![CompanyCode::new("DE01")],
        allowed_plants: vec![PlantId::new("DE-01")],
    };

    let mut mes = MesEngine::new("mes-p3-tenant-iso");
    let stn_us = StationId::new("STN-US-ISO");
    let stn_de = StationId::new("STN-DE-ISO");
    mes.register_station(
        &store,
        &admin_us,
        MesStation::new(stn_us.clone(), "US01", "US-01", "WC-US-1", "US Cell", true),
    )
    .unwrap();
    mes.register_station(
        &store,
        &admin_de,
        MesStation::new(stn_de.clone(), "DE01", "DE-01", "WC-DE-1", "DE Cell", true),
    )
    .unwrap();
    mes.station_login(&store, &admin_us, &stn_us, ts(2026, 5, 1, 8, 0, 0))
        .unwrap();
    mes.station_login(&store, &admin_de, &stn_de, ts(2026, 5, 1, 8, 0, 0))
        .unwrap();

    // Both tenants use the SAME RoutingId ("RTG-SHARED") with distinct work centers/steps!
    let shared_rtg_id = RoutingId::new("RTG-SHARED");
    let rtg_us = Routing {
        id: shared_rtg_id.clone(),
        part_id: PartId::new("ASSY-US"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-US-1"),
            description: "US Step 10".into(),
            setup_minutes: Decimal::from(5),
            run_minutes_per_unit: Decimal::from(10),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
        }],
    };
    let rtg_de = Routing {
        id: shared_rtg_id.clone(),
        part_id: PartId::new("ASSY-DE"),
        revision: Revision::new("A"),
        plant: PlantId::new("DE-01"),
        operations: vec![RoutingOperation {
            seq: 20,
            work_center_id: WorkCenterId::new("WC-DE-1"),
            description: "DE Step 20".into(),
            setup_minutes: Decimal::from(7),
            run_minutes_per_unit: Decimal::from(15),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
        }],
    };

    let make_wo = |id: &str, co: &str, pl: &str, part: &str, comp_parts: &[&str]| {
        bomcad_ops::WorkOrder {
            id: WorkOrderId::new(id),
            company: CompanyCode::new(co),
            plant: PlantId::new(pl),
            part_id: PartId::new(part),
            revision: Revision::new("A"),
            planned_qty: Qty::each(1),
            completed_qty: Decimal::ZERO,
            scrapped_qty: Decimal::ZERO,
            status: bomcad_ops::WorkOrderStatus::Released,
            routing_id: shared_rtg_id.clone(),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Decimal::from(100),
            planned_start: d(2026, 5, 1),
            planned_due: d(2026, 5, 5),
            actual_start: None,
            actual_finish: None,
            git_commit: None,
            reservations: comp_parts
                .iter()
                .map(|p| ComponentReservation {
                    part_id: PartId::new(*p),
                    required_qty: Qty::each(1),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(10),
                    storage_location: StorageLocation::new("WIP"),
                    backflush: false,
                })
                .collect(),
            confirmations: Vec::new(),
            transfers: Vec::new(),
            ownership: bomcad_ops::ExecutionOwnership::Native,
            wip_material_cost: Decimal::ZERO,
            wip_labor_cost: Decimal::ZERO,
            wip_machine_cost: Decimal::ZERO,
            wip_scrapped_cost: Decimal::ZERO,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        }
    };

    let wo_us_sub = make_wo("WO-US-SUB", "US01", "US-01", "SUB-ASSY", &["SECRET-CHIP-US"]);
    let wo_us_top = make_wo("WO-US-TOP", "US01", "US-01", "ASSY-US", &["SUB-ASSY"]);
    let wo_de_top = make_wo("WO-DE-TOP", "DE01", "DE-01", "ASSY-DE", &["SUB-ASSY", "SECRET-CHIP-US"]);

    mes.register_work_order(&store, &admin_us, wo_us_sub, Some(rtg_us.clone()))
        .unwrap();
    mes.register_work_order(&store, &admin_us, wo_us_top, Some(rtg_us))
        .unwrap();
    // Tenant B registers its WO with the SAME RoutingId -> MUST NOT overwrite Tenant A's routing!
    mes.register_work_order(&store, &admin_de, wo_de_top, Some(rtg_de))
        .unwrap();

    // Verify Tenant A's routing is intact by starting US step 10 after DE registered RTG-SHARED.
    let shared_parent_sn = SerialNo::new("SN-SHARED-001");
    let shared_sub_sn = SerialNo::new("SUB-SHARED-001");
    let shared_chip_sn = SerialNo::new("CHIP-SHARED-001");

    mes.start_operation(
        &store,
        &admin_us,
        StartOperationInput {
            station_id: stn_us.clone(),
            work_order_id: WorkOrderId::new("WO-US-TOP"),
            routing_step_seq: 10,
            parent_serial: Some(shared_parent_sn.clone()),
            started_at: ts(2026, 5, 1, 8, 5, 0),
            machine_ratio: None,
        },
    )
    .expect("Tenant A routing must remain isolated after Tenant B registers same RoutingId");

    // Tenant A binds sub-assembly tree: SN-SHARED-001 -> SUB-SHARED-001 -> CHIP-SHARED-001
    mes.bind_component_scan(
        &store,
        &admin_us,
        &WorkOrderId::new("WO-US-SUB"),
        &shared_sub_sn,
        &PartId::new("SECRET-CHIP-US"),
        ChildLotOrSerial::serial(shared_chip_sn.clone()),
        Qty::each(1),
        "US_SECRET_CHIP",
    )
    .unwrap();
    mes.bind_component_scan(
        &store,
        &admin_us,
        &WorkOrderId::new("WO-US-TOP"),
        &shared_parent_sn,
        &PartId::new("SUB-ASSY"),
        ChildLotOrSerial::serial(shared_sub_sn.clone()),
        Qty::each(1),
        "US_SUB_MODULE",
    )
    .unwrap();

    mes.complete_operation(
        &store,
        &admin_us,
        CompleteOperationInput {
            work_order_id: WorkOrderId::new("WO-US-TOP"),
            routing_step_seq: 10,
            parent_serial: Some(shared_parent_sn.clone()),
            completed_at: ts(2026, 5, 1, 8, 20, 0),
            good_qty: Decimal::ONE,
            scrap_qty: Decimal::ZERO,
            actual_setup_minutes_override: None,
            actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
        },
    )
    .unwrap();

    let us_handoff = mes
        .complete_unit_and_export_as_built(
            &store,
            &admin_us,
            CompleteUnitHandoffInput {
                work_order_id: WorkOrderId::new("WO-US-TOP"),
                parent_serial: shared_parent_sn.clone(),
                parent_lot_id: None,
                root_node_id: "US_ROOT".into(),
                root_solid_names: vec!["US_HOUSING".into()],
                assembly_description: "US Assembly".into(),
                completed_at: ts(2026, 5, 1, 8, 25, 0),
            },
        )
        .unwrap()
        .handoff;
    assert_eq!(us_handoff.as_built_root.children.len(), 1);
    assert_eq!(us_handoff.as_built_root.children[0].children.len(), 1);
    assert_eq!(
        us_handoff.as_built_root.children[0].children[0].solid_names,
        vec!["US_SECRET_CHIP".to_string()]
    );

    // Now Tenant B operates on the EXACT SAME parent serial, sub-assembly serial, and child serial!
    mes.start_operation(
        &store,
        &admin_de,
        StartOperationInput {
            station_id: stn_de.clone(),
            work_order_id: WorkOrderId::new("WO-DE-TOP"),
            routing_step_seq: 20,
            parent_serial: Some(shared_parent_sn.clone()),
            started_at: ts(2026, 5, 1, 9, 0, 0),
            machine_ratio: None,
        },
    )
    .unwrap();

    // Must NOT fail with "already frozen" OR "duplicate serial" leaking Tenant A's metadata!
    mes.bind_component_scan(
        &store,
        &admin_de,
        &WorkOrderId::new("WO-DE-TOP"),
        &shared_parent_sn,
        &PartId::new("SUB-ASSY"),
        ChildLotOrSerial::serial(shared_sub_sn.clone()),
        Qty::each(1),
        "DE_SUB_MODULE",
    )
    .expect("Tenant B must not be blocked by Tenant A's frozen serial or bound child serial");
    mes.bind_component_scan(
        &store,
        &admin_de,
        &WorkOrderId::new("WO-DE-TOP"),
        &shared_parent_sn,
        &PartId::new("SECRET-CHIP-US"),
        ChildLotOrSerial::serial(shared_chip_sn.clone()),
        Qty::each(1),
        "DE_OWN_CHIP",
    )
    .expect("Tenant B can bind same child serial in its own tenant");

    mes.complete_operation(
        &store,
        &admin_de,
        CompleteOperationInput {
            work_order_id: WorkOrderId::new("WO-DE-TOP"),
            routing_step_seq: 20,
            parent_serial: Some(shared_parent_sn.clone()),
            completed_at: ts(2026, 5, 1, 9, 20, 0),
            good_qty: Decimal::ONE,
            scrap_qty: Decimal::ZERO,
            actual_setup_minutes_override: None,
            actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
        },
    )
    .unwrap();

    let de_handoff = mes
        .complete_unit_and_export_as_built(
            &store,
            &admin_de,
            CompleteUnitHandoffInput {
                work_order_id: WorkOrderId::new("WO-DE-TOP"),
                parent_serial: shared_parent_sn.clone(),
                parent_lot_id: None,
                root_node_id: "DE_ROOT".into(),
                root_solid_names: vec!["DE_HOUSING".into()],
                assembly_description: "DE Assembly".into(),
                completed_at: ts(2026, 5, 1, 9, 25, 0),
            },
        )
        .expect("Tenant B can freeze same parent serial independently")
        .handoff;

    // Tenant B's As-Built tree MUST NOT expand Tenant A's sub-assembly children!
    assert_eq!(de_handoff.as_built_root.children.len(), 2);
    let de_sub = de_handoff
        .as_built_root
        .children
        .iter()
        .find(|c| c.solid_names == vec!["DE_SUB_MODULE".to_string()])
        .expect("DE sub-module present");
    assert!(
        de_sub.children.is_empty(),
        "Tenant B sub-assembly MUST NOT pull in Tenant A's US_SECRET_CHIP children: {de_sub:?}"
    );

    // Deterministic replay preserves BOTH tenants' frozen handoffs and routings cleanly.
    let mut replayed = MesEngine::new("mes-p3-tenant-replay");
    replayed.replay_from_store(&store, None).unwrap();
    assert_eq!(
        replayed
            .frozen_as_built_for(&CompanyCode::new("US01"), &PlantId::new("US-01"), &shared_parent_sn)
            .unwrap()
            .as_built_root
            .node_id,
        "US_ROOT"
    );
    assert_eq!(
        replayed
            .frozen_as_built_for(&CompanyCode::new("DE01"), &PlantId::new("DE-01"), &shared_parent_sn)
            .unwrap()
            .as_built_root
            .node_id,
        "DE_ROOT"
    );
    assert_eq!(replayed.all_frozen_as_built().len(), 2);
    assert_eq!(
        replayed
            .routing_for(&CompanyCode::new("US01"), &PlantId::new("US-01"), &shared_rtg_id)
            .unwrap()
            .operations[0]
            .seq,
        10
    );
    assert_eq!(
        replayed
            .routing_for(&CompanyCode::new("DE01"), &PlantId::new("DE-01"), &shared_rtg_id)
            .unwrap()
            .operations[0]
            .seq,
        20
    );
}

#[test]
fn rt4_p3_p1_01_replay_guard_parity_and_checked_handoff_totals() {
    use bomcad_erp_core::EventEnvelope;
    use bomcad_quality::NcrId;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let mut mes = MesEngine::new("mes-p3-replay");
    let stn = StationId::new("STN-RPL-P3");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(stn.clone(), "US01", "US-01", "WC-RPL", "Replay Cell", true),
    )
    .unwrap();
    mes.station_login(&store, &admin, &stn, ts(2026, 5, 2, 8, 0, 0))
        .unwrap();

    let rtg = Routing {
        id: RoutingId::new("RTG-RPL-P3"),
        part_id: PartId::new("PART-RPL"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-RPL"),
                description: "Op 10".into(),
                setup_minutes: Decimal::from(5),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-RPL"),
                description: "Op 20".into(),
                setup_minutes: Decimal::from(5),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let wo = bomcad_ops::WorkOrder {
        id: WorkOrderId::new("WO-RPL-P3"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("PART-RPL"),
        revision: Revision::new("A"),
        planned_qty: Qty::each(1),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: bomcad_ops::WorkOrderStatus::Released,
        routing_id: rtg.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: Decimal::from(100),
        planned_start: d(2026, 5, 2),
        planned_due: d(2026, 5, 5),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        transfers: Vec::new(),
        ownership: bomcad_ops::ExecutionOwnership::Native,
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };
    mes.register_work_order(&store, &admin, wo, Some(rtg))
        .unwrap();

    let sn = SerialNo::new("SN-RPL-P3");
    let start_out = mes
        .start_operation(
            &store,
            &admin,
            StartOperationInput {
                station_id: stn.clone(),
                work_order_id: WorkOrderId::new("WO-RPL-P3"),
                routing_step_seq: 10,
                parent_serial: Some(sn.clone()),
                started_at: ts(2026, 5, 2, 8, 10, 0),
                machine_ratio: None,
            },
        )
        .unwrap();
    let key10 = ExecutionKey::new(WorkOrderId::new("WO-RPL-P3"), Some(sn.clone()), 10);
    let key20 = ExecutionKey::new(WorkOrderId::new("WO-RPL-P3"), Some(sn.clone()), 20);

    let inject = |event_type: &str, payload: serde_json::Value, sec: u32| {
        let ev = EventEnvelope::new(
            CompanyCode::new("US01"),
            Some(PlantId::new("US-01")),
            "attacker",
            "forged",
            "mes",
            "mes_plant:US01:US-01",
            event_type,
            payload,
        )
        .with_occurred_at(ts(2026, 5, 2, 9, 0, sec));
        store.append(&[ev]).unwrap();
    };

    // 1. Tampered mes.operation_paused: paused_at < started_at AND negative minutes -> ignored!
    inject(
        "mes.operation_paused",
        serde_json::json!({
            "key": key10,
            "station_id": stn,
            "paused_at": ts(2026, 5, 2, 8, 5, 0),
            "reason": "backdated",
            "actual_labor_minutes": "5",
            "actual_machine_minutes": "5"
        }),
        1,
    );
    inject(
        "mes.operation_paused",
        serde_json::json!({
            "key": key10,
            "station_id": stn,
            "paused_at": ts(2026, 5, 2, 8, 15, 0),
            "reason": "negative minutes",
            "actual_labor_minutes": "-5",
            "actual_machine_minutes": "5"
        }),
        2,
    );

    // 2. Tampered mes.operation_completed: negative good_qty, wrong status, missing completed_at -> ignored!
    let mut bad_comp = start_out.execution.clone();
    bad_comp.status = OperationExecutionStatus::Completed;
    bad_comp.completed_at = Some(ts(2026, 5, 2, 8, 20, 0));
    bad_comp.good_qty = Decimal::from(-1);
    bad_comp.intervals[0].ended_at = Some(ts(2026, 5, 2, 8, 20, 0));
    inject("mes.operation_completed", serde_json::json!({ "execution": bad_comp }), 3);

    let mut bad_comp_interval = start_out.execution.clone();
    bad_comp_interval.status = OperationExecutionStatus::Completed;
    bad_comp_interval.completed_at = Some(ts(2026, 5, 2, 8, 20, 0));
    bad_comp_interval.good_qty = Decimal::ONE;
    bad_comp_interval.intervals[0].ended_at = Some(ts(2026, 5, 2, 8, 1, 0)); // ends before started_at
    inject("mes.operation_completed", serde_json::json!({ "execution": bad_comp_interval }), 4);

    // 3. Tampered mes.qa_passed with Pending gate (not Unlocked) -> ignored!
    inject(
        "mes.qa_passed",
        serde_json::json!({
            "key": key10,
            "station_id": stn,
            "inspection_record_id": "INSP-FORGED",
            "gate": OperationGate::Pending,
            "measured_at": ts(2026, 5, 2, 8, 21, 0)
        }),
        5,
    );

    // 4. Tampered mes.qa_failed_ncr_locked: mismatched gate AND updated_execution for nonexistent key20 -> ignored!
    let forged_ncr = NcrId::new("NCR-FORGED-1");
    inject(
        "mes.qa_failed_ncr_locked",
        serde_json::json!({
            "key": key20,
            "station_id": stn,
            "inspection_record_id": "INSP-FORGED-2",
            "ncr_id": forged_ncr,
            "gate": OperationGate::Pending,
            "quarantine_intent": {
                "sap_movement_code": "322",
                "movement_type": "move_to_quarantine",
                "company": "US01",
                "plant": "US-01",
                "storage_location": "WIP",
                "part_id": "PART-RPL",
                "revision": "A",
                "qty": { "value": "1", "unit": "ea" },
                "work_order_id": "WO-RPL-P3",
                "routing_step_seq": 20,
                "ncr_id": "NCR-FORGED-1",
                "reason": "forged",
                "posting_date": "2026-05-02",
                "movement_request": MovementRequest::move_to_quarantine(
                    CompanyCode::new("US01"),
                    PlantId::new("US-01"),
                    StorageLocation::new("WIP"),
                    PartId::new("PART-RPL"),
                    Qty::each(1),
                    d(2026, 5, 2),
                    "NCR-FORGED-1",
                )
            },
            "measured_at": ts(2026, 5, 2, 8, 22, 0),
            "updated_execution": null,
            "pre_lock_status": null
        }),
        6,
    );

    // 5. Tampered mes.as_built_frozen while step 10 is still Running -> ignored!
    inject(
        "mes.as_built_frozen",
        serde_json::json!({
            "handoff": {
                "work_order_id": "WO-RPL-P3",
                "company": "US01",
                "plant": "US-01",
                "parent_serial": "SN-RPL-P3",
                "part_id": "PART-RPL",
                "revision": "A",
                "as_built_root": {
                    "node_id": "ROOT",
                    "solid_names": ["BODY"],
                    "part_id": "PART-RPL",
                    "revision": "A",
                    "description": "Forged",
                    "qty": { "value": "1", "unit": "ea" },
                    "is_wear_part": false,
                    "children": []
                },
                "total_actual_labor_minutes": "10",
                "total_actual_machine_minutes": "10",
                "total_target_minutes": "15",
                "completed_steps": [10],
                "passed_inspection_ids": [],
                "resolved_ncr_ids": [],
                "completed_at": ts(2026, 5, 2, 8, 25, 0),
                "completed_by": "attacker"
            }
        }),
        7,
    );

    // Legitimately pause step 10, then inject backdated mes.operation_resumed (resumed_at < paused_at) -> ignored!
    inject(
        "mes.operation_paused",
        serde_json::json!({
            "key": key10,
            "station_id": stn,
            "paused_at": ts(2026, 5, 2, 8, 20, 0),
            "reason": "legit pause",
            "actual_labor_minutes": "10",
            "actual_machine_minutes": "10"
        }),
        8,
    );
    inject(
        "mes.operation_resumed",
        serde_json::json!({
            "key": key10,
            "station_id": stn,
            "operator_id": "admin",
            "resumed_at": ts(2026, 5, 2, 8, 19, 0)
        }),
        9,
    );

    let mut replayed = MesEngine::new("mes-p3-verify");
    replayed.replay_from_store(&store, None).unwrap();
    let ex10 = replayed.execution(&key10).unwrap();
    assert_eq!(
        ex10.status,
        OperationExecutionStatus::Paused,
        "backdated pause/resume and invalid completion must all be ignored"
    );
    assert!(replayed.operation_gate(&key10).is_none());
    assert!(replayed.operation_gate(&key20).is_none());
    assert!(
        replayed
            .frozen_as_built_for(&CompanyCode::new("US01"), &PlantId::new("US-01"), &sn)
            .is_none(),
        "mes.as_built_frozen must be rejected while operations are not Completed"
    );

    // 6. Decimal overflow in complete_unit_and_export_as_built returns Validation error (zero panics!)
    let store_ovf = InMemoryEventStore::new();
    let mut mes_ovf = MesEngine::new("mes-p3-ovf");
    mes_ovf
        .register_station(
            &store_ovf,
            &admin,
            MesStation::new(stn.clone(), "US01", "US-01", "WC-RPL", "Ovf Cell", true),
        )
        .unwrap();
    mes_ovf
        .station_login(&store_ovf, &admin, &stn, ts(2026, 5, 2, 8, 0, 0))
        .unwrap();
    let rtg_ovf = Routing {
        id: RoutingId::new("RTG-OVF"),
        part_id: PartId::new("PART-OVF"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-RPL"),
                description: "Op 10".into(),
                setup_minutes: Decimal::from(1),
                run_minutes_per_unit: Decimal::from(1),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-RPL"),
                description: "Op 20".into(),
                setup_minutes: Decimal::from(1),
                run_minutes_per_unit: Decimal::from(1),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let wo_ovf = bomcad_ops::WorkOrder {
        id: WorkOrderId::new("WO-OVF-P3"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("PART-OVF"),
        revision: Revision::new("A"),
        planned_qty: Qty::each(1),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: bomcad_ops::WorkOrderStatus::Released,
        routing_id: rtg_ovf.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: Decimal::from(100),
        planned_start: d(2026, 5, 2),
        planned_due: d(2026, 5, 5),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![],
        transfers: Vec::new(),
        ownership: bomcad_ops::ExecutionOwnership::Native,
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };
    mes_ovf
        .register_work_order(&store_ovf, &admin, wo_ovf, Some(rtg_ovf))
        .unwrap();
    let sn_ovf = SerialNo::new("SN-OVF-1");
    for seq in [10u32, 20u32] {
        mes_ovf
            .start_operation(
                &store_ovf,
                &admin,
                StartOperationInput {
                    station_id: stn.clone(),
                    work_order_id: WorkOrderId::new("WO-OVF-P3"),
                    routing_step_seq: seq,
                    parent_serial: Some(sn_ovf.clone()),
                    started_at: ts(2026, 5, 2, 8, seq, 0),
                    machine_ratio: None,
                },
            )
            .unwrap();
        mes_ovf
            .complete_operation(
                &store_ovf,
                &admin,
                CompleteOperationInput {
                    work_order_id: WorkOrderId::new("WO-OVF-P3"),
                    routing_step_seq: seq,
                    parent_serial: Some(sn_ovf.clone()),
                    completed_at: ts(2026, 5, 2, 8, seq + 5, 0),
                    good_qty: Decimal::ONE,
                    scrap_qty: Decimal::ZERO,
                    actual_setup_minutes_override: None,
                    actual_machine_minutes_override: Some(Decimal::MAX),
                    scrap_category: None,
                    scrap_reason_code: None,
                },
            )
            .unwrap();
    }
    let ovf_err = mes_ovf
        .complete_unit_and_export_as_built(
            &store_ovf,
            &admin,
            CompleteUnitHandoffInput {
                work_order_id: WorkOrderId::new("WO-OVF-P3"),
                parent_serial: sn_ovf,
                parent_lot_id: None,
                root_node_id: "ROOT".into(),
                root_solid_names: vec!["BODY".into()],
                assembly_description: "Ovf".into(),
                completed_at: ts(2026, 5, 2, 9, 0, 0),
            },
        )
        .expect_err("Decimal::MAX + Decimal::MAX machine minutes must return Validation error");
    assert!(matches!(ovf_err, ErpError::Validation(_)));
}

#[test]
fn real_setup_run_unattended_spindle_clocking_and_wip_posting_bridge() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(temp.path()).unwrap();
    let admin = Actor::system_admin("owen");
    let operator = shop_operator("op-cnc-1", "US-01");
    let (mut ops, _quality, _sub, main_rtg) = setup_ops_and_quality();

    let wo_id = WorkOrderId::new("WO-MES-SETUP-RUN-01");
    let wo_out = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("REEL-ASSY-500A"),
                revision: Revision::new("B"),
                planned_qty: Qty::each(10),
                routing_id: main_rtg.id.clone(),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None,
                planned_start: d(2026, 7, 1),
                planned_due: d(2026, 7, 10),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap();
    let wo = ops
        .release_work_order(&store, &admin, &wo_id, d(2026, 7, 1))
        .unwrap()
        .order;

    let mut mes = MesEngine::new("mes-cnc-1");
    let stn_id = StationId::new("STN-CNC-01");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            stn_id.clone(),
            CompanyCode::new("US01"),
            PlantId::new("US-01"),
            WorkCenterId::new("WC-ASSY-01"),
            "CNC Cell 1",
            true,
        ),
    )
    .unwrap();
    mes.register_work_order(&store, &admin, wo.clone(), Some(main_rtg.clone()))
        .unwrap();
    mes.station_login(&store, &operator, &stn_id, ts(2026, 7, 1, 8, 0, 0))
        .unwrap();

    // Dispatch Op 10 (routing setup_target = 15 min)
    let op10 = main_rtg.operation(10).unwrap();
    mes.dispatch_to_station(
        &store,
        &admin,
        &stn_id,
        StationQueueItem::from_work_order_step(
            &wo,
            op10,
            DispatchPriority::High,
            None,
            vec![],
            vec![],
        ),
    )
    .unwrap();

    // 1. StartSetup at 08:00 -> Pause at 08:20 (20 min setup) -> Resume at 08:30 (still Setup!) -> CompleteSetup at 08:45 (+15 min = 35 min REAL setup > 15 min target!)
    let s1 = mes
        .execute_clock_action(
            &store,
            &operator,
            ClockAction::StartSetup(StartSetupInput {
                station_id: stn_id.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 7, 1, 8, 0, 0),
                machine_ratio: Some(Decimal::ONE),
            }),
        )
        .unwrap();
    assert_eq!(s1.execution.active_phase, TimerPhase::Setup);

    mes.execute_clock_action(
        &store,
        &operator,
        ClockAction::Pause(PauseOperationInput {
            work_order_id: wo_id.clone(),
            routing_step_seq: 10,
            parent_serial: None,
            paused_at: ts(2026, 7, 1, 8, 20, 0),
            reason: "Waiting for fixture clamp".into(),
            category: bomcad_mes::DowntimeCategory::OperatorWait,
            reason_code: None,
            report_breakdown: false,
        }),
    )
    .unwrap();
    let resumed_setup = mes
        .execute_clock_action(
            &store,
            &operator,
            ClockAction::Resume(ResumeOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                resumed_at: ts(2026, 7, 1, 8, 30, 0),
            }),
        )
        .unwrap();
    assert_eq!(resumed_setup.execution.active_phase, TimerPhase::Setup);

    let done_setup = mes
        .execute_clock_action(
            &store,
            &operator,
            ClockAction::CompleteSetup(CompleteSetupInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                completed_at: ts(2026, 7, 1, 8, 45, 0),
            }),
        )
        .unwrap();
    assert_eq!(done_setup.execution.status, OperationExecutionStatus::Paused);
    assert_eq!(done_setup.execution.setup_elapsed_secs, 35 * 60);
    assert_eq!(done_setup.execution.actual_setup_minutes, Decimal::from(35));
    let repeat = mes
        .complete_setup(
            &store,
            &operator,
            CompleteSetupInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                completed_at: ts(2026, 7, 1, 8, 46, 0),
            },
        )
        .unwrap_err();
    assert!(
        repeat
            .to_string()
            .contains("Start the run at station STN-CNC-01.")
    );

    // 2. StartRun at 08:50 -> 25 min attended Run -> StartUnattendedSpindle at 09:15 for 60 min lights-out!
    let run_started = mes
        .execute_clock_action(
            &store,
            &operator,
            ClockAction::StartRun(StartRunInput {
                station_id: stn_id.clone(),
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 7, 1, 8, 50, 0),
                machine_ratio: None,
            }),
        )
        .unwrap();
    assert_eq!(run_started.execution.active_phase, TimerPhase::Run);

    let unatt_started = mes
        .execute_clock_action(
            &store,
            &operator,
            ClockAction::StartUnattendedSpindle(StartUnattendedSpindleInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 7, 1, 9, 15, 0),
            }),
        )
        .unwrap();
    assert_eq!(
        unatt_started.execution.active_phase,
        TimerPhase::UnattendedSpindle
    );

    // 3. Complete at 10:15 via complete_operation_with_wip_posting -> absorbs Labor (5200) + Machine (5210) into WIP (1310)!
    // Setup = 35 min (2100s), Run = 25 min (1500s) -> Operator Labor = 60 min ($55.00 on WC-ASSY-01).
    // Unattended Spindle = 60 min (3600s) -> Total Machine = 60 * 1.0 + 60 = 120 min ($30.00 on WC-ASSY-01 @ $15/hr).
    let completion = CompleteOperationInput {
        work_order_id: wo_id.clone(),
        routing_step_seq: 10,
        parent_serial: None,
        completed_at: ts(2026, 7, 1, 10, 15, 0),
        good_qty: Decimal::from(10),
        scrap_qty: Decimal::ZERO,
        actual_setup_minutes_override: None,
        actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
    };
    let record_hold = |event| {
        store
            .append(&[bomcad_erp_core::EventEnvelope::new(
                wo.company.clone(),
                Some(wo.plant.clone()),
                &admin.id,
                "quality",
                "wo",
                wo_id.as_str(),
                event,
                serde_json::json!({ "work_order_id": wo_id }),
            )])
            .unwrap();
    };
    record_hold("wo.quality_hold_placed");
    ops.replay_orders_from_store(&store, Some(&wo.company))
        .unwrap();
    let held_at = store.latest_seq().unwrap();
    let blocked = mes
        .complete_operation_with_wip_posting(&store, &mut ops, &operator, completion.clone(), None)
        .unwrap_err();
    assert!(blocked.to_string().contains("is on quality hold"));
    assert_eq!(store.latest_seq().unwrap(), held_at);
    assert_eq!(
        mes.execution(&unatt_started.execution.key()),
        Some(&unatt_started.execution)
    );
    record_hold("wo.quality_hold_released");
    ops.replay_orders_from_store(&store, Some(&wo.company))
        .unwrap();
    let bridged = mes
        .complete_operation_with_wip_posting(&store, &mut ops, &operator, completion, None)
        .unwrap();

    // Real clocked setup = 35 min (NEVER capped at 15 min target!)
    assert_eq!(bridged.execution.setup_elapsed_secs, 2100);
    assert_eq!(bridged.execution.run_elapsed_secs, 1500);
    assert_eq!(bridged.execution.unattended_elapsed_secs, 3600);
    assert_eq!(bridged.execution.actual_setup_minutes, Decimal::from(35));
    assert_eq!(bridged.execution.actual_run_minutes, Decimal::from(25));
    assert_eq!(bridged.execution.actual_labor_minutes, Decimal::from(60));
    assert_eq!(bridged.execution.actual_machine_minutes, Decimal::from(120));

    // Live OpsEngine + GL WIP posting verified!
    // WC-ASSY-01: labor = $60/hr (60 min -> $60.00), machine = $30/hr (120 min -> $60.00)
    assert_eq!(bridged.work_order.wip_labor_cost, Decimal::new(6000, 2));
    assert_eq!(bridged.work_order.wip_machine_cost, Decimal::new(6000, 2));
    assert_eq!(bridged.journal_entries.len(), 1);
    let je = &bridged.journal_entries[0];
    je.validate_balanced().unwrap();
    assert!(je
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::DIRECT_LABOR_APPLIED && l.credit == Decimal::new(6000, 2)));
    assert!(je
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::MACHINE_OVERHEAD_APPLIED && l.credit == Decimal::new(6000, 2)));
    let wip_dr: Decimal = je
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::INVENTORY_WIP)
        .map(|l| l.debit)
        .sum();
    assert_eq!(wip_dr, Decimal::new(12000, 2));
    assert_eq!(bridged.ops_events[0].event_type, "wo.operation_confirmed");

    // 4. Cold-start replay parity on JsonlSqliteStore!
    let mut replayed = MesEngine::new("mes-replay");
    replayed
        .replay_from_store(&store, Some(&CompanyCode::new("US01")))
        .unwrap();
    let ex_replayed = replayed
        .execution(&ExecutionKey::new(wo_id.clone(), None, 10))
        .unwrap();
    assert_eq!(ex_replayed, &bridged.execution);
    let _ = wo_out;
}

#[test]
fn dispatch_queue_excludes_completed_and_closed_work_orders_live_and_after_replay() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("marcus");
    let operator = shop_operator("op-marcus", "US-01");
    let (mut ops, _quality, _sub, main_rtg) = setup_ops_and_quality();

    let wo_id = WorkOrderId::new("WO-CLOSED-FILTER-01");
    ops.create_work_order(
        &store,
        &admin,
        CreateWorkOrderInput {
            id: wo_id.clone(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            part_id: PartId::new("REEL-ASSY-500A"),
            revision: Revision::new("B"),
            planned_qty: Qty::each(1),
            routing_id: main_rtg.id.clone(),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(Decimal::from(100)),
            planned_start: d(2026, 7, 1),
            planned_due: d(2026, 7, 5),
            git_commit: None,
            reservations: vec![],
        },
    )
    .unwrap();
    let wo = ops
        .release_work_order(&store, &admin, &wo_id, d(2026, 7, 1))
        .unwrap()
        .order;

    let mut mes = MesEngine::new("mes-filter");
    let stn = StationId::new("STN-ASSY-F1");
    mes.register_station(
        &store,
        &admin,
        MesStation::new(
            stn.clone(),
            CompanyCode::new("US01"),
            PlantId::new("US-01"),
            WorkCenterId::new("WC-ASSY-01"),
            "Assembly 1",
            true,
        ),
    )
    .unwrap();
    mes.register_work_order(&store, &admin, wo.clone(), Some(main_rtg.clone()))
        .unwrap();
    mes.station_login(&store, &operator, &stn, ts(2026, 7, 1, 8, 0, 0))
        .unwrap();
    mes.dispatch_to_station(
        &store,
        &admin,
        &stn,
        StationQueueItem::from_work_order_step(
            &wo,
            main_rtg.operation(10).unwrap(),
            DispatchPriority::Normal,
            None,
            vec![],
            vec![],
        ),
    )
    .unwrap();

    assert_eq!(mes.open_queue_for_station(&stn).len(), 1);
    assert!(mes.next_ready_for_station(&stn).is_some());

    // Complete & close the work order in OpsEngine (emits `wo.completed` and `wo.closed` into store).
    ops.complete_order(
        &store,
        &admin,
        &wo_id,
        CompleteOrderInput {
            good_qty: Decimal::ONE,
            completion_date: d(2026, 7, 2),
            backflush_remaining: false,
        },
    )
    .unwrap();
    ops.close_order(&store, &admin, &wo_id, d(2026, 7, 2)).unwrap();

    // After replay from store, MES sees `wo.closed` and NEVER surfaces the closed WO as open/dispatchable!
    let mut replayed = MesEngine::new("mes-replay");
    replayed
        .replay_from_store(&store, Some(&CompanyCode::new("US01")))
        .unwrap();
    assert!(replayed.queue_for_station(&stn).is_empty());
    assert!(replayed.open_queue_for_station(&stn).is_empty());
    assert!(
        replayed
            .open_queue_for_work_center(&WorkCenterId::new("WC-ASSY-01"))
            .is_empty()
    );
    assert!(replayed.next_ready_for_station(&stn).is_none());

    // Attempting to dispatch or start a Closed WO MUST fail closed!
    let disp_err = replayed
        .dispatch_to_station(
            &store,
            &admin,
            &stn,
            StationQueueItem::from_work_order_step(
                &wo,
                main_rtg.operation(10).unwrap(),
                DispatchPriority::Urgent,
                None,
                vec![],
                vec![],
            ),
        )
        .unwrap_err();
    assert!(matches!(disp_err, ErpError::Validation(_)));

    // Live sync_work_order_status also immediately hides Completed/Closed work orders!
    mes.sync_work_order_status(&wo_id, WorkOrderStatus::Completed);
    assert!(mes.open_queue_for_station(&stn).is_empty());
    assert!(mes.queue_for_station(&stn).is_empty());
}

