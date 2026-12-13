//! Integration tests for Subtractive CNC mid-job Rev B ECOs, renamed-solid fallback geometry
//! comparison, per-operation WIP splits, Customer Change Order Delta, and `EcoImplementationPlan`.

use std::collections::BTreeMap;

use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, DraftEcoInput, EcmEngine, EcoId, EcoPlanAction,
    EcoReason, Interchangeability, ManufacturingProcessKind, PartRevision, RevisionBomLine,
    RevisionRegistry, RevisionStatus, SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON, StockDisposition,
    WipDisposition, WorkOrderOpSplit,
};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, InMemoryEventStore, PartId, PlantId, Qty, Revision,
    StorageLocation, Unit,
};
use bomcad_ledger::StockLedger;
use bomcad_ops::{
    ComponentReservation, OperationConfirmation, RoutingId, WorkCenterId, WorkOrder, WorkOrderId,
    WorkOrderStatus,
};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::Value;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn admin_actor() -> Actor {
    Actor::system_admin("owen")
}

/// Builds a closed outward-wound rectangular solid box from `lo` to `hi`.
fn box_solid(name: &str, lo: [f32; 3], hi: [f32; 3]) -> Solid {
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
        solid
            .indices
            .extend([at, at + 2, at + 1, at, at + 3, at + 2]);
    }
    solid
}

fn scene(digest: &str, solids: Vec<Solid>) -> Scene {
    Scene {
        digest: digest.into(),
        format: Format::Step,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: Value::Null,
    }
}

fn make_cnc_work_order(wo_id: &str, part_id: &str, rev: &str) -> WorkOrder {
    WorkOrder {
        id: WorkOrderId::new(wo_id),
        company: CompanyCode::from("CNC01"),
        plant: PlantId::from("SHOP-1"),
        part_id: PartId::from(part_id),
        revision: Revision::from(rev),
        planned_qty: Qty::new(Decimal::from(10), Unit::Ea),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::InProgress,
        routing_id: RoutingId::new("RT-BRACKET-3AX"),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: Decimal::new(11000, 2),
        planned_start: d(2026, 6, 1),
        planned_due: d(2026, 6, 15),
        actual_start: Some(d(2026, 6, 2)),
        actual_finish: None,
        git_commit: None,
        reservations: vec![ComponentReservation {
            part_id: PartId::from("AL6061-BAR-2X4"),
            required_qty: Qty::new(Decimal::from(10), Unit::Ea),
            issued_qty: Decimal::from(10),
            unit_standard_cost: Decimal::new(3000, 2), // $30/billet -> $300 total material
            storage_location: StorageLocation::from("RAW"),
            backflush: false,
        }],
        confirmations: vec![OperationConfirmation {
            seq: 20,
            work_center_id: WorkCenterId::new("HAAS-VF2"),
            actual_setup_minutes: Decimal::from(45),
            actual_run_minutes: Decimal::from(90),
            actual_labor_minutes: Decimal::from(90),
            actual_machine_minutes: Decimal::from(90),
            good_qty: Decimal::from(3),
            scrap_qty: Decimal::ZERO,
            scrap_reason: None,
            labor_cost: Decimal::new(9000, 2),
            machine_cost: Decimal::new(15000, 2),
            scrap_cost: Decimal::ZERO,
            confirmed_at: d(2026, 6, 3),
            operator_id: "owen".into(),
        }],
        wip_material_cost: Decimal::new(30000, 2), // $300 (10 billets @ $30)
        wip_labor_cost: Decimal::new(9000, 2),     // $90 on 3 machined units
        wip_machine_cost: Decimal::new(15000, 2),  // $150 on 3 machined units
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::new(54000, 2), // $540 total WIP
    }
}

