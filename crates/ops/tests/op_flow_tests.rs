//! Integration tests for decoupled operation confirmation vs. partial downstream transfer,
//! send-ahead batches, QA gate blocking, scrap-remake conservation, and ExternalErp GL suppression.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, Currency, ErpError, EventStore, InMemoryEventStore,
    PartId, PlantId, Qty, Revision, StorageLocation,
};
use bomcad_master::{
    BusinessProfile, CompanyRecord, ExecutionOwnership, MasterStore, RoutingOpRecord,
    RoutingRecord, WorkCenterRecord, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::service::OpsCaller;
use bomcad_ops::service::work_orders::{ListWorkOrdersQuery, list_work_orders};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OperationConfirmationInput, OperationTransferInput,
    OpsEngine, Routing, RoutingId, RoutingOperation, ScrapAndRemakeInput, ScrapCategory,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn setup_two_op_engine(min_send_ahead: Option<Decimal>, auto_release: bool) -> OpsEngine {
    let mut engine = OpsEngine::new("op-flow-test");
    let cal = BusinessCalendar::standard_mon_fri("STD");
    for (id, name) in [("WC-MILL", "CNC Mill"), ("WC-DEBURR", "Deburr & Inspect")] {
        engine
            .register_work_center(WorkCenter::new(
                id,
                "P100",
                name,
                WorkCenterKind::Cnc,
                480,
                Decimal::from(60),
                Decimal::from(40),
                cal.clone(),
            ))
            .unwrap();
    }
    engine
        .register_routing(Routing {
            id: RoutingId::new("RTG-FLOW"),
            part_id: PartId::new("HUB-100"),
            revision: Revision::new("A"),
            plant: PlantId::new("P100"),
            operations: vec![
                RoutingOperation {
                    seq: 10,
                    work_center_id: WorkCenterId::new("WC-MILL"),
                    description: "Rough & finish mill".into(),
                    setup_minutes: Decimal::from(30),
                    run_minutes_per_unit: Decimal::from(10),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead,
                    auto_release_on_confirm: auto_release,
                },
                RoutingOperation {
                    seq: 20,
                    work_center_id: WorkCenterId::new("WC-DEBURR"),
                    description: "Deburr & final inspection".into(),
                    setup_minutes: Decimal::from(10),
                    run_minutes_per_unit: Decimal::from(5),
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                    min_send_ahead: None,
                    auto_release_on_confirm: false,
                },
            ],
        })
        .unwrap();
    engine
}

fn create_released_wo(
    engine: &mut OpsEngine,
    store: &dyn EventStore,
    admin: &Actor,
    id: &str,
    qty: i64,
    ownership: ExecutionOwnership,
) -> WorkOrderId {
    let wo_id = WorkOrderId::new(id);
    engine
        .create_work_order_with_ownership(
            store,
            admin,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("P100"),
                part_id: PartId::new("HUB-100"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(qty),
                routing_id: RoutingId::new("RTG-FLOW"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(50)),
                planned_start: d(2026, 6, 1),
                planned_due: d(2026, 6, 10),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("BAR-6061"),
                    required_qty: Qty::each(qty),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(20),
                    storage_location: StorageLocation::new("MAIN"),
                    backflush: false,
                }],
            },
            ownership,
        )
        .unwrap();
    engine
        .release_work_order(store, admin, &wo_id, d(2026, 6, 1))
        .unwrap();
    wo_id
}

