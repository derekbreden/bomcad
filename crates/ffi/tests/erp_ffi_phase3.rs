//! Integration tests for Wave 10 SAP-veteran Native Mac FFI ops:
//! - `erp.part_360`: Material Master 360° (`MM03` + `CS03` + `CS15` Where-Used + `MATDOC` stock
//!   positions & FIFO layers + open POs/WOs/SOs + `MD04` summary + SAP anomalies + confined `.mesh`)
//! - `erp.journal`: Live `ACDOCA` universal journal replay + filters + balanced debit/credit legs
//!   + `OB52` 12-period FY2026 closed matrix & FY2027 P01 open status across `US01`, `DE01`, `MX01`
//! - `erp.copilot_decide`: Strict RBAC (`Role::Agent` -> `"forbidden"`, required human roles,
//!   human `buyer`/`admin` approve/reject/execute, SQLite WAL persistence across fresh `BCEngine`
//!   reloads, and idempotent execution rejecting double-execute with `"conflict"`).

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::path::Path;

use bomcad_configurator::{
    ConfigurationInput, ConfiguredQuoteEngine, QuoteStatus, volttrack_family,
};
use bomcad_copilots::{
    ApprovalQueue, CopilotKind, ProposalAction, ProposalRequest, ProposalSeverity,
};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompanyProfile, Currency, ErpOrigin, EventFilter,
    EventStore, FiscalPeriod, FxRate, JournalEntry, JournalLine, PartId, PlantId, PlantProfile,
    Qty, Revision, Role, SqliteWalServerStore, StorageLocation, Unit, VendorId, WbsId, accounts,
};
use bomcad_ffi::{BCEngine, bc_call, bc_engine_free, bc_engine_new, bc_free};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
    ValuationMethod,
};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
    ScheduledReceipt, SupplySource,
};
use bomcad_ops::{
    ComponentReservation, Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId,
    WorkCenterKind, WorkOrder, WorkOrderId, WorkOrderStatus,
};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder, Vendor};
use bomcad_sap_bridge::{
    B1CsvBundle, B1Extract, MaraRow, MarcRow, MardRow, OcrdRow, OitmRow, OitwRow, OrdrRow, Rdr1Row,
    S4CsvBundle, S4Extract, StkoRow, StpoRow,
};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tempfile::TempDir;

fn new_engine(cache_dir: &Path) -> *mut BCEngine {
    let options = CString::new(json!({ "cache_dir": cache_dir }).to_string()).unwrap();
    let engine = unsafe { bc_engine_new(options.as_ptr()) };
    assert!(!engine.is_null(), "bc_engine_new returned null");
    engine
}

