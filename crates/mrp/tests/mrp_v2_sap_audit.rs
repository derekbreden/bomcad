use std::collections::BTreeMap;

use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, EventEnvelope, EventStore, InMemoryEventStore, PartId, PlantId,
    Revision, WbsId,
};
use bomcad_mrp::{
    apply_lot_sizing_lots, build_md07_cockpit, filter_mrp_output_by_plant,
    hydrate_mrp_input_from_store, hydrate_scenario_from_store, run_closed_loop_mrp_aps,
    run_fast_multiplant_mrp, run_fast_multiplant_mrp_v2, run_mrp, run_mrp_v2,
    schedule_finite_capacity, ApsConfig, BomEdge, DemandSource, DependentReservation,
    IndependentDemand, LotSizingRule, MakeOrBuy, MakeOrBuyV2, Md07ActionPriority, MrpExceptionKind,
    MrpInput, MrpPart, MrpPartV2, MrpType, MrpV2Input, PlannedOrder, PlannedOrderKind,
    PlanningSegment, PlanningStrategy, PlantPartKey, PmBreakdownOutage, ScheduledReceipt,
    SupplySource, WhatIfScenario,
};
use bomcad_ops::{Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde_json::json;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

// ============================================================================
// 1. Multi-Plant Zero Stock Teleportation (DE-01 / US-01 / MX-01)
// ============================================================================

#[test]
fn multiplant_zero_stock_teleportation_across_de_us_mx() {
    let cal = BusinessCalendar::standard_mon_fri("GLOBAL");
    let planning_date = d(2027, 1, 4); // Monday
    let due = d(2027, 1, 25);

    let mut input = MrpV2Input::new(planning_date, cal)
        .with_part(
            MrpPartV2::new("VT-BRUSH-V4", "DE-01", MakeOrBuyV2::Buy, 5, dec("23.50"))
                .with_mrp_controller("M01"),
        )
        .with_part(
            MrpPartV2::new("VT-BRUSH-V4", "US-01", MakeOrBuyV2::Buy, 5, dec("23.50"))
                .with_mrp_controller("M02"),
        )
        .with_part(
            MrpPartV2::new("VT-BRUSH-V4", "MX-01", MakeOrBuyV2::Buy, 5, dec("23.50"))
                .with_mrp_controller("M03"),
        )
        .with_part(
            MrpPartV2::new("VT-CABLE-400V", "US-01", MakeOrBuyV2::Buy, 7, dec("19.50"))
                .with_mrp_controller("M02"),
        )
        .with_part(
            MrpPartV2::new("VT-CABLE-400V", "MX-01", MakeOrBuyV2::Buy, 7, dec("19.50"))
                .with_mrp_controller("M03"),
        )
        // DE-01 has 88 brushes; US-01 has 0 brushes; MX-01 has 10 brushes.
        .with_plant_stock("VT-BRUSH-V4", "DE-01", dec("88"))
        .with_plant_stock("VT-BRUSH-V4", "US-01", dec("0"))
        .with_plant_stock("VT-BRUSH-V4", "MX-01", dec("10"))
        // US-01 has 560m cable; MX-01 has 20m cable.
        .with_plant_stock("VT-CABLE-400V", "US-01", dec("560"))
        .with_plant_stock("VT-CABLE-400V", "MX-01", dec("20"));

    input.independent_demands = vec![
        // DE-01 needs 100 brushes -> has 88 -> MUST order ONLY 12 (not touching MX's 10!).
        IndependentDemand {
            id: "SO-DE-BRUSH".into(),
            part_id: PartId::new("VT-BRUSH-V4"),
            plant: PlantId::new("DE-01"),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty: dec("100"),
        },
        // US-01 needs 50 brushes -> has 0 -> MUST order ALL 50 (ZERO teleportation from DE-01's 88!).
        IndependentDemand {
            id: "SO-US-BRUSH".into(),
            part_id: PartId::new("VT-BRUSH-V4"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty: dec("50"),
        },
        // US-01 needs 500m cable -> has 560m -> MUST order 0!
        IndependentDemand {
            id: "SO-US-CABLE".into(),
            part_id: PartId::new("VT-CABLE-400V"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty: dec("500"),
        },
        // MX-01 needs 100m cable -> has 20m -> MUST order 80m (ZERO teleportation from US-01's 560m!).
        IndependentDemand {
            id: "SO-MX-CABLE".into(),
            part_id: PartId::new("VT-CABLE-400V"),
            plant: PlantId::new("MX-01"),
            source: DemandSource::SalesOrder,
            due_date: due,
            qty: dec("100"),
        },
    ];

    let out = run_mrp_v2(&input).unwrap();

    // Verify exact per-plant opening stock in md04_by_key (no plant overwrites another!).
    let de_brush_md04 = out
        .md04_for_plant_part(&PartId::new("VT-BRUSH-V4"), &PlantId::new("DE-01"))
        .unwrap();
    assert_eq!(de_brush_md04.rows[0].available_qty, dec("88"));

    let us_brush_md04 = out
        .md04_for_plant_part(&PartId::new("VT-BRUSH-V4"), &PlantId::new("US-01"))
        .unwrap();
    assert_eq!(us_brush_md04.rows[0].available_qty, dec("0"));

    let us_cable_md04 = out
        .md04_for_plant_part(&PartId::new("VT-CABLE-400V"), &PlantId::new("US-01"))
        .unwrap();
    assert_eq!(us_cable_md04.rows[0].available_qty, dec("560"));

    let mx_cable_md04 = out
        .md04_for_plant_part(&PartId::new("VT-CABLE-400V"), &PlantId::new("MX-01"))
        .unwrap();
    assert_eq!(mx_cable_md04.rows[0].available_qty, dec("20"));

    // Verify exact per-plant planned orders!
    let qty_for = |part: &str, plant: &str| -> Decimal {
        out.planned_orders
            .iter()
            .filter(|o| o.part_id.0 == part && o.plant.0 == plant)
            .map(|o| o.qty)
            .sum()
    };
    assert_eq!(qty_for("VT-BRUSH-V4", "DE-01"), dec("12"));
    assert_eq!(qty_for("VT-BRUSH-V4", "US-01"), dec("50"));
    assert_eq!(qty_for("VT-BRUSH-V4", "MX-01"), dec("0"));
    assert_eq!(qty_for("VT-CABLE-400V", "US-01"), dec("0"));
    assert_eq!(qty_for("VT-CABLE-400V", "MX-01"), dec("80"));

    // Verify JSON round-trip with composite-key maps!
    let json_str = serde_json::to_string(&out).expect("MrpOutput must serialize cleanly to JSON");
    let roundtrip: bomcad_mrp::MrpOutput = serde_json::from_str(&json_str).unwrap();
    assert_eq!(roundtrip.md04_by_key.len(), out.md04_by_key.len());
}

// ============================================================================
// 2. SOBSL=40 Cross-Plant STO Propagation + Combined BOM/STO LLC DAG
// ============================================================================

#[test]
fn sobsl_40_sto_transfer_propagates_demand_offset_by_transit_days_and_explodes_source_bom() {
    let cal = BusinessCalendar::standard_mon_fri("GLOBAL");
    let planning_date = d(2027, 1, 4); // Mon
    let so_due = d(2027, 2, 12); // Fri

    let mut input = MrpV2Input::new(planning_date, cal.clone())
        // US-01 builds final reel (lead 3d)
        .with_part(MrpPartV2::new(
            "VT-MCR-600",
            "US-01",
            MakeOrBuyV2::Make,
            3,
            dec("3800"),
        ))
        // US-01 transfers slip-ring from DE-01 (SOBSL=40, transit 5 working days + 1d GR processing = 6d!)
        .with_part(
            MrpPartV2::new(
                "VT-SLIPRING-8P",
                "US-01",
                MakeOrBuyV2::Transfer {
                    source_plant: PlantId::new("DE-01"),
                    transit_days: 5,
                },
                5,
                dec("520"),
            )
            .with_gr_processing_days(1),
        )
        // DE-01 manufactures slip-ring (lead 4d)
        .with_part(MrpPartV2::new(
            "VT-SLIPRING-8P",
            "DE-01",
            MakeOrBuyV2::Make,
            4,
            dec("520"),
        ))
        // DE-01 buys brushes (lead 5d)
        .with_part(MrpPartV2::new(
            "VT-BRUSH-V4",
            "DE-01",
            MakeOrBuyV2::Buy,
            5,
            dec("23.50"),
        ))
        // US-01 has 2 slip-rings on hand; DE-01 has 3 slip-rings and 10 brushes on hand.
        .with_plant_stock("VT-SLIPRING-8P", "US-01", dec("2"))
        .with_plant_stock("VT-SLIPRING-8P", "DE-01", dec("3"))
        .with_plant_stock("VT-BRUSH-V4", "DE-01", dec("10"));

    input.bom_edges = vec![
        BomEdge::new("VT-MCR-600", "VT-SLIPRING-8P", dec("1")),
        BomEdge::new("VT-SLIPRING-8P", "VT-BRUSH-V4", dec("8")),
    ];
    input.independent_demands = vec![IndependentDemand {
        id: "SO-US-9001".into(),
        part_id: PartId::new("VT-MCR-600"),
        plant: PlantId::new("US-01"),
        source: DemandSource::SalesOrder,
        due_date: so_due,
        qty: dec("10"),
    }];

    let out = run_mrp_v2(&input).unwrap();

    // Verify combined BOM + STO Low-Level Codes!
    assert_eq!(out.llc_by_key[&(PartId::new("VT-MCR-600"), PlantId::new("US-01"))], 0);
    assert_eq!(
        out.llc_by_key[&(PartId::new("VT-SLIPRING-8P"), PlantId::new("US-01"))],
        1
    );
    assert_eq!(
        out.llc_by_key[&(PartId::new("VT-SLIPRING-8P"), PlantId::new("DE-01"))],
        2
    );
    assert_eq!(
        out.llc_by_key[&(PartId::new("VT-BRUSH-V4"), PlantId::new("DE-01"))],
        3
    );

    // 1. US-01 MCR-600: qty 10, due 2027-02-12, start = sub_wd(02-12, 3) = 2027-02-09.
    let mcr_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "VT-MCR-600" && o.plant.0 == "US-01")
        .unwrap();
    assert_eq!(mcr_plo.qty, dec("10"));
    assert_eq!(mcr_plo.start_date, cal.sub_working_days(so_due, 3));

    // 2. US-01 SLIPRING (Transfer from DE-01): demand 10 - US stock 2 = 8!
    //    due = mcr_plo.start_date, start = sub_wd(due, 5 transit + 1 GR = 6d)!
    let sto_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "VT-SLIPRING-8P" && o.plant.0 == "US-01")
        .unwrap();
    assert_eq!(sto_plo.qty, dec("8"));
    assert_eq!(
        sto_plo.kind,
        PlannedOrderKind::Transfer {
            source_plant: PlantId::new("DE-01")
        }
    );
    assert_eq!(sto_plo.due_date, mcr_plo.start_date);
    assert_eq!(sto_plo.start_date, cal.sub_working_days(mcr_plo.start_date, 6));

    // 3. DE-01 SLIPRING (Make): STO demand 8 due sto_plo.start_date - DE stock 3 = 5!
    let de_slip_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "VT-SLIPRING-8P" && o.plant.0 == "DE-01")
        .unwrap();
    assert_eq!(de_slip_plo.qty, dec("5"));
    assert_eq!(de_slip_plo.kind, PlannedOrderKind::Make);
    assert_eq!(de_slip_plo.due_date, sto_plo.start_date);
    assert_eq!(
        de_slip_plo.start_date,
        cal.sub_working_days(sto_plo.start_date, 4)
    );

    // 4. DE-01 BRUSH (Buy): 5 * 8 = 40 - DE stock 10 = 30!
    let de_brush_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "VT-BRUSH-V4" && o.plant.0 == "DE-01")
        .unwrap();
    assert_eq!(de_brush_plo.qty, dec("30"));
    assert_eq!(de_brush_plo.due_date, de_slip_plo.start_date);

    // 5. Full 4-level root pegging chain from DE-01 BRUSH -> DE-01 SLIPRING -> US-01 STO -> US-01 MCR -> SO-US-9001!
    let chains = out.trace_to_roots(&de_brush_plo.id);
    assert!(
        chains
            .iter()
            .any(|c| c.root_demand_id == "SO-US-9001" && c.order_chain.len() == 4),
        "expected 4-level cross-plant pegging chain, got {chains:?}"
    );

    // 6. Filtering view for DE-01 preserves DE-01's STO-driven Make & Buy orders (never drops cross-plant edges!).
    let de_view = filter_mrp_output_by_plant(&out, &PlantId::new("DE-01"));
    assert_eq!(de_view.planned_orders.len(), 2);
    assert!(de_view
        .planned_orders
        .iter()
        .all(|o| o.plant == PlantId::new("DE-01")));

    // 7. Verify cross-plant STO transfer cycle (`US-01 -> DE-01 -> US-01`) is rejected!
    let cyc_input = MrpV2Input::new(planning_date, cal)
        .with_part(MrpPartV2::new(
            "CYC-PART",
            "US-01",
            MakeOrBuyV2::Transfer {
                source_plant: PlantId::new("DE-01"),
                transit_days: 2,
            },
            2,
            dec("10"),
        ))
        .with_part(MrpPartV2::new(
            "CYC-PART",
            "DE-01",
            MakeOrBuyV2::Transfer {
                source_plant: PlantId::new("US-01"),
                transit_days: 2,
            },
            2,
            dec("10"),
        ));
    let cyc_err = run_mrp_v2(&cyc_input).unwrap_err();
    assert!(cyc_err.to_string().contains("cycle detected"), "err={cyc_err}");
}