#[test]
fn partial_confirm_transfer_gate_lock_and_remake_conservation_survive_replay() {
    let mut engine = setup_two_op_engine(Some(Decimal::from(4)), false);
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("lead");
    let wo_id = create_released_wo(&mut engine, &store, &admin, "WO-FLOW-1", 10, ExecutionOwnership::Native);

    // Confirm 6 good at Op 10 without auto-release.
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::from(30),
                actual_run_minutes: Decimal::from(60),
                actual_labor_minutes: Decimal::from(90),
                actual_machine_minutes: Decimal::from(60),
                good_qty: Decimal::from(6),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 6, 2),
            },
        )
        .unwrap();

    // Op 20 cannot confirm before transfer.
    let err = engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::from(10),
                actual_run_minutes: Decimal::from(10),
                actual_labor_minutes: Decimal::from(20),
                actual_machine_minutes: Decimal::from(10),
                good_qty: Decimal::from(1),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 6, 2),
            },
        )
        .unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));

    // Closed QA gate blocks transfer.
    let gate_err = engine
        .transfer_operation_qty(
            &store,
            &admin,
            &wo_id,
            OperationTransferInput {
                from_seq: 10,
                to_seq: Some(20),
                qty: Decimal::from(4),
                transferred_at: d(2026, 6, 2),
                gate_open: false,
                lot_id: None,
                note: None,
            },
        )
        .unwrap_err();
    assert!(gate_err.to_string().contains("quality inspection"));

    // Below min_send_ahead (2 < 4) while units remain unconfirmed is rejected.
    let min_err = engine
        .transfer_operation_qty(
            &store,
            &admin,
            &wo_id,
            OperationTransferInput {
                from_seq: 10,
                to_seq: Some(20),
                qty: Decimal::from(2),
                transferred_at: d(2026, 6, 2),
                gate_open: true,
                lot_id: None,
                note: None,
            },
        )
        .unwrap_err();
    assert!(min_err.to_string().contains("send-ahead"));

    // Transfer 4 units to Op 20.
    let tr1 = engine
        .transfer_operation_qty(
            &store,
            &admin,
            &wo_id,
            OperationTransferInput {
                from_seq: 10,
                to_seq: Some(20),
                qty: Decimal::from(4),
                transferred_at: d(2026, 6, 2),
                gate_open: true,
                lot_id: Some("LOT-A".into()),
                note: Some("First send-ahead tray".into()),
            },
        )
        .unwrap();
    assert_eq!(tr1.events[0].event_type, "wo.operation_transferred");
    assert!(tr1.journal_entries.is_empty());

    // Op 20 confirms 4 good (and cannot confirm 5).
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: Decimal::from(10),
                actual_run_minutes: Decimal::from(20),
                actual_labor_minutes: Decimal::from(30),
                actual_machine_minutes: Decimal::from(20),
                good_qty: Decimal::from(4),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 6, 2),
            },
        )
        .unwrap();

    // Confirm remaining 3 good + 1 scrap at Op 10 (total 10 == lot supply).
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::from(40),
                actual_labor_minutes: Decimal::from(40),
                actual_machine_minutes: Decimal::from(40),
                good_qty: Decimal::from(3),
                scrap_qty: Decimal::from(1),
                scrap_reason: Some("Bore oversize".into()),
                scrap_category: Some(ScrapCategory::DimensionalOot),
                scrap_reason_code: Some("SCR-DIM".into()),
                confirmed_at: d(2026, 6, 3),
            },
        )
        .unwrap();

    // Transfer 4 more, leaving final remainder of 1 good unit (< min_send_ahead 4).
    engine
        .transfer_operation_qty(
            &store,
            &admin,
            &wo_id,
            OperationTransferInput {
                from_seq: 10,
                to_seq: Some(20),
                qty: Decimal::from(4),
                transferred_at: d(2026, 6, 3),
                gate_open: true,
                lot_id: None,
                note: None,
            },
        )
        .unwrap();
    // Final remainder flush of 1 succeeds without deadlock.
    engine
        .transfer_operation_qty(
            &store,
            &admin,
            &wo_id,
            OperationTransferInput {
                from_seq: 10,
                to_seq: Some(20),
                qty: Decimal::from(1),
                transferred_at: d(2026, 6, 3),
                gate_open: true,
                lot_id: None,
                note: Some("Final lot flush".into()),
            },
        )
        .unwrap();

    // Scrap & remake 1 unit at Op 20 -> gross lot supply grows to 11 so replacement runs Op 10 -> Op 20.
    let remake = engine
        .record_scrap_and_remake(
            &store,
            &admin,
            &wo_id,
            &BTreeMap::new(),
            ScrapAndRemakeInput {
                seq: 20,
                scrap_qty: Decimal::ONE,
                reason: "Chatter during deburr".into(),
                scrap_category: Some(ScrapCategory::ToolBreakageChatter),
                scrap_reason_code: Some("SCR-TOOL".into()),
                scrap_date: d(2026, 6, 3),
                replacement_materials: Vec::new(),
                accrued_unit_wip_cost_override: None,
            },
        )
        .unwrap();
    assert_eq!(remake.record.scrap_category, Some(ScrapCategory::ToolBreakageChatter));

    // Confirm replacement unit on Op 10 and flush it to Op 20.
    engine
        .confirm_operation(
            &store,
            &admin,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: Decimal::from(10),
                actual_labor_minutes: Decimal::from(10),
                actual_machine_minutes: Decimal::from(10),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 6, 4),
            },
        )
        .unwrap();
    engine
        .transfer_operation_qty(
            &store,
            &admin,
            &wo_id,
            OperationTransferInput {
                from_seq: 10,
                to_seq: Some(20),
                qty: Decimal::ONE,
                transferred_at: d(2026, 6, 4),
                gate_open: true,
                lot_id: None,
                note: None,
            },
        )
        .unwrap();

    // Replay into fresh engine and verify transfers and counts survive intact.
    let mut replayed = setup_two_op_engine(Some(Decimal::from(4)), false);
    replayed.replay_orders_from_store(&store, None).unwrap();
    let wo = replayed.work_order(&wo_id).unwrap();
    assert_eq!(wo.confirmed_good_qty_for_op(10), Decimal::from(10));
    assert_eq!(wo.released_to_next_qty_for_op(10), Decimal::from(10));
    assert_eq!(wo.transfers.len(), 4);
}