fn call(engine: *mut BCEngine, req: Value) -> Value {
    let c_req = CString::new(req.to_string()).unwrap();
    let reply = unsafe { bc_call(engine, c_req.as_ptr()) };
    assert!(!reply.is_null(), "bc_call returned null");
    let text = unsafe { CStr::from_ptr(reply) }.to_str().unwrap().to_owned();
    unsafe { bc_free(reply) };
    serde_json::from_str(&text).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().unwrap()
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// Builds a fresh, isolated VoltTrack Motion Systems enterprise workspace in `root` (`TempDir`)
/// with real SQLite WAL `server.sqlite`, multi-layer FIFO `MATDOC` stock, balanced `ACDOCA`
/// postings, 12 closed FY2026 periods (`US01`, `DE01`, `MX01`) + open FY2027 P01, real watertight
/// `cad/vt-mcr-valid.mesh`, `parts.json`, open PO/WO/SO records, live MRP/APS `MD04`, live SAP
/// S/4 + B1 CSV extracts, and queued `copilot.proposed` events.
fn build_volttrack_phase3_workspace(root: &Path) {
    let state_dir = root.join("state");
    let cad_dir = root.join("cad");
    let sap_s4_dir = root.join("sap").join("s4");
    let sap_b1_dir = root.join("sap").join("b1");
    fs::create_dir_all(&state_dir).unwrap();
    fs::create_dir_all(&cad_dir).unwrap();
    fs::create_dir_all(&sap_s4_dir).unwrap();
    fs::create_dir_all(&sap_b1_dir).unwrap();

    // 1. Real watertight 3D `.mesh` for VT-MCR-600-ATEX via bomcad-configurator + bomcad-io.
    let (vt_model, vt_builder) = volttrack_family();
    let quote_engine = ConfiguredQuoteEngine::new();
    let valid_input = ConfigurationInput::new()
        .with("drum_diameter_mm", 600)
        .with("motor_frame", "IEC100")
        .with("bracket_profile", "Standard")
        .with("travel_length_m", 60)
        .with("voltage", "400V")
        .with("slip_ring_poles", 8)
        .with("atex_zone", "Zone1");
    let vt_quote = quote_engine
        .configure_and_verify(&vt_model, &vt_builder, &valid_input)
        .unwrap();
    assert_eq!(vt_quote.status, QuoteStatus::Verified);
    vt_quote
        .write_mesh_file(&cad_dir.join("vt-mcr-valid.mesh"))
        .unwrap();
    let solid_names: Vec<String> = vt_quote.scene.solids.iter().map(|s| s.name.clone()).collect();

    // Write `parts.json` matching VoltTrack catalog structure.
    let parts_json = json!({
        "schema": 1,
        "roots": ["VT-MCR-600-ATEX"],
        "parts": [
            {
                "id": "VT-MCR-600-ATEX",
                "name": "VoltTrack ATEX Motorized Cable Reel 600mm",
                "kind": "assembly",
                "unit": "ea",
                "models": [
                    {
                        "file": "cad/vt-mcr-valid.mesh",
                        "solids": solid_names
                    }
                ],
                "bom": [
                    { "part": "VT-MOTOR-IEC100", "quantity": 1, "unit": "ea" },
                    { "part": "VT-SLIPRING-8P", "quantity": 1, "unit": "ea" },
                    { "part": "VT-DRUM-600", "quantity": 1, "unit": "ea" },
                    { "part": "VT-CABLE-400V", "quantity": 60, "unit": "m" }
                ]
            },
            {
                "id": "VT-MOTOR-IEC100",
                "name": "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V",
                "kind": "bought",
                "unit": "ea",
                "buy": [
                    { "from": "NordDrive Industrial GmbH", "number": "ND-IEC100-EX", "price": 1280.0, "lead_days": 14 }
                ]
            },
            {
                "id": "VT-SLIPRING-8P",
                "name": "8-Pole 400A ATEX Rotary Slip Ring Assembly",
                "kind": "made",
                "unit": "ea",
                "bom": [
                    { "part": "VT-CU-BUSBAR", "quantity": 4, "unit": "m" }
                ]
            },
            {
                "id": "VT-DRUM-600",
                "name": "600mm Welded Steel Cable Spool Drum",
                "kind": "made",
                "unit": "ea"
            },
            {
                "id": "VT-CABLE-400V",
                "name": "400V Heavy-Duty Reeling Cable 4G16",
                "kind": "bought",
                "unit": "m"
            },
            {
                "id": "VT-CU-BUSBAR",
                "name": "C11000 Electrolytic Copper Busbar Profile",
                "kind": "bought",
                "unit": "m"
            }
        ]
    });
    fs::write(
        root.join("parts.json"),
        serde_json::to_string_pretty(&parts_json).unwrap(),
    )
    .unwrap();

    // 2. ACID SqliteWalServerStore with multi-entity MATDOC + ACDOCA + 12 closed FY2026 periods.
    let store = SqliteWalServerStore::open(root.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("volttrack-controller");
    let fin = FinanceEngine::new("volttrack-phase3-test");

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer("volttrack-phase3-test")
        .with_company_currency(CompanyCode::new("US01"), Currency::USD)
        .with_company_currency(CompanyCode::new("DE01"), Currency::EUR)
        .with_company_currency(CompanyCode::new("MX01"), Currency::MXN);
    policy.register_part(PartValuationConfig::new(
        "VT-MCR-600-ATEX",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "VT-MOTOR-IEC100",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));

    // US01 VT-MOTOR-IEC100 — two distinct FIFO layers (Jan @ $1,160 + Feb @ $1,180)
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW1",
            "VT-MOTOR-IEC100",
            Qty::new(dec("6"), Unit::Ea),
            dec("1160.00"),
            d(2026, 1, 15),
            "PO-US-2026-101",
        )
        .with_lot("LOT-M100-JAN"),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW1",
            "VT-MOTOR-IEC100",
            Qty::new(dec("8"), Unit::Ea),
            dec("1180.00"),
            d(2026, 2, 12),
            "PO-US-2026-102",
        )
        .with_lot("LOT-M100-FEB"),
    )
    .unwrap();

    // DE01 VT-MOTOR-IEC100 stock in EUR
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "DE01",
            "DE-01",
            "RAW1",
            "VT-MOTOR-IEC100",
            Qty::new(dec("5"), Unit::Ea),
            dec("1050.00"),
            d(2026, 3, 10),
            "PO-DE-2026-201",
        )
        .with_currency(Currency::EUR)
        .with_lot("LOT-M100-DE"),
    )
    .unwrap();

    // US01 VT-MCR-600-ATEX finished goods stock
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG1",
            "VT-MCR-600-ATEX",
            Qty::new(dec("3"), Unit::Ea),
            dec("3800.00"),
            d(2026, 4, 8),
            "WO-US-2026-001",
        )
        .with_lot("LOT-MCR600-FG01"),
    )
    .unwrap();

    // US01 supporting BOM component stock
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW1",
            "VT-DRUM-600",
            Qty::new(dec("9"), Unit::Ea),
            dec("490.00"),
            d(2026, 3, 18),
            "PO-US-2026-103",
        ),
    )
    .unwrap();

    // MX01 balanced revenue journal so all 3 entities have live ACDOCA journals.
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-MX-REV-2026-06".into(),
            company: CompanyCode::new("MX01"),
            posting_date: d(2026, 6, 20),
            document_date: d(2026, 6, 20),
            period: FiscalPeriod::new(2026, 6).unwrap(),
            reference: "INV-MX-2026-061".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(
                    accounts::ACCOUNTS_RECEIVABLE,
                    dec("45000.00"),
                    Currency::MXN,
                    "Monterrey Industrial Cranes AR",
                ),
                JournalLine::credit(
                    accounts::PRODUCT_REVENUE,
                    dec("45000.00"),
                    Currency::MXN,
                    "Festoon trolley sales revenue",
                ),
            ],
            posted_by: "controller-mx".into(),
        },
    )
    .unwrap();

    // US01 balanced product sale journal tagged with part_id for search testing.
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-US-REV-2026-09".into(),
            company: CompanyCode::new("US01"),
            posting_date: d(2026, 9, 14),
            document_date: d(2026, 9, 14),
            period: FiscalPeriod::new(2026, 9).unwrap(),
            reference: "SO-US-2026-099".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(
                    accounts::ACCOUNTS_RECEIVABLE,
                    dec("22800.00"),
                    Currency::USD,
                    "Midwest Cranes AR for VT-MCR-600-ATEX",
                )
                .with_part(Some(PartId::new("VT-MCR-600-ATEX")), None),
                JournalLine::credit(
                    accounts::PRODUCT_REVENUE,
                    dec("22800.00"),
                    Currency::USD,
                    "ATEX 600mm cable reel delivery revenue",
                )
                .with_part(Some(PartId::new("VT-MCR-600-ATEX")), None),
            ],
            posted_by: "controller-us".into(),
        },
    )
    .unwrap();

    // Hard-close all 12 FY2026 periods (`2026-01` .. `2026-12`) across US01, DE01, MX01!
    // Leave FY2027 P01 (`2027-01`) OPEN!
    for co_code in ["US01", "DE01", "MX01"] {
        let co = CompanyCode::new(co_code);
        for m in 1..=12u8 {
            let period = FiscalPeriod::new(2026, m).unwrap();
            fin.close_period(&store, &admin, &co, period).unwrap();
        }
    }

    // 3. Persist real agent-proposed copilot items into the live SQLite WAL EventStore.
    let agent = Actor {
        id: "volttrack-copilot-agent".into(),
        display_name: "VoltTrack Autonomous Copilot".into(),
        roles: vec![Role::Agent],
        allowed_companies: Vec::new(),
        allowed_plants: Vec::new(),
    };
    let mut queue = ApprovalQueue::new();
    queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-VT-001".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Expedite 6 EA VT-MOTOR-IEC100 for Q1 2027 ATEX Reel Builds".into(),
                summary: "Expedited NordDrive PO recovers 7 working days on SO-Q1-US-MCR600."
                    .into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer, Role::Planner],
                evidence: json!({
                    "part_id": "VT-MOTOR-IEC100",
                    "shortage_qty": "6",
                    "recovery_days": 7
                }),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-COPILOT-M100-01".into(),
                    vendor_id: VendorId::new("V-NORDDRIVE"),
                    part_id: PartId::new("VT-MOTOR-IEC100"),
                    description: "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V (Expedite)".into(),
                    quantity: dec("6"),
                    unit: Unit::Ea,
                    unit_price: dec("1260.00"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2027, 1, 20),
                    lead_days: 7,
                    expedite: true,
                },
            },
        )
        .unwrap();

    queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-VT-002".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Draft replenishment PO for VT-DRUM-600".into(),
                summary: "Admin-approved drum replenishment for Q1 build.".into(),
                severity: ProposalSeverity::Warning,
                required_human_roles: vec![Role::Buyer],
                evidence: json!({ "part_id": "VT-DRUM-600" }),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-COPILOT-DRUM-02".into(),
                    vendor_id: VendorId::new("V-HEARTLAND"),
                    part_id: PartId::new("VT-DRUM-600"),
                    description: "600mm Welded Steel Cable Spool Drum".into(),
                    quantity: dec("4"),
                    unit: Unit::Ea,
                    unit_price: dec("495.00"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2027, 1, 25),
                    lead_days: 10,
                    expedite: false,
                },
            },
        )
        .unwrap();

    queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-VT-003".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Optional expedite 200 M VT-CABLE-400V".into(),
                summary: "Human reviewer may reject if existing blanket order suffices.".into(),
                severity: ProposalSeverity::Info,
                required_human_roles: vec![Role::Buyer],
                evidence: json!({ "part_id": "VT-CABLE-400V" }),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-COPILOT-CBL-03".into(),
                    vendor_id: VendorId::new("V-RHEINKABEL"),
                    part_id: PartId::new("VT-CABLE-400V"),
                    description: "400V Heavy-Duty Reeling Cable 4G16".into(),
                    quantity: dec("200"),
                    unit: Unit::M,
                    unit_price: dec("19.50"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2027, 1, 28),
                    lead_days: 8,
                    expedite: false,
                },
            },
        )
        .unwrap();

    drop(store);

    // 4. Write `state/erp_state.json` with Companies, Plants, FX, Vendors, open POs, open WOs,
    //    open SOs, Routings, WorkCenters, and multi-level MRP input (planning date 2027-01-05).
    let cal = BusinessCalendar::standard_mon_fri("US-01-STD");
    let wc = WorkCenter::new(
        "WC-ASM-US01",
        PlantId::new("US-01"),
        "Omaha ATEX Reel Final Assembly Bay",
        WorkCenterKind::Assembly,
        480,
        dec("92.00"),
        dec("48.00"),
        cal.clone(),
    );
    let routing = Routing {
        id: RoutingId::new("RTG-US-MCR600"),
        part_id: PartId::new("VT-MCR-600-ATEX"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-ASM-US01"),
            description: "Mount IEC100 gearmotor, slip ring & 600mm drum".into(),
            setup_minutes: dec("45"),
            run_minutes_per_unit: dec("120"),
            queue_minutes: dec("15"),
            linked_plate_or_guide: None,
        }],
    };
    let open_wo = WorkOrder {
        id: WorkOrderId::new("WO-US-2027-001"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("VT-MCR-600-ATEX"),
        revision: Revision::new("A"),
        planned_qty: Qty::new(dec("5"), Unit::Ea),
        completed_qty: dec("1"),
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::Released,
        routing_id: RoutingId::new("RTG-US-MCR600"),
        wbs_id: Some(WbsId::new("WBS-PORT-2027")),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: dec("3800.00"),
        planned_start: d(2027, 1, 8),
        planned_due: d(2027, 1, 22),
        actual_start: None,
        actual_finish: None,
        git_commit: None,
        reservations: vec![ComponentReservation {
            part_id: PartId::new("VT-MOTOR-IEC100"),
            required_qty: Qty::new(dec("5"), Unit::Ea),
            issued_qty: dec("1"),
            unit_standard_cost: dec("1180.00"),
            storage_location: StorageLocation::new("RAW1"),
            backflush: false,
        }],
        confirmations: Vec::new(),
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };

    let vendor_nord = Vendor {
        id: VendorId::new("V-NORDDRIVE"),
        name: "NordDrive Industrial GmbH".into(),
        country: "DE".into(),
        default_currency: Currency::EUR,
        payment_terms: "Net 30".into(),
        preferred_rank: 1,
        active: true,
        tax_id: Some("DE298451200".into()),
        email: Some("orders@norddrive.example".into()),
        notes: None,
    };
    let open_po = PurchaseOrder {
        id: "PO-US-2027-001".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("V-NORDDRIVE"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        status: PoStatus::Approved,
        rfq_id: None,
        created_by: "buyer-us".into(),
        approved_by: Some("admin-us".into()),
        created_at: Utc.with_ymd_and_hms(2027, 1, 4, 10, 0, 0).unwrap(),
        approved_at: Some(Utc.with_ymd_and_hms(2027, 1, 4, 11, 0, 0).unwrap()),
        lines: vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MOTOR-IEC100"),
            description: "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V".into(),
            ordered_qty: dec("10"),
            received_qty: dec("2"),
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1180.00"),
            weight_kg_per_unit: Some(dec("48.5")),
            wbs_id: None,
            expected_delivery: Some(d(2027, 1, 22)),
        }],
        receipts: Vec::new(),
        cancel_reason: None,
    };

    let mrp_input = MrpInput {
        planning_date: d(2027, 1, 5),
        calendar: cal,
        parts: vec![
            MrpPart {
                part_id: PartId::new("VT-MCR-600-ATEX"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: dec("2"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("3800.00"),
            },
            MrpPart {
                part_id: PartId::new("VT-MOTOR-IEC100"),
                plant: PlantId::new("US-01"),
                lead_days: 14,
                safety_stock: dec("4"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("1180.00"),
            },
            MrpPart {
                part_id: PartId::new("VT-DRUM-600"),
                plant: PlantId::new("US-01"),
                lead_days: 10,
                safety_stock: dec("3"),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("490.00"),
            },
            MrpPart {
                part_id: PartId::new("VT-SLIPRING-8P"),
                plant: PlantId::new("DE-01"),
                lead_days: 6,
                safety_stock: dec("4"),
                lot_sizing: LotSizingRule::FixedOrderQty(dec("8")),
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("520.00"),
            },
            MrpPart {
                part_id: PartId::new("VT-CABLE-400V"),
                plant: PlantId::new("US-01"),
                lead_days: 10,
                safety_stock: dec("200"),
                lot_sizing: LotSizingRule::PackMultiple(dec("100")),
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("19.50"),
            },
            MrpPart {
                part_id: PartId::new("VT-CU-BUSBAR"),
                plant: PlantId::new("DE-01"),
                lead_days: 10,
                safety_stock: dec("40"),
                lot_sizing: LotSizingRule::PackMultiple(dec("20")),
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("38.00"),
            },
        ],
        bom_edges: vec![
            BomEdge::new("VT-MCR-600-ATEX", "VT-MOTOR-IEC100", dec("1")),
            BomEdge::new("VT-MCR-600-ATEX", "VT-DRUM-600", dec("1")),
            BomEdge::new("VT-MCR-600-ATEX", "VT-SLIPRING-8P", dec("1")),
            BomEdge::new("VT-MCR-600-ATEX", "VT-CABLE-400V", dec("60")).with_scrap_rate(dec("0.02")),
            BomEdge::new("VT-SLIPRING-8P", "VT-CU-BUSBAR", dec("4")).with_scrap_rate(dec("0.05")),
        ],
        initial_stock: BTreeMap::from([
            (PartId::new("VT-MCR-600-ATEX"), dec("3")),
            (PartId::new("VT-MOTOR-IEC100"), dec("14")),
            (PartId::new("VT-DRUM-600"), dec("9")),
            (PartId::new("VT-SLIPRING-8P"), dec("6")),
            (PartId::new("VT-CABLE-400V"), dec("400")),
            (PartId::new("VT-CU-BUSBAR"), dec("60")),
        ]),
        scheduled_receipts: vec![ScheduledReceipt {
            id: "PO-OPEN-M100-Q1".into(),
            part_id: PartId::new("VT-MOTOR-IEC100"),
            plant: PlantId::new("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: d(2027, 1, 22),
            qty: dec("10"),
        }],
        independent_demands: vec![IndependentDemand {
            id: "SO-Q1-US-MCR600".into(),
            part_id: PartId::new("VT-MCR-600-ATEX"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2027, 2, 10),
            qty: dec("16"),
        }],
    };

    let companies = vec![
        CompanyProfile {
            code: CompanyCode::new("US01"),
            legal_name: "VoltTrack Motion Systems Inc.".into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: "84-2190441".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        },
        CompanyProfile {
            code: CompanyCode::new("DE01"),
            legal_name: "VoltTrack Antriebstechnik GmbH".into(),
            country_iso2: "DE".into(),
            functional_currency: Currency::EUR,
            tax_id: "DE298451209".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        },
        CompanyProfile {
            code: CompanyCode::new("MX01"),
            legal_name: "VoltTrack Sistemas de Movimiento S.A. de C.V.".into(),
            country_iso2: "MX".into(),
            functional_currency: Currency::MXN,
            tax_id: "VTM200101AB1".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapBusinessOne,
        },
    ];
    let plants = vec![
        PlantProfile {
            id: PlantId::new("US-01"),
            company: CompanyCode::new("US01"),
            name: "Omaha Main Plant".into(),
            city: "Omaha".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01-STD".into(),
            default_storage_location: StorageLocation::new("RAW1"),
        },
        PlantProfile {
            id: PlantId::new("DE-01"),
            company: CompanyCode::new("DE01"),
            name: "Weil am Rhein Drives Plant".into(),
            city: "Weil am Rhein".into(),
            country_iso2: "DE".into(),
            calendar_id: "DE-01-STD".into(),
            default_storage_location: StorageLocation::new("RAW1"),
        },
        PlantProfile {
            id: PlantId::new("MX-01"),
            company: CompanyCode::new("MX01"),
            name: "Monterrey Assembly Plant".into(),
            city: "Monterrey".into(),
            country_iso2: "MX".into(),
            calendar_id: "MX-01-STD".into(),
            default_storage_location: StorageLocation::new("WH-MX"),
        },
    ];
    let fx_rates = vec![
        FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: dec("1.10"),
            as_of: d(2026, 1, 1),
            source: "ECB".into(),
        },
        FxRate {
            from: Currency::MXN,
            to: Currency::USD,
            rate: dec("0.055"),
            as_of: d(2026, 1, 1),
            source: "BANXICO".into(),
        },
    ];

    let sales_orders = vec![json!({
        "id": "SO-US-2027-001",
        "company": "US01",
        "plant": "US-01",
        "customer_id": "CUST-MIDWEST-CRANES",
        "currency": "USD",
        "functional_currency": "USD",
        "fx_rate_to_functional": "1",
        "order_date": "2027-01-03",
        "requested_delivery_date": "2027-02-05",
        "status": "allocated",
        "lines": [
            {
                "line_no": 1,
                "part_id": "VT-MCR-600-ATEX",
                "description": "VoltTrack ATEX Motorized Cable Reel 600mm",
                "ordered_qty": "4",
                "allocated_qty": "3",
                "shipped_qty": "0",
                "invoiced_qty": "0",
                "unit": "ea",
                "net_unit_price": "7600.00",
                "line_total": "30400.00"
            }
        ],
        "subtotal": "30400.00"
    })];

    let state_json = json!({
        "schema_version": 1,
        "workspace_name": "VoltTrack Motion Systems",
        "fiscal_year": 2026,
        "companies": companies,
        "plants": plants,
        "fx_table": { "rates": fx_rates },
        "work_centers": [wc],
        "routings": [routing],
        "work_orders": [open_wo],
        "vendors": [vendor_nord],
        "purchase_orders": [open_po],
        "sales_orders": sales_orders,
        "mrp_input": mrp_input,
        "ecos": [],
        "eco_blast_reports": [],
        "compliance_records": []
    });
    fs::write(
        state_dir.join("erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();

    // 5. Real SAP S/4HANA + SAP Business One CSV extracts touching VT-MOTOR-IEC100 and VT-MCR-600-ATEX,
    //    including a live BlindRegionalAtpGap + RescueTransferPlan on VT-MOTOR-IEC100!
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana);
    s4.companies.insert(CompanyCode::new("US01"), Currency::USD);
    s4.plant_to_company
        .insert(PlantId::new("US-01"), CompanyCode::new("US01"));
    s4.mara.push(MaraRow {
        matnr: "VT-MCR-600-ATEX".into(),
        mtart: "FERT".into(),
        meins: "EA".into(),
        maktx: "VoltTrack ATEX Motorized Cable Reel 600mm".into(),
        brgew: dec("285.0"),
        gewei: "KG".into(),
    });
    s4.mara.push(MaraRow {
        matnr: "VT-MOTOR-IEC100".into(),
        mtart: "HALB".into(),
        meins: "EA".into(),
        maktx: "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V".into(),
        brgew: dec("48.5"),
        gewei: "KG".into(),
    });
    s4.marc.push(MarcRow {
        matnr: "VT-MCR-600-ATEX".into(),
        werks: "US-01".into(),
        dismm: "PD".into(),
        plifz: 5,
        eisbe: dec("2"),
        beskz: "E".into(),
        sobsl: String::new(),
    });
    s4.marc.push(MarcRow {
        matnr: "VT-MOTOR-IEC100".into(),
        werks: "US-01".into(),
        dismm: "PD".into(),
        plifz: 14,
        eisbe: dec("4"),
        beskz: "F".into(),
        sobsl: String::new(),
    });
    s4.mard.push(MardRow {
        matnr: "VT-MOTOR-IEC100".into(),
        werks: "US-01".into(),
        lgort: "RAW1".into(),
        labst: dec("14"),
        insme: dec("0"),
        speme: dec("0"),
    });
    s4.stko.push(StkoRow {
        stlnr: "BOM-US-MCR600".into(),
        matnr: "VT-MCR-600-ATEX".into(),
        werks: "US-01".into(),
        stlan: "1".into(),
        stlal: "01".into(),
        bmeng: dec("1"),
        bmein: "EA".into(),
        datuv: Some(d(2026, 1, 1)),
        datub: Some(d(2099, 12, 31)),
    });
    s4.stpo.push(StpoRow {
        stlnr: "BOM-US-MCR600".into(),
        matnr: "VT-MCR-600-ATEX".into(),
        idnrk: "VT-MOTOR-IEC100".into(),
        menge: dec("1"),
        meins: "EA".into(),
        dumps: String::new(),
        datuv: Some(d(2026, 1, 1)),
        datub: Some(d(2099, 12, 31)),
        posnr: "0010".into(),
        werks: "US-01".into(),
    });
    let s4_csv = S4CsvBundle::from_extract(&s4).unwrap();
    fs::write(sap_s4_dir.join("MARA.csv"), &s4_csv.mara).unwrap();
    fs::write(sap_s4_dir.join("MARC.csv"), &s4_csv.marc).unwrap();
    fs::write(sap_s4_dir.join("MARD.csv"), &s4_csv.mard).unwrap();
    fs::write(sap_s4_dir.join("STKO.csv"), &s4_csv.stko).unwrap();
    fs::write(sap_s4_dir.join("STPO.csv"), &s4_csv.stpo).unwrap();

    // Regional B1 Monterrey island stocked out on MX-MOTOR-IEC100 (mapped to VT-MOTOR-IEC100)
    // while US-01 holds 14 EA -> triggers real BlindRegionalAtpGap + RescueTransferPlan!
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm.push(OitmRow {
        item_code: "MX-MOTOR-IEC100".into(),
        item_name: "Motorreductor IEC100 ATEX 400V".into(),
        invntry_uom: "EA".into(),
        buy_unit_msr: "EA".into(),
        avg_price: dec("21500.00"),
        on_hand: dec("0"),
        u_corp_matnr: "VT-MOTOR-IEC100".into(),
    });
    b1.oitw.push(OitwRow {
        item_code: "MX-MOTOR-IEC100".into(),
        whs_code: "WH-MX".into(),
        on_hand: dec("0"),
        is_commited: dec("0"),
        on_order: dec("0"),
        avg_price: dec("21500.00"),
    });
    b1.ocrd.push(OcrdRow {
        card_code: "C-MTY-CRANES".into(),
        card_name: "Gruas Industriales de Monterrey S.A.".into(),
        card_type: "C".into(),
        lic_trad_num: "GIM990512XY3".into(),
        currency: "MXN".into(),
        u_intercompany_code: String::new(),
    });
    b1.ordr.push(OrdrRow {
        doc_entry: 8801,
        doc_num: "B1-SO-8801".into(),
        card_code: "C-MTY-CRANES".into(),
        doc_date: d(2026, 12, 20),
        doc_due_date: d(2027, 1, 15),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    });
    b1.rdr1.push(Rdr1Row {
        doc_entry: 8801,
        line_num: 1,
        item_code: "MX-MOTOR-IEC100".into(),
        quantity: dec("3"),
        open_qty: Some(dec("3")),
        price: dec("28000.00"),
        whs_code: "WH-MX".into(),
        ship_date: Some(d(2027, 1, 15)),
    });
    let b1_csv = B1CsvBundle::from_extract(&b1).unwrap();
    fs::write(sap_b1_dir.join("OITM.csv"), &b1_csv.oitm).unwrap();
    fs::write(sap_b1_dir.join("OITW.csv"), &b1_csv.oitw).unwrap();
    fs::write(sap_b1_dir.join("OCRD.csv"), &b1_csv.ocrd).unwrap();
    fs::write(sap_b1_dir.join("ORDR.csv"), &b1_csv.ordr).unwrap();
    fs::write(sap_b1_dir.join("RDR1.csv"), &b1_csv.rdr1).unwrap();
}

// ============================================================================
// 1. `erp.part_360` — Material Master 360° (MM03 + CS03 + CS15 + MATDOC + MD04)
// ============================================================================

#[test]
fn erp_ffi_phase3_part_360_motor_and_atex_reel_live_mm03_cs03_cs15_matdoc_md04() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("volttrack-p3");
    let cache = tmp.path().join("cache");
    build_volttrack_phase3_workspace(&ws);

    let engine = new_engine(&cache);

    // ---- A. Bought subcomponent: VT-MOTOR-IEC100 ----
    let motor_reply = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws,
            "part_id": "VT-MOTOR-IEC100"
        }),
    );
    assert_eq!(motor_reply["ok"], true, "erp.part_360 VT-MOTOR-IEC100 failed: {motor_reply}");
    let m = &motor_reply["result"];

    assert_eq!(m["part_id"], "VT-MOTOR-IEC100");
    // MM03 metadata
    assert_eq!(m["material_master"]["material_type"], "HALB");
    assert_eq!(m["material_master"]["make_or_buy"], "buy");
    assert_eq!(m["material_master"]["base_unit"], "EA");
    assert_eq!(m["material_master"]["lead_days"], 14);
    assert_eq!(m["material_master"]["safety_stock"], "4");
    assert_eq!(m["material_master"]["gross_weight"], "48.5");
    assert_eq!(m["material_master"]["weight_unit"], "KG");
    assert!(
        !m["material_master"]["sap_b1_mappings"].as_array().unwrap().is_empty(),
        "expected B1 OITM mapping for MX-MOTOR-IEC100 -> VT-MOTOR-IEC100: {m}"
    );
    assert!(
        !m["material_master"]["approved_vendors"].as_array().unwrap().is_empty(),
        "expected approved vendors for VT-MOTOR-IEC100"
    );

    // CS15 Where-Used: VT-MOTOR-IEC100 is used in VT-MCR-600-ATEX (level 1, qty_per 1)
    let where_used = m["where_used"].as_array().unwrap();
    assert!(
        where_used.iter().any(|w| {
            w["parent_part_id"] == "VT-MCR-600-ATEX" && w["level"] == 1 && w["qty_per"] == "1"
        }),
        "expected VT-MCR-600-ATEX in CS15 where_used: {where_used:?}"
    );

    // MATDOC Stock Positions & FIFO Layers across US01 (14 EA, 2 FIFO layers: 6@$1160 + 8@$1180) + DE01 (5 EA @ €1050)
    let stock = &m["stock"];
    assert_eq!(stock["total_on_hand"], "19", "14 US01 + 5 DE01 = 19 EA: {stock}");
    assert_eq!(stock["total_available"], "19");
    assert_eq!(stock["valuation_by_currency"]["USD"], "16400.00"); // 6*1160 + 8*1180 = 6960 + 9440 = 16400.00
    assert_eq!(stock["valuation_by_currency"]["EUR"], "5250.00");  // 5*1050 = 5250.00
    let fifo_layers = stock["fifo_layers"].as_array().unwrap();
    assert_eq!(fifo_layers.len(), 3, "expected 3 live FIFO layers across US01 + DE01: {fifo_layers:?}");
    assert_eq!(fifo_layers[0]["lot_id"], "LOT-M100-JAN");
    assert_eq!(fifo_layers[0]["unit_cost"], "1160.00");
    assert_eq!(fifo_layers[1]["lot_id"], "LOT-M100-FEB");
    assert_eq!(fifo_layers[1]["unit_cost"], "1180.00");
    assert_eq!(fifo_layers[2]["lot_id"], "LOT-M100-DE");
    assert_eq!(fifo_layers[2]["currency"], "EUR");
    assert!(
        stock["recent_movements"].as_array().unwrap().len() >= 3,
        "expected live MATDOC MB51 movement history"
    );

    // Open POs (both state PO-US-2027-001 with 8 open qty AND MRP scheduled receipt PO-OPEN-M100-Q1 with 10 qty)
    let open_pos = m["open_purchase_orders"].as_array().unwrap();
    assert!(
        open_pos.iter().any(|p| p["po_id"] == "PO-US-2027-001" && p["open_qty"] == "8"),
        "expected open PO-US-2027-001 (8 open EA): {open_pos:?}"
    );
    assert!(
        open_pos.iter().any(|p| p["po_id"] == "PO-OPEN-M100-Q1" && p["open_qty"] == "10"),
        "expected open MRP PO-OPEN-M100-Q1: {open_pos:?}"
    );

    // Open WOs (component reservation on WO-US-2027-001 producing VT-MCR-600-ATEX, 4 remaining qty)
    let open_wos = m["open_work_orders"].as_array().unwrap();
    assert!(
        open_wos.iter().any(|w| {
            w["wo_id"] == "WO-US-2027-001"
                && w["role"] == "component_reservation"
                && w["open_qty"] == "4"
        }),
        "expected WO-US-2027-001 component reservation link: {open_wos:?}"
    );

    // Live MD04 Stock/Requirements summary
    let md04 = &m["md04"];
    assert_eq!(md04["has_mrp_data"], true, "{md04}");
    assert_eq!(md04["plant"], "US-01");
    assert_eq!(md04["safety_stock"], "4");
    assert!(
        md04["rows"].as_array().unwrap().len() >= 2,
        "expected live MD04 rows for VT-MOTOR-IEC100: {md04}"
    );

    // Live SAP Anomalies touching VT-MOTOR-IEC100 (via B1 alias MX-MOTOR-IEC100 blind ATP gap!)
    let anomalies = m["sap_anomalies"].as_array().unwrap();
    assert!(
        anomalies
            .iter()
            .any(|a| a["category"] == "blind_regional_atp_gap" && a["has_rescue_plan"] == true),
        "expected BlindRegionalAtpGap SAP anomaly for VT-MOTOR-IEC100: {anomalies:?}"
    );

    // Parent assembly .mesh hint points to confined cad/vt-mcr-valid.mesh
    assert!(m["mesh_path"].is_null());
    let parent_mesh = m["parent_mesh_path"].as_str().unwrap();
    assert!(
        parent_mesh.ends_with("cad/vt-mcr-valid.mesh") && Path::new(parent_mesh).is_file(),
        "expected parent assembly mesh path: {parent_mesh}"
    );
    assert_eq!(m["parent_mesh_part_id"], "VT-MCR-600-ATEX");

    // ---- B. Manufactured finished-good assembly: VT-MCR-600-ATEX ----
    let reel_reply = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws,
            "part_id": "VT-MCR-600-ATEX"
        }),
    );
    assert_eq!(reel_reply["ok"], true, "erp.part_360 VT-MCR-600-ATEX failed: {reel_reply}");
    let r = &reel_reply["result"];

    assert_eq!(r["part_id"], "VT-MCR-600-ATEX");
    assert_eq!(r["material_master"]["material_type"], "FERT");
    assert_eq!(r["material_master"]["make_or_buy"], "make");
    assert_eq!(r["material_master"]["inventory_class"], "finished_goods");
    assert_eq!(
        r["material_master"]["routings"].as_array().unwrap().len(),
        1,
        "expected RTG-US-MCR600 routing attached"
    );

    // Resolved local `.mesh` inside `<workspace>/cad/vt-mcr-valid.mesh`
    let mesh_path = r["mesh_path"].as_str().expect("VT-MCR-600-ATEX must resolve mesh_path");
    assert!(
        mesh_path.ends_with("cad/vt-mcr-valid.mesh") && Path::new(mesh_path).is_file(),
        "expected valid local .mesh path, got {mesh_path}"
    );
    assert_eq!(r["mesh_source"], "parts_json");
    assert!(!r["cad_solids"].as_array().unwrap().is_empty());

    // CS03 BOM children (4 components + multi-level FX rolled-up Decimal material cost via bomcad-finance)
    let bom_comps = r["bom"]["components"].as_array().unwrap();
    assert_eq!(bom_comps.len(), 4, "expected 4 CS03 BOM children: {bom_comps:?}");
    assert!(bom_comps.iter().any(|c| c["child_part_id"] == "VT-MOTOR-IEC100"));
    assert!(bom_comps.iter().any(|c| c["child_part_id"] == "VT-DRUM-600"));
    let slipring_comp = bom_comps
        .iter()
        .find(|c| c["child_part_id"] == "VT-SLIPRING-8P")
        .expect("VT-SLIPRING-8P component missing");
    assert_eq!(slipring_comp["currency"], "EUR");
    assert_eq!(slipring_comp["unit_cost"], "159.60"); // 4 * 1.05 * 38.00 EUR (VT-CU-BUSBAR)
    assert_eq!(slipring_comp["extended_currency"], "USD");
    assert_eq!(slipring_comp["extended_cost"], "175.56"); // 159.60 EUR * 1.10 EUR/USD
    assert!(bom_comps.iter().any(|c| c["child_part_id"] == "VT-CABLE-400V"));
    assert_eq!(r["bom"]["currency"], "USD");
    assert!(r["bom"]["rollup_error"].is_null());
    assert_eq!(r["bom"]["rolled_up_material_cost"], "3038.96");
    // 1*1180 + 1*490 + (4*1.05*38.00 EUR * 1.10 = 175.56 USD) + 60*1.02*19.50 = 3038.96 USD exact!

    // MATDOC Finished Goods stock: 3 EA @ $3,800.00 = $11,400.00 on GL account 1320
    assert_eq!(r["stock"]["total_on_hand"], "3");
    assert_eq!(r["stock"]["valuation_by_currency"]["USD"], "11400.00");
    assert_eq!(r["stock"]["positions"][0]["gl_account"], "1320");

    // Open WO (produced_assembly) + Open SOs (SO-US-2027-001 + SO-Q1-US-MCR600) + MD04 planned make order
    assert!(
        r["open_work_orders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["wo_id"] == "WO-US-2027-001" && w["role"] == "produced_assembly" && w["open_qty"] == "4")
    );
    let open_sos = r["open_sales_orders"].as_array().unwrap();
    assert!(open_sos.iter().any(|s| s["so_id"] == "SO-US-2027-001" && s["open_qty"] == "4"));
    assert!(open_sos.iter().any(|s| s["so_id"] == "SO-Q1-US-MCR600" && s["open_qty"] == "16"));
    assert!(
        r["md04"]["planned_orders"].as_array().unwrap().len() >= 1,
        "expected planned Make order in MD04 for VT-MCR-600-ATEX: {}",
        r["md04"]
    );

    // ---- C. Multi-level CS15 Where-Used: VT-CU-BUSBAR -> VT-SLIPRING-8P (L1) -> VT-MCR-600-ATEX (L2) ----
    let cu_reply = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws,
            "part_id": "vt-cu-busbar" // case-insensitive lookup!
        }),
    );
    assert_eq!(cu_reply["ok"], true, "{cu_reply}");
    assert_eq!(cu_reply["result"]["part_id"], "VT-CU-BUSBAR");
    let cu_wu = cu_reply["result"]["where_used"].as_array().unwrap();
    assert!(cu_wu.iter().any(|w| w["parent_part_id"] == "VT-SLIPRING-8P" && w["level"] == 1));
    assert!(cu_wu.iter().any(|w| w["parent_part_id"] == "VT-MCR-600-ATEX" && w["level"] == 2));

    // ---- D. Unknown part returns clean not_found ----
    let missing = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws,
            "part_id": "VT-DOES-NOT-EXIST-999"
        }),
    );
    assert_eq!(missing["ok"], false);
    assert_eq!(missing["error"]["code"], "not_found");

    unsafe { bc_engine_free(engine) };
}

