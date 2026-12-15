use bomcad_erp_core::{
    Actor, BinId, CompanyCode, Currency, ErpError, EventEnvelope, EventStore, InMemoryEventStore,
    JsonlSqliteStore, LotId, PartId, PlantId, Qty, Role, SerialNo, StorageLocation, Unit, WbsId,
};
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest, StockBucket, StockLedger};
use bomcad_wms::{
    AbcClass, AllocationStrategy, BarcodePayload, BinLocation, BinSlotKey, BinStockSlot,
    CartonDimensionsCm, CartonSpec, CartonizeLine, CycleCountInput, CycleCountedPayload,
    HandlingUnitKind, HandlingUnitStatus, PackToHandlingUnitInput, PickTaskStatus, PickWave,
    PutawayConfirmationInput, PutawayLotMetadata, PutawayPolicy, PutawayRequest, RejectionReason,
    ScanCommand, ScanOutcome, ScanSession, Sscc18, WMS_AGGREGATE_TYPE, WarehouseZone,
    WaveDemandLine, WaveDemandSource, WaveStatus, WmsError, WmsProjection,
    compute_gs1_mod10_check_digit, events, parse_barcode, plan_cartonization, plan_wave_picks,
    suggest_putaway_bin,
};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros_shim::dec;

mod rust_decimal_macros_shim {
    use rust_decimal::Decimal;
    use std::str::FromStr;

    pub fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).expect("valid decimal literal")
    }
}

fn warehouse_operator(company: &str, plant: &str) -> Actor {
    Actor {
        id: "op-maria".to_string(),
        display_name: "Maria Warehouse".to_string(),
        roles: vec![Role::WarehouseOperator],
        allowed_companies: vec![CompanyCode::from(company)],
        allowed_plants: vec![PlantId::from(plant)],
    }
}

fn auditor_actor(company: &str, plant: &str) -> Actor {
    Actor {
        id: "aud-sam".to_string(),
        display_name: "Sam Auditor".to_string(),
        roles: vec![Role::Auditor],
        allowed_companies: vec![CompanyCode::from(company)],
        allowed_plants: vec![PlantId::from(plant)],
    }
}

fn standard_carton_spec(max_gross_kg: Decimal) -> CartonSpec {
    CartonSpec::new(
        "BOX-STD-40x30x25",
        HandlingUnitKind::Carton,
        CartonDimensionsCm::new(dec("40"), dec("30"), dec("25")).unwrap(),
        dec("0.5"),
        max_gross_kg,
    )
    .unwrap()
}

// ============================================================================
// 1. Directed Putaway Tests
// ============================================================================

#[test]
fn directed_putaway_dedicated_bin_and_capacity_overflow_fallback() {
    let plant = PlantId::from("US-01");
    let loc = StorageLocation::from("MAIN");
    let motor = PartId::from("MOTOR-BLDC-48V");
    let other_part = PartId::from("BRACKET-ALU");

    let bins = vec![
        // Dedicated bin for MOTOR-BLDC-48V (max 50 kg, 1.0 m3)
        BinLocation::new("FP-A01-01", &*plant.0, &*loc.0, WarehouseZone::ForwardPick, "A01", 1, 1, dec("50"), dec("1.0"))
            .with_abc_class(AbcClass::A)
            .with_dedicated_part(motor.clone()),
        // Overflow ForwardPick A-bin (max 120 kg, 2.0 m3)
        BinLocation::new("FP-A02-01", &*plant.0, &*loc.0, WarehouseZone::ForwardPick, "A02", 1, 1, dec("120"), dec("2.0"))
            .with_abc_class(AbcClass::A),
        // BulkStorage C-bin (max 500 kg, 4.0 m3)
        BinLocation::new("BK-C01-01", &*plant.0, &*loc.0, WarehouseZone::BulkStorage, "C01", 1, 1, dec("500"), dec("4.0"))
            .with_abc_class(AbcClass::C),
    ];

    let policy = PutawayPolicy::default();

    // 1) Empty warehouse: dedicated bin wins decisively for MOTOR-BLDC-48V.
    let req_fit = PutawayRequest::new(
        plant.clone(),
        motor.clone(),
        StockBucket::Unrestricted,
        Some(LotId::from("LOT-M1")),
        dec("10"),
        Unit::Ea,
        dec("30"),
        dec("0.4"),
        AbcClass::A,
    );
    let suggestion = suggest_putaway_bin(&bins, &[], &req_fit, &policy).unwrap();
    assert_eq!(suggestion.recommended_bin.bin_id, BinId::from("FP-A01-01"));
    assert_eq!(suggestion.breakdown.dedicated_part, policy.dedicated_part_bonus);

    // 2) Non-matching part MUST NOT take MOTOR's dedicated bin (dedicated exclusivity).
    let req_other = PutawayRequest::new(
        plant.clone(),
        other_part.clone(),
        StockBucket::Unrestricted,
        Some(LotId::from("LOT-B1")),
        dec("20"),
        Unit::Ea,
        dec("15"),
        dec("0.2"),
        AbcClass::A,
    );
    let other_sug = suggest_putaway_bin(&bins, &[], &req_other, &policy).unwrap();
    assert_eq!(other_sug.recommended_bin.bin_id, BinId::from("FP-A02-01"));
    assert!(other_sug.rejected.iter().any(|r| {
        r.bin_id == BinId::from("FP-A01-01")
            && matches!(&r.reason, RejectionReason::DedicatedToOtherPart { dedicated_part } if dedicated_part == &motor)
    }));

    // 3) Dedicated bin holds 40 kg (only 10 kg remaining); incoming 25 kg overflows cleanly to FP-A02-01!
    let existing = vec![BinStockSlot::new(
        BinSlotKey::new("FP-A01-01", motor.clone(), StockBucket::Unrestricted, Some(LotId::from("LOT-M1"))),
        Unit::Ea,
        dec("16"),
        dec("40"),
        dec("0.5"),
        Utc.with_ymd_and_hms(2026, 3, 1, 8, 0, 0).unwrap(),
        None,
    )];
    let req_overflow = PutawayRequest::new(
        plant.clone(),
        motor.clone(),
        StockBucket::Unrestricted,
        Some(LotId::from("LOT-M1")),
        dec("10"),
        Unit::Ea,
        dec("25"),
        dec("0.3"),
        AbcClass::A,
    );
    let overflow_sug = suggest_putaway_bin(&bins, &existing, &req_overflow, &policy).unwrap();
    assert_eq!(overflow_sug.recommended_bin.bin_id, BinId::from("FP-A02-01"));
    assert!(overflow_sug.rejected.iter().any(|r| {
        r.bin_id == BinId::from("FP-A01-01")
            && matches!(
                r.reason,
                RejectionReason::ExceedsWeightCapacity { required_kg, remaining_kg }
                    if required_kg == dec("25") && remaining_kg == dec("10")
            )
    }));

    // 4) Slow-moving C-class part routes to BulkStorage C-bin over ForwardPick A-bin.
    let req_slow = PutawayRequest::new(
        plant,
        PartId::from("CASTING-BASE-HVY"),
        StockBucket::Unrestricted,
        None,
        dec("5"),
        Unit::Ea,
        dec("90"),
        dec("0.8"),
        AbcClass::C,
    );
    let slow_sug = suggest_putaway_bin(&bins, &[], &req_slow, &policy).unwrap();
    assert_eq!(slow_sug.recommended_bin.bin_id, BinId::from("BK-C01-01"));
}

#[test]
fn directed_putaway_q_stock_quarantine_hazmat_and_mixed_lot_isolation() {
    let plant = PlantId::from("DE-01");
    let loc = StorageLocation::from("WH1");

    let bins = vec![
        BinLocation::new("FP-01", "DE-01", &*loc.0, WarehouseZone::ForwardPick, "A01", 1, 1, dec("200"), dec("2.0"))
            .with_abc_class(AbcClass::A),
        BinLocation::new("FP-02", "DE-01", &*loc.0, WarehouseZone::ForwardPick, "A01", 2, 1, dec("200"), dec("2.0"))
            .with_abc_class(AbcClass::A),
        BinLocation::new("Q-01", "DE-01", &*loc.0, WarehouseZone::ProjectQZone, "Q01", 1, 1, dec("300"), dec("3.0")),
        BinLocation::new("Q-02", "DE-01", &*loc.0, WarehouseZone::ProjectQZone, "Q01", 2, 1, dec("300"), dec("3.0")),
        BinLocation::new("QR-01", "DE-01", &*loc.0, WarehouseZone::QuarantineZone, "Z01", 1, 1, dec("300"), dec("3.0")),
        BinLocation::new("CD-01", "DE-01", &*loc.0, WarehouseZone::ColdOrDryBox, "D01", 1, 1, dec("100"), dec("1.0")),
    ];

    let policy = PutawayPolicy::default();

    // 1) Project Q-Stock routes strictly to ProjectQZone, and isolates distinct WBS IDs!
    let wbs_alpha = WbsId::from("WBS-ETO-100");
    let wbs_beta = WbsId::from("WBS-ETO-200");
    let q_occupied = vec![BinStockSlot::new(
        BinSlotKey::new("Q-01", PartId::from("INV-400V"), StockBucket::ProjectQStock(wbs_alpha.clone()), Some(LotId::from("LOT-Q1"))),
        Unit::Ea,
        dec("4"),
        dec("40"),
        dec("0.4"),
        Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0).unwrap(),
        None,
    )];
    let req_q_beta = PutawayRequest::new(
        plant.clone(),
        PartId::from("INV-400V"),
        StockBucket::ProjectQStock(wbs_beta.clone()),
        Some(LotId::from("LOT-Q2")),
        dec("2"),
        Unit::Ea,
        dec("20"),
        dec("0.2"),
        AbcClass::A,
    );
    let mut in_transit = req_q_beta.clone();
    in_transit.bucket = StockBucket::InTransit;
    let error = suggest_putaway_bin(&bins, &q_occupied, &in_transit, &policy).unwrap_err();
    assert!(error.to_string().contains("stock in transit"));

    let q_sug = suggest_putaway_bin(&bins, &q_occupied, &req_q_beta, &policy).unwrap();
    assert_eq!(q_sug.recommended_bin.bin_id, BinId::from("Q-02"));
    assert_eq!(q_sug.recommended_bin.zone, WarehouseZone::ProjectQZone);
    assert!(q_sug.rejected.iter().any(|r| {
        r.bin_id == BinId::from("Q-01")
            && matches!(&r.reason, RejectionReason::WbsIsolationConflict { existing_wbs, incoming_wbs }
                if existing_wbs == &wbs_alpha && incoming_wbs == &wbs_beta)
    }));

    // 2) Quarantine stock routes strictly to QuarantineZone.
    let req_quar = PutawayRequest::new(
        plant.clone(),
        PartId::from("CELL-21700"),
        StockBucket::Quarantine,
        Some(LotId::from("LOT-SUSPECT")),
        dec("100"),
        Unit::Ea,
        dec("10"),
        dec("0.1"),
        AbcClass::A,
    );
    let quar_sug = suggest_putaway_bin(&bins, &[], &req_quar, &policy).unwrap();
    assert_eq!(quar_sug.recommended_bin.bin_id, BinId::from("QR-01"));
    assert_eq!(quar_sug.recommended_bin.zone, WarehouseZone::QuarantineZone);

    // 3) Moisture-sensitive dry-box requirement routes strictly to ColdOrDryBox.
    let req_dry = PutawayRequest::new(
        plant.clone(),
        PartId::from("IC-MCU-STM32"),
        StockBucket::Unrestricted,
        Some(LotId::from("LOT-MSL3")),
        dec("500"),
        Unit::Ea,
        dec("2"),
        dec("0.05"),
        AbcClass::A,
    )
    .with_cold_or_dry_box(true);
    let dry_sug = suggest_putaway_bin(&bins, &[], &req_dry, &policy).unwrap();
    assert_eq!(dry_sug.recommended_bin.bin_id, BinId::from("CD-01"));

    // 4) Hazmat rejection when zero zone-compatible bins allow hazmat!
    let req_hazmat = PutawayRequest::new(
        plant.clone(),
        PartId::from("ELECTROLYTE-LI"),
        StockBucket::Unrestricted,
        Some(LotId::from("LOT-HZ1")),
        dec("10"),
        Unit::L,
        dec("12"),
        dec("0.05"),
        AbcClass::B,
    )
    .with_hazmat(true);
    let haz_err = suggest_putaway_bin(&bins, &[], &req_hazmat, &policy).unwrap_err();
    assert!(matches!(haz_err, WmsError::HazmatNotAllowed { .. }));

    // Add a hazmat-certified bin -> hazmat now routes strictly to it, while non-hazmat prefers standard bins!
    let mut bins_with_haz = bins.clone();
    bins_with_haz.push(
        BinLocation::new("HZ-01", "DE-01", &*loc.0, WarehouseZone::BulkStorage, "H01", 1, 1, dec("250"), dec("2.0"))
            .with_abc_class(AbcClass::B)
            .with_hazmat(true),
    );
    let haz_ok = suggest_putaway_bin(&bins_with_haz, &[], &req_hazmat, &policy).unwrap();
    assert_eq!(haz_ok.recommended_bin.bin_id, BinId::from("HZ-01"));

    // 5) Mixed-lot avoidance: FP-01 holds LOT-1; incoming LOT-2 MUST avoid FP-01 and choose FP-02;
    //    whereas incoming LOT-1 consolidates into FP-01!
    let fp01_lot1 = vec![BinStockSlot::new(
        BinSlotKey::new("FP-01", PartId::from("CELL-21700"), StockBucket::Unrestricted, Some(LotId::from("LOT-1"))),
        Unit::Ea,
        dec("50"),
        dec("5"),
        dec("0.1"),
        Utc.with_ymd_and_hms(2026, 4, 1, 8, 0, 0).unwrap(),
        None,
    )];
    let req_lot2 = PutawayRequest::new(
        plant.clone(),
        PartId::from("CELL-21700"),
        StockBucket::Unrestricted,
        Some(LotId::from("LOT-2")),
        dec("50"),
        Unit::Ea,
        dec("5"),
        dec("0.1"),
        AbcClass::A,
    );
    let lot2_sug = suggest_putaway_bin(&bins, &fp01_lot1, &req_lot2, &policy).unwrap();
    assert_eq!(lot2_sug.recommended_bin.bin_id, BinId::from("FP-02"));
    assert!(lot2_sug.rejected.iter().any(|r| {
        r.bin_id == BinId::from("FP-01") && matches!(r.reason, RejectionReason::MixedLotCollision { .. })
    }));

    let req_lot1_more = PutawayRequest::new(
        plant,
        PartId::from("CELL-21700"),
        StockBucket::Unrestricted,
        Some(LotId::from("LOT-1")),
        dec("30"),
        Unit::Ea,
        dec("3"),
        dec("0.06"),
        AbcClass::A,
    );
    let lot1_sug = suggest_putaway_bin(&bins, &fp01_lot1, &req_lot1_more, &policy).unwrap();
    assert_eq!(lot1_sug.recommended_bin.bin_id, BinId::from("FP-01"));
    assert_eq!(lot1_sug.breakdown.consolidation, policy.same_lot_consolidation_bonus);
}

