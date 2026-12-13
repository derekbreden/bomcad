use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use bomcad_configurator::ConfiguredQuote;
use bomcad_erp_core::{
    Actor, CompanyCode, CostCenter, Currency, EventFilter, EventStore, LotId, PartId, PlantId, Qty,
    Revision, SerialNo, TaxInvoice, Unit, WbsId,
};
use bomcad_fit::Kind as FitKind;
use bomcad_ledger::StockBucket;
use bomcad_maintenance::{
    ChecklistTask, Equipment, EquipmentCategory, EquipmentCriticality, EquipmentId,
    MaintenanceOrder, MaintenanceRegistry, MeterReading, PmDueEvaluation, PmPlan, PmTrigger,
};
use bomcad_mes::{
    ChildLotOrSerial, CompleteOperationInput, CompleteUnitHandoffInput, CompletedUnitHandoff,
    ComponentScanMetadata, DispatchPriority, GenealogyLink, MesEngine, MesStation,
    OperationExecution, StartOperationInput, StationId, StationQueueItem, StepClearanceOverlay,
    StepFitSpec,
};
use bomcad_ops::{Routing, RoutingId, WorkOrder, WorkOrderId, WorkOrderStatus};
use bomcad_procure::PurchaseOrder;
use bomcad_sap_bridge::{MaraRow, MarcRow, StkoRow, StpoRow};
use bomcad_scene::Scene;
use bomcad_wire::{
    AckStatusCode, AsnCarrierPackaging, AsnCarrierRouting, AsnItem, AsnOrder, AsnPack, AsnShipment,
    Bommat04Idoc, Edi810, Edi850, Edi855, Edi855AckDetail, Edi855Line, Edi856, EdiDc40,
    Invoic02Idoc, Matmas05Idoc, Orders05Idoc, SapIdoc, X12CarrierDetail, X12DateTimeRef,
    X12EnvelopeConfig, X12Party, X12Reference,
};
use bomcad_wms::{
    AbcClass, AllocationStrategy, BinLocation, BinOccupancy, BinStockSlot, CartonDimensionsCm,
    CartonSpec, HandlingUnit, HandlingUnitKind, PickWave, PutawayConfirmationInput, PutawayPolicy,
    PutawayRequest, PutawaySuggestion, ScanCommand, ScanSession, ShipmentManifest, WarehouseZone,
    WaveDemandLine, WaveDemandSource, WmsProjection,
};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::docs_gen::GeneratedPdfDoc;

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid phase2 date")
}

fn utc_dt(y: i32, m: u32, day: u32, h: u32, min: u32, s: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, day, h, min, s)
        .single()
        .expect("valid UTC datetime")
}

