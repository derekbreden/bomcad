use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, Currency, InMemoryEventStore, PartId, PlantId, Qty,
    Revision, StorageLocation, WbsId,
};
use bomcad_mrp::{
    apply_lot_sizing, run_fast_multiplant_mrp, run_mrp, run_what_if_diff,
    run_what_if_diff_with_aps, schedule_finite_capacity, trace_supply_to_root_demands,
    ApsConfig, BomChangeDelta, BomEdge, CapacityExceptionKind, CompactBom, DemandSource,
    DependentReservation, FastMrpEngine, IndependentDemand, LotSizingPolicy, LotSizingRule,
    MakeOrBuy, Md04ElementKind, MrpExceptionKind, MrpInput, MrpPart, PeggingLink, PlannedOrder,
    PlannedOrderKind, PlanningSegment, PmBreakdownOutage, ScheduledReceipt, SupplyRef,
    SupplySource, WhatIfDelta, WhatIfScenario,
};
use bomcad_mrp::sap_extensions::{
    BatchExpiryRecord, DateEffectiveBomEdge, QuotaArrangement, QuotaArrangementItem,
    SourceListEntry,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OperationConfirmation, OpsEngine, Routing,
    RoutingId, RoutingOperation, WorkCenter, WorkCenterExtensions, WorkCenterId, WorkCenterKind,
    WorkOrder, WorkOrderId, WorkOrderStatus,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

#[test]
fn compact_bom_llc_diamond_dag_and_cycle_detection() {
    // Diamond DAG:
    //   MOTOR (LLC 0) -> STATOR (LLC 1) -> COPPER (LLC 2) -> RAW-ROD (LLC 3)
    //   MOTOR (LLC 0) -> COPPER (direct edge, but COPPER must still get LLC 2 because STATOR -> COPPER!)
    //   MOTOR (LLC 0) -> BOLT (LLC 1)
    let parts: Vec<PartId> = ["MOTOR", "STATOR", "COPPER", "RAW-ROD", "BOLT"]
        .into_iter()
        .map(PartId::new)
        .collect();
    let edges = vec![
        BomEdge::new("MOTOR", "STATOR", Decimal::from(1)),
        BomEdge::new("MOTOR", "COPPER", Decimal::from(2)),
        BomEdge::new("STATOR", "COPPER", Decimal::from(3)),
        BomEdge::new("COPPER", "RAW-ROD", Decimal::from(5)),
        BomEdge::new("MOTOR", "BOLT", Decimal::from(8)),
    ];
    let bom = CompactBom::build(&parts, &edges).unwrap();
    assert_eq!(bom.llc_of(&PartId::new("MOTOR")), Some(0));
    assert_eq!(bom.llc_of(&PartId::new("STATOR")), Some(1));
    assert_eq!(bom.llc_of(&PartId::new("BOLT")), Some(1));
    assert_eq!(bom.llc_of(&PartId::new("COPPER")), Some(2));
    assert_eq!(bom.llc_of(&PartId::new("RAW-ROD")), Some(3));
    assert_eq!(bom.max_llc, 3);

    // 3-node cycle detection: A -> B -> C -> A
    let cyc_parts: Vec<PartId> = ["A", "B", "C"].into_iter().map(PartId::new).collect();
    let cyc_edges = vec![
        BomEdge::new("A", "B", Decimal::ONE),
        BomEdge::new("B", "C", Decimal::ONE),
        BomEdge::new("C", "A", Decimal::ONE),
    ];
    let err = CompactBom::build(&cyc_parts, &cyc_edges).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("BOM cycle detected"), "unexpected err: {msg}");

    // Self-loop detection
    let self_err = CompactBom::build(&[PartId::new("X")], &[BomEdge::new("X", "X", Decimal::ONE)])
        .unwrap_err();
    assert!(self_err.to_string().contains("self-loop"));
}