// ============================================================================
// 3. SAP Strategy 40 (PlanningWithFinalAssembly40) — Forecast 100 + SO 40 = 100
// ============================================================================

#[test]
fn strategy_40_consumes_forecast_against_sales_orders_preventing_double_counting() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2027, 1, 4);

    let mut input = MrpV2Input::new(planning_date, cal).with_part(
        MrpPartV2::new("PUMP-S40", "US-01", MakeOrBuyV2::Make, 2, dec("500")).with_planning_strategy(
            PlanningStrategy::PlanningWithFinalAssembly40 {
                backward_days: 10,
                forward_days: 5,
            },
        ),
    );
    input.independent_demands = vec![
        IndependentDemand {
            id: "PIR-JAN".into(),
            part_id: PartId::new("PUMP-S40"),
            plant: PlantId::new("US-01"),
            source: DemandSource::Forecast,
            due_date: d(2027, 1, 18),
            qty: dec("100"),
        },
        IndependentDemand {
            id: "SO-CUST-40".into(),
            part_id: PartId::new("PUMP-S40"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20), // 2 working days after PIR -> backward consumes 40!
            qty: dec("40"),
        },
    ];

    let out = run_mrp_v2(&input).unwrap();
    let total_planned: Decimal = out.planned_orders.iter().map(|o| o.qty).sum();
    assert_eq!(
        total_planned,
        dec("100"),
        "Strategy 40 must plan 100 (60 unconsumed PIR + 40 SO), NOT 140!"
    );
    assert_eq!(out.forecast_consumptions.len(), 1);
    assert_eq!(out.forecast_consumptions[0].consumed_qty, dec("40"));
    assert_eq!(out.forecast_consumptions[0].sales_order_id, "SO-CUST-40");
    assert_eq!(out.forecast_consumptions[0].forecast_id, "PIR-JAN");

    // Case 2: SO (120) exceeds Forecast (100) -> consumes all 100 -> plans 120!
    input.independent_demands[1].qty = dec("120");
    let out2 = run_mrp_v2(&input).unwrap();
    let total_planned2: Decimal = out2.planned_orders.iter().map(|o| o.qty).sum();
    assert_eq!(total_planned2, dec("120"));

    // Case 3: SO far outside backward/forward window does NOT consume PIR!
    input.independent_demands[1].qty = dec("40");
    input.independent_demands[1].due_date = d(2027, 3, 15);
    let out3 = run_mrp_v2(&input).unwrap();
    let total_planned3: Decimal = out3.planned_orders.iter().map(|o| o.qty).sum();
    assert_eq!(total_planned3, dec("140"));
    assert!(out3.forecast_consumptions.is_empty());
}