// ============================================================================
// 2. `erp.journal` — Live ACDOCA Entries + OB52 12-Period Closed & 2027-01 Open
// ============================================================================

#[test]
fn erp_ffi_phase3_journal_acdoca_balanced_and_ob52_12_period_matrix() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("volttrack-journal");
    let cache = tmp.path().join("cache");
    build_volttrack_phase3_workspace(&ws);

    let engine = new_engine(&cache);

    // 1. Unfiltered replay across US01, DE01, MX01
    let res = call(engine, json!({ "op": "erp.journal", "workspace": ws }));
    assert_eq!(res["ok"], true, "erp.journal failed: {res}");
    let r = &res["result"];

    let summary = &r["summary"];
    assert_eq!(summary["all_balanced"], true, "all ACDOCA entries must balance: {summary}");
    assert_eq!(summary["unbalanced_entries"], 0);
    // Mixed-currency query (USD + EUR + MXN) must NOT sum currencies into scalar totals.
    assert!(
        summary["total_functional_debits"].is_null(),
        "mixed-currency query must omit scalar total_functional_debits: {summary}"
    );
    assert!(
        summary["total_functional_credits"].is_null(),
        "mixed-currency query must omit scalar total_functional_credits: {summary}"
    );
    assert!(
        summary["difference"].is_null(),
        "mixed-currency query must omit scalar difference: {summary}"
    );
    let matched = summary["matched_entries"].as_u64().unwrap();
    assert!(matched >= 7, "expected >= 7 live ACDOCA journal entries (stock + rev), got {matched}");

    // Verify per-currency balanced DR == CR buckets across USD, EUR, MXN
    for ccy in ["USD", "EUR", "MXN"] {
        let bucket = &summary["totals_by_currency"][ccy];
        assert_eq!(bucket["balanced"], true, "{ccy} bucket unbalanced: {bucket}");
        assert_eq!(bucket["difference"], "0.00", "{ccy} diff non-zero: {bucket}");
        assert_eq!(bucket["debits"], bucket["credits"], "{ccy} debits != credits: {bucket}");
    }

    // Every single returned entry has balanced Debit & Credit legs + COA account names
    let entries = r["entries"].as_array().unwrap();
    assert!(!entries.is_empty());
    for entry in entries {
        assert_eq!(entry["is_balanced"], true, "unbalanced entry: {entry}");
        assert_eq!(
            entry["total_functional_debit"], entry["total_functional_credit"],
            "DR != CR on entry: {entry}"
        );
        let lines = entry["lines"].as_array().unwrap();
        assert!(lines.len() >= 2, "double-entry JE must have >= 2 legs: {entry}");
        assert!(lines.iter().any(|l| l["side"] == "debit"));
        assert!(lines.iter().any(|l| l["side"] == "credit"));
        for line in lines {
            assert!(!line["account_name"].as_str().unwrap().is_empty());
        }
    }

    // 2. Verify OB52 12-period FY2026 Closed matrix + FY2027 P01 Open across US01, DE01, MX01!
    let ob52 = &r["ob52"];
    assert_eq!(ob52["fiscal_year"], 2026);
    assert_eq!(ob52["next_fiscal_year"], 2027);
    let col_keys: Vec<&str> = ob52["periods"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        col_keys,
        vec![
            "2026-01", "2026-02", "2026-03", "2026-04", "2026-05", "2026-06",
            "2026-07", "2026-08", "2026-09", "2026-10", "2026-11", "2026-12",
            "2026-13", "2027-01"
        ]
    );

    let ob52_companies = ob52["companies"].as_array().unwrap();
    let co_codes: Vec<&str> = ob52_companies
        .iter()
        .filter_map(|c| c["company"].as_str())
        .collect();
    assert_eq!(co_codes, vec!["US01", "DE01", "MX01"]);

    for co_row in ob52_companies {
        assert_eq!(co_row["fy_closed_count"], 12, "expected 12 FY2026 periods closed: {co_row}");
        assert_eq!(co_row["fy_open_count"], 0, "expected 0 FY2026 periods open: {co_row}");
        assert_eq!(co_row["fy_p13_status"], "open", "expected 2026-13 open: {co_row}");
        assert_eq!(co_row["next_fy_p01_status"], "open", "expected 2027-01 open: {co_row}");

        let cells = co_row["periods"].as_array().unwrap();
        assert_eq!(cells.len(), 14);
        for cell in &cells[0..12] {
            assert_eq!(cell["fiscal_year"], 2026);
            assert_eq!(cell["status"], "closed", "FY2026 cell must be closed: {cell}");
            assert_eq!(cell["posting_allowed"], false);
            assert!(cell["closed_by"].as_str().is_some());
        }
        let p13_2026 = &cells[12];
        assert_eq!(p13_2026["period"], "2026-13");
        assert_eq!(p13_2026["fiscal_year"], 2026);
        assert_eq!(p13_2026["period_no"], 13);
        assert_eq!(p13_2026["status"], "open");
        assert_eq!(p13_2026["posting_allowed"], true);

        let jan_2027 = &cells[13];
        assert_eq!(jan_2027["period"], "2027-01");
        assert_eq!(jan_2027["fiscal_year"], 2027);
        assert_eq!(jan_2027["period_no"], 1);
        assert_eq!(jan_2027["status"], "open");
        assert_eq!(jan_2027["posting_allowed"], true);
    }

    // 3. Test filters: company, account, period, q, limit
    let filtered = call(
        engine,
        json!({
            "op": "erp.journal",
            "workspace": ws,
            "company": "US01",
            "account": "4000",
            "period": "2026-09",
            "q": "VT-MCR-600-ATEX",
            "limit": 5
        }),
    );
    assert_eq!(filtered["ok"], true, "{filtered}");
    let f_entries = filtered["result"]["entries"].as_array().unwrap();
    assert_eq!(f_entries.len(), 1, "expected exact 1 US01 Sept 4000 JE: {f_entries:?}");
    assert_eq!(f_entries[0]["id"], "JE-US-REV-2026-09");
    assert_eq!(f_entries[0]["total_functional_debit"], "22800.00");
    assert_eq!(f_entries[0]["total_functional_credit"], "22800.00");
    // Single-currency filtered query emits exact scalar totals.
    assert_eq!(filtered["result"]["summary"]["functional_currency"], "USD");
    assert_eq!(filtered["result"]["summary"]["total_functional_debits"], "22800.00");
    assert_eq!(filtered["result"]["summary"]["total_functional_credits"], "22800.00");
    assert_eq!(filtered["result"]["summary"]["difference"], "0.00");
    // Even when entry list is filtered to US01, OB52 matrix still covers all 3 entities!
    assert_eq!(filtered["result"]["ob52"]["companies"].as_array().unwrap().len(), 3);

    // Limit truncation test
    let limited = call(
        engine,
        json!({
            "op": "erp.journal",
            "workspace": ws,
            "limit": 2
        }),
    );
    assert_eq!(limited["ok"], true, "{limited}");
    assert_eq!(limited["result"]["entries"].as_array().unwrap().len(), 2);
    assert_eq!(limited["result"]["summary"]["returned_entries"], 2);
    assert_eq!(limited["result"]["summary"]["truncated"], true);

    // Invalid period and limit=0 rejected cleanly with bad_request
    let bad_period = call(
        engine,
        json!({ "op": "erp.journal", "workspace": ws, "period": "2026-99" }),
    );
    assert_eq!(bad_period["ok"], false);
    assert_eq!(bad_period["error"]["code"], "bad_request");

    let bad_limit = call(
        engine,
        json!({ "op": "erp.journal", "workspace": ws, "limit": 0 }),
    );
    assert_eq!(bad_limit["ok"], false);
    assert_eq!(bad_limit["error"]["code"], "bad_request");

    unsafe { bc_engine_free(engine) };
}

