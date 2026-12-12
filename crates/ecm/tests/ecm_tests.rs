use std::cmp::Ordering;

use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, BomDiffKind, ChainInterchangeability, DispositionAction,
    DraftEcoInput, EcmEngine, Eco, EcoId, EcoReason, EcoStatus, ImpactSource, Interchangeability,
    PartRevision, PoDisposition, RevisionBomLine, RevisionRegistry, RevisionStatus, SceneRef,
    StockDisposition, WipDisposition, compare_serial, compute_bom_diff,
};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, Currency, ErpError, EventEnvelope, EventFilter,
    EventStore, InMemoryEventStore, JsonlSqliteStore, LotId, PartId, PlantId, Qty, Revision, Role,
    StorageLocation, Unit, VendorId, WbsId,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OperationConfirmationInput, OpsEngine, Routing,
    RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_procure::{GoodsReceiptLineInput, GoodsReceiptRequest, PoLine, PurchaseOrder};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn dec(s: &str) -> Decimal {
    s.parse().expect("valid decimal literal")
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn actor_with_role(id: &str, role: Role, companies: Vec<&str>) -> Actor {
    Actor {
        id: id.to_string(),
        display_name: id.to_string(),
        roles: vec![role],
        allowed_companies: companies.into_iter().map(CompanyCode::from).collect(),
        allowed_plants: vec![],
    }
}

/// Programmatic closed axis-aligned box solid with sharp outward face normals.
fn closed_box(name: &str, lo: [f32; 3], hi: [f32; 3]) -> Solid {
    let corner = |i: usize| {
        [
            if i & 1 == 1 { hi[0] } else { lo[0] },
            if i & 2 == 2 { hi[1] } else { lo[1] },
            if i & 4 == 4 { hi[2] } else { lo[2] },
        ]
    };
    let faces: [([usize; 4], [f32; 3]); 6] = [
        ([0, 2, 6, 4], [-1.0, 0.0, 0.0]),
        ([1, 5, 7, 3], [1.0, 0.0, 0.0]),
        ([0, 4, 5, 1], [0.0, -1.0, 0.0]),
        ([2, 3, 7, 6], [0.0, 1.0, 0.0]),
        ([0, 1, 3, 2], [0.0, 0.0, -1.0]),
        ([4, 6, 7, 5], [0.0, 0.0, 1.0]),
    ];
    let mut solid = Solid {
        name: name.into(),
        ..Solid::default()
    };
    for (quad, normal) in faces {
        let at = solid.positions.len() as u32;
        for c in quad {
            solid.positions.push(corner(c));
            solid.normals.push(normal);
        }
        solid.indices.extend([at, at + 2, at + 1, at, at + 3, at + 2]);
    }
    solid
}

/// Programmatic closed cylinder solid about +Z centered at `(cx, cy, z0)` with `radius`, `height`, `sides`.
fn closed_cylinder(
    name: &str,
    cx: f32,
    cy: f32,
    z0: f32,
    radius: f32,
    height: f32,
    sides: u32,
) -> Solid {
    let mut s = Solid {
        name: name.into(),
        ..Solid::default()
    };
    let at = |k: u32| {
        let a = k as f32 / sides as f32 * std::f32::consts::TAU;
        (a.cos(), a.sin())
    };
    for k in 0..sides {
        let (c, n) = at(k);
        for z in [z0, z0 + height] {
            s.positions.push([cx + radius * c, cy + radius * n, z]);
            s.normals.push([c, n, 0.0]);
        }
    }
    for k in 0..sides {
        let (a, b) = (2 * k, 2 * ((k + 1) % sides));
        s.indices.extend([a, b, b + 1, a, b + 1, a + 1]);
    }
    for (z, up) in [(z0, -1.0f32), (z0 + height, 1.0f32)] {
        let center = s.positions.len() as u32;
        s.positions.push([cx, cy, z]);
        s.normals.push([0.0, 0.0, up]);
        for k in 0..sides {
            let (c, n) = at(k);
            s.positions.push([cx + radius * c, cy + radius * n, z]);
            s.normals.push([0.0, 0.0, up]);
        }
        for k in 0..sides {
            let (a, b) = (center + 1 + k, center + 1 + (k + 1) % sides);
            s.indices
                .extend(if up > 0.0 { [center, a, b] } else { [center, b, a] });
        }
    }
    s
}

fn make_scene(digest: &str, solids: Vec<Solid>) -> Scene {
    Scene {
        digest: digest.into(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: serde_json::Value::Null,
    }
}

/// Builds the Rev A and Rev B 3D scenes for an ETO 40-ton crane festoon bracket:
/// - `bracket_plate`: thickened by +6 mm in +Z (`120 × 80 × 10` -> `120 × 80 × 16`, +57,600 mm³)
/// - `bolt_boss_left` & `bolt_boss_right`: relocated `[0, +15, +6]` mm (`sqrt(261) ≈ 16.155 mm`)
/// - `cable_saddle`: unchanged datum underside block (`Change::Same`)
/// - `wear_pad`: newly added in Rev B (`60 × 20 × 4 = +4,800 mm³`)
fn crane_festoon_bracket_scenes() -> (Scene, Scene) {
    let saddle = closed_box("cable_saddle", [40.0, 60.0, -15.0], [80.0, 75.0, 0.0]);

    let rev_a = make_scene(
        "sha256:festoon-bracket-revA",
        vec![
            closed_box("bracket_plate", [0.0, 0.0, 0.0], [120.0, 80.0, 10.0]),
            closed_cylinder("bolt_boss_left", 20.0, 20.0, 10.0, 10.0, 12.0, 32),
            closed_cylinder("bolt_boss_right", 100.0, 20.0, 10.0, 10.0, 12.0, 32),
            saddle.clone(),
        ],
    );

    let rev_b = make_scene(
        "sha256:festoon-bracket-revB",
        vec![
            closed_box("bracket_plate", [0.0, 0.0, 0.0], [120.0, 80.0, 16.0]),
            closed_cylinder("bolt_boss_left", 20.0, 35.0, 16.0, 10.0, 12.0, 32),
            closed_cylinder("bolt_boss_right", 100.0, 35.0, 16.0, 10.0, 12.0, 32),
            saddle,
            closed_box("wear_pad", [30.0, 5.0, 16.0], [90.0, 25.0, 20.0]),
        ],
    );

    (rev_a, rev_b)
}

#[test]
fn eto_crane_festoon_bracket_3d_erp_blast_radius_end_to_end() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let wbs = WbsId::from("WBS-CRANE-2026-07");
    let part = PartId::from("BRK-FESTOON-40T");
    let rev_a = Revision::from("A");
    let rev_b = Revision::from("B");

    let admin = Actor::system_admin("admin");
    let engineer = actor_with_role("eng-derek", Role::Engineer, vec!["US01"]);
    let de_engineer = actor_with_role("eng-hans", Role::Engineer, vec!["DE01"]);
    let buyer = actor_with_role("buyer-sara", Role::Buyer, vec!["US01"]);
    let planner = actor_with_role("planner-max", Role::Planner, vec!["US01"]);
    let warehouse = actor_with_role("wh-joe", Role::WarehouseOperator, vec!["US01"]);
    let auditor = actor_with_role("auditor-kim", Role::Auditor, vec!["US01"]);
    let agent = actor_with_role("copilot-agent", Role::Agent, vec!["US01"]);

    // 1. Seed initial RevisionRegistry with Released Rev A.
    let before_bom = vec![
        RevisionBomLine::new(10, "STEEL-PLATE-10MM", Qty::each(1), dec("45.00"))
            .with_designator("PLATE"),
        RevisionBomLine::new(20, "BOLT-M8X25", Qty::each(4), dec("1.25"))
            .with_designator("MOUNT-BOLTS"),
        RevisionBomLine::new(30, "WASHER-M8", Qty::each(4), dec("0.25"))
            .with_designator("MOUNT-WASHERS"),
        RevisionBomLine::new(40, "CABLE-CLAMP-STD", Qty::each(2), dec("6.00"))
            .with_designator("CLAMPS"),
    ];
    let after_bom = vec![
        RevisionBomLine::new(10, "STEEL-PLATE-16MM", Qty::each(1), dec("68.00"))
            .with_designator("PLATE"),
        RevisionBomLine::new(20, "BOLT-M10X35", Qty::each(4), dec("2.00"))
            .with_designator("MOUNT-BOLTS"),
        RevisionBomLine::new(40, "CABLE-CLAMP-STD", Qty::each(3), dec("6.00"))
            .with_designator("CLAMPS"),
        RevisionBomLine::new(50, "WEAR-PAD-UHMW", Qty::each(1), dec("7.50"))
            .with_designator("WEAR-PAD"),
    ];

    let mut registry = RevisionRegistry::new();
    registry
        .register(PartRevision {
            part_id: part.clone(),
            rev: rev_a.clone(),
            status: RevisionStatus::Released,
            effective_from: d(2024, 1, 1),
            effective_to: None,
            serial_from: Some("CRN-2024-0001".into()),
            serial_to: None,
            git_commit: Some("aaaa1111".into()),
            bom_lines: before_bom.clone(),
            unit_cost: dec("100.00"),
            supersedes: None,
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .unwrap();

    // 2. Seed live StockLedger via LedgerService::post_movement (Q-Stock + Unrestricted + removed component).
    let policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_part(PartValuationConfig::new(
            part.clone(),
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::FinishedGoods,
            Currency::USD,
        ))
        .with_part(PartValuationConfig::new(
            "WASHER-M8",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Raw,
            Currency::USD,
        ));

    // Q-Stock lot 1: 4 ea @ $100.00 = $400.00
    let mut r1 = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "Q-PROJ",
        part.clone(),
        Qty::each(4),
        dec("100.00"),
        d(2026, 3, 10),
        "PO-HIST-01",
    );
    r1.bucket = StockBucket::ProjectQStock(wbs.clone());
    r1.wbs_id = Some(wbs.clone());
    r1.lot_id = Some(LotId::from("LOT-Q-01"));
    LedgerService::post_movement(&store, &warehouse, &policy, r1).unwrap();

    // Q-Stock lot 2: 2 ea @ $105.00 = $210.00
    let mut r2 = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "Q-PROJ",
        part.clone(),
        Qty::each(2),
        dec("105.00"),
        d(2026, 3, 12),
        "PO-HIST-02",
    );
    r2.bucket = StockBucket::ProjectQStock(wbs.clone());
    r2.wbs_id = Some(wbs.clone());
    r2.lot_id = Some(LotId::from("LOT-Q-02"));
    LedgerService::post_movement(&store, &warehouse, &policy, r2).unwrap();

    // Unrestricted plant stock: 10 ea @ $100.00 = $1,000.00
    let mut r3 = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "FG",
        part.clone(),
        Qty::each(10),
        dec("100.00"),
        d(2026, 3, 14),
        "PO-HIST-03",
    );
    r3.lot_id = Some(LotId::from("LOT-STD-01"));
    LedgerService::post_movement(&store, &warehouse, &policy, r3).unwrap();

    // Project Q-Stock of removed BOM component WASHER-M8: 20 ea @ $0.25 = $5.00
    let mut r4 = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "Q-PROJ",
        "WASHER-M8",
        Qty::each(20),
        dec("0.25"),
        d(2026, 3, 15),
        "PO-HIST-04",
    );
    r4.bucket = StockBucket::ProjectQStock(wbs.clone());
    r4.wbs_id = Some(wbs.clone());
    r4.lot_id = Some(LotId::from("LOT-W-01"));
    LedgerService::post_movement(&store, &warehouse, &policy, r4).unwrap();

    // Shared unrestricted WASHER-M8 (500 ea) — should NOT be swept by default.
    let r5 = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "RAW",
        "WASHER-M8",
        Qty::each(500),
        dec("0.25"),
        d(2026, 3, 15),
        "PO-HIST-05",
    );
    LedgerService::post_movement(&store, &warehouse, &policy, r5).unwrap();

    // Unrelated motor stock — must not be swept.
    let r6 = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "RAW",
        "MOTOR-5KW",
        Qty::each(3),
        dec("850.00"),
        d(2026, 3, 15),
        "PO-HIST-06",
    );
    LedgerService::post_movement(&store, &warehouse, &policy, r6).unwrap();

    let stock_ledger = StockLedger::project(&store, &company).unwrap();
    assert!(stock_ledger.reconcile().is_reconciled);

    // 3. Seed live Purchase Orders (open Approved, PartiallyReceived, and Closed).
    let mut po_open = PurchaseOrder::draft(
        "PO-2026-100",
        company.clone(),
        plant.clone(),
        VendorId::from("V-STEELFAB"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![
            PoLine {
                line_no: 10,
                part_id: part.clone(),
                description: "Crane festoon bracket Rev A".into(),
                ordered_qty: dec("8"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                weight_kg_per_unit: Some(dec("4.2")),
                wbs_id: Some(wbs.clone()),
                expected_delivery: Some(d(2026, 4, 25)),
            },
            PoLine {
                line_no: 20,
                part_id: PartId::from("WASHER-M8"),
                description: "M8 washers for WBS crane festoon".into(),
                ordered_qty: dec("40"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("0.25"),
                weight_kg_per_unit: None,
                wbs_id: Some(wbs.clone()),
                expected_delivery: Some(d(2026, 4, 25)),
            },
        ],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_open.approve(&buyer, &store, "procure").unwrap();

    let mut po_partial = PurchaseOrder::draft(
        "PO-2026-101",
        company.clone(),
        plant.clone(),
        VendorId::from("V-STEELFAB"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Crane festoon bracket Rev A partial".into(),
            ordered_qty: dec("6"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 4, 20)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_partial.approve(&buyer, &store, "procure").unwrap();
    po_partial
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-101-1".into(),
                receipt_date: d(2026, 4, 1),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 10,
                    quantity_received: dec("2"),
                    lot_id: Some(LotId::from("LOT-GR-1")),
                    storage_location: Some("FG".into()),
                }],
            },
            &warehouse,
            &store,
            "procure",
        )
        .unwrap();

    // Fully received PO — must be excluded from affected POs.
    let mut po_received = PurchaseOrder::draft(
        "PO-2026-102",
        company.clone(),
        plant.clone(),
        VendorId::from("V-STEELFAB"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Already received bracket PO".into(),
            ordered_qty: dec("2"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 3, 20)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_received.approve(&buyer, &store, "procure").unwrap();
    po_received
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-102-1".into(),
                receipt_date: d(2026, 3, 20),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 10,
                    quantity_received: dec("2"),
                    lot_id: None,
                    storage_location: Some("FG".into()),
                }],
            },
            &warehouse,
            &store,
            "procure",
        )
        .unwrap();

    // 4. Seed live shop-floor WorkOrders via OpsEngine.
    let mut ops = OpsEngine::new("ops");
    let wc_cnc = WorkCenter::new(
        "WC-CNC-01",
        plant.clone(),
        "5-Axis Mill",
        WorkCenterKind::Cnc,
        480,
        dec("60.00"), // $1/min labor
        dec("90.00"), // $1.50/min machine
        BusinessCalendar::standard_mon_fri("US-01"),
    );
    ops.register_work_center(wc_cnc).unwrap();
    ops.register_routing(Routing {
        id: RoutingId::from("RTG-FESTOON-A"),
        part_id: part.clone(),
        revision: rev_a.clone(),
        plant: plant.clone(),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::from("WC-CNC-01"),
            description: "CNC plate + boss machining".into(),
            setup_minutes: dec("30"),
            run_minutes_per_unit: dec("10"),
            queue_minutes: dec("0"),
            linked_plate_or_guide: None,
        }],
    })
    .unwrap();

    // WO-2026-500: InProgress with exact WIP balance = $378 material + $90 labor + $135 machine = $603.00.
    ops.create_work_order(
        &store,
        &planner,
        CreateWorkOrderInput {
            id: WorkOrderId::from("WO-2026-500"),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            revision: rev_a.clone(),
            planned_qty: Qty::each(6),
            routing_id: RoutingId::from("RTG-FESTOON-A"),
            wbs_id: Some(wbs.clone()),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("100.00")),
            planned_start: d(2026, 4, 1),
            planned_due: d(2026, 4, 15),
            git_commit: Some("aaaa1111".into()),
            reservations: vec![ComponentReservation {
                part_id: PartId::from("STEEL-PLATE-10MM"),
                required_qty: Qty::each(6),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: dec("63.00"), // full Rev A BOM kit per bracket
                storage_location: StorageLocation::from("Q-PROJ"),
                backflush: false,
            }],
        },
    )
    .unwrap();
    ops.release_work_order(&store, &planner, &WorkOrderId::from("WO-2026-500"), d(2026, 4, 1))
        .unwrap();
    ops.issue_kit(&store, &admin, &WorkOrderId::from("WO-2026-500"), d(2026, 4, 2), None)
        .unwrap();
    // Confirm 90 min labor ($90.00) and 90 min machine ($135.00) -> WIP = 378 + 90 + 135 = $603.00.
    ops.confirm_operation(
        &store,
        &admin,
        &WorkOrderId::from("WO-2026-500"),
        OperationConfirmationInput {
            seq: 10,
            actual_setup_minutes: dec("30"),
            actual_run_minutes: dec("60"),
            actual_labor_minutes: dec("90"),
            actual_machine_minutes: dec("90"),
            good_qty: dec("4"),
            scrap_qty: Decimal::ZERO,
            scrap_reason: None,
            confirmed_at: d(2026, 4, 3),
        },
    )
    .unwrap();

    // WO-2026-501: Planned (zero sunk WIP) — should recommend ReworkInPlace at $0.00.
    ops.create_work_order(
        &store,
        &planner,
        CreateWorkOrderInput {
            id: WorkOrderId::from("WO-2026-501"),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            revision: rev_a.clone(),
            planned_qty: Qty::each(2),
            routing_id: RoutingId::from("RTG-FESTOON-A"),
            wbs_id: Some(wbs.clone()),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("100.00")),
            planned_start: d(2026, 4, 18),
            planned_due: d(2026, 4, 28),
            git_commit: Some("aaaa1111".into()),
            reservations: vec![],
        },
    )
    .unwrap();

    let work_orders: Vec<_> = ops.work_orders().values().cloned().collect();
    let purchase_orders = vec![po_open, po_partial, po_received];

    // 5. Build REAL 3D scenes & run full ECO lifecycle through EcmEngine.
    let (scene_a, scene_b) = crane_festoon_bracket_scenes();
    let mut ecm = EcmEngine::new("ecm-us01");
    let eco_id = EcoId::from("ECO-2026-0042");

    let drafted = ecm
        .draft_eco(
            &store,
            &engineer,
            DraftEcoInput {
                id: eco_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: part.clone(),
                from_rev: rev_a.clone(),
                to_rev: rev_b.clone(),
                title: "Thicken festoon bracket plate +6 mm and relocate M10 bolt bosses".into(),
                description: "Structural fatigue safety upgrade for 40T ETO crane festoon".into(),
                reason: EcoReason::Safety,
                interchangeability: Interchangeability::NonInterchangeable,
                wbs_id: Some(wbs.clone()),
                effective_date: d(2026, 4, 10),
                serial_from: Some("CRN-2026-0100".into()),
                git_commit: Some("bbbb2222".into()),
                currency: Currency::USD,
                before_bom: before_bom.clone(),
                after_bom: after_bom.clone(),
                before_unit_cost: Some(dec("100.00")),
                after_unit_cost: Some(dec("140.00")),
                before_scene: Some(SceneRef::from_scene(
                    "cad/brk-festoon-40t-revA.mesh",
                    &scene_a,
                    Some("aaaa1111".into()),
                )),
                after_scene: Some(SceneRef::from_scene(
                    "cad/brk-festoon-40t-revB.mesh",
                    &scene_b,
                    Some("bbbb2222".into()),
                )),
                rework_cost_per_unit: None, // additive +6 mm thickness cannot be machined onto old plates
            },
        )
        .unwrap();
    assert_eq!(drafted.eco.status, EcoStatus::Draft);
    assert_eq!(drafted.event.event_type, "eco.drafted");

    // 6. Run REAL `bomcad_compare` + live ERP blast-radius analysis!
    let br_input = BlastRadiusInput::with_scenes(
        &scene_a,
        &scene_b,
        &stock_ledger,
        &purchase_orders,
        &work_orders,
    );
    let analyzed = ecm
        .analyze_blast_radius(&store, &engineer, &eco_id, &br_input)
        .unwrap();
    assert_eq!(analyzed.eco.status, EcoStatus::Analyzed);
    assert_eq!(analyzed.event.event_type, "eco.analyzed");

    let report = analyzed.eco.blast_radius.as_ref().expect("blast radius attached");

    // Verify REAL 3D geometry measurements from `bomcad_compare`.
    let geo = report.geometry.as_ref().expect("3D geometry delta");
    assert!(geo.shape_changed);
    assert_eq!(geo.same_count, 1);
    assert_eq!(geo.changed_count, 1);
    assert_eq!(geo.moved_count, 2);
    assert_eq!(geo.added_count, 1);
    assert_eq!(geo.removed_count, 0);
    assert_eq!(geo.changed_solids, vec!["bracket_plate"]);
    assert_eq!(geo.moved_solids, vec!["bolt_boss_left", "bolt_boss_right"]);
    assert_eq!(geo.added_solids, vec!["wear_pad"]);

    // 120 × 80 × 6 (57,600) + 60 × 20 × 4 (4,800) = 62,400.0 mm³ exact!
    let added_mm3 = geo.added_mm3.expect("closed meshes have measured added_mm3");
    assert!(
        (added_mm3 - 62_400.0).abs() <= 1.0,
        "expected 62,400 mm³ added, got {added_mm3}"
    );
    assert!(
        geo.removed_mm3.unwrap_or(-1.0).abs() <= 1e-3,
        "expected 0 mm³ removed, got {:?}",
        geo.removed_mm3
    );
    // Plate surface moved 6.0 mm; bolt bosses translated [0, +15, +6] -> sqrt(261) ≈ 16.1555 mm.
    assert!(
        (geo.surface_moved_mm - 6.0).abs() <= 1e-3,
        "expected 6.0 mm surface move, got {}",
        geo.surface_moved_mm
    );
    let expected_boss_move = (15.0_f64.powi(2) + 6.0_f64.powi(2)).sqrt();
    assert!(
        (geo.moved_mm - expected_boss_move).abs() <= 1e-3,
        "expected {expected_boss_move} mm boss move, got {}",
        geo.moved_mm
    );
    assert!(
        geo.summary_text.contains("bracket_plate") && geo.summary_text.contains("62,400.0 mm³"),
        "unexpected compare summary: {}",
        geo.summary_text
    );

    // Verify exact BOM diff across all 4 change kinds.
    assert_eq!(report.bom_diff.substituted_count, 2);
    assert_eq!(report.bom_diff.removed_count, 1);
    assert_eq!(report.bom_diff.qty_changed_count, 1);
    assert_eq!(report.bom_diff.added_count, 1);
    assert_eq!(report.bom_diff.before_bom_cost, dec("63.00"));
    assert_eq!(report.bom_diff.after_bom_cost, dec("101.50"));
    assert_eq!(report.bom_diff.bom_cost_delta, dec("38.50"));
    assert!(report.bom_diff.diffs.iter().any(|x| {
        x.kind == BomDiffKind::Substituted
            && x.old_part_id == Some(PartId::from("STEEL-PLATE-10MM"))
            && x.new_part_id == Some(PartId::from("STEEL-PLATE-16MM"))
            && x.extended_cost_delta == dec("23.00")
    }));
    assert!(report.bom_diff.diffs.iter().any(|x| {
        x.kind == BomDiffKind::Removed
            && x.old_part_id == Some(PartId::from("WASHER-M8"))
            && x.extended_cost_delta == dec("-1.00")
    }));

    // Verify exact affected ERP counts.
    assert_eq!(report.affected_q_stock_count(), 3);
    assert_eq!(report.affected_unrestricted_stock_count(), 1);
    assert_eq!(report.affected_stock.len(), 4);
    assert_eq!(report.affected_po_line_count(), 3);
    assert_eq!(report.affected_work_order_count(), 2);

    // Verify per-item dispositions.
    assert!(report
        .affected_stock
        .iter()
        .all(|s| s.recommended_disposition == StockDisposition::Scrap));
    let po_100_l10 = report
        .affected_po_lines
        .iter()
        .find(|p| p.po_id == "PO-2026-100" && p.line_no == 10)
        .unwrap();
    assert_eq!(po_100_l10.recommended_disposition, PoDisposition::AmendRevision);
    assert_eq!(po_100_l10.open_exposure, dec("800.00"));
    assert_eq!(po_100_l10.amendment_cost_delta, dec("320.00"));

    let po_100_l20 = report
        .affected_po_lines
        .iter()
        .find(|p| p.po_id == "PO-2026-100" && p.line_no == 20)
        .unwrap();
    assert_eq!(po_100_l20.impact_source, ImpactSource::RemovedBomComponent);
    assert_eq!(po_100_l20.recommended_disposition, PoDisposition::Cancel);
    assert_eq!(po_100_l20.open_exposure, dec("10.00"));

    let po_101_l10 = report
        .affected_po_lines
        .iter()
        .find(|p| p.po_id == "PO-2026-101" && p.line_no == 10)
        .unwrap();
    assert_eq!(po_101_l10.recommended_disposition, PoDisposition::ReduceQty);
    assert_eq!(po_101_l10.open_qty, dec("4"));
    assert_eq!(po_101_l10.open_exposure, dec("400.00"));

    let wo_500 = report
        .affected_work_orders
        .iter()
        .find(|w| w.work_order_id == WorkOrderId::from("WO-2026-500"))
        .unwrap();
    assert_eq!(wo_500.wip_balance, dec("603.00"));
    assert_eq!(wo_500.recommended_disposition, WipDisposition::ScrapWip);
    assert_eq!(wo_500.scrap_writeoff, dec("603.00"));

    let wo_501 = report
        .affected_work_orders
        .iter()
        .find(|w| w.work_order_id == WorkOrderId::from("WO-2026-501"))
        .unwrap();
    assert_eq!(wo_501.wip_balance, dec("0.00"));
    assert_eq!(wo_501.recommended_disposition, WipDisposition::ReworkInPlace);
    assert_eq!(wo_501.rework_cost, dec("0.00"));

    // Verify exact fixed-point Decimal financial totals.
    // Stock scrap: $400 + $210 + $1,000 + $5 = $1,615.00
    // WIP scrap:   $603.00
    // Total scrap_writeoff = $2,218.00
    // PO exposure: $800 + $10 + $400 = $1,210.00
    // PO amendment cost delta: 8 × $40 = $320.00
    // Total transition cost = $2,218.00 + $0.00 + $320.00 = $2,538.00
    let fin = &report.financial_impact;
    assert_eq!(fin.currency, Currency::USD);
    assert_eq!(fin.scrap_writeoff, dec("2218.00"));
    assert_eq!(fin.rework_cost, dec("0.00"));
    assert_eq!(fin.po_exposure, dec("1210.00"));
    assert_eq!(fin.po_amendment_cost_delta, dec("320.00"));
    assert_eq!(fin.unit_cost_delta, dec("40.00"));
    assert_eq!(fin.total_transition_cost, dec("2538.00"));
    assert_eq!(fin.total_financial_exposure, dec("3428.00"));

    // 7. Submit for approval & verify strict RBAC (`Permission::ApproveEco` + company scope).
    let submitted = ecm.submit_for_approval(&store, &engineer, &eco_id).unwrap();
    assert_eq!(submitted.eco.status, EcoStatus::PendingApproval);

    for unauthorized in [&buyer, &planner, &warehouse, &auditor, &agent, &de_engineer] {
        let err = ecm
            .approve_eco(&store, unauthorized, &eco_id)
            .expect_err("actor without ApproveEco for US01 must be rejected");
        assert!(
            matches!(err, ErpError::Unauthorized { .. }),
            "expected Unauthorized for {}, got {err:?}",
            unauthorized.id
        );
    }

    let approved = ecm.approve_eco(&store, &engineer, &eco_id).unwrap();
    assert_eq!(approved.eco.status, EcoStatus::Approved);
    assert_eq!(approved.event.event_type, "eco.approved");

    // 8. Implement ECO -> updates RevisionRegistry, emits `eco.implemented`, returns executable actions.
    let impl_res = ecm
        .implement_eco(&store, &engineer, &eco_id, &mut registry)
        .unwrap();
    assert_eq!(impl_res.eco.status, EcoStatus::Implemented);
    assert_eq!(impl_res.event.event_type, "eco.implemented");
    assert_eq!(impl_res.event.git_commit.as_deref(), Some("bbbb2222"));
    assert_eq!(impl_res.released_revision.rev, rev_b);
    assert_eq!(impl_res.released_revision.status, RevisionStatus::Released);
    assert_eq!(impl_res.released_revision.unit_cost, dec("140.00"));
    let sup = impl_res.superseded_revision.expect("Rev A superseded");
    assert_eq!(sup.rev, rev_a);
    assert_eq!(sup.status, RevisionStatus::Superseded);
    assert_eq!(sup.superseded_by, Some(rev_b.clone()));
    assert_eq!(sup.effective_to, Some(d(2026, 4, 9)));
    assert_eq!(sup.serial_to.as_deref(), Some("CRN-2026-0099"));

    // Verify RevisionRegistry date & serial resolution after cutover.
    assert_eq!(
        registry.resolve_by_date(&part, d(2026, 4, 9)).unwrap().rev,
        rev_a
    );
    assert_eq!(
        registry.resolve_by_date(&part, d(2026, 4, 10)).unwrap().rev,
        rev_b
    );
    assert_eq!(
        registry.resolve_by_serial(&part, "CRN-2025-0500").unwrap().rev,
        rev_a
    );
    assert_eq!(
        registry.resolve_by_serial(&part, "CRN-2026-0100").unwrap().rev,
        rev_b
    );

    // Verify executable disposition actions count & contents (4 stock + 3 PO + 2 WIP = 9).
    assert_eq!(impl_res.disposition_actions.len(), 9);
    assert_eq!(
        impl_res
            .disposition_actions
            .iter()
            .filter(|a| matches!(a, DispositionAction::ScrapStock { .. }))
            .count(),
        4
    );
    assert!(impl_res.disposition_actions.iter().any(|a| matches!(
        a,
        DispositionAction::AmendPoLine {
            po_id,
            line_no: 10,
            new_revision,
            new_unit_price,
            currency,
            ..
        } if po_id == "PO-2026-100"
            && new_revision == &rev_b
            && *new_unit_price == dec("140.00")
            && *currency == Currency::USD
    )));
    assert!(impl_res.disposition_actions.iter().any(|a| matches!(
        a,
        DispositionAction::CancelPoLine { po_id, line_no: 20, .. } if po_id == "PO-2026-100"
    )));
    assert!(impl_res.disposition_actions.iter().any(|a| matches!(
        a,
        DispositionAction::ReducePoLine {
            po_id,
            line_no: 10,
            new_ordered_qty,
            reduced_qty,
            ..
        } if po_id == "PO-2026-101" && *new_ordered_qty == dec("2") && *reduced_qty == dec("4")
    )));
    assert!(impl_res.disposition_actions.iter().any(|a| matches!(
        a,
        DispositionAction::ScrapWorkOrderWip {
            work_order_id,
            wip_writeoff_value,
            ..
        } if work_order_id == &WorkOrderId::from("WO-2026-500") && *wip_writeoff_value == dec("603.00")
    )));

    // 9. Verify event store contains exact canonical ECO event sequence and replays identically.
    let eco_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco".into()),
            aggregate_id: Some(EcmEngine::aggregate_id(&company, &eco_id)),
            ..Default::default()
        })
        .unwrap();
    let event_types: Vec<&str> = eco_events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(
        event_types,
        vec![
            "eco.drafted",
            "eco.analyzed",
            "eco.submitted",
            "eco.approved",
            "eco.implemented"
        ]
    );

    let replayed = EcmEngine::replay_from_store(&store, &company, "ecm-replay").unwrap();
    assert_eq!(replayed.eco(&eco_id).unwrap(), &impl_res.eco);
}