// ============================================================================
// 4. SAP Strategy 20 (MTO) & Project WBS Segment Isolation
// ============================================================================

#[test]
fn strategy_20_mto_and_project_wbs_segments_never_consume_plant_unrestricted_stock() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2027, 1, 4);

    let mut input = MrpV2Input::new(planning_date, cal)
        .with_part(
            MrpPartV2::new("CUSTOM-DRIVE", "US-01", MakeOrBuyV2::Make, 3, dec("1000"))
                .with_planning_strategy(PlanningStrategy::Mto20),
        )
        // Plant has 500 unrestricted units, plus 2 units dedicated to WBS-ETO-9 Q-stock!
        .with_plant_stock("CUSTOM-DRIVE", "US-01", dec("500"))
        .with_segment_stock(
            PlantPartKey::project_wbs("CUSTOM-DRIVE", "US-01", "WBS-ETO-9"),
            dec("2"),
        );

    input.independent_demands = vec![
        IndependentDemand {
            id: "SO-MTO-1".into(),
            part_id: PartId::new("CUSTOM-DRIVE"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20),
            qty: dec("5"),
        },
        IndependentDemand {
            id: "ETO-WBS-1".into(),
            part_id: PartId::new("CUSTOM-DRIVE"),
            plant: PlantId::new("US-01"),
            source: DemandSource::Wbs(WbsId::new("WBS-ETO-9")),
            due_date: d(2027, 1, 22),
            qty: dec("7"),
        },
    ];

    let out = run_mrp_v2(&input).unwrap();

    // SO-MTO-1 has 0 MTO stock -> MUST plan full 5 (never stealing from the 500 unrestricted)!
    let mto_orders: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| {
            out.order_segments.get(&o.id)
                == Some(&PlanningSegment::SalesOrderMto("SO-MTO-1".into()))
        })
        .collect();
    assert_eq!(mto_orders.len(), 1);
    assert_eq!(mto_orders[0].qty, dec("5"));

    // WBS-ETO-9 has 2 Q-stock -> MUST plan 7 - 2 = 5 (never stealing from the 500 unrestricted)!
    let wbs_orders: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| {
            out.order_segments.get(&o.id)
                == Some(&PlanningSegment::ProjectWbs("WBS-ETO-9".into()))
        })
        .collect();
    assert_eq!(wbs_orders.len(), 1);
    assert_eq!(wbs_orders[0].qty, dec("5"));
}

// ============================================================================
// 5. Discrete FX (`FixedOrderQty`) & BSTMI / BSTMA Lot Splitting
// ============================================================================

#[test]
fn fx_fixed_order_qty_and_bstma_emit_discrete_planned_orders() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2027, 1, 4);

    // Direct helper check: net_req=25 with FX(10) -> [10, 10, 10]
    let fx_lots = apply_lot_sizing_lots(
        LotSizingRule::FixedOrderQty(dec("10")),
        dec("25"),
        d(2027, 1, 15),
        &[],
        &cal,
        None,
        None,
    )
    .unwrap();
    assert_eq!(fx_lots, vec![dec("10"), dec("10"), dec("10")]);

    // BSTMI=30, BSTMA=100 on LotForLot net_req=210 -> [100, 100, 30]
    let minmax_lots = apply_lot_sizing_lots(
        LotSizingRule::LotForLot,
        dec("210"),
        d(2027, 1, 15),
        &[],
        &cal,
        Some(dec("30")),
        Some(dec("100")),
    )
    .unwrap();
    assert_eq!(minmax_lots, vec![dec("100"), dec("100"), dec("30")]);

    // End-to-end MRP check: FX(10) emits 3 discrete PLOs of 10 (NOT 1 lumped PLO of 30)!
    let mut input = MrpV2Input::new(planning_date, cal)
        .with_part(
            MrpPartV2::new("FX-GEAR", "DE-01", MakeOrBuyV2::Make, 2, dec("100"))
                .with_lot_sizing(LotSizingRule::FixedOrderQty(dec("10"))),
        )
        .with_part(
            MrpPartV2::new("MAX-SHAFT", "DE-01", MakeOrBuyV2::Buy, 3, dec("25"))
                .with_min_lot_size(dec("20"))
                .with_max_lot_size(dec("50")),
        );
    input.independent_demands = vec![
        IndependentDemand {
            id: "SO-FX".into(),
            part_id: PartId::new("FX-GEAR"),
            plant: PlantId::new("DE-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20),
            qty: dec("25"),
        },
        IndependentDemand {
            id: "SO-MAX".into(),
            part_id: PartId::new("MAX-SHAFT"),
            plant: PlantId::new("DE-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20),
            qty: dec("115"),
        },
    ];

    let out = run_mrp_v2(&input).unwrap();
    let fx_plos: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.0 == "FX-GEAR")
        .collect();
    assert_eq!(fx_plos.len(), 3, "FX(10) for 25 must emit 3 discrete orders");
    assert!(fx_plos.iter().all(|o| o.qty == dec("10")));
    assert_eq!(fx_plos[0].id, "PLO-DE-01-FX-GEAR-2027-01-20-01");
    assert_eq!(fx_plos[1].id, "PLO-DE-01-FX-GEAR-2027-01-20-02");
    assert_eq!(fx_plos[2].id, "PLO-DE-01-FX-GEAR-2027-01-20-03");

    let max_plos: Vec<Decimal> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.0 == "MAX-SHAFT")
        .map(|o| o.qty)
        .collect();
    assert_eq!(max_plos, vec![dec("50"), dec("50"), dec("20")]);
}

// ============================================================================
// 6. Firmed Planned Orders, FXHOR Fence, and Stable Deterministic IDs
// ============================================================================

#[test]
fn firmed_planned_orders_fxhor_time_fence_and_stable_ids() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2027, 1, 4); // Mon
    // FXHOR = 5 working days -> fence_end = Mon 2027-01-11 -> first_post_fence = Tue 2027-01-12!
    let first_post_fence = cal.add_working_days(cal.add_working_days(planning_date, 5), 1);

    let firmed = PlannedOrder {
        id: "PLO-FIRMED-KEEP-01".into(),
        part_id: PartId::new("FENCED-PART"),
        plant: PlantId::new("US-01"),
        kind: PlannedOrderKind::Make,
        llc: 0,
        start_date: d(2027, 1, 5),
        due_date: d(2027, 1, 7),
        qty: dec("10"),
        estimated_cost: dec("1000"),
    };

    let mut input = MrpV2Input::new(planning_date, cal)
        .with_part(
            MrpPartV2::new("FENCED-PART", "US-01", MakeOrBuyV2::Make, 2, dec("100"))
                .with_planning_time_fence_days(5),
        )
        .with_part(MrpPartV2::new(
            "UNRELATED-PART",
            "US-01",
            MakeOrBuyV2::Buy,
            2,
            dec("10"),
        ))
        .with_firmed_planned_orders(vec![firmed.clone()]);

    input.independent_demands = vec![
        // Covered by the firmed order inside FXHOR (10) + extra 4 uncovered inside FXHOR -> pushed out!
        IndependentDemand {
            id: "SO-IN-FENCE".into(),
            part_id: PartId::new("FENCED-PART"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 8),
            qty: dec("14"),
        },
        IndependentDemand {
            id: "SO-UNREL".into(),
            part_id: PartId::new("UNRELATED-PART"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20),
            qty: dec("5"),
        },
    ];

    let out1 = run_mrp_v2(&input).unwrap();
    // Firmed order preserved untouched!
    assert!(out1.firmed_order_ids.contains("PLO-FIRMED-KEEP-01"));
    assert!(out1.planned_orders.iter().any(|o| o == &firmed));
    // New proposal for remaining 4 pushed past FXHOR to `first_post_fence`!
    let pushed = out1
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "FENCED-PART" && o.id != "PLO-FIRMED-KEEP-01")
        .expect("expected pushed-out FXHOR order");
    assert_eq!(pushed.qty, dec("4"));
    assert_eq!(pushed.due_date, first_post_fence);
    assert!(out1
        .exceptions
        .iter()
        .any(|e| e.reference_id == pushed.id && e.sap_exception_group == 1));

    // Receiving an unrelated PO on UNRELATED-PART must NEVER shift FENCED-PART's PLO IDs!
    let mut input2 = input.clone();
    input2.scheduled_receipts.push(ScheduledReceipt {
        id: "PO-UNREL-RCV".into(),
        part_id: PartId::new("UNRELATED-PART"),
        plant: PlantId::new("US-01"),
        source: SupplySource::PurchaseOrder,
        due_date: d(2027, 1, 15),
        qty: dec("5"),
    });
    let out2 = run_mrp_v2(&input2).unwrap();
    let pushed2 = out2
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "FENCED-PART" && o.id != "PLO-FIRMED-KEEP-01")
        .unwrap();
    assert_eq!(
        pushed.id, pushed2.id,
        "deterministic stable PLO ID must NOT shift when an unrelated PO is received!"
    );
}