// ============================================================================
// 3. `erp.copilot_decide` — Strict RBAC, SQLite WAL Persistence & Idempotency
// ============================================================================

#[test]
fn erp_ffi_phase3_copilot_decide_strict_rbac_wal_persistence_and_idempotency() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("volttrack-copilot-decide");
    let cache = tmp.path().join("cache");
    build_volttrack_phase3_workspace(&ws);

    let engine1 = new_engine(&cache);

    // Verify initial queue state from SQLite WAL: 3 pending_approval proposals.
    let initial = call(engine1, json!({ "op": "erp.copilots", "workspace": ws }));
    assert_eq!(initial["ok"], true, "{initial}");
    assert_eq!(initial["result"]["source"], "event_store");
    assert_eq!(initial["result"]["summary"]["total"], 3);
    assert_eq!(initial["result"]["summary"]["pending_approval"], 3);

    // 1. STRICT RBAC: `role = "agent"` MUST be rejected with error code `"forbidden"` for ALL 3 decisions!
    for decision in ["approve", "reject", "execute"] {
        let denied = call(
            engine1,
            json!({
                "op": "erp.copilot_decide",
                "workspace": ws,
                "proposal_id": "PROP-VT-001",
                "decision": decision,
                "role": "agent",
                "actor": "rogue-mcp-agent",
                "reason": "Self-approval attempt"
            }),
        );
        assert_eq!(denied["ok"], false, "Role::Agent must be denied for {decision}: {denied}");
        assert_eq!(
            denied["error"]["code"], "forbidden",
            "Role::Agent must get error code 'forbidden' on {decision}: {denied}"
        );
    }

    // 2. Read-only `auditor` and wrong human role (`sales` not in `[Buyer, Planner]`) -> `"forbidden"`!
    let auditor_denied = call(
        engine1,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "approve",
            "role": "auditor",
            "actor": "ext-auditor"
        }),
    );
    assert_eq!(auditor_denied["ok"], false);
    assert_eq!(auditor_denied["error"]["code"], "forbidden");

    let sales_denied = call(
        engine1,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "approve",
            "role": "sales",
            "actor": "bob-sales"
        }),
    );
    assert_eq!(sales_denied["ok"], false);
    assert_eq!(sales_denied["error"]["code"], "forbidden");

    // 3. Cannot execute BEFORE human approval (`PendingApproval` -> `"bad_request"`).
    let pre_exec = call(
        engine1,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "execute",
            "role": "buyer",
            "actor": "alice-buyer"
        }),
    );
    assert_eq!(pre_exec["ok"], false);
    assert_eq!(pre_exec["error"]["code"], "bad_request");

    // 4. Human `buyer` approves PROP-VT-001 -> persists `copilot.approved` to SQLite WAL!
    let approved = call(
        engine1,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "approve",
            "role": "buyer",
            "actor": "alice-buyer",
            "reason": "Verified lead-time recovery with NordDrive"
        }),
    );
    assert_eq!(approved["ok"], true, "human buyer approve failed: {approved}");
    assert_eq!(approved["result"]["proposal"]["id"], "PROP-VT-001");
    assert_eq!(approved["result"]["proposal"]["status"], "approved");
    assert_eq!(approved["result"]["proposal"]["decided_by"], "alice-buyer");
    assert_eq!(
        approved["result"]["proposal"]["decision_note"],
        "Verified lead-time recovery with NordDrive"
    );
    assert_eq!(approved["result"]["events_emitted"], 1);
    assert_eq!(approved["result"]["summary"]["pending_approval"], 2);
    assert_eq!(approved["result"]["summary"]["approved"], 1);

    // Destroy Engine #1 and spin up a FRESH Engine #2 to prove SQLite WAL durability!
    unsafe { bc_engine_free(engine1) };
    let engine2 = new_engine(&cache);

    let reloaded_after_approve = call(engine2, json!({ "op": "erp.copilots", "workspace": ws }));
    assert_eq!(reloaded_after_approve["ok"], true);
    assert_eq!(reloaded_after_approve["result"]["summary"]["approved"], 1);
    let prop1_reloaded = reloaded_after_approve["result"]["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "PROP-VT-001")
        .unwrap();
    assert_eq!(prop1_reloaded["status"], "approved");
    assert_eq!(prop1_reloaded["decided_by"], "alice-buyer");

    // Even after human approval, `role = "agent"` STILL cannot execute (`"forbidden"`)!
    let agent_exec_denied = call(
        engine2,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "execute",
            "role": "agent"
        }),
    );
    assert_eq!(agent_exec_denied["ok"], false);
    assert_eq!(agent_exec_denied["error"]["code"], "forbidden");

    // 5. Human `buyer` executes approved PROP-VT-001 -> emits claim + `po.drafted` + `copilot.executed`!
    let executed = call(
        engine2,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "execute",
            "role": "buyer",
            "actor": "alice-buyer"
        }),
    );
    assert_eq!(executed["ok"], true, "human buyer execute failed: {executed}");
    assert_eq!(executed["result"]["proposal"]["status"], "executed");
    assert_eq!(executed["result"]["proposal"]["executed_by"], "alice-buyer");
    assert_eq!(
        executed["result"]["proposal"]["execution_result"]["po_id"],
        "PO-COPILOT-M100-01"
    );
    assert!(executed["result"]["events_emitted"].as_u64().unwrap() >= 3);
    assert_eq!(executed["result"]["summary"]["executed"], 1);
    assert_eq!(executed["result"]["summary"]["approved"], 0);

    // 6. IDEMPOTENT EXECUTION: double-execution MUST fail with error code `"conflict"` (no double execute)!
    let store_check_before = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let seq_before_double = store_check_before.latest_seq().unwrap();
    drop(store_check_before);

    for role in ["buyer", "admin"] {
        let double_exec = call(
            engine2,
            json!({
                "op": "erp.copilot_decide",
                "workspace": ws,
                "proposal_id": "PROP-VT-001",
                "decision": "execute",
                "role": role,
                "actor": format!("double-exec-{role}")
            }),
        );
        assert_eq!(double_exec["ok"], false, "double execution must fail: {double_exec}");
        assert_eq!(
            double_exec["error"]["code"], "conflict",
            "double execution must return error code 'conflict': {double_exec}"
        );
    }

    let store_check_after = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    assert_eq!(
        store_check_after.latest_seq().unwrap(),
        seq_before_double,
        "rejected double-execution must append ZERO events to SQLite WAL"
    );
    let po_drafted_events = store_check_after
        .query(&EventFilter {
            aggregate_type: Some("po".into()),
            aggregate_id: Some("PO-COPILOT-M100-01".into()),
            event_type: Some("po.drafted".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(po_drafted_events.len(), 1, "exactly one po.drafted event may exist");
    drop(store_check_after);

    // 7. Human `admin` approves & executes PROP-VT-002; human `buyer` rejects PROP-VT-003.
    let admin_app = call(
        engine2,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-002",
            "decision": "approve",
            "role": "admin",
            "actor": "vp-ops-admin"
        }),
    );
    assert_eq!(admin_app["ok"], true, "{admin_app}");
    let admin_exec = call(
        engine2,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-002",
            "decision": "execute",
            "role": "admin",
            "actor": "vp-ops-admin"
        }),
    );
    assert_eq!(admin_exec["ok"], true, "{admin_exec}");
    assert_eq!(admin_exec["result"]["proposal"]["status"], "executed");

    let rejected = call(
        engine2,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-003",
            "decision": "reject",
            "role": "buyer",
            "actor": "alice-buyer",
            "reason": "Covered by annual blanket cable contract"
        }),
    );
    assert_eq!(rejected["ok"], true, "{rejected}");
    assert_eq!(rejected["result"]["proposal"]["status"], "rejected");
    assert_eq!(
        rejected["result"]["proposal"]["decision_note"],
        "Covered by annual blanket cable contract"
    );
    assert_eq!(rejected["result"]["summary"]["total"], 3);
    assert_eq!(rejected["result"]["summary"]["pending_approval"], 0);
    assert_eq!(rejected["result"]["summary"]["approved"], 0);
    assert_eq!(rejected["result"]["summary"]["executed"], 2);
    assert_eq!(rejected["result"]["summary"]["rejected"], 1);

    // Destroy Engine #2 and open FRESH Engine #3 to verify full SQLite WAL persistence + closed-loop
    // visibility of `PO-COPILOT-M100-01` inside `erp.part_360`!
    unsafe { bc_engine_free(engine2) };
    let engine3 = new_engine(&cache);

    let final_queue = call(engine3, json!({ "op": "erp.copilots", "workspace": ws }));
    assert_eq!(final_queue["ok"], true, "{final_queue}");
    assert_eq!(final_queue["result"]["summary"]["executed"], 2);
    assert_eq!(final_queue["result"]["summary"]["rejected"], 1);
    assert_eq!(final_queue["result"]["summary"]["pending_approval"], 0);

    // Double-execute across a brand-new Engine reload STILL fails with `"conflict"`!
    let reload_double_exec = call(
        engine3,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "execute",
            "role": "admin"
        }),
    );
    assert_eq!(reload_double_exec["ok"], false);
    assert_eq!(reload_double_exec["error"]["code"], "conflict");

    // Closed-loop proof: the live PO drafted by executing PROP-VT-001 now appears in `erp.part_360`!
    let motor_after = call(
        engine3,
        json!({
            "op": "erp.part_360",
            "workspace": ws,
            "part_id": "VT-MOTOR-IEC100"
        }),
    );
    assert_eq!(motor_after["ok"], true, "{motor_after}");
    assert!(
        motor_after["result"]["open_purchase_orders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|po| po["po_id"] == "PO-COPILOT-M100-01" && po["open_qty"] == "6"),
        "expected newly executed copilot PO-COPILOT-M100-01 in erp.part_360: {}",
        motor_after["result"]["open_purchase_orders"]
    );

    // Invalid decision / invalid role rejected cleanly with `"bad_request"`.
    let bad_decision = call(
        engine3,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "rubber_stamp",
            "role": "admin"
        }),
    );
    assert_eq!(bad_decision["ok"], false);
    assert_eq!(bad_decision["error"]["code"], "bad_request");

    let bad_role = call(
        engine3,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "approve",
            "role": "intern"
        }),
    );
    assert_eq!(bad_role["ok"], false);
    assert_eq!(bad_role["error"]["code"], "bad_request");

    unsafe { bc_engine_free(engine3) };
}

