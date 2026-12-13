use bomcad_erp_core::{BusinessCalendar, PartId, PlantId};
use bomcad_mrp::sap_extensions::{
    BatchExpiryRecord, BatchExpiryStatus, DateEffectiveBomEdge, QuotaArrangement,
    QuotaArrangementItem, SapMrpExplosionInput, SourceListEntry, SourcingDecisionReason,
    allocate_by_quota_and_source_list, explode_date_effective_bom_with_alpgr, filter_valid_batches,
    run_sap_mrp_explosion,
};
use bomcad_mrp::{DemandSource, IndependentDemand, MakeOrBuyV2, MrpPartV2, MrpV2Input};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn d(s: &str) -> Decimal {
    s.parse().expect("valid decimal")
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

#[test]
fn h6_11_filter_valid_batches_excludes_expired_vfdat_for_viton_seals() {
    let as_of = date(2026, 6, 15);
    let batches = vec![
        BatchExpiryRecord {
            part_id: PartId::from("BK-SEAL-VITON-80"),
            plant: PlantId::from("3010"),
            storage_location: "3001".into(),
            batch_id: "B2025-041".into(),
            unrestricted_qty: d("30"),
            quality_qty: Decimal::ZERO,
            blocked_qty: Decimal::ZERO,
            vfdat: Some(date(2026, 5, 31)), // Expired 15 days ago!
            heat_lot: Some("HL-JP-77102".into()),
            mill_cert_url: None,
        },
        BatchExpiryRecord {
            part_id: PartId::from("BK-SEAL-VITON-80"),
            plant: PlantId::from("3010"),
            storage_location: "3001".into(),
            batch_id: "B2026-099".into(),
            unrestricted_qty: d("50"),
            quality_qty: Decimal::ZERO,
            blocked_qty: Decimal::ZERO,
            vfdat: Some(date(2028, 5, 31)), // Valid!
            heat_lot: Some("HL-JP-88412".into()),
            mill_cert_url: Some("https://certs.bk.internal/MTR-HL-JP-88412.pdf".into()),
        },
    ];

    let res = filter_valid_batches(&batches, as_of);
    assert_eq!(res.total_unrestricted_qty, d("80"));
    assert_eq!(res.nettable_unrestricted_qty, d("50"));
    assert_eq!(res.excluded_expired_qty, d("30"));
    assert_eq!(res.valid_batches.len(), 1);
    assert_eq!(res.valid_batches[0].batch.batch_id, "B2026-099");
    assert_eq!(res.valid_batches[0].status, BatchExpiryStatus::Valid);
    assert_eq!(res.expired_batches.len(), 1);
    assert_eq!(res.expired_batches[0].batch.batch_id, "B2025-041");
    assert_eq!(res.expired_batches[0].status, BatchExpiryStatus::Expired);
    assert_eq!(res.expired_batches[0].days_until_expiry, Some(-15));
    assert_eq!(res.expired_batches[0].nettable_qty, Decimal::ZERO);
    assert_eq!(
        res.nettable_by_plant_part
            .get(&(PartId::from("BK-SEAL-VITON-80"), PlantId::from("3010")))
            .copied(),
        Some(d("50"))
    );

    // Boundary check: batch expiring ON as_of (`vfdat == as_of`) is still valid.
    let boundary = filter_valid_batches(&batches[..1], date(2026, 5, 31));
    assert_eq!(boundary.nettable_unrestricted_qty, d("30"));
    assert!(boundary.expired_batches.is_empty());
}

fn bk_act_4000_bom_edges() -> Vec<DateEffectiveBomEdge> {
    vec![
        // Phantom assembly blow-through (SOBSL='50' / DUMPS='X')
        DateEffectiveBomEdge::new("2010", "BK-ACT-4000", "BK-PHANTOM-HARNESS", d("1"))
            .with_phantom(true),
        DateEffectiveBomEdge::new("2010", "BK-PHANTOM-HARNESS", "BK-CONN-M12", d("2")),
        DateEffectiveBomEdge::new("2010", "BK-PHANTOM-HARNESS", "BK-CABLE-SHLD", d("1.5")),
        // ALPGR='G1' Alternative Item Group (70% Heidenhain / 30% Renishaw)
        DateEffectiveBomEdge::new("2010", "BK-ACT-4000", "BK-ENC-HEIDEN", d("1"))
            .with_alt_item_group("G1", 1, d("70")),
        DateEffectiveBomEdge::new("2010", "BK-ACT-4000", "BK-ENC-RENISHAW", d("1"))
            .with_alt_item_group("G1", 2, d("30")),
        // Date-effective ECM 5000000412 bearing cutover (2026-07-01)
        DateEffectiveBomEdge::new("2010", "BK-ACT-4000", "BK-BEARING-OLD", d("1"))
            .with_validity(Some(date(2024, 1, 1)), Some(date(2026, 6, 30))),
        DateEffectiveBomEdge::new("2010", "BK-ACT-4000", "BK-BEARING-CERAMIC", d("1"))
            .with_validity(Some(date(2026, 7, 1)), Some(date(9999, 12, 31)))
            .with_eco_number("5000000412"),
        // Casting subject to 60/40 quota arrangement
        DateEffectiveBomEdge::new("2010", "BK-ACT-4000", "BK-CASTING-400", d("1")),
    ]
}

#[test]
fn h6_12_date_effective_bom_phantom_blowthrough_and_alpgr_split() {
    let edges = bk_act_4000_bom_edges();

    // June demand (2026-06-22, 20 EA): selects BK-BEARING-OLD, blows through phantom,
    // splits ALPGR 'G1' 70/30 into 14 + 6 = 20 (NEVER 40!).
    let june = explode_date_effective_bom_with_alpgr(&edges, date(2026, 6, 22), d("20"))
        .expect("june BOM explosion");

    assert_eq!(june.qty_for_part(&PartId::from("BK-PHANTOM-HARNESS")), Decimal::ZERO);
    assert!(june.blown_through_phantoms.contains(&PartId::from("BK-PHANTOM-HARNESS")));
    assert_eq!(june.qty_for_part(&PartId::from("BK-CONN-M12")), d("40"));
    assert_eq!(june.qty_for_part(&PartId::from("BK-CABLE-SHLD")), d("30"));
    assert_eq!(june.qty_for_part(&PartId::from("BK-BEARING-OLD")), d("20"));
    assert_eq!(june.qty_for_part(&PartId::from("BK-BEARING-CERAMIC")), Decimal::ZERO);
    assert_eq!(june.qty_for_part(&PartId::from("BK-ENC-HEIDEN")), d("14"));
    assert_eq!(june.qty_for_part(&PartId::from("BK-ENC-RENISHAW")), d("6"));
    assert_eq!(june.alt_item_allocations.len(), 1);
    assert_eq!(june.alt_item_allocations[0].alt_item_group, "G1");
    assert_eq!(june.alt_item_allocations[0].total_required_qty, d("20"));

    // July demand (2026-07-15, 20 EA): switches to BK-BEARING-CERAMIC (0 BK-BEARING-OLD).
    let july = explode_date_effective_bom_with_alpgr(&edges, date(2026, 7, 15), d("20"))
        .expect("july BOM explosion");
    assert_eq!(july.qty_for_part(&PartId::from("BK-BEARING-OLD")), Decimal::ZERO);
    assert_eq!(july.qty_for_part(&PartId::from("BK-BEARING-CERAMIC")), d("20"));
    assert_eq!(july.qty_for_part(&PartId::from("BK-ENC-HEIDEN")), d("14"));
    assert_eq!(july.qty_for_part(&PartId::from("BK-ENC-RENISHAW")), d("6"));
}

#[test]
fn h6_12_and_h6_13_quota_arrangement_and_eord_source_list_rules() {
    // 1. 60/40 EQUK/EQUP quota split on 20 EA BK-CASTING-400 -> 12 / 8
    let quota = QuotaArrangement {
        quota_number: "Q-2010-CAST".into(),
        part_id: PartId::from("BK-CASTING-400"),
        plant: PlantId::from("2010"),
        valid_from: Some(date(2026, 1, 1)),
        valid_to: Some(date(2026, 12, 31)),
        items: vec![
            QuotaArrangementItem {
                item_no: 1,
                vendor_id: "VEND-DE-FOUNDRY".into(),
                quota_pct: d("60"),
                quota_allocated_qty: Decimal::ZERO,
                quota_base_qty: Decimal::ZERO,
            },
            QuotaArrangementItem {
                item_no: 2,
                vendor_id: "VEND-CZ-CAST".into(),
                quota_pct: d("40"),
                quota_allocated_qty: Decimal::ZERO,
                quota_base_qty: Decimal::ZERO,
            },
        ],
    };

    let split = allocate_by_quota_and_source_list(d("20"), std::slice::from_ref(&quota), &[])
        .expect("quota split");
    assert_eq!(split.allocations.len(), 2);
    assert_eq!(split.allocations[0].vendor_id, "VEND-DE-FOUNDRY");
    assert_eq!(split.allocations[0].allocated_qty, d("12"));
    assert_eq!(split.allocations[0].reason, SourcingDecisionReason::QuotaSplit);
    assert_eq!(split.allocations[1].vendor_id, "VEND-CZ-CAST");
    assert_eq!(split.allocations[1].allocated_qty, d("8"));

    // 2. EORD NOTKZ='X' strictly blocks VEND-JP-THK; FESKZ='X' routes 100% to VEND-DE-REXROTH
    let eord = vec![
        SourceListEntry {
            part_id: PartId::from("BK-BALLSCREW-32"),
            plant: PlantId::from("3010"),
            vendor_id: "VEND-JP-THK".into(),
            valid_from: Some(date(2026, 6, 10)),
            valid_to: Some(date(9999, 12, 31)),
            is_fixed: false,
            is_blocked: true,
            mrp_relevant: Some("1".into()),
            block_reason: Some("Recall effective 2026-06-10".into()),
        },
        SourceListEntry {
            part_id: PartId::from("BK-BALLSCREW-32"),
            plant: PlantId::from("3010"),
            vendor_id: "VEND-DE-REXROTH".into(),
            valid_from: Some(date(2026, 1, 1)),
            valid_to: Some(date(9999, 12, 31)),
            is_fixed: true,
            is_blocked: false,
            mrp_relevant: Some("1".into()),
            block_reason: None,
        },
    ];

    let fixed = allocate_by_quota_and_source_list(d("50"), &[], &eord).expect("fixed source");
    assert_eq!(fixed.blocked_vendors, vec!["VEND-JP-THK".to_string()]);
    assert_eq!(fixed.fixed_vendor_applied.as_deref(), Some("VEND-DE-REXROTH"));
    assert_eq!(fixed.allocations.len(), 1);
    assert_eq!(fixed.allocations[0].vendor_id, "VEND-DE-REXROTH");
    assert_eq!(fixed.allocations[0].allocated_qty, d("50"));
    assert_eq!(
        fixed.allocations[0].reason,
        SourcingDecisionReason::FixedSourceList
    );

    // 3. Blocking a quota vendor renormalizes 100% to the remaining active quota vendor
    let block_foundry = vec![SourceListEntry {
        part_id: PartId::from("BK-CASTING-400"),
        plant: PlantId::from("2010"),
        vendor_id: "VEND-DE-FOUNDRY".into(),
        valid_from: None,
        valid_to: None,
        is_fixed: false,
        is_blocked: true,
        mrp_relevant: None,
        block_reason: Some("Quality hold".into()),
    }];
    let rerouted = allocate_by_quota_and_source_list(d("20"), &[quota], &block_foundry)
        .expect("rerouted quota");
    assert_eq!(rerouted.blocked_vendors, vec!["VEND-DE-FOUNDRY".to_string()]);
    assert_eq!(rerouted.allocations.len(), 1);
    assert_eq!(rerouted.allocations[0].vendor_id, "VEND-CZ-CAST");
    assert_eq!(rerouted.allocations[0].allocated_qty, d("20"));

    // 4. All vendors blocked -> fail closed with Err
    let all_blocked = vec![eord[0].clone()];
    assert!(allocate_by_quota_and_source_list(d("10"), &[], &all_blocked).is_err());
}

#[test]
fn run_sap_mrp_explosion_combines_batches_date_effective_bom_phantoms_alpgr_and_quotas() {
    let planning_date = date(2026, 6, 15);
    let mut base = MrpV2Input::new(planning_date, BusinessCalendar::standard_mon_fri("DE"))
        .with_part(MrpPartV2::new("BK-ACT-4000", "2010", MakeOrBuyV2::Make, 3, d("8500")))
        .with_part(
            MrpPartV2::new("BK-PHANTOM-HARNESS", "2010", MakeOrBuyV2::Make, 1, d("0"))
                .with_phantom(true),
        )
        .with_part(MrpPartV2::new("BK-CONN-M12", "2010", MakeOrBuyV2::Buy, 2, d("18")))
        .with_part(MrpPartV2::new("BK-CABLE-SHLD", "2010", MakeOrBuyV2::Buy, 2, d("6")))
        .with_part(MrpPartV2::new("BK-ENC-HEIDEN", "2010", MakeOrBuyV2::Buy, 5, d("460")))
        .with_part(MrpPartV2::new("BK-ENC-RENISHAW", "2010", MakeOrBuyV2::Buy, 5, d("440")))
        .with_part(MrpPartV2::new("BK-BEARING-OLD", "2010", MakeOrBuyV2::Buy, 4, d("120")))
        .with_part(MrpPartV2::new("BK-BEARING-CERAMIC", "2010", MakeOrBuyV2::Buy, 4, d("195")))
        .with_part(MrpPartV2::new("BK-CASTING-400", "2010", MakeOrBuyV2::Buy, 6, d("610")))
        .with_part(MrpPartV2::new("BK-SEAL-VITON-80", "3010", MakeOrBuyV2::Buy, 5, d("14")))
        // Deliberately seed stale 80 EA on BK-SEAL-VITON-80 so batch filter proves it overwrites to 50 EA
        .with_plant_stock("BK-SEAL-VITON-80", "3010", d("80"));

    base.independent_demands = vec![
        IndependentDemand {
            id: "SO-JUN-01".into(),
            part_id: PartId::from("BK-ACT-4000"),
            plant: PlantId::from("2010"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 22),
            qty: d("10"),
        },
        IndependentDemand {
            id: "SO-JUL-01".into(),
            part_id: PartId::from("BK-ACT-4000"),
            plant: PlantId::from("2010"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 7, 15),
            qty: d("10"),
        },
        // Demand for 65 EA seals at 3010: with 50 EA valid stock (30 expired excluded), net buy MUST be 15 EA!
        IndependentDemand {
            id: "SO-JP-SEALS".into(),
            part_id: PartId::from("BK-SEAL-VITON-80"),
            plant: PlantId::from("3010"),
            source: DemandSource::SalesOrder,
            due_date: date(2026, 6, 29),
            qty: d("65"),
        },
    ];

    let input = SapMrpExplosionInput {
        base_input: base,
        date_effective_bom: bk_act_4000_bom_edges(),
        batch_records: vec![
            BatchExpiryRecord {
                part_id: PartId::from("BK-SEAL-VITON-80"),
                plant: PlantId::from("3010"),
                storage_location: "3001".into(),
                batch_id: "B2025-041".into(),
                unrestricted_qty: d("30"),
                quality_qty: Decimal::ZERO,
                blocked_qty: Decimal::ZERO,
                vfdat: Some(date(2026, 5, 31)),
                heat_lot: Some("HL-JP-77102".into()),
                mill_cert_url: None,
            },
            BatchExpiryRecord {
                part_id: PartId::from("BK-SEAL-VITON-80"),
                plant: PlantId::from("3010"),
                storage_location: "3001".into(),
                batch_id: "B2026-099".into(),
                unrestricted_qty: d("50"),
                quality_qty: Decimal::ZERO,
                blocked_qty: Decimal::ZERO,
                vfdat: Some(date(2028, 5, 31)),
                heat_lot: Some("HL-JP-88412".into()),
                mill_cert_url: None,
            },
        ],
        quota_arrangements: vec![QuotaArrangement {
            quota_number: "Q-2010-CAST".into(),
            part_id: PartId::from("BK-CASTING-400"),
            plant: PlantId::from("2010"),
            valid_from: Some(date(2026, 1, 1)),
            valid_to: Some(date(2026, 12, 31)),
            items: vec![
                QuotaArrangementItem {
                    item_no: 1,
                    vendor_id: "VEND-DE-FOUNDRY".into(),
                    quota_pct: d("60"),
                    quota_allocated_qty: Decimal::ZERO,
                    quota_base_qty: Decimal::ZERO,
                },
                QuotaArrangementItem {
                    item_no: 2,
                    vendor_id: "VEND-CZ-CAST".into(),
                    quota_pct: d("40"),
                    quota_allocated_qty: Decimal::ZERO,
                    quota_base_qty: Decimal::ZERO,
                },
            ],
        }],
        source_list: Vec::new(),
    };

    let out = run_sap_mrp_explosion(&input).expect("SAP MRP explosion");

    let planned_qty = |part: &str| -> Decimal {
        out.mrp_output
            .planned_orders
            .iter()
            .filter(|o| o.part_id.as_str() == part)
            .fold(Decimal::ZERO, |acc, o| acc + o.qty)
    };

    // (a) ZERO planned orders for phantom BK-PHANTOM-HARNESS; leaf components exploded properly
    assert_eq!(planned_qty("BK-PHANTOM-HARNESS"), Decimal::ZERO);
    assert!(out.blown_through_phantoms.contains(&PartId::from("BK-PHANTOM-HARNESS")));
    assert_eq!(planned_qty("BK-CONN-M12"), d("40"));
    assert_eq!(planned_qty("BK-CABLE-SHLD"), d("30"));

    // (b) ALPGR='G1' encoder split: exact 14 Heidenhain + 6 Renishaw = 20 (NEVER 40!)
    assert_eq!(planned_qty("BK-ENC-HEIDEN"), d("14"));
    assert_eq!(planned_qty("BK-ENC-RENISHAW"), d("6"));

    // (c) Date-effective BOM cutover: 10 June BK-BEARING-OLD + 10 July BK-BEARING-CERAMIC
    assert_eq!(planned_qty("BK-BEARING-OLD"), d("10"));
    assert_eq!(planned_qty("BK-BEARING-CERAMIC"), d("10"));

    // (d) Batch shelf-life exclusion: 65 demand - 50 valid stock (30 expired excluded) = 15 buy
    assert_eq!(out.batch_filter.nettable_unrestricted_qty, d("50"));
    assert_eq!(planned_qty("BK-SEAL-VITON-80"), d("15"));

    // (e) Quota split on 20 EA BK-CASTING-400 -> 12 VEND-DE-FOUNDRY + 8 VEND-CZ-CAST
    assert_eq!(planned_qty("BK-CASTING-400"), d("20"));
    let cast_plan = out
        .sourcing_plans
        .iter()
        .find(|p| p.part_id.as_str() == "BK-CASTING-400")
        .expect("casting quota sourcing plan");
    assert_eq!(cast_plan.total_buy_qty, d("20"));
    assert_eq!(cast_plan.result.allocations[0].vendor_id, "VEND-DE-FOUNDRY");
    assert_eq!(cast_plan.result.allocations[0].allocated_qty, d("12"));
    assert_eq!(cast_plan.result.allocations[1].vendor_id, "VEND-CZ-CAST");
    assert_eq!(cast_plan.result.allocations[1].allocated_qty, d("8"));
    assert!(out.blocked_sourcing_errors.is_empty());
}