// ============================================================================
// 7. SOBSL=50 Phantom Blow-Through & SOBSL=30 Subcontracting Explosion
// ============================================================================

#[test]
fn sobsl_50_phantom_blowthrough_and_sobsl_30_subcontract_vendor_explosion() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2027, 1, 4);

    let mut input = MrpV2Input::new(planning_date, cal.clone())
        .with_part(MrpPartV2::new(
            "FINAL-REEL",
            "US-01",
            MakeOrBuyV2::Make,
            2,
            dec("1000"),
        ))
        // SOBSL=50 Phantom assembly: emits 0 planned orders, blows straight through on same date!
        .with_part(
            MrpPartV2::new("PHANTOM-FASTENER-KIT", "US-01", MakeOrBuyV2::Make, 5, dec("0"))
                .with_phantom(true),
        )
        .with_part(MrpPartV2::new(
            "BOLT-M8",
            "US-01",
            MakeOrBuyV2::Buy,
            3,
            dec("1"),
        ))
        // SOBSL=30 Subcontracted coated drum (Buy + subcontract_vendor -> explodes raw drum!)
        .with_part(
            MrpPartV2::new("DRUM-COATED", "US-01", MakeOrBuyV2::Buy, 4, dec("120"))
                .with_subcontract_vendor("VEND-POWDERCOAT-01"),
        )
        .with_part(MrpPartV2::new(
            "DRUM-RAW",
            "US-01",
            MakeOrBuyV2::Buy,
            5,
            dec("80"),
        ));

    input.bom_edges = vec![
        BomEdge::new("FINAL-REEL", "PHANTOM-FASTENER-KIT", dec("1")),
        BomEdge::new("PHANTOM-FASTENER-KIT", "BOLT-M8", dec("6")),
        BomEdge::new("FINAL-REEL", "DRUM-COATED", dec("1")),
        BomEdge::new("DRUM-COATED", "DRUM-RAW", dec("1")),
    ];
    input.independent_demands = vec![IndependentDemand {
        id: "SO-REEL-10".into(),
        part_id: PartId::new("FINAL-REEL"),
        plant: PlantId::new("US-01"),
        source: DemandSource::SalesOrder,
        due_date: d(2027, 2, 10),
        qty: dec("10"),
    }];

    let out = run_mrp_v2(&input).unwrap();

    // Phantom MUST have ZERO planned orders!
    assert!(!out
        .planned_orders
        .iter()
        .any(|o| o.part_id.0 == "PHANTOM-FASTENER-KIT"));

    // BOLT-M8 receives 10 * 6 = 60 on FINAL-REEL's exact start_date (zero phantom lead offset)!
    let reel_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "FINAL-REEL")
        .unwrap();
    let bolt_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "BOLT-M8")
        .unwrap();
    assert_eq!(bolt_plo.qty, dec("60"));
    assert_eq!(bolt_plo.due_date, reel_plo.start_date);
    assert!(out
        .trace_to_roots(&bolt_plo.id)
        .iter()
        .any(|c| c.root_demand_id == "SO-REEL-10"));

    // Subcontracted DRUM-COATED is a Buy PLO with SubcontractPlannedOrder record AND explodes DRUM-RAW!
    let coated_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "DRUM-COATED")
        .unwrap();
    assert_eq!(coated_plo.kind, PlannedOrderKind::Buy);
    assert_eq!(out.subcontract_orders.len(), 1);
    assert_eq!(out.subcontract_orders[0].vendor_id, "VEND-POWDERCOAT-01");
    assert_eq!(
        out.subcontract_orders[0].component_requirements,
        vec![(PartId::new("DRUM-RAW"), dec("10"))]
    );

    let raw_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "DRUM-RAW")
        .unwrap();
    assert_eq!(raw_plo.qty, dec("10"));
    assert_eq!(raw_plo.due_date, coated_plo.start_date);
}

// ============================================================================
// 8. VB Reorder Point, ND No Planning, SHZET, AUSSS, DISKZ=1, & RESB
// ============================================================================

#[test]
fn sap_mrp_types_vb_nd_safety_time_assembly_scrap_discontinuation_and_resb() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2027, 1, 4);

    let mut input = MrpV2Input::new(planning_date, cal.clone())
        // ND: No MRP planning (0 PLOs even with demand)
        .with_part(
            MrpPartV2::new("SKU-ND", "US-01", MakeOrBuyV2::Buy, 2, dec("5"))
                .with_mrp_type(MrpType::NdNoPlanning),
        )
        // VB: Reorder point 50, on hand 30 -> orders 20 forward from planning_date!
        .with_part(
            MrpPartV2::new("SKU-VB", "US-01", MakeOrBuyV2::Buy, 4, dec("10"))
                .with_mrp_type(MrpType::VbReorderPoint {
                    reorder_point: dec("50"),
                }),
        )
        // AUSSS 10% assembly scrap + SHZET 2d safety time
        .with_part(
            MrpPartV2::new("SKU-SCRAP-ST", "US-01", MakeOrBuyV2::Make, 3, dec("50"))
                .with_assembly_scrap_pct(dec("0.10"))
                .with_safety_time_days(2),
        )
        // Discontinued SKU redirecting to FOLLOWUP-V2 on/after 2027-01-15
        .with_part(
            MrpPartV2::new("SKU-OLD-V1", "US-01", MakeOrBuyV2::Buy, 2, dec("20"))
                .with_discontinuation(d(2027, 1, 15), "SKU-NEW-V2"),
        )
        .with_part(MrpPartV2::new(
            "SKU-NEW-V2",
            "US-01",
            MakeOrBuyV2::Buy,
            2,
            dec("22"),
        ))
        // Component with open WO RESB reservation
        .with_part(MrpPartV2::new(
            "SKU-RESB-COMP",
            "US-01",
            MakeOrBuyV2::Buy,
            3,
            dec("15"),
        ))
        .with_plant_stock("SKU-VB", "US-01", dec("30"))
        .with_plant_stock("SKU-OLD-V1", "US-01", dec("4"))
        .with_plant_stock("SKU-RESB-COMP", "US-01", dec("10"))
        .with_wo_reservations(vec![DependentReservation {
            source: bomcad_mrp::ReservationSource::WorkOrder {
                reservation_id: "RESB-001".into(),
                work_order_id: "WO-OPEN-77".into(),
            },
            part_id: PartId::new("SKU-RESB-COMP"),
            plant: PlantId::new("US-01"),
            segment: PlanningSegment::PlantUnrestricted,
            required_date: d(2027, 1, 18),
            open_qty: dec("16"),
        }]);

    input.independent_demands = vec![
        IndependentDemand {
            id: "SO-ND".into(),
            part_id: PartId::new("SKU-ND"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20),
            qty: dec("100"),
        },
        IndependentDemand {
            id: "SO-SCRAP".into(),
            part_id: PartId::new("SKU-SCRAP-ST"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 22),
            qty: dec("100"),
        },
        // Discontinued SKU: demand 10 after 1/15 -> consumes 4 residual stock, redirects 6 to SKU-NEW-V2!
        IndependentDemand {
            id: "SO-DISC".into(),
            part_id: PartId::new("SKU-OLD-V1"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20),
            qty: dec("10"),
        },
    ];

    let out = run_mrp_v2(&input).unwrap();

    // ND emits 0 planned orders!
    assert!(!out.planned_orders.iter().any(|o| o.part_id.0 == "SKU-ND"));

    // VB emits 20 due planning_date + 4 working days!
    let vb_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "SKU-VB")
        .unwrap();
    assert_eq!(vb_plo.qty, dec("20"));
    assert_eq!(vb_plo.due_date, cal.add_working_days(planning_date, 4));

    // AUSSS 10% scrap -> gross qty 110; SHZET 2d safety time -> due 2 working days BEFORE 1/22!
    let scrap_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "SKU-SCRAP-ST")
        .unwrap();
    assert_eq!(scrap_plo.qty, dec("110"));
    assert_eq!(scrap_plo.due_date, cal.sub_working_days(d(2027, 1, 22), 2));

    // Discontinuation: 0 new PLOs on SKU-OLD-V1; 6 redirected to SKU-NEW-V2!
    assert!(!out
        .planned_orders
        .iter()
        .any(|o| o.part_id.0 == "SKU-OLD-V1"));
    let new_v2_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "SKU-NEW-V2")
        .unwrap();
    assert_eq!(new_v2_plo.qty, dec("6"));
    assert_eq!(out.discontinuation_transfers.len(), 1);
    assert_eq!(out.discontinuation_transfers[0].transferred_qty, dec("6"));

    // RESB reservation: 10 on hand - 16 reserved by WO-OPEN-77 = orders 6!
    let resb_plo = out
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "SKU-RESB-COMP")
        .unwrap();
    assert_eq!(resb_plo.qty, dec("6"));
}

