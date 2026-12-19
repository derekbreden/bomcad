//! End-to-end service tests for discrete MES: concurrent multi-op clocking,
//! partial confirm vs. transfer with QA NCR gate lock & MRB unlock, OEE + breakdown bridge,
//! genealogy bind/freeze, machine-event ingress, and External-ERP outbox + suppress_local_gl.

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, EventFilter, EventStore, LotId, PartId, PlantId, Revision,
    SerialNo, StorageLocation, Unit,
};
use bomcad_ledger::inventory_service::FlexDec;
use bomcad_maintenance::service::{ListBreakdownsQuery, MaintenanceCaller, list_breakdowns};
use bomcad_master::{
    BusinessProfile, CompanyRecord, ItemKind, ItemRecord, MasterStore, RoutingOpRecord,
    RoutingRecord, WorkCenterRecord, WorkOrderComponentRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mes::service::{
    AckOutboxRequest, BindGenealogyRequest, CreateStationRequest, DispatchStationRequest,
    ExternalComponentInput, ExternalRoutingOpInput, FreezeGenealogyRequest, GetOeeQuery,
    ListExternalOutboxQuery, ListGatesQuery, ListGenealogyQuery, ListMesExecutionsQuery,
    ListReasonsQuery, ListStationsQuery, MesCaller, MesClockRequest, MesTransferRequest,
    RecordMachineEventRequest, RecordQaMeasureRequest, StationSessionRequest, UnlockQaGateRequest,
    UpsertExternalOrderRequest, ack_external_outbox, bind_genealogy, create_station,
    dispatch_station_work, freeze_genealogy, get_oee, list_executions, list_external_outbox,
    list_gates, list_genealogy, list_reasons, list_stations, record_clock, record_machine_event,
    record_qa_measure, record_transfer, station_session, unlock_qa_gate, upsert_external_order,
};
use bomcad_mes::{
    ChildLotOrSerial, ClockAction, CompleteOperationInput, DispatchPriority, DowntimeCategory,
    MachineEventState, PauseOperationInput, ResumeOperationInput, ScrapCategory, StartRunInput,
    StartSetupInput, StationId, caliper_measurement_mm,
};
use bomcad_ops::{WorkCenterId, WorkOrderId};
use bomcad_platform_db::TenantDb;
use bomcad_quality::service::{
    CharacteristicInput, CreatePlanBody, DispositionNcrBody, FlexDecimal, QualityCaller,
    create_plan, disposition_ncr,
};
use bomcad_quality::{InspectionPlanId, NcrId};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn ts(y: i32, m: u32, day: u32, h: u32, min: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, day, h, min, 0).unwrap()
}

