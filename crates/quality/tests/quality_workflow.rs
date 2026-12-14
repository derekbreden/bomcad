use bomcad_erp_core::{
    accounts, Actor, CompanyCode, Currency, EventFilter, EventStore, InMemoryEventStore, LotId,
    PartId, PlantId, Qty, Revision, Role, SerialNo, Unit, WbsId,
};
use bomcad_quality::{
    As9102MaterialCert, As9102OutsideProcessCert, AttributeMeasurement, BuildAs9102FaiInput,
    CapaId, CapaStatus, Characteristic, CharacteristicKind, CheckVerdict, CorrectiveAction,
    DigitalCheckEvidence, DigitalCheckKind, Disposition, DispositionDecision,
    EffectivenessVerification, GaugeRecord, InspectionPlan, InspectionPlanId, InspectionRecord,
    InspectionStage, InspectionVerdict, NcrId, NcrSeverity, NcrStatus, OpenCapaInput,
    OpenNcrInput, PassFailVerdict, PhysicalMeasurement, QualityEngine, RecordInspectionInput,
    validate_coc_readiness,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn qa_inspector() -> Actor {
    Actor {
        id: "qa-lead-01".into(),
        display_name: "Lead Quality Inspector".into(),
        roles: vec![Role::QualityInspector],
        allowed_companies: vec![],
        allowed_plants: vec![],
    }
}

fn atex_stator_plan() -> InspectionPlan {
    InspectionPlan {
        id: InspectionPlanId::new("IP-STATOR-ATEX-A"),
        part_id: PartId::new("STATOR-HOUSING-ATEX"),
        revision: Revision::new("A"),
        stage: InspectionStage::Atex,
        title: "ATEX Zone-1 Stator Housing Digital + Physical Coupon Inspection".into(),
        characteristics: vec![
            // Sliding fit clearance coupon: nominal 0.20 mm, limits [0.15, 0.30] mm
            Characteristic::bilateral(
                "COUPON-GAP",
                "Printed Stator-to-Bearing Clearance Coupon",
                Decimal::new(20, 2),
                Decimal::new(-5, 2),
                Decimal::new(10, 2),
                Unit::Mm,
            )
            .with_critical(true)
            .with_method("Go/No-Go pin gauge on test coupon"),
            // Flamepath length: nominal 25.40 mm ± 0.15 mm (1.000 in!)
            Characteristic::symmetric(
                "FLAMEPATH-LEN",
                "ATEX Ex-d Flamepath Joint Length",
                Decimal::new(2540, 2),
                Decimal::new(15, 2),
                Unit::Mm,
            )
            .with_critical(true)
            .with_method("CMM / Caliper"),
        ],
        required_digital_checks: vec![
            DigitalCheckKind::Fit,
            DigitalCheckKind::Rule,
            DigitalCheckKind::Print,
        ],
        atex_certificate_ref: Some("TUV-ATEX-2026-0091X".into()),
    }
}

#[test]
fn passing_inspection_links_cad_checks_coupon_calibration_and_unit_conversion() {
    let mut engine = QualityEngine::new("writer-qm-1");
    let store = InMemoryEventStore::new();
    let inspector = qa_inspector();

    engine.register_plan(atex_stator_plan()).unwrap();

    let out = engine
        .record_inspection(
            &store,
            &inspector,
            RecordInspectionInput {
                id: "INSP-2026-0001".into(),
                company: CompanyCode::new("DE01"),
                plant: PlantId::new("DE-01"),
                plan_id: InspectionPlanId::new("IP-STATOR-ATEX-A"),
                lot_id: Some(LotId::new("LOT-2603-01")),
                serial_no: Some(SerialNo::new("SN-ATEX-0042")),
                work_order_id: Some("WO-2026-0001".into()),
                purchase_order_id: None,
                wbs_id: Some(WbsId::new("WBS-ATEX-2026-01")),
                inspected_at: d(2026, 3, 10),
                git_commit: Some("f00dbabe1234".into()),
                digital_checks: vec![
                    DigitalCheckEvidence {
                        check_id: "FIT-001".into(),
                        kind: DigitalCheckKind::Fit,
                        name: "stator_to_bearing_sliding_fit".into(),
                        verdict: CheckVerdict::Pass,
                        git_commit: Some("f00dbabe1234".into()),
                        measured_value: Some(Decimal::new(25, 2)), // 0.25 mm in CAD
                        limit_min: Some(Decimal::new(15, 2)),
                        limit_max: Some(Decimal::new(30, 2)),
                        unit: Some(Unit::Mm),
                        linked_characteristic_id: Some("COUPON-GAP".into()),
                        artifact_ref: Some("checks/stator_fit.json".into()),
                        notes: "bomcad-fit sliding clearance 0.25 mm".into(),
                    },
                    DigitalCheckEvidence {
                        check_id: "RULE-ATEX-01".into(),
                        kind: DigitalCheckKind::Rule,
                        name: "atex_ex_d_wall_and_flamepath".into(),
                        verdict: CheckVerdict::Pass,
                        git_commit: Some("f00dbabe1234".into()),
                        measured_value: Some(Decimal::new(42, 1)),
                        limit_min: Some(Decimal::new(30, 1)),
                        limit_max: None,
                        unit: Some(Unit::Mm),
                        linked_characteristic_id: None,
                        artifact_ref: Some("checks/atex_rules.json".into()),
                        notes: "Min wall 4.2 mm >= 3.0 mm".into(),
                    },
                    DigitalCheckEvidence {
                        check_id: "PRINT-PLATE-1".into(),
                        kind: DigitalCheckKind::Print,
                        name: "stator_plate1_overhang_check".into(),
                        verdict: CheckVerdict::Pass,
                        git_commit: Some("f00dbabe1234".into()),
                        measured_value: None,
                        limit_min: None,
                        limit_max: None,
                        unit: None,
                        linked_characteristic_id: None,
                        artifact_ref: Some("plates/stator_p1.gcode.3mf".into()),
                        notes: "Toolpath verified clean".into(),
                    },
                ],
                measurements: vec![
                    // Physical printed coupon sample 1 & 2 (measured tighter than CAD by -0.04 mm!)
                    PhysicalMeasurement {
                        characteristic_id: "COUPON-GAP".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(20, 2), Unit::Mm),
                        is_coupon: true,
                        gauge_id: Some("PIN-SET-04".into()),
                        notes: Some("Coupon A".into()),
                    },
                    PhysicalMeasurement {
                        characteristic_id: "COUPON-GAP".into(),
                        sample_no: 2,
                        measured: Qty::new(Decimal::new(22, 2), Unit::Mm),
                        is_coupon: true,
                        gauge_id: Some("PIN-SET-04".into()),
                        notes: Some("Coupon B".into()),
                    },
                    // Measured in INCHES (1.000 in = 25.40 mm) against MM characteristic!
                    PhysicalMeasurement {
                        characteristic_id: "FLAMEPATH-LEN".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::ONE, Unit::In),
                        is_coupon: false,
                        gauge_id: Some("CALIPER-IMP-2".into()),
                        notes: None,
                    },
                ],
            },
        )
        .unwrap();

    assert_eq!(out.record.verdict, InspectionVerdict::Pass);
    assert!(out.record.failure_reasons.is_empty());
    assert_eq!(out.events[0].event_type, "qm.inspection_recorded");
    assert_eq!(out.events[0].aggregate_type, "qm");
    assert_eq!(out.events[0].git_commit.as_deref(), Some("f00dbabe1234"));

    // Verify coupon-vs-CAD calibration delta: mean(0.20, 0.22) = 0.21 mm vs CAD 0.25 mm => offset = -0.04 mm
    assert_eq!(out.record.coupon_vs_cad_deltas.len(), 1);
    let delta = &out.record.coupon_vs_cad_deltas[0];
    assert_eq!(delta.cad_value, Decimal::new(25, 2));
    assert_eq!(delta.physical_coupon_mean, Decimal::new(21, 2));
    assert_eq!(delta.offset, Decimal::new(-4, 2));
    assert_eq!(delta.unit, Unit::Mm);
}