// ============================================================================
// 4. Security & Edge-Case Hardening Tests across All 3 Wave 10 FFI Ops
// ============================================================================

#[test]
fn erp_ffi_phase3_part_360_mesh_confinement_and_cyclic_bom_safety() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-sec");
    let cache = tmp.path().join("cache");
    let cad_dir = ws.join("cad");
    let s4_dir = ws.join("sap").join("s4");
    fs::create_dir_all(&cad_dir).unwrap();
    fs::create_dir_all(&s4_dir).unwrap();
    fs::create_dir_all(ws.join("state")).unwrap();

    // Outside mesh file that must NEVER be resolved via traversal or symlink.
    let outside_mesh = tmp.path().join("outside-secret.mesh");
    fs::write(&outside_mesh, b"FAKE_MESH_BYTES").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_mesh, cad_dir.join("sym-escape.mesh")).unwrap();

    let parts_json = json!({
        "schema": 1,
        "parts": [
            {
                "id": "PART-TRAVERSAL",
                "name": "Traversal Test Part",
                "kind": "assembly",
                "unit": "ea",
                "models": [{ "file": "../outside-secret.mesh", "solids": ["s1"] }]
            },
            {
                "id": "PART-SYMLINK",
                "name": "Symlink Test Part",
                "kind": "assembly",
                "unit": "ea",
                "models": [{ "file": "cad/sym-escape.mesh", "solids": ["s1"] }]
            }
        ]
    });
    fs::write(
        ws.join("parts.json"),
        serde_json::to_string_pretty(&parts_json).unwrap(),
    )
    .unwrap();
    fs::write(ws.join("state/erp_state.json"), "{}").unwrap();
    let _ = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();

    // Cyclic SAP STPO BOM: CYC-A -> CYC-B -> CYC-A
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana);
    s4.companies.insert(CompanyCode::new("US01"), Currency::USD);
    s4.plant_to_company
        .insert(PlantId::new("US-01"), CompanyCode::new("US01"));
    for id in ["CYC-A", "CYC-B"] {
        s4.mara.push(MaraRow {
            matnr: id.into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: format!("Cyclic Part {id}"),
            brgew: dec("1"),
            gewei: "KG".into(),
        });
    }
    s4.stpo.push(StpoRow {
        stlnr: "BOM-CYC".into(),
        matnr: "CYC-A".into(),
        idnrk: "CYC-B".into(),
        menge: dec("1"),
        meins: "EA".into(),
        dumps: String::new(),
        datuv: Some(d(2026, 1, 1)),
        datub: Some(d(2099, 12, 31)),
        posnr: "0010".into(),
        werks: "US-01".into(),
    });
    s4.stpo.push(StpoRow {
        stlnr: "BOM-CYC".into(),
        matnr: "CYC-B".into(),
        idnrk: "CYC-A".into(),
        menge: dec("1"),
        meins: "EA".into(),
        dumps: String::new(),
        datuv: Some(d(2026, 1, 1)),
        datub: Some(d(2099, 12, 31)),
        posnr: "0020".into(),
        werks: "US-01".into(),
    });
    let s4_csv = S4CsvBundle::from_extract(&s4).unwrap();
    fs::write(s4_dir.join("MARA.csv"), &s4_csv.mara).unwrap();
    fs::write(s4_dir.join("STPO.csv"), &s4_csv.stpo).unwrap();

    let engine = new_engine(&cache);

    for pid in ["PART-TRAVERSAL", "PART-SYMLINK"] {
        let res = call(
            engine,
            json!({ "op": "erp.part_360", "workspace": ws, "part_id": pid }),
        );
        assert_eq!(res["ok"], true, "{res}");
        assert!(
            res["result"]["mesh_path"].is_null(),
            "confined mesh resolver must reject traversal/symlink for {pid}: {res}"
        );
    }

    // Cyclic BOM CS15 where-used terminates cleanly without infinite recursion!
    let cyc = call(
        engine,
        json!({ "op": "erp.part_360", "workspace": ws, "part_id": "CYC-A" }),
    );
    assert_eq!(cyc["ok"], true, "{cyc}");
    let wu = cyc["result"]["where_used"].as_array().unwrap();
    assert!(!wu.is_empty() && wu.len() <= 4, "cycle-safe where_used expected: {wu:?}");

    // Unknown parameter rejected cleanly
    let bad_arg = call(
        engine,
        json!({ "op": "erp.part_360", "workspace": ws, "part_id": "CYC-A", "evil": true }),
    );
    assert_eq!(bad_arg["ok"], false);
    assert_eq!(bad_arg["error"]["code"], "bad_request");

    unsafe { bc_engine_free(engine) };
}

#[test]
fn erp_ffi_phase3_journal_sticky_closed_soft_closed_and_period_filter_formats() {
    use bomcad_erp_core::EventEnvelope;

    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-ob52-edge");
    let cache = tmp.path().join("cache");
    build_volttrack_phase3_workspace(&ws);

    // Append a raw `period.opened` event AFTER `period.closed` for US01 2026-01 (must remain sticky Closed!)
    // AND soft-close US01 2027-01 via real FinanceEngine::soft_close_period!
    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("controller-us");
    let fin = FinanceEngine::new("edge-test");

    let spoof_open = EventEnvelope::new(
        CompanyCode::new("US01"),
        None,
        "rogue-reopener",
        "test",
        "period",
        "2026-01",
        "period.opened",
        json!({ "period": { "year": 2026, "period": 1 }, "status": "open" }),
    );
    store.append(&[spoof_open]).unwrap();

    // Soft-close US01 2027-01; DE01 & MX01 2027-01 stay Open!
    fin.soft_close_period(
        &store,
        &admin,
        &CompanyCode::new("US01"),
        FiscalPeriod::new(2027, 1).unwrap(),
    )
    .unwrap();
    drop(store);

    let engine = new_engine(&cache);

    // Verify sticky closed on US01 2026-01 AND soft_closed on US01 2027-01 (DE01/MX01 still open!)
    let res = call(engine, json!({ "op": "erp.journal", "workspace": ws }));
    assert_eq!(res["ok"], true, "{res}");
    let companies = res["result"]["ob52"]["companies"].as_array().unwrap();
    let us = companies.iter().find(|c| c["company"] == "US01").unwrap();
    assert_eq!(us["periods"][0]["period"], "2026-01");
    assert_eq!(
        us["periods"][0]["status"], "closed",
        "sticky PeriodStatus::Closed must ignore subsequent raw period.opened: {us}"
    );
    assert_eq!(us["periods"][12]["period"], "2026-13");
    assert_eq!(us["periods"][13]["period"], "2027-01");
    assert_eq!(us["periods"][13]["status"], "soft_closed");
    assert_eq!(us["periods"][13]["posting_allowed"], false);
    assert_eq!(us["next_fy_p01_status"], "soft_closed");

    let de = companies.iter().find(|c| c["company"] == "DE01").unwrap();
    assert_eq!(de["next_fy_p01_status"], "open");

    // Flexible period filter formats: "P09", "FY2026-P09", "2026"
    for pfmt in ["P09", "FY2026-P09", "2026-09"] {
        let r = call(
            engine,
            json!({ "op": "erp.journal", "workspace": ws, "period": pfmt }),
        );
        assert_eq!(r["ok"], true, "period filter {pfmt} failed: {r}");
        let entries = r["result"]["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1, "expected 1 Sept JE for {pfmt}: {entries:?}");
        assert_eq!(entries[0]["id"], "JE-US-REV-2026-09");
    }

    unsafe { bc_engine_free(engine) };
}

#[test]
fn erp_ffi_phase3_copilot_decide_agent_oracle_guard_and_action_specific_rbac() {
    use bomcad_copilots::SapTargetSystem;

    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-copilot-rbac");
    let cache = tmp.path().join("cache");
    build_volttrack_phase3_workspace(&ws);

    // Enqueue a BreakSapBomCycle proposal requiring Role::Engineer (ApproveEco permission).
    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let agent = Actor {
        id: "sap-repair-copilot".into(),
        display_name: "SAP Repair Copilot".into(),
        roles: vec![Role::Agent],
        allowed_companies: Vec::new(),
        allowed_plants: Vec::new(),
    };
    let mut queue = ApprovalQueue::replay(&store).unwrap();
    queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-BOM-CYC-01".into()),
                copilot_kind: CopilotKind::SapDirtyDataRepair,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Break circular SAP STPO edge CYC-B -> CYC-A".into(),
                summary: "Removes circular reference in SAP BOM.".into(),
                severity: ProposalSeverity::Critical,
                required_human_roles: vec![Role::Engineer],
                evidence: json!({ "cycle": ["CYC-A", "CYC-B", "CYC-A"] }),
                action_payload: ProposalAction::BreakSapBomCycle {
                    target_system: SapTargetSystem::S4Hana,
                    company: CompanyCode::new("US01"),
                    plant: Some(PlantId::new("US-01")),
                    cycle_path: vec!["CYC-A".into(), "CYC-B".into(), "CYC-A".into()],
                    edge_parent: "CYC-B".into(),
                    edge_child: "CYC-A".into(),
                    bom_id: Some("BOM-CYC".into()),
                },
            },
        )
        .unwrap();
    drop(store);

    let engine = new_engine(&cache);

    // 1. Role::Agent gets `"forbidden"` even for a non-existent proposal_id (no existence oracle).
    let agent_missing = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "DOES-NOT-EXIST",
            "decision": "approve",
            "role": "agent"
        }),
    );
    assert_eq!(agent_missing["ok"], false);
    assert_eq!(agent_missing["error"]["code"], "forbidden");

    // 2. Authorized human role gets `"not_found"` for a non-existent proposal_id.
    let human_missing = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "DOES-NOT-EXIST",
            "decision": "approve",
            "role": "admin"
        }),
    );
    assert_eq!(human_missing["ok"], false);
    assert_eq!(human_missing["error"]["code"], "not_found");

    // 3. Buyer cannot approve an Engineer-only BreakSapBomCycle proposal (`"forbidden"`).
    let buyer_denied = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-BOM-CYC-01",
            "decision": "approve",
            "role": "buyer"
        }),
    );
    assert_eq!(buyer_denied["ok"], false);
    assert_eq!(buyer_denied["error"]["code"], "forbidden");

    // 4. Engineer approves & executes BreakSapBomCycle cleanly!
    let eng_app = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-BOM-CYC-01",
            "decision": "approve",
            "role": "engineer",
            "actor": "elena-lead-eng"
        }),
    );
    assert_eq!(eng_app["ok"], true, "{eng_app}");
    let eng_exec = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-BOM-CYC-01",
            "decision": "execute",
            "role": "engineer",
            "actor": "elena-lead-eng"
        }),
    );
    assert_eq!(eng_exec["ok"], true, "{eng_exec}");
    assert_eq!(eng_exec["result"]["proposal"]["status"], "executed");
    assert_eq!(
        eng_exec["result"]["proposal"]["execution_result"]["action"],
        "break_sap_bom_cycle"
    );

    unsafe { bc_engine_free(engine) };
}

// ============================================================================
// Red-Team RT-1 / RT-3 / RT-4 Permanent Regression Tests
// ============================================================================

#[test]
fn rt3_p0_05_06_copilot_decide_auditor_oracle_guard_and_fail_closed_scoping() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-copilot-scoping");
    let cache = tmp.path().join("cache");
    build_volttrack_phase3_workspace(&ws);

    // Add a DE01/DE-01 proposal alongside the existing US01/US-01 proposals.
    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let agent = Actor {
        id: "de-copilot-agent".into(),
        display_name: "DE Copilot Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: Vec::new(),
        allowed_plants: Vec::new(),
    };
    let mut queue = ApprovalQueue::replay(&store).unwrap();
    queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-DE-001".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("DE01"),
                plant: Some(PlantId::new("DE-01")),
                title: "Expedite 12 M VT-CU-BUSBAR for DE-01".into(),
                summary: "DE01 replenishment proposal.".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer],
                evidence: json!({ "part_id": "VT-CU-BUSBAR" }),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-DE-CU-01".into(),
                    vendor_id: VendorId::new("V-NORDDRIVE"),
                    part_id: PartId::new("VT-CU-BUSBAR"),
                    description: "Copper Busbar DE".into(),
                    quantity: dec("12"),
                    unit: Unit::M,
                    unit_price: dec("38.00"),
                    currency: Currency::EUR,
                    functional_currency: Currency::EUR,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2027, 1, 25),
                    lead_days: 5,
                    expedite: true,
                },
            },
        )
        .unwrap();
    drop(store);

    let engine = new_engine(&cache);

    // 1. Role::Auditor-only gets `"forbidden"` even on a NON-EXISTENT proposal_id (no oracle!).
    let auditor_missing = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "NONEXISTENT-ORACLE-PROBE",
            "decision": "approve",
            "role": "auditor"
        }),
    );
    assert_eq!(auditor_missing["ok"], false);
    assert_eq!(
        auditor_missing["error"]["code"], "forbidden",
        "Auditor-only must be rejected upfront before proposal lookup: {auditor_missing}"
    );

    // 2. Role::Agent + Role::Auditor combo also has no WriteDraft human role -> upfront `"forbidden"`.
    let agent_auditor = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "NONEXISTENT-ORACLE-PROBE",
            "decision": "reject",
            "role": "agent,auditor"
        }),
    );
    assert_eq!(agent_auditor["ok"], false);
    assert_eq!(agent_auditor["error"]["code"], "forbidden");

    // 3. Empty companies/plants allowlist must be rejected with `"bad_request"` (never wildcard).
    let empty_co = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-DE-001",
            "decision": "approve",
            "role": "buyer",
            "companies": []
        }),
    );
    assert_eq!(empty_co["ok"], false);
    assert_eq!(empty_co["error"]["code"], "bad_request");

    // 4. Unknown plant scope fails closed with `"forbidden"`.
    let unknown_plant = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-DE-001",
            "decision": "approve",
            "role": "buyer",
            "plants": ["ZZ-99"]
        }),
    );
    assert_eq!(unknown_plant["ok"], false);
    assert_eq!(unknown_plant["error"]["code"], "forbidden");

    // 5. Contradictory companies + plants scope fails closed with `"forbidden"`.
    let conflict_scope = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-DE-001",
            "decision": "approve",
            "role": "buyer",
            "companies": ["US01"],
            "plants": ["DE-01"]
        }),
    );
    assert_eq!(conflict_scope["ok"], false);
    assert_eq!(conflict_scope["error"]["code"], "forbidden");

    // 6. Plant-only scope `plants: ["DE-01"]` derives DE01 fail-closed:
    //    cannot approve US01's PROP-VT-001 (`"forbidden"`).
    let cross_co_denied = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-VT-001",
            "decision": "approve",
            "role": "buyer",
            "plants": ["DE-01"]
        }),
    );
    assert_eq!(cross_co_denied["ok"], false);
    assert_eq!(cross_co_denied["error"]["code"], "forbidden");

    // 7. Approving DE01's PROP-DE-001 with `plants: ["DE-01"]` succeeds AND returns a
    //    strictly actor-scoped summary (total == 1, NOT 4 across US01 + DE01!).
    let de_approved = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws,
            "proposal_id": "PROP-DE-001",
            "decision": "approve",
            "role": "buyer",
            "actor": "hans-de-buyer",
            "plants": ["DE-01"]
        }),
    );
    assert_eq!(de_approved["ok"], true, "{de_approved}");
    assert_eq!(de_approved["result"]["proposal"]["status"], "approved");
    assert_eq!(
        de_approved["result"]["summary"]["total"], 1,
        "summary must be scoped strictly to DE01/DE-01 actor: {}",
        de_approved["result"]["summary"]
    );
    assert_eq!(de_approved["result"]["summary"]["approved"], 1);
    assert_eq!(de_approved["result"]["summary"]["pending_approval"], 0);

    unsafe { bc_engine_free(engine) };
}