#[test]
fn twelve_year_multi_hop_supersession_and_effectivity_resolution() {
    let mut reg = RevisionRegistry::new();
    let part = PartId::from("HOIST-BRAKE-ASM");

    let revisions = vec![
        PartRevision {
            part_id: part.clone(),
            rev: Revision::from("A"),
            status: RevisionStatus::Superseded,
            effective_from: d(2014, 1, 1),
            effective_to: Some(d(2016, 12, 31)),
            serial_from: Some("CRN-1".into()),
            serial_to: Some("CRN-99".into()),
            git_commit: Some("2014aaaa".into()),
            bom_lines: vec![],
            unit_cost: dec("410.00"),
            supersedes: None,
            superseded_by: Some(Revision::from("B")),
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        },
        PartRevision {
            part_id: part.clone(),
            rev: Revision::from("B"),
            status: RevisionStatus::Superseded,
            effective_from: d(2017, 1, 1),
            effective_to: Some(d(2019, 6, 30)),
            serial_from: Some("CRN-100".into()),
            serial_to: Some("CRN-350".into()),
            git_commit: Some("2017bbbb".into()),
            bom_lines: vec![],
            unit_cost: dec("435.00"),
            supersedes: Some(Revision::from("A")),
            superseded_by: Some(Revision::from("C")),
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        },
        PartRevision {
            part_id: part.clone(),
            rev: Revision::from("C"),
            status: RevisionStatus::Superseded,
            effective_from: d(2019, 7, 1),
            effective_to: Some(d(2021, 12, 31)),
            serial_from: Some("CRN-351".into()),
            serial_to: Some("CRN-700".into()),
            git_commit: Some("2019cccc".into()),
            bom_lines: vec![],
            unit_cost: dec("460.00"),
            supersedes: Some(Revision::from("B")),
            superseded_by: Some(Revision::from("D")),
            superseded_by_part: None,
            interchangeability: Interchangeability::AdapterRequired(PartId::from("KIT-M8-TO-M10")),
        },
        PartRevision {
            part_id: part.clone(),
            rev: Revision::from("D"),
            status: RevisionStatus::Superseded,
            effective_from: d(2022, 1, 1),
            effective_to: Some(d(2024, 3, 31)),
            serial_from: Some("CRN-701".into()),
            serial_to: Some("CRN-1200".into()),
            git_commit: Some("2022dddd".into()),
            bom_lines: vec![],
            unit_cost: dec("495.00"),
            supersedes: Some(Revision::from("C")),
            superseded_by: Some(Revision::from("E")),
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        },
        PartRevision {
            part_id: part.clone(),
            rev: Revision::from("E"),
            status: RevisionStatus::Superseded,
            effective_from: d(2024, 4, 1),
            effective_to: Some(d(2025, 12, 31)),
            serial_from: Some("CRN-1201".into()),
            serial_to: Some("CRN-1800".into()),
            git_commit: Some("2024eeee".into()),
            bom_lines: vec![],
            unit_cost: dec("520.00"),
            supersedes: Some(Revision::from("D")),
            superseded_by: Some(Revision::from("F")),
            superseded_by_part: None,
            interchangeability: Interchangeability::AdapterRequired(PartId::from("KIT-SEAL-IP66")),
        },
        PartRevision {
            part_id: part.clone(),
            rev: Revision::from("F"),
            status: RevisionStatus::Released,
            effective_from: d(2026, 1, 1),
            effective_to: None,
            serial_from: Some("CRN-1801".into()),
            serial_to: None,
            git_commit: Some("2026ffff".into()),
            bom_lines: vec![],
            unit_cost: dec("545.00"),
            supersedes: Some(Revision::from("E")),
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        },
        // Unreleased Draft Rev G — must never be returned by date/serial resolution.
        PartRevision {
            part_id: part.clone(),
            rev: Revision::from("G"),
            status: RevisionStatus::Draft,
            effective_from: d(2026, 1, 1),
            effective_to: None,
            serial_from: Some("CRN-1801".into()),
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("560.00"),
            supersedes: Some(Revision::from("F")),
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        },
    ];

    for r in revisions {
        reg.register(r).unwrap();
    }

    // Natural serial number ordering sanity checks.
    assert_eq!(compare_serial("CRN-9", "CRN-10"), Ordering::Less);
    assert_eq!(compare_serial("CRN-99", "CRN-100"), Ordering::Less);
    assert_eq!(compare_serial("CRN-0099", "CRN-100"), Ordering::Less);

    // Date effectivity across all 12 years (2014 -> 2026).
    assert_eq!(reg.resolve_by_date(&part, d(2013, 12, 31)), None);
    assert_eq!(reg.resolve_by_date(&part, d(2014, 6, 15)).unwrap().rev, Revision::from("A"));
    assert_eq!(reg.resolve_by_date(&part, d(2018, 3, 20)).unwrap().rev, Revision::from("B"));
    assert_eq!(reg.resolve_by_date(&part, d(2020, 11, 1)).unwrap().rev, Revision::from("C"));
    assert_eq!(reg.resolve_by_date(&part, d(2023, 8, 8)).unwrap().rev, Revision::from("D"));
    assert_eq!(reg.resolve_by_date(&part, d(2025, 5, 19)).unwrap().rev, Revision::from("E"));
    assert_eq!(reg.resolve_by_date(&part, d(2026, 12, 12)).unwrap().rev, Revision::from("F"));

    // Serial effectivity across all 12 years.
    assert_eq!(reg.resolve_by_serial(&part, "CRN-9").unwrap().rev, Revision::from("A"));
    assert_eq!(reg.resolve_by_serial(&part, "CRN-99").unwrap().rev, Revision::from("A"));
    assert_eq!(reg.resolve_by_serial(&part, "CRN-100").unwrap().rev, Revision::from("B"));
    assert_eq!(reg.resolve_by_serial(&part, "CRN-500").unwrap().rev, Revision::from("C"));
    assert_eq!(reg.resolve_by_serial(&part, "CRN-1000").unwrap().rev, Revision::from("D"));
    assert_eq!(reg.resolve_by_serial(&part, "CRN-1500").unwrap().rev, Revision::from("E"));
    assert_eq!(reg.resolve_by_serial(&part, "CRN-2400").unwrap().rev, Revision::from("F"));

    // Full 5-hop supersession chain from 2014 Rev A -> 2026 buyable Rev F with ordered adapter kits.
    let chain_from_a = reg
        .resolve_supersession_chain(&part, &Revision::from("A"))
        .unwrap();
    assert_eq!(chain_from_a.hop_count(), 5);
    assert_eq!(chain_from_a.current_part_id, part);
    assert_eq!(chain_from_a.current_rev, Revision::from("F"));
    assert_eq!(chain_from_a.current_status, RevisionStatus::Released);
    assert!(chain_from_a.is_buyable);
    assert!(chain_from_a.requires_adapters());
    assert!(!chain_from_a.is_non_interchangeable());
    assert_eq!(
        chain_from_a.required_adapter_kits,
        vec![PartId::from("KIT-M8-TO-M10"), PartId::from("KIT-SEAL-IP66")]
    );
    assert_eq!(
        chain_from_a.overall_interchangeability,
        ChainInterchangeability::AdapterRequired(vec![
            PartId::from("KIT-M8-TO-M10"),
            PartId::from("KIT-SEAL-IP66"),
        ])
    );

    // Mid-chain lookup from 2022 Rev D only reports adapter kits AFTER D.
    let chain_from_d = reg
        .resolve_supersession_chain(&part, &Revision::from("D"))
        .unwrap();
    assert_eq!(chain_from_d.hop_count(), 2);
    assert_eq!(
        chain_from_d.required_adapter_kits,
        vec![PartId::from("KIT-SEAL-IP66")]
    );

    // Cross-part non-interchangeable + obsolete dead-end chain.
    reg.register(PartRevision {
        part_id: PartId::from("LEGACY-RELAY-100"),
        rev: Revision::from("A"),
        status: RevisionStatus::Superseded,
        effective_from: d(2015, 1, 1),
        effective_to: Some(d(2020, 12, 31)),
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("35.00"),
        supersedes: None,
        superseded_by: Some(Revision::from("A")),
        superseded_by_part: Some(PartId::from("RELAY-200")),
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();
    reg.register(PartRevision {
        part_id: PartId::from("RELAY-200"),
        rev: Revision::from("A"),
        status: RevisionStatus::Obsolete,
        effective_from: d(2021, 1, 1),
        effective_to: Some(d(2025, 12, 31)),
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("42.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::NonInterchangeable,
    })
    .unwrap();

    let dead_end = reg
        .resolve_supersession_chain(&PartId::from("LEGACY-RELAY-100"), &Revision::from("A"))
        .unwrap();
    assert_eq!(dead_end.current_part_id, PartId::from("RELAY-200"));
    assert_eq!(dead_end.current_status, RevisionStatus::Obsolete);
    assert!(!dead_end.is_buyable);
    assert!(dead_end.is_non_interchangeable());

    // Circular supersession detection on register() and defensively on resolve_supersession_chain().
    reg.register(PartRevision {
        part_id: PartId::from("CYCLE-PART"),
        rev: Revision::from("A"),
        status: RevisionStatus::Superseded,
        effective_from: d(2020, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("10.00"),
        supersedes: None,
        superseded_by: Some(Revision::from("B")),
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();
    let reg_cycle_err = reg
        .register(PartRevision {
            part_id: PartId::from("CYCLE-PART"),
            rev: Revision::from("B"),
            status: RevisionStatus::Superseded,
            effective_from: d(2021, 1, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("10.00"),
            supersedes: Some(Revision::from("A")),
            superseded_by: Some(Revision::from("A")),
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .expect_err("register() must reject circular supersession");
    assert!(matches!(reg_cycle_err, ErpError::Validation(_)));

    // Defensive check: even if a cycle were introduced directly via mutable state, resolution rejects it.
    reg.register(PartRevision {
        part_id: PartId::from("CYCLE-PART"),
        rev: Revision::from("B"),
        status: RevisionStatus::Released,
        effective_from: d(2021, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("10.00"),
        supersedes: Some(Revision::from("A")),
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();
    reg.get_mut(&PartId::from("CYCLE-PART"), &Revision::from("B"))
        .unwrap()
        .superseded_by = Some(Revision::from("A"));
    let cycle_err = reg
        .resolve_supersession_chain(&PartId::from("CYCLE-PART"), &Revision::from("A"))
        .expect_err("circular chain must fail");
    assert!(matches!(cycle_err, ErpError::Validation(_)));
}

#[test]
fn reworkable_adapter_and_drop_in_phase_in_economics() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let part = PartId::from("HOUSING-DRV");
    let admin = Actor::system_admin("admin");
    let engineer = actor_with_role("eng-1", Role::Engineer, vec!["US01"]);
    let buyer = actor_with_role("buyer-1", Role::Buyer, vec!["US01"]);

    // Stock: 10 ea @ $100.00 = $1,000.00.
    let policy = LedgerPolicy::new(Currency::USD);
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG",
            part.clone(),
            Qty::each(10),
            dec("100.00"),
            d(2026, 2, 1),
            "PO-INIT",
        ),
    )
    .unwrap();
    let ledger = StockLedger::project(&store, &company).unwrap();

    // Open unreceived PO: 5 ea @ $100.00 = $500.00.
    let mut po = PurchaseOrder::draft(
        "PO-DRV-1",
        company.clone(),
        plant.clone(),
        VendorId::from("V-CAST"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Drive housing".into(),
            ordered_qty: dec("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 5, 1)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po.approve(&buyer, &store, "procure").unwrap();

    // In-flight WIP WorkOrder: 4 ea, kitted with $320.00 WIP balance.
    let mut ops = OpsEngine::new("ops");
    ops.register_work_center(WorkCenter::new(
        "WC-ASM",
        plant.clone(),
        "Assembly",
        WorkCenterKind::Assembly,
        480,
        dec("50.00"),
        dec("20.00"),
        BusinessCalendar::standard_mon_fri("US-01"),
    ))
    .unwrap();
    ops.register_routing(Routing {
        id: RoutingId::from("RTG-DRV"),
        part_id: part.clone(),
        revision: Revision::from("A"),
        plant: plant.clone(),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::from("WC-ASM"),
            description: "Assemble housing".into(),
            setup_minutes: dec("10"),
            run_minutes_per_unit: dec("15"),
            queue_minutes: dec("0"),
            linked_plate_or_guide: None,
        }],
    })
    .unwrap();
    ops.create_work_order(
        &store,
        &admin,
        CreateWorkOrderInput {
            id: WorkOrderId::from("WO-DRV-1"),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            revision: Revision::from("A"),
            planned_qty: Qty::each(4),
            routing_id: RoutingId::from("RTG-DRV"),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("100.00")),
            planned_start: d(2026, 4, 1),
            planned_due: d(2026, 4, 10),
            git_commit: None,
            reservations: vec![ComponentReservation {
                part_id: PartId::from("CASTING-RAW"),
                required_qty: Qty::each(4),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: dec("80.00"),
                storage_location: StorageLocation::from("RAW"),
                backflush: false,
            }],
        },
    )
    .unwrap();
    ops.release_work_order(&store, &admin, &WorkOrderId::from("WO-DRV-1"), d(2026, 4, 1))
        .unwrap();
    ops.issue_kit(&store, &admin, &WorkOrderId::from("WO-DRV-1"), d(2026, 4, 2), None)
        .unwrap();

    let wos: Vec<_> = ops.work_orders().values().cloned().collect();
    let pos = vec![po];
    let scene_a = make_scene("drv-a", vec![closed_box("housing", [0.0; 3], [50.0, 50.0, 30.0])]);
    let scene_b = make_scene("drv-b", vec![closed_box("housing", [0.0; 3], [50.0, 50.0, 34.0])]);
    let input = BlastRadiusInput::with_scenes(&scene_a, &scene_b, &ledger, &pos, &wos);

    let mut ecm = EcmEngine::new("ecm-econ");

    // Case A: Economical AdapterRequired rework ($25/unit < $100 stock & < $80 WIP/unit).
    let eco_rework = EcoId::from("ECO-REWORK");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_rework.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Add 4mm spacer adapter kit".into(),
            description: "Field & stock rework with spacer kit".into(),
            reason: EcoReason::QualityDefect,
            interchangeability: Interchangeability::AdapterRequired(PartId::from("KIT-SPACER-4MM")),
            wbs_id: None,
            effective_date: d(2026, 4, 15),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("108.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: Some(dec("25.00")),
        },
    )
    .unwrap();
    let res_a = ecm
        .analyze_blast_radius(&store, &engineer, &eco_rework, &input)
        .unwrap();
    let rep_a = res_a.eco.blast_radius.as_ref().unwrap();
    assert_eq!(rep_a.affected_stock[0].recommended_disposition, StockDisposition::Rework);
    assert_eq!(rep_a.affected_stock[0].rework_cost, dec("250.00"));
    assert_eq!(
        rep_a.affected_work_orders[0].recommended_disposition,
        WipDisposition::ReworkInPlace
    );
    assert_eq!(rep_a.affected_work_orders[0].rework_cost, dec("100.00"));
    assert_eq!(rep_a.financial_impact.scrap_writeoff, dec("0.00"));
    assert_eq!(rep_a.financial_impact.rework_cost, dec("350.00"));
    // PO amendment delta: 5 * $8 = $40.00 -> total_transition_cost = $350 + $40 = $390.00.
    assert_eq!(rep_a.financial_impact.po_amendment_cost_delta, dec("40.00"));
    assert_eq!(rep_a.financial_impact.total_transition_cost, dec("390.00"));

    // Case B: Uneconomical rework ($120/unit > book value) flips automatically to Scrap/ScrapWip.
    let eco_unecon = EcoId::from("ECO-UNECON");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_unecon.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Expensive rework rejected by economics".into(),
            description: "Rework cost exceeds book value".into(),
            reason: EcoReason::QualityDefect,
            interchangeability: Interchangeability::AdapterRequired(PartId::from("KIT-EXPENSIVE")),
            wbs_id: None,
            effective_date: d(2026, 4, 15),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("100.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: Some(dec("120.00")),
        },
    )
    .unwrap();
    let res_b = ecm
        .analyze_blast_radius(&store, &engineer, &eco_unecon, &input)
        .unwrap();
    let rep_b = res_b.eco.blast_radius.as_ref().unwrap();
    assert_eq!(rep_b.affected_stock[0].recommended_disposition, StockDisposition::Scrap);
    assert_eq!(
        rep_b.affected_work_orders[0].recommended_disposition,
        WipDisposition::ScrapWip
    );
    assert_eq!(rep_b.financial_impact.scrap_writeoff, dec("1320.00")); // $1,000 stock + $320 WIP
    assert_eq!(rep_b.financial_impact.rework_cost, dec("0.00"));

    // Case C: Drop-In Cost Reduction -> PhaseInAfterDepletion + ContinueOldRev + $0 transition cost.
    let eco_dropin = EcoId::from("ECO-COST-DOWN");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_dropin.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Drop-in rib optimization cost down".into(),
            description: "Saves $15/unit, fully backward compatible".into(),
            reason: EcoReason::CostReduction,
            interchangeability: Interchangeability::DropIn,
            wbs_id: None,
            effective_date: d(2026, 4, 15),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("85.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();
    let res_c = ecm
        .analyze_blast_radius(&store, &engineer, &eco_dropin, &input)
        .unwrap();
    let rep_c = res_c.eco.blast_radius.as_ref().unwrap();
    assert_eq!(
        rep_c.affected_stock[0].recommended_disposition,
        StockDisposition::PhaseInAfterDepletion
    );
    assert_eq!(
        rep_c.affected_work_orders[0].recommended_disposition,
        WipDisposition::ContinueOldRev
    );
    assert_eq!(
        rep_c.affected_po_lines[0].recommended_disposition,
        PoDisposition::AmendRevision
    );
    assert_eq!(rep_c.financial_impact.unit_cost_delta, dec("-15.00"));
    assert_eq!(rep_c.financial_impact.po_amendment_cost_delta, dec("-75.00"));
    assert_eq!(rep_c.financial_impact.scrap_writeoff, dec("0.00"));
    assert_eq!(rep_c.financial_impact.total_transition_cost, dec("0.00"));
}

#[test]
fn remeshed_unchanged_geometry_and_subtractive_volume() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let part = PartId::from("PIN-PIVOT");
    let admin = Actor::system_admin("admin");
    let engineer = actor_with_role("eng-geo", Role::Engineer, vec!["US01"]);

    let policy = LedgerPolicy::new(Currency::USD);
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG",
            part.clone(),
            Qty::each(20),
            dec("15.00"),
            d(2026, 3, 1),
            "PO-PIN",
        ),
    )
    .unwrap();
    let ledger = StockLedger::project(&store, &company).unwrap();

    // 32-sided vs 64-sided cylinder of identical dimensions -> re-meshed, shape unchanged!
    let pin_32 = make_scene("pin-32", vec![closed_cylinder("pin", 0.0, 0.0, 0.0, 10.0, 40.0, 32)]);
    let pin_64 = make_scene("pin-64", vec![closed_cylinder("pin", 0.0, 0.0, 0.0, 10.0, 40.0, 64)]);

    let mut ecm = EcmEngine::new("ecm-geo");
    let eco_remesh = EcoId::from("ECO-REMESH");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_remesh.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "CAD tessellation refresh".into(),
            description: "Finer mesh export only".into(),
            reason: EcoReason::DesignImprovement,
            interchangeability: Interchangeability::DropIn,
            wbs_id: None,
            effective_date: d(2026, 4, 20),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("15.00")),
            after_unit_cost: Some(dec("15.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();
    let out_remesh = ecm
        .analyze_blast_radius(
            &store,
            &engineer,
            &eco_remesh,
            &BlastRadiusInput::with_scenes(&pin_32, &pin_64, &ledger, &[], &[]),
        )
        .unwrap();
    let rep_remesh = out_remesh.eco.blast_radius.as_ref().unwrap();
    let geo_remesh = rep_remesh.geometry.as_ref().unwrap();
    assert!(!geo_remesh.shape_changed);
    assert_eq!(geo_remesh.remeshed_count, 1);
    assert_eq!(
        rep_remesh.affected_stock[0].recommended_disposition,
        StockDisposition::UseAsIs
    );
    assert_eq!(rep_remesh.financial_impact.total_transition_cost, dec("0.00"));

    // Subtractive trim: 40×30×10 mm plate trimmed to 35×30×10 mm removes exact 1,500 mm³.
    let plate_a = make_scene("pl-a", vec![closed_box("plate", [0.0; 3], [40.0, 30.0, 10.0])]);
    let plate_b = make_scene("pl-b", vec![closed_box("plate", [0.0; 3], [35.0, 30.0, 10.0])]);
    let eco_trim = EcoId::from("ECO-TRIM");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_trim.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("B"),
            to_rev: Revision::from("C"),
            title: "Trim 5mm clearance".into(),
            description: "Remove 5mm from plate length".into(),
            reason: EcoReason::DesignImprovement,
            interchangeability: Interchangeability::DropIn,
            wbs_id: None,
            effective_date: d(2026, 4, 21),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("15.00")),
            after_unit_cost: Some(dec("15.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();
    let out_trim = ecm
        .analyze_blast_radius(
            &store,
            &engineer,
            &eco_trim,
            &BlastRadiusInput::with_scenes(&plate_a, &plate_b, &ledger, &[], &[]),
        )
        .unwrap();
    let geo_trim = out_trim.eco.blast_radius.as_ref().unwrap().geometry.as_ref().unwrap();
    assert!(geo_trim.shape_changed);
    assert!((geo_trim.removed_mm3.unwrap() - 1500.0).abs() <= 1.0);
    assert!((geo_trim.moved_mm - 5.0).abs() <= 1e-3);
}

#[test]
fn eco_state_machine_rejection_and_jsonl_sqlite_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    let company = CompanyCode::from("DE01");
    let plant = PlantId::from("DE-01");
    let engineer = actor_with_role("eng-de", Role::Engineer, vec!["DE01"]);
    let buyer = actor_with_role("buyer-de", Role::Buyer, vec!["DE01"]);
    let ledger = StockLedger::project(&store, &company).unwrap();

    let mut ecm = EcmEngine::new("ecm-de01");
    let eco_id = EcoId::from("ECO-DE-001");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::from("TROLLEY-WHEEL"),
            from_rev: Revision::from("01"),
            to_rev: Revision::from("02"),
            title: "Wheel flange profile tweak".into(),
            description: "Proposed flange geometry update".into(),
            reason: EcoReason::DesignImprovement,
            interchangeability: Interchangeability::DropIn,
            wbs_id: None,
            effective_date: d(2026, 5, 1),
            serial_from: None,
            git_commit: Some("cccc3333".into()),
            currency: Currency::EUR,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("220.00")),
            after_unit_cost: Some(dec("245.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();

    // Illegal transitions from Draft.
    assert!(ecm.submit_for_approval(&store, &engineer, &eco_id).is_err());
    assert!(ecm.approve_eco(&store, &engineer, &eco_id).is_err());
    let mut reg = RevisionRegistry::new();
    assert!(ecm.implement_eco(&store, &engineer, &eco_id, &mut reg).is_err());

    // Analyze -> cannot approve directly without PendingApproval.
    ecm.analyze_blast_radius(
        &store,
        &engineer,
        &eco_id,
        &BlastRadiusInput::without_scenes(&ledger, &[], &[]),
    )
    .unwrap();
    assert!(ecm.approve_eco(&store, &engineer, &eco_id).is_err());

    // Submit -> buyer cannot reject (requires ApproveEco), engineer can reject.
    ecm.submit_for_approval(&store, &engineer, &eco_id).unwrap();
    assert!(matches!(
        ecm.reject_eco(&store, &buyer, &eco_id, "too expensive"),
        Err(ErpError::Unauthorized { .. })
    ));

    let rejected = ecm
        .reject_eco(&store, &engineer, &eco_id, "Fails DIN 15070 rail clearance")
        .unwrap();
    assert_eq!(rejected.eco.status, EcoStatus::Rejected);
    assert_eq!(
        rejected.eco.rejection_reason.as_deref(),
        Some("Fails DIN 15070 rail clearance")
    );
    assert!(ecm.approve_eco(&store, &engineer, &eco_id).is_err());
    assert!(ecm.implement_eco(&store, &engineer, &eco_id, &mut reg).is_err());

    // Reopen JsonlSqliteStore from disk and verify exact replay.
    drop(store);
    let reopened = JsonlSqliteStore::open(dir.path()).unwrap();
    let replayed = EcmEngine::replay_from_store(&reopened, &company, "ecm-de01").unwrap();
    assert_eq!(replayed.eco(&eco_id).unwrap(), &rejected.eco);
}

#[test]
fn parent_assembly_wip_multicurrency_po_and_customer_request_wbs_scoping() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let wbs = WbsId::from("WBS-PORT-CRANE-99");
    let part = PartId::from("BRK-FESTOON-40T");
    let admin = Actor::system_admin("admin");
    let engineer = actor_with_role("eng-us", Role::Engineer, vec!["US01"]);
    let buyer = actor_with_role("buyer-us", Role::Buyer, vec!["US01"]);

    let policy = LedgerPolicy::new(Currency::USD);

    // 1. Q-Stock for WBS-PORT-CRANE-99 (2 ea @ $100 = $200) -> should Scrap under CustomerRequest.
    let mut rq = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "Q-PROJ",
        part.clone(),
        Qty::each(2),
        dec("100.00"),
        d(2026, 3, 1),
        "PO-Q-1",
    );
    rq.bucket = StockBucket::ProjectQStock(wbs.clone());
    rq.wbs_id = Some(wbs.clone());
    LedgerService::post_movement(&store, &admin, &policy, rq).unwrap();

    // 2. General Unrestricted stock (5 ea @ $100 = $500) -> should PhaseInAfterDepletion on ETO CustomerRequest!
    let ru = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "FG",
        part.clone(),
        Qty::each(5),
        dec("100.00"),
        d(2026, 3, 2),
        "PO-U-1",
    );
    LedgerService::post_movement(&store, &admin, &policy, ru).unwrap();
    let ledger = StockLedger::project(&store, &company).unwrap();

    // 3. Multi-currency EUR PO: 10 ea @ EUR 90.00 with FX 1.12 -> EUR 900 * 1.12 = USD 1,008.00 exposure!
    let mut po_eur = PurchaseOrder::draft(
        "PO-EUR-2026",
        company.clone(),
        plant.clone(),
        VendorId::from("V-MUNICH-FAB"),
        Currency::EUR,
        Currency::USD,
        dec("1.12"),
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Festoon bracket EU vendor".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("90.00"),
            weight_kg_per_unit: None,
            wbs_id: Some(wbs.clone()),
            expected_delivery: Some(d(2026, 5, 10)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_eur.approve(&buyer, &store, "procure").unwrap();

    // 4. Parent-assembly WorkOrder (TROLLEY-ASM) consuming 4 ea of BRK-FESTOON-40T on this WBS.
    let mut ops = OpsEngine::new("ops");
    ops.register_work_center(WorkCenter::new(
        "WC-BAY-1",
        plant.clone(),
        "Crane Assembly Bay",
        WorkCenterKind::Assembly,
        480,
        dec("80.00"),
        dec("40.00"),
        BusinessCalendar::standard_mon_fri("US-01"),
    ))
    .unwrap();
    ops.register_routing(Routing {
        id: RoutingId::from("RTG-TROLLEY"),
        part_id: PartId::from("TROLLEY-ASM"),
        revision: Revision::from("A"),
        plant: plant.clone(),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::from("WC-BAY-1"),
            description: "Mount festoon brackets".into(),
            setup_minutes: dec("30"),
            run_minutes_per_unit: dec("60"),
            queue_minutes: dec("0"),
            linked_plate_or_guide: None,
        }],
    })
    .unwrap();
    ops.create_work_order(
        &store,
        &admin,
        CreateWorkOrderInput {
            id: WorkOrderId::from("WO-TROLLEY-99"),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::from("TROLLEY-ASM"),
            revision: Revision::from("A"),
            planned_qty: Qty::each(2),
            routing_id: RoutingId::from("RTG-TROLLEY"),
            wbs_id: Some(wbs.clone()),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("2500.00")),
            planned_start: d(2026, 4, 1),
            planned_due: d(2026, 4, 20),
            git_commit: None,
            reservations: vec![ComponentReservation {
                part_id: part.clone(),
                required_qty: Qty::each(4), // 2 brackets per trolley × 2 trolleys
                issued_qty: Decimal::ZERO,
                unit_standard_cost: dec("100.00"),
                storage_location: StorageLocation::from("Q-PROJ"),
                backflush: false,
            }],
        },
    )
    .unwrap();
    ops.release_work_order(
        &store,
        &admin,
        &WorkOrderId::from("WO-TROLLEY-99"),
        d(2026, 4, 1),
    )
    .unwrap();
    ops.issue_kit(
        &store,
        &admin,
        &WorkOrderId::from("WO-TROLLEY-99"),
        d(2026, 4, 2),
        None,
    )
    .unwrap();

    let (scene_a, scene_b) = crane_festoon_bracket_scenes();
    let wos: Vec<_> = ops.work_orders().values().cloned().collect();
    let pos = vec![po_eur];

    let mut ecm = EcmEngine::new("ecm-port");
    let eco_id = EcoId::from("ECO-PORT-99");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Port crane customer festoon mount change".into(),
            description: "Reworkable customer-specific mounting upgrade ($20/bracket)".into(),
            reason: EcoReason::CustomerRequest,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: Some(wbs.clone()),
            effective_date: d(2026, 4, 15),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("115.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: Some(dec("20.00")),
        },
    )
    .unwrap();

    let out = ecm
        .analyze_blast_radius(
            &store,
            &engineer,
            &eco_id,
            &BlastRadiusInput::with_scenes(&scene_a, &scene_b, &ledger, &pos, &wos),
        )
        .unwrap();
    let rep = out.eco.blast_radius.as_ref().unwrap();

    // Q-Stock (2 ea @ $20 rework = $40) is Rework; Unrestricted stock (5 ea) is PhaseInAfterDepletion!
    let q_item = rep
        .affected_stock
        .iter()
        .find(|s| s.bucket.is_project_q())
        .unwrap();
    let u_item = rep
        .affected_stock
        .iter()
        .find(|s| matches!(s.bucket, StockBucket::Unrestricted))
        .unwrap();
    assert_eq!(q_item.recommended_disposition, StockDisposition::Rework);
    assert_eq!(q_item.rework_cost, dec("40.00"));
    assert_eq!(
        u_item.recommended_disposition,
        StockDisposition::PhaseInAfterDepletion
    );
    assert_eq!(u_item.scrap_writeoff, dec("0.00"));
    assert_eq!(u_item.rework_cost, dec("0.00"));

    // Parent assembly WO consumes 4 brackets -> ReworkInPlace @ 4 × $20 = $80 (< $400 WIP).
    assert_eq!(rep.affected_work_orders.len(), 1);
    let wo_hit = &rep.affected_work_orders[0];
    assert_eq!(wo_hit.impact_source, ImpactSource::ConsumesChangedPart);
    assert_eq!(wo_hit.recommended_disposition, WipDisposition::ReworkInPlace);
    assert_eq!(wo_hit.rework_cost, dec("80.00"));

    // Multi-currency EUR PO: 10 * 90 EUR * 1.12 = $1,008.00 USD exposure.
    // Delta-based amendment preserves vendor contract pricing:
    // 90.00 EUR + ($15.00 / 1.12) = 103.39 EUR -> 10 * 13.39 EUR * 1.12 = $149.97 USD delta.
    assert_eq!(rep.affected_po_lines.len(), 1);
    assert_eq!(rep.affected_po_lines[0].open_exposure, dec("1008.00"));
    assert_eq!(rep.affected_po_lines[0].amendment_cost_delta, dec("149.97"));
    assert_eq!(rep.affected_po_lines[0].amended_unit_price, Some(dec("103.39")));
    assert_eq!(rep.affected_po_lines[0].exposure_currency, Currency::USD);
    assert_eq!(rep.affected_po_lines[0].fx_rate_to_functional, dec("1.12"));

    assert_eq!(rep.financial_impact.scrap_writeoff, dec("0.00"));
    assert_eq!(rep.financial_impact.rework_cost, dec("120.00")); // $40 stock + $80 parent WO
    assert_eq!(rep.financial_impact.po_exposure, dec("1008.00"));
    assert_eq!(rep.financial_impact.total_transition_cost, dec("269.97")); // $120 + $149.97

    // RT4-P8-003 + RT4-P10-P1-17: Implementing ECO-PORT-99 converts the +$15.00 USD delta into EUR
    // at PO FX 1.12 -> 90.00 + 13.39 = 103.39 EUR (preserving negotiated price) and tags Currency::EUR!
    let mut registry = RevisionRegistry::new();
    registry
        .register(PartRevision {
            part_id: part.clone(),
            rev: Revision::from("A"),
            status: RevisionStatus::Released,
            effective_from: d(2025, 1, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("100.00"),
            supersedes: None,
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .unwrap();
    ecm.submit_for_approval(&store, &engineer, &eco_id).unwrap();
    ecm.approve_eco(&store, &engineer, &eco_id).unwrap();
    let impl_res = ecm
        .implement_eco(&store, &engineer, &eco_id, &mut registry)
        .unwrap();
    assert!(
        impl_res.disposition_actions.iter().any(|a| matches!(
            a,
            DispositionAction::AmendPoLine {
                po_id,
                line_no: 10,
                new_revision,
                new_unit_price,
                currency,
                ..
            } if po_id == "PO-EUR-2026"
                && new_revision == &Revision::from("B")
                && *currency == Currency::EUR
                && *new_unit_price == dec("103.39")
        )),
        "expected EUR-converted AmendPoLine (103.39 EUR), got: {:?}",
        impl_res.disposition_actions
    );
}

#[test]
fn bom_diff_uom_equivalence_and_cost_rev_changes() {
    let before = vec![
        RevisionBomLine::new(10, "FESTOON-CABLE", Qty::new(dec("2000"), Unit::Mm), dec("0.01")),
        RevisionBomLine::new(20, "TROLLEY-ROLL", Qty::each(4), dec("18.00")).with_rev("A"),
    ];
    let after = vec![
        // 2 m == 2000 mm physically AND $10.00/m × 2 m == $20.00 == $0.01/mm × 2000 mm -> unchanged!
        RevisionBomLine::new(10, "FESTOON-CABLE", Qty::new(dec("2"), Unit::M), dec("10.00")),
        // Same qty, upgraded revision B and +$2/ea cost -> CostOrRevChanged (+$8.00).
        RevisionBomLine::new(20, "TROLLEY-ROLL", Qty::each(4), dec("20.00")).with_rev("B"),
    ];

    let diff = compute_bom_diff(&before, &after);
    assert_eq!(diff.unchanged_count, 1);
    assert_eq!(diff.qty_changed_count, 0);
    assert_eq!(diff.cost_or_rev_changed_count, 1);
    assert_eq!(diff.before_bom_cost, dec("92.00"));
    assert_eq!(diff.after_bom_cost, dec("100.00"));
    assert_eq!(diff.bom_cost_delta, dec("8.00"));

    // Same physical qty (200 cm == 2000 mm) but different extended cost ($2.00 vs $20.00) -> CostOrRevChanged.
    let cheaper_cable = vec![
        RevisionBomLine::new(10, "FESTOON-CABLE", Qty::new(dec("200"), Unit::Cm), dec("0.01")),
    ];
    let diff2 = compute_bom_diff(&before[..1], &cheaper_cable);
    assert_eq!(diff2.unchanged_count, 0);
    assert_eq!(diff2.cost_or_rev_changed_count, 1);
    assert_eq!(diff2.bom_cost_delta, dec("-18.00"));
}

#[test]
fn revision_validation_and_broken_chain_errors() {
    let mut reg = RevisionRegistry::new();

    // effective_to before effective_from fails.
    let bad_date = PartRevision {
        part_id: PartId::from("P-1"),
        rev: Revision::from("A"),
        status: RevisionStatus::Released,
        effective_from: d(2026, 6, 1),
        effective_to: Some(d(2026, 5, 1)),
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("10.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    };
    assert!(matches!(reg.register(bad_date), Err(ErpError::Validation(_))));

    // serial_to < serial_from (natural order: CRN-99 < CRN-100) fails.
    let bad_serial = PartRevision {
        part_id: PartId::from("P-1"),
        rev: Revision::from("A"),
        status: RevisionStatus::Released,
        effective_from: d(2026, 1, 1),
        effective_to: None,
        serial_from: Some("CRN-100".into()),
        serial_to: Some("CRN-99".into()),
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("10.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    };
    assert!(matches!(reg.register(bad_serial), Err(ErpError::Validation(_))));

    // Broken supersession link returns NotFound.
    reg.register(PartRevision {
        part_id: PartId::from("P-BROKEN"),
        rev: Revision::from("A"),
        status: RevisionStatus::Superseded,
        effective_from: d(2020, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("10.00"),
        supersedes: None,
        superseded_by: Some(Revision::from("MISSING-REV")),
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();
    assert!(matches!(
        reg.resolve_supersession_chain(&PartId::from("P-BROKEN"), &Revision::from("A")),
        Err(ErpError::NotFound(_))
    ));
}

#[test]
fn regression_rt4_p1_06_bom_cycles_self_supersession_occ_double_implement_and_seq_replay() {
    let mut reg = RevisionRegistry::new();

    // 1a. BOM self-loop rejected in PartRevision::validate and RevisionRegistry::register/upsert.
    let self_loop = PartRevision {
        part_id: PartId::from("SELF-A"),
        rev: Revision::from("A"),
        status: RevisionStatus::Released,
        effective_from: d(2026, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![RevisionBomLine::new(10, "SELF-A", Qty::each(1), dec("10.00"))],
        unit_cost: dec("10.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    };
    assert!(matches!(self_loop.validate(), Err(ErpError::Validation(_))));
    assert!(matches!(reg.register(self_loop.clone()), Err(ErpError::Validation(_))));
    assert!(matches!(reg.upsert(self_loop), Err(ErpError::Validation(_))));

    // 1b. Multi-level BOM cycle A -> B -> C -> A rejected on register and upsert.
    let make_rev = |part: &str, child: &str| PartRevision {
        part_id: PartId::from(part),
        rev: Revision::from("A"),
        status: RevisionStatus::Released,
        effective_from: d(2026, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![RevisionBomLine::new(10, child, Qty::each(1), dec("5.00"))],
        unit_cost: dec("5.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    };
    reg.register(make_rev("CYC-A", "CYC-B")).unwrap();
    reg.register(make_rev("CYC-B", "CYC-C")).unwrap();
    assert!(matches!(
        reg.register(make_rev("CYC-C", "CYC-A")),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        reg.upsert(make_rev("CYC-C", "CYC-A")),
        Err(ErpError::Validation(_))
    ));

    // 2. Explicit self-supersession (superseded_by_part == Some(self.part_id) && superseded_by == Some(self.rev)) rejected.
    let explicit_self_sup = PartRevision {
        part_id: PartId::from("SUP-SELF"),
        rev: Revision::from("A"),
        status: RevisionStatus::Superseded,
        effective_from: d(2026, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("10.00"),
        supersedes: None,
        superseded_by: Some(Revision::from("A")),
        superseded_by_part: Some(PartId::from("SUP-SELF")),
        interchangeability: Interchangeability::DropIn,
    };
    assert!(matches!(
        reg.register(explicit_self_sup),
        Err(ErpError::Validation(_))
    ));

    // 3. Cross-instance OCC prevents double implementation of an Approved ECO.
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let engineer = actor_with_role("eng-occ", Role::Engineer, vec!["US01"]);
    let ledger = StockLedger::project(&store, &company).unwrap();

    let mut base_reg = RevisionRegistry::new();
    base_reg
        .register(PartRevision {
            part_id: PartId::from("OCC-PART"),
            rev: Revision::from("A"),
            status: RevisionStatus::Released,
            effective_from: d(2025, 1, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("25.00"),
            supersedes: None,
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .unwrap();

    let mut ecm = EcmEngine::new("ecm-occ-1");
    let eco_id = EcoId::from("ECO-OCC-001");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::from("OCC-PART"),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "OCC cutover".into(),
            description: "Ensure single implementation".into(),
            reason: EcoReason::DesignImprovement,
            interchangeability: Interchangeability::DropIn,
            wbs_id: None,
            effective_date: d(2026, 6, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("25.00")),
            after_unit_cost: Some(dec("28.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();
    ecm.analyze_blast_radius(
        &store,
        &engineer,
        &eco_id,
        &BlastRadiusInput::without_scenes(&ledger, &[], &[]),
    )
    .unwrap();
    ecm.submit_for_approval(&store, &engineer, &eco_id).unwrap();
    ecm.approve_eco(&store, &engineer, &eco_id).unwrap();

    let mut inst_a = EcmEngine::replay_from_store(&store, &company, "ecm-a").unwrap();
    let mut inst_b = EcmEngine::replay_from_store(&store, &company, "ecm-b").unwrap();
    let mut reg_a = base_reg.clone();
    let mut reg_b = base_reg.clone();

    inst_a
        .implement_eco(&store, &engineer, &eco_id, &mut reg_a)
        .expect("first implement_eco succeeds");
    let conflict = inst_b
        .implement_eco(&store, &engineer, &eco_id, &mut reg_b)
        .expect_err("second concurrent implement_eco must fail with ConcurrencyConflict");
    assert!(
        matches!(conflict, ErpError::ConcurrencyConflict { .. }),
        "expected ConcurrencyConflict, got {conflict:?}"
    );
    assert!(
        reg_b.get(&PartId::from("OCC-PART"), &Revision::from("B")).is_none(),
        "failed implement_eco must not mutate registry"
    );
    let impl_events: Vec<_> = store
        .query(&EventFilter {
            aggregate_type: Some("eco".into()),
            aggregate_id: Some(EcmEngine::aggregate_id(&company, &eco_id)),
            event_type: Some("eco.implemented".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(impl_events.len(), 1, "exactly one eco.implemented event must be persisted");

    // 4. replay_from_store orders strictly by seq (ignoring skewed occurred_at) and ignores duplicate eco.drafted.
    let skew_store = InMemoryEventStore::new();
    let mut skew_ecm = EcmEngine::new("ecm-skew");
    let skew_id = EcoId::from("ECO-SKEW-001");
    let drafted = skew_ecm
        .draft_eco(
            &skew_store,
            &engineer,
            DraftEcoInput {
                id: skew_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: PartId::from("SKEW-PART"),
                from_rev: Revision::from("A"),
                to_rev: Revision::from("B"),
                title: "Skewed timestamp test".into(),
                description: "Verify seq ordering".into(),
                reason: EcoReason::CostReduction,
                interchangeability: Interchangeability::DropIn,
                wbs_id: None,
                effective_date: d(2026, 7, 1),
                serial_from: None,
                git_commit: None,
                currency: Currency::USD,
                before_bom: vec![],
                after_bom: vec![],
                before_unit_cost: Some(dec("10.00")),
                after_unit_cost: Some(dec("9.00")),
                before_scene: None,
                after_scene: None,
                rework_cost_per_unit: None,
            },
        )
        .unwrap();

    // Append eco.rejected with an earlier occurred_at (skewed clock) but higher seq.
    let skew_agg_id = EcmEngine::aggregate_id(&company, &skew_id);
    let mut rej_env = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &engineer.id,
        "ecm-skew",
        "eco",
        skew_agg_id.as_str(),
        "eco.rejected",
        serde_json::json!({
            "eco_id": skew_id.as_str(),
            "rejected_by": engineer.id,
            "rejected_at": drafted.event.occurred_at - chrono::Duration::hours(2),
            "reason": "Rejected despite clock skew"
        }),
    );
    rej_env.occurred_at = drafted.event.occurred_at - chrono::Duration::hours(2);
    skew_store.append(&[rej_env]).unwrap();

    // Also append a duplicate eco.drafted event at a higher seq: replay must NOT reset Rejected back to Draft.
    let dup_draft_env = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &engineer.id,
        "ecm-skew",
        "eco",
        skew_agg_id.as_str(),
        "eco.drafted",
        drafted.event.payload.clone(),
    );
    skew_store.append(&[dup_draft_env]).unwrap();

    let replayed = EcmEngine::replay_from_store(&skew_store, &company, "ecm-skew-replay").unwrap();
    let eco_state = replayed.eco(&skew_id).unwrap();
    assert_eq!(
        eco_state.status,
        EcoStatus::Rejected,
        "seq-ordered replay must end in Rejected despite earlier occurred_at and duplicate eco.drafted"
    );
}

#[test]
fn rt4_p8_003_amend_po_line_fx_conversion_jpy_mxn_and_fx_guard() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let part = PartId::from("SERVO-AMP-400V");
    let engineer = actor_with_role("eng-fx", Role::Engineer, vec!["US01"]);
    let buyer = actor_with_role("buyer-fx", Role::Buyer, vec!["US01"]);

    let ledger = StockLedger::project(&store, &company).unwrap();

    // 1. JPY PO @ 15,000 JPY (FX 0.0067 USD/JPY -> 100.50 USD) and MXN PO @ 2,000.00 MXN (FX 0.05 USD/MXN -> 100.00 USD)
    let mut po_jpy = PurchaseOrder::draft(
        "PO-JPY-2026",
        company.clone(),
        plant.clone(),
        VendorId::from("V-TOKYO-MOTION"),
        Currency::JPY,
        Currency::USD,
        dec("0.0067"),
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Servo amplifier JPY".into(),
            ordered_qty: dec("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("15000"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 15)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_jpy.approve(&buyer, &store, "procure").unwrap();

    let mut po_mxn = PurchaseOrder::draft(
        "PO-MXN-2026",
        company.clone(),
        plant.clone(),
        VendorId::from("V-MTY-DRIVE"),
        Currency::MXN,
        Currency::USD,
        dec("0.05"),
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Servo amplifier MXN".into(),
            ordered_qty: dec("4"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("2000.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 20)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_mxn.approve(&buyer, &store, "procure").unwrap();

    let mut ecm = EcmEngine::new("ecm-fx");
    let eco_id = EcoId::from("ECO-FX-JPY-MXN");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Upgrade servo IGBT thermal rating".into(),
            description: "Mandatory safety upgrade raising unit cost from $100 to $115 USD".into(),
            reason: EcoReason::Safety,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: d(2026, 6, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("115.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();

    // 2. Non-positive fx_rate_to_functional on a crafted PO MUST be rejected during blast-radius analysis.
    let mut bad_po = po_jpy.clone();
    bad_po.fx_rate_to_functional = Decimal::ZERO;
    let err_fx = ecm
        .analyze_blast_radius(
            &store,
            &engineer,
            &eco_id,
            &BlastRadiusInput::without_scenes(&ledger, &[bad_po], &[]),
        )
        .expect_err("zero fx_rate_to_functional must be rejected");
    assert!(matches!(err_fx, ErpError::Validation(_)), "{err_fx:?}");

    // 3. Valid JPY + MXN POs produce exact currency-converted AmendPoLine actions on implement_eco!
    let pos = vec![po_jpy, po_mxn];
    ecm.analyze_blast_radius(
        &store,
        &engineer,
        &eco_id,
        &BlastRadiusInput::without_scenes(&ledger, &pos, &[]),
    )
    .unwrap();

    let mut registry = RevisionRegistry::new();
    registry
        .register(PartRevision {
            part_id: part,
            rev: Revision::from("A"),
            status: RevisionStatus::Released,
            effective_from: d(2025, 1, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("100.00"),
            supersedes: None,
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .unwrap();

    ecm.submit_for_approval(&store, &engineer, &eco_id).unwrap();
    ecm.approve_eco(&store, &engineer, &eco_id).unwrap();
    let impl_res = ecm
        .implement_eco(&store, &engineer, &eco_id, &mut registry)
        .unwrap();

    // 15,000 JPY + (15.00 USD / 0.0067) = 15,000 + 2,238.806... -> 17,239 JPY (0 decimal places!)
    assert!(
        impl_res.disposition_actions.iter().any(|a| matches!(
            a,
            DispositionAction::AmendPoLine {
                po_id,
                currency,
                new_unit_price,
                ..
            } if po_id == "PO-JPY-2026"
                && *currency == Currency::JPY
                && *new_unit_price == dec("17239")
        )),
        "expected JPY-converted AmendPoLine (17239 JPY, NOT 115), got: {:?}",
        impl_res.disposition_actions
    );

    // 115.00 USD / 0.05 = 2300.00 MXN
    assert!(
        impl_res.disposition_actions.iter().any(|a| matches!(
            a,
            DispositionAction::AmendPoLine {
                po_id,
                currency,
                new_unit_price,
                ..
            } if po_id == "PO-MXN-2026"
                && *currency == Currency::MXN
                && *new_unit_price == dec("2300.00")
        )),
        "expected MXN-converted AmendPoLine (2300.00 MXN), got: {:?}",
        impl_res.disposition_actions
    );
}

#[test]
fn rt4_p9_p1_13_14_15_and_rt3_p9_p0_01_ecm_multiccy_scoping_parent_wo_and_replay_guards() {
    use bomcad_ops::WorkOrderStatus;

    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let other_plant = PlantId::from("US-02");
    let part = PartId::from("BRK-P9");
    let conn = PartId::from("CONN-4PIN");
    let engineer = actor_with_role("eng-p9", Role::Engineer, vec!["US01"]);
    let buyer = actor_with_role("buyer-p9", Role::Buyer, vec!["US01"]);
    let admin = Actor::system_admin("admin-p9");

    // 1. RT4-P9-P1-13: USD ECO with PO(currency=USD, functional=MXN, fx=20) uses open_value_tx ($1,000 USD),
    //    NOT 20,000 MXN; and rejects mismatched StockPosition.currency / WorkOrder.currency.
    {
        let po_usd_mxn = PurchaseOrder::draft(
            "PO-USD-MXN",
            company.clone(),
            plant.clone(),
            VendorId::from("V-1"),
            Currency::USD,
            Currency::MXN,
            dec("20.00"),
            None,
            vec![PoLine {
                line_no: 10,
                part_id: part.clone(),
                description: "Bracket".into(),
                ordered_qty: dec("10"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: None,
            }],
            &buyer,
            &store,
            "procure",
        )
        .unwrap();
        let ledger_usd = StockLedger::project(&store, &company).unwrap();
        let mut ecm = EcmEngine::new("ecm-p9");
        let eco_id = EcoId::from("ECO-P9-CCY");
        ecm.draft_eco(
            &store,
            &engineer,
            DraftEcoInput {
                id: eco_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: part.clone(),
                from_rev: Revision::from("A"),
                to_rev: Revision::from("B"),
                title: "Safety bracket".into(),
                description: "Mandatory safety".into(),
                reason: EcoReason::Safety,
                interchangeability: Interchangeability::NonInterchangeable,
                wbs_id: None,
                effective_date: d(2026, 5, 1),
                serial_from: None,
                git_commit: None,
                currency: Currency::USD,
                before_bom: vec![],
                after_bom: vec![],
                before_unit_cost: Some(dec("100.00")),
                after_unit_cost: Some(dec("100.00")),
                before_scene: None,
                after_scene: None,
                rework_cost_per_unit: None,
            },
        )
        .unwrap();
        let res = ecm
            .analyze_blast_radius(
                &store,
                &engineer,
                &eco_id,
                &BlastRadiusInput::without_scenes(&ledger_usd, &[po_usd_mxn], &[]),
            )
            .unwrap();
        let rep = res.eco.blast_radius.as_ref().unwrap();
        assert_eq!(rep.affected_po_lines[0].open_exposure, dec("1000.00"));
        assert_eq!(rep.affected_po_lines[0].exposure_currency, Currency::USD);
        assert_eq!(rep.financial_impact.po_exposure, dec("1000.00"));

        // Mismatched StockPosition currency (MXN vs USD ECO) must return Err(Validation).
        let store_mxn = InMemoryEventStore::new();
        let policy_mxn = LedgerPolicy::new(Currency::MXN);
        LedgerService::post_movement(
            &store_mxn,
            &admin,
            &policy_mxn,
            MovementRequest::goods_receipt_po(
                company.clone(),
                plant.clone(),
                StorageLocation::from("FG01"),
                part.clone(),
                Qty::each(5),
                dec("2000.00"),
                d(2026, 4, 1),
                "GR-MXN",
            ),
        )
        .unwrap();
        let ledger_mxn = StockLedger::project(&store_mxn, &company).unwrap();
        let err = ecm
            .analyze_blast_radius(
                &store,
                &engineer,
                &eco_id,
                &BlastRadiusInput::without_scenes(&ledger_mxn, &[], &[]),
            )
            .unwrap_err();
        assert!(matches!(err, ErpError::Validation(_)));
    }

    // 2. RT4-P9-P1-14 & RT4-P9-P1-15:
    //    - Unrelated-WBS WO & PO under CustomerRequest ECO get ContinueOldRev / Keep.
    //    - Non-mandatory AdapterRequired with est_rework >= inventory_value gets UseAsIs (NOT Scrap).
    //    - Parent WO (ConsumesChangedPart) with issued_qty == 0 gets ReworkInPlace @ $0 and preserves parent revision!
    //    - Multi-line BOM removing 1 of 2 lines for CONN-4PIN does NOT treat CONN-4PIN as removed.
    {
        let store2 = InMemoryEventStore::new();
        let policy_usd = LedgerPolicy::new(Currency::USD);
        LedgerService::post_movement(
            &store2,
            &admin,
            &policy_usd,
            MovementRequest::goods_receipt_po(
                company.clone(),
                plant.clone(),
                StorageLocation::from("FG01"),
                part.clone(),
                Qty::each(2),
                dec("100.00"),
                d(2026, 4, 1),
                "GR-PART",
            ),
        )
        .unwrap();
        LedgerService::post_movement(
            &store2,
            &admin,
            &policy_usd,
            MovementRequest::goods_receipt_po(
                company.clone(),
                plant.clone(),
                StorageLocation::from("Q01"),
                conn.clone(),
                Qty::each(10),
                dec("10.00"),
                d(2026, 4, 1),
                "GR-CONN",
            )
            .with_bucket(StockBucket::ProjectQStock(WbsId::from("WBS-PRJ-A"))),
        )
        .unwrap();
        let ledger2 = StockLedger::project(&store2, &company).unwrap();

        let po_other_wbs = PurchaseOrder::draft(
            "PO-WBS-B",
            company.clone(),
            plant.clone(),
            VendorId::from("V-1"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 10,
                part_id: part.clone(),
                description: "Bracket for WBS-B".into(),
                ordered_qty: dec("5"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                weight_kg_per_unit: None,
                wbs_id: Some(WbsId::from("WBS-PRJ-B")),
                expected_delivery: None,
            }],
            &buyer,
            &store2,
            "procure",
        )
        .unwrap();

        let mut ops = OpsEngine::new("ops-p9");
        ops.register_work_center(WorkCenter::new(
            "WC-1",
            plant.clone(),
            "Bay 1",
            WorkCenterKind::Assembly,
            480,
            dec("50.00"),
            dec("50.00"),
            BusinessCalendar::standard_mon_fri("US-01"),
        ))
        .unwrap();
        ops.register_routing(Routing {
            id: RoutingId::from("RTG-1"),
            part_id: part.clone(),
            revision: Revision::from("A"),
            plant: plant.clone(),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::from("WC-1"),
                description: "Build".into(),
                setup_minutes: dec("10"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        })
        .unwrap();
        ops.register_routing(Routing {
            id: RoutingId::from("RTG-PARENT"),
            part_id: PartId::from("TROLLEY-ASM"),
            revision: Revision::from("G"),
            plant: plant.clone(),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::from("WC-1"),
                description: "Assemble".into(),
                setup_minutes: dec("10"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        })
        .unwrap();
        // Unrelated WBS-B WO (Planned, zero WIP)
        ops.create_work_order(
            &store2,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::from("WO-WBS-B"),
                company: company.clone(),
                plant: plant.clone(),
                part_id: part.clone(),
                revision: Revision::from("A"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::from("RTG-1"),
                wbs_id: Some(WbsId::from("WBS-PRJ-B")),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(dec("100.00")),
                planned_start: d(2026, 4, 1),
                planned_due: d(2026, 4, 20),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap();
        // Parent assembly WO on WBS-A with $500,000 sunk WIP but 0 issued qty of changed child part!
        ops.create_work_order(
            &store2,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::from("WO-PARENT-G"),
                company: company.clone(),
                plant: plant.clone(),
                part_id: PartId::from("TROLLEY-ASM"),
                revision: Revision::from("G"),
                planned_qty: Qty::each(1),
                routing_id: RoutingId::from("RTG-PARENT"),
                wbs_id: Some(WbsId::from("WBS-PRJ-A")),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(dec("500000.00")),
                planned_start: d(2026, 4, 1),
                planned_due: d(2026, 4, 20),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: part.clone(),
                    required_qty: Qty::each(1),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: dec("50.00"),
                    storage_location: StorageLocation::from("FG01"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
        let mut wos: Vec<_> = ops.work_orders().values().cloned().collect();
        for w in &mut wos {
            if w.id == WorkOrderId::from("WO-PARENT-G") {
                w.status = WorkOrderStatus::InProgress;
                w.wip_functional_balance = dec("500000.00");
            }
        }

        let mut ecm = EcmEngine::new("ecm-p9-b");
        let eco_id = EcoId::from("ECO-P9-WBS-A");
        ecm.draft_eco(
            &store2,
            &engineer,
            DraftEcoInput {
                id: eco_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: part.clone(),
                from_rev: Revision::from("A"),
                to_rev: Revision::from("B"),
                title: "Customer WBS-A change".into(),
                description: "Remove line 20 of CONN-4PIN (keep line 10)".into(),
                reason: EcoReason::CustomerRequest,
                interchangeability: Interchangeability::NonInterchangeable,
                wbs_id: Some(WbsId::from("WBS-PRJ-A")),
                effective_date: d(2026, 5, 1),
                serial_from: None,
                git_commit: None,
                currency: Currency::USD,
                before_bom: vec![
                    RevisionBomLine {
                        line_no: 10,
                        component_part_id: conn.clone(),
                        component_rev: None,
                        qty: Qty::each(1),
                        unit_cost: dec("10.00"),
                        reference_designator: Some("J1".into()),
                        notes: None,
                    },
                    RevisionBomLine {
                        line_no: 20,
                        component_part_id: conn.clone(),
                        component_rev: None,
                        qty: Qty::each(1),
                        unit_cost: dec("10.00"),
                        reference_designator: Some("J2".into()),
                        notes: None,
                    },
                ],
                after_bom: vec![RevisionBomLine {
                    line_no: 10,
                    component_part_id: conn.clone(),
                    component_rev: None,
                    qty: Qty::each(1),
                    unit_cost: dec("10.00"),
                    reference_designator: Some("J1".into()),
                    notes: None,
                }],
                before_unit_cost: Some(dec("100.00")),
                after_unit_cost: Some(dec("90.00")),
                before_scene: None,
                after_scene: None,
                rework_cost_per_unit: None,
            },
        )
        .unwrap();
        let rep = ecm
            .analyze_blast_radius(
                &store2,
                &engineer,
                &eco_id,
                &BlastRadiusInput::without_scenes(&ledger2, &[po_other_wbs], &wos),
            )
            .unwrap()
            .eco
            .blast_radius
            .unwrap();

        // CONN-4PIN is still in after_bom line 10 -> MUST NOT be in removed_or_replaced_parts or affected_stock!
        assert!(!rep.bom_diff.removed_or_replaced_parts().contains(&conn));
        assert!(!rep.affected_stock.iter().any(|s| s.part_id == conn));

        // Unrelated WBS-B PO -> Keep!
        assert_eq!(rep.affected_po_lines[0].recommended_disposition, PoDisposition::Keep);

        // Unrelated WBS-B WO -> ContinueOldRev!
        let wo_b = rep
            .affected_work_orders
            .iter()
            .find(|w| w.work_order_id == WorkOrderId::from("WO-WBS-B"))
            .unwrap();
        assert_eq!(wo_b.recommended_disposition, WipDisposition::ContinueOldRev);

        // Parent WO with issued_qty == 0 -> ReworkInPlace @ $0 (NOT $500k ScrapWip!) and target_revision == "G"!
        let wo_parent = rep
            .affected_work_orders
            .iter()
            .find(|w| w.work_order_id == WorkOrderId::from("WO-PARENT-G"))
            .unwrap();
        assert_eq!(wo_parent.recommended_disposition, WipDisposition::ReworkInPlace);
        assert_eq!(wo_parent.rework_cost, Decimal::ZERO);
        assert_eq!(wo_parent.scrap_writeoff, Decimal::ZERO);
        let actions = rep.build_disposition_actions(
            &Revision::from("B"),
            dec("90.00"),
            &Interchangeability::NonInterchangeable,
        );
        assert!(actions.iter().any(|a| matches!(
            a,
            DispositionAction::ReworkWorkOrderInPlace {
                work_order_id,
                part_id,
                target_revision,
                ..
            } if work_order_id == &WorkOrderId::from("WO-PARENT-G")
                && part_id == &PartId::from("TROLLEY-ASM")
                && target_revision == &Revision::from("G")
        )));

        // Non-mandatory AdapterRequired with est_rework >= inventory_value -> UseAsIs (NOT Scrap).
        let eco_opt = EcoId::from("ECO-P9-OPT-ADAPT");
        ecm.draft_eco(
            &store2,
            &engineer,
            DraftEcoInput {
                id: eco_opt.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: part.clone(),
                from_rev: Revision::from("A"),
                to_rev: Revision::from("B"),
                title: "Optional improvement".into(),
                description: "Design improvement with expensive adapter".into(),
                reason: EcoReason::DesignImprovement,
                interchangeability: Interchangeability::AdapterRequired(PartId::from("KIT-1")),
                wbs_id: None,
                effective_date: d(2026, 5, 1),
                serial_from: None,
                git_commit: None,
                currency: Currency::USD,
                before_bom: vec![],
                after_bom: vec![RevisionBomLine {
                    line_no: 10,
                    component_part_id: conn.clone(),
                    component_rev: None,
                    qty: Qty::each(1),
                    unit_cost: dec("10.00"),
                    reference_designator: Some("J1".into()),
                    notes: None,
                }],
                before_unit_cost: Some(dec("100.00")),
                after_unit_cost: Some(dec("100.00")),
                before_scene: None,
                after_scene: None,
                rework_cost_per_unit: Some(dec("500.00")),
            },
        )
        .unwrap();
        let rep_opt = ecm
            .analyze_blast_radius(
                &store2,
                &engineer,
                &eco_opt,
                &BlastRadiusInput::without_scenes(&ledger2, &[], &[]),
            )
            .unwrap()
            .eco
            .blast_radius
            .unwrap();
        assert_eq!(rep_opt.affected_stock[0].recommended_disposition, StockDisposition::UseAsIs);
        assert_eq!(rep_opt.affected_stock[0].scrap_writeoff, Decimal::ZERO);

        // 3. RT3-P9-P0-01: EcoEngine::replay_from_store ignores cross-plant and invalid-state eco.approved/implemented.
        let eco_opt_agg_id = EcmEngine::aggregate_id(&company, &eco_opt);
        store2
            .append(&[
                EventEnvelope::new(
                    company.clone(),
                    Some(other_plant),
                    "rogue",
                    "rogue",
                    "eco",
                    eco_opt_agg_id.as_str(),
                    "eco.approved",
                    serde_json::json!({
                        "eco_id": eco_opt.as_str(),
                        "approved_by": "rogue",
                        "approved_at": "2026-05-02T00:00:00Z"
                    }),
                ),
                EventEnvelope::new(
                    company.clone(),
                    Some(plant.clone()),
                    "rogue",
                    "rogue",
                    "eco",
                    eco_opt_agg_id.as_str(),
                    "eco.implemented",
                    serde_json::json!({
                        "eco_id": eco_opt.as_str(),
                        "implemented_by": "rogue",
                        "implemented_at": "2026-05-03T00:00:00Z"
                    }),
                ),
            ])
            .unwrap();
        let replayed_ecm = EcmEngine::replay_from_store(&store2, &company, "ecm-replay").unwrap();
        assert_eq!(replayed_ecm.eco(&eco_opt).unwrap().status, EcoStatus::Analyzed);
    }
}

#[test]
fn regression_rt4_p10_p0_11_cross_plant_rbac_scoping_and_multi_plant_auth() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant_1 = PlantId::from("US-01");
    let plant_2 = PlantId::from("US-02");
    let part = PartId::from("BRK-CROSS-PLANT");

    let admin = Actor::system_admin("admin-p10");
    let eng_us01 = Actor {
        id: "eng_us01".into(),
        display_name: "US-01 Engineer".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![company.clone()],
        allowed_plants: vec![plant_1.clone()],
    };
    let eng_all_us = actor_with_role("eng_all_us", Role::Engineer, vec!["US01"]);
    let buyer = actor_with_role("buyer-us", Role::Buyer, vec!["US01"]);

    // Seed stock in BOTH US-01 ($200) and restricted US-02 ($50,000).
    let policy = LedgerPolicy::new(Currency::USD);
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG01",
            part.clone(),
            Qty::each(2),
            dec("100.00"),
            d(2026, 4, 1),
            "GR-US01",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-02",
            "FG02",
            part.clone(),
            Qty::each(500),
            dec("100.00"),
            d(2026, 4, 1),
            "GR-US02-SECRET",
        ),
    )
    .unwrap();
    let stock_ledger = StockLedger::project(&store, &company).unwrap();

    // Seed open POs in US-01 ($300) and restricted US-02 ($40,000).
    let mut po_us01 = PurchaseOrder::draft(
        "PO-US01-01",
        company.clone(),
        plant_1.clone(),
        VendorId::from("V-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "US-01 bracket".into(),
            ordered_qty: dec("3"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_us01.approve(&buyer, &store, "procure").unwrap();

    let mut po_us02 = PurchaseOrder::draft(
        "PO-US02-SECRET",
        company.clone(),
        plant_2.clone(),
        VendorId::from("V-SECRET"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "US-02 secret bracket".into(),
            ordered_qty: dec("400"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_us02.approve(&buyer, &store, "procure").unwrap();

    // Seed in-flight WorkOrders in US-01 ($160 WIP) and restricted US-02 ($80,000 WIP).
    let mut ops = OpsEngine::new("ops-p10");
    for (wc_id, pl) in [("WC-US01", &plant_1), ("WC-US02", &plant_2)] {
        ops.register_work_center(WorkCenter::new(
            wc_id,
            pl.clone(),
            "Mill",
            WorkCenterKind::Cnc,
            480,
            dec("50.00"),
            dec("50.00"),
            BusinessCalendar::standard_mon_fri(pl.as_str()),
        ))
        .unwrap();
        ops.register_routing(Routing {
            id: RoutingId::from(format!("RTG-{pl}")),
            part_id: part.clone(),
            revision: Revision::from("A"),
            plant: pl.clone(),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::from(wc_id),
                description: "Machine".into(),
                setup_minutes: dec("10"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        })
        .unwrap();
    }
    for (wo_id, pl, qty, unit_cost) in [
        ("WO-US01-1", &plant_1, 2i64, dec("80.00")),
        ("WO-US02-SECRET", &plant_2, 1000i64, dec("80.00")),
    ] {
        ops.create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::from(wo_id),
                company: company.clone(),
                plant: pl.clone(),
                part_id: part.clone(),
                revision: Revision::from("A"),
                planned_qty: Qty::each(qty),
                routing_id: RoutingId::from(format!("RTG-{pl}")),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(dec("100.00")),
                planned_start: d(2026, 4, 1),
                planned_due: d(2026, 5, 1),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::from("RAW-BLANK"),
                    required_qty: Qty::each(qty),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: unit_cost,
                    storage_location: StorageLocation::from("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
        ops.release_work_order(&store, &admin, &WorkOrderId::from(wo_id), d(2026, 4, 1))
            .unwrap();
        ops.issue_kit(&store, &admin, &WorkOrderId::from(wo_id), d(2026, 4, 2), None)
            .unwrap();
    }

    let pos = vec![po_us01, po_us02];
    let wos: Vec<_> = ops.work_orders().values().cloned().collect();

    let mut reg = RevisionRegistry::new();
    reg.register(PartRevision {
        part_id: part.clone(),
        rev: Revision::from("A"),
        status: RevisionStatus::Released,
        effective_from: d(2025, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("100.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();

    // 1. Plant-scoped ECO drafted, analyzed, approved, and implemented by eng_us01 ONLY touches US-01!
    let mut ecm = EcmEngine::new("ecm-p10-rbac");
    let eco_id = EcoId::from("ECO-US01-SCOPED");
    ecm.draft_eco(
        &store,
        &eng_us01,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant_1.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "US-01 safety cutover".into(),
            description: "Must not disclose or scrap US-02".into(),
            reason: EcoReason::Safety,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: d(2026, 5, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("120.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();

    let mut plant_scoped_input = BlastRadiusInput::without_scenes(&stock_ledger, &pos, &wos);
    plant_scoped_input.options.cancel_open_pos_for_resourcing = true;
    let analyzed = ecm
        .analyze_blast_radius(&store, &eng_us01, &eco_id, &plant_scoped_input)
        .unwrap();
    let rep = analyzed.eco.blast_radius.as_ref().unwrap();
    assert_eq!(rep.affected_stock.len(), 1);
    assert_eq!(rep.affected_stock[0].plant, plant_1);
    assert_eq!(rep.affected_po_lines.len(), 1);
    assert_eq!(rep.affected_po_lines[0].po_id, "PO-US01-01");
    assert_eq!(rep.affected_po_lines[0].plant, Some(plant_1.clone()));
    assert_eq!(rep.affected_work_orders.len(), 1);
    assert_eq!(
        rep.affected_work_orders[0].work_order_id,
        WorkOrderId::from("WO-US01-1")
    );
    // Financials reflect ONLY US-01: $200 stock + $160 WIP = $360 scrap; $300 PO exposure.
    assert_eq!(rep.financial_impact.scrap_writeoff, dec("360.00"));
    assert_eq!(rep.financial_impact.po_exposure, dec("300.00"));

    ecm.submit_for_approval(&store, &eng_us01, &eco_id).unwrap();
    ecm.approve_eco(&store, &eng_us01, &eco_id).unwrap();
    let mut reg_scoped = reg.clone();
    let impl_res = ecm
        .implement_eco(&store, &eng_us01, &eco_id, &mut reg_scoped)
        .unwrap();
    assert_eq!(impl_res.disposition_actions.len(), 3);
    assert!(!impl_res.disposition_actions.iter().any(|a| match a {
        DispositionAction::ScrapStock { stock_key, .. } => stock_key.plant == plant_2,
        DispositionAction::CancelPoLine { po_id, .. }
        | DispositionAction::AmendPoLine { po_id, .. } => po_id == "PO-US02-SECRET",
        DispositionAction::ScrapWorkOrderWip { work_order_id, .. } => {
            work_order_id == &WorkOrderId::from("WO-US02-SECRET")
        }
        _ => false,
    }));

    // 2. Company-wide opt-in (`include_all_company_plants = true`) enforces Authorizer::check on EVERY affected plant!
    let eco_co_id = EcoId::from("ECO-US01-COMPANYWIDE");
    ecm.draft_eco(
        &store,
        &eng_us01,
        DraftEcoInput {
            id: eco_co_id.clone(),
            company: company.clone(),
            plant: plant_1.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Company-wide cutover".into(),
            description: "Requires cross-plant authorization".into(),
            reason: EcoReason::Safety,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: d(2026, 5, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("120.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();

    let mut all_plants_input = BlastRadiusInput::without_scenes(&stock_ledger, &pos, &wos);
    all_plants_input.options.include_all_company_plants = true;

    // Restricted actor eng_us01 cannot analyze company-wide ECO touching US-02!
    let err_analyze = ecm
        .analyze_blast_radius(&store, &eng_us01, &eco_co_id, &all_plants_input)
        .expect_err("eng_us01 must be rejected before disclosing US-02 financials");
    assert!(matches!(err_analyze, ErpError::Unauthorized { .. }));

    // Company-wide engineer succeeds and sees both plants.
    let co_analyzed = ecm
        .analyze_blast_radius(&store, &eng_all_us, &eco_co_id, &all_plants_input)
        .unwrap();
    let co_rep = co_analyzed.eco.blast_radius.as_ref().unwrap();
    assert_eq!(co_rep.affected_stock.len(), 2);
    assert_eq!(co_rep.affected_po_lines.len(), 2);
    assert_eq!(co_rep.affected_work_orders.len(), 2);
    assert!(co_rep.affected_plants().contains(&plant_1));
    assert!(co_rep.affected_plants().contains(&plant_2));

    // Restricted actor eng_us01 cannot submit, reject, approve, or implement an ECO whose blast radius affects US-02!
    assert!(matches!(
        ecm.submit_for_approval(&store, &eng_us01, &eco_co_id),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        ecm.reject_eco(&store, &eng_us01, &eco_co_id, "blocked"),
        Err(ErpError::Unauthorized { .. })
    ));
    ecm.submit_for_approval(&store, &eng_all_us, &eco_co_id)
        .unwrap();
    assert!(matches!(
        ecm.approve_eco(&store, &eng_us01, &eco_co_id),
        Err(ErpError::Unauthorized { .. })
    ));
    ecm.approve_eco(&store, &eng_all_us, &eco_co_id).unwrap();
    let mut reg_co = reg.clone();
    assert!(matches!(
        ecm.implement_eco(&store, &eng_us01, &eco_co_id, &mut reg_co),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(
        reg_co.get(&part, &Revision::from("B")).is_none(),
        "rejected cross-plant implement_eco must not mutate revision registry"
    );

    // Company-wide engineer can implement across both plants.
    let co_impl = ecm
        .implement_eco(&store, &eng_all_us, &eco_co_id, &mut reg_co)
        .unwrap();
    assert_eq!(co_impl.disposition_actions.len(), 6);
}

#[test]
fn regression_rt4_p10_p1_17_po_amendment_reconciliation_uom_and_exposure_currency() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let part = PartId::from("VALVE-P17");
    let engineer = actor_with_role("eng-p17", Role::Engineer, vec!["US01"]);
    let buyer = actor_with_role("buyer-p17", Role::Buyer, vec!["US01"]);
    let ledger = StockLedger::project(&store, &company).unwrap();

    let mut base_reg = RevisionRegistry::new();
    base_reg
        .register(PartRevision {
            part_id: part.clone(),
            rev: Revision::from("A"),
            status: RevisionStatus::Released,
            effective_from: d(2025, 1, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("100.00"),
            supersedes: None,
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .unwrap();

    // 1. Negotiated vendor discount ($80 vs $100 standard) + ECO cost increase ($100 -> $120 = +$20/Ea):
    //    FinancialImpact.po_amendment_cost_delta == +$2,000 AND AmendPoLine.new_unit_price == $100.00!
    let mut po_disc = PurchaseOrder::draft(
        "PO-DISC-100",
        company.clone(),
        plant.clone(),
        VendorId::from("V-DISC"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Negotiated discount valve".into(),
            ordered_qty: dec("100"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("80.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_disc.approve(&buyer, &store, "procure").unwrap();

    // 2. PO line in Pair UoM (50 Pair = 100 Ea @ $160/Pair = $8,000):
    //    +$20/Ea = +$40/Pair -> new_unit_price == $200.00/Pair, amendment_cost_delta == +$2,000.00!
    let mut po_pair = PurchaseOrder::draft(
        "PO-PAIR-50",
        company.clone(),
        plant.clone(),
        VendorId::from("V-PAIR"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Valve sold in pairs".into(),
            ordered_qty: dec("50"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Pair,
            unit_price: dec("160.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_pair.approve(&buyer, &store, "procure").unwrap();

    // 3. PO where po.currency == eco.currency (USD) != po.functional_currency (EUR):
    //    open_exposure MUST be USD ($800.00) AND exposure_currency MUST be USD (NOT EUR)!
    let mut po_usd_eur = PurchaseOrder::draft(
        "PO-USD-FUNC-EUR",
        company.clone(),
        plant.clone(),
        VendorId::from("V-EU-SUB"),
        Currency::USD,
        Currency::EUR,
        dec("0.90"),
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "USD PO on EUR entity".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("80.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_usd_eur.approve(&buyer, &store, "procure").unwrap();

    let mut ecm = EcmEngine::new("ecm-p17");
    let eco_id = EcoId::from("ECO-P17-PRICE");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Valve seat upgrade (+$20/ea)".into(),
            description: "Standard cost $100 -> $120".into(),
            reason: EcoReason::Safety,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: d(2026, 6, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("120.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();

    let pos = vec![po_disc, po_pair, po_usd_eur];
    let analyzed = ecm
        .analyze_blast_radius(
            &store,
            &engineer,
            &eco_id,
            &BlastRadiusInput::without_scenes(&ledger, &pos, &[]),
        )
        .unwrap();
    let rep = analyzed.eco.blast_radius.as_ref().unwrap();

    let line_disc = rep
        .affected_po_lines
        .iter()
        .find(|p| p.po_id == "PO-DISC-100")
        .unwrap();
    assert_eq!(line_disc.open_exposure, dec("8000.00"));
    assert_eq!(line_disc.amendment_cost_delta, dec("2000.00"));
    assert_eq!(line_disc.amended_unit_price, Some(dec("100.00")));
    assert_eq!(line_disc.exposure_currency, Currency::USD);

    let line_pair = rep
        .affected_po_lines
        .iter()
        .find(|p| p.po_id == "PO-PAIR-50")
        .unwrap();
    assert_eq!(line_pair.open_exposure, dec("8000.00"));
    assert_eq!(line_pair.amendment_cost_delta, dec("2000.00"));
    assert_eq!(line_pair.amended_unit_price, Some(dec("200.00")));
    assert_eq!(line_pair.exposure_currency, Currency::USD);

    let line_usd_eur = rep
        .affected_po_lines
        .iter()
        .find(|p| p.po_id == "PO-USD-FUNC-EUR")
        .unwrap();
    assert_eq!(line_usd_eur.open_exposure, dec("800.00"));
    assert_eq!(line_usd_eur.exposure_currency, Currency::USD);
    assert_eq!(line_usd_eur.functional_currency, Currency::EUR);
    assert_eq!(line_usd_eur.amendment_cost_delta, dec("200.00"));
    assert_eq!(line_usd_eur.amended_unit_price, Some(dec("100.00")));

    // Total PO amendment delta = $2,000 + $2,000 + $200 = $4,200.00.
    assert_eq!(rep.financial_impact.po_amendment_cost_delta, dec("4200.00"));

    ecm.submit_for_approval(&store, &engineer, &eco_id).unwrap();
    ecm.approve_eco(&store, &engineer, &eco_id).unwrap();
    let mut reg = base_reg.clone();
    let impl_res = ecm
        .implement_eco(&store, &engineer, &eco_id, &mut reg)
        .unwrap();

    // Verify AmendPoLine.new_unit_price reconciles EXACTLY with FinancialImpact for all 3 POs!
    assert!(impl_res.disposition_actions.iter().any(|a| matches!(
        a,
        DispositionAction::AmendPoLine {
            po_id,
            new_unit_price,
            currency,
            ..
        } if po_id == "PO-DISC-100" && *new_unit_price == dec("100.00") && *currency == Currency::USD
    )));
    assert!(impl_res.disposition_actions.iter().any(|a| matches!(
        a,
        DispositionAction::AmendPoLine {
            po_id,
            new_unit_price,
            currency,
            ..
        } if po_id == "PO-PAIR-50" && *new_unit_price == dec("200.00") && *currency == Currency::USD
    )));
    assert!(impl_res.disposition_actions.iter().any(|a| matches!(
        a,
        DispositionAction::AmendPoLine {
            po_id,
            new_unit_price,
            currency,
            ..
        } if po_id == "PO-USD-FUNC-EUR" && *new_unit_price == dec("100.00") && *currency == Currency::USD
    )));

    // 4. Incompatible (Kg vs Ea) and ambiguous (Pack vs Ea) PO line UoMs are rejected!
    for (bad_po_id, bad_unit) in [("PO-BAD-KG", Unit::Kg), ("PO-BAD-PACK", Unit::Pack)] {
        let bad_po = PurchaseOrder::draft(
            bad_po_id,
            company.clone(),
            plant.clone(),
            VendorId::from("V-BAD"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 10,
                part_id: part.clone(),
                description: "Bad UoM PO".into(),
                ordered_qty: dec("5"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: bad_unit,
                unit_price: dec("100.00"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: None,
            }],
            &buyer,
            &store,
            "procure",
        )
        .unwrap();
        let eco_uom_id = EcoId::from(format!("ECO-UOM-{bad_po_id}"));
        ecm.draft_eco(
            &store,
            &engineer,
            DraftEcoInput {
                id: eco_uom_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: part.clone(),
                from_rev: Revision::from("A"),
                to_rev: Revision::from("B"),
                title: "UoM validation".into(),
                description: "Reject incompatible PO UoM".into(),
                reason: EcoReason::Safety,
                interchangeability: Interchangeability::DropIn,
                wbs_id: None,
                effective_date: d(2026, 6, 1),
                serial_from: None,
                git_commit: None,
                currency: Currency::USD,
                before_bom: vec![],
                after_bom: vec![],
                before_unit_cost: Some(dec("100.00")),
                after_unit_cost: Some(dec("120.00")),
                before_scene: None,
                after_scene: None,
                rework_cost_per_unit: None,
            },
        )
        .unwrap();
        let err = ecm
            .analyze_blast_radius(
                &store,
                &engineer,
                &eco_uom_id,
                &BlastRadiusInput::without_scenes(&ledger, &[bad_po], &[]),
            )
            .expect_err("incompatible or ambiguous PO line UoM must fail validation");
        assert!(matches!(err, ErpError::Validation(_)), "{err:?}");
    }

    // 5. Large cost reduction clamping at $0 reconciles amendment_cost_delta with clamped $0 price!
    let mut po_clamp = PurchaseOrder::draft(
        "PO-CLAMP-0",
        company.clone(),
        plant.clone(),
        VendorId::from("V-CLAMP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 10,
            part_id: part.clone(),
            description: "Clamped price line".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("80.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &buyer,
        &store,
        "procure",
    )
    .unwrap();
    po_clamp.approve(&buyer, &store, "procure").unwrap();
    let eco_clamp = EcoId::from("ECO-CLAMP-0");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_clamp.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Huge cost down".into(),
            description: "Price clamps at $0".into(),
            reason: EcoReason::Safety,
            interchangeability: Interchangeability::DropIn,
            wbs_id: None,
            effective_date: d(2026, 6, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("10.00")), // -$90 delta on $80 PO -> clamps to $0 (-$80/ea)
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();
    let rep_clamp = ecm
        .analyze_blast_radius(
            &store,
            &engineer,
            &eco_clamp,
            &BlastRadiusInput::without_scenes(&ledger, &[po_clamp], &[]),
        )
        .unwrap()
        .eco
        .blast_radius
        .unwrap();
    assert_eq!(rep_clamp.affected_po_lines[0].amended_unit_price, Some(dec("0.00")));
    assert_eq!(rep_clamp.affected_po_lines[0].amendment_cost_delta, dec("-800.00"));
}

#[test]
fn regression_rt4_p10_p1_18_supersession_status_serial_bounds_and_date_overlaps() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let engineer = actor_with_role("eng-p18", Role::Engineer, vec!["US01"]);
    let ledger = StockLedger::project(&store, &company).unwrap();
    let part = PartId::from("GEARBOX-P18");

    let mut reg = RevisionRegistry::new();
    reg.register(PartRevision {
        part_id: part.clone(),
        rev: Revision::from("A"),
        status: RevisionStatus::Released,
        effective_from: d(2026, 1, 1),
        effective_to: Some(d(2026, 12, 31)),
        serial_from: Some("SN-001".into()),
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("500.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();
    reg.register(PartRevision {
        part_id: part.clone(),
        rev: Revision::from("D-DRAFT"),
        status: RevisionStatus::Draft,
        effective_from: d(2026, 2, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("510.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();
    reg.register(PartRevision {
        part_id: part.clone(),
        rev: Revision::from("0-OBS"),
        status: RevisionStatus::Obsolete,
        effective_from: d(2024, 1, 1),
        effective_to: Some(d(2025, 12, 31)),
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("450.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();

    let make_candidate = |rev: &str, eff: NaiveDate, sf: Option<&str>| PartRevision {
        part_id: part.clone(),
        rev: Revision::from(rev),
        status: RevisionStatus::Released,
        effective_from: eff,
        effective_to: None,
        serial_from: sf.map(str::to_string),
        serial_to: None,
        git_commit: None,
        bom_lines: vec![],
        unit_cost: dec("520.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    };

    // 1. Typo/unregistered from_rev='Z' when Rev A is Released MUST fail (no dual Released!).
    assert!(matches!(
        reg.release_superseding_revision(
            &Revision::from("Z"),
            make_candidate("B", d(2026, 6, 1), Some("SN-100"))
        ),
        Err(ErpError::Validation(_))
    ));
    assert!(reg.get(&part, &Revision::from("B")).is_none());
    assert_eq!(reg.current_released(&part).unwrap().rev, Revision::from("A"));

    // Also verify through EcmEngine::implement_eco with typo from_rev='Z'!
    let mut ecm = EcmEngine::new("ecm-p18");
    let eco_typo = EcoId::from("ECO-TYPO-Z");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_typo.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("Z"),
            to_rev: Revision::from("B"),
            title: "Typo from_rev".into(),
            description: "Must fail implement_eco".into(),
            reason: EcoReason::DesignImprovement,
            interchangeability: Interchangeability::DropIn,
            wbs_id: None,
            effective_date: d(2026, 6, 1),
            serial_from: Some("SN-100".into()),
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("500.00")),
            after_unit_cost: Some(dec("520.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();
    ecm.analyze_blast_radius(
        &store,
        &engineer,
        &eco_typo,
        &BlastRadiusInput::without_scenes(&ledger, &[], &[]),
    )
    .unwrap();
    ecm.submit_for_approval(&store, &engineer, &eco_typo).unwrap();
    ecm.approve_eco(&store, &engineer, &eco_typo).unwrap();
    assert!(matches!(
        ecm.implement_eco(&store, &engineer, &eco_typo, &mut reg),
        Err(ErpError::Validation(_))
    ));
    assert!(reg.get(&part, &Revision::from("B")).is_none());

    // 2. Superseding a Draft or Obsolete from_rev MUST fail!
    assert!(matches!(
        reg.release_superseding_revision(
            &Revision::from("D-DRAFT"),
            make_candidate("B", d(2026, 6, 1), None)
        ),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        reg.release_superseding_revision(
            &Revision::from("0-OBS"),
            make_candidate("B", d(2026, 6, 1), None)
        ),
        Err(ErpError::Validation(_))
    ));

    // 3. Inverted effective_from (< old.effective_from) and inverted/equal serial_from MUST fail!
    assert!(matches!(
        reg.release_superseding_revision(
            &Revision::from("A"),
            make_candidate("B", d(2025, 12, 31), Some("SN-100"))
        ),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        reg.release_superseding_revision(
            &Revision::from("A"),
            make_candidate("B", d(2026, 6, 1), Some("SN-001"))
        ),
        Err(ErpError::Validation(_))
    ));

    // 4. Valid cutover clamps pre-existing effective_to (2026-12-31 -> 2026-05-31) AND bounds serial_to (SN-099)!
    let (released_b, sup_a) = reg
        .release_superseding_revision(
            &Revision::from("A"),
            make_candidate("B", d(2026, 6, 1), Some("SN-100")),
        )
        .unwrap();
    let sup_a = sup_a.expect("Rev A superseded");
    assert_eq!(released_b.status, RevisionStatus::Released);
    assert_eq!(sup_a.status, RevisionStatus::Superseded);
    assert_eq!(sup_a.effective_to, Some(d(2026, 5, 31)));
    assert_eq!(sup_a.serial_to.as_deref(), Some("SN-099"));

    // Rev A is NO LONGER effective for SN-100 or SN-200, and NO LONGER overlaps on 2026-06-01!
    let rev_a_stored = reg.get(&part, &Revision::from("A")).unwrap();
    assert!(rev_a_stored.is_effective_for_serial("SN-001"));
    assert!(rev_a_stored.is_effective_for_serial("SN-099"));
    assert!(!rev_a_stored.is_effective_for_serial("SN-100"));
    assert!(!rev_a_stored.is_effective_for_serial("SN-200"));
    assert!(rev_a_stored.is_effective_on(d(2026, 5, 31)));
    assert!(!rev_a_stored.is_effective_on(d(2026, 6, 1)));
    assert_eq!(reg.resolve_by_serial(&part, "SN-050").unwrap().rev, Revision::from("A"));
    assert_eq!(reg.resolve_by_serial(&part, "SN-100").unwrap().rev, Revision::from("B"));
    assert_eq!(reg.resolve_by_serial(&part, "SN-200").unwrap().rev, Revision::from("B"));
    assert_eq!(reg.resolve_by_date(&part, d(2026, 5, 31)).unwrap().rev, Revision::from("A"));
    assert_eq!(reg.resolve_by_date(&part, d(2026, 6, 1)).unwrap().rev, Revision::from("B"));
}

#[test]
fn regression_rt4_p10_p1_19_parent_wo_component_scrap_rev_filter_proration_and_negative_wip() {
    use bomcad_ops::WorkOrderStatus;

    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let bracket = PartId::from("BRK-P19");
    let crane = PartId::from("CRANE-200K");
    let admin = Actor::system_admin("admin-p19");
    let engineer = actor_with_role("eng-p19", Role::Engineer, vec!["US01"]);

    // Seed a negative ledger WIP balance (-$500) on WO-NEG-LEDGER via GR from order without prior GI.
    let policy = LedgerPolicy::new(Currency::USD);
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_from_order(
            "US01",
            "US-01",
            "FG01",
            bracket.clone(),
            Qty::each(5),
            dec("100.00"),
            d(2026, 4, 2),
            "WO-NEG-LEDGER",
        ),
    )
    .unwrap();
    let ledger = StockLedger::project(&store, &company).unwrap();
    assert_eq!(ledger.wip_balance_for_order("WO-NEG-LEDGER"), dec("-500.00"));

    let mut ops = OpsEngine::new("ops-p19");
    ops.register_work_center(WorkCenter::new(
        "WC-P19",
        plant.clone(),
        "Crane Bay",
        WorkCenterKind::Assembly,
        480,
        dec("100.00"),
        dec("100.00"),
        BusinessCalendar::standard_mon_fri("US-01"),
    ))
    .unwrap();
    for (rtg_id, p, r) in [
        ("RTG-BRK-A", &bracket, "A"),
        ("RTG-BRK-B", &bracket, "B"),
        ("RTG-BRK-C", &bracket, "C"),
        ("RTG-CRANE", &crane, "A"),
    ] {
        ops.register_routing(Routing {
            id: RoutingId::from(rtg_id),
            part_id: p.clone(),
            revision: Revision::from(r),
            plant: plant.clone(),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::from("WC-P19"),
                description: "Build".into(),
                setup_minutes: dec("10"),
                run_minutes_per_unit: dec("10"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        })
        .unwrap();
    }

    // 1. Parent WO for $200k crane with 2x $100 brackets issued (mandatory ECO, rework_cost_per_unit=None).
    ops.create_work_order(
        &store,
        &admin,
        CreateWorkOrderInput {
            id: WorkOrderId::from("WO-CRANE-200K"),
            company: company.clone(),
            plant: plant.clone(),
            part_id: crane.clone(),
            revision: Revision::from("A"),
            planned_qty: Qty::each(1),
            routing_id: RoutingId::from("RTG-CRANE"),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("200000.00")),
            planned_start: d(2026, 4, 1),
            planned_due: d(2026, 6, 1),
            git_commit: None,
            reservations: vec![ComponentReservation {
                part_id: bracket.clone(),
                required_qty: Qty::each(2),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: dec("100.00"),
                storage_location: StorageLocation::from("FG01"),
                backflush: false,
            }],
        },
    )
    .unwrap();

    // 2. PrimaryPart WOs at Rev A (affected), Rev B (target -> excluded), and Rev C (newer -> MUST NOT be swept!).
    for (wo_id, rev, rtg_id) in [
        ("WO-BRK-A", "A", "RTG-BRK-A"),
        ("WO-BRK-B", "B", "RTG-BRK-B"),
        ("WO-BRK-C", "C", "RTG-BRK-C"),
        ("WO-NEG-LEDGER", "A", "RTG-BRK-A"),
    ] {
        ops.create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::from(wo_id),
                company: company.clone(),
                plant: plant.clone(),
                part_id: bracket.clone(),
                revision: Revision::from(rev),
                planned_qty: Qty::each(5),
                routing_id: RoutingId::from(rtg_id),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(dec("100.00")),
                planned_start: d(2026, 4, 1),
                planned_due: d(2026, 5, 1),
                git_commit: None,
                reservations: vec![],
            },
        )
        .unwrap();
    }

    // 3. Partially completed parent WO: planned_qty=10, completed_qty=6 (remaining=4), 20 brackets issued upfront.
    ops.create_work_order(
        &store,
        &admin,
        CreateWorkOrderInput {
            id: WorkOrderId::from("WO-CRANE-PARTIAL"),
            company: company.clone(),
            plant: plant.clone(),
            part_id: crane.clone(),
            revision: Revision::from("A"),
            planned_qty: Qty::each(10),
            routing_id: RoutingId::from("RTG-CRANE"),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("10000.00")),
            planned_start: d(2026, 4, 1),
            planned_due: d(2026, 6, 1),
            git_commit: None,
            reservations: vec![ComponentReservation {
                part_id: bracket.clone(),
                required_qty: Qty::each(20),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: dec("100.00"),
                storage_location: StorageLocation::from("FG01"),
                backflush: false,
            }],
        },
    )
    .unwrap();

    let mut wos: Vec<_> = ops.work_orders().values().cloned().collect();
    for w in &mut wos {
        match w.id.as_str() {
            "WO-CRANE-200K" => {
                w.status = WorkOrderStatus::InProgress;
                w.wip_functional_balance = dec("200000.00");
                w.reservations[0].issued_qty = dec("2");
            }
            "WO-CRANE-PARTIAL" => {
                w.status = WorkOrderStatus::InProgress;
                w.completed_qty = dec("6");
                w.wip_functional_balance = dec("50000.00");
                w.reservations[0].issued_qty = dec("20");
            }
            "WO-BRK-A" | "WO-BRK-C" => {
                w.status = WorkOrderStatus::InProgress;
                w.wip_functional_balance = dec("400.00");
            }
            "WO-NEG-LEDGER" => {
                w.status = WorkOrderStatus::InProgress;
                w.wip_functional_balance = Decimal::ZERO;
            }
            _ => {}
        }
    }

    // Run mandatory A -> B ECO with rework_cost_per_unit = None.
    let mut ecm = EcmEngine::new("ecm-p19");
    let eco_no_rework = EcoId::from("ECO-P19-NO-REWORK");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_no_rework.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: bracket.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Mandatory bracket upgrade".into(),
            description: "Non-reworkable bracket change".into(),
            reason: EcoReason::Safety,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: d(2026, 5, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("120.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();

    let rep = ecm
        .analyze_blast_radius(
            &store,
            &engineer,
            &eco_no_rework,
            &BlastRadiusInput::without_scenes(&ledger, &[], &wos),
        )
        .unwrap()
        .eco
        .blast_radius
        .unwrap();

    // Newer Rev C and target Rev B WOs MUST NOT be swept!
    assert!(
        !rep.affected_work_orders
            .iter()
            .any(|w| w.work_order_id == WorkOrderId::from("WO-BRK-C")),
        "newer Rev C WO must not be swept by A -> B ECO"
    );
    assert!(
        !rep.affected_work_orders
            .iter()
            .any(|w| w.work_order_id == WorkOrderId::from("WO-BRK-B")),
        "target Rev B WO must not be swept"
    );

    // $200k crane WO: ReworkInPlace with $200 component scrap write-off (NOT $200,000 ScrapWip!).
    let wo_crane = rep
        .affected_work_orders
        .iter()
        .find(|w| w.work_order_id == WorkOrderId::from("WO-CRANE-200K"))
        .unwrap();
    assert_eq!(wo_crane.recommended_disposition, WipDisposition::ReworkInPlace);
    assert_eq!(wo_crane.scrap_writeoff, dec("200.00"));
    assert_eq!(wo_crane.rework_cost, dec("0.00"));

    // Partially completed parent WO (6/10 done -> 4/10 remaining -> 8 of 20 brackets): $800 component scrap!
    let wo_partial = rep
        .affected_work_orders
        .iter()
        .find(|w| w.work_order_id == WorkOrderId::from("WO-CRANE-PARTIAL"))
        .unwrap();
    assert_eq!(wo_partial.recommended_disposition, WipDisposition::ReworkInPlace);
    assert_eq!(wo_partial.scrap_writeoff, dec("800.00"));

    // Negative WIP ledger balance (-$500) clamped to $0.00 (NEVER negative scrap_writeoff!).
    let wo_neg = rep
        .affected_work_orders
        .iter()
        .find(|w| w.work_order_id == WorkOrderId::from("WO-NEG-LEDGER"))
        .unwrap();
    assert_eq!(wo_neg.wip_balance, dec("0.00"));
    assert_eq!(wo_neg.scrap_writeoff, dec("0.00"));

    // PrimaryPart Rev A WO still scraps its own $400 WIP.
    let wo_brk_a = rep
        .affected_work_orders
        .iter()
        .find(|w| w.work_order_id == WorkOrderId::from("WO-BRK-A"))
        .unwrap();
    assert_eq!(wo_brk_a.recommended_disposition, WipDisposition::ScrapWip);
    assert_eq!(wo_brk_a.scrap_writeoff, dec("400.00"));

    // Total WIP scrap = $200 (crane brackets) + $800 (partial crane brackets) + $400 (WO-BRK-A) + $0 (neg) = $1,400.
    // Stock scrap = 5 * $100 = $500 (from the GR-from-order stock). Total = $1,900.00!
    assert_eq!(rep.financial_impact.scrap_writeoff, dec("1900.00"));

    // Disposition actions MUST NOT emit ScrapWorkOrderWip for the $200k crane!
    let actions = rep.build_disposition_actions(
        &Revision::from("B"),
        dec("120.00"),
        &Interchangeability::NonInterchangeable,
    );
    assert!(!actions.iter().any(|a| matches!(
        a,
        DispositionAction::ScrapWorkOrderWip { work_order_id, .. }
            if work_order_id == &WorkOrderId::from("WO-CRANE-200K")
    )));
    assert!(actions.iter().any(|a| matches!(
        a,
        DispositionAction::ReworkWorkOrderInPlace {
            work_order_id,
            target_revision,
            ..
        } if work_order_id == &WorkOrderId::from("WO-CRANE-200K")
            && target_revision == &Revision::from("A")
    )));

    // 4. Proration under rework_cost_per_unit = $25: 20 issued * (4 remaining / 10 planned) = 8 brackets -> $200 rework!
    let eco_rework = EcoId::from("ECO-P19-REWORK");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_rework.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: bracket.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Reworkable bracket upgrade".into(),
            description: "Prorate rework across uncompleted parent units only".into(),
            reason: EcoReason::Safety,
            interchangeability: Interchangeability::AdapterRequired(PartId::from("KIT-P19")),
            wbs_id: None,
            effective_date: d(2026, 5, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("100.00")),
            after_unit_cost: Some(dec("110.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: Some(dec("25.00")),
        },
    )
    .unwrap();
    let rep_rw = ecm
        .analyze_blast_radius(
            &store,
            &engineer,
            &eco_rework,
            &BlastRadiusInput::without_scenes(&ledger, &[], &wos),
        )
        .unwrap()
        .eco
        .blast_radius
        .unwrap();
    let wo_partial_rw = rep_rw
        .affected_work_orders
        .iter()
        .find(|w| w.work_order_id == WorkOrderId::from("WO-CRANE-PARTIAL"))
        .unwrap();
    assert_eq!(wo_partial_rw.recommended_disposition, WipDisposition::ReworkInPlace);
    assert_eq!(wo_partial_rw.rework_cost, dec("200.00")); // 8 * $25, NOT 20 * $25 = $500!
    assert_eq!(wo_partial_rw.scrap_writeoff, dec("0.00"));

    // 5. Optional revision_registry enables sweeping older ancestor revisions (Rev A during B -> C) without sweeping Rev C!
    let mut rev_reg = RevisionRegistry::new();
    rev_reg
        .register(PartRevision {
            part_id: bracket.clone(),
            rev: Revision::from("A"),
            status: RevisionStatus::Superseded,
            effective_from: d(2024, 1, 1),
            effective_to: Some(d(2025, 12, 31)),
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("100.00"),
            supersedes: None,
            superseded_by: Some(Revision::from("B")),
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .unwrap();
    rev_reg
        .register(PartRevision {
            part_id: bracket.clone(),
            rev: Revision::from("B"),
            status: RevisionStatus::Released,
            effective_from: d(2026, 1, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("110.00"),
            supersedes: Some(Revision::from("A")),
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .unwrap();
    let eco_bc = EcoId::from("ECO-P19-B-TO-C");
    ecm.draft_eco(
        &store,
        &engineer,
        DraftEcoInput {
            id: eco_bc.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: bracket.clone(),
            from_rev: Revision::from("B"),
            to_rev: Revision::from("C"),
            title: "B to C cutover".into(),
            description: "Sweeps Rev A and B via registry, excludes Rev C".into(),
            reason: EcoReason::Safety,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: d(2026, 6, 1),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(dec("110.00")),
            after_unit_cost: Some(dec("130.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: None,
        },
    )
    .unwrap();
    let mut input_with_reg = BlastRadiusInput::without_scenes(&ledger, &[], &wos);
    input_with_reg.options = BlastRadiusOptions {
        revision_registry: Some(rev_reg),
        ..BlastRadiusOptions::default()
    };
    let rep_bc = ecm
        .analyze_blast_radius(&store, &engineer, &eco_bc, &input_with_reg)
        .unwrap()
        .eco
        .blast_radius
        .unwrap();
    assert!(rep_bc
        .affected_work_orders
        .iter()
        .any(|w| w.work_order_id == WorkOrderId::from("WO-BRK-A")));
    assert!(rep_bc
        .affected_work_orders
        .iter()
        .any(|w| w.work_order_id == WorkOrderId::from("WO-BRK-B")));
    assert!(!rep_bc
        .affected_work_orders
        .iter()
        .any(|w| w.work_order_id == WorkOrderId::from("WO-BRK-C")));
}

#[test]
fn regression_rt4_p10_p1_20_multicompany_occ_forged_draft_obsolete_bom_cycle_diff_and_adapter_rework()
{
    let store = InMemoryEventStore::new();
    let us01 = CompanyCode::from("US01");
    let de01 = CompanyCode::from("DE01");
    let plant_us = PlantId::from("US-01");
    let plant_de = PlantId::from("DE-01");
    let eng_us = actor_with_role("eng-us-20", Role::Engineer, vec!["US01"]);
    let eng_de = actor_with_role("eng-de-20", Role::Engineer, vec!["DE01"]);
    let admin = Actor::system_admin("admin-20");

    // 1a. Cross-company identical EcoId("ECO-2026-0001") MUST NOT collide in OCC or desync replay!
    let shared_eco_id = EcoId::from("ECO-2026-0001");
    let mut ecm_us = EcmEngine::new("ecm-us");
    let mut ecm_de = EcmEngine::new("ecm-de");

    let draft_input = |co: &CompanyCode, pl: &PlantId, ccy: Currency| DraftEcoInput {
        id: shared_eco_id.clone(),
        company: co.clone(),
        plant: pl.clone(),
        part_id: PartId::from("P-SHARED-20"),
        from_rev: Revision::from("A"),
        to_rev: Revision::from("B"),
        title: format!("ECO for {co}"),
        description: "Multi-company isolation test".into(),
        reason: EcoReason::CostReduction,
        interchangeability: Interchangeability::DropIn,
        wbs_id: None,
        effective_date: d(2026, 6, 1),
        serial_from: None,
        git_commit: None,
        currency: ccy,
        before_bom: vec![],
        after_bom: vec![],
        before_unit_cost: Some(dec("100.00")),
        after_unit_cost: Some(dec("95.00")),
        before_scene: None,
        after_scene: None,
        rework_cost_per_unit: None,
    };

    ecm_us
        .draft_eco(&store, &eng_us, draft_input(&us01, &plant_us, Currency::USD))
        .expect("US01 draft succeeds");
    ecm_de
        .draft_eco(&store, &eng_de, draft_input(&de01, &plant_de, Currency::EUR))
        .expect("DE01 draft with identical EcoId must NOT collide in OCC");

    let ledger_us = StockLedger::project(&store, &us01).unwrap();
    let ledger_de = StockLedger::project(&store, &de01).unwrap();
    ecm_de
        .analyze_blast_radius(
            &store,
            &eng_de,
            &shared_eco_id,
            &BlastRadiusInput::without_scenes(&ledger_de, &[], &[]),
        )
        .unwrap();
    ecm_de
        .submit_for_approval(&store, &eng_de, &shared_eco_id)
        .unwrap();
    ecm_de
        .approve_eco(&store, &eng_de, &shared_eco_id)
        .unwrap();

    // Replay US01 from shared store: eco_versions MUST stay synced to US01's scoped stream (version 1)!
    let mut replayed_us = EcmEngine::replay_from_store(&store, &us01, "ecm-us-replay").unwrap();
    assert_eq!(
        replayed_us.eco(&shared_eco_id).unwrap().status,
        EcoStatus::Draft
    );
    replayed_us
        .analyze_blast_radius(
            &store,
            &eng_us,
            &shared_eco_id,
            &BlastRadiusInput::without_scenes(&ledger_us, &[], &[]),
        )
        .expect("US01 analyze after replay must succeed with zero OCC version desync");

    // 1b. Forged eco.drafted with status=Approved MUST be rejected on replay (cannot skip approval)!
    let forged_id = EcoId::from("ECO-FORGED-APPROVED");
    let forged_agg = EcmEngine::aggregate_id(&us01, &forged_id);
    let forged_eco = Eco {
        id: forged_id.clone(),
        company: us01.clone(),
        plant: plant_us.clone(),
        part_id: PartId::from("P-FORGED"),
        from_rev: Revision::from("A"),
        to_rev: Revision::from("B"),
        title: "Forged approved draft".into(),
        description: "Attempt to skip CCB approval".into(),
        reason: EcoReason::Safety,
        interchangeability: Interchangeability::DropIn,
        status: EcoStatus::Approved,
        wbs_id: None,
        effective_date: d(2026, 6, 1),
        serial_from: None,
        git_commit: None,
        currency: Currency::USD,
        before_bom: vec![],
        after_bom: vec![],
        before_unit_cost: dec("10.00"),
        after_unit_cost: dec("10.00"),
        before_scene: None,
        after_scene: None,
        rework_cost_per_unit: None,
        blast_radius: None,
        drafted_by: "attacker".into(),
        drafted_at: chrono::Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: Some("attacker".into()),
        approved_at: Some(chrono::Utc::now()),
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };
    store
        .append(&[EventEnvelope::new(
            us01.clone(),
            Some(plant_us.clone()),
            "attacker",
            "attacker",
            "eco",
            forged_agg.as_str(),
            "eco.drafted",
            serde_json::json!({ "eco": forged_eco }),
        )])
        .unwrap();
    let replayed_after_forge =
        EcmEngine::replay_from_store(&store, &us01, "ecm-us-verify").unwrap();
    assert!(
        replayed_after_forge.eco(&forged_id).is_none(),
        "forged eco.drafted with status=Approved must be ignored on replay"
    );

    // 2a. Obsolete/Superseded revision BOM MUST NOT trigger false BOM cycle on active refactor!
    let mut reg = RevisionRegistry::new();
    reg.register(PartRevision {
        part_id: PartId::from("MOD-B"),
        rev: Revision::from("A"),
        status: RevisionStatus::Obsolete,
        effective_from: d(2023, 1, 1),
        effective_to: Some(d(2024, 12, 31)),
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![RevisionBomLine::new(10, "MOD-A", Qty::each(1), dec("10.00"))],
        unit_cost: dec("10.00"),
        supersedes: None,
        superseded_by: Some(Revision::from("B")),
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();
    reg.register(PartRevision {
        part_id: PartId::from("MOD-B"),
        rev: Revision::from("B"),
        status: RevisionStatus::Released,
        effective_from: d(2025, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![], // refactored: MOD-B Rev B no longer depends on MOD-A
        unit_cost: dec("12.00"),
        supersedes: Some(Revision::from("A")),
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .unwrap();
    reg.register(PartRevision {
        part_id: PartId::from("MOD-A"),
        rev: Revision::from("B"),
        status: RevisionStatus::Released,
        effective_from: d(2026, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: None,
        bom_lines: vec![RevisionBomLine::new(10, "MOD-B", Qty::each(1), dec("12.00"))],
        unit_cost: dec("15.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: Interchangeability::DropIn,
    })
    .expect("active MOD-A -> MOD-B (unpinned) must NOT falsely cycle through Obsolete MOD-B Rev A");

    // Explicitly pinning the obsolete revision (component_rev = Some("A")) STILL catches the exact cycle!
    assert!(matches!(
        reg.register(PartRevision {
            part_id: PartId::from("MOD-A"),
            rev: Revision::from("C"),
            status: RevisionStatus::Draft,
            effective_from: d(2026, 2, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![
                RevisionBomLine::new(10, "MOD-B", Qty::each(1), dec("10.00")).with_rev("A")
            ],
            unit_cost: dec("15.00"),
            supersedes: None,
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        }),
        Err(ErpError::Validation(_))
    ));

    // 2b. Circular supersessions (same-part and multi-hop cross-part) rejected on register() AND upsert()!
    let make_sup = |part: &str, rev: &str, next_part: Option<&str>, next_rev: Option<&str>| {
        PartRevision {
            part_id: PartId::from(part),
            rev: Revision::from(rev),
            status: RevisionStatus::Superseded,
            effective_from: d(2025, 1, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![],
            unit_cost: dec("5.00"),
            supersedes: None,
            superseded_by: next_rev.map(Revision::from),
            superseded_by_part: next_part.map(PartId::from),
            interchangeability: Interchangeability::DropIn,
        }
    };
    reg.register(make_sup("SUP-1", "A", Some("SUP-2"), Some("A")))
        .unwrap();
    reg.register(make_sup("SUP-2", "A", Some("SUP-3"), Some("A")))
        .unwrap();
    assert!(matches!(
        reg.register(make_sup("SUP-3", "A", Some("SUP-1"), Some("A"))),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        reg.upsert(make_sup("SUP-3", "A", Some("SUP-1"), Some("A"))),
        Err(ErpError::Validation(_))
    ));
    reg.register(make_sup("SUP-3", "A", None, None)).unwrap();
    assert!(matches!(
        reg.upsert(make_sup("SUP-3", "A", Some("SUP-1"), Some("A"))),
        Err(ErpError::Validation(_))
    ));

    // 3. BOM diff Pass 3 prioritizes reference_designator match over line_no match!
    let bom_before = vec![
        RevisionBomLine::new(10, "MCU-OLD", Qty::each(1), dec("15.00")).with_designator("U1"),
    ];
    let bom_after = vec![
        RevisionBomLine::new(10, "RES-10K", Qty::each(1), dec("0.10")).with_designator("R1"),
        RevisionBomLine::new(20, "MCU-NEW", Qty::each(1), dec("18.00")).with_designator("U1"),
    ];
    let diff = compute_bom_diff(&bom_before, &bom_after);
    assert_eq!(diff.substituted_count, 1);
    assert_eq!(diff.added_count, 1);
    assert_eq!(diff.removed_count, 0);
    assert!(diff.diffs.iter().any(|x| {
        x.kind == BomDiffKind::Substituted
            && x.reference_designator.as_deref() == Some("U1")
            && x.old_part_id == Some(PartId::from("MCU-OLD"))
            && x.new_part_id == Some(PartId::from("MCU-NEW"))
    }));
    assert!(diff.diffs.iter().any(|x| {
        x.kind == BomDiffKind::Added
            && x.reference_designator.as_deref() == Some("R1")
            && x.new_part_id == Some(PartId::from("RES-10K"))
    }));

    // 4. Non-mandatory CostReduction AdapterRequired has zero discontinuity between $49, $50, and None rework!
    let store_ad = InMemoryEventStore::new();
    let part_ad = PartId::from("HOUSING-ADAPT-20");
    let policy_usd = LedgerPolicy::new(Currency::USD);
    LedgerService::post_movement(
        &store_ad,
        &admin,
        &policy_usd,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG01",
            part_ad.clone(),
            Qty::each(1),
            dec("50.00"),
            d(2026, 4, 1),
            "GR-AD-50",
        ),
    )
    .unwrap();
    let ledger_ad = StockLedger::project(&store_ad, &us01).unwrap();
    let mut ecm_ad = EcmEngine::new("ecm-ad");

    for (label, rc) in [
        ("49", Some(dec("49.00"))),
        ("50", Some(dec("50.00"))),
        ("none", None),
    ] {
        let id = EcoId::from(format!("ECO-COST-ADAPT-{label}"));
        ecm_ad
            .draft_eco(
                &store_ad,
                &eng_us,
                DraftEcoInput {
                    id: id.clone(),
                    company: us01.clone(),
                    plant: plant_us.clone(),
                    part_id: part_ad.clone(),
                    from_rev: Revision::from("A"),
                    to_rev: Revision::from("B"),
                    title: "Non-mandatory cost reduction".into(),
                    description: "Must not recommend costly rework over $0 UseAsIs".into(),
                    reason: EcoReason::CostReduction,
                    interchangeability: Interchangeability::AdapterRequired(PartId::from("KIT-AD")),
                    wbs_id: None,
                    effective_date: d(2026, 6, 1),
                    serial_from: None,
                    git_commit: None,
                    currency: Currency::USD,
                    before_bom: vec![],
                    after_bom: vec![RevisionBomLine::new(
                        10,
                        "RIB-INSERT",
                        Qty::each(1),
                        dec("2.00"),
                    )],
                    before_unit_cost: Some(dec("50.00")),
                    after_unit_cost: Some(dec("45.00")),
                    before_scene: None,
                    after_scene: None,
                    rework_cost_per_unit: rc,
                },
            )
            .unwrap();
        let rep = ecm_ad
            .analyze_blast_radius(
                &store_ad,
                &eng_us,
                &id,
                &BlastRadiusInput::without_scenes(&ledger_ad, &[], &[]),
            )
            .unwrap()
            .eco
            .blast_radius
            .unwrap();
        assert_eq!(
            rep.affected_stock[0].recommended_disposition,
            StockDisposition::UseAsIs,
            "rework_cost_per_unit={rc:?} must recommend UseAsIs for non-mandatory CostReduction"
        );
        assert_eq!(rep.affected_stock[0].rework_cost, dec("0.00"));
        assert_eq!(rep.affected_stock[0].scrap_writeoff, dec("0.00"));
        assert_eq!(rep.financial_impact.total_transition_cost, dec("0.00"));
    }
}