// ============================================================================
// 2. Wave Planning: FIFO / FEFO, Reservations, and Natural Pick-Path Ordering
// ============================================================================

#[test]
fn wave_planning_strict_fefo_fifo_reservations_and_aisle_rack_level_pick_path() {
    let plant = PlantId::from("US-01");
    let part_epoxy = PartId::from("EPOXY-THERMAL");
    let part_bolt = PartId::from("BOLT-M6-SS");

    // Deliberately create bins in scrambled order with aisles A10, A2, B01 to test natural pick path!
    let bins = vec![
        BinLocation::new("BIN-B01-R2-L3", "US-01", "MAIN", WarehouseZone::ForwardPick, "B01", 2, 3, dec("200"), dec("2.0")),
        BinLocation::new("BIN-A10-R1-L2", "US-01", "MAIN", WarehouseZone::ForwardPick, "A10", 1, 2, dec("200"), dec("2.0")),
        BinLocation::new("BIN-A2-R2-L1", "US-01", "MAIN", WarehouseZone::ForwardPick, "A2", 2, 1, dec("200"), dec("2.0")),
        BinLocation::new("BIN-A2-R1-L1", "US-01", "MAIN", WarehouseZone::ForwardPick, "A2", 1, 1, dec("200"), dec("2.0")),
        BinLocation::new("BIN-QR-01", "US-01", "MAIN", WarehouseZone::QuarantineZone, "A1", 1, 1, dec("200"), dec("2.0")),
    ];

    let planning_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
    let slots = vec![
        // EXPIRED lot in A2-R1-L1 — MUST be skipped by FEFO!
        BinStockSlot::new(
            BinSlotKey::new("BIN-A2-R1-L1", part_epoxy.clone(), StockBucket::Unrestricted, Some(LotId::from("LOT-EXPIRED"))),
            Unit::Ea,
            dec("50"),
            dec("25"),
            dec("0.2"),
            Utc.with_ymd_and_hms(2025, 1, 1, 8, 0, 0).unwrap(),
            Some(NaiveDate::from_ymd_opt(2026, 5, 15).unwrap()),
        ),
        // Quarantine bin — MUST NEVER be picked!
        BinStockSlot::new(
            BinSlotKey::new("BIN-QR-01", part_epoxy.clone(), StockBucket::Quarantine, Some(LotId::from("LOT-QUAR"))),
            Unit::Ea,
            dec("50"),
            dec("25"),
            dec("0.2"),
            Utc.with_ymd_and_hms(2026, 1, 1, 8, 0, 0).unwrap(),
            Some(NaiveDate::from_ymd_opt(2026, 6, 10).unwrap()),
        ),
        // Earliest VALID expiry (2026-07-01) in B01-R2-L3, received LATER (2026-04-01), with 4 of 10 reserved -> 6 available!
        BinStockSlot::new(
            BinSlotKey::new("BIN-B01-R2-L3", part_epoxy.clone(), StockBucket::Unrestricted, Some(LotId::from("LOT-FEFO-1"))),
            Unit::Ea,
            dec("10"),
            dec("5"),
            dec("0.1"),
            Utc.with_ymd_and_hms(2026, 4, 1, 8, 0, 0).unwrap(),
            Some(NaiveDate::from_ymd_opt(2026, 7, 1).unwrap()),
        )
        .with_reserved(dec("4")),
        // Second earliest expiry (2026-09-01) in A10-R1-L2, received EARLIER (2026-02-01), 20 available.
        BinStockSlot::new(
            BinSlotKey::new("BIN-A10-R1-L2", part_epoxy.clone(), StockBucket::Unrestricted, Some(LotId::from("LOT-FEFO-2"))),
            Unit::Ea,
            dec("20"),
            dec("10"),
            dec("0.2"),
            Utc.with_ymd_and_hms(2026, 2, 1, 8, 0, 0).unwrap(),
            Some(NaiveDate::from_ymd_and_hms_opt_unused(2026, 9, 1)),
        ),
        // Bolts for FIFO: older receipt in A2-R2-L1 (2026-01-10, 5 avail), newer receipt in A2-R1-L1 (2026-05-01, 50 avail).
        BinStockSlot::new(
            BinSlotKey::new("BIN-A2-R2-L1", part_bolt.clone(), StockBucket::Unrestricted, Some(LotId::from("LOT-OLD"))),
            Unit::Ea,
            dec("5"),
            dec("0.5"),
            dec("0.01"),
            Utc.with_ymd_and_hms(2026, 1, 10, 8, 0, 0).unwrap(),
            None,
        ),
        BinStockSlot::new(
            BinSlotKey::new("BIN-A2-R1-L1", part_bolt.clone(), StockBucket::Unrestricted, Some(LotId::from("LOT-NEW"))),
            Unit::Ea,
            dec("50"),
            dec("5.0"),
            dec("0.1"),
            Utc.with_ymd_and_hms(2026, 5, 1, 8, 0, 0).unwrap(),
            None,
        ),
    ];

    // Wave combines a Sales Order (FEFO: 10 epoxy -> must take 6 from LOT-FEFO-1 + 4 from LOT-FEFO-2)
    // and a Work Order Kit (FIFO: 8 bolts -> must take 5 from LOT-OLD + 3 from LOT-NEW).
    let wave = PickWave::new_draft(
        "WAVE-2026-001",
        CompanyCode::from("US01"),
        plant,
        AllocationStrategy::Fefo,
        planning_date,
        vec![
            WaveDemandLine::new(
                "DL-SO-1",
                WaveDemandSource::SalesOrder("SO-1001".into()),
                part_epoxy.clone(),
                StockBucket::Unrestricted,
                dec("10"),
                Unit::Ea,
            ),
            WaveDemandLine::new(
                "DL-WO-1",
                WaveDemandSource::WorkOrderKit("WO-5001".into()),
                part_bolt.clone(),
                StockBucket::Unrestricted,
                dec("8"),
                Unit::Ea,
            )
            .with_strategy(AllocationStrategy::Fifo),
        ],
    )
    .unwrap();

    let tasks = plan_wave_picks(&wave, &bins, &slots).unwrap();
    assert_eq!(tasks.len(), 4);

    // Verify pick-path ordering strictly follows natural aisle -> rack -> level:
    // 1) A2 / rack 1 / level 1 (LOT-NEW, 3 bolts)
    // 2) A2 / rack 2 / level 1 (LOT-OLD, 5 bolts)
    // 3) A10 / rack 1 / level 2 (LOT-FEFO-2, 4 epoxy)
    // 4) B01 / rack 2 / level 3 (LOT-FEFO-1, 6 epoxy)
    let path_bins: Vec<&str> = tasks.iter().map(|t| t.bin_id.as_str()).collect();
    assert_eq!(
        path_bins,
        vec![
            "BIN-A2-R1-L1",
            "BIN-A2-R2-L1",
            "BIN-A10-R1-L2",
            "BIN-B01-R2-L3",
        ]
    );
    assert_eq!(tasks[0].sequence, 1);
    assert_eq!(tasks[0].task_id, "WAVE-2026-001-T001");
    assert_eq!(tasks[3].sequence, 4);
    assert_eq!(tasks[3].task_id, "WAVE-2026-001-T004");

    // Verify FEFO selected ALL 6 unreserved units of LOT-FEFO-1 (2026-07-01) and 4 of LOT-FEFO-2 (2026-09-01),
    // skipping LOT-EXPIRED and LOT-QUAR!
    let fefo_1 = tasks.iter().find(|t| t.lot_id == Some(LotId::from("LOT-FEFO-1"))).unwrap();
    let fefo_2 = tasks.iter().find(|t| t.lot_id == Some(LotId::from("LOT-FEFO-2"))).unwrap();
    assert_eq!(fefo_1.planned_qty, dec("6"));
    assert_eq!(fefo_2.planned_qty, dec("4"));
    assert!(tasks.iter().all(|t| t.lot_id != Some(LotId::from("LOT-EXPIRED"))));
    assert!(tasks.iter().all(|t| t.lot_id != Some(LotId::from("LOT-QUAR"))));

    // Verify FIFO selected ALL 5 units of LOT-OLD (2026-01-10) before taking 3 from LOT-NEW (2026-05-01)!
    let bolt_old = tasks.iter().find(|t| t.lot_id == Some(LotId::from("LOT-OLD"))).unwrap();
    let bolt_new = tasks.iter().find(|t| t.lot_id == Some(LotId::from("LOT-NEW"))).unwrap();
    assert_eq!(bolt_old.planned_qty, dec("5"));
    assert_eq!(bolt_new.planned_qty, dec("3"));
}

trait NaiveDateExt {
    fn from_ymd_and_hms_opt_unused(y: i32, m: u32, d: u32) -> NaiveDate;
}

impl NaiveDateExt for NaiveDate {
    fn from_ymd_and_hms_opt_unused(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }
}

// ============================================================================
// 3. Barcode Parser & GS1 SSCC-18 Mod-10 Check Digit Verification
// ============================================================================

#[test]
fn barcode_parsing_gs1_128_bomcad_and_sscc18_mod10_check_digits() {
    // 1) Official GS1 Mod-10 check digit vectors:
    //    GTIN-13 stem "629104150021" -> check digit 3
    assert_eq!(compute_gs1_mod10_check_digit("629104150021").unwrap(), 3);
    //    GTIN-14 stem "0001234567890" -> check digit 5
    assert_eq!(compute_gs1_mod10_check_digit("0001234567890").unwrap(), 5);
    //    SSCC-18 stem "00614141123456789" -> check digit 0
    assert_eq!(compute_gs1_mod10_check_digit("00614141123456789").unwrap(), 0);

    // 2) Sscc18 generation and exhaustive single-digit corruption detection across all 18 positions!
    let sscc = Sscc18::generate(0, "0614141", 123_456_789).unwrap();
    assert_eq!(sscc.as_str(), "006141411234567890");
    assert_eq!(sscc.check_digit(), 0);
    assert_eq!(sscc.gs1_128(), "(00)006141411234567890");
    assert_eq!(Sscc18::parse("(00)006141411234567890").unwrap(), sscc);

    for pos in 0..18 {
        let mut bytes = sscc.as_str().as_bytes().to_vec();
        bytes[pos] = if bytes[pos] == b'9' { b'0' } else { bytes[pos] + 1 };
        let mutated = String::from_utf8(bytes).unwrap();
        assert!(
            Sscc18::parse(&mutated).is_err(),
            "mutating position {pos} in SSCC-18 MUST fail Mod-10 check"
        );
    }

    // 3) GS1-128 parenthesized human-readable decoding: (01)/(10)/(17)/(21)/(37)
    let gs1_hr = parse_barcode("(01)00012345678905(10)LOT-2026-A(21)SN-9001(37)24(17)270600").unwrap();
    match gs1_hr {
        BarcodePayload::Gs1_128(d) => {
            assert_eq!(d.gtin14.as_deref(), Some("00012345678905"));
            assert_eq!(d.lot_id, Some(LotId::from("LOT-2026-A")));
            assert_eq!(d.serial_no, Some(SerialNo::from("SN-9001")));
            assert_eq!(d.count, Some(24));
            // GS1 day "00" resolves to last day of June 2027 (2027-06-30)
            assert_eq!(d.expiry_date, Some(NaiveDate::from_ymd_opt(2027, 6, 30).unwrap()));
        }
        other => panic!("expected Gs1_128, got {other:?}"),
    }

    // 4) Raw FNC1 (\x1d) scanner stream with ]C1 symbology prefix decodes identically!
    let gs1_raw = parse_barcode("]C1010001234567890510LOT-2026-A\x1d21SN-9001\x1d3724").unwrap();
    match gs1_raw {
        BarcodePayload::Gs1_128(d) => {
            assert_eq!(d.gtin14.as_deref(), Some("00012345678905"));
            assert_eq!(d.lot_id, Some(LotId::from("LOT-2026-A")));
            assert_eq!(d.serial_no, Some(SerialNo::from("SN-9001")));
            assert_eq!(d.count, Some(24));
        }
        other => panic!("expected Gs1_128, got {other:?}"),
    }

    // Invalid GTIN-14 check digit rejected!
    assert!(parse_barcode("(01)00012345678906(10)LOT-1").is_err());

    // 5) BOMCAD:BIN:, BOMCAD:LOT:, and LPN: decoding
    assert_eq!(
        parse_barcode("BOMCAD:BIN:US-01:A01-01-01").unwrap(),
        BarcodePayload::Bin {
            plant: Some(PlantId::from("US-01")),
            bin_id: BinId::from("A01-01-01"),
            raw: "BOMCAD:BIN:US-01:A01-01-01".to_string(),
        }
    );
    assert_eq!(
        parse_barcode("BOMCAD:LOT:CELL-21700:LOT-88").unwrap(),
        BarcodePayload::Lot {
            part_id: Some(PartId::from("CELL-21700")),
            lot_id: LotId::from("LOT-88"),
            raw: "BOMCAD:LOT:CELL-21700:LOT-88".to_string(),
        }
    );
    assert_eq!(
        parse_barcode("LPN:HU-0001").unwrap(),
        BarcodePayload::HandlingUnit {
            lpn: "HU-0001".to_string(),
            sscc18: None,
            raw: "LPN:HU-0001".to_string(),
        }
    );
    let lpn_sscc = parse_barcode(&format!("LPN:{}", sscc.as_str())).unwrap();
    assert_eq!(
        lpn_sscc,
        BarcodePayload::HandlingUnit {
            lpn: sscc.as_str().to_string(),
            sscc18: Some(sscc),
            raw: "LPN:006141411234567890".to_string(),
        }
    );
}

// ============================================================================
// 4. Multi-Carton Packing & Carton Weight Limits
// ============================================================================