#[cfg(unix)]
#[test]
fn rt1_rt3_part_360_symlink_cad_and_intermediate_symlink_rejected() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let outside = tmp.path().join("outside-secret");
    fs::create_dir_all(&outside).unwrap();
    let cache = tmp.path().join("cache");
    let engine = new_engine(&cache);

    // Case A: `<workspace>/cad` itself is a symlink to an external directory.
    let ws_a = tmp.path().join("ws-symlink-cad");
    build_volttrack_phase3_workspace(&ws_a);
    let real_mesh = ws_a.join("cad").join("vt-mcr-valid.mesh");
    let outside_mesh = outside.join("vt-mcr-valid.mesh");
    fs::copy(&real_mesh, &outside_mesh).unwrap();
    fs::remove_dir_all(ws_a.join("cad")).unwrap();
    symlink(&outside, ws_a.join("cad")).unwrap();

    let res_a = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws_a,
            "part_id": "VT-MCR-600-ATEX"
        }),
    );
    assert_eq!(res_a["ok"], true, "{res_a}");
    assert!(
        res_a["result"]["mesh_path"].is_null(),
        "symlinked <workspace>/cad must be rejected: {}",
        res_a["result"]["mesh_path"]
    );

    // Case B: `<workspace>/cad` is a real directory, but `cad/sublink` is a symlinked
    // intermediate directory pointing outside `<workspace>/cad`.
    let ws_b = tmp.path().join("ws-symlink-intermediate");
    build_volttrack_phase3_workspace(&ws_b);
    symlink(&outside, ws_b.join("cad").join("sublink")).unwrap();
    let parts_path = ws_b.join("parts.json");
    let mut parts_val: Value =
        serde_json::from_str(&fs::read_to_string(&parts_path).unwrap()).unwrap();
    parts_val["parts"][0]["models"][0]["file"] = json!("cad/sublink/vt-mcr-valid.mesh");
    fs::write(&parts_path, serde_json::to_string_pretty(&parts_val).unwrap()).unwrap();
    // Remove direct mesh in cad/ so only the symlinked path exists for VT-MCR-600-ATEX.
    fs::remove_file(ws_b.join("cad").join("vt-mcr-valid.mesh")).unwrap();

    let res_b = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws_b,
            "part_id": "VT-MCR-600-ATEX"
        }),
    );
    assert_eq!(res_b["ok"], true, "{res_b}");
    assert!(
        res_b["result"]["mesh_path"].is_null(),
        "symlinked intermediate dir cad/sublink must be rejected: {}",
        res_b["result"]["mesh_path"]
    );

    // Case C: Real subdirectory `<workspace>/cad/sub/ok.mesh` resolves cleanly.
    let real_sub = ws_b.join("cad").join("sub");
    fs::create_dir_all(&real_sub).unwrap();
    fs::copy(&outside_mesh, real_sub.join("ok.mesh")).unwrap();
    parts_val["parts"][0]["models"][0]["file"] = json!("cad/sub/ok.mesh");
    fs::write(&parts_path, serde_json::to_string_pretty(&parts_val).unwrap()).unwrap();

    let res_c = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws_b,
            "part_id": "VT-MCR-600-ATEX"
        }),
    );
    assert_eq!(res_c["ok"], true, "{res_c}");
    assert!(
        res_c["result"]["mesh_path"]
            .as_str()
            .is_some_and(|p| p.ends_with("cad/sub/ok.mesh")),
        "real subdir mesh must resolve: {}",
        res_c["result"]["mesh_path"]
    );

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt3_rt4_part_360_scoping_po_6_event_replay_live_md04_and_token_boundary() {
    use bomcad_procure::{
        GoodsReceiptLineInput, GoodsReceiptRequest, MatchTolerance, VendorInvoice,
        VendorInvoiceLine, match_and_post_vendor_invoice,
    };

    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-part360-live");
    let cache = tmp.path().join("cache");
    build_volttrack_phase3_workspace(&ws);

    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("rt4-admin");

    // 1. Full 6-event PO lifecycle in US01 (`PO-SHARED-100`: drafted -> approved -> received ->
    //    invoice_matched -> closed) + SAME PO ID `PO-SHARED-100` in DE01 (drafted -> approved ->
    //    partially received 3 of 10) + cancelled PO in US01 (`PO-US-CANCEL`).
    let mut po_us = PurchaseOrder::draft(
        "PO-SHARED-100",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("V-NORDDRIVE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MOTOR-IEC100"),
            description: "US Shared PO Motor".into(),
            ordered_qty: dec("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1180.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2027, 1, 18)),
        }],
        &admin,
        &store,
        "rt4-test",
    )
    .unwrap();
    po_us.approve(&admin, &store, "rt4-test").unwrap();
    po_us
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-US-SHARED-1".into(),
                receipt_date: d(2027, 1, 10),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("5"),
                    lot_id: None,
                    storage_location: Some("RAW1".into()),
                }],
            },
            &admin,
            &store,
            "rt4-test",
        )
        .unwrap();
    let inv = VendorInvoice {
        invoice_id: "INV-US-SHARED-1".into(),
        company: CompanyCode::new("US01"),
        vendor_id: VendorId::new("V-NORDDRIVE"),
        po_id: "PO-SHARED-100".into(),
        invoice_date: d(2027, 1, 11),
        posting_date: d(2027, 1, 11),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("VT-MOTOR-IEC100"),
            invoiced_qty: dec("5"),
            invoiced_unit_price: dec("1180.00"),
            invoiced_amount: None,
        }],
    };
    let match_res = match_and_post_vendor_invoice(
        &mut po_us,
        &inv,
        &MatchTolerance::strict(),
        &admin,
        &store,
        "rt4-test",
    )
    .unwrap();
    assert!(
        matches!(match_res, bomcad_procure::ThreeWayMatchResult::Matched { .. }),
        "3-way match must succeed: {match_res:?}"
    );
    po_us.close(&admin, &store, "rt4-test").unwrap();

    // Same PO ID `PO-SHARED-100` in DE01 — must NOT collide with US01!
    let mut po_de = PurchaseOrder::draft(
        "PO-SHARED-100",
        CompanyCode::new("DE01"),
        PlantId::new("DE-01"),
        VendorId::new("V-NORDDRIVE"),
        Currency::EUR,
        Currency::EUR,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MOTOR-IEC100"),
            description: "DE Shared PO Motor".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1050.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2027, 1, 20)),
        }],
        &admin,
        &store,
        "rt4-test",
    )
    .unwrap();
    po_de.approve(&admin, &store, "rt4-test").unwrap();
    po_de
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-DE-SHARED-1".into(),
                receipt_date: d(2027, 1, 12),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("3"),
                    lot_id: None,
                    storage_location: Some("RAW1".into()),
                }],
            },
            &admin,
            &store,
            "rt4-test",
        )
        .unwrap();

    let mut po_cancel = PurchaseOrder::draft(
        "PO-US-CANCEL",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("V-NORDDRIVE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MOTOR-IEC100"),
            description: "Cancelled Motor PO".into(),
            ordered_qty: dec("4"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1180.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &admin,
        &store,
        "rt4-test",
    )
    .unwrap();
    po_cancel
        .cancel("Superseded by contract", &admin, &store, "rt4-test")
        .unwrap();

    // 2. Post live +10 EA Unrestricted GR in US01/US-01 for VT-MOTOR-IEC100 (14 -> 24 EA)
    //    so MD04 starting_stock must update live from StockLedger!
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer("rt4-test")
        .with_company_currency(CompanyCode::new("US01"), Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "VT-MOTOR-IEC100",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW1",
            "VT-MOTOR-IEC100",
            Qty::new(dec("10"), Unit::Ea),
            dec("1180.00"),
            d(2027, 1, 13),
            "PO-LIVE-GR-10",
        ),
    )
    .unwrap();
    drop(store);

    // 3. Inject P-1 and P-10 parts plus a CAD-DRIFT anomaly mentioning ONLY `P-10` into
    //    parts.json + erp_state.json to verify token-boundary matching in `anomaly_touches_part`.
    let parts_path = ws.join("parts.json");
    let mut parts_val: Value =
        serde_json::from_str(&fs::read_to_string(&parts_path).unwrap()).unwrap();
    let parts_arr = parts_val["parts"].as_array_mut().unwrap();
    parts_arr.push(json!({ "id": "P-1", "name": "Pin 1", "kind": "bought", "unit": "ea" }));
    parts_arr.push(json!({ "id": "P-10", "name": "Pin 10", "kind": "bought", "unit": "ea" }));
    fs::write(&parts_path, serde_json::to_string_pretty(&parts_val).unwrap()).unwrap();

    let state_path = ws.join("state").join("erp_state.json");
    let mut state_val: Value =
        serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    state_val["sap_audit"] = json!({
        "summary": {
            "total_anomalies": 1,
            "critical_count": 0,
            "error_count": 1,
            "warning_count": 0,
            "rescue_plan_count": 0,
            "total_rescued_qty": "0",
            "by_category": { "cad_erp_drift": 1 }
        },
        "anomalies": [{
            "code": "CAD-DRIFT-P10",
            "severity": "error",
            "category": "cad_erp_drift",
            "entities": ["US01"],
            "record_id": "BOM/P-10",
            "description": "CAD mass mismatch on part P-10 in US01",
            "remediation": "Re-sync P-10 CAD drawing",
            "rescue_plan": null
        }],
        "rescue_plans": []
    });
    fs::write(&state_path, serde_json::to_string_pretty(&state_val).unwrap()).unwrap();

    let engine = new_engine(&cache);

    // Unscoped VT-MOTOR-IEC100 check:
    let unscoped = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws,
            "part_id": "VT-MOTOR-IEC100"
        }),
    );
    assert_eq!(unscoped["ok"], true, "{unscoped}");
    let ur = &unscoped["result"];
    // Live StockLedger unrestricted overlay: 6 + 8 + 10 = 24 EA in US-01!
    assert_eq!(
        ur["md04"]["starting_stock"], "24",
        "MD04 starting_stock must reflect live StockLedger unrestricted receipt: {}",
        ur["md04"]
    );
    // 6-event PO replay: DE01 PO-SHARED-100 open (7 remaining, 3 received); US01 closed
    // PO-SHARED-100 & cancelled PO-US-CANCEL are NOT in open_purchase_orders!
    let open_pos = ur["open_purchase_orders"].as_array().unwrap();
    assert!(
        open_pos.iter().any(|p| {
            p["po_id"] == "PO-SHARED-100"
                && p["company"] == "DE01"
                && p["status"] == "partiallyreceived"
                && p["received_qty"] == "3"
                && p["open_qty"] == "7"
        }),
        "expected DE01 partially received PO-SHARED-100: {open_pos:?}"
    );
    assert!(
        !open_pos
            .iter()
            .any(|p| p["po_id"] == "PO-SHARED-100" && p["company"] == "US01"),
        "closed US01 PO-SHARED-100 must not appear in open_purchase_orders: {open_pos:?}"
    );
    assert!(
        !open_pos.iter().any(|p| p["po_id"] == "PO-US-CANCEL"),
        "cancelled PO-US-CANCEL must not appear in open_purchase_orders: {open_pos:?}"
    );

    // Plant-only scoping `plant: "DE-01"` isolates DE01/DE-01 stock (5 EA) and DE01 POs only.
    let de_scoped = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws,
            "part_id": "VT-MOTOR-IEC100",
            "plant": "DE-01"
        }),
    );
    assert_eq!(de_scoped["ok"], true, "{de_scoped}");
    assert_eq!(de_scoped["result"]["stock"]["total_on_hand"], "5");
    assert!(
        de_scoped["result"]["open_purchase_orders"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["company"] == "DE01" && p["plant"] == "DE-01")
    );
    assert!(de_scoped["result"]["open_work_orders"].as_array().unwrap().is_empty());

    // Conflicting company + plant returns `"bad_request"`.
    let bad_scope = call(
        engine,
        json!({
            "op": "erp.part_360",
            "workspace": ws,
            "part_id": "VT-MOTOR-IEC100",
            "company": "US01",
            "plant": "DE-01"
        }),
    );
    assert_eq!(bad_scope["ok"], false);
    assert_eq!(bad_scope["error"]["code"], "bad_request");

    // Token-boundary check: P-1 must NOT match P-10 anomaly, while P-10 DOES match!
    let p1 = call(
        engine,
        json!({ "op": "erp.part_360", "workspace": ws, "part_id": "P-1" }),
    );
    assert_eq!(p1["ok"], true, "{p1}");
    assert_eq!(
        p1["result"]["sap_anomalies_count"], 0,
        "P-1 must NOT substring-match P-10 anomaly: {}",
        p1["result"]["sap_anomalies"]
    );
    let p10 = call(
        engine,
        json!({ "op": "erp.part_360", "workspace": ws, "part_id": "P-10" }),
    );
    assert_eq!(p10["ok"], true, "{p10}");
    assert_eq!(p10["result"]["sap_anomalies_count"], 1);
    assert_eq!(p10["result"]["sap_anomalies"][0]["code"], "CAD-DRIFT-P10");

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt1_rt4_part_360_currency_source_parity_fx_rollup_fail_closed_and_non_eur_fx_table() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-fx-currency");
    let cache = tmp.path().join("cache");
    build_volttrack_phase3_workspace(&ws);

    // 1. Post US01 USD StockLedger balance for `VT-SLIPRING-8P` while its `primary_mrp` is at
    //    `DE-01` (EUR, unit_cost = 520.00): `material_master.currency` MUST stay `EUR` (same
    //    source as `unit_cost`), NOT `USD` from `first_pos`!
    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("fx-admin");
    let policy = LedgerPolicy::new(Currency::USD)
        .with_writer("fx-test")
        .with_company_currency(CompanyCode::new("US01"), Currency::USD);
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW1",
            "VT-SLIPRING-8P",
            Qty::new(dec("2"), Unit::Ea),
            dec("600.00"),
            d(2027, 1, 14),
            "PO-US-SLIP-1",
        ),
    )
    .unwrap();
    drop(store);

    // 2. Replace `fx_table` with ONLY non-EUR/MXN rate `JPY -> USD = 0.01` and add a JPY plant
    //    `JP-01` (company `JP01`, currency `JPY`, 0 minor units!) with assembly `ASM-US` ->
    //    child `CHILD-JP` (qty 2, unit_cost 15000 JPY).
    let state_path = ws.join("state").join("erp_state.json");
    let mut state_val: Value =
        serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    state_val["companies"].as_array_mut().unwrap().push(json!({
        "code": "JP01",
        "legal_name": "VoltTrack Japan KK",
        "country_iso2": "JP",
        "functional_currency": "JPY",
        "tax_id": "T1234567890123",
        "fiscal_year_start_month": 1,
        "erp_origin": "native"
    }));
    state_val["plants"].as_array_mut().unwrap().push(json!({
        "id": "JP-01",
        "company": "JP01",
        "name": "Osaka Plant",
        "city": "Osaka",
        "country_iso2": "JP",
        "calendar_id": "US-01-STD",
        "default_storage_location": "RAW1"
    }));
    state_val["fx_table"] = json!({
        "rates": [{
            "from": "JPY",
            "to": "USD",
            "rate": "0.01",
            "as_of": "2026-01-01",
            "source": "BOJ"
        }]
    });
    state_val["mrp_input"]["parts"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "part_id": "ASM-US",
            "plant": "US-01",
            "lead_days": 5,
            "safety_stock": "0",
            "lot_sizing": "lot_for_lot",
            "make_or_buy": "make",
            "unit_cost": "350.00"
        }));
    state_val["mrp_input"]["parts"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "part_id": "CHILD-JP",
            "plant": "JP-01",
            "lead_days": 7,
            "safety_stock": "0",
            "lot_sizing": "lot_for_lot",
            "make_or_buy": "buy",
            "unit_cost": "15000"
        }));
    state_val["mrp_input"]["bom_edges"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "parent": "ASM-US",
            "child": "CHILD-JP",
            "qty_per": "2",
            "scrap_rate": "0"
        }));
    fs::write(&state_path, serde_json::to_string_pretty(&state_val).unwrap()).unwrap();

    let engine = new_engine(&cache);

    // Check currency-source parity on VT-SLIPRING-8P:
    let slip = call(
        engine,
        json!({ "op": "erp.part_360", "workspace": ws, "part_id": "VT-SLIPRING-8P" }),
    );
    assert_eq!(slip["ok"], true, "{slip}");
    assert_eq!(slip["result"]["material_master"]["unit_cost"], "520.00");
    assert_eq!(
        slip["result"]["material_master"]["currency"], "EUR",
        "currency must match primary_mrp source (EUR), not first_pos (USD): {}",
        slip["result"]["material_master"]
    );

    // Check non-EUR/MXN `parse_state_fx_table` + JPY 0-minor-unit formatting + FX rollup:
    // 2 * 15000 JPY = 30000 JPY * 0.01 = 300.00 USD!
    let asm = call(
        engine,
        json!({ "op": "erp.part_360", "workspace": ws, "part_id": "ASM-US" }),
    );
    assert_eq!(asm["ok"], true, "{asm}");
    assert_eq!(asm["result"]["bom"]["currency"], "USD");
    assert_eq!(asm["result"]["bom"]["rolled_up_material_cost"], "300.00");
    assert!(asm["result"]["bom"]["rollup_error"].is_null());
    assert_eq!(asm["result"]["bom"]["components"][0]["currency"], "JPY");
    assert_eq!(
        asm["result"]["bom"]["components"][0]["unit_cost"], "15000",
        "JPY amount must format with 0 minor units: {}",
        asm["result"]["bom"]["components"][0]
    );
    assert_eq!(asm["result"]["bom"]["components"][0]["extended_cost"], "300.00");

    // Check missing EUR/USD rate fails closed on VT-MCR-600-ATEX (never sums EUR into USD!).
    let mcr = call(
        engine,
        json!({ "op": "erp.part_360", "workspace": ws, "part_id": "VT-MCR-600-ATEX" }),
    );
    assert_eq!(mcr["ok"], true, "{mcr}");
    assert!(
        mcr["result"]["bom"]["rolled_up_material_cost"].is_null(),
        "missing EUR/USD rate must fail closed with null rolled_up_material_cost: {}",
        mcr["result"]["bom"]
    );
    assert!(mcr["result"]["bom"]["rollup_error"].as_str().is_some());

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt1_rt3_journal_fagl_fcv_side_ob52_p13_lock_and_minor_units() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-journal-rt");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(ws.join("state")).unwrap();

    let kwd = Currency::new("KWD").unwrap();
    let state_json = json!({
        "schema_version": 1,
        "workspace_name": "MultiCurrency Journal RT",
        "fiscal_year": 2026,
        "companies": [
            {
                "code": "US01",
                "legal_name": "US Corp",
                "country_iso2": "US",
                "functional_currency": "USD",
                "tax_id": "84-1111111",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            },
            {
                "code": "JP01",
                "legal_name": "Japan KK",
                "country_iso2": "JP",
                "functional_currency": "JPY",
                "tax_id": "T123",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            },
            {
                "code": "KW01",
                "legal_name": "Kuwait Co",
                "country_iso2": "KW",
                "functional_currency": "KWD",
                "tax_id": "KW-1",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            }
        ],
        "plants": []
    });
    fs::write(
        ws.join("state").join("erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();

    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("journal-rt-admin");
    let fin = FinanceEngine::new("journal-rt-test");

    // 1. Post an FAGL_FCV functional-only FX revaluation entry (tx debit = 0, tx credit = 0;
    //    line 1 functional_debit = 150, line 2 functional_credit = 150).
    let mut fcv_dr = JournalLine::debit(
        accounts::FX_UNREALIZED_GAIN_LOSS,
        Decimal::ZERO,
        Currency::EUR,
        "FAGL_FCV unrealized FX loss (functional-only DR)",
    );
    fcv_dr.functional_currency = Currency::USD;
    fcv_dr.functional_debit = dec("150.00");
    fcv_dr.functional_credit = Decimal::ZERO;

    let mut fcv_cr = JournalLine::credit(
        accounts::ACCOUNTS_PAYABLE,
        Decimal::ZERO,
        Currency::EUR,
        "FAGL_FCV AP balance adjustment (functional-only CR)",
    );
    fcv_cr.functional_currency = Currency::USD;
    fcv_cr.functional_debit = Decimal::ZERO;
    fcv_cr.functional_credit = dec("150.00");

    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-FAGL-FCV-01".into(),
            company: CompanyCode::new("US01"),
            posting_date: d(2026, 11, 30),
            document_date: d(2026, 11, 30),
            period: FiscalPeriod::new(2026, 11).unwrap(),
            reference: "FAGL_FCV-2026-11".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![fcv_dr, fcv_cr],
            posted_by: "controller-us".into(),
        },
    )
    .unwrap();

    // 2. Post JPY (0 minor units) and KWD (3 minor units) journal entries.
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-JP-01".into(),
            company: CompanyCode::new("JP01"),
            posting_date: d(2026, 11, 15),
            document_date: d(2026, 11, 15),
            period: FiscalPeriod::new(2026, 11).unwrap(),
            reference: "INV-JP-01".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::CASH, dec("10000"), Currency::JPY, "JPY cash"),
                JournalLine::credit(
                    accounts::PRODUCT_REVENUE,
                    dec("10000"),
                    Currency::JPY,
                    "JPY rev",
                ),
            ],
            posted_by: "controller-jp".into(),
        },
    )
    .unwrap();
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-KW-01".into(),
            company: CompanyCode::new("KW01"),
            posting_date: d(2026, 11, 16),
            document_date: d(2026, 11, 16),
            period: FiscalPeriod::new(2026, 11).unwrap(),
            reference: "INV-KW-01".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::CASH, dec("12.345"), kwd, "KWD cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec("12.345"), kwd, "KWD rev"),
            ],
            posted_by: "controller-kw".into(),
        },
    )
    .unwrap();

    // 3. Leave US01 2026-12 OPEN, but hard-close US01 2026-13 -> must lock 2026-12!
    fin.close_period(
        &store,
        &admin,
        &CompanyCode::new("US01"),
        FiscalPeriod::new(2026, 13).unwrap(),
    )
    .unwrap();
    drop(store);

    let engine = new_engine(&cache);

    // Unfiltered query (USD + JPY + KWD): mixed currencies omit scalar totals; minor units exact.
    let all = call(engine, json!({ "op": "erp.journal", "workspace": ws }));
    assert_eq!(all["ok"], true, "{all}");
    let summary = &all["result"]["summary"];
    assert!(summary["total_functional_debits"].is_null());
    assert!(summary["total_functional_credits"].is_null());
    assert!(summary["difference"].is_null());
    assert_eq!(summary["totals_by_currency"]["USD"]["debits"], "150.00");
    assert_eq!(summary["totals_by_currency"]["JPY"]["debits"], "10000");
    assert_eq!(summary["totals_by_currency"]["KWD"]["debits"], "12.345");

    // Verify FAGL_FCV functional-only lines have correct debit/credit sides!
    let entries = all["result"]["entries"].as_array().unwrap();
    let fcv = entries.iter().find(|e| e["id"] == "JE-FAGL-FCV-01").unwrap();
    assert_eq!(fcv["lines"][0]["side"], "debit", "FAGL_FCV DR line: {fcv}");
    assert_eq!(
        fcv["lines"][1]["side"], "credit",
        "FAGL_FCV functional-only CR line must have side == credit: {fcv}"
    );

    // Verify OB52 matrix includes 2026-13 AND factors 2026-13 Closed lock into 2026-12!
    let us_ob52 = all["result"]["ob52"]["companies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["company"] == "US01")
        .unwrap();
    assert_eq!(us_ob52["fy_p13_status"], "closed");
    let dec_cell = &us_ob52["periods"][11];
    assert_eq!(dec_cell["period"], "2026-12");
    assert_eq!(dec_cell["status"], "open");
    assert_eq!(dec_cell["locked_by_p13"], true);
    assert_eq!(
        dec_cell["posting_allowed"], false,
        "2026-12 must have posting_allowed == false when 2026-13 is Closed: {dec_cell}"
    );
    let p13_cell = &us_ob52["periods"][12];
    assert_eq!(p13_cell["period"], "2026-13");
    assert_eq!(p13_cell["status"], "closed");
    assert_eq!(p13_cell["posting_allowed"], false);

    // Single-currency JPY filter emits exact 0dp scalar totals!
    let jp_only = call(
        engine,
        json!({ "op": "erp.journal", "workspace": ws, "company": "JP01" }),
    );
    assert_eq!(jp_only["ok"], true, "{jp_only}");
    assert_eq!(jp_only["result"]["summary"]["functional_currency"], "JPY");
    assert_eq!(jp_only["result"]["summary"]["total_functional_debits"], "10000");
    assert_eq!(jp_only["result"]["summary"]["total_functional_credits"], "10000");
    assert_eq!(jp_only["result"]["summary"]["difference"], "0");

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt1_p1_8_journal_multi_tx_currency_and_ob52_occurred_at_order() {
    use bomcad_erp_core::{EventEnvelope, PeriodStatus};
    use chrono::{TimeZone, Utc};

    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-rt1-p1-8");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(ws.join("state")).unwrap();

    let state_json = json!({
        "schema_version": 1,
        "workspace_name": "RT1-P1-8 Journal & OB52",
        "fiscal_year": 2026,
        "companies": [
            {
                "code": "US01",
                "legal_name": "VoltTrack US Inc.",
                "country_iso2": "US",
                "functional_currency": "USD",
                "tax_id": "84-2190441",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            }
        ],
        "plants": []
    });
    fs::write(
        ws.join("state").join("erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();

    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("rt1-admin");
    let fin = FinanceEngine::new("rt1-p1-8");

    // 1. Multi-transaction-currency entry: balanced EUR legs (100 EUR = 110 USD) +
    //    balanced USD legs (50 USD = 50 USD) in the same JournalEntry!
    let mut eur_dr = JournalLine::debit(accounts::CASH, dec("100.00"), Currency::EUR, "EUR leg DR");
    eur_dr.functional_currency = Currency::USD;
    eur_dr.functional_debit = dec("110.00");
    eur_dr.functional_credit = Decimal::ZERO;

    let mut eur_cr = JournalLine::credit(
        accounts::ACCOUNTS_RECEIVABLE,
        dec("100.00"),
        Currency::EUR,
        "EUR leg CR",
    );
    eur_cr.functional_currency = Currency::USD;
    eur_cr.functional_debit = Decimal::ZERO;
    eur_cr.functional_credit = dec("110.00");

    let usd_dr = JournalLine::debit(accounts::CASH, dec("50.00"), Currency::USD, "USD leg DR");
    let usd_cr = JournalLine::credit(
        accounts::PRODUCT_REVENUE,
        dec("50.00"),
        Currency::USD,
        "USD leg CR",
    );

    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-MIXED-TX-01".into(),
            company: CompanyCode::new("US01"),
            posting_date: d(2026, 10, 15),
            document_date: d(2026, 10, 15),
            period: FiscalPeriod::new(2026, 10).unwrap(),
            reference: "FX-MULTI-TX".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![eur_dr.clone(), eur_cr.clone(), usd_dr, usd_cr],
            posted_by: "rt1-admin".into(),
        },
    )
    .unwrap();

    // Single-tx-currency foreign entry (EUR only, USD functional) for control comparison.
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-SINGLE-TX-EUR".into(),
            company: CompanyCode::new("US01"),
            posting_date: d(2026, 10, 16),
            document_date: d(2026, 10, 16),
            period: FiscalPeriod::new(2026, 10).unwrap(),
            reference: "SINGLE-EUR".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![eur_dr, eur_cr],
            posted_by: "rt1-admin".into(),
        },
    )
    .unwrap();

    // 2. Append period.soft_closed with LATER occurred_at FIRST (lower seq),
    //    then period.opened with EARLIER occurred_at SECOND (higher seq).
    //    FinanceEngine::period_status orders by (occurred_at, id) -> SoftClosed!
    let t_early = Utc.with_ymd_and_hms(2026, 11, 10, 12, 0, 0).unwrap();
    let t_late = Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0).unwrap();

    let ev_soft_close_late = EventEnvelope::new(
        CompanyCode::new("US01"),
        None,
        "controller",
        "test",
        "period",
        "2026-11",
        "period.soft_closed",
        json!({ "period": { "year": 2026, "period": 11 }, "status": "soft_closed" }),
    )
    .with_occurred_at(t_late);
    let ev_open_early = EventEnvelope::new(
        CompanyCode::new("US01"),
        None,
        "controller",
        "test",
        "period",
        "2026-11",
        "period.opened",
        json!({ "period": { "year": 2026, "period": 11 }, "status": "open" }),
    )
    .with_occurred_at(t_early);

    let appended1 = store.append(&[ev_soft_close_late]).unwrap();
    let appended2 = store.append(&[ev_open_early]).unwrap();
    assert!(
        appended1[0].seq.unwrap() < appended2[0].seq.unwrap(),
        "soft_closed must have lower seq than backdated opened"
    );
    assert_eq!(
        fin.period_status(&store, &CompanyCode::new("US01"), FiscalPeriod::new(2026, 11).unwrap())
            .unwrap(),
        PeriodStatus::SoftClosed
    );
    drop(store);

    let engine = new_engine(&cache);
    let res = call(engine, json!({ "op": "erp.journal", "workspace": ws }));
    assert_eq!(res["ok"], true, "{res}");

    let entries = res["result"]["entries"].as_array().unwrap();
    let mixed = entries.iter().find(|e| e["id"] == "JE-MIXED-TX-01").unwrap();
    assert_eq!(mixed["currency"], "MIXED", "mixed tx currencies must report MIXED: {mixed}");
    assert!(
        mixed["total_debit"].is_null(),
        "mixed tx currencies must NOT sum EUR+USD into total_debit: {mixed}"
    );
    assert!(
        mixed["total_credit"].is_null(),
        "mixed tx currencies must NOT sum EUR+USD into total_credit: {mixed}"
    );
    assert_eq!(mixed["functional_currency"], "USD");
    assert_eq!(mixed["total_functional_debit"], "160.00");
    assert_eq!(mixed["total_functional_credit"], "160.00");
    assert_eq!(mixed["is_balanced"], true);

    let single = entries.iter().find(|e| e["id"] == "JE-SINGLE-TX-EUR").unwrap();
    assert_eq!(single["currency"], "EUR");
    assert_eq!(single["total_debit"], "100.00");
    assert_eq!(single["total_credit"], "100.00");
    assert_eq!(single["functional_currency"], "USD");
    assert_eq!(single["total_functional_debit"], "110.00");
    assert_eq!(single["total_functional_credit"], "110.00");

    // Verify OB52 matrix agrees with FinanceEngine::period_status (SoftClosed, NOT Open)!
    let us_ob52 = res["result"]["ob52"]["companies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["company"] == "US01")
        .unwrap();
    let nov_cell = &us_ob52["periods"][10];
    assert_eq!(nov_cell["period"], "2026-11");
    assert_eq!(
        nov_cell["status"], "soft_closed",
        "OB52 must sort period events by (occurred_at, id), not seq: {nov_cell}"
    );
    assert_eq!(nov_cell["posting_allowed"], false);

    unsafe { bc_engine_free(engine) };
}