#[test]
fn subtractive_cnc_rev_b_adding_material_scraps_machined_units_splits_raw_blanks_and_emits_plan() {
    let store = InMemoryEventStore::new();
    let actor = admin_actor();
    let company = CompanyCode::from("CNC01");
    let plant = PlantId::from("SHOP-1");
    let part = PartId::from("BRACKET-400");

    // Rev A (50×40×12 mm) vs Rev B (50×40×18 mm — thickened by 6 mm => +12,000 mm³ added, 0 removed!)
    // Deliberately renamed solid names (`Bracket_RevA` vs `Bracket_RevB`) to verify fallback matching.
    let before_scene = scene("sha-rev-a", vec![box_solid("Bracket_RevA", [0.0, 0.0, 0.0], [50.0, 40.0, 12.0])]);
    let after_scene = scene("sha-rev-b", vec![box_solid("Bracket_RevB", [0.0, 0.0, 0.0], [50.0, 40.0, 18.0])]);

    let wo = make_cnc_work_order("WO-CNC-1001", "BRACKET-400", "A");
    let ledger = StockLedger::project(&store, &company).unwrap();

    let mut registry = RevisionRegistry::new();
    registry
        .register(PartRevision {
            part_id: part.clone(),
            rev: Revision::from("A"),
            status: RevisionStatus::Released,
            effective_from: d(2026, 1, 1),
            effective_to: None,
            serial_from: None,
            serial_to: None,
            git_commit: None,
            bom_lines: vec![RevisionBomLine::new(
                10,
                "AL6061-BAR-2X4",
                Qty::new(Decimal::ONE, Unit::Ea),
                Decimal::new(3000, 2),
            )],
            unit_cost: Decimal::new(11000, 2),
            supersedes: None,
            superseded_by: None,
            superseded_by_part: None,
            interchangeability: Interchangeability::DropIn,
        })
        .unwrap();

    let mut ecm = EcmEngine::new("cnc-ecm-test");
    let eco_id = EcoId::new("ECO-CNC-001");
    ecm.draft_eco(
        &store,
        &actor,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Customer Rev B thicker mounting boss".into(),
            description: "Thicken flange from 12mm to 18mm mid-run".into(),
            reason: EcoReason::CustomerRequest,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: d(2026, 6, 4),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![RevisionBomLine::new(
                10,
                "AL6061-BAR-2X4",
                Qty::new(Decimal::ONE, Unit::Ea),
                Decimal::new(3000, 2),
            )],
            after_bom: vec![RevisionBomLine::new(
                10,
                "AL6061-BAR-2X4",
                Qty::new(Decimal::ONE, Unit::Ea),
                Decimal::new(3200, 2),
            )],
            before_unit_cost: Some(Decimal::new(11000, 2)),
            after_unit_cost: Some(Decimal::new(11200, 2)),
            before_scene: None,
            after_scene: None,
            // Even when a low rework cost is entered, SubtractiveCnc adding metal MUST NEVER choose ReworkInPlace!
            rework_cost_per_unit: Some(Decimal::new(2500, 2)),
        },
    )
    .unwrap();

    let mut splits = BTreeMap::new();
    splits.insert(
        wo.id.clone(),
        WorkOrderOpSplit {
            affected_op_seq: Some(20),
            qty_past_affected_op: Decimal::from(3),
            qty_raw_unstarted: Decimal::from(7),
        },
    );

    let wos = [wo];
    let mut input = BlastRadiusInput::with_scenes(&before_scene, &after_scene, &ledger, &[], &wos);
    input.options = BlastRadiusOptions {
        process_kind: ManufacturingProcessKind::SubtractiveCnc,
        wip_op_splits: splits,
        replacement_bar_stock_unit_cost: Some(Decimal::new(3200, 2)),
        change_order_setup_reprogram_fee: Some(Decimal::new(15000, 2)),
        change_order_markup_pct: Some(Decimal::from(20)),
        ..BlastRadiusOptions::default()
    };

    let analyzed = ecm
        .analyze_blast_radius(&store, &actor, &eco_id, &input)
        .unwrap();
    let report = analyzed.eco.blast_radius.as_ref().unwrap();

    // 1. Renamed solids matched via fallback -> 1 changed, 0 deleted, 0 added, +12,000 mm³ added!
    let geo = report.geometry.as_ref().unwrap();
    assert_eq!((geo.changed_count, geo.added_count, geo.removed_count), (1, 0, 0));
    assert!((geo.added_mm3.unwrap() - 12_000.0).abs() < 10.0);

    // 2. Subtractive CNC MUST force ScrapWip (NEVER ReworkInPlace!) with canonical reason
    assert_eq!(report.affected_work_orders.len(), 1);
    let awo = &report.affected_work_orders[0];
    assert_eq!(awo.recommended_disposition, WipDisposition::ScrapWip);
    assert!(
        awo.rationale.contains(SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON),
        "rationale = {}",
        awo.rationale
    );
    assert_eq!(awo.rework_cost, Decimal::ZERO);
    // 3 machined units: 3/10 * $300 material ($90) + $240 labor+machine = $330.00 scrap write-off!
    assert_eq!(awo.scrap_writeoff, Decimal::new(33000, 2));

    // 3. Per-operation WIP split: 3 scrapped + 3 replacement billets ($96), 7 untouched raw blanks UseAsIs ($0)
    let split = awo.wip_split.as_ref().unwrap();
    assert_eq!(split.qty_past_affected_op, Decimal::from(3));
    assert_eq!(split.past_op_disposition, WipDisposition::ScrapWip);
    assert_eq!(split.qty_raw_unstarted, Decimal::from(7));
    assert_eq!(split.raw_unstarted_disposition, StockDisposition::UseAsIs);
    assert_eq!(split.replacement_bar_stock_qty, Decimal::from(3));
    assert_eq!(split.replacement_bar_stock_cost, Decimal::new(9600, 2)); // 3 * $32

    // 4. Customer Change Order Delta auto-generated with exact Decimal arithmetic
    let co = report.customer_change_order_delta.as_ref().unwrap();
    assert_eq!(co.scrapped_wip_qty, Decimal::from(3));
    assert_eq!(co.scrapped_wip_cost, Decimal::new(33000, 2));
    assert_eq!(co.replacement_material_qty, Decimal::from(3));
    assert_eq!(co.replacement_material_cost, Decimal::new(9600, 2));
    assert_eq!(co.cutover_unstarted_qty, Decimal::from(7));
    assert_eq!(co.reprogramming_and_setup_fee, Decimal::new(15000, 2));
    // Subtotal = 330 + 96 + 0 + 150 + 0 + (2.00 * 7) = 590.00; +20% markup = 708.00
    assert_eq!(co.subtotal_cost_delta, Decimal::new(59000, 2));
    assert_eq!(co.total_quote_delta, Decimal::new(70800, 2));

    // 5. Approve & implement -> emits concrete EcoImplementationPlan actions
    ecm.submit_for_approval(&store, &actor, &eco_id).unwrap();
    ecm.approve_eco(&store, &actor, &eco_id).unwrap();
    let impl_res = ecm
        .implement_eco(&store, &actor, &eco_id, &mut registry)
        .unwrap();

    let plan = &impl_res.implementation_plan;
    assert_eq!(plan.eco_id, eco_id);
    assert!(plan.actions.iter().any(|a| matches!(
        a,
        EcoPlanAction::UpdateBomEffectivity {
            superseded_rev,
            released_rev,
            ..
        } if superseded_rev.as_str() == "A" && released_rev.as_str() == "B"
    )));
    assert!(plan.actions.iter().any(|a| matches!(
        a,
        EcoPlanAction::UpdateWorkOrderRevisionAndQty {
            scrapped_qty,
            cutover_qty,
            replacement_qty,
            new_planned_qty,
            ..
        } if *scrapped_qty == Decimal::from(3)
            && *cutover_qty == Decimal::from(7)
            && *replacement_qty == Decimal::from(3)
            && *new_planned_qty == Decimal::from(10)
    )));
    assert!(plan.actions.iter().any(|a| matches!(
        a,
        EcoPlanAction::ProcureReplacementBarStock { qty, estimated_cost, .. }
            if *qty == Decimal::from(3) && *estimated_cost == Decimal::new(9600, 2)
    )));
    assert!(plan.actions.iter().any(|a| matches!(
        a,
        EcoPlanAction::EmitChangeOrderQuoteDelta { total_quote_delta, .. }
            if *total_quote_delta == Decimal::new(70800, 2)
    )));
}

