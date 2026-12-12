use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, Currency, InMemoryEventStore, PartId, PlantId, Qty,
    Revision, StorageLocation, WbsId,
};
use bomcad_mrp::{
    apply_lot_sizing, run_mrp, schedule_finite_capacity, ApsConfig, BomChangeDelta, BomEdge,
    CapacityExceptionKind, CompactBom, DemandSource, FastMrpEngine, IndependentDemand,
    LotSizingRule, MakeOrBuy, Md04ElementKind, MrpExceptionKind, MrpInput, MrpPart,
    PlannedOrderKind, ScheduledReceipt, SupplySource, WhatIfScenario,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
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
                },
                unit_cost: Decimal::from(6),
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
            },
            MrpPart {
                part_id: PartId::new("SKU-DEFER"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(10),
            },
            MrpPart {
                part_id: PartId::new("SKU-CANCEL"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(10),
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
            },
            MrpPart {
                part_id: PartId::new("HOUSING"),
                plant: PlantId::new("US-01"),
                lead_days: 3,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(200),
            },
            MrpPart {
                part_id: PartId::new("AL-BILLET"),
                plant: PlantId::new("US-01"),
                lead_days: 4,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(50),
            },
            MrpPart {
                part_id: PartId::new("TITANIUM-BILLET"),
                plant: PlantId::new("US-01"),
                lead_days: 6,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(180),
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