#[cfg(unix)]
#[test]
fn rt3_p1_4_copilot_decide_preserves_owner_only_unix_permissions_without_following_symlinks() {
    use bomcad_erp_core::JsonlSqliteStore;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = TempDir::new().unwrap();
    let cache = tmp.path().join("cache");
    let engine = new_engine(&cache);

    // Case A: Enterprise server.sqlite workspace with owner-only permissions (0700 dir / 0600 db)
    //         plus an external 0644 file referenced via a symlink inside `ledger/events/`.
    let ws_srv = tmp.path().join("ws-private-srv");
    build_volttrack_phase3_workspace(&ws_srv);
    let outside_target = tmp.path().join("outside-public.txt");
    fs::write(&outside_target, "do not chmod me").unwrap();
    fs::set_permissions(&outside_target, fs::Permissions::from_mode(0o644)).unwrap();
    fs::create_dir_all(ws_srv.join("ledger").join("events")).unwrap();
    symlink(&outside_target, ws_srv.join("ledger").join("events").join("trap.jsonl")).unwrap();

    fs::set_permissions(&ws_srv, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(ws_srv.join("server.sqlite"), fs::Permissions::from_mode(0o600)).unwrap();

    let approve = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws_srv,
            "proposal_id": "PROP-VT-001",
            "decision": "approve",
            "role": "buyer",
            "actor": "sec-buyer"
        }),
    );
    assert_eq!(approve["ok"], true, "{approve}");

    for fname in ["server.sqlite", "server.sqlite-wal", "server.sqlite-shm"] {
        let p = ws_srv.join(fname);
        if p.exists() {
            let mode = fs::symlink_metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode & 0o077,
                0,
                "private server workspace file {fname} leaked group/other bits: {mode:o}"
            );
        }
    }
    // Symlink target outside workspace MUST remain 0644 (never followed!).
    let outside_mode = fs::symlink_metadata(&outside_target).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        outside_mode, 0o644,
        "permission tightening must NEVER follow symlinks: got {outside_mode:o}"
    );

    // Case B: Tier 1 JsonlSqliteStore workspace set to 0700 dir with a 0400 read-only checkpoint.
    let ws_t1 = tmp.path().join("ws-private-t1");
    fs::create_dir_all(ws_t1.join("ledger").join("events")).unwrap();
    fs::create_dir_all(ws_t1.join("ledger").join("checkpoints")).unwrap();
    fs::create_dir_all(ws_t1.join("state")).unwrap();
    fs::write(ws_t1.join("state").join("erp_state.json"), "{}").unwrap();
    let ro_cp = ws_t1.join("ledger").join("checkpoints").join("readonly.json");
    fs::write(&ro_cp, "{}").unwrap();
    fs::set_permissions(&ro_cp, fs::Permissions::from_mode(0o400)).unwrap();

    let t1_store = JsonlSqliteStore::open(&ws_t1).unwrap();
    let agent = Actor {
        id: "t1-agent".into(),
        display_name: "T1 Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: Vec::new(),
        allowed_plants: Vec::new(),
    };
    let mut queue = ApprovalQueue::replay(&t1_store).unwrap();
    queue
        .propose(
            &t1_store,
            &agent,
            ProposalRequest {
                id: Some("PROP-T1-PRIV".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Tier 1 Private Proposal".into(),
                summary: "Test private Tier 1 permissions.".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer],
                evidence: json!({}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-T1-PRIV".into(),
                    vendor_id: VendorId::new("V-NORDDRIVE"),
                    part_id: PartId::new("VT-MOTOR-IEC100"),
                    description: "Motor".into(),
                    quantity: dec("1"),
                    unit: Unit::Ea,
                    unit_price: dec("1000.00"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2027, 1, 20),
                    lead_days: 5,
                    expedite: false,
                },
            },
        )
        .unwrap();
    drop(t1_store);

    // Restrict workspace dir to 0700 while leaving ledger files with group/other bits from creation.
    fs::set_permissions(&ws_t1, fs::Permissions::from_mode(0o700)).unwrap();

    let t1_approve = call(
        engine,
        json!({
            "op": "erp.copilot_decide",
            "workspace": ws_t1,
            "proposal_id": "PROP-T1-PRIV",
            "decision": "approve",
            "role": "buyer",
            "actor": "t1-buyer"
        }),
    );
    assert_eq!(t1_approve["ok"], true, "{t1_approve}");

    // Verify .bomcad, .bomcad/ledger.sqlite*, ledger, ledger/events, month subdirs & *.jsonl are owner-only!
    for dir in [
        ws_t1.join(".bomcad"),
        ws_t1.join("ledger"),
        ws_t1.join("ledger").join("events"),
        ws_t1.join("ledger").join("checkpoints"),
    ] {
        let mode = fs::symlink_metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o077, 0, "dir {} must be owner-only: {mode:o}", dir.display());
    }
    let t1_db_mode = fs::symlink_metadata(ws_t1.join(".bomcad").join("ledger.sqlite"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(t1_db_mode & 0o077, 0, "Tier 1 sqlite must be owner-only: {t1_db_mode:o}");

    let mut found_jsonl = false;
    for entry in fs::read_dir(ws_t1.join("ledger").join("events")).unwrap() {
        let p = entry.unwrap().path();
        let mode = fs::symlink_metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o077, 0, "events entry {} leaked bits: {mode:o}", p.display());
        if p.is_dir() {
            for child in fs::read_dir(&p).unwrap() {
                let cp = child.unwrap().path();
                if cp.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                    found_jsonl = true;
                }
                let cmode = fs::symlink_metadata(&cp).unwrap().permissions().mode() & 0o777;
                assert_eq!(cmode & 0o077, 0, "jsonl {} leaked bits: {cmode:o}", cp.display());
            }
        }
    }
    assert!(found_jsonl, "expected at least one Tier 1 jsonl shard");

    // 0400 read-only file must NOT be widened to 0600 (strip only 0o077 bits!).
    let ro_mode = fs::symlink_metadata(&ro_cp).unwrap().permissions().mode() & 0o777;
    assert_eq!(ro_mode, 0o400, "0400 file owner bits must not be widened: {ro_mode:o}");

    unsafe { bc_engine_free(engine) };
}