#[test]
fn time_phased_mrp_lot_sizing_pegging_and_sap_exceptions() {
    let cal = BusinessCalendar::for_country("US", 2026);
    // Planning date: Monday 2026-06-01
    let planning_date = d(2026, 6, 1);

    let input = MrpInput {
        planning_date,
        calendar: cal.clone(),
        parts: vec![
            // LLC 0: Top assembly (Make, LotForLot, lead 2 working days)
            MrpPart {
                part_id: PartId::new("DRIVE-UNIT"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(500),
                ..Default::default()
            },
            // LLC 1: Stator subassembly (Make, PeriodOfSupply 5 working days, lead 3 working days)
            MrpPart {
                part_id: PartId::new("STATOR-SUB"),
                plant: PlantId::new("US-01"),
                lead_days: 3,
                safety_stock: Decimal::from(2),
                lot_sizing: LotSizingRule::PeriodOfSupply(5),
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(180),
                ..Default::default()
            },
            // LLC 2: Copper wire (Buy, PackMultiple 25, lead 5 working days)
            MrpPart {
                part_id: PartId::new("COPPER-WIRE"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: Decimal::from(10),
                lot_sizing: LotSizingRule::PackMultiple(Decimal::from(25)),
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(4),
                ..Default::default()
            },
            // LLC 1: Bearing transferred from DE-01 (Transfer, FixedOrderQty 20, lead 4 working days)
            MrpPart {
                part_id: PartId::new("BEARING-608"),
                plant: PlantId::new("US-01"),
                lead_days: 4,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::FixedOrderQty(Decimal::from(20)),
                make_or_buy: MakeOrBuy::Transfer {
                    source_plant: PlantId::new("DE-01"),
                    transit_days: 4,
                },
                unit_cost: Decimal::from(6),
                ..Default::default()
            },
            // Independent exception-test SKUs (Expedite, Defer, Cancel)
            MrpPart {
                part_id: PartId::new("SKU-EXPEDITE"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(10),
                ..Default::default()
            },
            MrpPart {
                part_id: PartId::new("SKU-DEFER"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(10),
                ..Default::default()
            },
            MrpPart {
                part_id: PartId::new("SKU-CANCEL"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(10),
                ..Default::default()
            },
        ],
        bom_edges: vec![
            BomEdge::new("DRIVE-UNIT", "STATOR-SUB", Decimal::from(1)),
            BomEdge::new("DRIVE-UNIT", "BEARING-608", Decimal::from(2)),
            BomEdge::new("STATOR-SUB", "COPPER-WIRE", Decimal::from(10)),
        ],
        initial_stock: BTreeMap::from([
            (PartId::new("DRIVE-UNIT"), Decimal::from(2)),
            (PartId::new("STATOR-SUB"), Decimal::from(2)),
            (PartId::new("COPPER-WIRE"), Decimal::from(15)),
            (PartId::new("SKU-CANCEL"), Decimal::from(50)),
        ]),
        scheduled_receipts: vec![
            // Arrives AFTER the demand date -> triggers Expedite!
            ScheduledReceipt {
                id: "PO-EXP-1".into(),
                part_id: PartId::new("SKU-EXPEDITE"),
                plant: PlantId::new("US-01"),
                source: SupplySource::PurchaseOrder,
                due_date: d(2026, 6, 15),
                qty: Decimal::from(10),
            },
            // Arrives BEFORE the demand date -> triggers Defer!
            ScheduledReceipt {
                id: "PO-DEF-1".into(),
                part_id: PartId::new("SKU-DEFER"),
                plant: PlantId::new("US-01"),
                source: SupplySource::PurchaseOrder,
                due_date: d(2026, 6, 5),
                qty: Decimal::from(10),
            },
            // Completely surplus (initial stock 50 covers demand 10) -> triggers Cancel!
            ScheduledReceipt {
                id: "PO-CAN-1".into(),
                part_id: PartId::new("SKU-CANCEL"),
                plant: PlantId::new("US-01"),
                source: SupplySource::PurchaseOrder,
                due_date: d(2026, 6, 10),
                qty: Decimal::from(20),
            },
        ],
        independent_demands: vec![
            IndependentDemand {
                id: "SO-1001".into(),
                part_id: PartId::new("DRIVE-UNIT"),
                plant: PlantId::new("US-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 17), // Wed
                qty: Decimal::from(6),
            },
            IndependentDemand {
                id: "WBS-ETO-77".into(),
                part_id: PartId::new("DRIVE-UNIT"),
                plant: PlantId::new("US-01"),
                source: DemandSource::Wbs(WbsId::new("WBS-ETO-77")),
                due_date: d(2026, 6, 19), // Fri (2 working days after SO-1001 -> combined by Stator's 5-day PeriodOfSupply!)
                qty: Decimal::from(5),
            },
            IndependentDemand {
                id: "SO-EXP".into(),
                part_id: PartId::new("SKU-EXPEDITE"),
                plant: PlantId::new("US-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 8),
                qty: Decimal::from(10),
            },
            IndependentDemand {
                id: "SO-DEF".into(),
                part_id: PartId::new("SKU-DEFER"),
                plant: PlantId::new("US-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 18),
                qty: Decimal::from(10),
            },
            IndependentDemand {
                id: "SO-CAN".into(),
                part_id: PartId::new("SKU-CANCEL"),
                plant: PlantId::new("US-01"),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 12),
                qty: Decimal::from(10),
            },
        ],
        ..Default::default()
    };

    let out = run_mrp(&input).unwrap();

    // 1. Check DRIVE-UNIT planned orders:
    // Initial 2 covers 2 of SO-1001 (6) -> PLO for 4 due 6/17, start = sub_working_days(6/17, 2) = 6/15 (Mon).
    // WBS-ETO-77 (5) due 6/19 -> PLO for 5 due 6/19, start = 6/17 (Wed).
    let drive_plos: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("DRIVE-UNIT"))
        .collect();
    assert_eq!(drive_plos.len(), 2);
    assert_eq!(drive_plos[0].qty, Decimal::from(4));
    assert_eq!(drive_plos[0].start_date, d(2026, 6, 15));
    assert_eq!(drive_plos[1].qty, Decimal::from(5));
    assert_eq!(drive_plos[1].start_date, d(2026, 6, 17));

    // 2. Check STATOR-SUB (PeriodOfSupply(5), safety_stock = 2, initial = 2):
    // Dependent demands: 4 on 6/15 and 5 on 6/17 (within 5 working days of 6/15!).
    // Single combined PLO for 9 due 6/15, start = sub_working_days(6/15, 3) = Wed 6/10!
    let stator_plos: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("STATOR-SUB"))
        .collect();
    assert_eq!(stator_plos.len(), 1);
    assert_eq!(stator_plos[0].qty, Decimal::from(9));
    assert_eq!(stator_plos[0].start_date, d(2026, 6, 10));

    // 3. Check BEARING-608 (Transfer from DE-01, FixedOrderQty 20):
    // Dependent demand: 4*2 = 8 on 6/15 -> FOQ orders 20, leaving 12 surplus which covers 5*2 = 10 on 6/17!
    let bearing_plos: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("BEARING-608"))
        .collect();
    assert_eq!(bearing_plos.len(), 1);
    assert_eq!(bearing_plos[0].qty, Decimal::from(20));
    assert_eq!(
        bearing_plos[0].kind,
        PlannedOrderKind::Transfer {
            source_plant: PlantId::new("DE-01")
        }
    );

    // 4. Check COPPER-WIRE (Buy, PackMultiple 25, safety_stock = 10, initial = 15, lead 5 working days):
    // Dependent demand on 6/10 = 9 * 10 = 90.
    // Projected = 15 - 90 = -75 < 10 -> net_req = 85 -> PackMultiple(25) rounds to 100!
    // Start date = sub_working_days(6/10, 5) = Wed 6/3 (>= 6/1, on time!).
    let wire_plos: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("COPPER-WIRE"))
        .collect();
    assert_eq!(wire_plos.len(), 1);
    assert_eq!(wire_plos[0].qty, Decimal::from(100));
    assert_eq!(wire_plos[0].start_date, d(2026, 6, 3));
    assert_eq!(wire_plos[0].kind, PlannedOrderKind::Buy);

    // 5. Verify multi-level Pegging Tree from leaf COPPER-WIRE all the way back to SO-1001 AND WBS-ETO-77!
    let wire_roots = out.trace_to_roots(&wire_plos[0].id);
    assert!(
        wire_roots.iter().any(|r| r.root_demand_id == "SO-1001" && r.order_chain.len() == 3),
        "expected 3-level chain from COPPER-WIRE -> STATOR-SUB -> DRIVE-UNIT -> SO-1001, got {wire_roots:?}"
    );
    assert!(
        wire_roots
            .iter()
            .any(|r| r.root_demand_id == "WBS-ETO-77" && r.order_chain.len() == 3),
        "expected 3-level chain to WBS-ETO-77, got {wire_roots:?}"
    );

    // 6. Verify SAP-style exceptions: Expedite, Defer, Cancel, SafetyStockBreach!
    assert!(out
        .exceptions
        .iter()
        .any(|e| e.part_id == PartId::new("SKU-EXPEDITE") && e.kind == MrpExceptionKind::Expedite));
    assert!(out
        .exceptions
        .iter()
        .any(|e| e.part_id == PartId::new("SKU-DEFER") && e.kind == MrpExceptionKind::Defer));
    assert!(out
        .exceptions
        .iter()
        .any(|e| e.part_id == PartId::new("SKU-CANCEL") && e.kind == MrpExceptionKind::Cancel));
    assert!(out
        .exceptions
        .iter()
        .any(|e| e.part_id == PartId::new("COPPER-WIRE")
            && e.kind == MrpExceptionKind::SafetyStockBreach));

    // 7. Verify MD04 stock/requirements list math consistency on every part!
    for md04 in out.md04.values() {
        assert_eq!(md04.rows[0].kind, Md04ElementKind::Stock);
        let mut running = md04.rows[0].available_qty;
        for row in md04.rows.iter().skip(1) {
            running += row.change_qty;
            assert_eq!(
                row.available_qty, running,
                "MD04 running balance mismatch on {}",
                md04.part_id
            );
        }
    }

    // 8. Cross-check FastMrpEngine equivalence on the core multi-level BOM!
    let (fast_engine, idx_to_part) = FastMrpEngine::from_mrp_input(&input, 60).unwrap();
    let fast_res = fast_engine.run();
    for (idx, part_id) in idx_to_part.iter().enumerate() {
        if part_id.0.starts_with("SKU-") {
            continue;
        }
        let expected_qty: Decimal = out
            .planned_orders
            .iter()
            .filter(|o| &o.part_id == part_id)
            .map(|o| o.qty)
            .sum();
        let fast_qty_milli: i64 = fast_res
            .orders_for_part(idx as u32)
            .iter()
            .map(|o| o.qty_milli)
            .sum();
        assert_eq!(
            Decimal::new(fast_qty_milli, 3).normalize(),
            expected_qty.normalize(),
            "FastMrpEngine qty mismatch for {part_id}"
        );
    }
}

#[test]
fn aps_finite_capacity_and_branchable_what_if_simulation() {
    let cal = BusinessCalendar::for_country("US", 2026);
    let planning_date = d(2026, 7, 6); // Mon (right after Jul 4 weekend)

    // Work centers: CNC (480 min/day) and Assembly (480 min/day)
    let wc_cnc = WorkCenter::new(
        "WC-CNC-01",
        "US-01",
        "5-Axis Mill",
        WorkCenterKind::Cnc,
        480,
        Decimal::from(80),
        Decimal::from(120),
        cal.clone(),
    );
    let wc_asm = WorkCenter::new(
        "WC-ASM-01",
        "US-01",
        "Final Assembly Cell",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(55),
        Decimal::from(15),
        cal.clone(),
    );

    let rtg_housing = Routing {
        id: RoutingId::new("RTG-HOUSING"),
        part_id: PartId::new("HOUSING"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-CNC-01"),
            description: "CNC machine billet housing".into(),
            setup_minutes: Decimal::from(60),
            run_minutes_per_unit: Decimal::from(90), // 5 units = 510 min (> 1 day!)
            queue_minutes: Decimal::ZERO,
            min_send_ahead: None,
            auto_release_on_confirm: false,
            linked_plate_or_guide: Some("cnc/housing_rev_a.nc".into()),
        }],
    };
    let rtg_pump = Routing {
        id: RoutingId::new("RTG-PUMP"),
        part_id: PartId::new("PUMP-PRO"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-ASM-01"),
            description: "Assemble & pressure-test pump".into(),
            setup_minutes: Decimal::from(30),
            run_minutes_per_unit: Decimal::from(60),
            queue_minutes: Decimal::ZERO,
            min_send_ahead: None,
            auto_release_on_confirm: false,
            linked_plate_or_guide: Some("guides/pump_assembly.md".into()),
        }],
    };

    // Also include a firm open WorkOrder created through bomcad-ops!
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("planner");
    let mut ops = OpsEngine::new("writer-1");
    ops.register_work_center(wc_cnc.clone()).unwrap();
    ops.register_work_center(wc_asm.clone()).unwrap();
    ops.register_routing(rtg_housing.clone()).unwrap();
    ops.register_routing(rtg_pump.clone()).unwrap();

    let wo_out = ops
        .create_work_order(
            &store,
            &admin,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-FIRM-1"),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                part_id: PartId::new("HOUSING"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(4), // 60 + 360 = 420 min on WC-CNC-01!
                routing_id: RoutingId::new("RTG-HOUSING"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(200)),
                planned_start: d(2026, 7, 13),
                planned_due: d(2026, 7, 14),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("AL-BILLET"),
                    required_qty: Qty::each(4),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(50),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
    let open_wo = ops
        .release_work_order(&store, &admin, &wo_out.order.id, d(2026, 7, 6))
        .unwrap()
        .order;

    let baseline_mrp = MrpInput {
        planning_date,
        calendar: cal,
        parts: vec![
            MrpPart {
                part_id: PartId::new("PUMP-PRO"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(600),
                ..Default::default()
            },
            MrpPart {
                part_id: PartId::new("HOUSING"),
                plant: PlantId::new("US-01"),
                lead_days: 3,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(200),
                ..Default::default()
            },
            MrpPart {
                part_id: PartId::new("AL-BILLET"),
                plant: PlantId::new("US-01"),
                lead_days: 4,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(50),
                ..Default::default()
            },
            MrpPart {
                part_id: PartId::new("TITANIUM-BILLET"),
                plant: PlantId::new("US-01"),
                lead_days: 6,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(180),
                ..Default::default()
            },
        ],
        bom_edges: vec![
            BomEdge::new("PUMP-PRO", "HOUSING", Decimal::ONE),
            BomEdge::new("HOUSING", "AL-BILLET", Decimal::ONE),
        ],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-BASE-1".into(),
            part_id: PartId::new("PUMP-PRO"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 7, 24), // Comfortable lead time in baseline
            qty: Decimal::from(5),
        }],
        ..Default::default()
    };

    let aps_cfg = ApsConfig::new(
        vec![wc_cnc, wc_asm],
        BTreeMap::from([
            (PartId::new("HOUSING"), rtg_housing),
            (PartId::new("PUMP-PRO"), rtg_pump),
        ]),
        vec![open_wo],
    );

    // Direct APS sanity check on baseline
    let base_out = run_mrp(&baseline_mrp).unwrap();
    let base_aps = schedule_finite_capacity(
        planning_date,
        &aps_cfg,
        &base_out.planned_orders,
        &base_out.pegging_links,
    )
    .unwrap();
    assert!(base_aps.order_ctps.contains_key("WO-FIRM-1"));
    assert!(base_aps
        .work_center_loads
        .get(&WorkCenterId::new("WC-CNC-01"))
        .unwrap()
        .peak_finite_load_pct
        <= Decimal::from(100));

    // What-If Scenario 1: Rush order + Supplier Lead-Time Spike + CNC Outage!
    let base_scenario = WhatIfScenario::new("Rush + Billet Spike + CNC Outage", baseline_mrp)
        .with_aps(aps_cfg)
        .add_rush_order(IndependentDemand {
            id: "SO-RUSH-99".into(),
            part_id: PartId::new("PUMP-PRO"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 7, 15), // Very tight rush order!
            qty: Decimal::from(8),
        })
        .spike_lead_time("AL-BILLET", 10) // 4 -> 14 working days -> causes shortage on both orders!
        .add_work_center_outage("WC-CNC-01", d(2026, 7, 13), d(2026, 7, 15), 0);

    let res1 = base_scenario.run_with_store_fork(&store).unwrap();
    assert!(res1.forked_store.is_some());
    assert!(
        !res1.diff.new_shortages.is_empty(),
        "lead-time spike + rush order must create new shortages"
    );
    assert!(
        !res1.diff.delayed_root_orders.is_empty(),
        "must report delayed root orders"
    );
    assert!(
        res1.diff.delta_spend > Decimal::ZERO,
        "rush order must increase total planned spend"
    );
    assert!(
        !res1.diff.capacity_bottlenecks.is_empty(),
        "CNC outage + rush load must surface capacity bottleneck"
    );
    let scen_aps = res1.scenario_aps.as_ref().unwrap();
    assert!(scen_aps
        .exceptions
        .iter()
        .any(|e| e.kind == CapacityExceptionKind::OutageImpact));
    assert!(scen_aps
        .exceptions
        .iter()
        .any(|e| e.kind == CapacityExceptionKind::Overload));

    // Branch Scenario 2 off Scenario 1: substitute AL-BILLET with TITANIUM-BILLET (higher spend, shorter than spiked AL!)
    let branch_scenario = base_scenario
        .branch("Substitute Titanium Billet")
        .change_bom(BomChangeDelta::SubstituteComponent {
            parent: PartId::new("HOUSING"),
            old_child: PartId::new("AL-BILLET"),
            new_child: PartId::new("TITANIUM-BILLET"),
            qty_per: Some(Decimal::ONE),
        });
    let res2 = branch_scenario.run().unwrap();
    assert!(
        res2.diff.scenario_total_spend > res1.diff.scenario_total_spend,
        "substituting $180 titanium for $50 aluminum must increase spend"
    );
    assert!(res2
        .scenario_mrp
        .planned_orders
        .iter()
        .any(|o| o.part_id == PartId::new("TITANIUM-BILLET")));
    assert!(!res2
        .scenario_mrp
        .planned_orders
        .iter()
        .any(|o| o.part_id == PartId::new("AL-BILLET")));
}

proptest::proptest! {
    #[test]
    fn prop_lot_sizing_always_covers_net_requirement(
        net_req in 1i64..=10_000,
        pack in 1i64..=500,
        foq in 1i64..=500,
    ) {
        let cal = BusinessCalendar::standard_mon_fri("STD");
        let dt = d(2026, 6, 1);
        let nr = Decimal::from(net_req);

        let l4l = apply_lot_sizing(LotSizingRule::LotForLot, nr, dt, &[], &cal).unwrap();
        proptest::prop_assert_eq!(l4l, nr);

        let pk = apply_lot_sizing(LotSizingRule::PackMultiple(Decimal::from(pack)), nr, dt, &[], &cal).unwrap();
        proptest::prop_assert!(pk >= nr);
        proptest::prop_assert_eq!(pk % Decimal::from(pack), Decimal::ZERO);
        proptest::prop_assert!(pk - nr < Decimal::from(pack));

        let fx = apply_lot_sizing(LotSizingRule::FixedOrderQty(Decimal::from(foq)), nr, dt, &[], &cal).unwrap();
        proptest::prop_assert!(fx >= nr);
        proptest::prop_assert_eq!(fx % Decimal::from(foq), Decimal::ZERO);
    }
}

#[test]
fn rt5_p1_04_run_mrp_nets_negative_initial_stock_on_planning_date_and_expedites_late_receipt() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2026, 6, 1); // Monday
    let plus_30d = cal.add_working_days(planning_date, 30);
    let part_id = PartId::new("NEG-INIT-PART");

    // Case (A): initial_stock = -5, safety_stock = 0, lead_days = 5, demand = 25 at +30 working days.
    let mut initial_stock = BTreeMap::new();
    initial_stock.insert(part_id.clone(), Decimal::from(-5));
    let input_a = MrpInput {
        planning_date,
        calendar: cal.clone(),
        parts: vec![MrpPart {
            part_id: part_id.clone(),
            plant: PlantId::new("US-01"),
            lead_days: 5,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: Decimal::from(10),
            ..Default::default()
        }],
        bom_edges: vec![],
        initial_stock: initial_stock.clone(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-30D".into(),
            part_id: part_id.clone(),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: plus_30d,
            qty: Decimal::from(25),
        }],
        ..Default::default()
    };

    let mrp_a = run_mrp(&input_a).unwrap();
    let (fast_engine, _) = FastMrpEngine::from_mrp_input(&input_a, 60).unwrap();
    let fast_a = fast_engine.run();

    // Both run_mrp and FastMrpEngine must emit [(planning_date, 5), (+30d, 25)] with PastDue=1, Shortage=1!
    let mrp_orders: Vec<(NaiveDate, Decimal)> = mrp_a
        .planned_orders
        .iter()
        .map(|o| (o.due_date, o.qty))
        .collect();
    assert_eq!(
        mrp_orders,
        vec![
            (planning_date, Decimal::from(5)),
            (plus_30d, Decimal::from(25)),
        ]
    );
    let past_due_count = mrp_a
        .exceptions
        .iter()
        .filter(|e| e.kind == MrpExceptionKind::PastDue)
        .count();
    let shortage_count = mrp_a
        .exceptions
        .iter()
        .filter(|e| e.kind == MrpExceptionKind::Shortage)
        .count();
    assert_eq!(past_due_count, 1);
    assert_eq!(shortage_count, 1);
    assert_eq!(fast_a.planned_orders.len(), 2);
    assert_eq!(fast_a.past_due_count, 1);
    assert_eq!(fast_a.shortage_count, 1);

    // Case (B): initial_stock = -5, open ScheduledReceipt of 5 at +30 working days, no demand ->
    // MUST emit an Expedite exception recommending planning_date!
    let input_b = MrpInput {
        planning_date,
        calendar: cal,
        parts: input_a.parts,
        bom_edges: vec![],
        initial_stock,
        scheduled_receipts: vec![ScheduledReceipt {
            id: "PO-LATE-5".into(),
            part_id: part_id.clone(),
            plant: PlantId::new("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: plus_30d,
            qty: Decimal::from(5),
        }],
        independent_demands: vec![],
        ..Default::default()
    };
    let mrp_b = run_mrp(&input_b).unwrap();
    let expedites: Vec<_> = mrp_b
        .exceptions
        .iter()
        .filter(|e| e.kind == MrpExceptionKind::Expedite)
        .collect();
    assert_eq!(
        expedites.len(),
        1,
        "expected 1 Expedite alert for late receipt covering negative initial stock, got {:?}",
        mrp_b.exceptions
    );
    assert_eq!(expedites[0].reference_id, "PO-LATE-5");
    assert_eq!(expedites[0].recommended_date, Some(planning_date));
}

