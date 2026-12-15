use std::collections::BTreeMap;

use bomcad_ecm::sap_plm::{
    AenrChangeMaster, AeoiObjectLink, ClassificationAttribute, ClassificationProfile,
    DmsDocumentLink, ECM_STALE_ORDER_REV_CODE, PLM_CROSS_PLANT_REVLV_DRIFT_CODE,
    PlantOrderAction, PlantRevisionSnapshot, PlmFindingSeverity, SapOpenWorkOrder,
    SapOrderReservation, T141StatusRule, analyze_aenr_cutover_blast_radius,
    build_supplier_document_packet, detect_cross_plant_revlv_drift,
    filter_supplier_releasable_docs, search_classification_profiles,
    validate_plant_material_status, validate_plant_material_status_for_action,
};
use bomcad_ecm::{GeometryDelta, ManufacturingProcessKind};
use bomcad_erp_core::{Currency, PartId, PlantId};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn d(s: &str) -> Decimal {
    s.parse().expect("valid decimal")
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn sample_geom_delta(added_mm3: f64, removed_mm3: f64) -> GeometryDelta {
    GeometryDelta {
        shape_changed: true,
        same_count: 0,
        remeshed_count: 0,
        moved_count: 0,
        changed_count: 1,
        added_count: 0,
        removed_count: 0,
        changed_solids: vec!["BK-HSG-400".into()],
        moved_solids: Vec::new(),
        added_solids: Vec::new(),
        removed_solids: Vec::new(),
        remeshed_solids: Vec::new(),
        added_mm3: Some(added_mm3),
        removed_mm3: Some(removed_mm3),
        precision_mm3: 0.1,
        surface_moved_mm: 4.5,
        moved_mm: 4.5,
        mesh_mm: 0.5,
        size_before: Some([220.0, 180.0, 160.0]),
        size_after: Some([224.5, 180.0, 160.0]),
        summary_text: "BK-HSG-400 +4.5mm ATEX flameproof boss".into(),
        solids: Vec::new(),
        computed_solids: 1,
        compare_ms: 12.0,
    }
}

#[test]
fn h6_18_aenr_cutover_blast_radius_additive_wip_split_and_stale_order_rev() {
    let aenr = AenrChangeMaster {
        aennr: "5000000412".into(),
        datuv: date(2026, 7, 1),
        aenst: "01".into(),
        rlkey: true,
        description: "Mandatory ATEX safety upgrade: +4.5mm flameproof mounting boss".into(),
        primary_part_id: PartId::from("BK-HSG-400"),
        plant: PlantId::from("2010"),
        from_rev: "02".into(),
        to_rev: "03".into(),
        process_kind: ManufacturingProcessKind::SubtractiveCnc,
        currency: Currency::EUR,
        wip_unit_cost: d("950.00"),
        replacement_blank_unit_cost: d("410.00"),
    };

    let aeoi = vec![
        AeoiObjectLink {
            aennr: "5000000412".into(),
            object_type: "41".into(),
            object_id: "BK-HSG-400".into(),
            old_component: None,
            new_component: None,
            from_rev: Some("02".into()),
            to_rev: Some("03".into()),
        },
        AeoiObjectLink {
            aennr: "5000000412".into(),
            object_type: "02".into(),
            object_id: "BOM-BK-HSG-400".into(),
            old_component: Some(PartId::from("BK-BEARING-OLD")),
            new_component: Some(PartId::from("BK-BEARING-CERAMIC")),
            from_rev: None,
            to_rev: None,
        },
        AeoiObjectLink {
            aennr: "5000000412".into(),
            object_type: "25".into(),
            object_id: "DRW-BK-HSG-400/03".into(),
            old_component: None,
            new_component: None,
            from_rev: Some("02".into()),
            to_rev: Some("03".into()),
        },
    ];

    // +18,450 mm³ additive geometry on CNC-machined housing -> rework impossible!
    let geom = sample_geom_delta(18_450.0, 0.0);

    let open_wos = vec![
        // Partially machined order started pre-DATUV: 3 past Op 0020 (scrap) + 7 raw (cutover)
        SapOpenWorkOrder {
            aufnr: "0001004421".into(),
            part_id: PartId::from("BK-HSG-400"),
            plant: PlantId::from("2010"),
            revlv: "02".into(),
            planned_qty: d("10"),
            gstrp: date(2026, 6, 8),
            gltrp: date(2026, 6, 24),
            qty_past_affected_op: d("3"),
            affected_op_seq: Some(20),
            wip_unit_cost_override: None,
        },
        // Post-DATUV order still holding Rev 02 and old BK-BEARING-OLD RESB reservations!
        SapOpenWorkOrder {
            aufnr: "0001004498".into(),
            part_id: PartId::from("BK-HSG-400"),
            plant: PlantId::from("2010"),
            revlv: "02".into(),
            planned_qty: d("15"),
            gstrp: date(2026, 7, 6),
            gltrp: date(2026, 7, 18),
            qty_past_affected_op: Decimal::ZERO,
            affected_op_seq: Some(20),
            wip_unit_cost_override: None,
        },
    ];

    let resb = vec![SapOrderReservation {
        rsnum: "0000901122".into(),
        rspos: "0001".into(),
        aufnr: "0001004498".into(),
        component_part_id: PartId::from("BK-BEARING-OLD"),
        plant: PlantId::from("2010"),
        required_qty: d("15"),
        withdrawn_qty: Decimal::ZERO,
        required_date: date(2026, 7, 6),
        component_rev: Some("02".into()),
    }];

    let report = analyze_aenr_cutover_blast_radius(&aenr, &aeoi, &geom, &open_wos, &resb)
        .expect("blast radius analysis");

    assert!(report.is_additive_geometry);
    assert!(report.rework_physically_impossible);
    assert_eq!(report.added_mm3, Some(18_450.0));
    assert_eq!(report.work_order_impacts.len(), 2);

    // AFKO 0001004421: 3 Scrap WIP (€2,850) + 7 Zero-Cost Cutover + 3 Replacement Castings
    let wo1 = &report.work_order_impacts[0];
    assert_eq!(wo1.aufnr, "0001004421");
    assert_eq!(wo1.scrap_wip_qty, d("3"));
    assert_eq!(wo1.scrap_wip_cost.amount, d("2850.00"));
    assert_eq!(wo1.zero_cost_cutover_qty, d("7"));
    assert_eq!(wo1.replacement_casting_qty, d("3"));
    assert_eq!(wo1.rework_in_place_qty, Decimal::ZERO);
    assert!(!wo1.stale_order_rev_flag);
    assert!(wo1.error_codes.is_empty());

    // AFKO 0001004498: post-DATUV order flagged ECM-STALE-ORDER-REV with stale RESB reservation
    let wo2 = &report.work_order_impacts[1];
    assert_eq!(wo2.aufnr, "0001004498");
    assert!(wo2.stale_order_rev_flag);
    assert_eq!(wo2.error_codes, vec![ECM_STALE_ORDER_REV_CODE.to_string()]);
    assert_eq!(wo2.stale_reservations.len(), 1);
    assert_eq!(wo2.stale_reservations[0].component_part_id.as_str(), "BK-BEARING-OLD");
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].code, ECM_STALE_ORDER_REV_CODE);
    assert_eq!(report.findings[0].severity, PlmFindingSeverity::Error);

    assert_eq!(report.total_scrap_wip_qty, d("3"));
    assert_eq!(report.total_scrap_wip_cost.amount, d("2850.00"));
    assert_eq!(report.total_replacement_casting_qty, d("3"));

    // Contrast: purely subtractive geometry allows rework-in-place (0 scrap WIP)
    let subtractive = sample_geom_delta(0.0, 4_200.0);
    let sub_report =
        analyze_aenr_cutover_blast_radius(&aenr, &aeoi, &subtractive, &open_wos[..1], &[])
            .expect("subtractive analysis");
    assert!(!sub_report.rework_physically_impossible);
    assert_eq!(sub_report.work_order_impacts[0].scrap_wip_qty, Decimal::ZERO);
    assert_eq!(sub_report.work_order_impacts[0].rework_in_place_qty, d("3"));
}