#[test]
fn multi_carton_packing_enforces_weight_limits_and_unique_sscc18() {
    // Carton spec: 40x30x25 cm (0.03 m3), 0.5 kg tare, 10.5 kg max gross -> 10.0 kg max net!
    let spec = standard_carton_spec(dec("10.5"));
    let now = Utc.with_ymd_and_hms(2026, 6, 5, 10, 0, 0).unwrap();

    // 7 items * 3.0 kg each = 21.0 kg net -> max 3 items (9.0 kg) per carton -> needs 3 cartons (3 + 3 + 1)!
    let cartons = plan_cartonization(
        "US01",
        "US-01",
        "0614141",
        1,
        &spec,
        &[CartonizeLine {
            part_id: PartId::from("PACK-MODULE-48V"),
            bucket: StockBucket::Unrestricted,
            lot_id: Some(LotId::from("LOT-PM1")),
            unit: Unit::Ea,
            qty_units: 7,
            unit_weight_kg: dec("3.0"),
            unit_volume_m3: dec("0.005"),
            wave_id: Some("WAVE-C1".into()),
        }],
        now,
    )
    .unwrap();

    assert_eq!(cartons.len(), 3);
    assert_eq!(cartons[0].lpn, "HU-0001");
    assert_eq!(cartons[1].lpn, "HU-0002");
    assert_eq!(cartons[2].lpn, "HU-0003");
    assert_eq!(cartons[0].net_weight_kg, dec("9.0"));
    assert_eq!(cartons[0].gross_weight_kg, dec("9.5"));
    assert_eq!(cartons[1].net_weight_kg, dec("9.0"));
    assert_eq!(cartons[2].net_weight_kg, dec("3.0"));
    assert_eq!(cartons[2].gross_weight_kg, dec("3.5"));

    // Every SSCC-18 is unique and passes GS1 Mod-10 verification!
    assert_ne!(cartons[0].sscc18, cartons[1].sscc18);
    assert_ne!(cartons[1].sscc18, cartons[2].sscc18);
    for hu in &cartons {
        Sscc18::parse(hu.sscc18.as_str()).unwrap();
        assert!(hu.gross_weight_kg <= hu.max_gross_weight_kg);
    }

    // Oversized single item (11 kg > 10 kg max net) MUST be rejected with CartonWeightLimitExceeded!
    let err = plan_cartonization(
        "US01",
        "US-01",
        "0614141",
        10,
        &spec,
        &[CartonizeLine {
            part_id: PartId::from("STATOR-HEAVY"),
            bucket: StockBucket::Unrestricted,
            lot_id: None,
            unit: Unit::Ea,
            qty_units: 1,
            unit_weight_kg: dec("11.0"),
            unit_volume_m3: dec("0.01"),
            wave_id: None,
        }],
        now,
    )
    .unwrap_err();
    assert!(matches!(err, WmsError::CartonWeightLimitExceeded { .. }));
}

// ============================================================================
// 5. Wrong-Bin / Wrong-Lot Rejection & RBAC Enforcement in ScanSession
// ============================================================================

#[test]
fn scanner_rejects_wrong_bin_wrong_lot_overweight_carton_and_unauthorized_actor() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");

    let op = warehouse_operator("US01", "US-01");
    let auditor = auditor_actor("US01", "US-01");
    let wrong_plant_op = warehouse_operator("US01", "DE-01");

    let session = ScanSession::new("handheld-01", company.clone(), plant.clone(), op);
    let auditor_session = ScanSession::new("audit-01", company.clone(), plant.clone(), auditor);
    let wrong_plant_session = ScanSession::new("handheld-de", company.clone(), plant.clone(), wrong_plant_op);

    // RBAC: Auditor and wrong-plant operator cannot register bins or confirm scans,
    // while Auditor CAN run read-only ParseBarcode!
    let bin_a = BinLocation::new("A-01-01", "US-01", "MAIN", WarehouseZone::ForwardPick, "A01", 1, 1, dec("100"), dec("1.0"));
    let bin_b = BinLocation::new("A-01-02", "US-01", "MAIN", WarehouseZone::ForwardPick, "A01", 1, 2, dec("100"), dec("1.0"));

    assert!(matches!(
        auditor_session.register_bin(&store, bin_a.clone()),
        Err(WmsError::Erp(ErpError::Unauthorized { .. }))
    ));
    assert!(matches!(
        wrong_plant_session.register_bin(&store, bin_a.clone()),
        Err(WmsError::Erp(ErpError::Unauthorized { .. }))
    ));
    assert!(matches!(
        auditor_session.execute(&store, ScanCommand::ParseBarcode("BOMCAD:BIN:US-01:A-01-01".into())),
        Ok(ScanOutcome::ParsedBarcode(BarcodePayload::Bin { .. }))
    ));

    // Register bins & putaway stock as authorized warehouse operator
    session.register_bin(&store, bin_a.clone()).unwrap();
    session.register_bin(&store, bin_b.clone()).unwrap();

    session
        .execute(
            &store,
            ScanCommand::ConfirmPutaway {
                bin_barcode: bin_a.barcode.clone(),
                part_id: PartId::from("SENSOR-HALL"),
                lot_id: Some(LotId::from("LOT-H1")),
                qty: dec("20"),
                weight_kg: dec("4.0"),
            },
        )
        .unwrap();

    // Auditor cannot confirm putaway or cycle count!
    assert!(matches!(
        auditor_session.execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: bin_a.barcode.clone(),
                part_id: PartId::from("SENSOR-HALL"),
                lot_id: Some(LotId::from("LOT-H1")),
                counted_qty: dec("19"),
            },
        ),
        Err(WmsError::Erp(ErpError::Unauthorized { .. }))
    ));

    // Create & release wave
    let wave = PickWave::new_draft(
        "WAVE-ERR-1",
        company,
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 6, 10).unwrap(),
        vec![WaveDemandLine::new(
            "L1",
            WaveDemandSource::SalesOrder("SO-900".into()),
            PartId::from("SENSOR-HALL"),
            StockBucket::Unrestricted,
            dec("10"),
            Unit::Ea,
        )],
    )
    .unwrap();
    session.create_wave(&store, wave).unwrap();
    let (released, _) = session.release_wave(&store, "WAVE-ERR-1").unwrap();
    let task_id = released.tasks[0].task_id.clone();

    // WRONG BIN scanned -> strictly rejected!
    let wrong_bin_err = session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-ERR-1".into(),
                task_id: task_id.clone(),
                scanned_bin_barcode: bin_b.barcode.clone(),
                scanned_lot_id: Some(LotId::from("LOT-H1")),
                qty: dec("10"),
            },
        )
        .unwrap_err();
    assert!(matches!(wrong_bin_err, WmsError::WrongBinBarcode { .. }));

    // WRONG LOT scanned -> strictly rejected!
    let wrong_lot_err = session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-ERR-1".into(),
                task_id: task_id.clone(),
                scanned_bin_barcode: bin_a.barcode.clone(),
                scanned_lot_id: Some(LotId::from("LOT-WRONG-999")),
                qty: dec("10"),
            },
        )
        .unwrap_err();
    assert!(matches!(wrong_lot_err, WmsError::WrongLotScanned { .. }));

    // MISSING LOT scanned -> strictly rejected!
    let missing_lot_err = session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-ERR-1".into(),
                task_id: task_id.clone(),
                scanned_bin_barcode: bin_a.barcode.clone(),
                scanned_lot_id: None,
                qty: dec("10"),
            },
        )
        .unwrap_err();
    assert!(matches!(missing_lot_err, WmsError::WrongLotScanned { .. }));

    // Verify bin quantity is completely untouched after failed scans!
    let proj_after_rejects = WmsProjection::replay(&store, &plant).unwrap();
    assert_eq!(
        proj_after_rejects.bin_qty(
            &BinId::from("A-01-01"),
            &PartId::from("SENSOR-HALL"),
            &StockBucket::Unrestricted,
            Some(&LotId::from("LOT-H1")),
        ),
        dec("20")
    );

    // Correct scan (even passing lot as BOMCAD:LOT:... barcode!) succeeds in two partial picks (4 + 6)
    session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-ERR-1".into(),
                task_id: task_id.clone(),
                scanned_bin_barcode: bin_a.barcode.clone(),
                scanned_lot_id: Some(LotId::from("BOMCAD:LOT:SENSOR-HALL:LOT-H1")),
                qty: dec("4"),
            },
        )
        .unwrap();
    let proj_partial = WmsProjection::replay(&store, &plant).unwrap();
    assert_eq!(proj_partial.waves["WAVE-ERR-1"].tasks[0].status, PickTaskStatus::PartiallyPicked);
    assert_eq!(proj_partial.waves["WAVE-ERR-1"].status, WaveStatus::Picking);

    session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-ERR-1".into(),
                task_id,
                scanned_bin_barcode: bin_a.barcode.clone(),
                scanned_lot_id: Some(LotId::from("LOT-H1")),
                qty: dec("6"),
            },
        )
        .unwrap();

    // Open carton with 2.0 kg max gross (0.5 tare -> 1.5 net max) -> packing 1.8 kg MUST fail!
    let small_spec = standard_carton_spec(dec("2.0"));
    let (hu1, _) = session.create_handling_unit(&store, &small_spec).unwrap();
    let overweight_err = session
        .execute(
            &store,
            ScanCommand::PackToHandlingUnit {
                lpn: hu1.lpn.clone(),
                part_id: PartId::from("SENSOR-HALL"),
                lot_id: Some(LotId::from("LOT-H1")),
                qty: dec("10"),
                weight_kg: dec("1.8"),
            },
        )
        .unwrap_err();
    assert!(matches!(overweight_err, WmsError::CartonWeightLimitExceeded { .. }));
}

// ============================================================================
// 6. Full End-to-End JsonlSqliteStore Replay, Cycle Count Variance,
//    Multi-Carton Ship Manifest, Conservation & Ledger Reconciliation Proof
// ============================================================================