#[test]
fn rt5_p1_05_aps_bottleneck_attribution_and_sub_day_queue_minutes() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let start_date = d(2026, 12, 14); // Monday
    let part = PartId::new("BATCH25-HOUSING");

    // Exact repro: Op 10 WC-MACHINING (55 min/u = 1,375 min, 3 days; queue_minutes=240 on 480 min/d WC)
    // followed by Op 20 WC-3DP-H2C (11,574 min/u = 289,350 min, 155 days on 1,872 min/d WC).
    let wc_mach = WorkCenter::new(
        "WC-MACHINING",
        "US-01",
        "CNC Machining",
        WorkCenterKind::Cnc,
        480,
        Decimal::from(80),
        Decimal::from(40),
        cal.clone(),
    );
    let wc_3dp = WorkCenter::new(
        "WC-3DP-H2C",
        "US-01",
        "3D Printer Farm",
        WorkCenterKind::Printer3d,
        1872,
        Decimal::from(15),
        Decimal::from(10),
        cal.clone(),
    );

    let mut routings = BTreeMap::new();
    routings.insert(
        part.clone(),
        Routing {
            id: RoutingId::new("RTG-BATCH25"),
            part_id: part.clone(),
            revision: Revision::new("A"),
            plant: PlantId::new("US-01"),
            operations: vec![
                RoutingOperation {
                    seq: 10,
                    work_center_id: WorkCenterId::new("WC-MACHINING"),
                    description: "Machine manifold".into(),
                    setup_minutes: Decimal::ZERO,
                    run_minutes_per_unit: Decimal::from(55),
                    queue_minutes: Decimal::from(240), // 0.5 day queue -> must NOT truncate to 0 days!
                    linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
                },
                RoutingOperation {
                    seq: 20,
                    work_center_id: WorkCenterId::new("WC-3DP-H2C"),
                    description: "Print enclosure shells".into(),
                    setup_minutes: Decimal::ZERO,
                    run_minutes_per_unit: Decimal::from(11574),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
                },
            ],
        },
    );

    let mrp_input = MrpInput {
        planning_date: start_date,
        calendar: cal,
        parts: vec![MrpPart {
            part_id: part.clone(),
            plant: PlantId::new("US-01"),
            lead_days: 1,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Make,
            unit_cost: Decimal::from(200),
            ..Default::default()
        }],
        bom_edges: vec![],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-BATCH-25".into(),
            part_id: part.clone(),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 12, 15),
            qty: Decimal::from(25),
        }],
        ..Default::default()
    };
    let mrp_out = run_mrp(&mrp_input).unwrap();
    let aps_cfg = ApsConfig::new(vec![wc_mach, wc_3dp], routings, vec![]);
    let schedule = schedule_finite_capacity(
        start_date,
        &aps_cfg,
        &mrp_out.planned_orders,
        &mrp_out.pegging_links,
    )
    .unwrap();

    assert_eq!(schedule.operations.len(), 2);
    let op1 = &schedule.operations[0];
    let op2 = &schedule.operations[1];
    assert_eq!(op1.work_center_id, WorkCenterId::new("WC-MACHINING"));
    assert_eq!(op2.work_center_id, WorkCenterId::new("WC-3DP-H2C"));

    // Sub-day 240-min queue on 480 min/d WC must advance Op 20 to the next working day (not same day)!
    assert!(
        op2.start_date > op1.end_date,
        "Op 10 240-min queue must not truncate to 0 days: op1_end={} op2_start={}",
        op1.end_date,
        op2.start_date
    );

    // Bottleneck on single-batch order must be 155-day WC-3DP-H2C, NOT 3-day WC-MACHINING!
    let ctp = schedule.order_ctps.values().next().unwrap();
    assert_eq!(
        ctp.bottleneck_work_center,
        Some(WorkCenterId::new("WC-3DP-H2C"))
    );
}

#[test]
fn rt4_p2_p1_06_fast_mrp_detects_bom_cycle_through_undeclared_part() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: cal,
        parts: vec![
            MrpPart {
                part_id: PartId::new("A"),
                plant: PlantId::new("US-01"),
                lead_days: 1,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(10),
                ..Default::default()
            },
            MrpPart {
                part_id: PartId::new("B"),
                plant: PlantId::new("US-01"),
                lead_days: 1,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(5),
                ..Default::default()
            },
        ],
        // Part C is omitted from `parts`, forming a cycle A -> C -> A.
        bom_edges: vec![
            BomEdge::new("A", "C", Decimal::ONE),
            BomEdge::new("C", "A", Decimal::ONE),
        ],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![],
        ..Default::default()
    };

    assert!(run_mrp(&input).is_err());
    let fast_err = FastMrpEngine::from_mrp_input(&input, 30);
    assert!(
        fast_err.is_err(),
        "FastMrpEngine::from_mrp_input must reject BOM cycles involving undeclared parts"
    );
}

#[test]
fn rt5_p2_p1_01_negative_initial_stock_preserves_wbs_pegging_through_bom_explosion() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2026, 6, 1);
    let day_5 = cal.add_working_days(planning_date, 5);
    let day_20 = cal.add_working_days(planning_date, 20);

    let sub = PartId::new("SUB");
    let leaf = PartId::new("LEAF");
    let mut initial_stock = BTreeMap::new();
    initial_stock.insert(sub.clone(), Decimal::from(-7));

    let input = MrpInput {
        planning_date,
        calendar: cal,
        parts: vec![
            MrpPart {
                part_id: sub.clone(),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(50),
                ..Default::default()
            },
            MrpPart {
                part_id: leaf.clone(),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(10),
                ..Default::default()
            },
        ],
        bom_edges: vec![BomEdge::new("SUB", "LEAF", Decimal::from(2))],
        initial_stock,
        scheduled_receipts: vec![ScheduledReceipt {
            id: "PO-OPEN-5".into(),
            part_id: sub.clone(),
            plant: PlantId::new("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: day_5,
            qty: Decimal::from(5),
        }],
        independent_demands: vec![IndependentDemand {
            id: "WBS-DEM-10".into(),
            part_id: sub.clone(),
            plant: PlantId::new("US-01"),
            source: DemandSource::Wbs(WbsId::new("WBS-DEM-10")),
            due_date: day_20,
            qty: Decimal::from(10),
        }],
        ..Default::default()
    };

    let out = run_mrp(&input).unwrap();
    let sub_plos: Vec<&PlannedOrder> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == sub)
        .collect();
    assert_eq!(sub_plos.len(), 2);
    // Iterative OMDU rescheduling expedites PO-OPEN-5 (qty 5, day+5) to planning_date to cover
    // 5 of the -7 opening deficit (leaving PLO-1 qty 2 on planning_date), and plans all 10 units
    // of WBS-DEM-10 cleanly on day+20!
    let plo_open = sub_plos
        .iter()
        .find(|o| o.due_date == planning_date)
        .expect("expected SUB PLO for remaining opening deficit on planning_date");
    assert_eq!(plo_open.qty, Decimal::from(2));
    let plo_wbs = sub_plos
        .iter()
        .find(|o| o.due_date == day_20)
        .expect("expected SUB PLO for day+20 WBS demand");
    assert_eq!(plo_wbs.qty, Decimal::from(10));

    // PLO-2 (day+20, qty 10) MUST be pegged to WBS-DEM-10 at level 0!
    let sub_wbs_links: Vec<&PeggingLink> = out
        .pegging_links
        .iter()
        .filter(|l| l.planned_order_id == plo_wbs.id)
        .collect();
    assert_eq!(sub_wbs_links.len(), 1, "links={:?}", out.pegging_links);
    assert_eq!(sub_wbs_links[0].root_demand_id, "WBS-DEM-10");
    assert_eq!(
        sub_wbs_links[0].root_source,
        DemandSource::Wbs(WbsId::new("WBS-DEM-10"))
    );
    assert_eq!(sub_wbs_links[0].pegged_qty, Decimal::from(10));
    assert_eq!(sub_wbs_links[0].level, 0);

    // Exploded LEAF PLO for PLO-2 (qty 20) MUST propagate WBS-DEM-10 at level 1!
    let leaf_wbs_links: Vec<&PeggingLink> = out
        .pegging_links
        .iter()
        .filter(|l| l.part_id == leaf && l.parent_planned_order_id.as_deref() == Some(&plo_wbs.id))
        .collect();
    assert_eq!(leaf_wbs_links.len(), 1, "links={:?}", out.pegging_links);
    assert_eq!(leaf_wbs_links[0].root_demand_id, "WBS-DEM-10");
    assert_eq!(
        leaf_wbs_links[0].root_source,
        DemandSource::Wbs(WbsId::new("WBS-DEM-10"))
    );
    assert_eq!(leaf_wbs_links[0].pegged_qty, Decimal::from(20));
    assert_eq!(leaf_wbs_links[0].level, 1);
}

#[test]
fn rt5_p2_p1_02_aps_sequential_days_physical_cap_subday_no_overlap_and_partial_confirmations() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let start = d(2026, 12, 14); // Monday

    // 1) 5 sequential 8-hour (480 min) ops across 5 different 480 min/day WCs (queue_minutes = 0)
    //    must span 5 working days (2026-12-14 ..= 2026-12-18), never collapsing onto 1 day!
    let wcs: Vec<WorkCenter> = (1..=5)
        .map(|i| {
            WorkCenter::new(
                format!("WC-SEQ-{i}"),
                "US-01",
                format!("Station {i}"),
                WorkCenterKind::Assembly,
                480,
                Decimal::from(50),
                Decimal::from(20),
                cal.clone(),
            )
        })
        .collect();
    let ops: Vec<RoutingOperation> = (1..=5)
        .map(|i| RoutingOperation {
            seq: i * 10,
            work_center_id: WorkCenterId::new(format!("WC-SEQ-{i}")),
            description: format!("Step {i}"),
            setup_minutes: Decimal::ZERO,
            run_minutes_per_unit: Decimal::from(480),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
        })
        .collect();
    let part5 = PartId::new("FIVE-DAY-ASSY");
    let rtg5 = Routing {
        id: RoutingId::new("RTG-5DAY"),
        part_id: part5.clone(),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: ops,
    };
    let plo5 = PlannedOrder {
        id: "PLO-5DAY".into(),
        part_id: part5.clone(),
        plant: PlantId::new("US-01"),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: start,
        due_date: d(2026, 12, 25),
        qty: Decimal::ONE,
        estimated_cost: Decimal::from(1000),
    };
    let cfg5 = ApsConfig::new(wcs, BTreeMap::from([(part5, rtg5)]), vec![]);
    let sched5 = schedule_finite_capacity(start, &cfg5, &[plo5], &[]).unwrap();
    let ctp5 = sched5.order_ctps.get("PLO-5DAY").unwrap();
    assert_eq!(ctp5.finite_start_date, d(2026, 12, 14));
    assert_eq!(ctp5.ctp_date, d(2026, 12, 18));
    for (idx, op) in sched5.operations.iter().enumerate() {
        let expected_day = d(2026, 12, 14 + idx as u32);
        assert_eq!(op.start_date, expected_day);
        assert_eq!(op.end_date, expected_day);
    }

    // 2) Single unit (qty=1): 37h (2,220 min) serial curing on 2-oven WC-CURE-OVEN (2,880 min/day)
    //    must cap per-unit daily consumption at <= 1,440 min/day (spanning >= 2 calendar days),
    //    and 156 min hydro/vac followed by 480 min shop labor on 480 min/day WCs must not overlap.
    let wc_cure = WorkCenter::new(
        "WC-CURE-OVEN",
        "US-01",
        "Dual Cure Oven",
        WorkCenterKind::Assembly,
        2_880,
        Decimal::from(10),
        Decimal::from(5),
        cal.clone(),
    );
    let wc_test = WorkCenter::new(
        "WC-HYDRO",
        "US-01",
        "Hydro/Vac Test",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(50),
        Decimal::from(20),
        cal.clone(),
    );
    let wc_shop = WorkCenter::new(
        "WC-SHOP",
        "US-01",
        "Final Assembly",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(60),
        Decimal::from(20),
        cal.clone(),
    );
    let part_unit = PartId::new("UNIT-SER");
    let rtg_unit = Routing {
        id: RoutingId::new("RTG-UNIT"),
        part_id: part_unit.clone(),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CURE-OVEN"),
                description: "37h serial cure".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(2_220),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-HYDRO"),
                description: "Hydro/vac test".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(156),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-SHOP"),
                description: "Final assembly".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(480),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let plo_unit = PlannedOrder {
        id: "PLO-UNIT-1".into(),
        part_id: part_unit.clone(),
        plant: PlantId::new("US-01"),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: start,
        due_date: d(2026, 12, 31),
        qty: Decimal::ONE,
        estimated_cost: Decimal::from(500),
    };
    let cfg_unit = ApsConfig::new(
        vec![wc_cure, wc_test.clone(), wc_shop.clone()],
        BTreeMap::from([(part_unit.clone(), rtg_unit)]),
        vec![],
    );
    let sched_unit = schedule_finite_capacity(start, &cfg_unit, &[plo_unit], &[]).unwrap();
    let cure_op = &sched_unit.operations[0];
    assert!(
        cure_op.end_date > cure_op.start_date,
        "37h single-unit cure cannot finish in 1 calendar day: {cure_op:?}"
    );
    for alloc in &cure_op.daily_allocations {
        assert!(
            alloc.minutes <= Decimal::from(1_440),
            "single unit exceeded 1,440 min/day: {alloc:?}"
        );
    }
    let hydro_op = &sched_unit.operations[1];
    let shop_op = &sched_unit.operations[2];
    // Total minutes of hydro + shop on any single shared calendar day must not exceed 480!
    let mut mins_by_day: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    for a in hydro_op.daily_allocations.iter().chain(shop_op.daily_allocations.iter()) {
        *mins_by_day.entry(a.date).or_default() += a.minutes;
    }
    for (dt, mins) in &mins_by_day {
        assert!(
            *mins <= Decimal::from(480),
            "hydro + shop overlapped on {dt}: {mins} min > 480"
        );
    }

    // 3) Aggregated partial OperationConfirmations on seq 10 (6 + 3 + 1 == 10 planned) must skip seq 10!
    let mut wo = WorkOrder {
        id: WorkOrderId::new("WO-PARTIAL-CONF"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: part_unit.clone(),
        revision: Revision::new("A"),
        planned_qty: Qty::each(10),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::InProgress,
        routing_id: RoutingId::new("RTG-CONF"),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: Decimal::from(500),
        planned_start: start,
        planned_due: d(2026, 12, 31),
        actual_start: Some(start),
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![
            OperationConfirmation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-HYDRO"),
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::from(60),
                actual_labor_minutes: Decimal::from(60),
                actual_machine_minutes: Decimal::from(60),
                good_qty: Decimal::from(6),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                labor_cost: Decimal::from(50),
                machine_cost: Decimal::from(20),
                scrap_cost: Decimal::ZERO,
                confirmed_at: start,
                operator_id: "op1".into(),
            },
            OperationConfirmation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-HYDRO"),
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::from(40),
                actual_labor_minutes: Decimal::from(40),
                actual_machine_minutes: Decimal::from(40),
                good_qty: Decimal::from(3),
                scrap_qty: Decimal::from(1),
                scrap_reason: Some("rework".into()),
                scrap_category: None,
                scrap_reason_code: None,
                labor_cost: Decimal::from(33),
                machine_cost: Decimal::from(13),
                scrap_cost: Decimal::from(500),
                confirmed_at: start,
                operator_id: "op2".into(),
            },
        ],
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
    let rtg_conf = Routing {
        id: RoutingId::new("RTG-CONF"),
        part_id: part_unit.clone(),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-HYDRO"),
                description: "Confirmed in two partial runs".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-SHOP"),
                description: "Remaining op".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let cfg_conf = ApsConfig::new(
        vec![wc_test, wc_shop],
        BTreeMap::from([(part_unit, rtg_conf)]),
        vec![wo.clone()],
    );
    let sched_conf = schedule_finite_capacity(start, &cfg_conf, &[], &[]).unwrap();
    let seqs: Vec<u32> = sched_conf.operations.iter().map(|o| o.seq).collect();
    assert_eq!(seqs, vec![20], "summed partial confirmations (6+3+1=10) must skip seq 10");
    // Verify incomplete sum (6+2=8 < 10) still schedules seq 10.
    wo.confirmations[1].good_qty = Decimal::from(2);
    wo.confirmations[1].scrap_qty = Decimal::ZERO;
    let cfg_partial = ApsConfig::new(
        cfg_conf.work_centers,
        cfg_conf.routings,
        vec![wo],
    );
    let sched_partial = schedule_finite_capacity(start, &cfg_partial, &[], &[]).unwrap();
    let seqs2: Vec<u32> = sched_partial.operations.iter().map(|o| o.seq).collect();
    assert_eq!(seqs2, vec![10, 20]);
}

#[test]
fn rt5_p3_p0_03_compact_bom_and_run_mrp_reject_decimal_overflow_without_panicking() {
    // 1) CompactBom::build with Decimal::MAX * (1 + 1) must return ErpError::Validation, not panic.
    let err_bom = CompactBom::build(
        &[],
        &[BomEdge::new("A", "B", Decimal::MAX).with_scrap_rate(Decimal::ONE)],
    )
    .unwrap_err();
    assert!(matches!(err_bom, bomcad_erp_core::ErpError::Validation(_)));

    // 2) run_mrp with qty = 2 and unit_cost = Decimal::MAX must return ErpError::Validation, not panic.
    let part = MrpPart {
        part_id: PartId::new("P-OVERFLOW"),
        plant: PlantId::new("US-01"),
        lead_days: 1,
        safety_stock: Decimal::ZERO,
        lot_sizing: LotSizingRule::LotForLot,
        make_or_buy: MakeOrBuy::Buy,
        unit_cost: Decimal::MAX,
        ..Default::default()
    };
    let input = MrpInput {
        planning_date: d(2026, 12, 12),
        calendar: BusinessCalendar::standard_mon_fri("5D"),
        parts: vec![part],
        bom_edges: vec![],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-OVR".into(),
            source: DemandSource::SalesOrder,
            part_id: PartId::new("P-OVERFLOW"),
            plant: PlantId::new("US-01"),
            due_date: d(2026, 12, 20),
            qty: Decimal::from(2),
        }],
        ..Default::default()
    };
    let err_mrp = run_mrp(&input).unwrap_err();
    assert!(matches!(err_mrp, bomcad_erp_core::ErpError::Validation(_)));
}