#[test]
fn failing_inspection_drives_ncr_dispositions_capa_and_event_replay() {
    let mut engine = QualityEngine::new("writer-qm-2");
    let store = InMemoryEventStore::new();
    let inspector = qa_inspector();

    engine.register_plan(atex_stator_plan()).unwrap();

    // Fail BOTH physical coupon clearance (0.11 mm < 0.15 mm) AND digital Print check!
    let fail_insp = engine
        .record_inspection(
            &store,
            &inspector,
            RecordInspectionInput {
                id: "INSP-2026-0002".into(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                plan_id: InspectionPlanId::new("IP-STATOR-ATEX-A"),
                lot_id: Some(LotId::new("LOT-2603-02")),
                serial_no: None,
                work_order_id: Some("WO-2026-0002".into()),
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: d(2026, 3, 12),
                git_commit: None,
                digital_checks: vec![
                    DigitalCheckEvidence {
                        check_id: "FIT-002".into(),
                        kind: DigitalCheckKind::Fit,
                        name: "stator_fit".into(),
                        verdict: CheckVerdict::Pass,
                        git_commit: None,
                        measured_value: Some(Decimal::new(20, 2)),
                        limit_min: None,
                        limit_max: None,
                        unit: Some(Unit::Mm),
                        linked_characteristic_id: Some("COUPON-GAP".into()),
                        artifact_ref: None,
                        notes: "OK".into(),
                    },
                    DigitalCheckEvidence {
                        check_id: "PRINT-002".into(),
                        kind: DigitalCheckKind::Print,
                        name: "plate_check".into(),
                        verdict: CheckVerdict::Fail,
                        git_commit: None,
                        measured_value: None,
                        limit_min: None,
                        limit_max: None,
                        unit: None,
                        linked_characteristic_id: None,
                        artifact_ref: None,
                        notes: "Unsupported 68 deg overhang on bearing seat".into(),
                    },
                    // Intentionally missing required `Rule` digital check too!
                ],
                measurements: vec![
                    PhysicalMeasurement {
                        characteristic_id: "COUPON-GAP".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(11, 2), Unit::Mm), // < 0.15 mm FAIL!
                        is_coupon: true,
                        gauge_id: Some("PIN-SET-04".into()),
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "FLAMEPATH-LEN".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(2540, 2), Unit::Mm),
                        is_coupon: false,
                        gauge_id: None,
                        notes: None,
                    },
                ],
            },
        )
        .unwrap();

    assert_eq!(fail_insp.record.verdict, InspectionVerdict::Fail);
    assert_eq!(fail_insp.record.failure_reasons.len(), 3); // out-of-tol + Print fail + missing Rule

    // Open NCR -> quarantines 5 units @ $120 = $600 into 1340 INVENTORY_QUARANTINE
    let ncr_id = NcrId::new("NCR-2026-0001");
    let opened = engine
        .open_ncr(
            &store,
            &inspector,
            OpenNcrInput {
                id: ncr_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                inspection_record_id: Some("INSP-2026-0002".into()),
                part_id: PartId::new("STATOR-HOUSING-ATEX"),
                revision: Revision::new("A"),
                lot_id: Some(LotId::new("LOT-2603-02")),
                serial_no: None,
                affected_qty: Qty::each(5),
                unit_cost: Decimal::from(120),
                currency: Currency::USD,
                source_inventory_account: accounts::INVENTORY_WIP.into(),
                severity: NcrSeverity::Critical,
                description: "Bearing seat clearance 0.11mm below 0.15mm min + overhang defect".into(),
                defect_codes: vec!["DIM-UNDERSIZE".into(), "AM-OVERHANG".into()],
                opened_at: d(2026, 3, 12),
                wbs_id: None,
            },
        )
        .unwrap();
    assert_eq!(opened.ncr.status, NcrStatus::Open);
    assert_eq!(opened.events[0].event_type, "ncr.opened");
    let q_je = opened.journal_entry.as_ref().unwrap();
    q_je.validate_balanced().unwrap();
    assert_eq!(q_je.lines[0].account.as_str(), accounts::INVENTORY_QUARANTINE);
    assert_eq!(q_je.lines[0].debit, Decimal::from(600));
    assert_eq!(q_je.lines[1].account.as_str(), accounts::INVENTORY_WIP);
    assert_eq!(q_je.lines[1].credit, Decimal::from(600));

    // Disposition NCR as Scrap -> DR 5120 SCRAP_CYCLE_VARIANCE / CR 1340 INVENTORY_QUARANTINE
    let disp = engine
        .disposition_ncr(
            &store,
            &inspector,
            &ncr_id,
            DispositionDecision {
                disposition: Disposition::Scrap,
                decided_by: "mrb-chair".into(),
                decided_at: d(2026, 3, 13),
                rationale: "ATEX Ex-d housing cannot be reworked safely; scrap lot".into(),
                concession_approver: None,
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();
    assert_eq!(disp.ncr.status, NcrStatus::Dispositioned);
    assert_eq!(disp.events[0].event_type, "ncr.dispositioned");
    let d_je = disp.journal_entry.as_ref().unwrap();
    d_je.validate_balanced().unwrap();
    assert_eq!(d_je.lines[0].account.as_str(), accounts::SCRAP_CYCLE_VARIANCE);
    assert_eq!(d_je.lines[0].debit, Decimal::from(600));
    assert_eq!(d_je.lines[1].account.as_str(), accounts::INVENTORY_QUARANTINE);
    assert_eq!(d_je.lines[1].credit, Decimal::from(600));

    // Open CAPA linking root cause + corrective action
    let capa_id = CapaId::new("CAPA-2026-0001");
    engine
        .open_capa(
            &store,
            &inspector,
            OpenCapaInput {
                id: capa_id.clone(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                ncr_ids: vec![ncr_id.clone()],
                root_cause: "Nozzle 0.4mm wear + missing XY hole-compensation offset (-0.04mm) in slicer profile".into(),
                containment_action: Some("Quarantined LOT-2603-02 and halted Bambu Bay 1".into()),
                corrective_actions: vec![CorrectiveAction {
                    action_id: "CA-1".into(),
                    description: "Update PETG-CF slicer profile XY compensation +0.05mm and add chamfer for <45 deg overhang".into(),
                    owner: "mfg-eng-01".into(),
                    due_date: d(2026, 3, 20),
                    completed_at: None,
                    linked_eco_id: None,
                }],
                preventive_actions: vec!["Require bomcad-print CI check before releasing print plates".into()],
                opened_at: d(2026, 3, 13),
            },
        )
        .unwrap();

    // Closing CAPA before action completion MUST fail!
    assert!(engine
        .verify_and_close_capa(
            &store,
            &inspector,
            &capa_id,
            EffectivenessVerification {
                verified_by: "qa-mgr".into(),
                verified_at: d(2026, 3, 22),
                method: "3 consecutive lots passed".into(),
                effective: true,
                evidence_inspection_ids: vec!["INSP-2026-0003".into()],
                notes: "All coupons 0.21-0.23mm".into(),
            },
        )
        .is_err());

    // Complete corrective action linked to ECO-2026-04
    engine
        .complete_corrective_action(
            &store,
            &inspector,
            &capa_id,
            "CA-1",
            d(2026, 3, 16),
            Some("ECO-2026-04".into()),
        )
        .unwrap();

    // Closing CAPA with effective=false MUST fail!
    assert!(engine
        .verify_and_close_capa(
            &store,
            &inspector,
            &capa_id,
            EffectivenessVerification {
                verified_by: "qa-mgr".into(),
                verified_at: d(2026, 3, 22),
                method: "Trial print".into(),
                effective: false,
                evidence_inspection_ids: vec![],
                notes: "Still slightly tight".into(),
            },
        )
        .is_err());

    // Verify effectiveness and close CAPA -> emits `capa.closed` and transitions NCR to Closed!
    let closed = engine
        .verify_and_close_capa(
            &store,
            &inspector,
            &capa_id,
            EffectivenessVerification {
                verified_by: "qa-mgr".into(),
                verified_at: d(2026, 3, 25),
                method: "3 consecutive production lots + printed coupons within [0.19, 0.24] mm".into(),
                effective: true,
                evidence_inspection_ids: vec!["INSP-2026-0001".into()],
                notes: "Zero recurrence".into(),
            },
        )
        .unwrap();
    assert_eq!(closed.capa.status, CapaStatus::Closed);
    assert_eq!(closed.closed_ncrs, vec![ncr_id.clone()]);
    assert_eq!(engine.ncr(&ncr_id).unwrap().status, NcrStatus::Closed);
    assert_eq!(closed.events[0].event_type, "capa.closed");
    assert_eq!(closed.events[0].aggregate_type, "capa");

    // Verify canonical event types in EventStore and deterministic replay!
    let events = store.query(&EventFilter::default()).unwrap();
    let ev_types: Vec<&str> = events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(
        ev_types,
        vec![
            "qm.inspection_recorded",
            "ncr.opened",
            "ncr.dispositioned",
            "capa.opened",
            "capa.action_completed",
            "capa.closed",
        ]
    );

    let mut replayed = QualityEngine::new("replay-qm");
    replayed.replay_from_store(&store, None).unwrap();
    assert_eq!(replayed.inspection("INSP-2026-0002").unwrap(), &fail_insp.record);
    assert_eq!(replayed.ncr(&ncr_id).unwrap(), engine.ncr(&ncr_id).unwrap());
    assert_eq!(replayed.capa(&capa_id).unwrap(), engine.capa(&capa_id).unwrap());
}

#[test]
fn all_four_dispositions_and_governance_validations() {
    let mut engine = QualityEngine::new("writer-disp");
    let store = InMemoryEventStore::new();
    let inspector = qa_inspector();

    let mk_ncr = |id: &str| OpenNcrInput {
        id: NcrId::new(id),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        inspection_record_id: None,
        part_id: PartId::new("SHAFT-10"),
        revision: Revision::new("A"),
        lot_id: Some(LotId::new("LOT-1")),
        serial_no: None,
        affected_qty: Qty::each(2),
        unit_cost: Decimal::from(50),
        currency: Currency::USD,
        source_inventory_account: accounts::INVENTORY_RAW.into(),
        severity: NcrSeverity::Minor,
        description: "Surface finish mark".into(),
        defect_codes: vec!["COSMETIC".into()],
        opened_at: d(2026, 4, 1),
        wbs_id: None,
    };

    // 1. UseAsIs requires concession_approver, debits original inventory account (1300)
    engine.open_ncr(&store, &inspector, mk_ncr("NCR-UAI")).unwrap();
    assert!(engine
        .disposition_ncr(
            &store,
            &inspector,
            &NcrId::new("NCR-UAI"),
            DispositionDecision {
                disposition: Disposition::UseAsIs,
                decided_by: "eng".into(),
                decided_at: d(2026, 4, 2),
                rationale: "Cosmetic only".into(),
                concession_approver: None, // missing!
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .is_err());
    let uai = engine
        .disposition_ncr(
            &store,
            &inspector,
            &NcrId::new("NCR-UAI"),
            DispositionDecision {
                disposition: Disposition::UseAsIs,
                decided_by: "eng".into(),
                decided_at: d(2026, 4, 2),
                rationale: "Non-functional cosmetic mark approved".into(),
                concession_approver: Some("chief-eng".into()),
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();
    assert_eq!(uai.journal_entry.unwrap().lines[0].account.as_str(), accounts::INVENTORY_RAW);

    // 2. Rework requires rework_routing_id, debits 1310 WIP
    engine.open_ncr(&store, &inspector, mk_ncr("NCR-RWK")).unwrap();
    let rwk = engine
        .disposition_ncr(
            &store,
            &inspector,
            &NcrId::new("NCR-RWK"),
            DispositionDecision {
                disposition: Disposition::Rework,
                decided_by: "mrb".into(),
                decided_at: d(2026, 4, 2),
                rationale: "Re-turn OD to print".into(),
                concession_approver: None,
                rework_routing_id: Some("RTG-RWK-SHAFT".into()),
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();
    assert_eq!(rwk.journal_entry.unwrap().lines[0].account.as_str(), accounts::INVENTORY_WIP);

    // 3. ReturnToVendor requires vendor_rma_ref, debits 2110 GR/IR Clearing
    engine.open_ncr(&store, &inspector, mk_ncr("NCR-RTV")).unwrap();
    let rtv = engine
        .disposition_ncr(
            &store,
            &inspector,
            &NcrId::new("NCR-RTV"),
            DispositionDecision {
                disposition: Disposition::ReturnToVendor,
                decided_by: "buyer".into(),
                decided_at: d(2026, 4, 2),
                rationale: "Wrong alloy cert".into(),
                concession_approver: None,
                rework_routing_id: None,
                vendor_rma_ref: Some("RMA-99812".into()),
                financial_impact: None,
            },
        )
        .unwrap();
    assert_eq!(rtv.journal_entry.unwrap().lines[0].account.as_str(), accounts::GR_IR_CLEARING);

    // 4. Verify all InspectionStage variants serialize cleanly
    for stage in [
        InspectionStage::Incoming,
        InspectionStage::InProcess,
        InspectionStage::FinalFat,
        InspectionStage::Atex,
    ] {
        let s = serde_json::to_string(&stage).unwrap();
        let back: InspectionStage = serde_json::from_str(&s).unwrap();
        assert_eq!(back, stage);
    }
}

proptest::proptest! {
    #[test]
    fn prop_characteristic_tolerance_boundary_exact(
        nom_hundredths in -5000i64..=5000,
        low_span in 0i64..=500,
        high_span in 0i64..=500,
        offset in -1000i64..=1000,
    ) {
        let nom = Decimal::new(nom_hundredths, 2);
        let lo = Decimal::new(-low_span, 2);
        let hi = Decimal::new(high_span, 2);
        let ch = Characteristic::bilateral("C1", "Test", nom, lo, hi, Unit::Mm);
        ch.validate().unwrap();

        let val = nom + Decimal::new(offset, 2);
        let eval = ch.evaluate(Qty::new(val, Unit::Mm)).unwrap();
        let expected_pass = val >= (nom + lo) && val <= (nom + hi);
        proptest::prop_assert_eq!(eval.passed, expected_pass);
        proptest::prop_assert_eq!(eval.deviation, Decimal::new(offset, 2));
    }
}

#[test]
fn rt5_p1_06_complete_corrective_action_enforces_rbac_and_persists_across_replay() {
    let store = InMemoryEventStore::new();
    let inspector = qa_inspector();
    let auditor_only = Actor {
        id: "read-only-auditor".into(),
        display_name: "Read Only Auditor".into(),
        roles: vec![Role::Auditor],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let mut engine = QualityEngine::new("qm-rt5-p1-06");
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let ncr_id = NcrId::new("NCR-RT5-06");
    let capa_id = CapaId::new("CAPA-1");

    engine
        .open_ncr(
            &store,
            &inspector,
            OpenNcrInput {
                id: ncr_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                inspection_record_id: None,
                part_id: PartId::new("SHAFT-10"),
                revision: Revision::new("A"),
                lot_id: Some(LotId::new("LOT-06")),
                serial_no: None,
                affected_qty: Qty::each(1),
                unit_cost: Decimal::from(50),
                currency: Currency::USD,
                source_inventory_account: accounts::INVENTORY_RAW.into(),
                severity: NcrSeverity::Major,
                description: "Oversize bore".into(),
                defect_codes: vec!["DIM-OVERSIZE".into()],
                opened_at: d(2026, 5, 1),
                wbs_id: None,
            },
        )
        .unwrap();

    engine
        .disposition_ncr(
            &store,
            &inspector,
            &ncr_id,
            DispositionDecision {
                disposition: Disposition::Scrap,
                decided_by: "mrb".into(),
                decided_at: d(2026, 5, 2),
                rationale: "Out of tolerance".into(),
                concession_approver: None,
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();

    engine
        .open_capa(
            &store,
            &inspector,
            OpenCapaInput {
                id: capa_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                ncr_ids: vec![ncr_id],
                root_cause: "Worn boring bar".into(),
                containment_action: Some("100% bore gage check".into()),
                corrective_actions: vec![CorrectiveAction {
                    action_id: "ACT-1".into(),
                    description: "Replace boring bar and add tool life counter".into(),
                    owner: "mach-lead".into(),
                    due_date: d(2026, 5, 10),
                    completed_at: None,
                    linked_eco_id: None,
                }],
                preventive_actions: vec!["Weekly tool inspection".into()],
                opened_at: d(2026, 5, 2),
            },
        )
        .unwrap();

    // 1) Unauthorized actor (Auditor lacks PostStock) MUST be rejected and leave state untouched!
    assert!(engine
        .complete_corrective_action(
            &store,
            &auditor_only,
            &capa_id,
            "ACT-1",
            d(2026, 5, 5),
            Some("ECO-99".into()),
        )
        .is_err());
    assert!(engine
        .capa(&capa_id)
        .unwrap()
        .corrective_actions[0]
        .completed_at
        .is_none());

    // 2) Authorized actor succeeds and persists `capa.action_completed` to EventStore!
    engine
        .complete_corrective_action(
            &store,
            &inspector,
            &capa_id,
            "ACT-1",
            d(2026, 5, 5),
            Some("ECO-99".into()),
        )
        .unwrap();

    let action_events = store
        .query(&EventFilter {
            aggregate_type: Some("capa".into()),
            aggregate_id: Some("CAPA-1".into()),
            event_type: Some("capa.action_completed".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(action_events.len(), 1);

    // 3) Replay into a fresh QualityEngine preserves ACT-1 completion and allows verify_and_close_capa!
    let mut replayed = QualityEngine::new("qm-replay-rt5-06");
    replayed.replay_from_store(&store, Some(&company)).unwrap();
    let replayed_act = &replayed.capa(&capa_id).unwrap().corrective_actions[0];
    assert_eq!(replayed_act.completed_at, Some(d(2026, 5, 5)));
    assert_eq!(replayed_act.linked_eco_id.as_deref(), Some("ECO-99"));

    let closed = replayed
        .verify_and_close_capa(
            &store,
            &inspector,
            &capa_id,
            EffectivenessVerification {
                verified_by: "qa-mgr".into(),
                verified_at: d(2026, 5, 15),
                method: "3 consecutive lots within bore spec".into(),
                effective: true,
                evidence_inspection_ids: vec![],
                notes: "Closed after replay".into(),
            },
        )
        .unwrap();
    assert_eq!(closed.capa.status, CapaStatus::Closed);
}

// ============================================================================
// Wave 8 Pass 4 Permanent Regression Tests
// ============================================================================

#[test]
fn rt5_p4_p0_01_capa_blocks_cross_company_ncr_hijack_and_persists_before_mutating() {
    use bomcad_erp_core::{Authorizer, ErpError, EventEnvelope, Permission};
    use bomcad_quality::Capa;

    let store = InMemoryEventStore::new();
    let mut qm = QualityEngine::new("qm-cross-tenant");
    let comp_a = CompanyCode::new("COMP_A");
    let plant_a = PlantId::new("PLANT_A");
    let comp_b = CompanyCode::new("COMP_B");
    let plant_b = PlantId::new("PLANT_B");

    let actor_a = Actor {
        id: "qa-comp-a".into(),
        display_name: "Comp A QA".into(),
        roles: vec![Role::QualityInspector],
        allowed_companies: vec![comp_a.clone()],
        allowed_plants: vec![plant_a.clone()],
    };
    let actor_b = Actor {
        id: "qa-comp-b".into(),
        display_name: "Comp B QA".into(),
        roles: vec![Role::QualityInspector],
        allowed_companies: vec![comp_b.clone()],
        allowed_plants: vec![plant_b.clone()],
    };
    assert!(matches!(
        Authorizer::check(&actor_b, Permission::ManageQuality, &comp_a, Some(&plant_a)),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        Authorizer::check(&actor_a, Permission::PostStock, &comp_a, Some(&plant_a)),
        Err(ErpError::Unauthorized { .. })
    ));

    let ncr_a = NcrId::new("NCR-A-001");
    qm.open_ncr(
        &store,
        &actor_a,
        OpenNcrInput {
            id: ncr_a.clone(),
            company: comp_a.clone(),
            plant: plant_a.clone(),
            inspection_record_id: None,
            part_id: PartId::new("PART-A"),
            revision: Revision::new("A"),
            lot_id: Some(LotId::new("LOT-A")),
            serial_no: None,
            affected_qty: Qty::each(3),
            unit_cost: Decimal::from(40),
            currency: Currency::USD,
            source_inventory_account: accounts::INVENTORY_RAW.into(),
            severity: NcrSeverity::Major,
            description: "Comp A defect".into(),
            defect_codes: vec!["D1".into()],
            opened_at: d(2026, 6, 1),
            wbs_id: None,
        },
    )
    .unwrap();
    qm.disposition_ncr(
        &store,
        &actor_a,
        &ncr_a,
        DispositionDecision {
            disposition: Disposition::Scrap,
            decided_by: "mrb-a".into(),
            decided_at: d(2026, 6, 2),
            rationale: "Scrap".into(),
            concession_approver: None,
            rework_routing_id: None,
            vendor_rma_ref: None,
            financial_impact: None,
        },
    )
    .unwrap();

    // COMP_B actor attempting to link COMP_A's NCR in open_capa MUST fail with Unauthorized!
    let err_open = qm
        .open_capa(
            &store,
            &actor_b,
            OpenCapaInput {
                id: CapaId::new("CAPA-B-CROSS"),
                company: comp_b.clone(),
                plant: plant_b.clone(),
                ncr_ids: vec![ncr_a.clone()],
                root_cause: "Cross-tenant hijack attempt".into(),
                containment_action: None,
                corrective_actions: vec![CorrectiveAction {
                    action_id: "CA-B1".into(),
                    description: "Hijack".into(),
                    owner: "attacker".into(),
                    due_date: d(2026, 6, 10),
                    completed_at: None,
                    linked_eco_id: None,
                }],
                preventive_actions: vec![],
                opened_at: d(2026, 6, 3),
            },
        )
        .unwrap_err();
    assert!(
        matches!(err_open, ErpError::Unauthorized { .. }),
        "expected Unauthorized, got {err_open:?}"
    );
    assert_eq!(qm.ncr(&ncr_a).unwrap().status, NcrStatus::Dispositioned);
    assert_eq!(qm.ncr(&ncr_a).unwrap().capa_id, None);
    assert!(qm.capa(&CapaId::new("CAPA-B-CROSS")).is_none());

    // Defense-in-depth: even if a legacy/tampered cross-company CAPA exists in the store,
    // verify_and_close_capa MUST reject closing COMP_A's NCR and leave live + replayed state consistent.
    let legacy_capa = Capa {
        id: CapaId::new("CAPA-LEGACY-CROSS"),
        company: comp_b.clone(),
        plant: plant_b.clone(),
        ncr_ids: vec![ncr_a.clone()],
        root_cause: "Legacy cross-tenant link".into(),
        containment_action: None,
        corrective_actions: vec![CorrectiveAction {
            action_id: "CA-L1".into(),
            description: "Done".into(),
            owner: "b".into(),
            due_date: d(2026, 6, 10),
            completed_at: Some(d(2026, 6, 4)),
            linked_eco_id: None,
        }],
        preventive_actions: vec![],
        status: CapaStatus::Open,
        opened_by: actor_b.id.clone(),
        opened_at: d(2026, 6, 3),
        verification: None,
        disciplines_8d: None,
    };
    let legacy_ev = EventEnvelope::new(
        comp_b.clone(),
        Some(plant_b.clone()),
        &actor_b.id,
        "legacy-writer",
        "capa",
        "CAPA-LEGACY-CROSS",
        "capa.opened",
        serde_json::json!({ "capa": legacy_capa }),
    );
    store.append(&[legacy_ev]).unwrap();

    let mut replayed_all = QualityEngine::new("qm-replay-all");
    replayed_all.replay_from_store(&store, None).unwrap();
    let err_close = replayed_all
        .verify_and_close_capa(
            &store,
            &actor_b,
            &CapaId::new("CAPA-LEGACY-CROSS"),
            EffectivenessVerification {
                verified_by: "b".into(),
                verified_at: d(2026, 6, 5),
                method: "test".into(),
                effective: true,
                evidence_inspection_ids: vec![],
                notes: "".into(),
            },
        )
        .unwrap_err();
    assert!(
        matches!(err_close, ErpError::Unauthorized { .. }),
        "expected Unauthorized on verify_and_close_capa, got {err_close:?}"
    );
    assert_eq!(
        replayed_all.ncr(&ncr_a).unwrap().status,
        NcrStatus::Dispositioned,
        "COMP_A NCR must remain Dispositioned"
    );

    let mut replayed_a = QualityEngine::new("qm-replay-a");
    replayed_a.replay_from_store(&store, Some(&comp_a)).unwrap();
    assert_eq!(
        replayed_a.ncr(&ncr_a).unwrap().status,
        replayed_all.ncr(&ncr_a).unwrap().status
    );
}

#[test]
fn rt5_p4_p0_05_open_ncr_rejects_quarantined_value_overflow_without_panic() {
    use bomcad_erp_core::ErpError;

    let store = InMemoryEventStore::new();
    let inspector = qa_inspector();
    let res = std::panic::catch_unwind(|| {
        let mut qm = QualityEngine::new("qm-overflow");
        qm.open_ncr(
            &store,
            &inspector,
            OpenNcrInput {
                id: NcrId::new("NCR-OVR-1"),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                inspection_record_id: None,
                part_id: PartId::new("PART-OVR"),
                revision: Revision::new("A"),
                lot_id: None,
                serial_no: None,
                affected_qty: Qty::new(Decimal::MAX, Unit::Ea),
                unit_cost: Decimal::from(2),
                currency: Currency::USD,
                source_inventory_account: accounts::INVENTORY_RAW.into(),
                severity: NcrSeverity::Critical,
                description: "Hostile qty * unit_cost overflow".into(),
                defect_codes: vec!["OVR".into()],
                opened_at: d(2026, 6, 1),
                wbs_id: None,
            },
        )
    })
    .expect("open_ncr must not panic on Decimal::MAX * 2");
    assert!(
        matches!(res, Err(ErpError::Validation(_))),
        "expected Validation overflow error, got {res:?}"
    );
    assert!(store.query(&EventFilter::default()).unwrap().is_empty());
}

// ============================================================================
// Wave 8 Pass 5 Permanent Regression Tests
// ============================================================================

#[test]
fn rt5_p5_p0_04_characteristic_and_coupon_overflow_rejected_without_panic() {
    use bomcad_erp_core::ErpError;

    // 1) Characteristic::validate() rejects nominal + upper_tol and nominal + lower_tol overflow.
    let bad_upper = Characteristic::bilateral(
        "BAD-UP",
        "Upper overflow",
        Decimal::MAX,
        Decimal::ZERO,
        Decimal::ONE,
        Unit::Mm,
    );
    assert!(matches!(
        std::panic::catch_unwind(|| bad_upper.validate())
            .expect("validate must not panic on upper_tol overflow"),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        std::panic::catch_unwind(|| bad_upper.evaluate(Qty::new(Decimal::MAX, Unit::Mm)))
            .expect("evaluate must not panic on upper_tol overflow"),
        Err(ErpError::Validation(_))
    ));

    let bad_lower = Characteristic::bilateral(
        "BAD-LO",
        "Lower overflow",
        Decimal::MIN,
        Decimal::from(-1),
        Decimal::ZERO,
        Unit::Mm,
    );
    assert!(matches!(
        std::panic::catch_unwind(|| bad_lower.validate())
            .expect("validate must not panic on lower_tol overflow"),
        Err(ErpError::Validation(_))
    ));

    let mut qm = QualityEngine::new("qm-p5-ovr");
    let bad_plan = InspectionPlan {
        id: InspectionPlanId::new("IP-BAD-LIM"),
        part_id: PartId::new("PART-OVR"),
        revision: Revision::new("A"),
        stage: InspectionStage::Incoming,
        title: "Overflow plan".into(),
        characteristics: vec![bad_upper],
        required_digital_checks: vec![],
        atex_certificate_ref: None,
    };
    assert!(matches!(
        qm.register_plan(bad_plan),
        Err(ErpError::Validation(_))
    ));

    // 2) Characteristic::limits does not panic when min + max overflows Decimal::MAX.
    let extreme_lim = std::panic::catch_unwind(|| {
        Characteristic::limits(
            "LIM-MAX",
            "Near MAX",
            Decimal::MAX - Decimal::from(2),
            Decimal::MAX,
            Unit::Mm,
        )
    })
    .expect("Characteristic::limits must not panic on min + max overflow");
    extreme_lim.validate().unwrap();
    let (lo, hi) = extreme_lim.checked_limits().unwrap();
    assert_eq!(lo, Decimal::MAX - Decimal::from(2));
    assert_eq!(hi, Decimal::MAX);

    // 3) Characteristic::evaluate rejects measured - nominal deviation overflow without panic.
    let min_char = Characteristic::bilateral(
        "MIN-NOM",
        "Near MIN",
        Decimal::MIN,
        Decimal::ZERO,
        Decimal::from(10),
        Unit::Mm,
    );
    min_char.validate().unwrap();
    let dev_ovr = std::panic::catch_unwind(|| min_char.evaluate(Qty::new(Decimal::MAX, Unit::Mm)))
        .expect("evaluate must not panic on measured - nominal overflow");
    assert!(matches!(dev_ovr, Err(ErpError::Validation(_))));

    // 4) InspectionRecord::evaluate / record_inspection rejects coupon sum overflow and
    // coupon-vs-CAD offset overflow cleanly without panicking or persisting events.
    let store = InMemoryEventStore::new();
    let inspector = qa_inspector();
    let coupon_plan = InspectionPlan {
        id: InspectionPlanId::new("IP-COUPON-OVR"),
        part_id: PartId::new("PART-COUPON"),
        revision: Revision::new("A"),
        stage: InspectionStage::InProcess,
        title: "Extreme coupon plan".into(),
        characteristics: vec![Characteristic::bilateral(
            "COUPON-EXT",
            "Extreme Coupon",
            Decimal::MAX - Decimal::from(10),
            Decimal::from(-10),
            Decimal::from(10),
            Unit::Mm,
        )],
        required_digital_checks: vec![DigitalCheckKind::Fit],
        atex_certificate_ref: None,
    };
    qm.register_plan(coupon_plan).unwrap();

    // 4a) Two coupons each near Decimal::MAX -> coupon sum overflows!
    let sum_ovr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        qm.record_inspection(
            &store,
            &inspector,
            RecordInspectionInput {
                id: "INSP-COUPON-SUM-OVR".into(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                plan_id: InspectionPlanId::new("IP-COUPON-OVR"),
                lot_id: None,
                serial_no: None,
                work_order_id: None,
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: d(2026, 6, 10),
                git_commit: None,
                digital_checks: vec![DigitalCheckEvidence {
                    check_id: "FIT-OVR-1".into(),
                    kind: DigitalCheckKind::Fit,
                    name: "fit".into(),
                    verdict: CheckVerdict::Pass,
                    git_commit: None,
                    measured_value: Some(Decimal::MAX - Decimal::from(5)),
                    limit_min: None,
                    limit_max: None,
                    unit: Some(Unit::Mm),
                    linked_characteristic_id: Some("COUPON-EXT".into()),
                    artifact_ref: None,
                    notes: "".into(),
                }],
                measurements: vec![
                    PhysicalMeasurement {
                        characteristic_id: "COUPON-EXT".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::MAX - Decimal::from(5), Unit::Mm),
                        is_coupon: true,
                        gauge_id: None,
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "COUPON-EXT".into(),
                        sample_no: 2,
                        measured: Qty::new(Decimal::MAX - Decimal::from(5), Unit::Mm),
                        is_coupon: true,
                        gauge_id: None,
                        notes: None,
                    },
                ],
            },
        )
    }))
    .expect("record_inspection must not panic on coupon sum overflow");
    assert!(matches!(sum_ovr, Err(ErpError::Validation(_))));

    // 4b) Single coupon near Decimal::MAX with negative CAD value -> mean - cad_in_plan overflows!
    let offset_ovr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        qm.record_inspection(
            &store,
            &inspector,
            RecordInspectionInput {
                id: "INSP-COUPON-OFF-OVR".into(),
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                plan_id: InspectionPlanId::new("IP-COUPON-OVR"),
                lot_id: None,
                serial_no: None,
                work_order_id: None,
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: d(2026, 6, 10),
                git_commit: None,
                digital_checks: vec![DigitalCheckEvidence {
                    check_id: "FIT-OVR-2".into(),
                    kind: DigitalCheckKind::Fit,
                    name: "fit".into(),
                    verdict: CheckVerdict::Pass,
                    git_commit: None,
                    measured_value: Some(Decimal::from(-100)),
                    limit_min: None,
                    limit_max: None,
                    unit: Some(Unit::Mm),
                    linked_characteristic_id: Some("COUPON-EXT".into()),
                    artifact_ref: None,
                    notes: "".into(),
                }],
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "COUPON-EXT".into(),
                    sample_no: 1,
                    measured: Qty::new(Decimal::MAX - Decimal::from(5), Unit::Mm),
                    is_coupon: true,
                    gauge_id: None,
                    notes: None,
                }],
            },
        )
    }))
    .expect("record_inspection must not panic on coupon-vs-CAD offset overflow");
    assert!(matches!(offset_ovr, Err(ErpError::Validation(_))));
    assert!(store.query(&EventFilter::default()).unwrap().is_empty());
}

#[test]
fn rt5_p10_p1_02_replay_guards_duplicates_lifecycle_malformed_aggregate_id_and_journal_seq() {
    use bomcad_erp_core::EventEnvelope;

    let store = InMemoryEventStore::new();
    let inspector = qa_inspector();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let mut engine = QualityEngine::new("qm-rt5-p10-p1-02");

    let plan = InspectionPlan {
        id: InspectionPlanId::new("IP-REPLAY-GUARD"),
        part_id: PartId::new("PART-RG"),
        revision: Revision::new("A"),
        stage: InspectionStage::Incoming,
        title: "Replay Guard Plan".into(),
        characteristics: vec![Characteristic::symmetric(
            "DIM-1",
            "Width",
            Decimal::from(10),
            Decimal::new(5, 1),
            Unit::Mm,
        )],
        required_digital_checks: vec![],
        atex_certificate_ref: None,
    };
    engine.register_plan(plan).unwrap();

    // 1. Record a FAIL inspection INSP-1.
    let insp = engine
        .record_inspection(
            &store,
            &inspector,
            RecordInspectionInput {
                id: "INSP-1".into(),
                company: company.clone(),
                plant: plant.clone(),
                plan_id: InspectionPlanId::new("IP-REPLAY-GUARD"),
                lot_id: None,
                serial_no: None,
                work_order_id: None,
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: d(2026, 6, 1),
                git_commit: None,
                digital_checks: vec![],
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "DIM-1".into(),
                    sample_no: 1,
                    measured: Qty::new(Decimal::from(15), Unit::Mm),
                    is_coupon: false,
                    gauge_id: None,
                    notes: None,
                }],
            },
        )
        .unwrap();
    assert_eq!(insp.record.verdict, InspectionVerdict::Fail);

    // 2. Open, disposition, and close NCR-1 via CAPA-1 (generates JE seq 1 & 2).
    let ncr1 = NcrId::new("NCR-1");
    let open1 = engine
        .open_ncr(
            &store,
            &inspector,
            OpenNcrInput {
                id: ncr1.clone(),
                company: company.clone(),
                plant: plant.clone(),
                inspection_record_id: Some("INSP-1".into()),
                part_id: PartId::new("PART-RG"),
                revision: Revision::new("A"),
                lot_id: None,
                serial_no: None,
                affected_qty: Qty::each(2),
                unit_cost: Decimal::from(50),
                currency: Currency::USD,
                source_inventory_account: accounts::INVENTORY_RAW.into(),
                severity: NcrSeverity::Major,
                description: "Out of spec".into(),
                defect_codes: vec!["DIM".into()],
                opened_at: d(2026, 6, 1),
                wbs_id: None,
            },
        )
        .unwrap();
    assert_eq!(open1.journal_entry.unwrap().id, "JE-QRN-NCR-1-0001");

    let disp1 = engine
        .disposition_ncr(
            &store,
            &inspector,
            &ncr1,
            DispositionDecision {
                disposition: Disposition::Scrap,
                decided_by: "mrb".into(),
                decided_at: d(2026, 6, 2),
                rationale: "Scrap".into(),
                concession_approver: None,
                rework_routing_id: None,
                vendor_rma_ref: None,
                financial_impact: None,
            },
        )
        .unwrap();
    assert_eq!(disp1.journal_entry.unwrap().id, "JE-DSP-NCR-1-0002");

    // Also open NCR-2 (leaves it Open / undispositioned; JE seq 3).
    let ncr2 = NcrId::new("NCR-2");
    let open2 = engine
        .open_ncr(
            &store,
            &inspector,
            OpenNcrInput {
                id: ncr2.clone(),
                company: company.clone(),
                plant: plant.clone(),
                inspection_record_id: None,
                part_id: PartId::new("PART-RG"),
                revision: Revision::new("A"),
                lot_id: None,
                serial_no: None,
                affected_qty: Qty::each(1),
                unit_cost: Decimal::from(50),
                currency: Currency::USD,
                source_inventory_account: accounts::INVENTORY_RAW.into(),
                severity: NcrSeverity::Minor,
                description: "Undispositioned NCR".into(),
                defect_codes: vec!["VIS".into()],
                opened_at: d(2026, 6, 2),
                wbs_id: None,
            },
        )
        .unwrap();
    assert_eq!(open2.journal_entry.unwrap().id, "JE-QRN-NCR-2-0003");

    let capa1 = CapaId::new("CAPA-1");
    let capa1_open = engine
        .open_capa(
            &store,
            &inspector,
            OpenCapaInput {
                id: capa1.clone(),
                company: company.clone(),
                plant: plant.clone(),
                ncr_ids: vec![ncr1.clone(), ncr2.clone()],
                root_cause: "Tool wear".into(),
                containment_action: None,
                corrective_actions: vec![CorrectiveAction {
                    action_id: "ACT-1".into(),
                    description: "Replace tool".into(),
                    owner: "lead".into(),
                    due_date: d(2026, 6, 10),
                    completed_at: None,
                    linked_eco_id: None,
                }],
                preventive_actions: vec![],
                opened_at: d(2026, 6, 2),
            },
        )
        .unwrap();
    engine
        .complete_corrective_action(&store, &inspector, &capa1, "ACT-1", d(2026, 6, 3), None)
        .unwrap();
    let capa1_closed = engine
        .verify_and_close_capa(
            &store,
            &inspector,
            &capa1,
            EffectivenessVerification {
                verified_by: "qa-mgr".into(),
                verified_at: d(2026, 6, 4),
                method: "Audit".into(),
                effective: true,
                evidence_inspection_ids: vec![],
                notes: "Verified".into(),
            },
        )
        .unwrap();
    assert_eq!(capa1_closed.closed_ncrs, vec![ncr1.clone()]);

    // 3. Inject hostile/corrupt events:
    // (a) duplicate qm.inspection_recorded attempting to flip INSP-1 from Fail -> Pass
    let mut forged_pass = insp.record.clone();
    forged_pass.verdict = InspectionVerdict::Pass;
    // (b) duplicate ncr.opened & capa.opened attempting to reset Closed NCR-1 / CAPA-1 -> Open
    // (c) rogue ncr.dispositioned attempting to regress Closed NCR-1 -> Dispositioned
    // (d) rogue capa.closed attempting to close undispositioned Open NCR-2 (on already-closed CAPA-1
    //     and on a fresh CAPA-2)
    let capa2 = CapaId::new("CAPA-2");
    let open_capa2 = engine
        .open_capa(
            &store,
            &inspector,
            OpenCapaInput {
                id: capa2.clone(),
                company: company.clone(),
                plant: plant.clone(),
                ncr_ids: vec![ncr2.clone()],
                root_cause: "Check".into(),
                containment_action: None,
                corrective_actions: vec![CorrectiveAction {
                    action_id: "ACT-2".into(),
                    description: "Fix".into(),
                    owner: "lead".into(),
                    due_date: d(2026, 6, 10),
                    completed_at: Some(d(2026, 6, 3)),
                    linked_eco_id: None,
                }],
                preventive_actions: vec![],
                opened_at: d(2026, 6, 3),
            },
        )
        .unwrap();
    let mut forged_capa2_closed = open_capa2.capa.clone();
    forged_capa2_closed.status = CapaStatus::Closed;

    // (e) mismatched aggregate_id disposition targeting NCR-2 under wrong aggregate_id
    // (f) malformed payload `{}` on ncr.opened
    store
        .append(&[
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                "rogue",
                "rogue",
                "qm",
                "INSP-1",
                "qm.inspection_recorded",
                serde_json::json!({ "record": forged_pass }),
            ),
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                "rogue",
                "rogue",
                "ncr",
                "NCR-1",
                "ncr.opened",
                serde_json::json!({ "ncr": open1.ncr, "journal_entry_id": null }),
            ),
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                "rogue",
                "rogue",
                "capa",
                "CAPA-1",
                "capa.opened",
                serde_json::json!({ "capa": capa1_open.capa }),
            ),
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                "rogue",
                "rogue",
                "ncr",
                "NCR-1",
                "ncr.dispositioned",
                serde_json::json!({
                    "ncr_id": "NCR-1",
                    "decision": {
                        "disposition": "use_as_is",
                        "decided_by": "rogue",
                        "decided_at": "2026-06-05",
                        "rationale": "regress",
                        "concession_approver": "rogue"
                    },
                    "journal_entry_id": null
                }),
            ),
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                "rogue",
                "rogue",
                "capa",
                "CAPA-2",
                "capa.closed",
                serde_json::json!({
                    "capa": forged_capa2_closed,
                    "closed_ncrs": ["NCR-2"]
                }),
            ),
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                "rogue",
                "rogue",
                "ncr",
                "WRONG-AGG-ID",
                "ncr.dispositioned",
                serde_json::json!({
                    "ncr_id": "NCR-2",
                    "decision": {
                        "disposition": "scrap",
                        "decided_by": "rogue",
                        "decided_at": "2026-06-05",
                        "rationale": "wrong agg"
                    },
                    "journal_entry_id": null
                }),
            ),
            EventEnvelope::new(
                company.clone(),
                Some(plant.clone()),
                "rogue",
                "rogue",
                "ncr",
                "NCR-CORRUPT",
                "ncr.opened",
                serde_json::json!({}),
            ),
        ])
        .unwrap();

    // 4. Replay MUST succeed without aborting on malformed payload and preserve all invariants.
    let mut replayed = QualityEngine::new("qm-replay-guard");
    replayed.replay_from_store(&store, Some(&company)).unwrap();
    assert_eq!(replayed.inspection("INSP-1").unwrap().verdict, InspectionVerdict::Fail);
    assert_eq!(replayed.ncr(&ncr1).unwrap().status, NcrStatus::Closed);
    assert_eq!(replayed.capa(&capa1).unwrap().status, CapaStatus::Closed);
    assert_eq!(
        replayed.ncr(&ncr2).unwrap().status,
        NcrStatus::Open,
        "undispositioned Open NCR-2 must not be closed by forged capa.closed or wrong-aggregate disposition"
    );

    // 5. journal_seq MUST be restored past 0003 so the next NCR gets 0004 without collision.
    let open3 = replayed
        .open_ncr(
            &store,
            &inspector,
            OpenNcrInput {
                id: NcrId::new("NCR-3"),
                company,
                plant,
                inspection_record_id: None,
                part_id: PartId::new("PART-RG"),
                revision: Revision::new("A"),
                lot_id: None,
                serial_no: None,
                affected_qty: Qty::each(1),
                unit_cost: Decimal::from(25),
                currency: Currency::USD,
                source_inventory_account: accounts::INVENTORY_RAW.into(),
                severity: NcrSeverity::Minor,
                description: "Post-replay NCR".into(),
                defect_codes: vec!["DIM".into()],
                opened_at: d(2026, 6, 6),
                wbs_id: None,
            },
        )
        .unwrap();
    assert_eq!(open3.journal_entry.unwrap().id, "JE-QRN-NCR-3-0004");
}