#[test]
fn external_erp_suppress_local_gl_skips_journals_while_preserving_wip_and_snapshots() {
    let db = TenantDb::open_in_memory().unwrap();
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("P100");
    let actor = Actor::system_admin("lead");

    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(
            tx,
            &CompanyRecord {
                company_code: co.clone(),
                legal_name: "Beside SAP Plant".into(),
                business_profile: BusinessProfile::EnterpriseMfg,
                base_currency: Currency::USD,
                fiscal_year_start_month: 1,
                tax_id: String::new(),
                street: String::new(),
                city: String::new(),
                state: String::new(),
                postal_code: String::new(),
                country_iso2: "US".into(),
                phone: None,
                email: None,
                website: None,
                remit_to_note: None,
                logo_base64: None,
                show_barcode: false,
                multi_entity_group_id: None,
            },
        )?;
        MasterStore::create(
            tx,
            &WorkCenterRecord {
                id: "WC-MILL".into(),
                company: co.clone(),
                plant_id: plant.clone(),
                code: "MILL".into(),
                name: "CNC Mill".into(),
                daily_capacity_minutes: 480,
                labor_rate_per_hr: Decimal::from(60),
                machine_overhead_rate_per_hr: Decimal::from(40),
                equipment_ids: Vec::new(),
                alternate_wc_id: None,
                machine_count: 1,
                shifts_per_day: 1,
                setup_rate_per_hr: None,
            },
        )?;
        MasterStore::create(
            tx,
            &RoutingRecord {
                id: "RTG-FLOW".into(),
                company: co.clone(),
                plant_id: plant.clone(),
                item_id: PartId::new("HUB-100"),
                revision: Revision::new("A"),
                ops: vec![
                    RoutingOpRecord {
                        op_seq: 10,
                        name: "Mill".into(),
                        work_center_id: "WC-MILL".into(),
                        setup_minutes: Decimal::from(30),
                        run_minutes_per_unit: Decimal::from(10),
                        is_outside_process: false,
                        subcontract_vendor_id: None,
                        outside_min_lot_charge: None,
                        outside_per_unit_charge: None,
                        inspection_plan_id: Some("INSP-HUB-10".into()),
                        min_send_ahead: Some(Decimal::from(5)),
                        auto_release_on_confirm: false,
                    },
                    RoutingOpRecord {
                        op_seq: 20,
                        name: "Finish".into(),
                        work_center_id: "WC-MILL".into(),
                        setup_minutes: Decimal::from(10),
                        run_minutes_per_unit: Decimal::from(5),
                        is_outside_process: false,
                        subcontract_vendor_id: None,
                        outside_min_lot_charge: None,
                        outside_per_unit_charge: None,
                        inspection_plan_id: None,
                        min_send_ahead: None,
                        auto_release_on_confirm: false,
                    },
                ],
            },
        )?;
        MasterStore::create(
            tx,
            &WorkOrderRecord {
                id: "WO-EXT-1".into(),
                company: co.clone(),
                plant_id: plant.clone(),
                item_id: PartId::new("HUB-100"),
                revision: Revision::new("A"),
                qty_ordered: Decimal::from(10),
                qty_completed: Decimal::ZERO,
                qty_scrapped: Decimal::ZERO,
                qty_remake: Decimal::ZERO,
                sales_order_id: None,
                wbs_id: None,
                bom_id: None,
                routing_id: Some("RTG-FLOW".into()),
                start_date: d(2026, 6, 1),
                due_date: d(2026, 6, 10),
                status: MasterWorkOrderStatus::Released,
                cad_commit: None,
                quoted_total: None,
                actual_material_cost: Decimal::ZERO,
                actual_labor_cost: Decimal::ZERO,
                actual_overhead_cost: Decimal::ZERO,
                actual_outside_cost: Decimal::ZERO,
                actual_scrap_cost: Decimal::ZERO,
                priority: "normal".into(),
                is_rush: false,
                components: Vec::new(),
                ownership: ExecutionOwnership::ExternalErp {
                    system: "SAP-S4".into(),
                    external_order_id: "AUFNR-100042".into(),
                    suppress_local_gl: true,
                },
            },
        )?;
        Ok(())
    })
    .unwrap();

    let mut ops = setup_two_op_engine(Some(Decimal::from(5)), false);
    let wo_id = create_released_wo(
        &mut ops,
        &db,
        &actor,
        "WO-EXT-1",
        10,
        ExecutionOwnership::ExternalErp {
            system: "SAP-S4".into(),
            external_order_id: "AUFNR-100042".into(),
            suppress_local_gl: true,
        },
    );
    let conf = ops
        .confirm_operation(
            &db,
            &actor,
            &wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: Decimal::from(30),
                actual_run_minutes: Decimal::from(60),
                actual_labor_minutes: Decimal::from(90),
                actual_machine_minutes: Decimal::from(60),
                good_qty: Decimal::from(6),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                scrap_category: None,
                scrap_reason_code: None,
                confirmed_at: d(2026, 6, 2),
            },
        )
        .unwrap();
    // External ERP GL suppression skips local journals while preserving WIP analytics.
    assert!(conf.journal_entries.is_empty());
    assert_eq!(conf.order.wip_labor_cost, Decimal::from(90));
    assert_eq!(conf.order.wip_machine_cost, Decimal::from(40));

    ops.transfer_operation_qty(
        &db,
        &actor,
        &wo_id,
        OperationTransferInput {
            from_seq: 10,
            to_seq: Some(20),
            qty: Decimal::from(5),
            transferred_at: d(2026, 6, 2),
            gate_open: true,
            lot_id: None,
            note: None,
        },
    )
    .unwrap();

    // list_work_orders exposes enriched per-operation snapshots including inspection_plan_id & send-ahead.
    let listed = list_work_orders(
        &db,
        OpsCaller {
            actor: &actor,
            is_agent: false,
        },
        &ListWorkOrdersQuery {
            company: Some("US01".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let wo_row = &listed["work_orders"][0];
    let op_snaps = wo_row["operations"].as_array().unwrap();
    assert_eq!(op_snaps.len(), 2);
    assert_eq!(op_snaps[0]["seq"], 10);
    assert_eq!(op_snaps[0]["confirmed_good_qty"], "6");
    assert_eq!(op_snaps[0]["released_to_next_qty"], "5");
    assert_eq!(op_snaps[0]["unreleased_good_qty"], "1");
    assert_eq!(op_snaps[0]["min_send_ahead"], "5");
    assert_eq!(op_snaps[0]["inspection_plan_id"], "INSP-HUB-10");
    assert_eq!(op_snaps[1]["seq"], 20);
    assert_eq!(op_snaps[1]["input_available_qty"], "5");
}

#[path = "../../../proofs/model.rs"]
mod model;

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LeanOpSlot {
    seq: u32,
    min_send_ahead: u64,
    good: u64,
    scrap: u64,
    released: u64,
    gate_open: bool,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum LeanShopAction {
    #[serde(rename_all = "camelCase")]
    Confirm {
        idx: usize,
        good: u64,
        scrap: u64,
        auto_release: bool,
    },
    #[serde(rename_all = "camelCase")]
    SetHold { idx: usize, open_flag: bool },
    Transfer { idx: usize, qty: u64 },
    Remake { qty: u64 },
    ScrapAndRemake { idx: usize, qty: u64 },
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LeanShopObservation {
    action: LeanShopAction,
    outcome: String,
    lot_supply: u64,
    ops: Vec<LeanOpSlot>,
    finished: u64,
    total_scrap: u64,
    in_process: u64,
    awaiting_transfer: u64,
}

#[derive(Debug, serde::Deserialize)]
struct LeanShopScenario {
    name: String,
    planned: i64,
    specs: Vec<(u32, u64)>,
    steps: Vec<LeanShopObservation>,
}

fn setup_chain_engine(specs: &[(u32, u64)]) -> OpsEngine {
    let mut engine = OpsEngine::new("shop-floor-lean");
    let cal = BusinessCalendar::standard_mon_fri("STD");
    let mut operations = Vec::with_capacity(specs.len());
    for &(seq, min_send_ahead) in specs {
        let wc_id = format!("WC-{seq}");
        engine
            .register_work_center(WorkCenter::new(
                wc_id.as_str(),
                "P100",
                format!("Step {seq}"),
                WorkCenterKind::Cnc,
                480,
                Decimal::from(60),
                Decimal::from(40),
                cal.clone(),
            ))
            .unwrap();
        operations.push(RoutingOperation {
            seq,
            work_center_id: WorkCenterId::new(wc_id),
            description: format!("Operation {seq}"),
            setup_minutes: Decimal::from(10),
            run_minutes_per_unit: Decimal::from(5),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
            min_send_ahead: if min_send_ahead > 0 {
                Some(Decimal::from(min_send_ahead))
            } else {
                None
            },
            auto_release_on_confirm: false,
        });
    }
    engine
        .register_routing(Routing {
            id: RoutingId::new("RTG-FLOW"),
            part_id: PartId::new("HUB-100"),
            revision: Revision::new("A"),
            plant: PlantId::new("P100"),
            operations,
        })
        .unwrap();
    engine
}

fn verify_shop_observation(
    engine: &OpsEngine,
    wo_id: &WorkOrderId,
    gate_overrides: &BTreeMap<u32, bool>,
    pure_supply: u64,
    pure_slots: &[bomcad_ops::OpFlowSlot],
    obs: &LeanShopObservation,
    label: &str,
) {
    use bomcad_ops::op_flow::OP_FLOW_SCALE;

    let order = engine.work_order(wo_id).unwrap();
    let (lot_supply, slots) = engine.build_op_flow_slots(order, gate_overrides).unwrap();
    assert_eq!(lot_supply, pure_supply, "{label}: engine vs pure supply");
    assert_eq!(slots, pure_slots, "{label}: engine vs pure slots");
    let mut check_avail = lot_supply;
    for s in &slots {
        assert!(
            s.confirmed_good + s.confirmed_scrap <= check_avail
                && s.released_to_next <= s.confirmed_good,
            "{label}: slot invariant violated on op {}",
            s.seq
        );
        check_avail = s.released_to_next;
    }
    assert_eq!(lot_supply, obs.lot_supply * OP_FLOW_SCALE, "{label}: lot_supply");
    assert_eq!(slots.len(), obs.ops.len(), "{label}: op count");

    let mut total_scrap = 0u64;
    let mut in_process = 0u64;
    let mut awaiting = 0u64;
    let mut avail = lot_supply;
    for (slot, expected) in slots.iter().zip(&obs.ops) {
        assert_eq!(slot.seq, expected.seq, "{label}: seq");
        assert_eq!(
            slot.min_send_ahead,
            expected.min_send_ahead * OP_FLOW_SCALE,
            "{label}: min_send_ahead op {}",
            slot.seq
        );
        assert_eq!(
            slot.confirmed_good,
            expected.good * OP_FLOW_SCALE,
            "{label}: good op {}",
            slot.seq
        );
        assert_eq!(
            slot.confirmed_scrap,
            expected.scrap * OP_FLOW_SCALE,
            "{label}: scrap op {}",
            slot.seq
        );
        assert_eq!(
            slot.released_to_next,
            expected.released * OP_FLOW_SCALE,
            "{label}: released op {}",
            slot.seq
        );
        assert_eq!(
            slot.inspection_open, expected.gate_open,
            "{label}: gate op {}",
            slot.seq
        );
        total_scrap += slot.confirmed_scrap;
        in_process += avail - (slot.confirmed_good + slot.confirmed_scrap);
        awaiting += slot.confirmed_good - slot.released_to_next;
        avail = slot.released_to_next;
    }
    let finished = avail;
    assert_eq!(finished, obs.finished * OP_FLOW_SCALE, "{label}: finished");
    assert_eq!(total_scrap, obs.total_scrap * OP_FLOW_SCALE, "{label}: total_scrap");
    assert_eq!(in_process, obs.in_process * OP_FLOW_SCALE, "{label}: in_process");
    assert_eq!(
        awaiting,
        obs.awaiting_transfer * OP_FLOW_SCALE,
        "{label}: awaiting_transfer"
    );
    assert_eq!(finished + total_scrap + in_process + awaiting, lot_supply, "{label}: partition");
}

#[test]
#[ignore = "runs the Lean shop-floor model on demand"]
fn shop_floor_agrees_with_lean() {
    use bomcad_ops::op_flow::{
        OP_FLOW_SCALE, OpFlowSlot, apply_confirm, apply_remake, apply_transfer, input_available,
    };

    let mut total_steps = 0usize;
    let mut payload: serde_json::Value = serde_json::from_str(&model::run("ShopFloor")).unwrap();
    let scenarios: Vec<LeanShopScenario> =
        serde_json::from_value(payload["scenarios"].take()).unwrap();
    for scenario in scenarios {
        let mut engine = setup_chain_engine(&scenario.specs);
        let store = InMemoryEventStore::new();
        let admin = Actor::system_admin("lead");
        let wo_id = create_released_wo(
            &mut engine,
            &store,
            &admin,
            &format!("WO-LEAN-{}", scenario.name),
            scenario.planned,
            ExecutionOwnership::Native,
        );

        let mut gate_overrides: BTreeMap<u32, bool> = BTreeMap::new();
        let mut pure_supply: u64 = (scenario.planned as u64) * OP_FLOW_SCALE;
        let mut pure_slots: Vec<OpFlowSlot> = scenario
            .specs
            .iter()
            .map(|&(seq, min_b)| OpFlowSlot {
                seq,
                min_send_ahead: min_b * OP_FLOW_SCALE,
                confirmed_good: 0,
                confirmed_scrap: 0,
                released_to_next: 0,
                inspection_open: true,
            })
            .collect();

        for (step_idx, obs) in scenario.steps.iter().enumerate() {
            let label = format!("{} step {}", scenario.name, step_idx);
            let before = store.latest_seq().unwrap();

            let (engine_ok, pure_ok) = match &obs.action {
                LeanShopAction::Confirm {
                    idx,
                    good,
                    scrap,
                    auto_release,
                } => {
                    let seq = scenario.specs[*idx].0;
                    let engine_res = engine.confirm_operation(
                        &store,
                        &admin,
                        &wo_id,
                        OperationConfirmationInput {
                            seq,
                            actual_setup_minutes: Decimal::ZERO,
                            actual_run_minutes: Decimal::from((good + scrap) * 5),
                            actual_labor_minutes: Decimal::from((good + scrap) * 5),
                            actual_machine_minutes: Decimal::from((good + scrap) * 5),
                            good_qty: Decimal::from(*good),
                            scrap_qty: Decimal::from(*scrap),
                            scrap_reason: if *scrap > 0 { Some("Scrap".into()) } else { None },
                            scrap_category: if *scrap > 0 {
                                Some(ScrapCategory::DimensionalOot)
                            } else {
                                None
                            },
                            scrap_reason_code: None,
                            confirmed_at: d(2026, 6, 2),
                        },
                    );
                    let avail = input_available(pure_supply, &pure_slots, *idx).unwrap();
                    let pure_res = apply_confirm(
                        pure_slots[*idx],
                        avail,
                        good * OP_FLOW_SCALE,
                        scrap * OP_FLOW_SCALE,
                        *auto_release,
                    );
                    if let Ok(next) = pure_res {
                        pure_slots[*idx] = next.slot();
                    }
                    (engine_res.is_ok(), pure_res.is_ok())
                }
                LeanShopAction::SetHold { idx, open_flag } => {
                    let seq = scenario.specs[*idx].0;
                    gate_overrides.insert(seq, *open_flag);
                    pure_slots[*idx].inspection_open = *open_flag;
                    (true, true)
                }
                LeanShopAction::Transfer { idx, qty } => {
                    let from_seq = scenario.specs[*idx].0;
                    let to_seq = scenario.specs.get(idx + 1).map(|s| s.0);
                    let gate_open = gate_overrides.get(&from_seq).copied().unwrap_or(true);
                    let engine_res = engine.transfer_operation_qty(
                        &store,
                        &admin,
                        &wo_id,
                        OperationTransferInput {
                            from_seq,
                            to_seq,
                            qty: Decimal::from(*qty),
                            transferred_at: d(2026, 6, 2),
                            gate_open,
                            lot_id: None,
                            note: None,
                        },
                    );
                    let avail = input_available(pure_supply, &pure_slots, *idx).unwrap();
                    let pure_res = apply_transfer(pure_slots[*idx], avail, qty * OP_FLOW_SCALE);
                    if let Ok(next) = pure_res {
                        pure_slots[*idx] = next.slot();
                    }
                    (engine_res.is_ok(), pure_res.is_ok())
                }
                LeanShopAction::Remake { qty } => {
                    let pure_res = apply_remake(pure_supply, qty * OP_FLOW_SCALE);
                    if let Ok(next) = pure_res {
                        pure_supply = next.lot_supply();
                    }
                    (pure_res.is_ok(), pure_res.is_ok())
                }
                LeanShopAction::ScrapAndRemake { idx, qty } => {
                    let seq = scenario.specs[*idx].0;
                    let engine_res = engine.record_scrap_and_remake(
                        &store,
                        &admin,
                        &wo_id,
                        &BTreeMap::new(),
                        ScrapAndRemakeInput {
                            seq,
                            scrap_qty: Decimal::from(*qty),
                            reason: "Scrap and remake".into(),
                            scrap_category: Some(ScrapCategory::ToolBreakageChatter),
                            scrap_reason_code: None,
                            scrap_date: d(2026, 6, 3),
                            replacement_materials: Vec::new(),
                            accrued_unit_wip_cost_override: None,
                        },
                    );
                    let avail = input_available(pure_supply, &pure_slots, *idx).unwrap();
                    let pure_res = apply_confirm(
                        pure_slots[*idx],
                        avail,
                        0,
                        qty * OP_FLOW_SCALE,
                        false,
                    )
                    .and_then(|slot| {
                        apply_remake(pure_supply, qty * OP_FLOW_SCALE).map(|sup| (slot, sup))
                    });
                    if let Ok((next_slot, next_sup)) = pure_res {
                        pure_slots[*idx] = next_slot.slot();
                        pure_supply = next_sup.lot_supply();
                    }
                    (engine_res.is_ok(), pure_res.is_ok())
                }
            };

            let after = store.latest_seq().unwrap();
            match obs.outcome.as_str() {
                "accepted" => {
                    assert!(engine_ok && pure_ok, "{label}: expected accepted ({obs:?})");
                }
                "rejected" => {
                    assert!(!engine_ok && !pure_ok, "{label}: expected rejected ({obs:?})");
                    assert_eq!(after, before, "{label}: rejected action wrote events");
                }
                other => panic!("{label}: unknown outcome '{other}'"),
            }

            verify_shop_observation(
                &engine,
                &wo_id,
                &gate_overrides,
                pure_supply,
                &pure_slots,
                obs,
                &label,
            );
            total_steps += 1;
        }

        // Replay the entire event log into a fresh OpsEngine and verify state matches Lean.
        let mut replayed = setup_chain_engine(&scenario.specs);
        replayed.replay_orders_from_store(&store, None).unwrap();
        verify_shop_observation(
            &replayed,
            &wo_id,
            &gate_overrides,
            pure_supply,
            &pure_slots,
            scenario.steps.last().unwrap(),
            &format!("{} replay", scenario.name),
        );
    }
    assert!(total_steps > 0);
    println!("Compared {total_steps} shop-floor operation steps with Lean");
}