#[test]
fn rt5_p3_p1_01_unrouted_intermediate_make_propagates_child_ctp_to_parent() {
    let start = d(2026, 12, 14);
    let cal_7d = BusinessCalendar {
        id: "7D".into(),
        workdays: [1, 2, 3, 4, 5, 6, 7].into_iter().collect(),
        holidays: Default::default(),
    };
    let wc_print = WorkCenter::new(
        "WC-3DP",
        "US-01",
        "3D Printer",
        WorkCenterKind::Assembly,
        1_440,
        Decimal::from(10),
        Decimal::from(5),
        cal_7d.clone(),
    );
    let wc_asm = WorkCenter::new(
        "WC-ASM",
        "US-01",
        "Final Assembly",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(50),
        Decimal::from(20),
        cal_7d,
    );

    let rtg_a = Routing {
        id: RoutingId::new("RTG-A"),
        part_id: PartId::new("PART-A"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-ASM"),
            description: "Final asm 1d".into(),
            setup_minutes: Decimal::ZERO,
            run_minutes_per_unit: Decimal::from(480),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
        }],
    };
    let rtg_c = Routing {
        id: RoutingId::new("RTG-C"),
        part_id: PartId::new("PART-C"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-3DP"),
            description: "20d print".into(),
            setup_minutes: Decimal::ZERO,
            run_minutes_per_unit: Decimal::from(20 * 1_440),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
        }],
    };

    // 3-level Make chain: PLO-A (LLC 0, routed) -> PLO-B (LLC 1, UNROUTED) -> PLO-C (LLC 2, 20d print).
    let plos = vec![
        PlannedOrder {
            id: "PLO-A".into(),
            part_id: PartId::new("PART-A"),
            plant: PlantId::new("US-01"),
            kind: PlannedOrderKind::Make,
            llc: 0,
            start_date: d(2026, 12, 18),
            due_date: d(2026, 12, 19),
            qty: Decimal::ONE,
            estimated_cost: Decimal::from(100),
        },
        PlannedOrder {
            id: "PLO-B".into(),
            part_id: PartId::new("PART-B"),
            plant: PlantId::new("US-01"),
            kind: PlannedOrderKind::Make,
            llc: 1,
            start_date: d(2026, 12, 17),
            due_date: d(2026, 12, 18),
            qty: Decimal::ONE,
            estimated_cost: Decimal::from(50),
        },
        PlannedOrder {
            id: "PLO-C".into(),
            part_id: PartId::new("PART-C"),
            plant: PlantId::new("US-01"),
            kind: PlannedOrderKind::Make,
            llc: 2,
            start_date: start,
            due_date: d(2026, 12, 16),
            qty: Decimal::ONE,
            estimated_cost: Decimal::from(25),
        },
    ];
    let pegging = vec![
        PeggingLink {
            planned_order_id: "PLO-B".into(),
            part_id: PartId::new("PART-B"),
            parent_planned_order_id: Some("PLO-A".into()),
            parent_part_id: Some(PartId::new("PART-A")),
            root_demand_id: "SO-1".into(),
            root_source: DemandSource::SalesOrder,
            root_part_id: PartId::new("PART-A"),
            root_due_date: d(2026, 12, 19),
            level: 1,
            pegged_qty: Decimal::ONE,
        },
        PeggingLink {
            planned_order_id: "PLO-C".into(),
            part_id: PartId::new("PART-C"),
            parent_planned_order_id: Some("PLO-B".into()),
            parent_part_id: Some(PartId::new("PART-B")),
            root_demand_id: "SO-1".into(),
            root_source: DemandSource::SalesOrder,
            root_part_id: PartId::new("PART-A"),
            root_due_date: d(2026, 12, 19),
            level: 2,
            pegged_qty: Decimal::ONE,
        },
    ];

    let cfg = ApsConfig::new(
        vec![wc_print, wc_asm],
        BTreeMap::from([
            (PartId::new("PART-A"), rtg_a),
            (PartId::new("PART-C"), rtg_c),
        ]),
        vec![],
    );
    let sched = schedule_finite_capacity(start, &cfg, &plos, &pegging).unwrap();

    let ctp_c = &sched.order_ctps["PLO-C"];
    let ctp_b = &sched.order_ctps["PLO-B"];
    let ctp_a = &sched.order_ctps["PLO-A"];

    assert!(!ctp_c.on_time);
    assert_eq!(ctp_b.finite_start_date, ctp_c.ctp_date);
    assert_eq!(ctp_b.ctp_date, ctp_c.ctp_date);
    assert!(!ctp_b.on_time);
    assert!(ctp_b.delay_days > 0);
    assert!(
        ctp_a.finite_start_date >= ctp_c.ctp_date,
        "parent PLO-A started {} before child PLO-C finished {}!",
        ctp_a.finite_start_date,
        ctp_c.ctp_date
    );
    assert!(!ctp_a.on_time);
    assert!(
        sched
            .exceptions
            .iter()
            .any(|e| e.kind == CapacityExceptionKind::LateCompletion
                && e.order_id.as_deref() == Some("PLO-B")),
        "unrouted late intermediate PLO-B must emit LateCompletion"
    );
}