// ============================================================================
// 9. Iterative OMDU Rescheduling — Zero Double-Ordering & No 12-Month Cascade
// ============================================================================

#[test]
fn iterative_omdu_rescheduling_suppresses_duplicate_plo_and_respects_horizon() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2027, 1, 4);

    let mut input = MrpV2Input::new(planning_date, cal.clone())
        .with_rescheduling_horizon_days(30)
        .with_part(MrpPartV2::new(
            "EXP-PART",
            "US-01",
            MakeOrBuyV2::Buy,
            5,
            dec("100"),
        ))
        .with_part(MrpPartV2::new(
            "FAR-PO-PART",
            "US-01",
            MakeOrBuyV2::Buy,
            5,
            dec("100"),
        ));

    input.scheduled_receipts = vec![
        // Arrives 5 working days late (inside 30d horizon) -> MUST expedite & emit 0 duplicate PLOs!
        ScheduledReceipt {
            id: "PO-NEAR-10".into(),
            part_id: PartId::new("EXP-PART"),
            plant: PlantId::new("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: cal.add_working_days(d(2027, 1, 15), 5),
            qty: dec("10"),
        },
        // Arrives ~12 months later (outside 30d horizon!) -> MUST NOT falsely expedite!
        ScheduledReceipt {
            id: "PO-12MO-OUT".into(),
            part_id: PartId::new("FAR-PO-PART"),
            plant: PlantId::new("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: d(2027, 12, 15),
            qty: dec("10"),
        },
    ];
    input.independent_demands = vec![
        IndependentDemand {
            id: "SO-NEAR".into(),
            part_id: PartId::new("EXP-PART"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 15),
            qty: dec("10"),
        },
        IndependentDemand {
            id: "SO-JAN".into(),
            part_id: PartId::new("FAR-PO-PART"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 15),
            qty: dec("10"),
        },
        // Genuine demand in Dec matching PO-12MO-OUT so it stays calm and untouched!
        IndependentDemand {
            id: "SO-DEC".into(),
            part_id: PartId::new("FAR-PO-PART"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 12, 15),
            qty: dec("10"),
        },
    ];

    let out = run_mrp_v2(&input).unwrap();

    // EXP-PART: Expedite PO-NEAR-10 AND ZERO duplicate PlannedOrder!
    assert!(
        !out.planned_orders.iter().any(|o| o.part_id.0 == "EXP-PART"),
        "expediting PO-NEAR-10 must suppress creating a duplicate PlannedOrder!"
    );
    assert!(out.exceptions.iter().any(|e| {
        e.reference_id == "PO-NEAR-10"
            && e.kind == MrpExceptionKind::Expedite
            && e.recommended_date == Some(d(2027, 1, 15))
    }));

    // FAR-PO-PART: PO-12MO-OUT is NOT falsely expedited; new PLO of 10 created for Jan!
    assert!(
        !out.exceptions
            .iter()
            .any(|e| e.reference_id == "PO-12MO-OUT" && e.kind == MrpExceptionKind::Expedite),
        "PO 12 months out must NOT receive a bogus Expedite alert outside OMDU horizon!"
    );
    let far_plos: Vec<_> = out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.0 == "FAR-PO-PART")
        .collect();
    assert_eq!(far_plos.len(), 1);
    assert_eq!(far_plos[0].due_date, d(2027, 1, 15));
    assert_eq!(far_plos[0].qty, dec("10"));
}

// ============================================================================
// 10. MD07 Collective MRP Controller Cockpit (`DISPO`, RDS, Groups 01–08)
// ============================================================================