fn seed_shop_db() -> (TenantDb, Actor) {
    let db = TenantDb::open_in_memory().unwrap();
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("P100");
    let admin = Actor::system_admin("shop-lead");

    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(
            tx,
            &CompanyRecord {
                company_code: co.clone(),
                legal_name: "Precision Spindle Co".into(),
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
        for (id, code, name) in [
            ("WC-MILL-1", "MILL1", "5-Axis CNC Mill"),
            ("WC-ASSY-1", "ASSY1", "Final Assembly Cell"),
        ] {
            MasterStore::create(
                tx,
                &WorkCenterRecord {
                    id: id.into(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    code: code.into(),
                    name: name.into(),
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
        }
        for (id, kind) in [
            ("SPINDLE-500", ItemKind::Manufactured),
            ("BEARING-6204", ItemKind::Purchased),
        ] {
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new(id),
                    company: co.clone(),
                    sku: id.into(),
                    name: id.into(),
                    description: id.into(),
                    kind,
                    base_unit: Unit::Ea,
                    uom_conversions: Vec::new(),
                    standard_unit_cost_6dp: Decimal::from(25),
                    default_sell_price: Decimal::from(120),
                    revenue_account: None,
                    cogs_account: None,
                    inventory_account: None,
                    service_tax_category: None,
                    cad_part_id: None,
                    cad_file: None,
                    cad_digest: None,
                    min_remaining_shelf_life_days: None,
                    total_shelf_life_days: None,
                    valuation_method: None,
                    plant_mrp: BTreeMap::new(),
                    revision: Some(Revision::new("A")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;
        }
        MasterStore::create(
            tx,
            &RoutingRecord {
                id: "RTG-SPINDLE".into(),
                company: co.clone(),
                plant_id: plant.clone(),
                item_id: PartId::new("SPINDLE-500"),
                revision: Revision::new("A"),
                ops: vec![
                    RoutingOpRecord {
                        op_seq: 10,
                        name: "CNC Bore & Face".into(),
                        work_center_id: "WC-MILL-1".into(),
                        setup_minutes: Decimal::from(20),
                        run_minutes_per_unit: Decimal::from(10),
                        is_outside_process: false,
                        subcontract_vendor_id: None,
                        outside_min_lot_charge: None,
                        outside_per_unit_charge: None,
                        inspection_plan_id: Some("PLAN-BORE-10".into()),
                        min_send_ahead: Some(Decimal::from(4)),
                        auto_release_on_confirm: false,
                    },
                    RoutingOpRecord {
                        op_seq: 20,
                        name: "Press Bearings & Balance".into(),
                        work_center_id: "WC-ASSY-1".into(),
                        setup_minutes: Decimal::from(10),
                        run_minutes_per_unit: Decimal::from(10),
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
                id: "WO-SHOP-1".into(),
                company: co.clone(),
                plant_id: plant.clone(),
                item_id: PartId::new("SPINDLE-500"),
                revision: Revision::new("A"),
                qty_ordered: Decimal::from(10),
                qty_completed: Decimal::ZERO,
                qty_scrapped: Decimal::ZERO,
                qty_remake: Decimal::ZERO,
                sales_order_id: None,
                wbs_id: None,
                bom_id: None,
                routing_id: Some("RTG-SPINDLE".into()),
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
                components: vec![WorkOrderComponentRecord {
                    part_id: PartId::new("BEARING-6204"),
                    description: "6204 Ceramic Bearing".into(),
                    qty_required: Decimal::from(10),
                    qty_issued: Decimal::ZERO,
                    qty_fixed: Decimal::ZERO,
                    unit: Unit::Ea,
                }],
                ownership: bomcad_master::ExecutionOwnership::Native,
            },
        )?;
        Ok(())
    })
    .unwrap();

    let qcaller = QualityCaller {
        actor: admin.clone(),
        user_id: "shop-lead".into(),
        display_name: "Shop Lead".into(),
        is_agent: false,
    };
    create_plan(
        &db,
        &qcaller,
        CreatePlanBody {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            plan_id: Some("PLAN-BORE-10".into()),
            part_id: "SPINDLE-500".into(),
            revision: "A".into(),
            stage: Some("in_process".into()),
            title: Some("Spindle Bore Inspection".into()),
            characteristics: vec![CharacteristicInput {
                id: "BORE-ID".into(),
                label: Some("Bearing Bore Diameter".into()),
                kind: None,
                nominal_mm: Some(FlexDecimal::Str("47".into())),
                tol_plus_mm: Some(FlexDecimal::Str("0.05".into())),
                tol_minus_mm: Some(FlexDecimal::Str("0.05".into())),
                lower_tol: None,
                unit: Some("mm".into()),
                critical: true,
                measurement_method: Some("Bore gauge".into()),
                datum_refs: Vec::new(),
                drawing_zone: None,
            }],
            required_digital_checks: Vec::new(),
            atex_certificate_ref: None,
            import_from_drawing_file_id: None,
        },
    )
    .unwrap();

    (db, admin)
}

#[test]
fn stations_concurrent_ops_qa_gate_transfer_oee_breakdown_and_genealogy() {
    let (db, admin) = seed_shop_db();
    let caller = MesCaller {
        actor: &admin,
        is_agent: false,
    };

    // 1. Register two stations, log in, and dispatch both operations of WO-SHOP-1.
    for (st_id, wc_id, name) in [
        ("ST-MILL-1", "WC-MILL-1", "Haas Mill Kiosk"),
        ("ST-ASSY-1", "WC-ASSY-1", "Assembly Kiosk"),
    ] {
        create_station(
            &db,
            caller,
            CreateStationRequest {
                company: Some("US01".into()),
                plant: Some("P100".into()),
                station_id: StationId::new(st_id),
                work_center_id: WorkCenterId::new(wc_id),
                display_name: name.into(),
                touch_kiosk_mode: true,
            },
        )
        .unwrap();
        station_session(
            &db,
            caller,
            st_id,
            StationSessionRequest {
                company: Some("US01".into()),
                action: "login".into(),
                timestamp: Some(ts(2026, 6, 1, 7, 55)),
            },
        )
        .unwrap();
    }
    dispatch_station_work(
        &db,
        caller,
        "ST-MILL-1",
        DispatchStationRequest {
            company: Some("US01".into()),
            work_order_id: WorkOrderId::new("WO-SHOP-1"),
            routing_step_seq: 10,
            priority: DispatchPriority::High,
            scene_mesh_filename: Some("spindle.mesh".into()),
            highlight_solids: vec!["housing".into()],
            fit_overlay_targets: Vec::new(),
        },
    )
    .unwrap();
    let listed_stations = list_stations(&db, caller, &ListStationsQuery::default()).unwrap();
    assert_eq!(listed_stations["stations"].as_array().unwrap().len(), 2);

    // 2. Clock Op 10: setup 20m -> run -> breakdown pause (bridges to Maintenance!) -> resume -> complete (5 good, 1 scrap).
    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::StartSetup(StartSetupInput {
                station_id: StationId::new("ST-MILL-1"),
                work_order_id: WorkOrderId::new("WO-SHOP-1"),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 6, 1, 8, 0),
                machine_ratio: None,
            }),
        },
    )
    .unwrap();
    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::StartRun(StartRunInput {
                station_id: StationId::new("ST-MILL-1"),
                work_order_id: WorkOrderId::new("WO-SHOP-1"),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 6, 1, 8, 20),
                machine_ratio: None,
            }),
        },
    )
    .unwrap();
    let pause_out = record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::Pause(PauseOperationInput {
                work_order_id: WorkOrderId::new("WO-SHOP-1"),
                routing_step_seq: 10,
                parent_serial: None,
                paused_at: ts(2026, 6, 1, 8, 50),
                reason: "Coolant pump seal failure".into(),
                category: DowntimeCategory::EquipmentBreakdown,
                reason_code: Some("DT-BREAKDOWN".into()),
                report_breakdown: true,
            }),
        },
    )
    .unwrap();
    assert!(pause_out.data["maintenance_breakdown"].is_object());
    let bds = list_breakdowns(
        &db,
        MaintenanceCaller {
            actor: &admin,
            is_agent: false,
        },
        &ListBreakdownsQuery {
            company: Some("US01".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(bds["breakdowns"].as_array().unwrap().len(), 1);

    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::Resume(ResumeOperationInput {
                work_order_id: WorkOrderId::new("WO-SHOP-1"),
                routing_step_seq: 10,
                parent_serial: None,
                resumed_at: ts(2026, 6, 1, 9, 10),
            }),
        },
    )
    .unwrap();
    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: Some("Chatter on bore".into()),
            scrap_category: Some(ScrapCategory::ToolBreakageChatter),
            scrap_reason_code: Some("SCR-TOOL".into()),
            station_name: None,
            clock: ClockAction::CompleteOperation(CompleteOperationInput {
                work_order_id: WorkOrderId::new("WO-SHOP-1"),
                routing_step_seq: 10,
                parent_serial: None,
                completed_at: ts(2026, 6, 1, 10, 0),
                good_qty: Decimal::from(5),
                scrap_qty: Decimal::ONE,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: Some(ScrapCategory::ToolBreakageChatter),
                scrap_reason_code: Some("SCR-TOOL".into()),
            }),
        },
    )
    .unwrap();

    // 3. Out-of-tolerance QA measurement at Op 10 -> opens NCR + locks gate + blocks transfer!
    let qa_fail = record_qa_measure(
        &db,
        caller,
        RecordQaMeasureRequest {
            company: Some("US01".into()),
            inspection_id: Some("INSP-FAIL-1".into()),
            station_id: StationId::new("ST-MILL-1"),
            work_order_id: WorkOrderId::new("WO-SHOP-1"),
            routing_step_seq: 10,
            next_step_seq: Some(20),
            plan_id: InspectionPlanId::new("PLAN-BORE-10"),
            parent_serial: None,
            lot_id: None,
            measured_at: Some(ts(2026, 6, 1, 10, 5)),
            storage_location: Some(StorageLocation::new("MAIN")),
            affected_qty: Some(FlexDec::Str("1".into())),
            git_commit: None,
            measurements: vec![caliper_measurement_mm(
                "BORE-ID",
                1,
                Decimal::new(4725, 2), // 47.25mm exceeds 47.05mm upper limit
                "BG-01",
            )],
            digital_checks: Vec::new(),
            fail_severity: None,
            ncr_id_override: None,
        },
    )
    .unwrap();
    let ncr_id = qa_fail.data["ncr"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        qa_fail.data["quarantine_intent"]["sap_movement_code"],
        "322"
    );

    let gates = list_gates(
        &db,
        caller,
        &ListGatesQuery {
            company: Some("US01".into()),
            work_order_id: Some("WO-SHOP-1".into()),
            blocked_only: Some(true),
        },
    )
    .unwrap();
    assert_eq!(gates["gates"].as_array().unwrap().len(), 1);

    // Transfer is blocked while NCR holds the gate.
    let blocked_tr = record_transfer(
        &db,
        caller,
        MesTransferRequest {
            company: Some("US01".into()),
            work_order_id: WorkOrderId::new("WO-SHOP-1"),
            from_seq: 10,
            to_seq: Some(20),
            qty: FlexDec::Str("4".into()),
            parent_serial: None,
            transferred_at: Some(d(2026, 6, 1)),
            lot_id: None,
            note: None,
        },
    )
    .unwrap_err();
    assert!(blocked_tr.to_string().contains("quality inspection"));

    // 4. QA MRB disposition UseAsIs -> unlock gate -> transfer 4 units -> start concurrent Op 20.
    let qcaller = QualityCaller {
        actor: admin.clone(),
        user_id: "shop-lead".into(),
        display_name: "Shop Lead".into(),
        is_agent: false,
    };
    disposition_ncr(
        &db,
        &qcaller,
        &[],
        &ncr_id,
        DispositionNcrBody {
            company: Some("US01".into()),
            disposition: "use_as_is".into(),
            rationale: Some("Engineering waiver approved".into()),
            concession_approver: Some("chief-eng".into()),
            rework_routing_id: None,
            vendor_rma_ref: None,
            decided_at: Some("2026-06-01".into()),
        },
    )
    .unwrap();
    unlock_qa_gate(
        &db,
        caller,
        UnlockQaGateRequest {
            company: Some("US01".into()),
            work_order_id: WorkOrderId::new("WO-SHOP-1"),
            routing_step_seq: 10,
            parent_serial: None,
            ncr_id: NcrId::new(&ncr_id),
            unlocked_at: Some(ts(2026, 6, 1, 10, 15)),
        },
    )
    .unwrap();
    let tr_ok = record_transfer(
        &db,
        caller,
        MesTransferRequest {
            company: Some("US01".into()),
            work_order_id: WorkOrderId::new("WO-SHOP-1"),
            from_seq: 10,
            to_seq: Some(20),
            qty: FlexDec::Str("4".into()),
            parent_serial: None,
            transferred_at: Some(d(2026, 6, 1)),
            lot_id: None,
            note: Some("First 4 spindles cleared".into()),
        },
    )
    .unwrap();
    assert_eq!(tr_ok.data["released_to_next_qty"], "4");

    // Start Op 20 concurrently on ST-ASSY-1 and complete 4 good -> both ops coexist cleanly.
    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::StartRun(StartRunInput {
                station_id: StationId::new("ST-ASSY-1"),
                work_order_id: WorkOrderId::new("WO-SHOP-1"),
                routing_step_seq: 20,
                parent_serial: None,
                started_at: ts(2026, 6, 1, 10, 20),
                machine_ratio: None,
            }),
        },
    )
    .unwrap();
    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::CompleteOperation(CompleteOperationInput {
                work_order_id: WorkOrderId::new("WO-SHOP-1"),
                routing_step_seq: 20,
                parent_serial: None,
                completed_at: ts(2026, 6, 1, 11, 0),
                good_qty: Decimal::from(4),
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            }),
        },
    )
    .unwrap();

    let execs = list_executions(
        &db,
        caller,
        &ListMesExecutionsQuery {
            company: Some("US01".into()),
            work_order_id: Some("WO-SHOP-1".into()),
        },
    )
    .unwrap();
    let arr = execs["executions"].as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["execution_id"], "WO-SHOP-1:10");
    assert_eq!(arr[0]["released_to_next_qty"], "4");
    assert_eq!(arr[1]["execution_id"], "WO-SHOP-1:20");

    // 5. Genealogy bind + freeze As-Built.
    bind_genealogy(
        &db,
        caller,
        BindGenealogyRequest {
            company: Some("US01".into()),
            work_order_id: WorkOrderId::new("WO-SHOP-1"),
            parent_serial: SerialNo::new("SN-SPINDLE-001"),
            component_part: PartId::new("BEARING-6204"),
            child_lot_or_serial: ChildLotOrSerial::lot_and_serial("LOT-BRG-9", "BRG-SN-001"),
            qty: FlexDec::Str("1".into()),
            unit: Some("ea".into()),
            solid_name: "front_bearing".into(),
            revision: None,
            description: None,
            station_id: Some(StationId::new("ST-ASSY-1")),
            routing_step_seq: Some(20),
            firmware_version: None,
            calibration_cert: None,
            is_wear_part: true,
            recommended_service_hours: Some(5000),
            bound_at: Some(ts(2026, 6, 1, 10, 45)),
        },
    )
    .unwrap();
    freeze_genealogy(
        &db,
        caller,
        FreezeGenealogyRequest {
            company: Some("US01".into()),
            work_order_id: WorkOrderId::new("WO-SHOP-1"),
            parent_serial: SerialNo::new("SN-SPINDLE-001"),
            parent_lot_id: Some(LotId::new("LOT-SP-01")),
            root_node_id: Some("root".into()),
            root_solid_names: vec!["housing".into()],
            assembly_description: Some("Spindle Unit 001".into()),
            completed_at: Some(ts(2026, 6, 1, 11, 5)),
        },
    )
    .unwrap();
    let genealogy = list_genealogy(
        &db,
        caller,
        &ListGenealogyQuery {
            company: Some("US01".into()),
            work_order_id: Some("WO-SHOP-1".into()),
            parent_serial: Some("SN-SPINDLE-001".into()),
        },
    )
    .unwrap();
    assert_eq!(genealogy["links"].as_array().unwrap().len(), 1);
    assert_eq!(genealogy["frozen_as_built"].as_array().unwrap().len(), 1);

    // 6. Reasons catalog, idempotent machine event ingress, and OEE calculation.
    let reasons = list_reasons(&db, caller, &ListReasonsQuery::default()).unwrap();
    assert!(!reasons["catalog"]["unplanned_downtime"].as_array().unwrap().is_empty());

    let me1 = record_machine_event(
        &db,
        caller,
        RecordMachineEventRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            event_key: "MTCONN-001".into(),
            work_center_id: WorkCenterId::new("WC-MILL-1"),
            station_id: Some(StationId::new("ST-MILL-1")),
            work_order_id: None,
            routing_step_seq: None,
            state: MachineEventState::Alarm,
            recorded_at: Some(ts(2026, 6, 1, 12, 0)),
            duration_seconds: 600,
            cycle_count: None,
            alarm_code: Some("ALM-401".into()),
            alarm_message: Some("Servo overtemp".into()),
        },
    )
    .unwrap();
    assert_eq!(me1.data["idempotent_replay"], false);
    let me2 = record_machine_event(
        &db,
        caller,
        RecordMachineEventRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            event_key: "MTCONN-001".into(),
            work_center_id: WorkCenterId::new("WC-MILL-1"),
            station_id: Some(StationId::new("ST-MILL-1")),
            work_order_id: None,
            routing_step_seq: None,
            state: MachineEventState::Alarm,
            recorded_at: Some(ts(2026, 6, 1, 12, 0)),
            duration_seconds: 600,
            cycle_count: None,
            alarm_code: Some("ALM-401".into()),
            alarm_message: Some("Servo overtemp".into()),
        },
    )
    .unwrap();
    assert_eq!(me2.data["idempotent_replay"], true);

    let oee = get_oee(
        &db,
        caller,
        &GetOeeQuery {
            company: Some("US01".into()),
            work_center_id: Some("WC-MILL-1".into()),
            from: Some("2026-06-01".into()),
            to: Some("2026-06-01".into()),
        },
    )
    .unwrap();
    // WC-MILL-1: run=80m (30m + 50m), setup=20m, breakdown pause=20m, machine alarm=10m =>
    // unplanned_dt=50m, PPT=130m, A=80/130=61.54%, ideal=6*10=60m => P=60/80=75.00%, Q=5/6=83.33%.
    let dec = |v: &serde_json::Value| v.as_str().unwrap().parse::<Decimal>().unwrap();
    assert_eq!(dec(&oee["report"]["run_minutes"]), Decimal::from(80));
    assert_eq!(
        dec(&oee["report"]["unplanned_downtime_minutes"]),
        Decimal::from(50)
    );
    assert_eq!(
        dec(&oee["report"]["availability_pct"]),
        Decimal::new(6154, 2)
    );
    assert_eq!(
        dec(&oee["report"]["performance_pct"]),
        Decimal::from(75)
    );
    assert_eq!(
        dec(&oee["report"]["quality_pct"]),
        Decimal::new(8333, 2)
    );
    assert_eq!(dec(&oee["report"]["oee_pct"]), Decimal::new(3846, 2));
    assert!(!oee["report"]["six_big_losses"].as_array().unwrap().is_empty());
}