#[test]
fn rt5_p3_p1_02_cross_shift_bottleneck_and_weekend_7d_handoff() {
    let cal_5d = BusinessCalendar::standard_mon_fri("5D");
    let cal_7d = BusinessCalendar {
        id: "7D".into(),
        workdays: [1, 2, 3, 4, 5, 6, 7].into_iter().collect(),
        holidays: Default::default(),
    };

    // Case 1: 7D 24h printer (11,574m) -> 7D 24h cure oven (finishing Fri at 834m) -> empty 5D 8h hydro/vac (156m).
    // Cross-shift handoff from Fri 834m to Mon on empty WC-HYDRO-VAC must NOT attribute WC-HYDRO-VAC as bottleneck!
    let wc_3dp = WorkCenter::new(
        "WC-3DP-H2C",
        "US-01",
        "3DP H2C",
        WorkCenterKind::Assembly,
        1_440,
        Decimal::from(10),
        Decimal::from(5),
        cal_7d.clone(),
    );
    let wc_cure = WorkCenter::new(
        "WC-CURE-OVEN",
        "US-01",
        "Cure Oven",
        WorkCenterKind::Assembly,
        1_440,
        Decimal::from(10),
        Decimal::from(5),
        cal_7d.clone(),
    );
    let wc_hydro = WorkCenter::new(
        "WC-HYDRO-VAC",
        "US-01",
        "Hydro Vac",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(50),
        Decimal::from(20),
        cal_5d.clone(),
    );
    let part1 = PartId::new("UNIT-XSHIFT");
    // Start Wed 2027-02-10: 11,574m = 8d + 54m -> Thu Feb 18 @ 54m; + 2,220m cure -> Fri Feb 19 @ 834m!
    let rtg1 = Routing {
        id: RoutingId::new("RTG-XSHIFT"),
        part_id: part1.clone(),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-3DP-H2C"),
                description: "Print".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(11_574),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-CURE-OVEN"),
                description: "Cure".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(2_220),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-HYDRO-VAC"),
                description: "Hydro vac".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(156),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let plo1 = PlannedOrder {
        id: "PLO-XSHIFT".into(),
        part_id: part1.clone(),
        plant: PlantId::new("US-01"),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: d(2027, 2, 10),
        due_date: d(2027, 3, 1),
        qty: Decimal::ONE,
        estimated_cost: Decimal::from(500),
    };
    let cfg1 = ApsConfig::new(
        vec![wc_3dp, wc_cure, wc_hydro],
        BTreeMap::from([(part1, rtg1)]),
        vec![],
    );
    let sched1 = schedule_finite_capacity(d(2027, 2, 10), &cfg1, &[plo1], &[]).unwrap();
    let ctp1 = &sched1.order_ctps["PLO-XSHIFT"];
    assert_eq!(
        ctp1.bottleneck_work_center,
        Some(WorkCenterId::new("WC-3DP-H2C")),
        "empty WC-HYDRO-VAC must not be misattributed as bottleneck on cross-shift handoff"
    );

    // Case 2: 5-day Mon-Fri 480m op finishing Friday 2026-12-18 -> 7-day 1440m bench op
    // must start Saturday 2026-12-19, NOT stall across the weekend to Monday 2026-12-21!
    let wc_lab = WorkCenter::new(
        "WC-LAB",
        "US-01",
        "5D Lab",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(50),
        Decimal::from(20),
        cal_5d,
    );
    let wc_bench = WorkCenter::new(
        "WC-BENCH",
        "US-01",
        "7D Test Bench",
        WorkCenterKind::Assembly,
        1_440,
        Decimal::from(10),
        Decimal::from(5),
        cal_7d,
    );
    let part2 = PartId::new("UNIT-WKND");
    let rtg2 = Routing {
        id: RoutingId::new("RTG-WKND"),
        part_id: part2.clone(),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-LAB"),
                description: "Fri full shift".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(480),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-BENCH"),
                description: "Weekend 24h burn-in".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(1_440),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let plo2 = PlannedOrder {
        id: "PLO-WKND".into(),
        part_id: part2.clone(),
        plant: PlantId::new("US-01"),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: d(2026, 12, 18), // Friday
        due_date: d(2026, 12, 20),
        qty: Decimal::ONE,
        estimated_cost: Decimal::from(200),
    };
    let cfg2 = ApsConfig::new(
        vec![wc_lab, wc_bench],
        BTreeMap::from([(part2, rtg2)]),
        vec![],
    );
    let sched2 = schedule_finite_capacity(d(2026, 12, 18), &cfg2, &[plo2], &[]).unwrap();
    let bench_op = sched2.operations.iter().find(|o| o.seq == 20).unwrap();
    assert_eq!(
        bench_op.start_date,
        d(2026, 12, 19),
        "7-day bench must start Saturday 2026-12-19 without weekend stall"
    );
    assert_eq!(bench_op.end_date, d(2026, 12, 19));
    assert_eq!(sched2.order_ctps["PLO-WKND"].ctp_date, d(2026, 12, 19));
}

#[test]
fn rt5_p4_p0_02_run_mrp_checked_arithmetic_no_panic_on_overflow() {
    use bomcad_erp_core::ErpError;

    let cal = BusinessCalendar::standard_mon_fri("US");
    let start = d(2026, 6, 1);
    let due = d(2026, 6, 10);
    let part = PartId::new("P-OVR");
    let plant = PlantId::new("US-01");

    // (a) 1 ScheduledReceipt + 2 IndependentDemands on the same date summing past Decimal::MAX
    //     (previously panicked in analyze_rescheduling before line 296 checked sum).
    let input_a = MrpInput {
        planning_date: start,
        calendar: cal.clone(),
        parts: vec![MrpPart {
            part_id: part.clone(),
            plant: plant.clone(),
            lead_days: 1,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: Decimal::ONE,
            ..Default::default()
        }],
        bom_edges: vec![],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![ScheduledReceipt {
            id: "PO-1".into(),
            part_id: part.clone(),
            plant: plant.clone(),
            source: SupplySource::PurchaseOrder,
            due_date: due,
            qty: Decimal::from(5),
        }],
        independent_demands: vec![
            IndependentDemand {
                id: "D-1".into(),
                part_id: part.clone(),
                plant: plant.clone(),
                source: DemandSource::SalesOrder,
                due_date: due,
                qty: Decimal::MAX,
            },
            IndependentDemand {
                id: "D-2".into(),
                part_id: part.clone(),
                plant: plant.clone(),
                source: DemandSource::SalesOrder,
                due_date: due,
                qty: Decimal::ONE,
            },
        ],
        ..Default::default()
    };
    let res_a = std::panic::catch_unwind(|| run_mrp(&input_a)).expect("case (a) must not panic");
    assert!(
        matches!(res_a, Err(ErpError::Validation(_))),
        "expected Validation overflow error in case (a), got {res_a:?}"
    );

    // (b) initial_stock = -Decimal::MAX and safety_stock = 1 (previously panicked at safety_stock - initial_on_hand).
    let mut initial_b = BTreeMap::new();
    initial_b.insert(part.clone(), -Decimal::MAX);
    let input_b = MrpInput {
        planning_date: start,
        calendar: cal.clone(),
        parts: vec![MrpPart {
            part_id: part.clone(),
            plant: plant.clone(),
            lead_days: 1,
            safety_stock: Decimal::ONE,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: Decimal::ONE,
            ..Default::default()
        }],
        bom_edges: vec![],
        initial_stock: initial_b,
        scheduled_receipts: vec![],
        independent_demands: vec![],
        ..Default::default()
    };
    let res_b = std::panic::catch_unwind(|| run_mrp(&input_b)).expect("case (b) must not panic");
    assert!(
        matches!(res_b, Err(ErpError::Validation(_))),
        "expected Validation overflow error in case (b), got {res_b:?}"
    );

    // (c) LotSizingRule::PeriodOfSupply(5) with demands Decimal::MAX and 1 on adjacent days
    //     (previously panicked in apply_lot_sizing).
    let input_c = MrpInput {
        planning_date: start,
        calendar: cal,
        parts: vec![MrpPart {
            part_id: part.clone(),
            plant: plant.clone(),
            lead_days: 1,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::PeriodOfSupply(5),
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: Decimal::ONE,
            ..Default::default()
        }],
        bom_edges: vec![],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![
            IndependentDemand {
                id: "D-POS-1".into(),
                part_id: part.clone(),
                plant: plant.clone(),
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 8),
                qty: Decimal::MAX,
            },
            IndependentDemand {
                id: "D-POS-2".into(),
                part_id: part,
                plant,
                source: DemandSource::SalesOrder,
                due_date: d(2026, 6, 9),
                qty: Decimal::ONE,
            },
        ],
        ..Default::default()
    };
    let res_c = std::panic::catch_unwind(|| run_mrp(&input_c)).expect("case (c) must not panic");
    assert!(
        matches!(res_c, Err(ErpError::Validation(_))),
        "expected Validation overflow error in case (c), got {res_c:?}"
    );
}

#[test]
fn rt5_p4_p0_03_schedule_finite_capacity_rejects_hostile_qty_overflow() {
    use bomcad_erp_core::ErpError;

    let cal = BusinessCalendar::standard_mon_fri("US");
    let start = d(2026, 6, 1);
    let part = PartId::new("P-HOSTILE-APS");
    let wc = WorkCenter::new(
        "WC-1",
        "US-01",
        "Assembly",
        WorkCenterKind::Assembly,
        480,
        Decimal::from(50),
        Decimal::from(20),
        cal,
    );
    let op = RoutingOperation {
        seq: 10,
        work_center_id: WorkCenterId::new("WC-1"),
        description: "Assemble".into(),
        setup_minutes: Decimal::from(15),
        run_minutes_per_unit: Decimal::from(10),
        queue_minutes: Decimal::ZERO,
        linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
    };
    assert!(matches!(
        op.checked_active_minutes(Decimal::MAX),
        Err(ErpError::Validation(_))
    ));
    let rtg = Routing {
        id: RoutingId::new("RTG-HOSTILE"),
        part_id: part.clone(),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![op],
    };
    let plo = PlannedOrder {
        id: "PLO-HOSTILE".into(),
        part_id: part.clone(),
        plant: PlantId::new("US-01"),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: start,
        due_date: d(2026, 6, 15),
        qty: Decimal::MAX,
        estimated_cost: Decimal::from(100),
    };
    let cfg = ApsConfig::new(vec![wc], BTreeMap::from([(part, rtg)]), vec![]);
    let res = std::panic::catch_unwind(|| schedule_finite_capacity(start, &cfg, &[plo], &[]))
        .expect("schedule_finite_capacity must not panic on Decimal::MAX qty");
    assert!(
        matches!(res, Err(ErpError::Validation(_))),
        "expected Validation overflow error, got {res:?}"
    );
}

#[test]
fn rt5_p4_p1_02_aps_bottleneck_ignores_midday_handoff_calendar_spillover() {
    let cal_7d = BusinessCalendar {
        id: "US-7D".into(),
        workdays: [1, 2, 3, 4, 5, 6, 7].into_iter().collect(),
        holidays: Default::default(),
    };
    let start = d(2026, 6, 1);
    let part = PartId::new("UNIT-HANDOFF");

    let wc_heavy = WorkCenter::new(
        "WC-HEAVY",
        "US-01",
        "Heavy 24h Station",
        WorkCenterKind::Printer3d,
        1_440,
        Decimal::from(15),
        Decimal::from(10),
        cal_7d.clone(),
    );
    let wc_empty_fast = WorkCenter::new(
        "WC-EMPTY-FAST",
        "US-01",
        "Dual Oven Fast Empty",
        WorkCenterKind::Assembly,
        2_880,
        Decimal::from(10),
        Decimal::from(5),
        cal_7d,
    );
    let rtg = Routing {
        id: RoutingId::new("RTG-HANDOFF"),
        part_id: part.clone(),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-HEAVY"),
                description: "Long print (12500m -> finishes Day 9 at elapsed 980m)".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(12_500),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-EMPTY-FAST"),
                description: "37h cure on empty dual-oven WC (460m Day 9 + 1440m Day 10 + 320m Day 11)".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::from(2_220),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            },
        ],
    };
    let plo = PlannedOrder {
        id: "PLO-HANDOFF".into(),
        part_id: part.clone(),
        plant: PlantId::new("US-01"),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: start,
        due_date: d(2026, 6, 20),
        qty: Decimal::ONE,
        estimated_cost: Decimal::from(500),
    };
    let cfg = ApsConfig::new(
        vec![wc_heavy, wc_empty_fast],
        BTreeMap::from([(part, rtg)]),
        vec![],
    );
    let sched = schedule_finite_capacity(start, &cfg, &[plo], &[]).unwrap();
    let ctp = &sched.order_ctps["PLO-HANDOFF"];
    assert_eq!(
        ctp.bottleneck_work_center,
        Some(WorkCenterId::new("WC-HEAVY")),
        "empty downstream WC-EMPTY-FAST must not steal bottleneck via mid-day handoff spillover"
    );
}

#[test]
fn rt5_p6_p1_02_fast_mrp_rejects_overflowing_quantities_costs_scrap_instead_of_panic_or_zero() {
    use bomcad_erp_core::ErpError;
    use bomcad_mrp::{FastBomEdge, FastLotSizing, FastMrpEngine, FastPart};

    let cal = BusinessCalendar::standard_mon_fri("US");
    let start = d(2026, 6, 1);
    let due = d(2026, 6, 10);
    let plant = PlantId::new("US-01");
    let p_a = PartId::new("P-A");
    let p_b = PartId::new("P-B");

    let base_input = || MrpInput {
        planning_date: start,
        calendar: cal.clone(),
        parts: vec![
            MrpPart {
                part_id: p_a.clone(),
                plant: plant.clone(),
                lead_days: 1,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(10),
                ..Default::default()
            },
            MrpPart {
                part_id: p_b.clone(),
                plant: plant.clone(),
                lead_days: 1,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(5),
                ..Default::default()
            },
        ],
        bom_edges: vec![BomEdge {
            parent: p_a.clone(),
            child: p_b.clone(),
            fixed_qty: false,
            qty_per: Decimal::ONE,
            scrap_rate: Decimal::ZERO,
        }],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "D-1".into(),
            part_id: p_a.clone(),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty: Decimal::from(10),
        }],
        ..Default::default()
    };

    let huge_1e16 = Decimal::from(10_000_000_000_000_000i64);

    // (a) 1e16 (>= i64::MAX / 1000) in independent demand, initial stock, safety stock, or qty_per
    //     MUST return Err(Validation) instead of silently zeroing!
    for label in ["demand_1e16", "init_1e16", "ss_1e16", "bom_1e16"] {
        let mut inp = base_input();
        match label {
            "demand_1e16" => inp.independent_demands[0].qty = huge_1e16,
            "init_1e16" => {
                inp.initial_stock.insert(p_a.clone(), huge_1e16);
            }
            "ss_1e16" => inp.parts[0].safety_stock = huge_1e16,
            "bom_1e16" => inp.bom_edges[0].qty_per = huge_1e16,
            _ => unreachable!(),
        }
        let res = std::panic::catch_unwind(|| FastMrpEngine::from_mrp_input(&inp, 60))
            .expect("from_mrp_input must not panic on 1e16");
        assert!(
            matches!(res, Err(ErpError::Validation(_))),
            "case {label} must return Err(Validation) instead of silently zeroing, got {:?}",
            res.map(|_| "Ok")
        );
    }

    // (b) Decimal::MAX in demand, initial stock, safety stock, qty_per, unit_cost, or scrap_rate
    //     MUST return Err(Validation) without panicking!
    for label in [
        "demand_max",
        "init_max",
        "ss_max",
        "bom_max",
        "cost_max",
        "scrap_max",
    ] {
        let mut inp = base_input();
        match label {
            "demand_max" => inp.independent_demands[0].qty = Decimal::MAX,
            "init_max" => {
                inp.initial_stock.insert(p_a.clone(), Decimal::MAX);
            }
            "ss_max" => inp.parts[0].safety_stock = Decimal::MAX,
            "bom_max" => inp.bom_edges[0].qty_per = Decimal::MAX,
            "cost_max" => inp.parts[0].unit_cost = Decimal::MAX,
            "scrap_max" => inp.bom_edges[0].scrap_rate = Decimal::MAX,
            _ => unreachable!(),
        }
        let res = std::panic::catch_unwind(|| FastMrpEngine::from_mrp_input(&inp, 60))
            .expect("from_mrp_input must not panic on Decimal::MAX");
        assert!(
            matches!(res, Err(ErpError::Validation(_))),
            "case {label} must return Err(Validation), got {:?}",
            res.map(|_| "Ok")
        );
    }

    // (c) FastMrpEngine::build with qty_per_milli = i64::MAX and non-zero scrap_bps must reject i64 overflow!
    let parts = vec![
        FastPart {
            initial_stock_milli: 0,
            safety_stock_milli: 0,
            unit_cost_cents: 100,
            lot_sizing: FastLotSizing::LotForLot,
            lead_buckets: 1,
            is_make: true,
        },
        FastPart {
            initial_stock_milli: 0,
            safety_stock_milli: 0,
            unit_cost_cents: 50,
            lot_sizing: FastLotSizing::LotForLot,
            lead_buckets: 1,
            is_make: false,
        },
    ];
    let bad_edge = vec![FastBomEdge {
        parent: 0,
        child: 1,
        fixed_qty: false,
        qty_per_milli: i64::MAX,
        scrap_bps: 1_000,
    }];
    let build_res = FastMrpEngine::build(parts, &bad_edge, &[], &[], 30);
    assert!(matches!(build_res, Err(ErpError::Validation(_))));
}