#[test]
fn subtractive_cnc_rev_b_only_removing_material_allows_rework_in_place_and_infers_op_split() {
    let store = InMemoryEventStore::new();
    let actor = admin_actor();
    let company = CompanyCode::from("CNC01");
    let plant = PlantId::from("SHOP-1");
    let part = PartId::from("BRACKET-400");

    // Rev A (50×40×12 mm) vs Rev B (50×40×10 mm — milled 2 mm thinner => 0 added, 4,000 mm³ removed!)
    let before_scene = scene("sha-a2", vec![box_solid("Bracket_RevA", [0.0, 0.0, 0.0], [50.0, 40.0, 12.0])]);
    let after_scene = scene("sha-b2", vec![box_solid("Bracket_RevB", [0.0, 0.0, 0.0], [50.0, 40.0, 10.0])]);

    let wo = make_cnc_work_order("WO-CNC-1002", "BRACKET-400", "A");
    let ledger = StockLedger::project(&store, &company).unwrap();

    let mut ecm = EcmEngine::new("cnc-ecm-test");
    let eco_id = EcoId::new("ECO-CNC-002");
    ecm.draft_eco(
        &store,
        &actor,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: part.clone(),
            from_rev: Revision::from("A"),
            to_rev: Revision::from("B"),
            title: "Face 2mm off top deck for clearance".into(),
            description: "Pure material removal on existing parts".into(),
            reason: EcoReason::CustomerRequest,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: d(2026, 6, 4),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![],
            after_bom: vec![],
            before_unit_cost: Some(Decimal::new(11000, 2)),
            after_unit_cost: Some(Decimal::new(11000, 2)),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: Some(Decimal::new(1500, 2)), // $15/part to re-fixture & deck 2mm
        },
    )
    .unwrap();

    // Auto-derive WIP split from WO confirmations at op seq >= 20 (3 good confirmed -> 3 machined, 7 raw unstarted)
    let wos = [wo];
    let mut input = BlastRadiusInput::with_scenes(&before_scene, &after_scene, &ledger, &[], &wos);
    input.options = BlastRadiusOptions {
        process_kind: ManufacturingProcessKind::SubtractiveCnc,
        affected_op_seq: Some(20),
        ..BlastRadiusOptions::default()
    };

    let analyzed = ecm
        .analyze_blast_radius(&store, &actor, &eco_id, &input)
        .unwrap();
    let report = analyzed.eco.blast_radius.as_ref().unwrap();
    let awo = &report.affected_work_orders[0];

    assert_eq!(awo.recommended_disposition, WipDisposition::ReworkInPlace);
    assert_eq!(awo.scrap_writeoff, Decimal::ZERO);
    // 3 already-machined units * $15 = $45 rework; 7 raw blanks cut over at $0!
    assert_eq!(awo.rework_cost, Decimal::new(4500, 2));
    let split = awo.wip_split.as_ref().unwrap();
    assert_eq!(split.qty_past_affected_op, Decimal::from(3));
    assert_eq!(split.qty_raw_unstarted, Decimal::from(7));
    assert_eq!(split.past_op_disposition, WipDisposition::ReworkInPlace);
    assert_eq!(split.raw_unstarted_disposition, StockDisposition::UseAsIs);
    assert_eq!(split.replacement_bar_stock_qty, Decimal::ZERO);
}