#[test]
fn external_erp_upsert_suppresses_local_gl_and_projects_ackable_outbox() {
    let (db, admin) = seed_shop_db();
    let caller = MesCaller {
        actor: &admin,
        is_agent: false,
    };

    let make_req = || UpsertExternalOrderRequest {
        company: Some("US01".into()),
        plant: Some("P100".into()),
        system: "SAP-S4".into(),
        external_order_id: "AUFNR-000100099".into(),
        work_order_id: None,
        suppress_local_gl: true,
        item_id: PartId::new("SPINDLE-500"),
        revision: Some(Revision::new("A")),
        qty_ordered: FlexDec::Str("6".into()),
        start_date: Some(d(2026, 6, 2)),
        due_date: Some(d(2026, 6, 8)),
        routing_id: None,
        operations: vec![
            ExternalRoutingOpInput {
                seq: 10,
                name: "CNC Rough".into(),
                work_center_id: "WC-MILL-1".into(),
                setup_minutes: Some(FlexDec::Str("15".into())),
                run_minutes_per_unit: Some(FlexDec::Str("10".into())),
                min_send_ahead: Some(FlexDec::Str("3".into())),
                auto_release_on_confirm: false,
                inspection_plan_id: Some("PLAN-BORE-10".into()),
            },
            ExternalRoutingOpInput {
                seq: 20,
                name: "Final Assy".into(),
                work_center_id: "WC-ASSY-1".into(),
                setup_minutes: Some(FlexDec::Str("5".into())),
                run_minutes_per_unit: Some(FlexDec::Str("5".into())),
                min_send_ahead: None,
                auto_release_on_confirm: false,
                inspection_plan_id: None,
            },
        ],
        components: vec![ExternalComponentInput {
            part_id: PartId::new("BEARING-6204"),
            description: Some("Ceramic Bearing".into()),
            qty_required: FlexDec::Str("6".into()),
            unit: Some("ea".into()),
            unit_standard_cost: Some(FlexDec::Str("25".into())),
        }],
        auto_release: true,
    };

    // Idempotent external order upsert.
    let first = upsert_external_order(&db, caller, make_req()).unwrap();
    assert_eq!(first.data["idempotent_replay"], false);
    let wo_id = first.data["work_order"]["id"].as_str().unwrap().to_string();
    let second = upsert_external_order(&db, caller, make_req()).unwrap();
    assert_eq!(second.data["idempotent_replay"], true);
    assert_eq!(second.data["work_order"]["id"], wo_id);

    // Run Op 10, pause (downtime), complete (confirmation), and transfer 3 units -> zero local GL journals!
    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::StartRun(StartRunInput {
                station_id: StationId::new("ST-EXT-1"),
                work_order_id: WorkOrderId::new(&wo_id),
                routing_step_seq: 10,
                parent_serial: None,
                started_at: ts(2026, 6, 2, 8, 0),
                machine_ratio: None,
            }),
        },
    )
    .unwrap();
    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::Pause(PauseOperationInput {
                work_order_id: WorkOrderId::new(&wo_id),
                routing_step_seq: 10,
                parent_serial: None,
                paused_at: ts(2026, 6, 2, 8, 20),
                reason: "Insert index".into(),
                category: DowntimeCategory::ToolingChange,
                reason_code: None,
                report_breakdown: false,
            }),
        },
    )
    .unwrap();
    record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::Resume(ResumeOperationInput {
                work_order_id: WorkOrderId::new(&wo_id),
                routing_step_seq: 10,
                parent_serial: None,
                resumed_at: ts(2026, 6, 2, 8, 25),
            }),
        },
    )
    .unwrap();
    let comp = record_clock(
        &db,
        caller,
        MesClockRequest {
            company: Some("US01".into()),
            plant: Some("P100".into()),
            scrap_reason: None,
            scrap_category: None,
            scrap_reason_code: None,
            station_name: None,
            clock: ClockAction::CompleteOperation(CompleteOperationInput {
                work_order_id: WorkOrderId::new(&wo_id),
                routing_step_seq: 10,
                parent_serial: None,
                completed_at: ts(2026, 6, 2, 9, 0),
                good_qty: Decimal::from(4),
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
                scrap_category: None,
                scrap_reason_code: None,
            }),
        },
    )
    .unwrap();
    assert!(comp.data["journal_entries"].as_array().unwrap().is_empty());

    // Confirm zero GL journal events were posted to the tenant store.
    let gl_events = db
        .query(&EventFilter {
            company: Some(CompanyCode::new("US01")),
            aggregate_type: Some("gl".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(gl_events.is_empty());

    record_transfer(
        &db,
        caller,
        MesTransferRequest {
            company: Some("US01".into()),
            work_order_id: WorkOrderId::new(&wo_id),
            from_seq: 10,
            to_seq: Some(20),
            qty: FlexDec::Str("3".into()),
            parent_serial: None,
            transferred_at: Some(d(2026, 6, 2)),
            lot_id: None,
            note: None,
        },
    )
    .unwrap();

    // Outbox deterministically surfaces downtime + confirmation + transfer events!
    let outbox = list_external_outbox(
        &db,
        caller,
        &ListExternalOutboxQuery {
            company: Some("US01".into()),
            system: Some("SAP-S4".into()),
            status: Some("pending".into()),
            limit: None,
        },
    )
    .unwrap();
    let events = outbox["events"].as_array().unwrap();
    assert_eq!(events.len(), 3);
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"downtime"));
    assert!(kinds.contains(&"confirmation"));
    assert!(kinds.contains(&"transfer"));

    // Nack then Ack the first outbox event and verify delivery status transitions cleanly.
    let first_id = events[0]["event_id"].as_str().unwrap().to_string();
    let nacked = ack_external_outbox(
        &db,
        caller,
        &first_id,
        AckOutboxRequest {
            company: Some("US01".into()),
            ack: false,
            error: Some("RFC timeout".into()),
        },
    )
    .unwrap();
    assert_eq!(nacked.data["event"]["status"], "nacked");
    assert_eq!(nacked.data["event"]["attempts"], 1);

    let acked = ack_external_outbox(
        &db,
        caller,
        &first_id,
        AckOutboxRequest {
            company: Some("US01".into()),
            ack: true,
            error: None,
        },
    )
    .unwrap();
    assert_eq!(acked.data["event"]["status"], "acked");
    assert_eq!(acked.data["event"]["attempts"], 2);

    let pending_after = list_external_outbox(
        &db,
        caller,
        &ListExternalOutboxQuery {
            company: Some("US01".into()),
            system: Some("SAP-S4".into()),
            status: Some("pending".into()),
            limit: None,
        },
    )
    .unwrap();
    assert_eq!(pending_after["events"].as_array().unwrap().len(), 2);
}