#[test]
fn rt5_p7_p1_01_fast_mrp_run_no_wrap_or_panic_and_aligned_input_validation() {
    use bomcad_erp_core::ErpError;

    let plant = PlantId::new("P1");
    let p_a = PartId::new("FAST-A");
    let p_b = PartId::new("FAST-B");
    let start = d(2026, 6, 1);
    let due = d(2026, 6, 15);
    let cal = BusinessCalendar::standard_mon_fri("US");

    let make_base = || MrpInput {
        planning_date: start,
        calendar: cal.clone(),
        parts: vec![
            MrpPart {
                part_id: p_a.clone(),
                plant: plant.clone(),
                make_or_buy: MakeOrBuy::Make,
                lead_days: 1,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                unit_cost: Decimal::ONE,
                ..Default::default()
            },
            MrpPart {
                part_id: p_b.clone(),
                plant: plant.clone(),
                make_or_buy: MakeOrBuy::Buy,
                lead_days: 1,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                unit_cost: Decimal::ONE,
                ..Default::default()
            },
        ],
        bom_edges: vec![BomEdge {
            parent: p_a.clone(),
            child: p_b.clone(),
            fixed_qty: false,
            qty_per: Decimal::from(1_000_000i64),
            scrap_rate: Decimal::ZERO,
        }],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "D-1".into(),
            part_id: p_a.clone(),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty: Decimal::from(10_000_000_000i64),
        }],
        ..Default::default()
    };

    // (1a) BOM explosion > i64::MAX: run() MUST NOT wrap negative or drop child B orders;
    //      try_run() returns Err(Validation).
    {
        let inp = make_base();
        let (fast, idx_to_part) = FastMrpEngine::from_mrp_input(&inp, 60).unwrap();
        let b_idx = idx_to_part.iter().position(|p| p == &p_b).unwrap() as u32;
        let res = std::panic::catch_unwind(|| fast.run()).expect("fast.run() must never panic");
        let b_orders = res.orders_for_part(b_idx);
        assert!(
            !b_orders.is_empty(),
            "child B orders must NOT be dropped on BOM explosion > i64::MAX"
        );
        assert_eq!(b_orders[0].qty_milli, i64::MAX);
        assert!(matches!(fast.try_run(), Err(ErpError::Validation(_))));
    }

    // (1b) Same-bucket independent demand sum > i64::MAX: run() must saturate without panic; try_run() -> Err.
    {
        let mut inp = make_base();
        inp.bom_edges.clear();
        inp.independent_demands = vec![
            IndependentDemand {
                id: "D-SUM-1".into(),
                part_id: p_a.clone(),
                plant: plant.clone(),
                source: DemandSource::SalesOrder,
                due_date: due,
                qty: Decimal::from(5_000_000_000_000_000i64),
            },
            IndependentDemand {
                id: "D-SUM-2".into(),
                part_id: p_a.clone(),
                plant: plant.clone(),
                source: DemandSource::SalesOrder,
                due_date: due,
                qty: Decimal::from(5_000_000_000_000_000i64),
            },
        ];
        let (fast, _) = FastMrpEngine::from_mrp_input(&inp, 60).unwrap();
        let res = std::panic::catch_unwind(|| fast.run()).expect("same-bucket sum must not panic");
        assert_eq!(res.orders_for_part(0)[0].qty_milli, i64::MAX);
        assert!(matches!(fast.try_run(), Err(ErpError::Validation(_))));
    }

    // (1c) PackMultiple rounding near i64::MAX: net_req + pack - 1 MUST NOT overflow i64!
    {
        let mut inp = make_base();
        inp.bom_edges.clear();
        inp.parts[0].lot_sizing =
            LotSizingRule::PackMultiple(Decimal::from(1_000_000_000_000_000i64));
        inp.independent_demands[0].qty = Decimal::from(9_000_000_000_000_000i64);
        let (fast, _) = FastMrpEngine::from_mrp_input(&inp, 60).unwrap();
        let res = std::panic::catch_unwind(|| fast.run()).expect("PackMultiple must not panic");
        assert_eq!(
            res.orders_for_part(0)[0].qty_milli,
            9_000_000_000_000_000_000i64
        );
        // Exact multiple <= i64::MAX succeeds in try_run() too!
        assert!(fast.try_run().is_ok());
    }

    // (1d) safety_stock - initial_stock > i64::MAX: must not panic on subtraction!
    {
        let mut inp = make_base();
        inp.bom_edges.clear();
        inp.independent_demands.clear();
        inp.initial_stock
            .insert(p_a.clone(), Decimal::from(-5_000_000_000_000_000i64));
        inp.parts[0].safety_stock = Decimal::from(5_000_000_000_000_000i64);
        let (fast, _) = FastMrpEngine::from_mrp_input(&inp, 60).unwrap();
        let res =
            std::panic::catch_unwind(|| fast.run()).expect("safety - initial must not panic");
        assert_eq!(res.orders_for_part(0)[0].qty_milli, i64::MAX);
        assert!(matches!(fast.try_run(), Err(ErpError::Validation(_))));
    }

    // (2) from_mrp_input validation parity with run_mrp: reject negative safety_stock,
    //     non-positive demands/receipts, and non-positive FixedOrderQty/PackMultiple.
    {
        let mut neg_ss = make_base();
        neg_ss.parts[0].safety_stock = Decimal::from(-1);
        assert!(matches!(
            FastMrpEngine::from_mrp_input(&neg_ss, 60),
            Err(ErpError::Validation(_))
        ));

        let mut zero_dem = make_base();
        zero_dem.independent_demands[0].qty = Decimal::ZERO;
        assert!(matches!(
            FastMrpEngine::from_mrp_input(&zero_dem, 60),
            Err(ErpError::Validation(_))
        ));

        let mut neg_rcpt = make_base();
        neg_rcpt.scheduled_receipts.push(ScheduledReceipt {
            id: "SR-BAD".into(),
            part_id: p_a.clone(),
            plant: plant.clone(),
            due_date: due,
            qty: Decimal::from(-5),
            source: SupplySource::PurchaseOrder,
        });
        assert!(matches!(
            FastMrpEngine::from_mrp_input(&neg_rcpt, 60),
            Err(ErpError::Validation(_))
        ));

        let mut bad_foq = make_base();
        bad_foq.parts[0].lot_sizing = LotSizingRule::FixedOrderQty(Decimal::ZERO);
        assert!(matches!(
            FastMrpEngine::from_mrp_input(&bad_foq, 60),
            Err(ErpError::Validation(_))
        ));

        let mut bad_pack = make_base();
        bad_pack.parts[0].lot_sizing = LotSizingRule::PackMultiple(Decimal::from(-10));
        assert!(matches!(
            FastMrpEngine::from_mrp_input(&bad_pack, 60),
            Err(ErpError::Validation(_))
        ));
    }
}

#[test]
fn rt5_p7_p1_02_aps_unconstrained_loop_horizon_cap_and_naivedate_overflow_guard() {
    use bomcad_erp_core::ErpError;

    let plant = PlantId::new("US-01");
    let part = PartId::new("APS-OVF-PART");
    let wc_id = WorkCenterId::new("WC-OVF");
    let cal = BusinessCalendar::standard_mon_fri("US");

    let make_cfg = |run_min: Decimal| {
        let wc = WorkCenter::new(
            wc_id.clone(),
            plant.clone(),
            "Overflow Test WC",
            WorkCenterKind::Assembly,
            480,
            Decimal::from(50),
            Decimal::from(20),
            cal.clone(),
        );
        let rtg = Routing {
            id: RoutingId::new("RTG-OVF"),
            part_id: part.clone(),
            plant: plant.clone(),
            revision: Revision::new("A"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: wc_id.clone(),
                description: "Huge Op".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: run_min,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
            }],
        };
        ApsConfig::new(vec![wc], BTreeMap::from([(part.clone(), rtg)]), vec![])
    };

    let make_plo = |start: NaiveDate, due: NaiveDate| PlannedOrder {
        id: "PLO-APS-OVF".into(),
        part_id: part.clone(),
        plant: plant.clone(),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: start,
        due_date: due,
        qty: Decimal::ONE,
        estimated_cost: Decimal::ZERO,
    };

    // Case 1: Far-future planning_date (262_140-01-01) + 5_000_000 run minutes MUST return
    // Err(Validation) without panicking on NaiveDate + Duration overflow!
    let far_future = NaiveDate::from_ymd_opt(262_140, 1, 1).unwrap();
    let cfg1 = make_cfg(Decimal::from(5_000_000i64));
    let plo1 = make_plo(far_future, far_future);
    let r1 = std::panic::catch_unwind(|| {
        schedule_finite_capacity(far_future, &cfg1, &[plo1], &[])
    });
    assert!(r1.is_ok(), "APS near NaiveDate::MAX must NOT panic");
    assert!(matches!(r1.unwrap(), Err(ErpError::Validation(_))));

    // Case 2: Normal planning_date (2026-06-01) + 50_000_000_000 run minutes (> 3650 days)
    // MUST return Err(Validation) immediately without OOM or NaiveDate::MAX panic!
    let normal_date = d(2026, 6, 1);
    let cfg2 = make_cfg(Decimal::from(50_000_000_000i64));
    let plo2 = make_plo(normal_date, normal_date);
    let r2 = std::panic::catch_unwind(|| {
        schedule_finite_capacity(normal_date, &cfg2, &[plo2], &[])
    });
    assert!(r2.is_ok(), "APS huge run_minutes_per_unit must NOT panic or OOM");
    assert!(matches!(r2.unwrap(), Err(ErpError::Validation(_))));

    // Case 3: planning_date == NaiveDate::MAX on a multi-day op MUST return Err(Validation), never panic!
    let cfg3 = make_cfg(Decimal::from(960i64));
    let plo3 = make_plo(NaiveDate::MAX, NaiveDate::MAX);
    let r3 = std::panic::catch_unwind(|| {
        schedule_finite_capacity(NaiveDate::MAX, &cfg3, &[plo3], &[])
    });
    assert!(r3.is_ok(), "APS at NaiveDate::MAX must NOT panic");
    assert!(matches!(r3.unwrap(), Err(ErpError::Validation(_))));
}

#[test]
fn w1c_lot_sizing_hb_wb_mb_and_universal_bstrf_rounding() {
    let cal = BusinessCalendar::standard_mon_fri("US-STD");
    let plan_dt = d(2026, 6, 1); // Monday
    let plant = PlantId::new("US-01");

    // 1. HB (ReplenishToMax = 100) + BSTRF rounding = 25:
    //    Stock = 30, demand = 20 on Jun 5 -> projected drops to 10 (< safety 20),
    //    replenish to 100 needs 90 -> rounded up to BSTRF 25 = 100!
    let mut part_hb = MrpPart::new("PART-HB", plant.clone(), MakeOrBuy::Buy, 2, Decimal::from(5));
    part_hb.safety_stock = Decimal::from(20);
    part_hb.lot_sizing_policy = Some(LotSizingPolicy::ReplenishToMax {
        max_stock_level: Decimal::from(100),
    });
    part_hb.rounding_value = Some(Decimal::from(25));

    // 2. WB (WeeklyBucket ISO week) + BSTRF rounding = 10:
    //    Two demands in ISO week 23 (Mon Jun 1: 7, Thu Jun 4: 8 -> total 15 -> BSTRF 10 => 20!)
    //    One demand in ISO week 24 (Mon Jun 8: 6 -> BSTRF 10 => 10, covered partially by 5 leftover -> net 1 -> BSTRF 10 => 10!)
    let mut part_wb = MrpPart::new("PART-WB", plant.clone(), MakeOrBuy::Buy, 1, Decimal::from(3));
    part_wb.lot_sizing_policy = Some(LotSizingPolicy::WeeklyBucket);
    part_wb.rounding_value = Some(Decimal::from(10));

    // 3. MB (MonthlyBucket) + BSTRF rounding = 15:
    //    Jun 3: 10, Jun 25: 12 (same calendar month => pooled 22 -> BSTRF 15 => 30!)
    //    Jul 2: 20 (next month, 8 surplus carried over => net 12 -> BSTRF 15 => 15!)
    let mut part_mb = MrpPart::new("PART-MB", plant.clone(), MakeOrBuy::Buy, 1, Decimal::from(4));
    part_mb.lot_sizing_policy = Some(LotSizingPolicy::MonthlyBucket);
    part_mb.rounding_value = Some(Decimal::from(15));

    let mut input = MrpInput::new(plan_dt, cal)
        .with_part(part_hb)
        .with_part(part_wb)
        .with_part(part_mb);
    input
        .plant_initial_stock
        .insert((PartId::new("PART-HB"), plant.clone()), Decimal::from(30));
    input.independent_demands = vec![
        IndependentDemand {
            id: "SO-HB-1".into(),
            part_id: PartId::new("PART-HB"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 5),
            qty: Decimal::from(20),
        },
        IndependentDemand {
            id: "SO-WB-1".into(),
            part_id: PartId::new("PART-WB"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 1),
            qty: Decimal::from(7),
        },
        IndependentDemand {
            id: "SO-WB-2".into(),
            part_id: PartId::new("PART-WB"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 4),
            qty: Decimal::from(8),
        },
        IndependentDemand {
            id: "SO-WB-3".into(),
            part_id: PartId::new("PART-WB"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 8),
            qty: Decimal::from(6),
        },
        IndependentDemand {
            id: "SO-MB-1".into(),
            part_id: PartId::new("PART-MB"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 3),
            qty: Decimal::from(10),
        },
        IndependentDemand {
            id: "SO-MB-2".into(),
            part_id: PartId::new("PART-MB"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 25),
            qty: Decimal::from(12),
        },
        IndependentDemand {
            id: "SO-MB-3".into(),
            part_id: PartId::new("PART-MB"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 7, 2),
            qty: Decimal::from(20),
        },
    ];

    let out = run_mrp(&input).unwrap();
    let hb_orders: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("PART-HB"))
        .collect();
    assert_eq!(hb_orders.len(), 1);
    assert_eq!(hb_orders[0].qty, Decimal::from(100));

    let wb_orders: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("PART-WB"))
        .collect();
    assert_eq!(wb_orders.len(), 2, "expected 1 weekly bucket order per ISO week: {wb_orders:?}");
    assert_eq!(wb_orders[0].due_date, d(2026, 6, 1));
    assert_eq!(wb_orders[0].qty, Decimal::from(20));
    assert_eq!(wb_orders[1].due_date, d(2026, 6, 8));
    assert_eq!(wb_orders[1].qty, Decimal::from(10));

    let mb_orders: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("PART-MB"))
        .collect();
    assert_eq!(mb_orders.len(), 2, "expected 1 monthly bucket order per calendar month: {mb_orders:?}");
    assert_eq!(mb_orders[0].due_date, d(2026, 6, 3));
    assert_eq!(mb_orders[0].qty, Decimal::from(30));
    assert_eq!(mb_orders[1].due_date, d(2026, 7, 2));
    assert_eq!(mb_orders[1].qty, Decimal::from(15));
}