#[test]
fn md07_cockpit_filters_by_controller_and_plant_with_coverage_and_conversion_lists() {
    let cal = BusinessCalendar::standard_mon_fri("GLOBAL");
    let planning_date = d(2027, 1, 4);

    let mut input = MrpV2Input::new(planning_date, cal)
        // Critical: past-due shortage on M01 / DE-01 (Make -> CO41!)
        .with_part(
            MrpPartV2::new("CRIT-MAKE", "DE-01", MakeOrBuyV2::Make, 10, dec("500"))
                .with_mrp_controller("M01"),
        )
        // Warning: safety-stock breach but within lead time on M01 / DE-01 (Buy -> MD14!)
        .with_part(
            MrpPartV2::new("WARN-BUY", "DE-01", MakeOrBuyV2::Buy, 2, dec("50"))
                .with_safety_stock(dec("20"))
                .with_mrp_controller("M01"),
        )
        // Healthy: plenty of stock on M02 / US-01
        .with_part(
            MrpPartV2::new("HEALTHY-US", "US-01", MakeOrBuyV2::Buy, 2, dec("10"))
                .with_mrp_controller("M02"),
        )
        .with_plant_stock("CRIT-MAKE", "DE-01", dec("0"))
        .with_plant_stock("WARN-BUY", "DE-01", dec("25"))
        .with_plant_stock("HEALTHY-US", "US-01", dec("200"));

    input.independent_demands = vec![
        IndependentDemand {
            id: "SO-CRIT".into(),
            part_id: PartId::new("CRIT-MAKE"),
            plant: PlantId::new("DE-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 8), // Inside 10d lead time -> PastDue + Shortage!
            qty: dec("5"),
        },
        IndependentDemand {
            id: "SO-WARN".into(),
            part_id: PartId::new("WARN-BUY"),
            plant: PlantId::new("DE-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20), // Drops stock 25 -> 15 < 20 safety stock (on time!)
            qty: dec("10"),
        },
        IndependentDemand {
            id: "SO-OK".into(),
            part_id: PartId::new("HEALTHY-US"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 20),
            qty: dec("20"),
        },
    ];

    let out = run_mrp_v2(&input).unwrap();
    let full = build_md07_cockpit(&out, None, None);
    assert_eq!(full.rows.len(), 3);
    assert_eq!(full.critical_count, 1);
    assert_eq!(full.warning_count, 1);
    assert_eq!(full.healthy_count, 1);
    assert_eq!(full.rows[0].part_id.0, "CRIT-MAKE");
    assert_eq!(full.rows[0].action_priority, Md07ActionPriority::Critical);
    assert_eq!(full.rows[0].days_of_supply, Some(dec("0")));
    assert!(full.rows[0].group_count(7) >= 1); // Group 07 Shortage
    assert!(full.rows[0].group_count(2) >= 1); // Group 02 PastDue
    assert_eq!(full.rows[0].convertible_wo_order_ids.len(), 1); // CO41

    assert_eq!(full.rows[1].part_id.0, "WARN-BUY");
    assert_eq!(full.rows[1].action_priority, Md07ActionPriority::Warning);
    assert!(full.rows[1].group_count(8) >= 1); // Group 08 SafetyStockBreach
    assert_eq!(full.rows[1].convertible_pr_order_ids.len(), 1); // MD14

    assert_eq!(full.rows[2].part_id.0, "HEALTHY-US");
    assert_eq!(full.rows[2].action_priority, Md07ActionPriority::Healthy);
    assert!(full.rows[2].days_of_supply.unwrap() > dec("100"));

    // Filter by controller M01 & plant DE-01
    let m01 = build_md07_cockpit(&out, Some("M01"), Some("DE-01"));
    assert_eq!(m01.rows.len(), 2);
    assert_eq!(m01.total_convertible_wo_orders, 1);
    assert_eq!(m01.total_convertible_pr_orders, 1);
}

// ============================================================================
// 11. WhatIf Live EventStore Hydration (Excludes ProjectQStock + Live PO + PM)
// ============================================================================

#[test]
fn what_if_hydrates_live_stock_excluding_q_stock_open_pos_and_pm_breakdowns() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let as_of = d(2027, 1, 10);
    let store = InMemoryEventStore::new();
    let ts = Utc.with_ymd_and_hms(2027, 1, 8, 12, 0, 0).unwrap();

    // Seed live MATDOC stock events:
    //   - 20 Unrestricted MOTOR-100 at US-01
    //   - 50 ProjectQStock(WBS-99) MOTOR-100 at US-01 (MUST BE STRICTLY EXCLUDED from Unrestricted!)
    let ev_stock = EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        "clerk",
        "w1",
        "stock",
        "STK-1",
        "stock.received",
        json!({
            "posting_date": "2027-01-08",
            "layer_deltas": [
                {
                    "stock_key": {
                        "company": "US01",
                        "plant": "US-01",
                        "storage_location": "MAIN",
                        "part_id": "MOTOR-100",
                        "bucket": { "kind": "unrestricted" }
                    },
                    "qty_delta": "20"
                },
                {
                    "stock_key": {
                        "company": "US01",
                        "plant": "US-01",
                        "storage_location": "PROJ",
                        "part_id": "MOTOR-100",
                        "bucket": { "kind": "project_q_stock", "wbs_id": "WBS-99" }
                    },
                    "qty_delta": "50"
                }
            ]
        }),
    )
    .with_occurred_at(ts);

    // Seed live PO with 30 ordered, 12 already received -> 18 open scheduled receipt!
    let ev_po_draft = EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        "buyer",
        "w1",
        "po",
        "PO-LIVE-1",
        "po.drafted",
        json!({
            "id": "PO-LIVE-1",
            "plant": "US-01",
            "status": "draft",
            "lines": [{
                "line_no": 1,
                "part_id": "MOTOR-100",
                "ordered_qty": "30",
                "received_qty": "0",
                "expected_delivery": "2027-01-18"
            }]
        }),
    )
    .with_occurred_at(ts);
    let ev_po_app = EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        "mgr",
        "w1",
        "po",
        "PO-LIVE-1",
        "po.approved",
        json!({ "approved_by": "mgr" }),
    )
    .with_occurred_at(ts);
    let ev_po_rcvd = EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        "wh",
        "w1",
        "po",
        "PO-LIVE-1",
        "po.received",
        json!({
            "new_status": "partially_received",
            "receipt": {
                "gr_id": "GR-1",
                "receipt_date": "2027-01-09",
                "lines": [{ "po_line_no": 1, "quantity_received": "12" }]
            }
        }),
    )
    .with_occurred_at(ts);

    // Seed live PM breakdown outage on WC-ASM-01 (2027-01-11 ..= 2027-01-13)!
    let ev_pm_eq = EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        "maint",
        "w1",
        "pm",
        "EQ-ASM-1",
        "pm.equipment_registered",
        json!({
            "equipment": {
                "equipment_id": "EQ-ASM-1",
                "work_center_id": "WC-ASM-01",
                "work_center_capacity_share": "1"
            }
        }),
    )
    .with_occurred_at(ts);
    let ev_pm_brk = EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        "maint",
        "w1",
        "pm",
        "PM-BRK-99",
        "pm.breakdown_reported",
        json!({
            "order": {
                "order_id": "PM-BRK-99",
                "equipment_id": "EQ-ASM-1",
                "work_center_id": "WC-ASM-01",
                "plant": "US-01",
                "kind": "breakdown",
                "status": "in_progress",
                "scheduled_start": "2027-01-11",
                "scheduled_end": "2027-01-13",
                "description": "Spindle failure"
            }
        }),
    )
    .with_occurred_at(ts);

    store
        .append(&[ev_stock, ev_po_draft, ev_po_app, ev_po_rcvd, ev_pm_eq, ev_pm_brk])
        .unwrap();

    // Stale static baseline input says 999 stock (must be replaced by live 20!) and no POs!
    let base_input = MrpInput {
        planning_date: as_of,
        calendar: cal.clone(),
        parts: vec![
            MrpPart {
                part_id: PartId::new("REEL-TOP"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("1000"),
            },
            MrpPart {
                part_id: PartId::new("MOTOR-100"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("200"),
            },
        ],
        bom_edges: vec![BomEdge::new("REEL-TOP", "MOTOR-100", dec("1"))],
        initial_stock: BTreeMap::from([(PartId::new("MOTOR-100"), dec("999"))]),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-LIVE-1".into(),
            part_id: PartId::new("REEL-TOP"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 22),
            qty: dec("50"),
        }],
    };

    let wc_asm = WorkCenter::new(
        "WC-ASM-01",
        "US-01",
        "Assembly",
        WorkCenterKind::Assembly,
        480,
        dec("50"),
        dec("20"),
        cal,
    );
    let rtg = Routing {
        id: RoutingId::new("RTG-REEL"),
        part_id: PartId::new("REEL-TOP"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-ASM-01"),
            description: "Assemble".into(),
            setup_minutes: dec("0"),
            run_minutes_per_unit: dec("10"),
            queue_minutes: dec("0"),
            linked_plate_or_guide: None,
            min_send_ahead: None,
            auto_release_on_confirm: false,
        }],
    };
    let aps_cfg = ApsConfig::new(
        vec![wc_asm],
        BTreeMap::from([(PartId::new("REEL-TOP"), rtg)]),
        vec![],
    );

    // 1) Direct `hydrate_mrp_input_from_store` check!
    let hydrated_legacy = hydrate_mrp_input_from_store(&base_input, &store, as_of).unwrap();
    assert_eq!(
        hydrated_legacy.initial_stock.get(&PartId::new("MOTOR-100")),
        Some(&dec("20")),
        "must hydrate ONLY live 20 Unrestricted stock, strictly excluding 50 ProjectQStock!"
    );
    assert_eq!(hydrated_legacy.scheduled_receipts.len(), 1);
    assert_eq!(hydrated_legacy.scheduled_receipts[0].id, "PO-LIVE-1");
    assert_eq!(hydrated_legacy.scheduled_receipts[0].qty, dec("18"));

    // 2) Full `hydrate_scenario_from_store` check: Q-stock preserved ONLY in ProjectWbs segment + PM outage loaded!
    let full_hyd = hydrate_scenario_from_store(&base_input, Some(&aps_cfg), &store, as_of).unwrap();
    assert_eq!(
        full_hyd.mrp_v2_input.segment_initial_stock
            [&PlantPartKey::project_wbs("MOTOR-100", "US-01", "WBS-99")],
        dec("50")
    );
    assert_eq!(full_hyd.hydrated_pm_outages.len(), 1);
    assert_eq!(full_hyd.hydrated_pm_outages[0].order_id, "PM-BRK-99");
    assert_eq!(full_hyd.aps_config.as_ref().unwrap().pm_outages.len(), 1);

    // 3) `WhatIfScenario::run_with_store_fork` MUST use live hydrated state (20 stock + 18 open PO = 38,
    //    so demand 50 needs exactly 12 MOTOR-100 — NEVER 0 from stale 999 or Q-stock 50!)
    let scen = WhatIfScenario::new("Live Hydrated Rush", base_input)
        .with_aps(aps_cfg)
        .add_rush_order(IndependentDemand {
            id: "SO-RUSH-EARLY".into(),
            part_id: PartId::new("REEL-TOP"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 1, 13), // Lands squarely on live PM breakdown 1/11..1/13!
            qty: dec("5"),
        });
    let res = scen.run_with_store_fork(&store).unwrap();

    let base_motor_ordered: Decimal = res
        .baseline_mrp
        .planned_orders
        .iter()
        .filter(|o| o.part_id.0 == "MOTOR-100")
        .map(|o| o.qty)
        .sum();
    assert_eq!(
        base_motor_ordered,
        dec("12"),
        "50 needed - 20 unrestricted - 18 open PO = 12 (strictly excluding 50 Q-stock!)"
    );
    assert!(
        res.scenario_aps
            .as_ref()
            .unwrap()
            .exceptions
            .iter()
            .any(|e| e.kind == bomcad_mrp::CapacityExceptionKind::OutageImpact),
        "live PM breakdown from forked EventStore must displace shop operations in APS!"
    );
}