#[test]
fn full_end_to_end_jsonl_sqlite_replay_cycle_count_multi_carton_and_conservation() {
    let dir = tempfile::tempdir().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();

    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let loc = StorageLocation::from("MAIN");
    let op = warehouse_operator("US01", "US-01");
    let mut session = ScanSession::new("tablet-bay1", company.clone(), plant.clone(), op.clone())
        .with_gs1_company_prefix("0614141");

    // 1) Register warehouse topology across zones
    let b_a01 = BinLocation::new("FP-A01-01", "US-01", "MAIN", WarehouseZone::ForwardPick, "A01", 1, 1, dec("200"), dec("2.0"))
        .with_abc_class(AbcClass::A);
    let b_b02 = BinLocation::new("FP-B02-01", "US-01", "MAIN", WarehouseZone::ForwardPick, "B02", 2, 1, dec("200"), dec("2.0"))
        .with_abc_class(AbcClass::A);
    let b_q01 = BinLocation::new("Q-01-01", "US-01", "Q-PROJ", WarehouseZone::ProjectQZone, "Q01", 1, 1, dec("500"), dec("4.0"));
    let b_qr1 = BinLocation::new("QR-01-01", "US-01", "QUAR", WarehouseZone::QuarantineZone, "Z01", 1, 1, dec("300"), dec("3.0"));

    for b in [&b_a01, &b_b02, &b_q01, &b_qr1] {
        session.register_bin(&store, b.clone()).unwrap();
    }

    let cell = PartId::from("CELL-21700-50E");
    let bms = PartId::from("BMS-16S-PRO");
    let wbs = WbsId::from("WBS-GRID-9");
    let policy = PutawayPolicy::default();

    // 2) Directed putaway + confirm putaway of two FEFO cell lots, one Q-stock BMS lot, and one Quarantine lot
    let lot_early = LotId::from("LOT-2026-EARLY");
    let lot_late = LotId::from("LOT-2026-LATE");
    let lot_q = LotId::from("LOT-Q-BMS");
    let lot_quar = LotId::from("LOT-QUAR-01");

    // Putaway LOT-LATE into FP-A01-01 first (earlier receipt, later expiry 2027-12-01)
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: b_a01.barcode.clone(),
                part_id: cell.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(lot_late.clone()),
                unit: Unit::Ea,
                qty: dec("40"),
                weight_kg: dec("20.0"),
                volume_m3: dec("0.20"),
                received_at: Some(Utc.with_ymd_and_hms(2026, 2, 1, 9, 0, 0).unwrap()),
                expiry_date: Some(NaiveDate::from_ymd_opt(2027, 12, 1).unwrap()),
                is_hazmat: false,
            },
        )
        .unwrap();

    // Use live WmsProjection::suggest_putaway to route LOT-EARLY (different lot -> avoids FP-A01-01 mixed lot -> picks FP-B02-01!)
    let proj_mid = WmsProjection::replay(&store, &plant).unwrap();
    let sug_early = proj_mid
        .suggest_putaway(
            &PutawayRequest::new(
                plant.clone(),
                cell.clone(),
                StockBucket::Unrestricted,
                Some(lot_early.clone()),
                dec("30"),
                Unit::Ea,
                dec("15.0"),
                dec("0.15"),
                AbcClass::A,
            ),
            &policy,
        )
        .unwrap();
    assert_eq!(sug_early.recommended_bin.bin_id, BinId::from("FP-B02-01"));

    // Register lot metadata and confirm putaway via handheld ScanCommand::ConfirmPutaway!
    session.register_lot_metadata(
        cell.clone(),
        Some(lot_early.clone()),
        PutawayLotMetadata {
            bucket: StockBucket::Unrestricted,
            unit: Unit::Ea,
            volume_per_unit_m3: dec("0.005"),
            received_at: Some(Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0).unwrap()),
            expiry_date: Some(NaiveDate::from_ymd_opt(2026, 8, 15).unwrap()),
            is_hazmat: false,
        },
    );
    session
        .execute(
            &store,
            ScanCommand::ConfirmPutaway {
                bin_barcode: sug_early.recommended_bin.barcode.clone(),
                part_id: cell.clone(),
                lot_id: Some(lot_early.clone()),
                qty: dec("30"),
                weight_kg: dec("15.0"),
            },
        )
        .unwrap();

    // Putaway Project Q-Stock into ProjectQZone and Quarantine into QuarantineZone
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: b_q01.barcode.clone(),
                part_id: bms.clone(),
                bucket: StockBucket::ProjectQStock(wbs.clone()),
                lot_id: Some(lot_q.clone()),
                unit: Unit::Ea,
                qty: dec("12"),
                weight_kg: dec("6.0"),
                volume_m3: dec("0.06"),
                received_at: Some(Utc.with_ymd_and_hms(2026, 3, 15, 9, 0, 0).unwrap()),
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: b_qr1.barcode.clone(),
                part_id: cell.clone(),
                bucket: StockBucket::Quarantine,
                lot_id: Some(lot_quar.clone()),
                unit: Unit::Ea,
                qty: dec("5"),
                weight_kg: dec("2.5"),
                volume_m3: dec("0.025"),
                received_at: Some(Utc.with_ymd_and_hms(2026, 4, 10, 9, 0, 0).unwrap()),
                expiry_date: Some(NaiveDate::from_ymd_opt(2026, 7, 1).unwrap()),
                is_hazmat: false,
            },
        )
        .unwrap();

    // 3) Cycle count scan on FP-A01-01 (system 40, physical count 38 -> variance -2, emits wms.cycle_counted!)
    let cc_out = session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: b_a01.barcode.clone(),
                part_id: cell.clone(),
                lot_id: Some(lot_late.clone()),
                counted_qty: dec("38"),
            },
        )
        .unwrap();
    match cc_out {
        ScanOutcome::CycleCounted(rec) => {
            assert_eq!(rec.system_qty, dec("40"));
            assert_eq!(rec.counted_qty, dec("38"));
            assert_eq!(rec.variance_qty, dec("-2"));
        }
        other => panic!("expected CycleCounted, got {other:?}"),
    }

    // Also test positive cycle count variance on Q-01-01 (12 -> 13, variance +1)
    let cc_gain = session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: b_q01.barcode.clone(),
                part_id: bms.clone(),
                lot_id: Some(lot_q.clone()),
                counted_qty: dec("13"),
            },
        )
        .unwrap();
    match cc_gain {
        ScanOutcome::CycleCounted(rec) => {
            assert_eq!(rec.variance_qty, dec("1"));
        }
        other => panic!("expected CycleCounted, got {other:?}"),
    }

    // 4) Create & release FEFO Wave grouping SO-2026-1 (35 cells -> 30 from LOT-EARLY + 5 from LOT-LATE)
    //    and WO-KIT-9 (6 Q-stock BMS from ProjectQZone).
    let wave = PickWave::new_draft(
        "WAVE-2026-042",
        company.clone(),
        plant.clone(),
        AllocationStrategy::Fefo,
        NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
        vec![
            WaveDemandLine::new(
                "SO-LINE-1",
                WaveDemandSource::SalesOrder("SO-2026-1".into()),
                cell.clone(),
                StockBucket::Unrestricted,
                dec("35"),
                Unit::Ea,
            ),
            WaveDemandLine::new(
                "WO-LINE-1",
                WaveDemandSource::WorkOrderKit("WO-KIT-9".into()),
                bms.clone(),
                StockBucket::ProjectQStock(wbs.clone()),
                dec("6"),
                Unit::Ea,
            ),
        ],
    )
    .unwrap();
    session.create_wave(&store, wave).unwrap();
    let (released, _) = session.release_wave(&store, "WAVE-2026-042").unwrap();
    assert_eq!(released.status, WaveStatus::Released);
    assert_eq!(released.tasks.len(), 3);

    // Pick path order: A01 (FP-A01-01, 5 LOT-LATE) -> B02 (FP-B02-01, 30 LOT-EARLY) -> Q01 (Q-01-01, 6 LOT-Q-BMS)
    assert_eq!(released.tasks[0].bin_id, BinId::from("FP-A01-01"));
    assert_eq!(released.tasks[0].planned_qty, dec("5"));
    assert_eq!(released.tasks[1].bin_id, BinId::from("FP-B02-01"));
    assert_eq!(released.tasks[1].planned_qty, dec("30"));
    assert_eq!(released.tasks[2].bin_id, BinId::from("Q-01-01"));
    assert_eq!(released.tasks[2].planned_qty, dec("6"));

    // Confirm a competing wave cannot steal already-reserved stock!
    let competing_wave = PickWave::new_draft(
        "WAVE-COMPETE",
        company.clone(),
        plant.clone(),
        AllocationStrategy::Fefo,
        NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
        vec![WaveDemandLine::new(
            "SO-COMP",
            WaveDemandSource::SalesOrder("SO-999".into()),
            cell.clone(),
            StockBucket::Unrestricted,
            dec("34"), // only 38 - 5 = 33 left unreserved!
            Unit::Ea,
        )],
    )
    .unwrap();
    session.create_wave(&store, competing_wave).unwrap();
    assert!(matches!(
        session.release_wave(&store, "WAVE-COMPETE"),
        Err(WmsError::InsufficientAllocatableStock { requested, available, .. })
            if requested == dec("34") && available == dec("33")
    ));

    // 5) Execute all 3 pick scans
    for task in &released.tasks {
        session
            .execute(
                &store,
                ScanCommand::ConfirmPick {
                    wave_id: "WAVE-2026-042".into(),
                    task_id: task.task_id.clone(),
                    scanned_bin_barcode: task.bin_barcode.clone(),
                    scanned_lot_id: task.lot_id.clone(),
                    qty: task.planned_qty,
                },
            )
            .unwrap();
    }

    // 6) Pack across TWO numbered handling units (HU-0001 and HU-0002) respecting 15 kg max gross!
    let carton_spec = standard_carton_spec(dec("15.0"));
    let (hu1, _) = session.create_handling_unit(&store, &carton_spec).unwrap();
    let (hu2, _) = session.create_handling_unit(&store, &carton_spec).unwrap();
    assert_eq!(hu1.lpn, "HU-0001");
    assert_eq!(hu2.lpn, "HU-0002");
    Sscc18::parse(hu1.sscc18.as_str()).unwrap();
    Sscc18::parse(hu2.sscc18.as_str()).unwrap();

    // Pack 25 cells of LOT-EARLY (12.5 kg) into HU-0001 -> gross 13.0 kg <= 15.0 kg
    session
        .execute(
            &store,
            ScanCommand::PackToHandlingUnit {
                lpn: hu1.lpn_barcode(),
                part_id: cell.clone(),
                lot_id: Some(lot_early.clone()),
                qty: dec("25"),
                weight_kg: dec("12.5"),
            },
        )
        .unwrap();

    // Pack remaining 5 LOT-EARLY (2.5 kg) + 5 LOT-LATE (2.5 kg) + 6 LOT-Q-BMS (3.0 kg) into HU-0002 -> gross 8.5 kg <= 15.0 kg
    session
        .execute(
            &store,
            ScanCommand::PackToHandlingUnit {
                lpn: hu2.lpn.clone(),
                part_id: cell.clone(),
                lot_id: Some(lot_early.clone()),
                qty: dec("5"),
                weight_kg: dec("2.5"),
            },
        )
        .unwrap();
    session
        .execute(
            &store,
            ScanCommand::PackToHandlingUnit {
                lpn: hu2.lpn.clone(),
                part_id: cell.clone(),
                lot_id: Some(lot_late.clone()),
                qty: dec("5"),
                weight_kg: dec("2.5"),
            },
        )
        .unwrap();
    session
        .execute(
            &store,
            ScanCommand::PackToHandlingUnit {
                lpn: hu2.lpn.clone(),
                part_id: bms.clone(),
                lot_id: Some(lot_q.clone()),
                qty: dec("6"),
                weight_kg: dec("3.0"),
            },
        )
        .unwrap();

    // Verify wave auto-transitioned Picking -> Packed!
    let proj_packed = WmsProjection::replay(&store, &plant).unwrap();
    assert_eq!(proj_packed.waves["WAVE-2026-042"].status, WaveStatus::Packed);
    assert_eq!(proj_packed.handling_units["HU-0001"].gross_weight_kg, dec("13.0"));
    assert_eq!(proj_packed.handling_units["HU-0002"].gross_weight_kg, dec("8.5"));

    // 7) Ship BOTH handling units via ScanCommand::ShipHandlingUnit
    let ship1 = session
        .execute(
            &store,
            ScanCommand::ShipHandlingUnit {
                lpn: hu1.sscc18.gs1_128(),
                carrier: "UPS Freight".into(),
                tracking_no: "1Z999AA10123456784".into(),
            },
        )
        .unwrap();
    assert!(matches!(ship1, ScanOutcome::Shipped { ref lpn, .. } if lpn == "HU-0001"));

    let ship2 = session
        .execute(
            &store,
            ScanCommand::ShipHandlingUnit {
                lpn: hu2.lpn.clone(),
                carrier: "UPS Freight".into(),
                tracking_no: "1Z999AA10123456791".into(),
            },
        )
        .unwrap();
    assert!(matches!(ship2, ScanOutcome::Shipped { ref lpn, .. } if lpn == "HU-0002"));

    // Verify live projection before cold reload
    let live_proj = WmsProjection::replay(&store, &plant).unwrap();
    assert_eq!(live_proj.waves["WAVE-2026-042"].status, WaveStatus::Shipped);
    assert_eq!(live_proj.handling_units["HU-0001"].status, HandlingUnitStatus::Shipped);
    assert_eq!(live_proj.handling_units["HU-0002"].status, HandlingUnitStatus::Shipped);
    let mut shipped = live_proj.handling_units["HU-0002"].clone();
    assert_eq!(
        shipped.close().unwrap_err().to_string(),
        "Handling unit HU-0002 has already shipped."
    );

    // Combined multi-carton ShipmentManifest across the whole wave
    let wave_manifest = live_proj
        .wave_shipment_manifest(
            "WAVE-2026-042",
            "MAN-WAVE-042",
            "UPS Freight",
            Utc.with_ymd_and_hms(2026, 6, 15, 16, 0, 0).unwrap(),
        )
        .unwrap();
    assert_eq!(wave_manifest.total_cartons, 2);
    assert_eq!(wave_manifest.total_tare_weight_kg, dec("1.0"));
    assert_eq!(wave_manifest.total_net_weight_kg, dec("20.5"));
    assert_eq!(wave_manifest.total_gross_weight_kg, dec("21.5"));
    assert_eq!(wave_manifest.total_units_by_part[&cell], dec("35"));
    assert_eq!(wave_manifest.total_units_by_part[&bms], dec("6"));
    assert_eq!(wave_manifest.tracking_numbers.len(), 2);

    // 8) Verify canonical wms.* events are persisted to disk JSONL and replay deterministically
    //    on a BRAND NEW JsonlSqliteStore instance (cold restart / Git sync)!
    drop(store);
    let reopened = JsonlSqliteStore::open(dir.path()).unwrap();
    let replayed = WmsProjection::replay(&reopened, &plant).unwrap();
    assert_eq!(live_proj, replayed);

    // Check canonical wms.cycle_counted events exist in store
    let cc_events = reopened
        .query(&bomcad_erp_core::EventFilter {
            plant: Some(plant.clone()),
            event_type: Some(events::CYCLE_COUNTED.to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cc_events.len(), 2);

    // 9) Prove 100% bin-level stock conservation!
    let report = replayed.verify_conservation();
    assert!(report.is_conserved, "conservation report failed: {report:#?}");
    assert_eq!(report.total_discrepancy, Decimal::ZERO);
    assert_eq!(report.negative_bin_slots, 0);
    assert_eq!(report.over_reserved_slots, 0);
    assert_eq!(report.capacity_violations, 0);

    // Spot-check exact remaining in-bin balances after picks + cycle counts:
    // LOT-LATE: 40 putaway - 2 cycle_count - 5 picked = 33 in FP-A01-01
    assert_eq!(
        replayed.bin_qty(&BinId::from("FP-A01-01"), &cell, &StockBucket::Unrestricted, Some(&lot_late)),
        dec("33")
    );
    // LOT-EARLY: 30 putaway - 30 picked = 0 (slot cleanly freed)
    assert_eq!(
        replayed.bin_qty(&BinId::from("FP-B02-01"), &cell, &StockBucket::Unrestricted, Some(&lot_early)),
        dec("0")
    );
    assert!(replayed.bin_occupancy(&BinId::from("FP-B02-01")).unwrap().is_empty());
    // LOT-Q-BMS: 12 putaway + 1 cycle_count - 6 picked = 7 in Q-01-01
    assert_eq!(
        replayed.bin_qty(&BinId::from("Q-01-01"), &bms, &StockBucket::ProjectQStock(wbs.clone()), Some(&lot_q)),
        dec("7")
    );
    // LOT-QUAR: 5 untouched in QR-01-01
    assert_eq!(
        replayed.bin_qty(&BinId::from("QR-01-01"), &cell, &StockBucket::Quarantine, Some(&lot_quar)),
        dec("5")
    );

    // 10) Cross-reconcile WMS projection against financial bomcad-ledger StockLedger!
    let ledger_policy = LedgerPolicy::new(Currency::USD);
    let post_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
    // Mirror exact net on-hand balances (33 LOT-LATE, 7 LOT-Q-BMS, 5 LOT-QUAR) in StockLedger
    let mut r1 = MovementRequest::goods_receipt_po(&*company.0, &*plant.0, &*loc.0, &*cell.0, Qty::each(33), dec("3.50"), post_date, "PO-1");
    r1.lot_id = Some(lot_late.clone());
    LedgerService::post_movement(&reopened, &op, &ledger_policy, r1).unwrap();

    let mut r2 = MovementRequest::goods_receipt_po(&*company.0, &*plant.0, "Q-PROJ", &*bms.0, Qty::each(7), dec("45.00"), post_date, "PO-2");
    r2.bucket = StockBucket::ProjectQStock(wbs.clone());
    r2.wbs_id = Some(wbs);
    r2.lot_id = Some(lot_q);
    LedgerService::post_movement(&reopened, &op, &ledger_policy, r2).unwrap();

    let mut r3 = MovementRequest::goods_receipt_po(&*company.0, &*plant.0, "QUAR", &*cell.0, Qty::each(5), dec("3.50"), post_date, "PO-3");
    r3.bucket = StockBucket::Quarantine;
    r3.lot_id = Some(lot_quar);
    LedgerService::post_movement(&reopened, &op, &ledger_policy, r3).unwrap();

    let ledger = StockLedger::project(&reopened, &company).unwrap();
    let rec = replayed.reconcile_with_ledger(&ledger);
    assert!(rec.is_reconciled, "WMS-to-Ledger reconciliation failed: {rec:#?}");
}

#[test]
fn cross_unit_pick_pair_to_each_and_cycle_count_zero_out_conserve_stock() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let session = ScanSession::new("handheld-uom", company.clone(), plant.clone(), warehouse_operator("US01", "US-01"));

    let bin = BinLocation::new("FP-U01", "US-01", "MAIN", WarehouseZone::ForwardPick, "U01", 1, 1, dec("100"), dec("1.0"));
    session.register_bin(&store, bin.clone()).unwrap();

    // Put away 10 Pairs (= 20 Ea) of matched bearings
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin.barcode.clone(),
                part_id: PartId::from("BEARING-MATCHED"),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(LotId::from("LOT-BRG1")),
                unit: Unit::Pair,
                qty: dec("10"),
                weight_kg: dec("10.0"),
                volume_m3: dec("0.2"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    // Demand 6 Ea (= 3 Pairs) in wave
    let wave = PickWave::new_draft(
        "WAVE-UOM-1",
        company,
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        vec![WaveDemandLine::new(
            "L1",
            WaveDemandSource::WorkOrderKit("WO-UOM".into()),
            PartId::from("BEARING-MATCHED"),
            StockBucket::Unrestricted,
            dec("6"),
            Unit::Ea,
        )],
    )
    .unwrap();
    session.create_wave(&store, wave).unwrap();
    let (rel, _) = session.release_wave(&store, "WAVE-UOM-1").unwrap();
    let task = &rel.tasks[0];

    // Pick 6 Ea -> leaves exactly 7 Pairs in bin!
    session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-UOM-1".into(),
                task_id: task.task_id.clone(),
                scanned_bin_barcode: bin.barcode.clone(),
                scanned_lot_id: Some(LotId::from("(10)LOT-BRG1")),
                qty: dec("6"),
            },
        )
        .unwrap();

    let proj1 = WmsProjection::replay(&store, &plant).unwrap();
    assert_eq!(
        proj1.bin_qty(&BinId::from("FP-U01"), &PartId::from("BEARING-MATCHED"), &StockBucket::Unrestricted, Some(&LotId::from("LOT-BRG1"))),
        dec("7")
    );
    let rep1 = proj1.verify_conservation();
    assert!(rep1.is_conserved, "cross-unit conservation failed: {rep1:#?}");

    // Zero-out cycle count on remaining 7 Pairs -> variance = -7, bin cleanly emptied!
    let cc = session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: bin.barcode,
                part_id: PartId::from("BEARING-MATCHED"),
                lot_id: Some(LotId::from("LOT-BRG1")),
                counted_qty: dec("0"),
            },
        )
        .unwrap();
    assert!(matches!(cc, ScanOutcome::CycleCounted(r) if r.variance_qty == dec("-7")));

    let proj2 = WmsProjection::replay(&store, &plant).unwrap();
    assert!(proj2.bin_occupancy(&BinId::from("FP-U01")).unwrap().is_empty());
    assert!(proj2.verify_conservation().is_conserved);
}