#[test]
fn w1c_negative_bom_byproducts_531_netting_and_parallel_parity() {
    let cal = BusinessCalendar::standard_mon_fri("US-STD");
    let plan_dt = d(2026, 6, 1);
    let plant = PlantId::new("US-01");

    let mut input = MrpInput::new(plan_dt, cal)
        .with_part(MrpPart::new("HOUSING", plant.clone(), MakeOrBuy::Make, 2, Decimal::from(50)))
        .with_part(MrpPart::new("BAR-6061", plant.clone(), MakeOrBuy::Buy, 3, Decimal::from(12)))
        .with_part(MrpPart::new("AL-SWARF", plant.clone(), MakeOrBuy::Buy, 2, Decimal::from(2)));

    // Each machined HOUSING consumes 1 BAR-6061 and yields 2 kg of AL-SWARF (`qty_per = -2`, 531)!
    input.bom_edges = vec![
        BomEdge::new("HOUSING", "BAR-6061", Decimal::from(1)),
        BomEdge::by_product("HOUSING", "AL-SWARF", Decimal::from(2)),
    ];
    input.independent_demands = vec![
        IndependentDemand {
            id: "SO-HOUSING-1".into(),
            part_id: PartId::new("HOUSING"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 15),
            qty: Decimal::from(10),
        },
        // Scrap broker / recycling smelter demand for 25 kg of AL-SWARF on Jun 19:
        // 20 kg covered by HOUSING's 531 by-product receipt -> only 5 kg net Buy needed!
        IndependentDemand {
            id: "SO-SWARF-1".into(),
            part_id: PartId::new("AL-SWARF"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 19),
            qty: Decimal::from(25),
        },
    ];

    let seq = run_mrp(&input).unwrap();
    let par = run_fast_multiplant_mrp(&input).unwrap();

    assert_eq!(seq.by_product_receipts.len(), 1);
    assert_eq!(seq.by_product_receipts[0].part_id, PartId::new("AL-SWARF"));
    assert_eq!(seq.by_product_receipts[0].qty, Decimal::from(20));

    let swarf_plos: Vec<_> = seq
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("AL-SWARF"))
        .collect();
    assert_eq!(swarf_plos.len(), 1);
    assert_eq!(swarf_plos[0].qty, Decimal::from(5));

    // Bit-for-bit sequential vs parallel parity!
    assert_eq!(seq.planned_orders, par.planned_orders);
    assert_eq!(seq.by_product_receipts, par.by_product_receipts);
    assert_eq!(seq.pegging_links, par.pegging_links);
    assert_eq!(seq.supply_pegging_links, par.supply_pegging_links);
}

#[test]
fn w1c_live_date_effective_bom_alpgr_eord_equk_and_fefo_vfdat_mhdrz() {
    let cal = BusinessCalendar::standard_mon_fri("US-STD");
    let plan_dt = d(2026, 6, 1);
    let plant = PlantId::new("US-01");

    let mut seal = MrpPart::new("SEAL-VITON", plant.clone(), MakeOrBuy::Buy, 2, Decimal::from(4));
    seal.min_remaining_shelf_life_days = 10; // MHDRZ = 10 days

    let mut input = MrpInput::new(plan_dt, cal)
        .with_part(MrpPart::new("VALVE-ASM", plant.clone(), MakeOrBuy::Make, 2, Decimal::from(100)))
        .with_part(MrpPart::new("BODY-REV-A", plant.clone(), MakeOrBuy::Buy, 2, Decimal::from(20)))
        .with_part(MrpPart::new("BODY-REV-B", plant.clone(), MakeOrBuy::Buy, 2, Decimal::from(22)))
        .with_part(MrpPart::new("SPRING-ALT1", plant.clone(), MakeOrBuy::Buy, 2, Decimal::from(3)))
        .with_part(MrpPart::new("SPRING-ALT2", plant.clone(), MakeOrBuy::Buy, 2, Decimal::from(4)))
        .with_part(seal);

    // Date-effective BOM: BODY-REV-A active through Jun 30, BODY-REV-B active starting Jul 1!
    // Plus ALPGR group "SPR" splitting SPRING-ALT1 (70%) / SPRING-ALT2 (30%)!
    input.date_effective_bom = vec![
        DateEffectiveBomEdge::new(plant.clone(), "VALVE-ASM", "BODY-REV-A", Decimal::ONE)
            .with_validity(Some(d(2026, 1, 1)), Some(d(2026, 6, 30))),
        DateEffectiveBomEdge::new(plant.clone(), "VALVE-ASM", "BODY-REV-B", Decimal::ONE)
            .with_validity(Some(d(2026, 7, 1)), None),
        DateEffectiveBomEdge::new(plant.clone(), "VALVE-ASM", "SPRING-ALT1", Decimal::ONE)
            .with_alt_item_group("SPR", 1, Decimal::from(70)),
        DateEffectiveBomEdge::new(plant.clone(), "VALVE-ASM", "SPRING-ALT2", Decimal::ONE)
            .with_alt_item_group("SPR", 2, Decimal::from(30)),
    ];

    // EORD + EQUK/EQUP quota on BODY-REV-B: V-PRIME 60%, V-ALT 40%!
    input.source_list = vec![
        SourceListEntry {
            part_id: PartId::new("BODY-REV-B"),
            plant: plant.clone(),
            vendor_id: "V-PRIME".into(),
            valid_from: Some(d(2026, 1, 1)),
            valid_to: Some(d(2026, 12, 31)),
            is_fixed: false,
            is_blocked: false,
            mrp_relevant: Some("1".into()),
            block_reason: None,
        },
        SourceListEntry {
            part_id: PartId::new("BODY-REV-B"),
            plant: plant.clone(),
            vendor_id: "V-ALT".into(),
            valid_from: Some(d(2026, 1, 1)),
            valid_to: Some(d(2026, 12, 31)),
            is_fixed: false,
            is_blocked: false,
            mrp_relevant: Some("1".into()),
            block_reason: None,
        },
    ];
    input.quota_arrangements = vec![QuotaArrangement {
        quota_number: "QA-BODY-B".into(),
        part_id: PartId::new("BODY-REV-B"),
        plant: plant.clone(),
        valid_from: Some(d(2026, 1, 1)),
        valid_to: Some(d(2026, 12, 31)),
        items: vec![
            QuotaArrangementItem {
                item_no: 1,
                vendor_id: "V-PRIME".into(),
                quota_pct: Decimal::from(60),
                quota_allocated_qty: Decimal::ZERO,
                quota_base_qty: Decimal::ZERO,
            },
            QuotaArrangementItem {
                item_no: 2,
                vendor_id: "V-ALT".into(),
                quota_pct: Decimal::from(40),
                quota_allocated_qty: Decimal::ZERO,
                quota_base_qty: Decimal::ZERO,
            },
        ],
    }];

    // Batch VFDAT + MHDRZ (10d): B-SHORT has 10 units expiring Jun 20 (valid on Jun 5, EXPIRED on Jun 15!)
    input.batch_stock = vec![BatchExpiryRecord {
        part_id: PartId::new("SEAL-VITON"),
        plant: plant.clone(),
        storage_location: "MAIN".into(),
        batch_id: "B-SHORT".into(),
        unrestricted_qty: Decimal::from(10),
        quality_qty: Decimal::ZERO,
        blocked_qty: Decimal::ZERO,
        vfdat: Some(d(2026, 6, 20)),
        heat_lot: None,
        mill_cert_url: None,
    }];

    input.independent_demands = vec![
        // Order 1 starts in June -> explodes BODY-REV-A!
        IndependentDemand {
            id: "SO-JUNE".into(),
            part_id: PartId::new("VALVE-ASM"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 15),
            qty: Decimal::from(10),
        },
        // Order 2 starts in July -> explodes BODY-REV-B (with 60/40 vendor quota split)!
        IndependentDemand {
            id: "SO-JULY".into(),
            part_id: PartId::new("VALVE-ASM"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 7, 15),
            qty: Decimal::from(10),
        },
        // SEAL-VITON demand 1 on Jun 5 (qty 4): rem shelf life = 15d >= 10d -> covered by B-SHORT!
        IndependentDemand {
            id: "SO-SEAL-1".into(),
            part_id: PartId::new("SEAL-VITON"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 5),
            qty: Decimal::from(4),
        },
        // SEAL-VITON demand 2 on Jun 15 (qty 6): rem shelf life = 5d < 10d -> remaining 6 of B-SHORT expires!
        IndependentDemand {
            id: "SO-SEAL-2".into(),
            part_id: PartId::new("SEAL-VITON"),
            plant: plant.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 15),
            qty: Decimal::from(6),
        },
    ];

    let out = run_mrp(&input).unwrap();

    // Verify per-order date-effective BOM switch within ONE MRP run!
    let rev_a_qty: Decimal = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("BODY-REV-A"))
        .map(|o| o.qty)
        .sum();
    let rev_b_orders: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("BODY-REV-B"))
        .collect();
    assert_eq!(rev_a_qty, Decimal::from(10));
    assert_eq!(rev_b_orders.len(), 2, "EQUK 60/40 quota should split BODY-REV-B into 2 vendor PLOs");
    let mut rev_b_qtys: Vec<Decimal> = rev_b_orders.iter().map(|o| o.qty).collect();
    rev_b_qtys.sort();
    assert_eq!(rev_b_qtys, vec![Decimal::from(4), Decimal::from(6)]);
    for o in &rev_b_orders {
        assert!(out.planned_order_vendors.contains_key(&o.id));
    }

    // Verify ALPGR 70%/30% split across both orders (total 20 valves -> 14 ALT1 + 6 ALT2)!
    let alt1_qty: Decimal = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("SPRING-ALT1"))
        .map(|o| o.qty)
        .sum();
    let alt2_qty: Decimal = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("SPRING-ALT2"))
        .map(|o| o.qty)
        .sum();
    assert_eq!(alt1_qty, Decimal::from(14));
    assert_eq!(alt2_qty, Decimal::from(6));
    assert!(!out.alt_item_allocations.is_empty());

    // Verify FEFO VFDAT + MHDRZ future-date expiry netting!
    assert_eq!(out.expired_batch_exclusions.len(), 1);
    assert_eq!(out.expired_batch_exclusions[0].batch_id, "B-SHORT");
    assert_eq!(out.expired_batch_exclusions[0].excluded_qty, Decimal::from(6));
    assert_eq!(out.expired_batch_exclusions[0].demand_date, d(2026, 6, 15));
    let seal_plos: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("SEAL-VITON"))
        .collect();
    assert_eq!(seal_plos.len(), 1);
    assert_eq!(seal_plos[0].qty, Decimal::from(6));
    let seal_roots = trace_supply_to_root_demands(&out, &seal_plos[0].id);
    assert_eq!(seal_roots.len(), 1);
    assert_eq!(seal_roots[0].root_demand_id, "SO-SEAL-2");
}

#[test]
fn w1c_sobsl30_subcontractor_o_stock_and_sobsl40_in_transit_netting() {
    let cal = BusinessCalendar::standard_mon_fri("US-STD");
    let plan_dt = d(2026, 6, 1);
    let us = PlantId::new("US-01");
    let de = PlantId::new("DE-01");

    let mut subcon_part = MrpPart::new("ANODIZED-BODY", us.clone(), MakeOrBuy::Buy, 5, Decimal::from(40));
    subcon_part.subcontract_vendor = Some("V-ANODIZE".into());

    let mut input = MrpInput::new(plan_dt, cal)
        .with_part(subcon_part)
        .with_part(MrpPart::new("RAW-BLANK", us.clone(), MakeOrBuy::Buy, 3, Decimal::from(15)))
        .with_part(MrpPart::new(
            "PUMP-HEAD",
            us.clone(),
            MakeOrBuy::Transfer {
                source_plant: de.clone(),
                transit_days: 4,
            },
            1,
            Decimal::from(120),
        ))
        .with_part(MrpPart::new("PUMP-HEAD", de.clone(), MakeOrBuy::Make, 3, Decimal::from(120)));

    input.bom_edges = vec![BomEdge::new("ANODIZED-BODY", "RAW-BLANK", Decimal::ONE)];
    // Vendor already holds 6 RAW-BLANK units in O-stock (`AtSubcontractor`)!
    input.subcontractor_stock.insert(
        (PartId::new("RAW-BLANK"), us.clone(), "V-ANODIZE".into()),
        Decimal::from(6),
    );
    // 4 PUMP-HEAD units already InTransit to US-01!
    input
        .in_transit_stock
        .insert((PartId::new("PUMP-HEAD"), us.clone()), Decimal::from(4));

    input.independent_demands = vec![
        IndependentDemand {
            id: "SO-SUB-1".into(),
            part_id: PartId::new("ANODIZED-BODY"),
            plant: us.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 19),
            qty: Decimal::from(10),
        },
        IndependentDemand {
            id: "SO-STO-1".into(),
            part_id: PartId::new("PUMP-HEAD"),
            plant: us.clone(),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 19),
            qty: Decimal::from(10),
        },
    ];

    let out = run_mrp(&input).unwrap();
    // 10 ANODIZED-BODY need 10 RAW-BLANK, minus 6 already at V-ANODIZE O-stock => net 4 RAW-BLANK!
    let blank_qty: Decimal = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("RAW-BLANK"))
        .map(|o| o.qty)
        .sum();
    assert_eq!(blank_qty, Decimal::from(4));

    // 10 PUMP-HEAD at US-01 minus 4 InTransit => only 6 transferred from DE-01!
    let sto_qty: Decimal = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("PUMP-HEAD") && o.plant == us)
        .map(|o| o.qty)
        .sum();
    let de_make_qty: Decimal = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id == PartId::new("PUMP-HEAD") && o.plant == de)
        .map(|o| o.qty)
        .sum();
    assert_eq!(sto_qty, Decimal::from(6));
    assert_eq!(de_make_qty, Decimal::from(6));
}