// ============================================================================
// 12. Closed-Loop APS: Buy/Transfer Arrival Constraints + PM Outage + Feedback
// ============================================================================

#[test]
fn aps_enforces_buy_and_transfer_arrival_constraints_and_closed_loop_mrp_feedback() {
    let cal = BusinessCalendar::standard_mon_fri("US");
    let planning_date = d(2027, 1, 4); // Mon

    let mut input = MrpV2Input::new(planning_date, cal.clone())
        .with_part(MrpPartV2::new(
            "FINAL-UNIT",
            "US-01",
            MakeOrBuyV2::Make,
            2,
            dec("1000"),
        ))
        // Long-lead Buy motor (15 working days -> cannot arrive before 2027-01-25!)
        .with_part(MrpPartV2::new(
            "LONG-MOTOR",
            "US-01",
            MakeOrBuyV2::Buy,
            15,
            dec("400"),
        ));
    input.bom_edges = vec![BomEdge::new("FINAL-UNIT", "LONG-MOTOR", dec("1"))];
    input.independent_demands = vec![IndependentDemand {
        id: "SO-TIGHT".into(),
        part_id: PartId::new("FINAL-UNIT"),
        plant: PlantId::new("US-01"),
        source: DemandSource::SalesOrder,
        due_date: d(2027, 1, 12), // Too early for 15d motor!
        qty: dec("2"),
    }];

    let wc = WorkCenter::new(
        "WC-FINAL",
        "US-01",
        "Final Assy",
        WorkCenterKind::Assembly,
        480,
        dec("60"),
        dec("20"),
        cal.clone(),
    );
    let rtg = Routing {
        id: RoutingId::new("RTG-FINAL"),
        part_id: PartId::new("FINAL-UNIT"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-FINAL"),
            description: "Assemble final unit".into(),
            setup_minutes: dec("30"),
            run_minutes_per_unit: dec("120"),
            queue_minutes: dec("0"),
            linked_plate_or_guide: None,
            min_send_ahead: None,
            auto_release_on_confirm: false,
        }],
    };

    // Also attach a persistent PM breakdown outage on 2027-01-25..=2027-01-26!
    let aps_cfg = ApsConfig::new(
        vec![wc],
        BTreeMap::from([(PartId::new("FINAL-UNIT"), rtg)]),
        vec![],
    )
    .with_pm_outages(vec![PmBreakdownOutage {
        order_id: "PM-OUT-1".into(),
        equipment_id: "EQ-1".into(),
        work_center_id: WorkCenterId::new("WC-FINAL"),
        plant: Some(PlantId::new("US-01")),
        start_date: d(2027, 1, 25),
        end_date: d(2027, 1, 26),
        capacity_share: Decimal::ONE,
        reduced_capacity_minutes: None,
        is_breakdown: true,
        reason: "Hydraulic lift failure".into(),
    }]);

    let closed = run_closed_loop_mrp_aps(&input, &aps_cfg).unwrap();
    let final_plo = closed
        .initial_mrp
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "FINAL-UNIT")
        .unwrap();
    let ctp = &closed.aps_schedule.order_ctps[&final_plo.id];

    // FINAL-UNIT MUST NOT start on planning_date (1/4) before LONG-MOTOR arrives (~1/25)!
    assert!(
        ctp.finite_start_date > d(2027, 1, 20),
        "Buy arrival constraint must hold back Make start date: got {:?}",
        ctp
    );
    assert_eq!(ctp.blocking_component, Some(PartId::new("LONG-MOTOR")));
    assert!(!closed.aps_schedule.material_wait_constraints.is_empty());

    // Persistent PM breakdown on 1/25..1/26 must also push completion past 1/26!
    assert!(
        ctp.ctp_date >= d(2027, 1, 27),
        "persistent PM outage on 1/25..1/26 must displace operation to >= 1/27, got {}",
        ctp.ctp_date
    );

    // Closed-loop feedback: aligned_mrp preserves the finite-scheduled FINAL-UNIT as firmed
    // with due_date == ctp.ctp_date and aligns LONG-MOTOR's required due date to finite_start_date!
    assert!(closed.aligned_mrp.firmed_order_ids.contains(&final_plo.id));
    let aligned_final = closed
        .aligned_mrp
        .planned_orders
        .iter()
        .find(|o| o.id == final_plo.id)
        .unwrap();
    assert_eq!(aligned_final.start_date, ctp.finite_start_date);
    assert_eq!(aligned_final.due_date, ctp.ctp_date);

    // Also verify cross-plant `Transfer` (SOBSL=40) earliest-arrival constraint in APS!
    let mut sto_input = MrpV2Input::new(planning_date, cal.clone())
        .with_part(MrpPartV2::new(
            "US-ASSY",
            "US-01",
            MakeOrBuyV2::Make,
            2,
            dec("1000"),
        ))
        .with_part(MrpPartV2::new(
            "DE-SUB",
            "US-01",
            MakeOrBuyV2::Transfer {
                source_plant: PlantId::new("DE-01"),
                transit_days: 10,
            },
            10,
            dec("400"),
        ))
        .with_part(MrpPartV2::new(
            "DE-SUB",
            "DE-01",
            MakeOrBuyV2::Buy,
            5,
            dec("350"),
        ));
    sto_input.bom_edges = vec![BomEdge::new("US-ASSY", "DE-SUB", dec("1"))];
    sto_input.independent_demands = vec![IndependentDemand {
        id: "SO-STO-APS".into(),
        part_id: PartId::new("US-ASSY"),
        plant: PlantId::new("US-01"),
        source: DemandSource::SalesOrder,
        due_date: d(2027, 1, 14),
        qty: dec("1"),
    }];
    let sto_mrp = run_mrp_v2(&sto_input).unwrap();
    let wc_us = WorkCenter::new(
        "WC-US-ASM",
        "US-01",
        "US Assembly",
        WorkCenterKind::Assembly,
        480,
        dec("60"),
        dec("20"),
        cal,
    );
    let rtg_us = Routing {
        id: RoutingId::new("RTG-US-ASSY"),
        part_id: PartId::new("US-ASSY"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-US-ASM"),
            description: "Final US assembly".into(),
            setup_minutes: dec("0"),
            run_minutes_per_unit: dec("120"),
            queue_minutes: dec("0"),
            linked_plate_or_guide: None,
            min_send_ahead: None,
            auto_release_on_confirm: false,
        }],
    };
    let sto_aps_cfg = ApsConfig::new(
        vec![wc_us],
        BTreeMap::from([(PartId::new("US-ASSY"), rtg_us)]),
        vec![],
    );
    let sto_sched = schedule_finite_capacity(
        planning_date,
        &sto_aps_cfg,
        &sto_mrp.planned_orders,
        &sto_mrp.pegging_links,
    )
    .unwrap();
    let us_plo = sto_mrp
        .planned_orders
        .iter()
        .find(|o| o.part_id.0 == "US-ASSY")
        .unwrap();
    let us_ctp = &sto_sched.order_ctps[&us_plo.id];
    assert!(
        us_ctp.finite_start_date > d(2027, 1, 20),
        "late cross-plant STO transfer + DE-01 procurement must hold back US-ASSY start: {:?}",
        us_ctp
    );
    assert_eq!(us_ctp.blocking_component, Some(PartId::new("DE-SUB")));
}