#[test]
fn cnc_gdt_characteristics_gauge_calibration_expiry_as9102_fai_and_honest_coc_gate() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("owen");
    let inspector = qa_inspector();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let mut engine = QualityEngine::new("writer-cnc-qm");

    // 1. Backwards compatibility: legacy Characteristic JSON without `kind` / `datum_refs` deserializes cleanly!
    let legacy_json = r#"{
        "id": "CH-LEGACY",
        "name": "Legacy Width",
        "nominal": "25.00",
        "lower_tol": "-0.05",
        "upper_tol": "0.05",
        "unit": "mm",
        "critical": true
    }"#;
    let legacy_ch: Characteristic = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(legacy_ch.kind, CharacteristicKind::LinearDimension);
    assert!(legacy_ch.datum_refs.is_empty());

    // 2. Build full CNC GD&T + Attribute Pass/Fail InspectionPlan covering all 9 CharacteristicKinds!
    let plan = InspectionPlan {
        id: InspectionPlanId::new("IP-CNC-MANIFOLD-FAI"),
        part_id: PartId::new("MANIFOLD-6061"),
        revision: Revision::new("B"),
        stage: InspectionStage::FinalFat,
        title: "CNC Aerospace Manifold AS9102 First Article".into(),
        characteristics: vec![
            Characteristic::bilateral(
                "B1-LEN",
                "Overall Length",
                Decimal::new(50000, 3),
                Decimal::new(-50, 3),
                Decimal::new(50, 3),
                Unit::Mm,
            )
            .with_drawing_zone("B3"),
            Characteristic::diameter(
                "B2-BORE",
                "Main Bearing Bore",
                Decimal::new(25000, 3),
                Decimal::ZERO,
                Decimal::new(20, 3),
                Unit::Mm,
            )
            .with_critical(true)
            .with_drawing_zone("C4"),
            Characteristic::gdt(
                "B3-TP",
                "Bolt Pattern True Position",
                CharacteristicKind::TruePositionGdt,
                Decimal::new(50, 3),
                Unit::Mm,
                vec!["A".into(), "B".into(), "C".into()],
            )
            .with_drawing_zone("C5"),
            Characteristic::gdt(
                "B4-FLAT",
                "Datum A Mounting Face Flatness",
                CharacteristicKind::FlatnessGdt,
                Decimal::new(25, 3),
                Unit::Mm,
                vec![],
            ),
            Characteristic::gdt(
                "B5-PERP",
                "Bore Axis Perpendicularity to A",
                CharacteristicKind::PerpendicularityGdt,
                Decimal::new(20, 3),
                Unit::Mm,
                vec!["A".into()],
            ),
            Characteristic::gdt(
                "B6-RUNOUT",
                "Pilot Boss Circular Runout",
                CharacteristicKind::RunoutGdt,
                Decimal::new(15, 3),
                Unit::Mm,
                vec!["A".into()],
            ),
            Characteristic::surface_finish_ra(
                "B7-RA",
                "Sealing Land Surface Finish",
                Decimal::new(16, 1), // 1.6 um (recorded in Mm/unit)
                Unit::Mm,
            ),
            Characteristic::thread_plug_go_nogo("B8-M6", "M6x1.0 6H Port Threads", "M6x1.0-6H GO/NO-GO")
                .with_drawing_zone("D2"),
            Characteristic::visual_finish("B9-ANOD", "Type III Hard Anodize Coverage", "MIL-A-8625 Class 2 Black")
                .with_drawing_zone("NOTES"),
        ],
        required_digital_checks: vec![],
        atex_certificate_ref: None,
    };
    engine.register_plan(plan).unwrap();

    // 3. Register calibrated gauges (one valid, one EXPIRED before inspection date!)
    engine
        .register_gauge(
            &store,
            &admin,
            company.clone(),
            plant.clone(),
            GaugeRecord {
                gauge_id: "CMM-ZEISS-01".into(),
                name: "Zeiss Contura CMM".into(),
                serial_no: "SN-CMM-9901".into(),
                calibration_due_date: d(2026, 12, 31),
                cert_ref: "NIST-CAL-2026-441".into(),
            },
        )
        .unwrap();
    engine
        .register_gauge(
            &store,
            &admin,
            company.clone(),
            plant.clone(),
            GaugeRecord {
                gauge_id: "PLUG-M6-6H-02".into(),
                name: "M6x1.0 6H Thread Plug Gauge".into(),
                serial_no: "SN-TPG-204".into(),
                calibration_due_date: d(2026, 10, 15),
                cert_ref: "NIST-TPG-2026-08".into(),
            },
        )
        .unwrap();
    engine
        .register_gauge(
            &store,
            &admin,
            company.clone(),
            plant.clone(),
            GaugeRecord {
                gauge_id: "MIC-EXPIRED-99".into(),
                name: "Mitutoyo 0-25mm Micrometer (OVERDUE)".into(),
                serial_no: "SN-MIC-0099".into(),
                calibration_due_date: d(2026, 6, 30), // Expired before 2026-07-08!
                cert_ref: "NIST-MIC-2025-11".into(),
            },
        )
        .unwrap();

    // 4. HONEST CoC GATE: Zero inspections -> MUST FAIL CLOSED with `COC_EVIDENCE_MISSING`!
    let err_zero = engine.validate_coc_readiness("WO-CNC-100").unwrap_err();
    assert!(
        err_zero.to_string().contains("COC_EVIDENCE_MISSING"),
        "expected COC_EVIDENCE_MISSING, got: {err_zero}"
    );

    // Fabricated empty-measurement "PASS" record (like legacy stub CoC) -> MUST ALSO FAIL CLOSED!
    let fabricated_stub = InspectionRecord {
        id: "INSP-FAKE-10MM".into(),
        company: company.clone(),
        plant: plant.clone(),
        plan_id: InspectionPlanId::new("IP-CNC-MANIFOLD-FAI"),
        part_id: PartId::new("MANIFOLD-6061"),
        revision: Revision::new("B"),
        stage: InspectionStage::FinalFat,
        lot_id: None,
        serial_no: None,
        work_order_id: Some("WO-CNC-100".into()),
        purchase_order_id: None,
        wbs_id: None,
        inspector_id: "auto-stub".into(),
        inspected_at: d(2026, 7, 8),
        git_commit: None,
        digital_checks: vec![],
        measurements: vec![],
        evaluated_results: vec![],
        coupon_vs_cad_deltas: vec![],
        failure_reasons: vec![],
        verdict: InspectionVerdict::Pass,
    };
    let err_fake = validate_coc_readiness(&[fabricated_stub], "WO-CNC-100").unwrap_err();
    assert!(
        err_fake.to_string().contains("COC_EVIDENCE_MISSING"),
        "fabricated zero-measurement PASS CoC must fail closed: {err_fake}"
    );

    // 5. Recording an inspection with an EXPIRED gauge (2026-07-08 > 2026-06-30) MUST FAIL CLOSED
    //    with `GAUGE_CALIBRATION_EXPIRED`!
    let err_expired = engine
        .record_inspection_with_attributes(
            &store,
            &inspector,
            RecordInspectionInput {
                id: "INSP-EXPIRED-TRY".into(),
                company: company.clone(),
                plant: plant.clone(),
                plan_id: InspectionPlanId::new("IP-CNC-MANIFOLD-FAI"),
                lot_id: Some(LotId::new("HEAT-6061-88A")),
                serial_no: Some(SerialNo::new("SN-MAN-001")),
                work_order_id: Some("WO-CNC-100".into()),
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: d(2026, 7, 8),
                git_commit: None,
                digital_checks: vec![],
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "B1-LEN".into(),
                    sample_no: 1,
                    measured: Qty::new(Decimal::new(50010, 3), Unit::Mm),
                    is_coupon: false,
                    gauge_id: Some("MIC-EXPIRED-99".into()),
                    notes: None,
                }],
            },
            vec![],
        )
        .unwrap_err();
    assert!(
        err_expired.to_string().contains("GAUGE_CALIBRATION_EXPIRED"),
        "expired gauge must return GAUGE_CALIBRATION_EXPIRED, got: {err_expired}"
    );

    // 6. Record REAL calibrated inspection covering all 7 numerical/GD&T + 2 attribute Pass/Fail checks!
    let real_insp = engine
        .record_inspection_with_attributes(
            &store,
            &inspector,
            RecordInspectionInput {
                id: "INSP-FAI-001".into(),
                company: company.clone(),
                plant: plant.clone(),
                plan_id: InspectionPlanId::new("IP-CNC-MANIFOLD-FAI"),
                lot_id: Some(LotId::new("HEAT-6061-88A")),
                serial_no: Some(SerialNo::new("SN-MAN-001")),
                work_order_id: Some("WO-CNC-100".into()),
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: d(2026, 7, 8),
                git_commit: Some("deadbeef1234".into()),
                digital_checks: vec![],
                measurements: vec![
                    PhysicalMeasurement {
                        characteristic_id: "B1-LEN".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(50012, 3), Unit::Mm),
                        is_coupon: false,
                        gauge_id: Some("CMM-ZEISS-01".into()),
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "B2-BORE".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(25008, 3), Unit::Mm),
                        is_coupon: false,
                        gauge_id: Some("CMM-ZEISS-01".into()),
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "B3-TP".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(21, 3), Unit::Mm),
                        is_coupon: false,
                        gauge_id: Some("CMM-ZEISS-01".into()),
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "B4-FLAT".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(9, 3), Unit::Mm),
                        is_coupon: false,
                        gauge_id: Some("CMM-ZEISS-01".into()),
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "B5-PERP".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(11, 3), Unit::Mm),
                        is_coupon: false,
                        gauge_id: Some("CMM-ZEISS-01".into()),
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "B6-RUNOUT".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(7, 3), Unit::Mm),
                        is_coupon: false,
                        gauge_id: Some("CMM-ZEISS-01".into()),
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "B7-RA".into(),
                        sample_no: 1,
                        measured: Qty::new(Decimal::new(8, 1), Unit::Mm),
                        is_coupon: false,
                        gauge_id: Some("CMM-ZEISS-01".into()),
                        notes: None,
                    },
                ],
            },
            vec![
                AttributeMeasurement {
                    characteristic_id: "B8-M6".into(),
                    sample_no: 1,
                    verdict: PassFailVerdict {
                        passed: true,
                        gauge_used: "PLUG-M6-6H-02".into(),
                        note: "GO engages full depth; NO-GO stops at 1.5 turns".into(),
                    },
                    gauge_id: Some("PLUG-M6-6H-02".into()),
                },
                AttributeMeasurement {
                    characteristic_id: "B9-ANOD".into(),
                    sample_no: 1,
                    verdict: PassFailVerdict {
                        passed: true,
                        gauge_used: "VISUAL-10X".into(),
                        note: "Uniform black Type III hardcoat, zero rack marks on datum A".into(),
                    },
                    gauge_id: None,
                },
            ],
        )
        .unwrap();
    assert_eq!(real_insp.record.verdict, InspectionVerdict::Pass);
    assert_eq!(real_insp.record.evaluated_results.len(), 9);

    // 7. CoC gate NOW PASSES with real evidence!
    let coc_report = engine.validate_coc_readiness("WO-CNC-100").unwrap();
    assert_eq!(coc_report.inspection_count, 1);
    assert_eq!(coc_report.physical_measurement_count, 7);
    assert_eq!(coc_report.attribute_result_count, 2);
    assert_eq!(coc_report.total_evaluated_results, 9);

    // 8. Build complete AS9102 FAI Package (Forms 1, 2, 3) strictly from real inspections, MTR & anodize certs!
    let fai = engine
        .build_as9102_fai(BuildAs9102FaiInput {
            fai_report_number: "FAI-2026-0100".into(),
            work_order_id: "WO-CNC-100".into(),
            part_name: "Hydraulic Manifold 6061-T6".into(),
            organization_name: "Owen Precision CNC LLC".into(),
            fai_date: d(2026, 7, 9),
            prepared_by: "qa-lead-01".into(),
            full_fai: true,
            sub_assembly_part_numbers: vec![],
            material_certs: vec![As9102MaterialCert {
                material_spec: "AMS-QQ-A-250/11".into(),
                part_or_alloy: "6061-T651 Bar 2x2".into(),
                heat_lot_number: LotId::new("HEAT-6061-88A"),
                supplier_name: "Alro Steel".into(),
                mtr_cert_ref: "MTR-ALRO-88412".into(),
                received_date: Some(d(2026, 6, 20)),
            }],
            outside_process_certs: vec![As9102OutsideProcessCert {
                process_name: "Hardcoat Anodize".into(),
                process_spec: "MIL-A-8625 Type III Class 2 Black".into(),
                vendor_name: "Midwest Metal Finishing".into(),
                cert_ref: "CERT-ANOD-991".into(),
                lot_or_batch_ref: Some("BATCH-772".into()),
                completed_date: Some(d(2026, 7, 8)),
            }],
            functional_test_refs: vec![],
            require_mtr_certs: true,
        })
        .unwrap();

    assert_eq!(fai.form1.fai_report_number, "FAI-2026-0100");
    assert_eq!(fai.form1.overall_verdict, InspectionVerdict::Pass);
    assert_eq!(fai.form1.serial_number, Some(SerialNo::new("SN-MAN-001")));
    assert_eq!(fai.form2.material_certs.len(), 1);
    assert_eq!(fai.form2.outside_process_certs.len(), 1);
    assert_eq!(fai.form3.total_characteristics, 9);
    assert_eq!(fai.form3.passed_characteristics, 9);
    assert_eq!(fai.form3.failed_characteristics, 0);
    // Verify NIST gauge serial & cert propagated onto Form 3 rows!
    let bore_row = fai
        .form3
        .rows
        .iter()
        .find(|r| r.characteristic_id == "B2-BORE")
        .unwrap();
    assert_eq!(bore_row.kind, CharacteristicKind::Diameter);
    assert_eq!(bore_row.gauge_serial_no.as_deref(), Some("SN-CMM-9901"));
    assert_eq!(bore_row.gauge_cert_ref.as_deref(), Some("NIST-CAL-2026-441"));
    let thread_row = fai
        .form3
        .rows
        .iter()
        .find(|r| r.characteristic_id == "B8-M6")
        .unwrap();
    assert_eq!(thread_row.kind, CharacteristicKind::ThreadPlugGoNoGo);
    assert!(thread_row.measured_result.starts_with("PASS (PLUG-M6-6H-02)"));
    assert_eq!(thread_row.gauge_serial_no.as_deref(), Some("SN-TPG-204"));

    // 9. Replay preserves GaugeRegistry and expired gauge rejection after reload!
    let mut replayed = QualityEngine::new("replay-qm");
    replayed
        .replay_from_store(&store, Some(&company))
        .unwrap();
    assert_eq!(replayed.gauge_registry().len(), 3);
    let err_after_reload = replayed
        .gauge_registry()
        .validate_gauge("MIC-EXPIRED-99", d(2026, 7, 8))
        .unwrap_err();
    assert!(err_after_reload.to_string().contains("GAUGE_CALIBRATION_EXPIRED"));
}