#[test]
fn w1c_multilevel_supply_pegging_across_po_resb_wo_to_sales_order() {
    let cal = BusinessCalendar::standard_mon_fri("US-STD");
    let plan_dt = d(2026, 6, 1);
    let plant = PlantId::new("US-01");

    let mut input = MrpInput::new(plan_dt, cal)
        .with_part(MrpPart::new("FINAL-ASM", plant.clone(), MakeOrBuy::Make, 2, Decimal::from(200)))
        .with_part(MrpPart::new("RAW-FORGING", plant.clone(), MakeOrBuy::Buy, 5, Decimal::from(35)));
    input.bom_edges = vec![BomEdge::new("FINAL-ASM", "RAW-FORGING", Decimal::ONE)];

    // 2 units on hand + open WO-200 (8 units) satisfy Customer Sales Order SO-900 (10 units)!
    // WO-200 has an open RESB reservation for 8 RAW-FORGING units satisfied by open PO-100!
    input
        .plant_initial_stock
        .insert((PartId::new("FINAL-ASM"), plant.clone()), Decimal::from(2));
    input.scheduled_receipts = vec![
        ScheduledReceipt {
            id: "WO-200".into(),
            part_id: PartId::new("FINAL-ASM"),
            plant: plant.clone(),
            source: SupplySource::WorkOrder,
            due_date: d(2026, 6, 12),
            qty: Decimal::from(8),
        },
        ScheduledReceipt {
            id: "PO-100".into(),
            part_id: PartId::new("RAW-FORGING"),
            plant: plant.clone(),
            source: SupplySource::PurchaseOrder,
            due_date: d(2026, 6, 8),
            qty: Decimal::from(8),
        },
    ];
    input.wo_reservations = vec![DependentReservation {
        source: bomcad_mrp::ReservationSource::WorkOrder {
            reservation_id: "RESB-1".into(),
            work_order_id: "WO-200".into(),
        },
        part_id: PartId::new("RAW-FORGING"),
        plant: plant.clone(),
        segment: PlanningSegment::PlantUnrestricted,
        required_date: d(2026, 6, 9),
        open_qty: Decimal::from(8),
    }];
    input.independent_demands = vec![IndependentDemand {
        id: "SO-900".into(),
        part_id: PartId::new("FINAL-ASM"),
        plant: plant.clone(),
        source: DemandSource::SalesOrder,
        due_date: d(2026, 6, 15),
        qty: Decimal::from(10),
    }];

    let out = run_mrp(&input).unwrap();
    // Both ON_HAND and open ScheduledReceipts MUST appear in `supply_pegging_links`!
    assert!(out
        .supply_pegging_links
        .iter()
        .any(|l| l.supply_ref == SupplyRef::OnHand && l.root_demand_id == "SO-900" && l.pegged_qty == Decimal::from(2)));
    assert!(out
        .supply_pegging_links
        .iter()
        .any(|l| l.supply_ref == SupplyRef::ScheduledReceipt("WO-200".into()) && l.root_demand_id == "SO-900"));
    assert!(out
        .supply_pegging_links
        .iter()
        .any(|l| l.supply_ref == SupplyRef::ScheduledReceipt("PO-100".into()) && l.parent_doc_id.as_deref() == Some("WO-200")));

    // Multi-level upward trace from vendor PO-100 MUST walk PO-100 -> WO-200 -> SO-900!
    let chains = trace_supply_to_root_demands(&out, "PO-100");
    assert_eq!(chains.len(), 1, "chains={chains:?}");
    assert_eq!(chains[0].root_demand_id, "SO-900");
    assert_eq!(chains[0].order_chain, vec!["PO-100".to_string(), "WO-200".to_string()]);
    assert_eq!(chains[0].pegged_qty, Decimal::from(8));
}

#[test]
fn multiplant_aps_overflow_leveling_and_what_if_diff() {
    let cal = BusinessCalendar::standard_mon_fri("US-STD");
    let plan_dt = d(2026, 6, 1); // Monday
    let us = PlantId::new("US-01");
    let de = PlantId::new("DE-01");

    let wc_mill_1 = WorkCenter::new(
        WorkCenterId::new("WC-MILL-1"),
        us.clone(),
        "Haas VF-2SS #1",
        WorkCenterKind::Cnc,
        480,
        Decimal::from(95),
        Decimal::from(35),
        cal.clone(),
    );
    let wc_mill_2 = WorkCenter::new(
        WorkCenterId::new("WC-MILL-2"),
        us.clone(),
        "Haas VF-2SS #2 (Alternate)",
        WorkCenterKind::Cnc,
        480,
        Decimal::from(95),
        Decimal::from(35),
        cal.clone(),
    );
    let wc_de_cell = WorkCenter::new(
        WorkCenterId::new("WC-DE-CELL"),
        de.clone(),
        "Munich 5-Axis Cell",
        WorkCenterKind::Cnc,
        480,
        Decimal::from(110),
        Decimal::from(40),
        cal.clone(),
    );

    let rtg_us = Routing {
        id: RoutingId::new("RTG-US"),
        part_id: PartId::new("BRACKET"),
        plant: us.clone(),
        revision: Revision::new("A"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-MILL-1"),
            description: "CNC Mill US".into(),
            setup_minutes: Decimal::from(60),
            run_minutes_per_unit: Decimal::from(60),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
        }],
    };
    let rtg_de = Routing {
        id: RoutingId::new("RTG-DE"),
        part_id: PartId::new("BRACKET"),
        plant: de.clone(),
        revision: Revision::new("A"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-DE-CELL"),
            description: "CNC Mill DE".into(),
            setup_minutes: Decimal::from(30),
            run_minutes_per_unit: Decimal::from(60),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
        }],
    };

    // Configure WC-MILL-1 with alternate WC-MILL-2 and a PM outage on Jun 1-3!
    // Configure WC-DE-CELL with 2 machines * 2 shifts = 1,920 min/day effective capacity!
    let mut aps = ApsConfig::new(vec![wc_mill_1, wc_mill_2, wc_de_cell], BTreeMap::new(), vec![])
        .with_plant_routing(us.clone(), PartId::new("BRACKET"), rtg_us)
        .with_plant_routing(de.clone(), PartId::new("BRACKET"), rtg_de)
        .with_wc_extensions(
            "WC-MILL-1",
            WorkCenterExtensions {
                alternate_wc_id: Some("WC-MILL-2".into()),
                machine_count: 1,
                shifts_per_day: 1,
                setup_rate_per_hr: Some(Decimal::from(120)),
            },
        )
        .with_wc_extensions(
            "WC-DE-CELL",
            WorkCenterExtensions {
                alternate_wc_id: None,
                machine_count: 2,
                shifts_per_day: 2,
                setup_rate_per_hr: None,
            },
        );
    aps.inject_pm_outage(PmBreakdownOutage {
        order_id: "PM-BRK-1".into(),
        equipment_id: "EQ-VF2-1".into(),
        work_center_id: WorkCenterId::new("WC-MILL-1"),
        plant: Some(us.clone()),
        start_date: d(2026, 6, 1),
        end_date: d(2026, 6, 3),
        capacity_share: Decimal::ONE,
        reduced_capacity_minutes: Some(0),
        is_breakdown: true,
        reason: "Spindle chiller repair".into(),
    });

    let plos = vec![
        PlannedOrder {
            id: "PLO-US-1".into(),
            part_id: PartId::new("BRACKET"),
            plant: us.clone(),
            kind: PlannedOrderKind::Make,
            llc: 0,
            start_date: d(2026, 6, 1),
            due_date: d(2026, 6, 2),
            qty: Decimal::from(4),
            estimated_cost: Decimal::from(400),
        },
        PlannedOrder {
            id: "PLO-DE-1".into(),
            part_id: PartId::new("BRACKET"),
            plant: de.clone(),
            kind: PlannedOrderKind::Make,
            llc: 0,
            start_date: d(2026, 6, 1),
            due_date: d(2026, 6, 1),
            qty: Decimal::from(15), // 30 + 900 = 930 min -> fits in 1 day on 2x2=1920 min WC-DE-CELL!
            estimated_cost: Decimal::from(1500),
        },
    ];
    let sched = schedule_finite_capacity(plan_dt, &aps, &plos, &[]).unwrap();

    // US order MUST overflow off downed WC-MILL-1 onto healthy alternate WC-MILL-2 on Jun 1!
    let us_op = sched.operations.iter().find(|o| o.order_id == "PLO-US-1").unwrap();
    assert_eq!(us_op.work_center_id, WorkCenterId::new("WC-MILL-2"));
    assert_eq!(sched.order_ctps["PLO-US-1"].ctp_date, d(2026, 6, 1));
    assert!(sched.order_ctps["PLO-US-1"].on_time);

    // DE order MUST pick DE routing (`WC-DE-CELL`) and finish in 1 day thanks to 2x2=1920 cap!
    let de_op = sched.operations.iter().find(|o| o.order_id == "PLO-DE-1").unwrap();
    assert_eq!(de_op.work_center_id, WorkCenterId::new("WC-DE-CELL"));
    assert_eq!(sched.order_ctps["PLO-DE-1"].ctp_date, d(2026, 6, 1));
    assert_eq!(
        sched.work_center_loads[&WorkCenterId::new("WC-DE-CELL")].daily_buckets[0].capacity_minutes,
        1920
    );

    // Multi-plant What-If diff preserving `plant_initial_stock`.
    let mut what_if_input = MrpInput::new(plan_dt, cal)
        .with_part(MrpPart::new("BRACKET", us.clone(), MakeOrBuy::Make, 2, Decimal::from(100)))
        .with_part(MrpPart::new("RAW-BAR", us.clone(), MakeOrBuy::Buy, 3, Decimal::from(20)));
    what_if_input.bom_edges = vec![BomEdge::new("BRACKET", "RAW-BAR", Decimal::ONE)];
    what_if_input
        .plant_initial_stock
        .insert((PartId::new("BRACKET"), us.clone()), Decimal::from(5));
    what_if_input.scheduled_receipts = vec![ScheduledReceipt {
        id: "PO-BAR-50".into(),
        part_id: PartId::new("RAW-BAR"),
        plant: us.clone(),
        source: SupplySource::PurchaseOrder,
        due_date: d(2026, 6, 8),
        qty: Decimal::from(10),
    }];
    what_if_input.independent_demands = vec![IndependentDemand {
        id: "SO-BRK-1".into(),
        part_id: PartId::new("BRACKET"),
        plant: us.clone(),
        source: DemandSource::SalesOrder,
        due_date: d(2026, 6, 15),
        qty: Decimal::from(10),
    }];

    // Baseline uses 5 plant_initial_stock -> only 5 BRACKET + 0 RAW-BAR (covered by PO-BAR-50).
    // Scenario cancels PO-BAR-50 + shifts SO-BRK-1 qty by +5 -> forces 10 RAW-BAR buy!
    let res = run_what_if_diff(
        &what_if_input,
        &[
            WhatIfDelta::CancelPo {
                receipt_id: "PO-BAR-50".into(),
            },
            WhatIfDelta::DemandShift {
                demand_id: "SO-BRK-1".into(),
                new_due_date: Some(d(2026, 6, 12)),
                qty_delta: Some(Decimal::from(5)),
            },
        ],
    )
    .unwrap();
    assert_eq!(
        res.baseline_mrp
            .planned_orders
            .iter()
            .filter(|o| o.part_id == PartId::new("BRACKET"))
            .map(|o| o.qty)
            .sum::<Decimal>(),
        Decimal::from(5),
        "baseline must respect plant_initial_stock = 5"
    );
    assert_eq!(
        res.scenario_mrp
            .planned_orders
            .iter()
            .filter(|o| o.part_id == PartId::new("RAW-BAR"))
            .map(|o| o.qty)
            .sum::<Decimal>(),
        Decimal::from(10)
    );
    assert!(res.diff.delta_spend > Decimal::ZERO);

    // Also exercise ReschedulePo + RescheduleWo + CapacityOutage via `run_what_if_diff_with_aps`!
    let res_aps = run_what_if_diff_with_aps(
        "reschedule-and-outage",
        &what_if_input,
        Some(&aps),
        &[
            WhatIfDelta::ReschedulePo {
                receipt_id: "PO-BAR-50".into(),
                new_due_date: d(2026, 6, 22),
            },
            WhatIfDelta::RescheduleWo {
                work_order_id: "WO-NONE".into(),
                new_due_date: d(2026, 6, 18),
                new_start_date: None,
            },
            WhatIfDelta::CapacityOutage {
                work_center_id: WorkCenterId::new("WC-MILL-2"),
                start_date: d(2026, 6, 1),
                end_date: d(2026, 6, 2),
                reduced_capacity_minutes: 0,
            },
        ],
    )
    .unwrap();
    assert!(res_aps.baseline_aps.is_some());
    assert!(res_aps.scenario_aps.is_some());
}