#[test]
fn multi_plant_replay_isolation_and_mixed_lot_policy_and_hu_guards() {
    let dir = tempfile::tempdir().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();

    let us_session = ScanSession::new("tab-us", "US01", "US-01", warehouse_operator("US01", "US-01"));
    let de_session = ScanSession::new("tab-de", "DE01", "DE-01", warehouse_operator("DE01", "DE-01"));

    let us_bin = BinLocation::new("A-01", "US-01", "MAIN", WarehouseZone::ForwardPick, "A01", 1, 1, dec("100"), dec("1.0"));
    let de_bin = BinLocation::new("A-01", "DE-01", "MAIN", WarehouseZone::ForwardPick, "A01", 1, 1, dec("100"), dec("1.0"));
    us_session.register_bin(&store, us_bin.clone()).unwrap();
    de_session.register_bin(&store, de_bin.clone()).unwrap();

    us_session
        .execute(
            &store,
            ScanCommand::ConfirmPutaway {
                bin_barcode: us_bin.barcode.clone(),
                part_id: PartId::from("BOLT-M8"),
                lot_id: Some(LotId::from("LOT-US")),
                qty: dec("100"),
                weight_kg: dec("5.0"),
            },
        )
        .unwrap();
    de_session
        .execute(
            &store,
            ScanCommand::ConfirmPutaway {
                bin_barcode: de_bin.barcode.clone(),
                part_id: PartId::from("BOLT-M8"),
                lot_id: Some(LotId::from("LOT-DE")),
                qty: dec("250"),
                weight_kg: dec("12.5"),
            },
        )
        .unwrap();

    // Plant replay strictly isolates US-01 from DE-01!
    let proj_us = WmsProjection::replay(&store, &PlantId::from("US-01")).unwrap();
    let proj_de = WmsProjection::replay(&store, &PlantId::from("DE-01")).unwrap();
    assert_eq!(proj_us.total_in_bin_qty(&PartId::from("BOLT-M8"), &StockBucket::Unrestricted, Some(&LotId::from("LOT-US"))), dec("100"));
    assert_eq!(proj_us.total_in_bin_qty(&PartId::from("BOLT-M8"), &StockBucket::Unrestricted, Some(&LotId::from("LOT-DE"))), dec("0"));
    assert_eq!(proj_de.total_in_bin_qty(&PartId::from("BOLT-M8"), &StockBucket::Unrestricted, Some(&LotId::from("LOT-DE"))), dec("250"));

    // Mixed-lot allowed policy still penalizes mixed-lot bin vs empty bin, and falls back to mixed-lot if only bin!
    let allow_mixed = PutawayPolicy {
        allow_mixed_lots: true,
        ..Default::default()
    };
    let sug = proj_us
        .suggest_putaway(
            &PutawayRequest::new(
                PlantId::from("US-01"),
                PartId::from("BOLT-M8"),
                StockBucket::Unrestricted,
                Some(LotId::from("LOT-US-2")),
                dec("20"),
                Unit::Ea,
                dec("1.0"),
                dec("0.05"),
                AbcClass::B,
            ),
            &allow_mixed,
        )
        .unwrap();
    assert_eq!(sug.recommended_bin.bin_id, BinId::from("A-01"));
    assert_eq!(sug.breakdown.consolidation, allow_mixed.mixed_lot_penalty);

    // Volume overflow & inactive bin filtering in directed putaway
    let bins = vec![
        BinLocation::new("INACT-1", "US-01", "MAIN", WarehouseZone::ForwardPick, "A01", 1, 1, dec("500"), dec("5.0"))
            .with_dedicated_part("FOAM-PACK")
            .with_active(false),
        BinLocation::new("SMALL-VOL", "US-01", "MAIN", WarehouseZone::ForwardPick, "A01", 2, 1, dec("500"), dec("0.2"))
            .with_dedicated_part("FOAM-PACK"),
        BinLocation::new("BIG-VOL", "US-01", "MAIN", WarehouseZone::BulkStorage, "B01", 1, 1, dec("500"), dec("2.0")),
    ];
    let vol_sug = suggest_putaway_bin(
        &bins,
        &[],
        &PutawayRequest::new(
            PlantId::from("US-01"),
            PartId::from("FOAM-PACK"),
            StockBucket::Unrestricted,
            None,
            dec("10"),
            Unit::Ea,
            dec("2.0"),
            dec("0.8"),
            AbcClass::C,
        ),
        &PutawayPolicy::default(),
    )
    .unwrap();
    assert_eq!(vol_sug.recommended_bin.bin_id, BinId::from("BIG-VOL"));
    assert!(vol_sug.rejected.iter().any(|r| r.bin_id == BinId::from("INACT-1") && matches!(r.reason, RejectionReason::Inactive)));
    assert!(vol_sug.rejected.iter().any(|r| r.bin_id == BinId::from("SMALL-VOL") && matches!(r.reason, RejectionReason::ExceedsVolumeCapacity { .. })));

    // Empty HU cannot be shipped!
    let (empty_hu, _) = us_session.create_handling_unit(&store, &standard_carton_spec(dec("10.0"))).unwrap();
    let ship_empty = us_session
        .execute(
            &store,
            ScanCommand::ShipHandlingUnit {
                lpn: empty_hu.lpn,
                carrier: "FedEx".into(),
                tracking_no: "FX-001".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(ship_empty, WmsError::InvalidHandlingUnitState { .. }));
}

// ============================================================================
// Wave 8 Regression Tests: RT3-P0-08 (Concurrent Pick/Pack + Mixed-Unit Putaway)
// ============================================================================

#[test]
fn rt3_p0_08_concurrent_confirm_pick_prevents_negative_and_phantom_stock() {
    use std::sync::{Arc, Barrier};

    let co = CompanyCode::from("US01");
    let plant = PlantId::from("US-OCC-1");
    let op = warehouse_operator("US01", "US-OCC-1");
    let part = PartId::from("MOTOR-OCC");
    let lot = LotId::from("LOT-OCC-1");

    // Case (a1): 4 threads concurrently picking 6 EA from a 10 EA bin/task -> exactly 1 succeeds,
    // remaining slot qty = 4 EA, zero negative slots, 100% conserved.
    let store = Arc::new(bomcad_erp_core::SqliteWalServerStore::open_in_memory().unwrap());
    let session = Arc::new(ScanSession::new("occ-pick-6", co.clone(), plant.clone(), op.clone()));
    let bin = BinLocation::new(
        "A01-01",
        plant.as_str(),
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        1,
        dec("500"),
        dec("5.0"),
    );
    let bin_barcode = bin.barcode.clone();
    session.register_bin(store.as_ref(), bin).unwrap();
    session
        .confirm_putaway_detailed(
            store.as_ref(),
            PutawayConfirmationInput {
                bin_barcode: bin_barcode.clone(),
                part_id: part.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(lot.clone()),
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("20"),
                volume_m3: dec("0.5"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();
    let wave = PickWave::new_draft(
        "W-OCC-6",
        co.clone(),
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 4, 15).unwrap(),
        vec![WaveDemandLine::new(
            "L1",
            WaveDemandSource::SalesOrder("SO-OCC-6".into()),
            part.clone(),
            StockBucket::Unrestricted,
            dec("10"),
            Unit::Ea,
        )],
    )
    .unwrap();
    session.create_wave(store.as_ref(), wave).unwrap();
    let (released, _) = session.release_wave(store.as_ref(), "W-OCC-6").unwrap();
    let task_id = released.tasks[0].task_id.clone();

    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let st = store.clone();
        let sess = session.clone();
        let bar = barrier.clone();
        let tid = task_id.clone();
        let bcode = bin_barcode.clone();
        let l = lot.clone();
        handles.push(std::thread::spawn(move || {
            bar.wait();
            sess.execute(
                st.as_ref(),
                ScanCommand::ConfirmPick {
                    wave_id: "W-OCC-6".into(),
                    task_id: tid,
                    scanned_bin_barcode: bcode,
                    scanned_lot_id: Some(l),
                    qty: dec("6"),
                },
            )
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(ok_count, 1, "only 1 of 4 concurrent 6-EA picks may succeed on 10 EA bin");

    let proj = WmsProjection::replay(store.as_ref(), &plant).unwrap();
    let report = proj.verify_conservation();
    assert!(report.is_conserved, "stock conservation failed: {report:#?}");
    assert_eq!(report.negative_bin_slots, 0);
    assert_eq!(report.total_discrepancy, Decimal::ZERO);
    assert_eq!(
        proj.bin_qty(&BinId::from("A01-01"), &part, &StockBucket::Unrestricted, Some(&lot)),
        dec("4")
    );

    // Case (a2): 4 threads concurrently picking full 10 EA -> exactly 1 succeeds, zero phantom stock.
    let store2 = Arc::new(InMemoryEventStore::new());
    let session2 = Arc::new(ScanSession::new("occ-pick-10", co.clone(), plant.clone(), op));
    let bin2 = BinLocation::new(
        "A01-02",
        plant.as_str(),
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        2,
        dec("500"),
        dec("5.0"),
    );
    let bin2_barcode = bin2.barcode.clone();
    session2.register_bin(store2.as_ref(), bin2).unwrap();
    session2
        .confirm_putaway_detailed(
            store2.as_ref(),
            PutawayConfirmationInput {
                bin_barcode: bin2_barcode.clone(),
                part_id: part.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(lot.clone()),
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("20"),
                volume_m3: dec("0.5"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();
    let wave2 = PickWave::new_draft(
        "W-OCC-10",
        co,
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 4, 15).unwrap(),
        vec![WaveDemandLine::new(
            "L1",
            WaveDemandSource::SalesOrder("SO-OCC-10".into()),
            part.clone(),
            StockBucket::Unrestricted,
            dec("10"),
            Unit::Ea,
        )],
    )
    .unwrap();
    session2.create_wave(store2.as_ref(), wave2).unwrap();
    let (released2, _) = session2.release_wave(store2.as_ref(), "W-OCC-10").unwrap();
    let task2_id = released2.tasks[0].task_id.clone();

    let barrier2 = Arc::new(Barrier::new(4));
    let mut handles2 = Vec::new();
    for _ in 0..4 {
        let st = store2.clone();
        let sess = session2.clone();
        let bar = barrier2.clone();
        let tid = task2_id.clone();
        let bcode = bin2_barcode.clone();
        let l = lot.clone();
        handles2.push(std::thread::spawn(move || {
            bar.wait();
            sess.execute(
                st.as_ref(),
                ScanCommand::ConfirmPick {
                    wave_id: "W-OCC-10".into(),
                    task_id: tid,
                    scanned_bin_barcode: bcode,
                    scanned_lot_id: Some(l),
                    qty: dec("10"),
                },
            )
        }));
    }
    let results2: Vec<_> = handles2.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results2.iter().filter(|r| r.is_ok()).count(),
        1,
        "only 1 of 4 concurrent 10-EA picks may succeed"
    );
    let proj2 = WmsProjection::replay(store2.as_ref(), &plant).unwrap();
    let report2 = proj2.verify_conservation();
    assert!(report2.is_conserved, "phantom stock detected: {report2:#?}");
    assert_eq!(report2.total_discrepancy, Decimal::ZERO);
    assert_eq!(report2.lines[0].picked_staging_qty, dec("10"));
    assert_eq!(report2.lines[0].in_bin_qty, Decimal::ZERO);

    // Case (a3): Replay strictly rejects a forged PICK_CONFIRMED when bin slot is absent/exhausted.
    let forged = bomcad_erp_core::EventEnvelope::new(
        CompanyCode::from("US01"),
        Some(plant.clone()),
        "forged",
        "test",
        bomcad_wms::WMS_AGGREGATE_TYPE,
        "US01:US-OCC-1",
        events::PICK_CONFIRMED,
        serde_json::to_value(bomcad_wms::PickConfirmedPayload {
            wave_id: "W-OCC-10".into(),
            task_id: task2_id,
            bin_id: BinId::from("A01-02"),
            bin_barcode: bin2_barcode,
            part_id: part,
            bucket: StockBucket::Unrestricted,
            lot_id: Some(lot),
            unit: Unit::Ea,
            qty: dec("1"),
            weight_kg: dec("1"),
            volume_m3: dec("0.1"),
            picked_at: Utc::now() + chrono::Duration::seconds(10),
        })
        .unwrap(),
    )
    .with_occurred_at(Utc::now() + chrono::Duration::seconds(10));
    store2.append(&[forged]).unwrap();
    let replay_err = WmsProjection::replay(store2.as_ref(), &plant).unwrap_err();
    assert!(
        matches!(replay_err, WmsError::InsufficientBinStock { .. }),
        "expected InsufficientBinStock, got {replay_err:?}"
    );
}

#[test]
fn rt3_p0_08_concurrent_pack_to_hu_prevents_double_packing() {
    use std::sync::{Arc, Barrier};

    let co = CompanyCode::from("US01");
    let plant = PlantId::from("US-PACK-1");
    let op = warehouse_operator("US01", "US-PACK-1");
    let part = PartId::from("PACK-PART");
    let lot = LotId::from("LOT-P1");

    let store = Arc::new(bomcad_erp_core::SqliteWalServerStore::open_in_memory().unwrap());
    let session = Arc::new(ScanSession::new("occ-pack", co.clone(), plant.clone(), op));
    let bin = BinLocation::new(
        "P01-01",
        plant.as_str(),
        "MAIN",
        WarehouseZone::ForwardPick,
        "P01",
        1,
        1,
        dec("500"),
        dec("5.0"),
    );
    let bin_barcode = bin.barcode.clone();
    session.register_bin(store.as_ref(), bin).unwrap();
    session
        .confirm_putaway_detailed(
            store.as_ref(),
            PutawayConfirmationInput {
                bin_barcode: bin_barcode.clone(),
                part_id: part.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(lot.clone()),
                unit: Unit::Ea,
                qty: dec("5"),
                weight_kg: dec("5"),
                volume_m3: dec("0.2"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    let wave = PickWave::new_draft(
        "W-PACK-1",
        co,
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 4, 15).unwrap(),
        vec![WaveDemandLine::new(
            "L1",
            WaveDemandSource::SalesOrder("SO-PACK-1".into()),
            part.clone(),
            StockBucket::Unrestricted,
            dec("5"),
            Unit::Ea,
        )],
    )
    .unwrap();
    session.create_wave(store.as_ref(), wave).unwrap();
    let (released, _) = session.release_wave(store.as_ref(), "W-PACK-1").unwrap();
    session
        .execute(
            store.as_ref(),
            ScanCommand::ConfirmPick {
                wave_id: "W-PACK-1".into(),
                task_id: released.tasks[0].task_id.clone(),
                scanned_bin_barcode: bin_barcode,
                scanned_lot_id: Some(lot.clone()),
                qty: dec("5"),
            },
        )
        .unwrap();

    let (hu1, _) = session
        .create_handling_unit(store.as_ref(), &standard_carton_spec(dec("20")))
        .unwrap();
    let (hu2, _) = session
        .create_handling_unit(store.as_ref(), &standard_carton_spec(dec("20")))
        .unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for lpn in [hu1.lpn.clone(), hu2.lpn.clone()] {
        let st = store.clone();
        let sess = session.clone();
        let bar = barrier.clone();
        let p = part.clone();
        let l = lot.clone();
        handles.push(std::thread::spawn(move || {
            bar.wait();
            sess.execute(
                st.as_ref(),
                ScanCommand::PackToHandlingUnit {
                    lpn,
                    part_id: p,
                    lot_id: Some(l),
                    qty: dec("5"),
                    weight_kg: dec("5"),
                },
            )
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "only 1 of 2 concurrent PackToHandlingUnit calls may pack LOT-P1"
    );
    assert!(results.iter().any(|r| matches!(r, Err(WmsError::InsufficientPickedStock { .. }))));

    let proj = WmsProjection::replay(store.as_ref(), &plant).unwrap();
    let report = proj.verify_conservation();
    assert!(report.is_conserved, "double-pack broke conservation: {report:#?}");
    assert_eq!(report.total_discrepancy, Decimal::ZERO);
    let total_packed: Decimal = proj
        .handling_units
        .values()
        .flat_map(|h| h.items.iter())
        .map(|i| i.qty)
        .sum();
    assert_eq!(total_packed, dec("5"));
}

#[test]
fn rt3_p0_08_mixed_unit_putaway_converts_and_rejects_incompatible_units() {
    let store = InMemoryEventStore::new();
    let plant = PlantId::from("US-UNIT-1");
    let session = ScanSession::new(
        "mixed-unit",
        CompanyCode::from("US01"),
        plant.clone(),
        warehouse_operator("US01", "US-UNIT-1"),
    );
    let bin = BinLocation::new(
        "U01-01",
        plant.as_str(),
        "MAIN",
        WarehouseZone::BulkStorage,
        "U01",
        1,
        1,
        dec("500"),
        dec("5.0"),
    );
    let bcode = bin.barcode.clone();
    session.register_bin(&store, bin).unwrap();

    let part = PartId::from("RESIN-PELLET");
    let lot = Some(LotId::from("LOT-MASS-1"));

    // Put away 1 KG then 500 G into the exact same (bin, part, bucket, lot) slot.
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bcode.clone(),
                part_id: part.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: lot.clone(),
                unit: Unit::Kg,
                qty: dec("1"),
                weight_kg: dec("1.0"),
                volume_m3: dec("0.01"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bcode.clone(),
                part_id: part.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: lot.clone(),
                unit: Unit::G,
                qty: dec("500"),
                weight_kg: dec("0.5"),
                volume_m3: dec("0.005"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    let proj = WmsProjection::replay(&store, &plant).unwrap();
    assert_eq!(
        proj.bin_qty(&BinId::from("U01-01"), &part, &StockBucket::Unrestricted, lot.as_ref()),
        dec("1.5"),
        "1 KG + 500 G must convert to 1.5 KG (not 501 KG)"
    );
    let report = proj.verify_conservation();
    assert!(report.is_conserved, "mixed-unit putaway broke conservation: {report:#?}");
    assert_eq!(report.total_discrepancy, Decimal::ZERO);

    // Putting away incompatible dimension (EA into a KG slot) MUST be rejected before persisting!
    let err = session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bcode,
                part_id: part,
                bucket: StockBucket::Unrestricted,
                lot_id: lot,
                unit: Unit::Ea,
                qty: dec("5"),
                weight_kg: dec("1.0"),
                volume_m3: dec("0.01"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap_err();
    assert!(matches!(err, WmsError::Erp(ErpError::DimensionMismatch { .. })));
}

#[test]
fn rt3_p2_003_non_ascii_gs1_barcodes_return_error_without_panic() {
    let store = InMemoryEventStore::new();
    let plant = PlantId::from("US-UTF8-1");
    let session = ScanSession::new(
        "utf8-scan",
        CompanyCode::from("US01"),
        plant.clone(),
        auditor_actor("US01", "US-UTF8-1"),
    );

    // Exact repros from RT3-P2-003 plus additional multibyte UTF-8 GS1 payloads.
    for hostile in [
        "€€",
        "00a€€€€€€",
        "]C1€€",
        "01€€€€€€€€",
        "(01)00012345678905(10)LOT€1",
        "\x1d€€",
    ] {
        let err = parse_barcode(hostile).expect_err("non-ASCII GS1 barcode must return Err");
        assert!(
            matches!(err, WmsError::InvalidBarcode { .. }),
            "expected InvalidBarcode for '{hostile}', got {err:?}"
        );
        let cmd_err = session
            .execute(&store, ScanCommand::ParseBarcode(hostile.to_string()))
            .expect_err("ScanCommand::ParseBarcode must return Err on non-ASCII GS1");
        assert!(matches!(cmd_err, WmsError::InvalidBarcode { .. }));
    }
}

#[test]
fn rt3_p2_009_cycle_count_enforces_bin_capacity_and_project_q_isolation() {
    let store = InMemoryEventStore::new();
    let plant = PlantId::from("US-CC-CAP");
    let co = CompanyCode::from("US01");
    let mut session = ScanSession::new(
        "cc-cap",
        co.clone(),
        plant.clone(),
        warehouse_operator("US01", "US-CC-CAP"),
    );

    // 1. Register bin B1 (max_weight_kg = 100, max_volume_m3 = 2.0) and put away qty 10 (50 kg, 1.0 m3).
    let bin_b1 = BinLocation::new(
        "B1",
        plant.as_str(),
        "MAIN",
        WarehouseZone::BulkStorage,
        "A01",
        1,
        1,
        dec("100"),
        dec("2.0"),
    );
    let b1_code = bin_b1.barcode.clone();
    session.register_bin(&store, bin_b1).unwrap();

    let part = PartId::from("HEAVY-PART");
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: b1_code.clone(),
                part_id: part.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("50"),
                volume_m3: dec("1.0"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    // Upward CycleCountScan to qty 30 (projected 150 kg > 100 kg, 3.0 m3 > 2.0 m3) MUST fail!
    let err_over_wt = session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: b1_code.clone(),
                part_id: part.clone(),
                lot_id: None,
                counted_qty: dec("30"),
            },
        )
        .expect_err("CycleCountScan exceeding bin max_weight_kg must be rejected");
    assert!(
        matches!(err_over_wt, WmsError::BinCapacityExceeded { ref dimension, .. } if dimension == "weight_kg"),
        "expected weight_kg BinCapacityExceeded, got {err_over_wt:?}"
    );

    // Volume-only overflow check: register bin B2 with high weight limit (1000 kg) and tight volume (1.0 m3).
    let bin_b2 = BinLocation::new(
        "B2",
        plant.as_str(),
        "MAIN",
        WarehouseZone::BulkStorage,
        "A02",
        1,
        1,
        dec("1000"),
        dec("1.0"),
    );
    let b2_code = bin_b2.barcode.clone();
    session.register_bin(&store, bin_b2).unwrap();
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: b2_code.clone(),
                part_id: part.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("10"),
                volume_m3: dec("0.6"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();
    let err_over_vol = session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: b2_code,
                part_id: part.clone(),
                lot_id: None,
                counted_qty: dec("20"),
            },
        )
        .expect_err("CycleCountScan exceeding bin max_volume_m3 must be rejected");
    assert!(
        matches!(err_over_vol, WmsError::BinCapacityExceeded { ref dimension, .. } if dimension == "volume_m3"),
        "expected volume_m3 BinCapacityExceeded, got {err_over_vol:?}"
    );

    // Within-capacity upward count on B1 (qty 15 -> 75 kg <= 100 kg, 1.5 m3 <= 2.0 m3) succeeds.
    session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: b1_code,
                part_id: part.clone(),
                lot_id: None,
                counted_qty: dec("15"),
            },
        )
        .expect("within-capacity CycleCountScan must succeed");

    // 2. ProjectQZone bucket isolation: new slot without ProjectQStock metadata MUST be rejected!
    let q_bin = BinLocation::new(
        "Q01-01",
        plant.as_str(),
        "PROJ-Q",
        WarehouseZone::ProjectQZone,
        "Q01",
        1,
        1,
        dec("500"),
        dec("5.0"),
    );
    let q_code = q_bin.barcode.clone();
    session.register_bin(&store, q_bin).unwrap();

    let err_unrestricted_in_q = session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: q_code.clone(),
                part_id: PartId::from("Q-ONLY-PART"),
                lot_id: None,
                counted_qty: dec("5"),
            },
        )
        .expect_err("CycleCountScan without ProjectQStock metadata in ProjectQZone must fail");
    assert!(matches!(err_unrestricted_in_q, WmsError::Validation(_)));

    // Registering explicit ProjectQStock metadata allows cycle-counting into ProjectQZone with proper bucket!
    let wbs = WbsId::new("WBS-CRANE-42");
    session.register_lot_metadata(
        PartId::from("Q-ONLY-PART"),
        None,
        PutawayLotMetadata {
            bucket: StockBucket::ProjectQStock(wbs.clone()),
            unit: Unit::Ea,
            volume_per_unit_m3: dec("0.1"),
            received_at: None,
            expiry_date: None,
            is_hazmat: false,
        },
    );
    let cc_q = session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: q_code,
                part_id: PartId::from("Q-ONLY-PART"),
                lot_id: None,
                counted_qty: dec("5"),
            },
        )
        .expect("CycleCountScan with ProjectQStock metadata in ProjectQZone succeeds");
    match cc_q {
        ScanOutcome::CycleCounted(rec) => {
            assert_eq!(rec.bucket, StockBucket::ProjectQStock(wbs));
        }
        other => panic!("expected CycleCounted, got {other:?}"),
    }

    // Conservation report MUST remain 100% conserved with 0 capacity violations!
    let proj = WmsProjection::replay(&store, &plant).unwrap();
    let report = proj.verify_conservation();
    assert!(report.is_conserved, "conservation broken: {report:#?}");
    assert_eq!(report.capacity_violations, 0);
}

#[test]
fn regression_rt3_p3_p0_04_pack_to_hu_rounding_never_produces_negative_slice_weight() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let session = ScanSession::new(
        "handheld-rt3-p0-04",
        company.clone(),
        plant.clone(),
        warehouse_operator("US01", "US-01"),
    );

    let bin = BinLocation::new(
        "FP-CHIP-01",
        "US-01",
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        1,
        dec("50"),
        dec("1.0"),
    );
    session.register_bin(&store, bin.clone()).unwrap();

    let part = PartId::from("TINY-CHIP");
    let lot = LotId::from("LOT-TINY");
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin.barcode.clone(),
                part_id: part.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(lot.clone()),
                unit: Unit::Ea,
                qty: dec("7"),
                weight_kg: dec("0.0002"),
                volume_m3: dec("0.0001"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    // Pick across 4 waves with qtys [2, 2, 2, 1] into picked_staging.
    for (idx, q) in ["2", "2", "2", "1"].iter().enumerate() {
        let wid = format!("WAVE-TINY-{}", idx + 1);
        let wave = PickWave::new_draft(
            wid.clone(),
            company.clone(),
            plant.clone(),
            AllocationStrategy::Fifo,
            NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
            vec![WaveDemandLine::new(
                format!("SO-TINY-{}", idx + 1),
                WaveDemandSource::SalesOrder(format!("SO-TINY-{}", idx + 1)),
                part.clone(),
                StockBucket::Unrestricted,
                dec(q),
                Unit::Ea,
            )],
        )
        .unwrap();
        session.create_wave(&store, wave).unwrap();
        let (released, _) = session.release_wave(&store, &wid).unwrap();
        let task = &released.tasks[0];
        session
            .execute(
                &store,
                ScanCommand::ConfirmPick {
                    wave_id: wid,
                    task_id: task.task_id.clone(),
                    scanned_bin_barcode: task.bin_barcode.clone(),
                    scanned_lot_id: task.lot_id.clone(),
                    qty: task.planned_qty,
                },
            )
            .unwrap();
    }

    // Tight carton max gross weight exactly equal to tare + 0.0002 so any transient overshoot fails.
    let spec = CartonSpec {
        spec_id: "TINY-CARTON".into(),
        kind: HandlingUnitKind::Carton,
        tare_weight_kg: dec("0.5000"),
        max_gross_weight_kg: dec("0.5002"),
        dimensions_cm: CartonDimensionsCm {
            length_cm: dec("20"),
            width_cm: dec("15"),
            height_cm: dec("10"),
        },
    };
    let (hu, _) = session.create_handling_unit(&store, &spec).unwrap();

    let outcome = session
        .execute(
            &store,
            ScanCommand::PackToHandlingUnit {
                lpn: hu.lpn.clone(),
                part_id: part.clone(),
                lot_id: Some(lot.clone()),
                qty: dec("7"),
                weight_kg: dec("0.0002"),
            },
        )
        .expect("PackToHandlingUnit with 4 tiny slices must succeed without negative slice weight");
    match outcome {
        ScanOutcome::PackedToHandlingUnit {
            net_weight_kg,
            gross_weight_kg,
            ..
        } => {
            assert_eq!(net_weight_kg, dec("0.0002"));
            assert_eq!(gross_weight_kg, dec("0.5002"));
        }
        other => panic!("expected PackedToHandlingUnit, got {other:?}"),
    }

    // Replay MUST succeed cleanly (never bricked by negative slice weight or transient overshoot).
    let proj = WmsProjection::replay(&store, &plant)
        .expect("WmsProjection::replay must succeed after multi-slice tiny-weight pack");
    let replayed_hu = &proj.handling_units[&hu.lpn];
    assert_eq!(replayed_hu.net_weight_kg, dec("0.0002"));
    assert_eq!(replayed_hu.gross_weight_kg, dec("0.5002"));
    assert_eq!(replayed_hu.items.len(), 4);
    for item in &replayed_hu.items {
        assert!(
            item.net_weight_kg >= Decimal::ZERO,
            "slice weight must never be negative: {item:?}"
        );
    }
    let slice_sum: Decimal = replayed_hu.items.iter().map(|i| i.net_weight_kg).sum();
    assert_eq!(slice_sum, dec("0.0002"));
    assert!(proj.verify_conservation().is_conserved);
}

#[test]
fn regression_rt3_p3_p0_05_cycle_count_inherits_pool_unit_and_rejects_incompatible_units() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let op = warehouse_operator("US01", "US-01");
    let session = ScanSession::new("handheld-rt3-p0-05", company.clone(), plant.clone(), op.clone());

    let fp1 = BinLocation::new(
        "FP-01",
        "US-01",
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        1,
        dec("500"),
        dec("5.0"),
    );
    let fp2 = BinLocation::new(
        "FP-02",
        "US-01",
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        2,
        dec("500"),
        dec("5.0"),
    );
    session.register_bin(&store, fp1.clone()).unwrap();
    session.register_bin(&store, fp2.clone()).unwrap();

    let wire = PartId::from("WIRE-HARNESS");
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: fp1.barcode.clone(),
                part_id: wire.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::M,
                qty: dec("10"),
                weight_kg: dec("2.0"),
                volume_m3: dec("0.1"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    // 1) Explicit incompatible unit (Unit::Ea into Unit::M pool) MUST fail loudly!
    let err_incompat = session
        .cycle_count_detailed(
            &store,
            CycleCountInput {
                bin_barcode: fp2.barcode.clone(),
                part_id: wire.clone(),
                lot_id: None,
                unit: Some(Unit::Ea),
                counted_qty: dec("5"),
            },
        )
        .expect_err("CycleCount with incompatible Unit::Ea into Unit::M pool must fail");
    assert!(
        matches!(err_incompat, WmsError::Erp(ErpError::DimensionMismatch { .. })),
        "expected DimensionMismatch, got {err_incompat:?}"
    );

    // 2) Handheld CycleCountScan without metadata on empty FP-02 MUST inherit Unit::M from pool_units!
    session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: fp2.barcode.clone(),
                part_id: wire.clone(),
                lot_id: None,
                counted_qty: dec("5"),
            },
        )
        .expect("CycleCountScan inheriting Unit::M from pool_units must succeed");

    let proj = WmsProjection::replay(&store, &plant).unwrap();
    let fp2_slot = proj
        .slots
        .get(&BinSlotKey::new(
            BinId::from("FP-02"),
            wire.clone(),
            StockBucket::Unrestricted,
            None,
        ))
        .expect("FP-02 slot must exist");
    assert_eq!(fp2_slot.unit, Unit::M, "FP-02 slot must inherit Unit::M, never Unit::Ea");
    assert!(proj.verify_conservation().is_conserved);

    // 3) Reconcile against 15 M in StockLedger -> must reconcile cleanly.
    let mut ledger_policy_m = LedgerPolicy::new(Currency::USD);
    ledger_policy_m.default_base_unit = Unit::M;
    let post_date = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
    let req_m = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "MAIN",
        "WIRE-HARNESS",
        Qty::new(dec("15"), Unit::M),
        dec("4.00"),
        post_date,
        "PO-WIRE-1",
    );
    LedgerService::post_movement(&store, &op, &ledger_policy_m, req_m).unwrap();
    let ledger_m = StockLedger::project(&store, &company).unwrap();
    let rec_m = proj.reconcile_with_ledger(&ledger_m);
    assert!(rec_m.is_reconciled, "15 M WMS vs 15 M ledger should reconcile: {rec_m:#?}");

    // 4) Reconciling 15 M WMS against a 15 Ea StockLedger MUST report a unit dimension discrepancy!
    let ledger_policy = LedgerPolicy::new(Currency::USD);
    let store_ea = InMemoryEventStore::new();
    LedgerService::post_movement(
        &store_ea,
        &op,
        &ledger_policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "MAIN",
            "WIRE-HARNESS",
            Qty::new(dec("15"), Unit::Ea),
            dec("4.00"),
            post_date,
            "PO-WIRE-EA",
        ),
    )
    .unwrap();
    let ledger_ea = StockLedger::project(&store_ea, &company).unwrap();
    let rec_mismatch = proj.reconcile_with_ledger(&ledger_ea);
    assert!(
        !rec_mismatch.is_reconciled,
        "15 M WMS must NEVER falsely reconcile against 15 Ea ledger"
    );
    assert!(!rec_mismatch.discrepancies.is_empty());
    assert!(!rec_mismatch.unit_mismatches.is_empty());

    // 5) Replaying a corrupted/hostile CYCLE_COUNTED event with Unit::Ea into a Unit::M pool MUST fail loudly!
    let mut corrupted_events = store
        .query(&bomcad_erp_core::EventFilter {
            plant: Some(plant.clone()),
            aggregate_type: Some(WMS_AGGREGATE_TYPE.to_string()),
            ..Default::default()
        })
        .unwrap();
    let bad_cc = CycleCountedPayload {
        bin_id: BinId::from("FP-02"),
        bin_barcode: fp2.barcode.clone(),
        part_id: wire.clone(),
        bucket: StockBucket::Unrestricted,
        lot_id: None,
        unit: Unit::Ea,
        system_qty: dec("0"),
        counted_qty: dec("5"),
        variance_qty: dec("5"),
        weight_delta_kg: Decimal::ZERO,
        volume_delta_m3: Decimal::ZERO,
        counted_at: Utc::now(),
    };
    corrupted_events.push(EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        "corrupt-writer",
        "corrupt-writer",
        WMS_AGGREGATE_TYPE,
        "US01:US-01",
        events::CYCLE_COUNTED,
        serde_json::to_value(&bad_cc).unwrap(),
    ));
    let replay_err = WmsProjection::replay_events(&plant, &corrupted_events)
        .expect_err("replaying incompatible Unit::Ea cycle count into Unit::M pool must fail");
    assert!(matches!(replay_err, WmsError::Erp(ErpError::DimensionMismatch { .. })));

    // 6) Compatible unit normalization in reconcile_with_ledger: 1500 Cm in WMS == 15 M in ledger!
    let store_cm = InMemoryEventStore::new();
    let sess_cm = ScanSession::new("handheld-cm", company.clone(), plant.clone(), op.clone());
    sess_cm.register_bin(&store_cm, fp1.clone()).unwrap();
    sess_cm
        .confirm_putaway_detailed(
            &store_cm,
            PutawayConfirmationInput {
                bin_barcode: fp1.barcode.clone(),
                part_id: wire.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Cm,
                qty: dec("1500"),
                weight_kg: dec("3.0"),
                volume_m3: dec("0.1"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();
    let proj_cm = WmsProjection::replay(&store_cm, &plant).unwrap();
    let rec_cm = proj_cm.reconcile_with_ledger(&ledger_m);
    assert!(rec_cm.is_reconciled, "1500 Cm WMS should reconcile to 15 M ledger: {rec_cm:#?}");
}

#[test]
fn regression_rt3_p3_p1_03_pack_to_hu_forbids_cross_bucket_mixing_and_supports_scoping() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let session = ScanSession::new(
        "handheld-rt3-p1-03",
        company.clone(),
        plant.clone(),
        warehouse_operator("US01", "US-01"),
    );

    let bin_unr = BinLocation::new(
        "FP-BOLT-01",
        "US-01",
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        1,
        dec("500"),
        dec("5.0"),
    );
    let bin_q = BinLocation::new(
        "Q-BOLT-01",
        "US-01",
        "PROJ-Q",
        WarehouseZone::ProjectQZone,
        "Q01",
        1,
        1,
        dec("500"),
        dec("5.0"),
    );
    session.register_bin(&store, bin_unr.clone()).unwrap();
    session.register_bin(&store, bin_q.clone()).unwrap();

    let bolt = PartId::from("BOLT-M8");
    let lot = LotId::from("LOT-B1");
    let wbs = WbsId::new("WBS-99");

    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin_unr.barcode.clone(),
                part_id: bolt.clone(),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(lot.clone()),
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("1.0"),
                volume_m3: dec("0.01"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin_q.barcode.clone(),
                part_id: bolt.clone(),
                bucket: StockBucket::ProjectQStock(wbs.clone()),
                lot_id: Some(lot.clone()),
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("1.0"),
                volume_m3: dec("0.01"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    // Pick both buckets into picked_staging.
    let w_unr = PickWave::new_draft(
        "WAVE-UNR",
        company.clone(),
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        vec![WaveDemandLine::new(
            "SO-UNR",
            WaveDemandSource::SalesOrder("SO-UNR".into()),
            bolt.clone(),
            StockBucket::Unrestricted,
            dec("10"),
            Unit::Ea,
        )],
    )
    .unwrap();
    session.create_wave(&store, w_unr).unwrap();
    let (rel_unr, _) = session.release_wave(&store, "WAVE-UNR").unwrap();
    session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-UNR".into(),
                task_id: rel_unr.tasks[0].task_id.clone(),
                scanned_bin_barcode: rel_unr.tasks[0].bin_barcode.clone(),
                scanned_lot_id: rel_unr.tasks[0].lot_id.clone(),
                qty: dec("10"),
            },
        )
        .unwrap();

    let w_q = PickWave::new_draft(
        "WAVE-Q99",
        company.clone(),
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        vec![WaveDemandLine::new(
            "WO-Q-99",
            WaveDemandSource::WorkOrderKit("WO-Q-99".into()),
            bolt.clone(),
            StockBucket::ProjectQStock(wbs.clone()),
            dec("10"),
            Unit::Ea,
        )],
    )
    .unwrap();
    session.create_wave(&store, w_q).unwrap();
    let (rel_q, _) = session.release_wave(&store, "WAVE-Q99").unwrap();
    session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-Q99".into(),
                task_id: rel_q.tasks[0].task_id.clone(),
                scanned_bin_barcode: rel_q.tasks[0].bin_barcode.clone(),
                scanned_lot_id: rel_q.tasks[0].lot_id.clone(),
                qty: dec("10"),
            },
        )
        .unwrap();

    let (hu_unr, _) = session
        .create_handling_unit(&store, &standard_carton_spec(dec("15")))
        .unwrap();
    let (hu_q, _) = session
        .create_handling_unit(&store, &standard_carton_spec(dec("15")))
        .unwrap();

    // Unscoped PackToHandlingUnit across Unrestricted + ProjectQStock MUST be rejected!
    let err_mix = session
        .execute(
            &store,
            ScanCommand::PackToHandlingUnit {
                lpn: hu_unr.lpn.clone(),
                part_id: bolt.clone(),
                lot_id: Some(lot.clone()),
                qty: dec("20"),
                weight_kg: dec("2.0"),
            },
        )
        .expect_err("unscoped PackToHandlingUnit mixing Unrestricted and ProjectQStock must fail");
    assert!(matches!(err_mix, WmsError::Validation(_)));

    // Scoped packing by explicit bucket succeeds cleanly for each bucket without cross-draining!
    session
        .pack_to_handling_unit_detailed(
            &store,
            PackToHandlingUnitInput {
                lpn: hu_unr.lpn.clone(),
                part_id: bolt.clone(),
                lot_id: Some(lot.clone()),
                bucket: Some(StockBucket::Unrestricted),
                wave_id: None,
                qty: dec("10"),
                weight_kg: dec("1.0"),
            },
        )
        .expect("bucket-scoped Unrestricted pack must succeed");
    session
        .execute(
            &store,
            ScanCommand::PackToHandlingUnitScoped {
                lpn: hu_q.lpn.clone(),
                part_id: bolt.clone(),
                lot_id: Some(lot.clone()),
                bucket: Some(StockBucket::ProjectQStock(wbs.clone())),
                wave_id: Some("WAVE-Q99".into()),
                qty: dec("10"),
                weight_kg: dec("1.0"),
            },
        )
        .expect("bucket+wave-scoped ProjectQStock pack must succeed");

    let proj = WmsProjection::replay(&store, &plant).unwrap();
    assert_eq!(proj.handling_units[&hu_unr.lpn].items.len(), 1);
    assert_eq!(
        proj.handling_units[&hu_unr.lpn].items[0].bucket,
        StockBucket::Unrestricted
    );
    assert_eq!(proj.handling_units[&hu_q.lpn].items.len(), 1);
    assert_eq!(
        proj.handling_units[&hu_q.lpn].items[0].bucket,
        StockBucket::ProjectQStock(wbs)
    );
    assert!(proj.verify_conservation().is_conserved);
}

#[test]
fn rt4_p3_p0_06_wms_multi_company_shared_plant_isolation_and_duplicate_hu_replay() {
    use bomcad_wms::{HandlingUnit, HuCreatedPayload};

    let store = InMemoryEventStore::new();
    let plant = PlantId::from("SHARED-WMS-01");
    let us = CompanyCode::from("US01");
    let de = CompanyCode::from("DE01");

    let us_session = ScanSession::new("tab-us-shared", us.clone(), plant.clone(), warehouse_operator("US01", "SHARED-WMS-01"));
    let de_session = ScanSession::new("tab-de-shared", de.clone(), plant.clone(), warehouse_operator("DE01", "SHARED-WMS-01"));

    // Both companies register the SAME bin ID and put away stock on the shared plant independently!
    let bin = BinLocation::new(
        "FP-SHARED-01",
        plant.clone(),
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        1,
        dec("500"),
        dec("5"),
    );
    us_session.register_bin(&store, bin.clone()).unwrap();
    de_session
        .register_bin(&store, bin.clone())
        .expect("DE01 must register its own bin independently on shared plant");

    us_session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin.barcode.clone(),
                part_id: PartId::from("PART-SHARED"),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(LotId::from("LOT-US")),
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("10"),
                volume_m3: dec("0.2"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();
    de_session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin.barcode.clone(),
                part_id: PartId::from("PART-SHARED"),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(LotId::from("LOT-DE")),
                unit: Unit::Ea,
                qty: dec("25"),
                weight_kg: dec("25"),
                volume_m3: dec("0.5"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    // US01 creates & releases wave, picks, creates HU-0001; DE01 cannot touch US01's wave or HU!
    let wave_us = PickWave::new_draft(
        "WAVE-US-ONLY",
        us.clone(),
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        vec![WaveDemandLine::new(
            "SO-US-1",
            WaveDemandSource::SalesOrder("SO-US-1".into()),
            PartId::from("PART-SHARED"),
            StockBucket::Unrestricted,
            dec("5"),
            Unit::Ea,
        )],
    )
    .unwrap();
    us_session.create_wave(&store, wave_us).unwrap();
    assert!(
        de_session.release_wave(&store, "WAVE-US-ONLY").is_err(),
        "DE01 session must not see or release US01 wave"
    );
    let (rel_us, _) = us_session.release_wave(&store, "WAVE-US-ONLY").unwrap();
    us_session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-US-ONLY".into(),
                task_id: rel_us.tasks[0].task_id.clone(),
                scanned_bin_barcode: bin.barcode.clone(),
                scanned_lot_id: Some(LotId::from("LOT-US")),
                qty: dec("5"),
            },
        )
        .unwrap();
    let (hu_us, _) = us_session
        .create_handling_unit(&store, &standard_carton_spec(dec("20")))
        .unwrap();
    let (hu_de, _) = de_session
        .create_handling_unit(&store, &standard_carton_spec(dec("20")))
        .expect("DE01 can create its own HU-0001 independently");
    assert_eq!(hu_us.lpn, "HU-0001");
    assert_eq!(hu_de.lpn, "HU-0001");

    // Company-scoped replay returns strictly isolated stock and HUs!
    let proj_us = WmsProjection::replay_for_company(&store, &us, &plant).unwrap();
    let proj_de = WmsProjection::replay_for_company(&store, &de, &plant).unwrap();
    assert_eq!(
        proj_us.bin_qty(&BinId::from("FP-SHARED-01"), &PartId::from("PART-SHARED"), &StockBucket::Unrestricted, Some(&LotId::from("LOT-US"))),
        dec("5")
    );
    assert_eq!(
        proj_us.bin_qty(&BinId::from("FP-SHARED-01"), &PartId::from("PART-SHARED"), &StockBucket::Unrestricted, Some(&LotId::from("LOT-DE"))),
        Decimal::ZERO
    );
    assert_eq!(
        proj_de.bin_qty(&BinId::from("FP-SHARED-01"), &PartId::from("PART-SHARED"), &StockBucket::Unrestricted, Some(&LotId::from("LOT-DE"))),
        dec("25")
    );
    assert!(proj_us.verify_conservation().is_conserved);
    assert!(proj_de.verify_conservation().is_conserved);

    // Duplicate LPN / SSCC-18 on HU_CREATED replay MUST return Validation error (never overwrite)!
    let dup_hu = HandlingUnit::new(
        1,
        "0614141",
        us.clone(),
        plant.clone(),
        &standard_carton_spec(dec("50")),
        Utc::now(),
    )
    .unwrap();
    let dup_ev = EventEnvelope::new(
        us.clone(),
        Some(plant.clone()),
        "attacker",
        "forged",
        WMS_AGGREGATE_TYPE,
        format!("{us}:{plant}"),
        events::HU_CREATED,
        serde_json::to_value(HuCreatedPayload {
            handling_unit: dup_hu,
        })
        .unwrap(),
    );
    store.append(&[dup_ev]).unwrap();
    let dup_err = WmsProjection::replay_for_company(&store, &us, &plant)
        .expect_err("duplicate HU LPN/SSCC-18 on replay must fail instead of overwriting");
    assert!(matches!(dup_err, WmsError::Validation(_)));
}

#[test]
fn rt4_p3_p1_03_carton_spec_validation_cartonize_rounding_and_checked_math() {
    use bomcad_wms::{BinOccupancy, HandlingUnit};

    let now = Utc::now();

    // 1. HandlingUnit::new & plan_cartonization reject invalid CartonSpec (negative tare, max <= tare, overflow/zero volume)
    let neg_tare_spec = CartonSpec {
        spec_id: "BAD-TARE".into(),
        kind: HandlingUnitKind::Carton,
        dimensions_cm: CartonDimensionsCm {
            length_cm: dec("40"),
            width_cm: dec("30"),
            height_cm: dec("20"),
        },
        tare_weight_kg: dec("-1"),
        max_gross_weight_kg: dec("10"),
    };
    assert!(matches!(
        HandlingUnit::new(1, "0614141", "US01", "US-01", &neg_tare_spec, now),
        Err(WmsError::Validation(_))
    ));
    let zero_net_spec = CartonSpec {
        spec_id: "BAD-MAX".into(),
        kind: HandlingUnitKind::Carton,
        dimensions_cm: CartonDimensionsCm {
            length_cm: dec("40"),
            width_cm: dec("30"),
            height_cm: dec("20"),
        },
        tare_weight_kg: dec("10"),
        max_gross_weight_kg: dec("10"),
    };
    assert!(matches!(
        HandlingUnit::new(1, "0614141", "US01", "US-01", &zero_net_spec, now),
        Err(WmsError::Validation(_))
    ));
    let ovf_dim_spec = CartonSpec {
        spec_id: "OVF-DIM".into(),
        kind: HandlingUnitKind::Carton,
        dimensions_cm: CartonDimensionsCm {
            length_cm: Decimal::MAX,
            width_cm: Decimal::MAX,
            height_cm: Decimal::MAX,
        },
        tare_weight_kg: dec("1"),
        max_gross_weight_kg: dec("10"),
    };
    assert!(matches!(
        HandlingUnit::new(1, "0614141", "US01", "US-01", &ovf_dim_spec, now),
        Err(WmsError::Validation(_))
    ));
    // CartonDimensionsCm::volume_m3() with Decimal::MAX NEVER panics!
    assert_eq!(ovf_dim_spec.dimensions_cm.volume_m3(), Decimal::MAX);

    let dummy_line = CartonizeLine {
        part_id: PartId::from("P1"),
        bucket: StockBucket::Unrestricted,
        lot_id: None,
        unit: Unit::Ea,
        qty_units: 1,
        unit_weight_kg: dec("1"),
        unit_volume_m3: dec("0.001"),
        wave_id: None,
    };
    assert!(matches!(
        plan_cartonization("US01", "US-01", "0614141", 1, &neg_tare_spec, &[dummy_line.clone()], now),
        Err(WmsError::Validation(_))
    ));
    assert!(matches!(
        plan_cartonization("US01", "US-01", "0614141", 1, &ovf_dim_spec, &[dummy_line], now),
        Err(WmsError::Validation(_))
    ));

    // 2. High-precision unit_weight / unit_volume where rem / unit rounds up -> decrements `take` cleanly without overpacking!
    // 1 / 0.3333333333333333333333333334 = 2.999999... but 3 * 0.3333333333333333333333333334 = 1.0000000000000000000000000002 > 1
    let tight_spec = CartonSpec::new(
        "TIGHT-1KG",
        HandlingUnitKind::Carton,
        CartonDimensionsCm::new(dec("100"), dec("100"), dec("100")).unwrap(), // 1.0 m3
        dec("0"),
        dec("1"),
    )
    .unwrap();
    let repeating_line = CartonizeLine {
        part_id: PartId::from("TIGHT-PART"),
        bucket: StockBucket::Unrestricted,
        lot_id: None,
        unit: Unit::Ea,
        qty_units: 5,
        unit_weight_kg: dec("0.3333333333333333333333333334"),
        unit_volume_m3: dec("0.3333333333333333333333333334"),
        wave_id: None,
    };
    let cartons =
        plan_cartonization("US01", "US-01", "0614141", 1, &tight_spec, &[repeating_line], now)
            .expect("high-precision cartonization must decrement take and never error or overpack");
    assert_eq!(cartons.len(), 3, "2 + 2 + 1 units across 3 cartons");
    for hu in &cartons {
        assert!(hu.gross_weight_kg <= tight_spec.max_gross_weight_kg);
    }

    // 3. BinOccupancy::compute() and suggest_putaway_bin() (`score_capacity`) with Decimal::MAX NEVER panic!
    let huge_bin = BinLocation::new(
        "BULK-HUGE-01",
        "US-01",
        "MAIN",
        WarehouseZone::BulkStorage,
        "A01",
        1,
        1,
        Decimal::MAX,
        Decimal::MAX,
    );
    let huge_slot = BinStockSlot::new(
        BinSlotKey::new("BULK-HUGE-01", "P-HUGE", StockBucket::Unrestricted, None),
        Unit::Ea,
        dec("1"),
        Decimal::MAX / dec("2"),
        Decimal::MAX / dec("2"),
        now,
        None,
    );
    let occ = BinOccupancy::compute(&huge_bin, &[&huge_slot, &huge_slot, &huge_slot]);
    assert_eq!(occ.used_weight_kg, Decimal::MAX);
    assert_eq!(occ.remaining_weight_kg, Decimal::ZERO);

    let req = PutawayRequest::new(
        "US-01",
        "P-HUGE",
        StockBucket::Unrestricted,
        None,
        dec("1"),
        Unit::Ea,
        Decimal::MAX / dec("2"),
        Decimal::MAX / dec("2"),
        AbcClass::C,
    );
    let sug = suggest_putaway_bin(&[huge_bin], &[], &req, &PutawayPolicy::default())
        .expect("score_capacity must handle Decimal::MAX/2 without panicking");
    assert_eq!(sug.recommended_bin.bin_id, BinId::from("BULK-HUGE-01"));
}

#[test]
fn rt4_p3_p1_04_cycle_count_rejects_below_reserved_qty_while_pick_tasks_open() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let session = ScanSession::new(
        "tab-cc-res",
        company.clone(),
        plant.clone(),
        warehouse_operator("US01", "US-01"),
    );

    let bin = BinLocation::new(
        "FP-RES-01",
        plant.clone(),
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        1,
        dec("200"),
        dec("2"),
    );
    session.register_bin(&store, bin.clone()).unwrap();
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin.barcode.clone(),
                part_id: PartId::from("PART-RES"),
                bucket: StockBucket::Unrestricted,
                lot_id: Some(LotId::from("LOT-R1")),
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("10"),
                volume_m3: dec("0.2"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    // Release a wave reserving 6 of the 10 units in FP-RES-01.
    let wave = PickWave::new_draft(
        "WAVE-RES-1",
        company.clone(),
        plant.clone(),
        AllocationStrategy::Fifo,
        NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        vec![WaveDemandLine::new(
            "SO-RES-1",
            WaveDemandSource::SalesOrder("SO-RES-1".into()),
            PartId::from("PART-RES"),
            StockBucket::Unrestricted,
            dec("6"),
            Unit::Ea,
        )],
    )
    .unwrap();
    session.create_wave(&store, wave).unwrap();
    let (rel, _) = session.release_wave(&store, "WAVE-RES-1").unwrap();

    // Cycle count below reserved_qty (5 < 6 and 0 < 6) MUST be rejected!
    for bad_qty in [dec("5"), dec("0")] {
        let err = session
            .execute(
                &store,
                ScanCommand::CycleCountScan {
                    bin_barcode: bin.barcode.clone(),
                    part_id: PartId::from("PART-RES"),
                    lot_id: Some(LotId::from("LOT-R1")),
                    counted_qty: bad_qty,
                },
            )
            .expect_err("cycle count below reserved_qty must be rejected");
        assert!(matches!(err, WmsError::Validation(_)), "got {err:?}");
    }

    // Cycle count equal to reserved_qty (6 == 6) succeeds cleanly.
    session
        .execute(
            &store,
            ScanCommand::CycleCountScan {
                bin_barcode: bin.barcode.clone(),
                part_id: PartId::from("PART-RES"),
                lot_id: Some(LotId::from("LOT-R1")),
                counted_qty: dec("6"),
            },
        )
        .expect("cycle count equal to reserved_qty must succeed");

    // Complete the pick of all 6 reserved units -> reservation clears, subsequent cycle count succeeds.
    session
        .execute(
            &store,
            ScanCommand::ConfirmPick {
                wave_id: "WAVE-RES-1".into(),
                task_id: rel.tasks[0].task_id.clone(),
                scanned_bin_barcode: bin.barcode.clone(),
                scanned_lot_id: Some(LotId::from("LOT-R1")),
                qty: dec("6"),
            },
        )
        .unwrap();
    let proj = WmsProjection::replay_for_company(&store, &company, &plant).unwrap();
    assert!(proj.verify_conservation().is_conserved);
}

#[test]
fn subcontractor_stock_excluded_from_bin_putaway_and_on_premise_reconciliation() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let admin = Actor::system_admin("wms-subcon");
    let session = ScanSession::new(
        "wms-subcon-test",
        company.clone(),
        plant.clone(),
        admin.clone(),
    );

    let bin = BinLocation::new(
        "A01-01",
        plant.clone(),
        "MAIN",
        WarehouseZone::ForwardPick,
        "A01",
        1,
        1,
        dec("500"),
        dec("5"),
    );
    session.register_bin(&store, bin.clone()).unwrap();

    // Putaway into StockBucket::AtSubcontractor MUST be rejected by both putaway planner & scanner!
    let sub_bucket = StockBucket::AtSubcontractor {
        vendor_id: "V-MILW-ANOD".to_string(),
    };
    let req = PutawayRequest {
        plant: plant.clone(),
        storage_location: Some(StorageLocation::from("MAIN")),
        part_id: PartId::from("HSG-ANOD"),
        bucket: sub_bucket.clone(),
        lot_id: None,
        expiry_date: None,
        qty: dec("10"),
        unit: Unit::Ea,
        weight_kg: dec("5"),
        volume_m3: dec("0.1"),
        abc_class: AbcClass::A,
        is_hazmat: false,
        requires_cold_or_dry_box: false,
        preferred_zone: None,
    };
    assert!(matches!(
        suggest_putaway_bin(&[bin.clone()], &[], &req, &PutawayPolicy::default()),
        Err(WmsError::Validation(_))
    ));
    assert!(matches!(
        session.confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin.barcode.clone(),
                part_id: PartId::from("HSG-ANOD"),
                bucket: sub_bucket,
                lot_id: None,
                unit: Unit::Ea,
                qty: dec("10"),
                weight_kg: dec("5"),
                volume_m3: dec("0.1"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        ),
        Err(WmsError::Validation(_))
    ));

    // Receive 10 pcs in ledger + WMS, then send 4 pcs off-premise to subcontractor via 541:
    // WMS (6 on-premise) vs Ledger (6 on-premise + 4 AtSubcontractor) MUST reconcile cleanly!
    let policy = LedgerPolicy::new(Currency::USD);
    let post_date = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            company.clone(),
            plant.clone(),
            "MAIN",
            "HSG-ANOD",
            Qty::each(10),
            dec("40.00"),
            post_date,
            "PO-HSG-10",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::transfer_to_subcontractor(
            company.clone(),
            plant.clone(),
            "MAIN",
            "HSG-ANOD",
            "V-MILW-ANOD",
            Qty::each(4),
            post_date,
            "SUB-541-4",
        ),
    )
    .unwrap();

    // WMS holds the 6 on-premise unrestricted units in bin A01-01
    session
        .confirm_putaway_detailed(
            &store,
            PutawayConfirmationInput {
                bin_barcode: bin.barcode,
                part_id: PartId::from("HSG-ANOD"),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty: dec("6"),
                weight_kg: dec("3"),
                volume_m3: dec("0.06"),
                received_at: None,
                expiry_date: None,
                is_hazmat: false,
            },
        )
        .unwrap();

    let proj = WmsProjection::replay_for_company(&store, &company, &plant).unwrap();
    let ledger = StockLedger::project(&store, &company).unwrap();
    assert!(ledger.reconcile().is_reconciled);
    let recon = proj.reconcile_with_ledger(&ledger);
    assert!(
        recon.is_reconciled,
        "off-premise AtSubcontractor stock must not cause on-premise WMS discrepancy: {recon:?}"
    );
}