// ============================================================================
// Canonical `state/phase2_state.json` Snapshot Schema
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WmsPhase2Snapshot {
    pub bins: Vec<BinLocation>,
    pub slots: Vec<BinStockSlot>,
    pub occupancies: Vec<BinOccupancy>,
    pub putaway_suggestions: Vec<PutawaySuggestion>,
    pub waves: Vec<PickWave>,
    pub handling_units: Vec<HandlingUnit>,
    pub manifests: Vec<ShipmentManifest>,
    pub conservation_verified: bool,
    pub wms_event_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MesDispatchedItemView {
    pub station_id: StationId,
    pub item: StationQueueItem,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MesStationOverlayRecord {
    pub station_id: StationId,
    pub work_order_id: WorkOrderId,
    pub routing_step_seq: u32,
    pub scene_mesh_filename: String,
    pub overlay: StepClearanceOverlay,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MesPhase2Snapshot {
    pub stations: Vec<MesStation>,
    pub dispatch_items: Vec<MesDispatchedItemView>,
    pub clearance_overlays: Vec<MesStationOverlayRecord>,
    pub executions: Vec<OperationExecution>,
    pub genealogy_links: Vec<GenealogyLink>,
    pub frozen_as_built: Vec<CompletedUnitHandoff>,
    pub mes_event_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaintenancePhase2Snapshot {
    pub equipment: Vec<Equipment>,
    pub meter_readings: Vec<MeterReading>,
    pub pm_plans: Vec<PmPlan>,
    pub orders: Vec<MaintenanceOrder>,
    pub due_evaluations: Vec<PmDueEvaluation>,
    pub pm_event_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedWireFile {
    pub protocol: String,
    pub message_type: String,
    pub filename: String,
    pub bytes: usize,
    pub roundtrip_verified: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WirePhase2Snapshot {
    pub files: Vec<GeneratedWireFile>,
    pub odata_endpoints: Vec<String>,
}

/// Complete Phase 2 (Wave 5 & Wave 6) operational snapshot persisted at `<out>/state/phase2_state.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Phase2StateSnapshot {
    pub schema_version: u32,
    pub workspace_name: String,
    pub fiscal_year: i32,
    pub docs: Vec<GeneratedPdfDoc>,
    pub wms: WmsPhase2Snapshot,
    pub mes: MesPhase2Snapshot,
    pub maintenance: MaintenancePhase2Snapshot,
    pub wire: WirePhase2Snapshot,
}

/// Live simulation inputs for populating WMS, 3D MES, Plant Maintenance, and Enterprise Wire fixtures.
pub struct Phase2GenerationInput<'a> {
    pub fiscal_year: i32,
    pub po_us_001: &'a PurchaseOrder,
    pub us_invoice_001: &'a TaxInvoice,
    pub de_domestic_invoice: &'a TaxInvoice,
    pub work_orders: &'a [WorkOrder],
    pub routings: &'a [Routing],
    pub vt_valid_quote: &'a ConfiguredQuote,
    pub conductor_rail_scene: &'a Scene,
    pub festoon_trolley_scene: &'a Scene,
}

/// Intermediate output before PDF generation attaches `docs` and writes `state/phase2_state.json`.
pub struct Phase2CoreOutput {
    pub wms: WmsPhase2Snapshot,
    pub mes: MesPhase2Snapshot,
    pub maintenance: MaintenancePhase2Snapshot,
    pub wire: WirePhase2Snapshot,
    pub primary_sscc18: String,
}

/// Populates real WMS, 3D MES, and Plant Maintenance events into `server.sqlite` (`wms.*`, `mes.*`,
/// `pm.*`) and generates all 8 verified EDI X12 + SAP IDoc files under `<out_dir>/wire/`.
pub fn populate_wms_mes_pm_and_wire(
    out_dir: &Path,
    store: &dyn EventStore,
    actor: &Actor,
    input: &Phase2GenerationInput<'_>,
) -> Result<Phase2CoreOutput> {
    let (wms, primary_sscc18) = populate_wms(store, actor, input.fiscal_year)?;
    let mes = populate_mes(store, actor, input)?;
    let maintenance = populate_maintenance(store, actor, input.fiscal_year)?;
    let wire = generate_wire_fixtures(out_dir, input, &primary_sscc18)?;

    Ok(Phase2CoreOutput {
        wms,
        mes,
        maintenance,
        wire,
        primary_sscc18,
    })
}

/// Persists `<out_dir>/state/phase2_state.json`.
pub fn write_phase2_state_snapshot(
    out_dir: &Path,
    snapshot: &Phase2StateSnapshot,
) -> Result<()> {
    let state_dir = out_dir.join("state");
    fs::create_dir_all(&state_dir).with_context(|| format!("create {}", state_dir.display()))?;
    let path = state_dir.join("phase2_state.json");
    let json = serde_json::to_string_pretty(snapshot)
        .context("serialize state/phase2_state.json")?;
    fs::write(&path, json).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

// ============================================================================
// 1. WMS — Bins, Directed Putaway, Pick Waves, SSCC-18 Handling Units (`wms.*`)
// ============================================================================

fn populate_wms(
    store: &dyn EventStore,
    actor: &Actor,
    fy: i32,
) -> Result<(WmsPhase2Snapshot, String)> {
    let us_session = ScanSession::new("WMS-US01-FY2026", "US01", "US-01", actor.clone())
        .with_writer_id("volttrack-sim-wms")
        .with_gs1_company_prefix("0614141");
    let de_session = ScanSession::new("WMS-DE01-FY2026", "DE01", "DE-01", actor.clone())
        .with_writer_id("volttrack-sim-wms")
        .with_gs1_company_prefix("4012345");
    let mx_session = ScanSession::new("WMS-MX01-FY2026", "MX01", "MX-01", actor.clone())
        .with_writer_id("volttrack-sim-wms")
        .with_gs1_company_prefix("7501234");

    // Register physical warehouse topology across US-01, DE-01, MX-01
    let us_bins = vec![
        BinLocation::new("US-RCV-01", "US-01", "RAW1", WarehouseZone::Receiving, "RCV", 1, 1, dec("5000"), dec("15.0")),
        BinLocation::new("US-A01-R01-L1", "US-01", "FG01", WarehouseZone::ForwardPick, "A01", 1, 1, dec("4000"), dec("12.0"))
            .with_abc_class(AbcClass::A)
            .with_dedicated_part("VT-MCR-600-ATEX"),
        BinLocation::new("US-A01-R01-L2", "US-01", "RAW1", WarehouseZone::ForwardPick, "A01", 1, 2, dec("2500"), dec("8.0"))
            .with_abc_class(AbcClass::A)
            .with_dedicated_part("VT-MOTOR-IEC100"),
        BinLocation::new("US-A02-R01-L1", "US-01", "RAW1", WarehouseZone::ForwardPick, "A02", 1, 1, dec("3000"), dec("10.0"))
            .with_abc_class(AbcClass::B),
        BinLocation::new("US-B01-R01-L1", "US-01", "RAW1", WarehouseZone::BulkStorage, "B01", 1, 1, dec("6000"), dec("18.0"))
            .with_abc_class(AbcClass::C),
        BinLocation::new("US-Q01-R01-L1", "US-01", "Q-PROJ", WarehouseZone::ProjectQZone, "Q01", 1, 1, dec("4000"), dec("12.0"))
            .with_abc_class(AbcClass::A),
        BinLocation::new("US-QA01-R01-L1", "US-01", "RAW1", WarehouseZone::QuarantineZone, "QA01", 1, 1, dec("1500"), dec("5.0"))
            .with_abc_class(AbcClass::C),
        BinLocation::new("US-PKG-01", "US-01", "FG01", WarehouseZone::PackingStage, "PKG", 1, 1, dec("5000"), dec("15.0")),
        BinLocation::new("US-SHP-01", "US-01", "FG01", WarehouseZone::ShippingDock, "SHP", 1, 1, dec("8000"), dec("25.0")),
    ];
    for bin in &us_bins {
        us_session
            .register_bin(store, bin.clone())
            .with_context(|| format!("register US-01 bin {}", bin.bin_id))?;
    }

    let de_bins = vec![
        BinLocation::new("DE-A01-R01-L1", "DE-01", "FG01", WarehouseZone::ForwardPick, "A01", 1, 1, dec("3000"), dec("10.0"))
            .with_abc_class(AbcClass::A)
            .with_dedicated_part("VT-SLIPRING-8P"),
        BinLocation::new("DE-B01-R01-L1", "DE-01", "RAW1", WarehouseZone::BulkStorage, "B01", 1, 1, dec("5000"), dec("16.0"))
            .with_abc_class(AbcClass::B),
        BinLocation::new("DE-QA01-R01-L1", "DE-01", "RAW1", WarehouseZone::QuarantineZone, "QA01", 1, 1, dec("1200"), dec("4.0"))
            .with_abc_class(AbcClass::C),
    ];
    for bin in &de_bins {
        de_session
            .register_bin(store, bin.clone())
            .with_context(|| format!("register DE-01 bin {}", bin.bin_id))?;
    }

    let mx_bins = vec![
        BinLocation::new("MX-A01-R01-L1", "MX-01", "FG01", WarehouseZone::ForwardPick, "A01", 1, 1, dec("2500"), dec("9.0"))
            .with_abc_class(AbcClass::A)
            .with_dedicated_part("VT-FESTOON-TROLLEY"),
        BinLocation::new("MX-B01-R01-L1", "MX-01", "RAW1", WarehouseZone::BulkStorage, "B01", 1, 1, dec("4000"), dec("14.0"))
            .with_abc_class(AbcClass::B),
    ];
    for bin in &mx_bins {
        mx_session
            .register_bin(store, bin.clone())
            .with_context(|| format!("register MX-01 bin {}", bin.bin_id))?;
    }

    let putaway_policy = PutawayPolicy::default();
    let mut putaway_suggestions = Vec::new();

    // Helper: run live directed putaway suggestion -> confirm putaway into recommended bin!
    let mut run_directed_putaway = |session: &ScanSession,
                                    req: PutawayRequest,
                                    received_at: chrono::DateTime<Utc>|
     -> Result<()> {
        let proj = WmsProjection::replay(store, &session.plant)?;
        let suggestion = proj
            .suggest_putaway(&req, &putaway_policy)
            .with_context(|| format!("directed putaway for {} in {}", req.part_id, session.plant))?;
        let target_barcode = suggestion.recommended_bin.barcode.clone();
        putaway_suggestions.push(suggestion);
        session
            .confirm_putaway_detailed(
                store,
                PutawayConfirmationInput {
                    bin_barcode: target_barcode,
                    part_id: req.part_id,
                    bucket: req.bucket,
                    lot_id: req.lot_id,
                    unit: req.unit,
                    qty: req.qty,
                    weight_kg: req.weight_kg,
                    volume_m3: req.volume_m3,
                    received_at: Some(received_at),
                    expiry_date: req.expiry_date,
                    is_hazmat: req.is_hazmat,
                },
            )
            .context("confirm directed putaway")?;
        Ok(())
    };

    // US-01 directed putaways: finished ATEX reels, IEC100 motors, steel drums, ETO Q-stock brackets
    run_directed_putaway(
        &us_session,
        PutawayRequest::new(
            "US-01",
            "VT-MCR-600-ATEX",
            StockBucket::Unrestricted,
            Some(LotId::from("LOT-MCR600-FG01")),
            dec("8"),
            Unit::Ea,
            dec("2280.0"),
            dec("5.6"),
            AbcClass::A,
        )
        .with_storage_location("FG01"),
        utc_dt(fy, 2, 22, 14, 0, 0),
    )?;
    run_directed_putaway(
        &us_session,
        PutawayRequest::new(
            "US-01",
            "VT-MOTOR-IEC100",
            StockBucket::Unrestricted,
            Some(LotId::from("LOT-M100-01")),
            dec("12"),
            Unit::Ea,
            dec("582.0"),
            dec("1.8"),
            AbcClass::A,
        )
        .with_storage_location("RAW1"),
        utc_dt(fy, 1, 20, 10, 0, 0),
    )?;
    run_directed_putaway(
        &us_session,
        PutawayRequest::new(
            "US-01",
            "VT-DRUM-600",
            StockBucket::Unrestricted,
            Some(LotId::from("LOT-DRUM600-01")),
            dec("12"),
            Unit::Ea,
            dec("1104.0"),
            dec("3.6"),
            AbcClass::B,
        )
        .with_storage_location("RAW1"),
        utc_dt(fy, 1, 18, 11, 30, 0),
    )?;
    run_directed_putaway(
        &us_session,
        PutawayRequest::new(
            "US-01",
            "VT-CRANE-BRACKET",
            StockBucket::ProjectQStock(WbsId::from("WBS-CRANE-2026")),
            Some(LotId::from("LOT-ETO-Q-0-1")),
            dec("6"),
            Unit::Ea,
            dec("420.0"),
            dec("1.4"),
            AbcClass::A,
        )
        .with_storage_location("Q-PROJ"),
        utc_dt(fy, 3, 10, 9, 15, 0),
    )?;

    // DE-01 & MX-01 directed putaways
    run_directed_putaway(
        &de_session,
        PutawayRequest::new(
            "DE-01",
            "VT-SLIPRING-8P",
            StockBucket::Unrestricted,
            Some(LotId::from("LOT-SR8P-2026-01")),
            dec("16"),
            Unit::Ea,
            dec("227.2"),
            dec("1.2"),
            AbcClass::A,
        )
        .with_storage_location("FG01"),
        utc_dt(fy, 2, 20, 15, 0, 0),
    )?;
    run_directed_putaway(
        &de_session,
        PutawayRequest::new(
            "DE-01",
            "VT-CU-BUSBAR",
            StockBucket::Unrestricted,
            Some(LotId::from("LOT-CU-DE-01")),
            dec("180"),
            Unit::M,
            dec("648.0"),
            dec("2.2"),
            AbcClass::B,
        )
        .with_storage_location("RAW1"),
        utc_dt(fy, 2, 5, 13, 0, 0),
    )?;
    run_directed_putaway(
        &mx_session,
        PutawayRequest::new(
            "MX-01",
            "VT-FESTOON-TROLLEY",
            StockBucket::Unrestricted,
            Some(LotId::from("LOT-FEST-MX-01")),
            dec("14"),
            Unit::Ea,
            dec("490.0"),
            dec("2.4"),
            AbcClass::A,
        )
        .with_storage_location("FG01"),
        utc_dt(fy, 5, 15, 16, 0, 0),
    )?;

    // Pick Wave #1 (`WAVE-US-2026-001`): fulfill SO-US-2026-001 (3x VT-MCR-600-ATEX) -> Pick -> Pack -> Ship SSCC-18!
    let wave1 = PickWave::new_draft(
        "WAVE-US-2026-001",
        "US01",
        "US-01",
        AllocationStrategy::Fifo,
        d(fy, 3, 18),
        vec![WaveDemandLine::new(
            "DL-SO-US-001-L1",
            WaveDemandSource::SalesOrder("SO-US-2026-001".into()),
            "VT-MCR-600-ATEX",
            StockBucket::Unrestricted,
            dec("3"),
            Unit::Ea,
        )],
    )?;
    us_session.create_wave(store, wave1)?;
    let (released_w1, _) = us_session.release_wave(store, "WAVE-US-2026-001")?;
    ensure!(
        !released_w1.tasks.is_empty(),
        "WAVE-US-2026-001 must produce pick tasks"
    );

    let proj_after_rel = WmsProjection::replay(store, &PlantId::from("US-01"))?;
    for task in &released_w1.tasks {
        let bin = proj_after_rel
            .bins
            .get(&task.bin_id)
            .context("pick task bin exists")?;
        us_session.execute(
            store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-US-2026-001".into(),
                task_id: task.task_id.clone(),
                scanned_bin_barcode: bin.barcode.clone(),
                scanned_lot_id: task.lot_id.clone(),
                qty: task.planned_qty,
            },
        )?;
    }

    let crate_spec = CartonSpec::new(
        "CRATE-ISPM15-120x100x110",
        HandlingUnitKind::Crate,
        CartonDimensionsCm::new(dec("120"), dec("100"), dec("110"))?,
        dec("60.0"),
        dec("1200.0"),
    )?;
    let (hu1, _) = us_session.create_handling_unit(store, &crate_spec)?;
    let primary_sscc18 = hu1.sscc18.as_str().to_string();
    ensure!(
        primary_sscc18.len() == 18 && primary_sscc18.chars().all(|c| c.is_ascii_digit()),
        "expected valid 18-digit GS1 SSCC-18, got '{primary_sscc18}'"
    );

    us_session.execute(
        store,
        ScanCommand::PackToHandlingUnit {
            lpn: hu1.lpn.clone(),
            part_id: PartId::from("VT-MCR-600-ATEX"),
            lot_id: Some(LotId::from("LOT-MCR600-FG01")),
            qty: dec("3"),
            weight_kg: dec("855.0"),
        },
    )?;
    us_session.execute(
        store,
        ScanCommand::ShipHandlingUnit {
            lpn: hu1.lpn.clone(),
            carrier: "Midwest Freight Flatbed".into(),
            tracking_no: "MWF-2026-8821".into(),
        },
    )?;

    // Pick Wave #2 (`WAVE-US-2026-002`): active released wave for Q1 kit + open SSCC-18 HU ready for live scans!
    let wave2 = PickWave::new_draft(
        "WAVE-US-2026-002",
        "US01",
        "US-01",
        AllocationStrategy::Fifo,
        d(fy, 12, 28),
        vec![
            WaveDemandLine::new(
                "DL-WO-KIT-M100",
                WaveDemandSource::WorkOrderKit("WO-US-2026-003".into()),
                "VT-MOTOR-IEC100",
                StockBucket::Unrestricted,
                dec("4"),
                Unit::Ea,
            ),
            WaveDemandLine::new(
                "DL-WO-KIT-DRUM",
                WaveDemandSource::WorkOrderKit("WO-US-2026-003".into()),
                "VT-DRUM-600",
                StockBucket::Unrestricted,
                dec("4"),
                Unit::Ea,
            ),
        ],
    )?;
    us_session.create_wave(store, wave2)?;
    let (released_w2, _) = us_session.release_wave(store, "WAVE-US-2026-002")?;
    ensure!(
        released_w2.tasks.len() == 2,
        "WAVE-US-2026-002 expected 2 pick tasks"
    );

    let pallet_spec = CartonSpec::new(
        "PALLET-EURO-120x80x100",
        HandlingUnitKind::Pallet,
        CartonDimensionsCm::new(dec("120"), dec("80"), dec("100"))?,
        dec("25.0"),
        dec("1000.0"),
    )?;
    let (_hu2, _) = us_session.create_handling_unit(store, &pallet_spec)?;

    // Replay & verify 100% bin-level stock conservation across ALL 3 plants!
    let mut all_bins = Vec::new();
    let mut all_slots = Vec::new();
    let mut all_occupancies = Vec::new();
    let mut all_waves = Vec::new();
    let mut all_hus = Vec::new();
    let mut all_manifests = Vec::new();
    let mut total_wms_events = 0usize;
    let mut all_conserved = true;

    for plant_code in ["US-01", "DE-01", "MX-01"] {
        let proj = WmsProjection::replay(store, &PlantId::from(plant_code))?;
        let cons = proj.verify_conservation();
        ensure!(
            cons.is_conserved,
            "WMS stock conservation failed for {plant_code}: {cons:?}"
        );
        all_conserved &= cons.is_conserved;
        total_wms_events += proj.event_count;
        for bin in proj.bins.values() {
            if let Some(occ) = proj.bin_occupancy(&bin.bin_id) {
                all_occupancies.push(occ);
            }
            all_bins.push(bin.clone());
        }
        all_slots.extend(proj.slots.values().cloned());
        all_waves.extend(proj.waves.values().cloned());
        all_hus.extend(proj.handling_units.values().cloned());
        all_manifests.extend(proj.manifests.values().cloned());
    }

    Ok((
        WmsPhase2Snapshot {
            bins: all_bins,
            slots: all_slots,
            occupancies: all_occupancies,
            putaway_suggestions,
            waves: all_waves,
            handling_units: all_hus,
            manifests: all_manifests,
            conservation_verified: all_conserved,
            wms_event_count: total_wms_events,
        },
        primary_sscc18,
    ))
}

// ============================================================================
// 2. 3D Shop-Floor MES — Stations, .mesh Assignments, StepFitSpec & Genealogy (`mes.*`)
// ============================================================================

fn populate_mes(
    store: &dyn EventStore,
    actor: &Actor,
    input: &Phase2GenerationInput<'_>,
) -> Result<MesPhase2Snapshot> {
    let mut mes = MesEngine::new("volttrack-sim-mes");

    // 1. Register the 3 required 3D shop-floor kiosk stations across US-01, DE-01, MX-01
    let stn_us = StationId::new("STN-US-ASSY-01");
    let stn_de = StationId::new("STN-DE-WIND-01");
    let stn_mx = StationId::new("STN-MX-HARN-01");

    mes.register_station(
        store,
        actor,
        MesStation::new(
            stn_us.clone(),
            "US01",
            "US-01",
            "WC-US-ASM",
            "Omaha Heavy Motorized Reel 3D Assembly Kiosk",
            true,
        ),
    )?;
    mes.register_station(
        store,
        actor,
        MesStation::new(
            stn_de.clone(),
            "DE01",
            "DE-01",
            "WC-DE-ASM",
            "Weil am Rhein Slip-Ring & Conductor Rail 3D Kiosk",
            true,
        ),
    )?;
    mes.register_station(
        store,
        actor,
        MesStation::new(
            stn_mx.clone(),
            "MX01",
            "MX-01",
            "WC-MX-HARN",
            "Monterrey Festoon Harness & Trolley 3D Kiosk",
            true,
        ),
    )?;

    // Log operators into all 3 touch kiosks
    mes.station_login(store, actor, &stn_us, utc_dt(input.fiscal_year, 2, 12, 7, 30, 0))?;
    mes.station_login(store, actor, &stn_de, utc_dt(input.fiscal_year, 2, 14, 8, 0, 0))?;
    mes.station_login(store, actor, &stn_mx, utc_dt(input.fiscal_year, 5, 10, 8, 0, 0))?;

    // Find the 3 real work orders and routings from the fiscal-year simulation
    let find_wo = |id: &str| -> Result<WorkOrder> {
        input
            .work_orders
            .iter()
            .find(|w| w.id.as_str() == id)
            .cloned()
            .with_context(|| format!("missing work order {id}"))
    };
    let find_rtg = |id: &str| -> Result<Routing> {
        input
            .routings
            .iter()
            .find(|r| r.id == RoutingId::new(id))
            .cloned()
            .with_context(|| format!("missing routing {id}"))
    };

    let active_for_mes = |mut wo: WorkOrder| {
        if matches!(wo.status, WorkOrderStatus::Completed | WorkOrderStatus::Closed) {
            wo.status = WorkOrderStatus::InProgress;
        }
        wo
    };

    let wo_us = active_for_mes(find_wo("WO-US-2026-001")?);
    let rtg_us = find_rtg("RTG-US-MCR600")?;
    let wo_de = active_for_mes(find_wo("WO-DE-2026-002")?);
    let rtg_de = find_rtg("RTG-DE-RAIL")?;
    let wo_mx = active_for_mes(find_wo("WO-MX-2026-001")?);
    let rtg_mx = find_rtg("RTG-MX-TROLLEY")?;

    mes.register_work_order(store, actor, wo_us.clone(), Some(rtg_us.clone()))?;
    mes.register_work_order(store, actor, wo_de.clone(), Some(rtg_de.clone()))?;
    mes.register_work_order(store, actor, wo_mx.clone(), Some(rtg_mx.clone()))?;

    // Build REAL `StepFitSpec` clearance overlay targets from verified 3D scenes!
    // Select within-band mating clearance checks (`fit_state == "fits"`) with explicit finite
    // engineering clearance envelopes `[min_mm, max_mm]` so `bomcad-fit` measures exact surface
    // clearances in mm and evaluates to live Green traffic lights AND serializes cleanly to JSON.
    let us_fit_specs: Vec<StepFitSpec> = input
        .vt_valid_quote
        .fit_results
        .iter()
        .filter(|f| f.passed && f.fit_state == "fits")
        .map(|f| {
            let max_g = f
                .target_max_gap_mm
                .unwrap_or_else(|| (f.gap_mm * 2.5).max(f.target_min_gap_mm + 10.0).ceil());
            StepFitSpec::new(
                f.spec_id.clone(),
                f.name.clone(),
                f.side_a.clone(),
                f.side_b.clone(),
                FitKind::Clear,
            )
            .with_target_gap(f.target_min_gap_mm, max_g)
            .with_amber_margin(0.25)
        })
        .collect();
    ensure!(
        !us_fit_specs.is_empty(),
        "expected non-empty within-band StepFitSpec targets for STN-US-ASSY-01"
    );

    let de_fit_specs = vec![
        StepFitSpec::new(
            "fit-rail-shoe-busbar",
            "Collector Shoe Carrier to Copper Busbar Running Clearance",
            vec!["collector_shoe_carrier".into()],
            vec!["copper_busbar_pole_1".into()],
            FitKind::Clear,
        )
        .with_target_gap(3.0, 15.0)
        .with_amber_margin(0.25),
    ];

    let mx_fit_specs = vec![
        StepFitSpec::new(
            "fit-festoon-saddle-clamp",
            "Neoprene Cable Saddle to Lower Clamp Bar Clearance",
            vec!["cable_saddle_body".into()],
            vec!["cable_clamp_bar".into()],
            FitKind::Clear,
        )
        .with_target_gap(1.0, 6.0)
        .with_amber_margin(0.25),
        StepFitSpec::new(
            "fit-festoon-saddle-crossbeam",
            "Neoprene Cable Saddle to Steel Crossbeam Clearance",
            vec!["cable_saddle_body".into()],
            vec!["trolley_crossbeam".into()],
            FitKind::Clear,
        )
        .with_target_gap(1.0, 6.0)
        .with_amber_margin(0.25),
    ];

    // Dispatch operations with live 3D `.mesh` scenes, highlight solids & StepFitSpec targets!
    let us_op10 = rtg_us
        .operations
        .iter()
        .find(|o| o.seq == 10)
        .context("RTG-US-MCR600 op 10")?;
    let de_op20 = rtg_de
        .operations
        .iter()
        .find(|o| o.seq == 20)
        .context("RTG-DE-RAIL op 20")?;
    let mx_op10 = rtg_mx
        .operations
        .iter()
        .find(|o| o.seq == 10)
        .context("RTG-MX-TROLLEY op 10")?;

    let item_us = StationQueueItem::from_work_order_step(
        &wo_us,
        us_op10,
        DispatchPriority::High,
        Some("cad/vt-mcr-valid.mesh".into()),
        vec![
            "drive_motor".into(),
            "reel_drum".into(),
            "mounting_bracket".into(),
            "slip_ring_housing".into(),
        ],
        us_fit_specs,
    );
    let item_de = StationQueueItem::from_work_order_step(
        &wo_de,
        de_op20,
        DispatchPriority::Normal,
        Some("cad/vt-conductor-rail.mesh".into()),
        vec![
            "conductor_shroud_housing".into(),
            "copper_busbar_pole_1".into(),
            "collector_shoe_carrier".into(),
        ],
        de_fit_specs,
    );
    let item_mx = StationQueueItem::from_work_order_step(
        &wo_mx,
        mx_op10,
        DispatchPriority::Normal,
        Some("cad/vt-festoon-trolley.mesh".into()),
        vec![
            "trolley_side_plate_left".into(),
            "trolley_side_plate_right".into(),
            "cable_saddle_body".into(),
            "cable_clamp_bar".into(),
        ],
        mx_fit_specs,
    );

    mes.dispatch_to_station(store, actor, &stn_us, item_us.clone())?;
    mes.dispatch_to_station(store, actor, &stn_de, item_de.clone())?;
    mes.dispatch_to_station(store, actor, &stn_mx, item_mx.clone())?;

    // Compute LIVE real `bomcad-fit` 3D step clearance overlays for ALL 3 stations!
    let overlay_us = mes
        .compute_station_step_overlay(&stn_us, &wo_us.id, 10, &input.vt_valid_quote.scene)
        .context("compute 3D clearance overlay for STN-US-ASSY-01")?;
    ensure!(
        !overlay_us.has_red() && !overlay_us.items.is_empty(),
        "STN-US-ASSY-01 3D clearance overlay must pass with zero RED interference: {overlay_us:?}"
    );
    let overlay_de = mes
        .compute_station_step_overlay(&stn_de, &wo_de.id, 20, input.conductor_rail_scene)
        .context("compute 3D clearance overlay for STN-DE-WIND-01")?;
    ensure!(
        !overlay_de.has_red() && !overlay_de.items.is_empty(),
        "STN-DE-WIND-01 3D clearance overlay must pass with zero RED interference: {overlay_de:?}"
    );
    let overlay_mx = mes
        .compute_station_step_overlay(&stn_mx, &wo_mx.id, 10, input.festoon_trolley_scene)
        .context("compute 3D clearance overlay for STN-MX-HARN-01")?;
    ensure!(
        !overlay_mx.has_red() && !overlay_mx.items.is_empty(),
        "STN-MX-HARN-01 3D clearance overlay must pass with zero RED interference: {overlay_mx:?}"
    );

    // Execute live labor timer + bind REAL barcode serial/lot genealogy on `VT-MCR-2026-0001`!
    let parent_sn = SerialNo::from("VT-MCR-2026-0001");
    mes.start_operation(
        store,
        actor,
        StartOperationInput {
            station_id: stn_us.clone(),
            work_order_id: wo_us.id.clone(),
            routing_step_seq: 10,
            parent_serial: Some(parent_sn.clone()),
            started_at: utc_dt(input.fiscal_year, 2, 12, 8, 0, 0),
            machine_ratio: Some(dec("0.75")),
        },
    )?;

    mes.bind_component_scan_with_meta(
        store,
        actor,
        &wo_us.id,
        &parent_sn,
        &PartId::from("VT-MOTOR-IEC100"),
        ChildLotOrSerial::lot_and_serial("LOT-M100-01", "SN-M100-2026-001"),
        Qty::new(Decimal::ONE, Unit::Ea),
        "drive_motor",
        ComponentScanMetadata {
            station_id: Some(stn_us.clone()),
            routing_step_seq: Some(10),
            revision: Some(Revision::new("A")),
            description: Some("IEC100 ATEX Zone 1 Flameproof Gearmotor 400V".into()),
            is_wear_part: false,
            ..Default::default()
        },
    )?;
    mes.bind_component_scan_with_meta(
        store,
        actor,
        &wo_us.id,
        &parent_sn,
        &PartId::from("VT-DRUM-600"),
        ChildLotOrSerial::lot_and_serial("LOT-DRUM600-01", "SN-DRUM600-2026-001"),
        Qty::new(Decimal::ONE, Unit::Ea),
        "reel_drum",
        ComponentScanMetadata {
            station_id: Some(stn_us.clone()),
            routing_step_seq: Some(10),
            revision: Some(Revision::new("A")),
            description: Some("600mm Welded Steel Cable Spool Drum".into()),
            is_wear_part: false,
            ..Default::default()
        },
    )?;
    mes.bind_component_scan_with_meta(
        store,
        actor,
        &wo_us.id,
        &parent_sn,
        &PartId::from("VT-SLIPRING-8P"),
        ChildLotOrSerial::lot_and_serial("LOT-SR8P-2026-01", "SN-SR8P-2026-001"),
        Qty::new(Decimal::ONE, Unit::Ea),
        "slip_ring_housing",
        ComponentScanMetadata {
            station_id: Some(stn_us.clone()),
            routing_step_seq: Some(10),
            revision: Some(Revision::new("A")),
            description: Some("8-Pole 400A ATEX Rotary Slip Ring Assembly".into()),
            is_wear_part: true,
            ..Default::default()
        },
    )?;
    mes.bind_component_scan_with_meta(
        store,
        actor,
        &wo_us.id,
        &parent_sn,
        &PartId::from("VT-CABLE-400V"),
        ChildLotOrSerial::lot("LOT-CABLE-400V-01"),
        Qty::new(dec("60"), Unit::M),
        "cable_pack",
        ComponentScanMetadata {
            station_id: Some(stn_us.clone()),
            routing_step_seq: Some(10),
            revision: Some(Revision::new("A")),
            description: Some("400V Heavy-Duty Reeling Cable 4G16".into()),
            is_wear_part: true,
            ..Default::default()
        },
    )?;

    mes.complete_operation(
        store,
        actor,
        CompleteOperationInput {
            work_order_id: wo_us.id.clone(),
            routing_step_seq: 10,
            parent_serial: Some(parent_sn.clone()),
            completed_at: utc_dt(input.fiscal_year, 2, 12, 9, 55, 0),
            good_qty: Decimal::ONE,
            scrap_qty: Decimal::ZERO,
            actual_setup_minutes_override: Some(dec("28.0")),
            actual_machine_minutes_override: None,
        },
    )?;

    mes.complete_unit_and_export_as_built(
        store,
        actor,
        CompleteUnitHandoffInput {
            work_order_id: wo_us.id.clone(),
            parent_serial: parent_sn.clone(),
            parent_lot_id: Some(LotId::from("LOT-MCR600-FG01")),
            root_node_id: "VT-MCR-2026-0001-ROOT".into(),
            root_solid_names: vec!["frame_base".into(), "mounting_bracket".into()],
            assembly_description: "VoltTrack ATEX Zone 1 Motorized Cable Reel 600mm".into(),
            completed_at: utc_dt(input.fiscal_year, 2, 12, 10, 10, 0),
        },
    )?;

    // Also bind child lot genealogy on DE-01 & MX-01 assemblies so every plant has live traceability!
    let de_sn = SerialNo::from("VT-CR-2026-0001");
    mes.bind_component_scan(
        store,
        actor,
        &wo_de.id,
        &de_sn,
        &PartId::from("VT-CU-BUSBAR"),
        ChildLotOrSerial::lot("LOT-CU-DE-01"),
        Qty::new(dec("4"), Unit::M),
        "copper_busbar_pole_1",
    )?;
    let mx_sn = SerialNo::from("VT-FEST-2026-0001");
    mes.bind_component_scan(
        store,
        actor,
        &wo_mx.id,
        &mx_sn,
        &PartId::from("VT-CABLE-400V"),
        ChildLotOrSerial::lot("LOT-CABLE-MX-01"),
        Qty::new(dec("12"), Unit::M),
        "cable_saddle_body",
    )?;

    // Replay fresh from server.sqlite to verify 100% deterministic `mes.*` persistence!
    let mut replayed = MesEngine::new("volttrack-sim-mes-replay");
    replayed
        .replay_from_store(store, None)
        .context("replay MesEngine from server.sqlite")?;
    ensure!(
        replayed.stations().len() == 3,
        "expected 3 replayed MES stations"
    );
    ensure!(
        replayed.genealogy_links_for_parent(&parent_sn).len() == 4,
        "expected 4 genealogy links bound to VT-MCR-2026-0001"
    );
    ensure!(
        replayed.frozen_as_built(&parent_sn).is_some(),
        "expected frozen As-Built birth certificate for VT-MCR-2026-0001"
    );

    let mes_events = store.query(&EventFilter {
        aggregate_type: Some("mes".into()),
        ..Default::default()
    })?;

    let mut genealogy_links = Vec::new();
    for sn in [&parent_sn, &de_sn, &mx_sn] {
        genealogy_links.extend(replayed.genealogy_links_for_parent(sn).iter().cloned());
    }

    let dispatch_items = vec![
        MesDispatchedItemView {
            station_id: stn_us.clone(),
            item: replayed
                .dispatch_queue()
                .get(&stn_us, &wo_us.id, 10)
                .cloned()
                .unwrap_or(item_us),
        },
        MesDispatchedItemView {
            station_id: stn_de.clone(),
            item: replayed
                .dispatch_queue()
                .get(&stn_de, &wo_de.id, 20)
                .cloned()
                .unwrap_or(item_de),
        },
        MesDispatchedItemView {
            station_id: stn_mx.clone(),
            item: replayed
                .dispatch_queue()
                .get(&stn_mx, &wo_mx.id, 10)
                .cloned()
                .unwrap_or(item_mx),
        },
    ];

    Ok(MesPhase2Snapshot {
        stations: replayed.stations().values().cloned().collect(),
        dispatch_items,
        clearance_overlays: vec![
            MesStationOverlayRecord {
                station_id: stn_us,
                work_order_id: wo_us.id,
                routing_step_seq: 10,
                scene_mesh_filename: "cad/vt-mcr-valid.mesh".into(),
                overlay: overlay_us,
            },
            MesStationOverlayRecord {
                station_id: stn_de,
                work_order_id: wo_de.id,
                routing_step_seq: 20,
                scene_mesh_filename: "cad/vt-conductor-rail.mesh".into(),
                overlay: overlay_de,
            },
            MesStationOverlayRecord {
                station_id: stn_mx,
                work_order_id: wo_mx.id,
                routing_step_seq: 10,
                scene_mesh_filename: "cad/vt-festoon-trolley.mesh".into(),
                overlay: overlay_mx,
            },
        ],
        executions: replayed.executions().values().cloned().collect(),
        genealogy_links,
        frozen_as_built: replayed.all_frozen_as_built().values().cloned().collect(),
        mes_event_count: mes_events.len(),
    })
}

// ============================================================================
// 3. Plant Maintenance — Equipment, Meters & Due PM Plans (`pm.*`)
// ============================================================================

fn populate_maintenance(
    store: &dyn EventStore,
    actor: &Actor,
    fy: i32,
) -> Result<MaintenancePhase2Snapshot> {
    let mut pm_us = MaintenanceRegistry::new("US-01", "volttrack-sim-pm")
        .with_default_currency(Currency::USD);
    pm_us.set_spare_unit_cost("VT-BRUSH-V4", dec("24.50"));
    pm_us.set_spare_unit_cost("VT-CABLE-400V", dec("19.50"));

    let mut pm_de = MaintenanceRegistry::new("DE-01", "volttrack-sim-pm")
        .with_default_currency(Currency::EUR);
    pm_de.set_spare_unit_cost("VT-BRUSH-V4", dec("21.50"));
    pm_de.set_spare_unit_cost("VT-CU-BUSBAR", dec("36.00"));

    // 1. EQ-CNC-US01 (Omaha 5-axis CNC mill-turn on WC-US-FAB)
    let eq_cnc = Equipment::new(
        "EQ-CNC-US01",
        "US01",
        "US-01",
        "WC-US-FAB",
        "Mazak Integrex i-400S 5-Axis Drum & Bracket CNC Cell",
        EquipmentCategory::CncMill,
        "MZK-I400S-2023-0881",
        "Yamazaki Mazak Corp.",
        d(2023, 4, 15),
        EquipmentCriticality::Critical,
    )
    .with_initial_meters(dec("460.0"), 1850);
    pm_us.register_equipment(store, actor, eq_cnc)?;

    // 2. EQ-PRINT-H2C-01 (Omaha Bambu Lab H2C Industrial Fixture & Conduit 3D Printer on WC-US-ASM)
    let eq_print = Equipment::new(
        "EQ-PRINT-H2C-01",
        "US01",
        "US-01",
        "WC-US-ASM",
        "Bambu Lab H2C Dual-Extruder Industrial Fixture Printer",
        EquipmentCategory::Printer3d,
        "BBL-H2C-2025-0412",
        "Bambu Lab",
        d(2025, 6, 1),
        EquipmentCriticality::Standard,
    )
    .with_initial_meters(dec("210.0"), 420)
    .with_capacity_share(dec("0.25"));
    pm_us.register_equipment(store, actor, eq_print)?;

    // 3. EQ-WIND-DE01 (Weil am Rhein precision slip-ring & coil winding cell on WC-DE-CNC)
    let eq_wind = Equipment::new(
        "EQ-WIND-DE01",
        "DE01",
        "DE-01",
        "WC-DE-CNC",
        "Aumann Precision Slip-Ring & Copper Coil Winder",
        EquipmentCategory::WindingMachine,
        "AUM-SRW-2022-0194",
        "Aumann AG",
        d(2022, 9, 10),
        EquipmentCriticality::Critical,
    )
    .with_initial_meters(dec("880.0"), 9400);
    pm_de.register_equipment(store, actor, eq_wind)?;

    // Register dual/multi-trigger PM plans for all 3 assets
    let plan_cnc = PmPlan::new(
        "PM-CNC-US01-500H",
        "EQ-CNC-US01",
        "500-Hour / 90-Day Spindle Runout, Coolant & Way-Lube PM",
        PmTrigger::CombinedFirstDue {
            calendar_interval_days: Some(90),
            runtime_hours_interval: Some(dec("500.0")),
            cycle_count_interval: None,
        },
        vec![
            ChecklistTask::new(10, "Verify spindle TIR runout <= 0.005 mm with test arbor", true),
            ChecklistTask::new(20, "Replace high-pressure coolant filter cartridge & check Brix", true),
            ChecklistTask::new(30, "Inspect ballscrew backlash & top up way-lube reservoir", true),
        ],
        180,
        vec![(PartId::from("VT-BRUSH-V4"), dec("2"))],
        CostCenter::from("CC-US-MAINT"),
        d(fy, 1, 15),
    );
    pm_us.register_pm_plan(store, actor, plan_cnc)?;

    let plan_print = PmPlan::new(
        "PM-PRINT-H2C-250H",
        "EQ-PRINT-H2C-01",
        "250-Hour Hardened Nozzle, Belt Tension & Bed Tramming PM",
        PmTrigger::CombinedFirstDue {
            calendar_interval_days: Some(60),
            runtime_hours_interval: Some(dec("250.0")),
            cycle_count_interval: Some(500),
        },
        vec![
            ChecklistTask::new(10, "Inspect 0.4mm hardened steel nozzles & clean carbon rods", true),
            ChecklistTask::new(20, "Tension CoreXY GT2 belts and run full vibration calibration", true),
            ChecklistTask::new(30, "Verify chamber HEPA/carbon filter & desiccant dry-box RH < 15%", false),
        ],
        90,
        vec![(PartId::from("VT-CABLE-400V"), dec("1"))],
        CostCenter::from("CC-US-MAINT"),
        d(fy, 10, 15),
    );
    pm_us.register_pm_plan(store, actor, plan_print)?;

    let plan_wind = PmPlan::new(
        "PM-WIND-DE01-10K",
        "EQ-WIND-DE01",
        "10,000-Cycle Tensioner Calibration & Bearing Lubrication PM",
        PmTrigger::CombinedFirstDue {
            calendar_interval_days: Some(120),
            runtime_hours_interval: Some(dec("1000.0")),
            cycle_count_interval: Some(10_000),
        },
        vec![
            ChecklistTask::new(10, "Calibrate electronic wire-tensioner load cell (+/- 1%)", true),
            ChecklistTask::new(20, "Inspect ceramic guide pulleys & lubricate headstock bearings", true),
            ChecklistTask::new(30, "Verify safety light curtain stop time < 120 ms", true),
        ],
        150,
        vec![(PartId::from("VT-BRUSH-V4"), dec("4"))],
        CostCenter::from("CC-DE-MAINT"),
        d(fy, 9, 1),
    );
    pm_de.register_pm_plan(store, actor, plan_wind)?;

    // Record monotonic meter readings that cross PM thresholds and auto-spawn due PM orders!
    let cnc_mtr = pm_us.record_meter_reading(
        store,
        actor,
        &EquipmentId::new("EQ-CNC-US01"),
        dec("55.0"),
        240,
        d(fy, 12, 20),
    )?;
    ensure!(
        !cnc_mtr.spawned_orders.is_empty(),
        "EQ-CNC-US01 meter crossing 500h must auto-spawn due PM order"
    );

    let print_mtr = pm_us.record_meter_reading(
        store,
        actor,
        &EquipmentId::new("EQ-PRINT-H2C-01"),
        dec("48.0"),
        110,
        d(fy, 12, 21),
    )?;
    ensure!(
        !print_mtr.spawned_orders.is_empty(),
        "EQ-PRINT-H2C-01 meter crossing 250h/500cyc must auto-spawn due PM order"
    );

    let wind_mtr = pm_de.record_meter_reading(
        store,
        actor,
        &EquipmentId::new("EQ-WIND-DE01"),
        dec("140.0"),
        750,
        d(fy, 12, 22),
    )?;
    ensure!(
        !wind_mtr.spawned_orders.is_empty(),
        "EQ-WIND-DE01 meter crossing 10,000 cycles must auto-spawn due PM order"
    );

    // Replay fresh from `server.sqlite` across both US-01 and DE-01 to prove deterministic persistence!
    let rep_us = MaintenanceRegistry::replay(store, &PlantId::from("US-01"))
        .context("replay US-01 MaintenanceRegistry")?;
    let rep_de = MaintenanceRegistry::replay(store, &PlantId::from("DE-01"))
        .context("replay DE-01 MaintenanceRegistry")?;

    let mut equipment = Vec::new();
    let mut meter_readings = Vec::new();
    let mut pm_plans = Vec::new();
    let mut orders = Vec::new();
    let mut due_evaluations = Vec::new();

    for reg in [&rep_us, &rep_de] {
        for eq in reg.all_equipment().values() {
            meter_readings.extend(reg.meter_readings(&eq.equipment_id).iter().cloned());
            equipment.push(eq.clone());
        }
        pm_plans.extend(reg.pm_plans().values().cloned());
        orders.extend(reg.orders().values().cloned());
        due_evaluations.extend(reg.preview_due_pm_plans(d(fy, 12, 31)));
    }

    ensure!(
        equipment.len() == 3,
        "expected 3 replayed PM equipment assets"
    );
    ensure!(
        orders.len() >= 3,
        "expected >= 3 due PM orders spawned across all 3 assets"
    );

    let pm_events = store.query(&EventFilter {
        aggregate_type: Some("pm".into()),
        ..Default::default()
    })?;

    Ok(MaintenancePhase2Snapshot {
        equipment,
        meter_readings,
        pm_plans,
        orders,
        due_evaluations,
        pm_event_count: pm_events.len(),
    })
}

// ============================================================================
// 4. Enterprise Wire Fixtures — EDI X12 (850/855/856/810) & SAP IDocs (`wire/*`)
// ============================================================================

fn generate_wire_fixtures(
    out_dir: &Path,
    input: &Phase2GenerationInput<'_>,
    wms_sscc18: &str,
) -> Result<WirePhase2Snapshot> {
    let wire_dir = out_dir.join("wire");
    fs::create_dir_all(&wire_dir).with_context(|| format!("create {}", wire_dir.display()))?;

    let mut files = Vec::with_capacity(8);

    // ---- X12 850: Purchase Order (from real PO-US-2026-001) ----
    let cfg_850 = X12EnvelopeConfig {
        sender_id: "VOLTTRACKUS01".into(),
        receiver_id: "HEARTLANDSTL".into(),
        app_sender_code: "VTUS01".into(),
        app_receiver_code: "HSS01".into(),
        interchange_control_number: "000000850".into(),
        group_control_number: "850".into(),
        transaction_control_number: "0001".into(),
        date: d(input.fiscal_year, 1, 10),
        time_hhmm: "0915".into(),
        ..X12EnvelopeConfig::default()
    };
    let edi_850 = Edi850::from_purchase_order(input.po_us_001);
    let raw_850 = edi_850
        .serialize(&cfg_850)
        .context("serialize EDI X12 850")?;
    let (_, parsed_850) = Edi850::parse(&raw_850).context("round-trip parse EDI X12 850")?;
    ensure!(
        parsed_850.len() == 1 && parsed_850[0].po_number == input.po_us_001.id,
        "EDI X12 850 round-trip mismatch"
    );
    fs::write(wire_dir.join("x12-850-po-us-2026-001.edi"), &raw_850)?;
    files.push(GeneratedWireFile {
        protocol: "x12".into(),
        message_type: "850".into(),
        filename: "wire/x12-850-po-us-2026-001.edi".into(),
        bytes: raw_850.len(),
        roundtrip_verified: true,
        summary: format!(
            "ANSI X12 850 Purchase Order {} ({} lines)",
            input.po_us_001.id,
            input.po_us_001.lines.len()
        ),
    });

    // ---- X12 855: Purchase Order Acknowledgment ----
    let cfg_855 = X12EnvelopeConfig {
        sender_id: "HEARTLANDSTL".into(),
        receiver_id: "VOLTTRACKUS01".into(),
        app_sender_code: "HSS01".into(),
        app_receiver_code: "VTUS01".into(),
        interchange_control_number: "000000855".into(),
        group_control_number: "855".into(),
        transaction_control_number: "0001".into(),
        date: d(input.fiscal_year, 1, 11),
        time_hhmm: "1120".into(),
        ..X12EnvelopeConfig::default()
    };
    let edi_855 = Edi855 {
        purpose_code: "00".into(),
        ack_type: "AD".into(),
        po_number: input.po_us_001.id.clone(),
        po_date: d(input.fiscal_year, 1, 10),
        vendor_order_number: Some("HSS-SO-2026-4410".into()),
        ack_date: Some(d(input.fiscal_year, 1, 11)),
        currency: Some(Currency::USD),
        references: vec![X12Reference {
            qualifier: "VN".into(),
            value: "HSS-SO-2026-4410".into(),
            description: Some("Vendor Sales Order".into()),
        }],
        parties: vec![
            X12Party {
                role: "VN".into(),
                name: "Heartland Steel & Spools LLC".into(),
                id_qualifier: Some("92".into()),
                id_code: Some("VEND-OMAHA-STEEL-US".into()),
                street: Some("880 Riverfront Steel Way".into()),
                street2: None,
                city: Some("Council Bluffs".into()),
                state: Some("IA".into()),
                postal_code: Some("51501".into()),
                country_iso2: Some("US".into()),
            },
            X12Party {
                role: "BY".into(),
                name: "VoltTrack Motion Systems Inc.".into(),
                id_qualifier: Some("92".into()),
                id_code: Some("US01".into()),
                street: Some("1450 Industrial Parkway".into()),
                street2: None,
                city: Some("Omaha".into()),
                state: Some("NE".into()),
                postal_code: Some("68102".into()),
                country_iso2: Some("US".into()),
            },
        ],
        lines: input
            .po_us_001
            .lines
            .iter()
            .map(|l| Edi855Line {
                line_no: l.line_no,
                ordered_qty: l.ordered_qty,
                unit: l.unit,
                unit_price: l.unit_price,
                part_id: l.part_id.clone(),
                description: Some(l.description.clone()),
                acks: vec![Edi855AckDetail {
                    status: AckStatusCode::ItemAccepted,
                    quantity: l.ordered_qty,
                    unit: l.unit,
                    date_qualifier: Some("010".into()),
                    scheduled_date: l.expected_delivery.or(Some(d(input.fiscal_year, 1, 18))),
                    part_qualifier: Some("BP".into()),
                    part_id: Some(l.part_id.clone()),
                }],
            })
            .collect(),
    };
    let raw_855 = edi_855
        .serialize(&cfg_855)
        .context("serialize EDI X12 855")?;
    let (_, parsed_855) = Edi855::parse(&raw_855).context("round-trip parse EDI X12 855")?;
    ensure!(
        parsed_855.len() == 1 && parsed_855[0].po_number == input.po_us_001.id,
        "EDI X12 855 round-trip mismatch"
    );
    fs::write(wire_dir.join("x12-855-po-ack-2026-001.edi"), &raw_855)?;
    files.push(GeneratedWireFile {
        protocol: "x12".into(),
        message_type: "855".into(),
        filename: "wire/x12-855-po-ack-2026-001.edi".into(),
        bytes: raw_855.len(),
        roundtrip_verified: true,
        summary: format!(
            "ANSI X12 855 PO Acknowledgment (AD/IA) for {}",
            input.po_us_001.id
        ),
    });

    // ---- X12 856: Hierarchical Advance Ship Notice (S -> O -> P [SSCC-18] -> I) ----
    let cfg_856 = X12EnvelopeConfig {
        sender_id: "VOLTTRACKUS01".into(),
        receiver_id: "MIDWESTCRANE".into(),
        app_sender_code: "VTUS01".into(),
        app_receiver_code: "MWC01".into(),
        interchange_control_number: "000000856".into(),
        group_control_number: "856".into(),
        transaction_control_number: "0001".into(),
        date: d(input.fiscal_year, 3, 18),
        time_hhmm: "1645".into(),
        ..X12EnvelopeConfig::default()
    };
    let edi_856 = Edi856 {
        purpose_code: "00".into(),
        shipment_id: "SHP-US-2026-001".into(),
        ship_notice_date: d(input.fiscal_year, 3, 18),
        ship_notice_time: "1645".into(),
        hierarchical_structure_code: "0001".into(),
        shipment: AsnShipment {
            packaging: vec![AsnCarrierPackaging {
                packaging_code: "CRT25".into(),
                lading_qty: 1,
                weight_qualifier: Some("G".into()),
                weight: Some(dec("915.0")),
                weight_unit: Some(Unit::Kg),
            }],
            routing: vec![AsnCarrierRouting {
                routing_seq_code: "B".into(),
                id_code_qualifier: "2".into(),
                carrier_scac: "MWFF".into(),
                transport_method: "M".into(),
                carrier_name: "Midwest Freight Flatbed".into(),
            }],
            references: vec![X12Reference {
                qualifier: "BM".into(),
                value: "MWF-2026-8821".into(),
                description: Some("Bill of Lading".into()),
            }],
            dates: vec![X12DateTimeRef {
                qualifier: "011".into(),
                date: d(input.fiscal_year, 3, 18),
            }],
            parties: vec![
                X12Party {
                    role: "SF".into(),
                    name: "VoltTrack Motion Systems Inc.".into(),
                    id_qualifier: Some("92".into()),
                    id_code: Some("US-01".into()),
                    street: Some("1450 Industrial Parkway".into()),
                    street2: None,
                    city: Some("Omaha".into()),
                    state: Some("NE".into()),
                    postal_code: Some("68102".into()),
                    country_iso2: Some("US".into()),
                },
                X12Party {
                    role: "ST".into(),
                    name: "Midwest Industrial Cranes LLC".into(),
                    id_qualifier: Some("92".into()),
                    id_code: Some("CUST-US-OMAHA-TAX".into()),
                    street: Some("2210 Heavy Lift Blvd".into()),
                    street2: None,
                    city: Some("Omaha".into()),
                    state: Some("NE".into()),
                    postal_code: Some("68110".into()),
                    country_iso2: Some("US".into()),
                },
            ],
            orders: vec![AsnOrder {
                po_number: "PO-MIDWEST-8821".into(),
                po_date: Some(d(input.fiscal_year, 3, 14)),
                references: vec![X12Reference {
                    qualifier: "SO".into(),
                    value: "SO-US-2026-001".into(),
                    description: None,
                }],
                parties: Vec::new(),
                packs: vec![AsnPack {
                    sscc18: wms_sscc18.to_string(),
                    extra_marks: vec![("CP".into(), "HU-0001".into())],
                    packaging: Some(AsnCarrierPackaging {
                        packaging_code: "CRT25".into(),
                        lading_qty: 1,
                        weight_qualifier: Some("G".into()),
                        weight: Some(dec("915.0")),
                        weight_unit: Some(Unit::Kg),
                    }),
                    items: vec![AsnItem {
                        line_no: 1,
                        part_id: PartId::from("VT-MCR-600-ATEX"),
                        vendor_part_id: Some("VT-MCR-600-ATEX".into()),
                        lot_id: Some(LotId::from("LOT-MCR600-FG01")),
                        serial_nos: vec![
                            SerialNo::from("VT-MCR-2026-0001"),
                            SerialNo::from("VT-MCR-2026-0002"),
                            SerialNo::from("VT-MCR-2026-0003"),
                        ],
                        quantity_shipped: dec("3"),
                        unit: Unit::Ea,
                        quantity_ordered: Some(dec("3")),
                        description: Some("VoltTrack ATEX Motorized Cable Reel 600mm".into()),
                    }],
                }],
                direct_items: Vec::new(),
            }],
        },
    };
    let raw_856 = edi_856
        .serialize(&cfg_856)
        .context("serialize EDI X12 856 ASN")?;
    let (_, parsed_856) = Edi856::parse(&raw_856).context("round-trip parse EDI X12 856 ASN")?;
    ensure!(
        parsed_856.len() == 1
            && parsed_856[0].shipment.orders[0].packs[0].sscc18 == wms_sscc18,
        "EDI X12 856 SSCC-18 round-trip mismatch"
    );
    fs::write(wire_dir.join("x12-856-asn-2026-001.edi"), &raw_856)?;
    files.push(GeneratedWireFile {
        protocol: "x12".into(),
        message_type: "856".into(),
        filename: "wire/x12-856-asn-2026-001.edi".into(),
        bytes: raw_856.len(),
        roundtrip_verified: true,
        summary: format!(
            "ANSI X12 856 ASN SHP-US-2026-001 (S->O->P->I, SSCC-18 {wms_sscc18})"
        ),
    });

    // ---- X12 810: Invoice (from real US-INV-2026-0001) ----
    let cfg_810 = X12EnvelopeConfig {
        sender_id: "VOLTTRACKUS01".into(),
        receiver_id: "MIDWESTCRANE".into(),
        app_sender_code: "VTUS01".into(),
        app_receiver_code: "MWC01".into(),
        interchange_control_number: "000000810".into(),
        group_control_number: "810".into(),
        transaction_control_number: "0001".into(),
        date: input.us_invoice_001.issue_datetime.date_naive(),
        time_hhmm: "1700".into(),
        ..X12EnvelopeConfig::default()
    };
    let edi_810 = Edi810::from_tax_invoice(
        input.us_invoice_001,
        Some(X12CarrierDetail {
            transport_method: "M".into(),
            scac: "MWFF".into(),
            routing: "Midwest Freight Flatbed".into(),
            ref_qualifier: Some("BM".into()),
            ref_value: Some("MWF-2026-8821".into()),
        }),
    );
    let raw_810 = edi_810
        .serialize(&cfg_810)
        .context("serialize EDI X12 810 Invoice")?;
    let (_, parsed_810) = Edi810::parse(&raw_810).context("round-trip parse EDI X12 810")?;
    ensure!(
        parsed_810.len() == 1 && parsed_810[0].invoice_number == input.us_invoice_001.invoice_id,
        "EDI X12 810 round-trip mismatch"
    );
    let roundtrip_inv = parsed_810[0]
        .to_tax_invoice(CompanyCode::from("US01"))
        .context("convert parsed X12 810 back to TaxInvoice")?;
    ensure!(
        roundtrip_inv.grand_total == input.us_invoice_001.grand_total,
        "EDI X12 810 TaxInvoice grand_total mismatch"
    );
    fs::write(wire_dir.join("x12-810-invoice-2026-001.edi"), &raw_810)?;
    files.push(GeneratedWireFile {
        protocol: "x12".into(),
        message_type: "810".into(),
        filename: "wire/x12-810-invoice-2026-001.edi".into(),
        bytes: raw_810.len(),
        roundtrip_verified: true,
        summary: format!(
            "ANSI X12 810 Invoice {} ({} USD)",
            input.us_invoice_001.invoice_id, input.us_invoice_001.grand_total
        ),
    });

    // ---- SAP IDoc MATMAS05: Material Master ----
    let mara_rows = vec![
        MaraRow {
            matnr: "VT-MCR-600-ATEX".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "VoltTrack ATEX Motorized Cable Reel 600mm".into(),
            brgew: dec("285.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-MOTOR-IEC100".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V".into(),
            brgew: dec("48.5"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-DRUM-600".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "600mm Welded Steel Cable Spool Drum".into(),
            brgew: dec("92.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-SLIPRING-8P".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "8-Pole 400A ATEX Rotary Slip Ring Assembly".into(),
            brgew: dec("14.2"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-CABLE-400V".into(),
            mtart: "ROH".into(),
            meins: "M".into(),
            maktx: "400V Heavy-Duty Reeling Cable 4G16".into(),
            brgew: dec("0.85"),
            gewei: "KG".into(),
        },
    ];
    let marc_rows = vec![
        MarcRow {
            matnr: "VT-MCR-600-ATEX".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 5,
            eisbe: dec("2"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 14,
            eisbe: dec("4"),
            beskz: "F".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-SLIPRING-8P".into(),
            werks: "DE-01".into(),
            dismm: "PD".into(),
            plifz: 6,
            eisbe: dec("4"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
    ];
    let matmas = Matmas05Idoc::from_s4_rows(
        EdiDc40::new("2026000000000001", "MATMAS05", "MATMAS", d(input.fiscal_year, 1, 5)),
        &mara_rows,
        &marc_rows,
    );
    let matmas_xml = matmas.to_xml().context("serialize MATMAS05 XML")?;
    let matmas_flat = matmas.to_flat().context("serialize MATMAS05 flat")?;
    ensure!(
        matches!(SapIdoc::parse_auto(&matmas_xml)?, SapIdoc::Matmas05(m) if m.materials.len() == 5),
        "MATMAS05 XML round-trip mismatch"
    );
    ensure!(
        Matmas05Idoc::parse_flat(&matmas_flat)?.materials.len() == 5,
        "MATMAS05 flat round-trip mismatch"
    );
    fs::write(wire_dir.join("idoc-matmas05.xml"), &matmas_xml)?;
    files.push(GeneratedWireFile {
        protocol: "idoc".into(),
        message_type: "MATMAS05".into(),
        filename: "wire/idoc-matmas05.xml".into(),
        bytes: matmas_xml.len(),
        roundtrip_verified: true,
        summary: "SAP IDoc MATMAS05 Material Master (5 canonical VoltTrack SKUs, XML + flat verified)".into(),
    });

    // ---- SAP IDoc BOMMAT04: Engineering/Manufacturing BOM ----
    let stko_rows = vec![StkoRow {
        stlnr: "BOM-US-MCR600".into(),
        matnr: "VT-MCR-600-ATEX".into(),
        werks: "US-01".into(),
        stlan: "1".into(),
        stlal: "01".into(),
        bmeng: dec("1"),
        bmein: "EA".into(),
        datuv: Some(d(input.fiscal_year, 1, 1)),
        datub: Some(d(2099, 12, 31)),
    }];
    let stpo_rows = vec![
        StpoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-MOTOR-IEC100".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(input.fiscal_year, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-DRUM-600".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(input.fiscal_year, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0020".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-SLIPRING-8P".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(input.fiscal_year, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0030".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-CABLE-400V".into(),
            menge: dec("60"),
            meins: "M".into(),
            dumps: String::new(),
            datuv: Some(d(input.fiscal_year, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0040".into(),
            werks: "US-01".into(),
        },
    ];
    let bommat = Bommat04Idoc::from_s4_rows(
        EdiDc40::new("2026000000000002", "BOMMAT04", "BOMMAT", d(input.fiscal_year, 1, 5)),
        &stko_rows,
        &stpo_rows,
    );
    let bommat_xml = bommat.to_xml().context("serialize BOMMAT04 XML")?;
    let bommat_flat = bommat.to_flat().context("serialize BOMMAT04 flat")?;
    ensure!(
        matches!(SapIdoc::parse_auto(&bommat_xml)?, SapIdoc::Bommat04(b) if b.boms.len() == 1),
        "BOMMAT04 XML round-trip mismatch"
    );
    ensure!(
        Bommat04Idoc::parse_flat(&bommat_flat)?.boms.len() == 1,
        "BOMMAT04 flat round-trip mismatch"
    );
    fs::write(wire_dir.join("idoc-bommat04.xml"), &bommat_xml)?;
    files.push(GeneratedWireFile {
        protocol: "idoc".into(),
        message_type: "BOMMAT04".into(),
        filename: "wire/idoc-bommat04.xml".into(),
        bytes: bommat_xml.len(),
        roundtrip_verified: true,
        summary: "SAP IDoc BOMMAT04 Material BOM for VT-MCR-600-ATEX (4 components, XML + flat verified)".into(),
    });

    // ---- SAP IDoc ORDERS05: Purchase Order ----
    let orders05 = Orders05Idoc::from_purchase_order(
        input.po_us_001,
        EdiDc40::new("2026000000000003", "ORDERS05", "ORDERS", d(input.fiscal_year, 1, 10)),
    );
    let orders_xml = orders05.to_xml().context("serialize ORDERS05 XML")?;
    let orders_flat = orders05.to_flat().context("serialize ORDERS05 flat")?;
    ensure!(
        matches!(SapIdoc::parse_auto(&orders_xml)?, SapIdoc::Orders05(o) if o.header.belnr == input.po_us_001.id),
        "ORDERS05 XML round-trip mismatch"
    );
    ensure!(
        Orders05Idoc::parse_flat(&orders_flat)?.header.belnr == input.po_us_001.id,
        "ORDERS05 flat round-trip mismatch"
    );
    fs::write(wire_dir.join("idoc-orders05.xml"), &orders_xml)?;
    files.push(GeneratedWireFile {
        protocol: "idoc".into(),
        message_type: "ORDERS05".into(),
        filename: "wire/idoc-orders05.xml".into(),
        bytes: orders_xml.len(),
        roundtrip_verified: true,
        summary: format!(
            "SAP IDoc ORDERS05 for {} ({} lines, XML + flat verified)",
            input.po_us_001.id,
            input.po_us_001.lines.len()
        ),
    });

    // ---- SAP IDoc INVOIC02: Tax Invoice ----
    let invoic02 = Invoic02Idoc::from_tax_invoice(
        input.de_domestic_invoice,
        EdiDc40::new(
            "2026000000000004",
            "INVOIC02",
            "INVOIC",
            input.de_domestic_invoice.issue_datetime.date_naive(),
        ),
    );
    let invoic_xml = invoic02.to_xml().context("serialize INVOIC02 XML")?;
    let invoic_flat = invoic02.to_flat().context("serialize INVOIC02 flat")?;
    let parsed_invoic = match SapIdoc::parse_auto(&invoic_xml)? {
        SapIdoc::Invoic02(inv) => inv,
        other => anyhow::bail!("expected INVOIC02 IDoc, got {other:?}"),
    };
    let rt_invoic = parsed_invoic
        .to_tax_invoice(CompanyCode::from("DE01"))
        .context("convert INVOIC02 back to TaxInvoice")?;
    ensure!(
        rt_invoic.invoice_id == input.de_domestic_invoice.invoice_id
            && rt_invoic.grand_total == input.de_domestic_invoice.grand_total,
        "INVOIC02 TaxInvoice round-trip mismatch"
    );
    ensure!(
        Invoic02Idoc::parse_flat(&invoic_flat)?.header.belnr == input.de_domestic_invoice.invoice_id,
        "INVOIC02 flat round-trip mismatch"
    );
    fs::write(wire_dir.join("idoc-invoic02.xml"), &invoic_xml)?;
    files.push(GeneratedWireFile {
        protocol: "idoc".into(),
        message_type: "INVOIC02".into(),
        filename: "wire/idoc-invoic02.xml".into(),
        bytes: invoic_xml.len(),
        roundtrip_verified: true,
        summary: format!(
            "SAP IDoc INVOIC02 for {} ({} EUR, XML + flat verified)",
            input.de_domestic_invoice.invoice_id, input.de_domestic_invoice.grand_total
        ),
    });

    ensure!(files.len() == 8, "expected 8 generated enterprise wire files");

    let odata_endpoints = vec![
        "/sap/opu/odata4/bomcad/$metadata".into(),
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product".into(),
        "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM".into(),
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder".into(),
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder".into(),
        "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader".into(),
    ];

    Ok(WirePhase2Snapshot {
        files,
        odata_endpoints,
    })
}