// ============================================================================
// 13. Parallel `rayon` Multi-Plant Engine Equivalence (`run_fast_multiplant_mrp`)
// ============================================================================

#[test]
fn rayon_parallel_multiplant_mrp_matches_sequential_bit_for_bit() {
    let cal = BusinessCalendar::standard_mon_fri("GLOBAL");
    let planning_date = d(2027, 1, 4);

    let mut v2 = MrpV2Input::new(planning_date, cal)
        .with_part(
            MrpPartV2::new("VT-MCR-600", "US-01", MakeOrBuyV2::Make, 4, dec("3800"))
                .with_mrp_controller("M01")
                .with_planning_strategy(PlanningStrategy::PlanningWithFinalAssembly40 {
                    backward_days: 10,
                    forward_days: 5,
                }),
        )
        .with_part(
            MrpPartV2::new(
                "VT-SLIPRING-8P",
                "US-01",
                MakeOrBuyV2::Transfer {
                    source_plant: PlantId::new("DE-01"),
                    transit_days: 5,
                },
                5,
                dec("520"),
            )
            .with_mrp_controller("M01"),
        )
        .with_part(
            MrpPartV2::new("VT-SLIPRING-8P", "DE-01", MakeOrBuyV2::Make, 6, dec("520"))
                .with_lot_sizing(LotSizingRule::FixedOrderQty(dec("8")))
                .with_mrp_controller("M02"),
        )
        .with_part(
            MrpPartV2::new("VT-BRUSH-V4", "DE-01", MakeOrBuyV2::Buy, 7, dec("23.50"))
                .with_lot_sizing(LotSizingRule::PackMultiple(dec("20")))
                .with_mrp_controller("M02"),
        )
        .with_part(
            MrpPartV2::new("VT-FESTOON", "MX-01", MakeOrBuyV2::Make, 3, dec("260"))
                .with_lot_sizing(LotSizingRule::FixedOrderQty(dec("10")))
                .with_mrp_controller("M03"),
        )
        .with_part(
            MrpPartV2::new("VT-CABLE-400V", "MX-01", MakeOrBuyV2::Buy, 8, dec("19.50"))
                .with_mrp_controller("M03"),
        )
        .with_plant_stock("VT-BRUSH-V4", "DE-01", dec("88"))
        .with_plant_stock("VT-CABLE-400V", "MX-01", dec("40"));

    v2.bom_edges = vec![
        BomEdge::new("VT-MCR-600", "VT-SLIPRING-8P", dec("1")),
        BomEdge::new("VT-SLIPRING-8P", "VT-BRUSH-V4", dec("8")),
        BomEdge::new("VT-FESTOON", "VT-CABLE-400V", dec("12")),
    ];
    v2.independent_demands = vec![
        IndependentDemand {
            id: "PIR-US-1".into(),
            part_id: PartId::new("VT-MCR-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::Forecast,
            due_date: d(2027, 2, 10),
            qty: dec("20"),
        },
        IndependentDemand {
            id: "SO-US-1".into(),
            part_id: PartId::new("VT-MCR-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 2, 12),
            qty: dec("12"),
        },
        IndependentDemand {
            id: "SO-MX-1".into(),
            part_id: PartId::new("VT-FESTOON"),
            plant: PlantId::new("MX-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 2, 15),
            qty: dec("25"),
        },
    ];

    let seq_out = run_mrp_v2(&v2).unwrap();
    let par_out = run_fast_multiplant_mrp_v2(&v2).unwrap();

    assert_eq!(seq_out.planned_orders, par_out.planned_orders);
    assert_eq!(seq_out.pegging_links, par_out.pegging_links);
    assert_eq!(seq_out.exceptions, par_out.exceptions);
    assert_eq!(seq_out.md04_by_key, par_out.md04_by_key);
    assert_eq!(seq_out.total_planned_spend, par_out.total_planned_spend);
    assert_eq!(seq_out.forecast_consumptions, par_out.forecast_consumptions);

    // Also verify legacy `run_mrp` vs `run_fast_multiplant_mrp` equivalence!
    let legacy = MrpInput {
        planning_date,
        calendar: v2.calendar,
        parts: v2.parts.iter().map(|p| p.to_v1()).collect(),
        bom_edges: v2.bom_edges,
        initial_stock: BTreeMap::from([(PartId::new("VT-BRUSH-V4"), dec("88"))]),
        scheduled_receipts: vec![],
        independent_demands: v2.independent_demands,
    };
    let legacy_seq = run_mrp(&legacy).unwrap();
    let legacy_par = run_fast_multiplant_mrp(&legacy).unwrap();
    assert_eq!(legacy_seq.planned_orders, legacy_par.planned_orders);
    assert_eq!(legacy_seq.md04_by_key, legacy_par.md04_by_key);
    assert_eq!(legacy_seq.total_planned_spend, legacy_par.total_planned_spend);
}

#[test]
fn fixed_material_follows_each_order_through_shared_phantoms_and_dated_boms() {
    use bomcad_mrp::sap_extensions::{DateEffectiveBomEdge, explode_date_effective_bom_with_alpgr};

    let mut input = MrpV2Input::new(d(2027, 1, 4), BusinessCalendar::standard_mon_fri("US"));
    for id in ["PANEL", "SIDE", "MASK", "CLEANER", "SHEET"] {
        let kind = if matches!(id, "PANEL" | "SIDE") {
            MakeOrBuyV2::Make
        } else {
            MakeOrBuyV2::Buy
        };
        input
            .parts
            .push(MrpPartV2::new(id, "P1", kind, 1, Decimal::ONE).with_phantom(id == "SIDE"));
    }
    for (parent, child, amount, fixed) in [
        ("PANEL", "SIDE", "1", false),
        ("PANEL", "SIDE", "2", false),
        ("PANEL", "CLEANER", "0.125", true),
        ("SIDE", "MASK", "2", true),
        ("SIDE", "SHEET", "1", false),
    ] {
        let mut line = DateEffectiveBomEdge::new("P1", parent, child, dec(amount))
            .with_phantom(child == "SIDE");
        line.fixed_qty = fixed;
        line.valid_from = Some(d(2027, 1, 1));
        input.date_effective_bom.push(line);
    }
    let single = explode_date_effective_bom_with_alpgr(
        &input.date_effective_bom,
        d(2027, 2, 10),
        dec("501"),
    )
    .unwrap();
    assert_eq!(single.qty_for_part(&PartId::new("MASK")), dec("2"));
    assert_eq!(single.qty_for_part(&PartId::new("CLEANER")), dec("0.125"));
    assert_eq!(single.qty_for_part(&PartId::new("SHEET")), dec("1503"));

    for (day, qty) in [(10, 1), (19, 500)] {
        input.independent_demands.push(IndependentDemand {
            id: format!("SO-{day}"),
            part_id: PartId::new("PANEL"),
            plant: PlantId::new("P1"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 2, day),
            qty: Decimal::from(qty),
        });
    }
    for dated in [true, false] {
        if !dated {
            input.plant_bom_edges = input
                .date_effective_bom
                .drain(..)
                .map(|e| e.to_plant_bom_edge())
                .collect();
        }
        let orders = run_mrp_v2(&input).unwrap().planned_orders;
        let planned = |id: &str| {
            orders
                .iter()
                .filter(|p| p.part_id.as_str() == id)
                .map(|p| p.qty)
                .sum::<Decimal>()
        };
        assert_eq!(planned("MASK"), dec("4"));
        assert_eq!(planned("CLEANER"), dec("0.25"));
        assert_eq!(planned("SHEET"), dec("1503"));
        assert_eq!(planned("SIDE"), Decimal::ZERO);
    }
}