#[test]
fn h6_19_dms_document_links_block_ia_drafts_and_classification_search() {
    let docs = vec![
        DmsDocumentLink {
            dokar: "STP".into(),
            doknr: "CAD-BK-HSG-400".into(),
            dokvr: "03".into(),
            doktl: "000".into(),
            dokst: "RL".into(),
            description: "Released STEP 3D Assembly Rev 03".into(),
            linked_object_type: "MARA".into(),
            linked_object_key: "BK-HSG-400".into(),
            file_path_or_url: Some("dms/CAD-BK-HSG-400_v03.step".into()),
        },
        DmsDocumentLink {
            dokar: "DRW".into(),
            doknr: "DRW-BK-HSG-400".into(),
            dokvr: "03".into(),
            doktl: "000".into(),
            dokst: "RL".into(),
            description: "Released 2D GD&T Drawing Rev 03".into(),
            linked_object_type: "MARA".into(),
            linked_object_key: "BK-HSG-400".into(),
            file_path_or_url: Some("dms/DRW-BK-HSG-400_v03.pdf".into()),
        },
        DmsDocumentLink {
            dokar: "DRW".into(),
            doknr: "DRW-BK-HSG-400".into(),
            dokvr: "04".into(),
            doktl: "000".into(),
            dokst: "IA".into(), // In-Work Draft — MUST NOT be released to suppliers!
            description: "In-Work Draft Drawing Rev 04".into(),
            linked_object_type: "MARA".into(),
            linked_object_key: "BK-HSG-400".into(),
            file_path_or_url: Some("dms/DRW-BK-HSG-400_v04_draft.pdf".into()),
        },
        DmsDocumentLink {
            dokar: "MTR".into(),
            doknr: "MTR-HL-JP-88412".into(),
            dokvr: "00".into(),
            doktl: "000".into(),
            dokst: "RL".into(),
            description: "Mill Test Report Heat Lot HL-JP-88412".into(),
            linked_object_type: "MCHA".into(),
            linked_object_key: "B2026-099".into(),
            file_path_or_url: Some("dms/MTR-HL-JP-88412.pdf".into()),
        },
    ];

    assert!(docs[0].is_supplier_releasable());
    assert!(docs[1].is_supplier_releasable());
    assert!(!docs[2].is_supplier_releasable());
    assert!(docs[2].is_in_work_draft());

    let releasable = filter_supplier_releasable_docs(&docs);
    assert_eq!(releasable.len(), 3);
    assert!(!releasable.iter().any(|d| d.dokvr == "04"));

    let packet = build_supplier_document_packet(&docs, "BK-HSG-400");
    assert_eq!(packet.included_released.len(), 2);
    assert_eq!(packet.excluded_unreleased.len(), 1);
    assert_eq!(packet.excluded_unreleased[0].document.dokvr, "04");
    assert!(packet.excluded_unreleased[0].block_reason.contains("IA"));

    // Classification profile (KLAH/KSSK/CABN/AUSP + ZZ_EXPORT_ECCN)
    let mut zz = BTreeMap::new();
    zz.insert("ZZ_EXPORT_ECCN".into(), "2B201".into());
    zz.insert("ZZ_ROHS_CERT".into(), "ROHS3-2026-EU".into());

    let profile = ClassificationProfile {
        object_key: "BK-HSG-400".into(),
        class_type: "001".into(),
        class_name: "Z_HYD_METALLURGY".into(),
        attributes: vec![
            ClassificationAttribute::new("Z_ALLOY", "Metallurgy Alloy", "316L-VAR", None),
            ClassificationAttribute::new("Z_SURFACE_FINISH_RA", "Surface Finish", "0.8 um", Some("um".into())),
            ClassificationAttribute::new("Z_PRESSURE_RATING_BAR", "Max Pressure", "420", Some("bar".into())),
            ClassificationAttribute::new("Z_ROHS_COMPLIANT", "RoHS Compliant", "YES", None),
            ClassificationAttribute::new("Z_ATEX_CERT", "ATEX Certification", "II 2G Ex db IIC T4", None),
        ],
        zz_extensions: zz,
    };

    assert_eq!(profile.get("Z_ALLOY"), Some("316L-VAR"));
    assert_eq!(profile.get("Z_ATEX_CERT"), Some("II 2G Ex db IIC T4"));
    assert_eq!(profile.get("ZZ_EXPORT_ECCN"), Some("2B201"));

    let mut filters = BTreeMap::new();
    filters.insert("Z_ALLOY".into(), "316L-VAR".into());
    filters.insert("Z_ROHS_COMPLIANT".into(), "YES".into());
    filters.insert("ZZ_EXPORT_ECCN".into(), "2B201".into());

    let hits = search_classification_profiles(std::slice::from_ref(&profile), Some("ATEX"), &filters);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].object_key, "BK-HSG-400");

    let profiles = [profile];
    let empty = search_classification_profiles(
        &profiles,
        Some("2B201"),
        &BTreeMap::from([("Z_ALLOY".into(), "6061-T6".into())]),
    );
    assert!(empty.is_empty());
}

