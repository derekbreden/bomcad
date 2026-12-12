use bomcad_erp_core::{
    Actor, BinId, CompanyCode, Currency, ErpError, EventStore, InMemoryEventStore,
    JsonlSqliteStore, LotId, PartId, PlantId, Qty, Role, SerialNo, StorageLocation, Unit, WbsId,
};
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest, StockBucket, StockLedger};
use bomcad_wms::{
    AbcClass, AllocationStrategy, BarcodePayload, BinLocation, BinSlotKey, BinStockSlot,
    CartonDimensionsCm, CartonSpec, CartonizeLine, HandlingUnitKind, HandlingUnitStatus,
    PickTaskStatus, PickWave, PutawayConfirmationInput, PutawayLotMetadata, PutawayPolicy,
    PutawayRequest, RejectionReason, ScanCommand, ScanOutcome, ScanSession, Sscc18, WarehouseZone,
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
