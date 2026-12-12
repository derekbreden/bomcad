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
    ChildLotOrSerial, ClearanceTrafficLight, CompleteOperationInput, CompleteUnitHandoffInput,
    ComponentScanMetadata, DispatchPriority, ExecutionKey, FitOverlayState, MesEngine, MesStation,
    OperationExecutionStatus, OperationGate, PauseOperationInput, QueueItemStatus,
    ResumeOperationInput, StartOperationInput, StationId, StationMeasurementInput,
    StationQueueItem, StepFitSpec, caliper_measurement_mm, compute_step_3d_clearance_overlay,
    hipot_measurement_volts, torque_measurement_nm,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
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
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-TEST-01"),
                description: "In-process 2500V Hi-Pot dielectric insulation check".into(),
                setup_minutes: Decimal::from(10),
                run_minutes_per_unit: Decimal::from(20),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("guides/reel_step20_hipot.md".into()),
            },
            RoutingOperation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-TEST-01"),
                description: "Final rotational run-in & shipment packout".into(),
                setup_minutes: Decimal::from(5),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("guides/reel_step30_packout.md".into()),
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
            },
        )
        .unwrap();
    assert_eq!(
        completed_op10.execution.status,
        OperationExecutionStatus::Completed
    );
    assert_eq!(completed_op10.execution.actual_labor_minutes, Decimal::from(50));
    assert_eq!(completed_op10.execution.actual_setup_minutes, Decimal::from(15));
    assert_eq!(completed_op10.execution.actual_run_minutes, Decimal::from(35));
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
    assert!(err_downstream.to_string().contains(ncr.id.as_str()));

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
    assert!(err_premature_unlock.to_string().contains("still Open"));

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
    assert!(err_no_login.to_string().contains("operator login"));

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
        },
    )
    .unwrap();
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
            },
        )
        .unwrap();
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

    // Execute the generated SAP 322 movement intent directly in `LedgerService`!
    let posted =
        LedgerService::post_movement(&store, &inspector, &policy, intent.movement_request).unwrap();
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