#[test]
fn h6_20_plant_material_status_mmsta_04_and_cross_plant_revlv_drift() {
    let t141 = T141StatusRule::standard_sap_defaults();

    // Plant 2010 (Stuttgart): MARC.MMSTA = '04' -> MUST fail closed!
    let err_2010 = validate_plant_material_status(Some(""), Some("04"), &t141)
        .expect_err("MMSTA='04' must fail closed");
    let err_msg = err_2010.to_string();
    assert!(err_msg.contains("Material status '04'"), "got: {err_msg}");
    assert!(err_msg.contains("SAP field MARC.MMSTA"), "got: {err_msg}");

    // Plant 1010 (Milwaukee): MARA.MSTAE='' and MARC.MMSTA='' -> Allowed!
    let ok_1010 = validate_plant_material_status(Some(""), Some(""), &t141)
        .expect("unblocked Plant 1010 allowed");
    assert!(ok_1010.allowed);

    // Plant 3010 (Nagoya): MARC.MMSTA='02' (Spares Only) blocks WorkOrder but allows PurchaseOrder with warning
    assert!(
        validate_plant_material_status_for_action(
            None,
            Some("02"),
            &t141,
            PlantOrderAction::WorkOrder,
            Some(date(2026, 5, 1)),
            Some(date(2026, 6, 15)),
        )
        .is_err()
    );
    let po_3010 = validate_plant_material_status_for_action(
        None,
        Some("02"),
        &t141,
        PlantOrderAction::PurchaseOrder,
        Some(date(2026, 5, 1)),
        Some(date(2026, 6, 15)),
    )
    .expect("spares PO allowed with warning in 3010");
    assert!(po_3010.allowed);
    assert_eq!(po_3010.warnings.len(), 1);

    // Cross-plant REVLV drift on BK-SEAL-VITON-70: 2010 (Rev 03, MMSTA=04) vs 1010 (Rev 01, unblocked) & 3010 (Rev 02)
    let snaps = vec![
        PlantRevisionSnapshot {
            part_id: PartId::from("BK-SEAL-VITON-70"),
            plant: PlantId::from("2010"),
            revlv: "03".into(),
            mmsta: Some("04".into()),
            mmstd: Some(date(2026, 5, 1)),
        },
        PlantRevisionSnapshot {
            part_id: PartId::from("BK-SEAL-VITON-70"),
            plant: PlantId::from("1010"),
            revlv: "01".into(),
            mmsta: None,
            mmstd: None,
        },
        PlantRevisionSnapshot {
            part_id: PartId::from("BK-SEAL-VITON-70"),
            plant: PlantId::from("3010"),
            revlv: "02".into(),
            mmsta: Some("02".into()),
            mmstd: None,
        },
    ];

    let drift = detect_cross_plant_revlv_drift(&snaps);
    assert_eq!(drift.len(), 2);
    let milwaukee = drift
        .iter()
        .find(|f| f.lagging_plant.as_str() == "1010")
        .expect("Plant 1010 drift finding");
    assert_eq!(milwaukee.code, PLM_CROSS_PLANT_REVLV_DRIFT_CODE);
    assert_eq!(milwaukee.severity, PlmFindingSeverity::Error);
    assert_eq!(milwaukee.highest_plant.as_str(), "2010");
    assert_eq!(milwaukee.highest_revlv, "03");
    assert_eq!(milwaukee.lagging_revlv, "01");
    assert!(milwaukee.is_unblocked_lagging_on_blocked_latest);

    // Aligned plants emit ZERO drift findings
    let aligned = vec![
        PlantRevisionSnapshot {
            part_id: PartId::from("BK-HSG-400"),
            plant: PlantId::from("1010"),
            revlv: "03".into(),
            mmsta: None,
            mmstd: None,
        },
        PlantRevisionSnapshot {
            part_id: PartId::from("BK-HSG-400"),
            plant: PlantId::from("2010"),
            revlv: "03".into(),
            mmsta: None,
            mmstd: None,
        },
    ];
    assert!(detect_cross_plant_revlv_drift(&aligned).is_empty());
}