#[cfg(unix)]
#[test]
fn rt3_p0_2_and_p1_1_private_workspace_guard_rejects_dir_symlinks_preserves_special_bits_and_covers_open_workspace() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = TempDir::new().unwrap();
    let cache = tmp.path().join("cache");
    let engine = new_engine(&cache);

    // 1. Symlinked `.bomcad` and `ledger` pointing outside workspace must NEVER be descended into or chmodded!
    let ws_sym = tmp.path().join("ws-sym-priv");
    build_volttrack_phase3_workspace(&ws_sym);

    let ext_bomcad = tmp.path().join("ext-bomcad");
    let ext_cpq = ext_bomcad.join("cpq-cache");
    fs::create_dir_all(&ext_cpq).unwrap();
    let ext_db = ext_bomcad.join("ledger.sqlite");
    fs::write(&ext_db, b"external").unwrap();
    fs::set_permissions(&ext_bomcad, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&ext_cpq, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&ext_db, fs::Permissions::from_mode(0o644)).unwrap();

    let ext_ledger = tmp.path().join("ext-ledger");
    let ext_events = ext_ledger.join("events").join("2026-06");
    fs::create_dir_all(&ext_events).unwrap();
    let ext_shard = ext_events.join("ext.jsonl");
    fs::write(&ext_shard, "{}\n").unwrap();
    fs::set_permissions(&ext_ledger, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(ext_ledger.join("events"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&ext_events, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&ext_shard, fs::Permissions::from_mode(0o644)).unwrap();

    symlink(&ext_bomcad, ws_sym.join(".bomcad")).unwrap();
    symlink(&ext_ledger, ws_sym.join("ledger")).unwrap();
    fs::set_permissions(&ws_sym, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(ws_sym.join("server.sqlite"), fs::Permissions::from_mode(0o600)).unwrap();

    // Read-only `erp.journal` invokes `open_workspace` -> RAII PrivateWorkspacePermissionGuard!
    let journal = call(engine, json!({ "op": "erp.journal", "workspace": ws_sym }));
    assert_eq!(journal["ok"], true, "{journal}");

    // Outside symlink targets MUST keep their original 0o755 / 0o644 modes untouched!
    assert_eq!(fs::symlink_metadata(&ext_bomcad).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::symlink_metadata(&ext_cpq).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::symlink_metadata(&ext_db).unwrap().permissions().mode() & 0o777, 0o644);
    assert_eq!(fs::symlink_metadata(&ext_ledger).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::symlink_metadata(&ext_events).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::symlink_metadata(&ext_shard).unwrap().permissions().mode() & 0o777, 0o644);

    // Meanwhile real workspace server.sqlite & WAL sidecars MUST be owner-only!
    for fname in ["server.sqlite", "server.sqlite-wal", "server.sqlite-shm"] {
        let p = ws_sym.join(fname);
        if p.exists() {
            let mode = fs::symlink_metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode & 0o077, 0, "{fname} leaked group/other bits: {mode:o}");
        }
    }

    // 2. Special bits (sticky 0o1000 / setgid 0o2000) preserved when stripping 0o077,
    //    AND symlinked month subdir inside real `ledger/events/` is rejected fail-closed and never descended into!
    let ws_bits = tmp.path().join("ws-special-bits");
    let month_real = ws_bits.join("ledger").join("events").join("2026-07");
    let cp_dir = ws_bits.join("ledger").join("checkpoints");
    fs::create_dir_all(&month_real).unwrap();
    fs::create_dir_all(&cp_dir).unwrap();
    fs::create_dir_all(ws_bits.join("state")).unwrap();
    fs::write(ws_bits.join("state").join("erp_state.json"), "{}").unwrap();
    fs::set_permissions(&month_real, fs::Permissions::from_mode(0o2755)).unwrap();
    fs::set_permissions(&cp_dir, fs::Permissions::from_mode(0o1755)).unwrap();

    // Mark workspace root owner-only (0700) BEFORE opening via `erp.overview` (calls `open_workspace`).
    fs::set_permissions(&ws_bits, fs::Permissions::from_mode(0o700)).unwrap();

    let ov = call(engine, json!({ "op": "erp.overview", "workspace": ws_bits, "include_hsm": false }));
    assert_eq!(ov["ok"], true, "{ov}");

    let month_mode = fs::symlink_metadata(&month_real).unwrap().permissions().mode() & 0o7777;
    assert_eq!(
        month_mode, 0o2700,
        "setgid bit must be preserved while stripping 0o077: got {month_mode:o}"
    );
    let cp_mode = fs::symlink_metadata(&cp_dir).unwrap().permissions().mode() & 0o7777;
    assert_eq!(
        cp_mode, 0o1700,
        "sticky bit must be preserved while stripping 0o077: got {cp_mode:o}"
    );
    // `.bomcad` and `.bomcad/ledger.sqlite` created during `open_workspace` MUST be owner-only!
    let bomcad_mode = fs::symlink_metadata(ws_bits.join(".bomcad")).unwrap().permissions().mode() & 0o777;
    assert_eq!(bomcad_mode & 0o077, 0, ".bomcad leaked bits on open_workspace: {bomcad_mode:o}");
    let t1_db_mode = fs::symlink_metadata(ws_bits.join(".bomcad").join("ledger.sqlite"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(t1_db_mode & 0o077, 0, "Tier 1 ledger.sqlite leaked bits on open_workspace: {t1_db_mode:o}");

    // Now plant a symlinked month subdir inside real `ledger/events/` pointing outside the workspace:
    // `open_workspace` MUST reject it fail-closed AND the RAII permission guard MUST NOT descend into it!
    let ext_month = tmp.path().join("ext-month");
    fs::create_dir_all(&ext_month).unwrap();
    let ext_month_file = ext_month.join("outside.jsonl");
    fs::write(&ext_month_file, "{}\n").unwrap();
    fs::set_permissions(&ext_month, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&ext_month_file, fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&ext_month, ws_bits.join("ledger").join("events").join("2026-08")).unwrap();

    let ov_sym = call(engine, json!({ "op": "erp.overview", "workspace": ws_bits, "include_hsm": false }));
    assert_eq!(ov_sym["ok"], false, "symlinked month dir must fail closed: {ov_sym}");
    assert!(
        ov_sym["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("symlink rejected"),
        "expected symlink rejection error: {ov_sym}"
    );
    assert_eq!(fs::symlink_metadata(&ext_month).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::symlink_metadata(&ext_month_file).unwrap().permissions().mode() & 0o777, 0o644);

    unsafe { bc_engine_free(engine) };
}
