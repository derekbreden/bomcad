use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use tempfile::TempDir;

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, CustomerId, EventFilter, EventStore, FxTable,
    InMemoryEventStore, JsonlSqliteStore, LotId, Money, PartId, PartyTaxInfo, PlantId, Qty,
    Revision, SerialNo, Unit, accounts,
};
use bomcad_field::{
    AsBuiltComponent, InstalledAsset, Interchangeability, PartReplacementInput, RegisterAssetInput,
    ServiceAction, SiteLocation, SpareCatalog, SpareCatalogPrice, SpareLineRole, SupersessionMap,
    SupersessionRule, TestCertificate, preview_spare_from_3d_pick, resolve_spare_from_3d_pick,
};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn build_2014_motorized_reel(store: &dyn EventStore, admin: &Actor) -> InstalledAsset {
    let mut fat_metrics = BTreeMap::new();
    fat_metrics.insert("hipot_test_kv".into(), "4.5".into());
    fat_metrics.insert("continuous_current_a".into(), "600".into());
    fat_metrics.insert("torque_nm".into(), "1450".into());

    let as_built_bom = vec![AsBuiltComponent::new(
        "reel_assy",
        vec!["reel_main_drum".into()],
        "REEL-MOT-600A",
        "B",
        "600A Motorized Port Crane Cable Reel",
        Qty::each(1),
    )
    .with_lot_and_serial(
        Some(LotId::from("LOT-2014-REEL-09")),
        Some(SerialNo::from("SN-REEL-2014-0104")),
    )
    .with_children(vec![
        AsBuiltComponent::new(
            "reel_assy/slip_ring_assy",
            vec!["slip_ring_housing_01".into()],
            "SLIP-ASSY-600A-V1",
            "A",
            "600A 6-Pole Marine Slip Ring Assembly",
            Qty::each(1),
        )
        .with_lot_and_serial(
            Some(LotId::from("LOT-2014-SR-02")),
            Some(SerialNo::from("SN-SR-2014-882")),
        )
        .with_children(vec![
            AsBuiltComponent::new(
                "reel_assy/slip_ring_assy/slip_ring_brush_01",
                vec!["slip_ring_brush_01".into(), "brush_holder_slot_01".into()],
                "BRUSH-600A-V1",
                "A",
                "600A Copper-Graphite Slip Ring Brush Cartridge (Gen 1)",
                Qty::each(6),
            )
            .with_lot_and_serial(Some(LotId::from("LOT-2014-BRUSH-03")), None)
            .as_wear_part(Some(8_000)),
            AsBuiltComponent::new(
                "reel_assy/slip_ring_assy/slip_ring_seal_01",
                vec!["slip_ring_seal_01".into()],
                "SEAL-IP66-V1",
                "A",
                "Viton IP66 Shaft Lip Seal",
                Qty::each(2),
            )
            .as_wear_part(Some(12_000)),
        ]),
        AsBuiltComponent::new(
            "reel_assy/drive_controller_01",
            vec!["vfd_drive_enclosure".into()],
            "CTRL-VFD-75KW-GEN1",
            "C",
            "75kW Marine Torque Drive Controller",
            Qty::each(1),
        )
        .with_lot_and_serial(
            Some(LotId::from("LOT-2014-VFD-11")),
            Some(SerialNo::from("SN-VFD-14-5501")),
        )
        .with_firmware_and_calibration(
            Some("FW-2.4.1-MAR".into()),
            Some("CAL-2014-05-12-A".into()),
        ),
    ])];

    InstalledAsset::register(
        RegisterAssetInput {
            asset_id: "AST-PORT-2014-0104".into(),
            serial_no: SerialNo::from("SN-REEL-2014-0104"),
            part_id: PartId::from("REEL-MOT-600A"),
            revision: Revision::from("B"),
            description: "600A Motorized STS Quay Crane Cable Reel".into(),
            company: CompanyCode::from("DE01"),
            plant: PlantId::from("DE-01"),
            customer_id: CustomerId::from("CUST-HAMBURG-PORT"),
            sales_order_id: Some("SO-2014-0441".into()),
            wbs_id: None,
            site_location: SiteLocation {
                site_name: "Hamburg Container Terminal Burchardkai — Crane #14".into(),
                street: "Am Vulkanhafen 30".into(),
                city: "Hamburg".into(),
                state: "HH".into(),
                country_iso2: "DE".into(),
                postal_code: "20457".into(),
                coordinates: Some("53.5322N, 9.9311E".into()),
                operating_environment: Some("Salt-spray marine quay, -15C to +45C".into()),
            },
            ship_date: d(2014, 5, 15),
            warranty_end: d(2016, 5, 15),
            git_commit: "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d".into(),
            assembly_3d_path: "releases/2014/REEL-MOT-600A-revB-SN0104.mesh".into(),
            as_built_bom,
            certificates: vec![TestCertificate {
                cert_id: "FAT-2014-0104".into(),
                cert_type: "FAT".into(),
                issued_date: d(2014, 5, 12),
                expires_date: None,
                inspector: "qa-klaus".into(),
                passed: true,
                document_path: Some("qa/2014/FAT-2014-0104.pdf".into()),
                sha256: Some("e3b0c44298fc1c149afbf4c8996fb924".into()),
                metrics: fat_metrics,
            }],
        },
        admin,
        store,
        "field-test",
    )
    .unwrap()
}

#[test]
fn twelve_year_old_cable_reel_3d_pick_walks_three_chained_ecos_with_adapter_kit() {
    let tmp = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(tmp.path()).unwrap();
    let admin = Actor::system_admin("tech-hamburg");

    // 1. Freeze 12-year-old shipped motorized cable reel (shipped 2014-05-15).
    let mut asset = build_2014_motorized_reel(&store, &admin);
    assert!(!asset.is_under_warranty(d(2026, 6, 15)));
    assert!(asset.is_under_warranty(d(2015, 6, 15)));

    // 2. Register 3 chained historical ECO supersessions + 1 kit supersession over 12 years!
    let mut supersessions = SupersessionMap::new();
    supersessions
        .add_rule(SupersessionRule::new(
            "BRUSH-600A-V1",
            "BRUSH-600A-V2",
            d(2017, 3, 1),
            Interchangeability::DropIn,
            "ECO-2017-014",
            "Upgraded silver-graphite blend for lower arcing in salt-spray marine environments.",
        ))
        .unwrap();
    supersessions
        .add_rule(SupersessionRule::new(
            "BRUSH-600A-V2",
            "BRUSH-600A-V3",
            d(2020, 9, 15),
            Interchangeability::AdapterKitRequired(PartId::from("KIT-BRUSH-HOLDER-V3")),
            "ECO-2020-089",
            "Constant-force coil spring geometry; requires V3 holder retrofit kit on pre-2020 reels.",
        ))
        .unwrap();
    supersessions
        .add_rule(SupersessionRule::new(
            "BRUSH-600A-V3",
            "BRUSH-600A-V4",
            d(2024, 6, 1),
            Interchangeability::DropIn,
            "ECO-2024-211",
            "RoHS-3 lead-free copper-graphite matrix with wear sensor pigtail (drop-in for V3 holder).",
        ))
        .unwrap();
    // Even the 2020 adapter kit itself was updated in 2023!
    supersessions
        .add_rule(SupersessionRule::new(
            "KIT-BRUSH-HOLDER-V3",
            "KIT-BRUSH-HOLDER-V3B",
            d(2023, 2, 1),
            Interchangeability::DropIn,
            "ECO-2023-042",
            "316L marine stainless spring carrier replacing 304 stainless.",
        ))
        .unwrap();

    let mut catalog = SpareCatalog::new();
    catalog.insert(
        SpareCatalogPrice::new(
            "BRUSH-600A-V4",
            "600A RoHS-3 Marine Slip Ring Brush Cartridge (Gen 4)",
            Unit::Ea,
            Money::new(dec("185.00"), Currency::EUR),
            5,
        )
        .with_commodity_code("85452000"),
    );
    catalog.insert(
        SpareCatalogPrice::new(
            "KIT-BRUSH-HOLDER-V3B",
            "316L Stainless Constant-Force Brush Holder Retrofit Kit (Rev B)",
            Unit::Ea,
            Money::new(dec("95.00"), Currency::EUR),
            7,
        )
        .with_commodity_code("85389099"),
    );

    // 3. In June 2026 (12+ years later), technician clicks `slip_ring_brush_01` in 3D viewer!
    let res = resolve_spare_from_3d_pick(
        &mut asset,
        "slip_ring_brush_01@face:4",
        &supersessions,
        &catalog,
        d(2026, 6, 15),
        &admin,
        &store,
        "field-test",
    )
    .unwrap();

    // Verify exact 3D pick -> as-built part -> 3-hop ECO chain + resolved adapter kit!
    assert_eq!(res.as_built_part, PartId::from("BRUSH-600A-V1"));
    assert_eq!(res.resolved_part, PartId::from("BRUSH-600A-V4"));
    assert_eq!(res.supersession_chain.len(), 3);
    assert_eq!(res.supersession_chain[0].eco_id, "ECO-2017-014");
    assert_eq!(res.supersession_chain[1].eco_id, "ECO-2020-089");
    assert_eq!(res.supersession_chain[2].eco_id, "ECO-2024-211");
    assert!(!res.requires_engineering_review);
    assert!(!res.under_warranty);
    assert!(res.asset_age_days > 4_400);

    // Adapter kit was resolved across its own ECO-2023-042 to KIT-BRUSH-HOLDER-V3B!
    assert_eq!(res.required_adapter_kits.len(), 1);
    assert_eq!(
        res.required_adapter_kits[0].original_kit_part,
        PartId::from("KIT-BRUSH-HOLDER-V3")
    );
    assert_eq!(
        res.required_adapter_kits[0].resolved_kit_part,
        PartId::from("KIT-BRUSH-HOLDER-V3B")
    );

    // Verify SparePartsQuote tagged with SPARE_PARTS_REVENUE (4200)!
    // 6 * €185.00 = €1,110.00 + 6 * €95.00 = €570.00 => €1,680.00 subtotal; max lead = 7 days.
    assert_eq!(res.quote.revenue_account.as_str(), accounts::SPARE_PARTS_REVENUE);
    assert_eq!(res.quote.lines.len(), 2);
    assert_eq!(res.quote.lines[0].role, SpareLineRole::ReplacementPart);
    assert_eq!(res.quote.lines[0].part_id, PartId::from("BRUSH-600A-V4"));
    assert_eq!(res.quote.lines[0].extended_price.amount, dec("1110.00"));
    assert_eq!(res.quote.lines[1].role, SpareLineRole::RequiredAdapterKit);
    assert_eq!(res.quote.lines[1].part_id, PartId::from("KIT-BRUSH-HOLDER-V3B"));
    assert_eq!(res.quote.lines[1].extended_price.amount, dec("570.00"));
    assert_eq!(res.quote.subtotal, Money::new(dec("1680.00"), Currency::EUR));
    assert_eq!(res.quote.max_lead_days, 7);
    assert!(res.service_event.is_some());

    // Build canonical TaxInvoice & balanced DR 1200 / CR 4200 (+ CR 2200 19% DE USt) JournalEntry!
    let seller = PartyTaxInfo {
        legal_name: "Vahle GmbH & Co. KG".into(),
        tax_id: "DE123456789".into(),
        country_iso2: "DE".into(),
        postal_code: "59174".into(),
        state: "NW".into(),
        city: "Kamen".into(),
        street: "Westicker Str. 52".into(),
        tax_regime: None,
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    };
    let buyer = PartyTaxInfo {
        legal_name: "HHLA Container Terminal Burchardkai GmbH".into(),
        tax_id: "DE987654321".into(),
        country_iso2: "DE".into(),
        postal_code: "20457".into(),
        state: "HH".into(),
        city: "Hamburg".into(),
        street: "Am Vulkanhafen 30".into(),
        tax_regime: None,
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    };
    let inv = res
        .quote
        .to_tax_invoice(
            "INV-SP-2026-001",
            "SP",
            "001",
            d(2026, 6, 16),
            d(2026, 7, 16),
            seller,
            buyer,
            "NET30",
            "SEPA",
            "58",
            "S",
            dec("0.19"),
            Decimal::ONE,
        )
        .unwrap();
    assert_eq!(inv.subtotal, dec("1680.00"));
    assert_eq!(inv.tax_total, dec("319.20"));
    assert_eq!(inv.grand_total, dec("1999.20"));

    let je = res
        .quote
        .build_revenue_journal_entry(
            "JE-SP-2026-001",
            d(2026, 6, 16),
            inv.tax_total,
            Currency::EUR,
            Decimal::ONE,
            "tech-hamburg",
        )
        .unwrap();
    je.validate_balanced().unwrap();
    assert!(je
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::SPARE_PARTS_REVENUE && l.credit == dec("1680.00")));

    // 4. Technician installs BRUSH-600A-V4 + KIT-BRUSH-HOLDER-V3B in the field and updates twin!
    asset
        .record_part_replacement(
            PartReplacementInput {
                service_id: "SRV-RETRO-2026-01".into(),
                service_date: d(2026, 6, 25),
                node_id: "reel_assy/slip_ring_assy/slip_ring_brush_01".into(),
                installed_part_id: PartId::from("BRUSH-600A-V4"),
                installed_revision: Revision::from("A"),
                installed_lot_id: Some(LotId::from("LOT-2026-V4-99")),
                installed_serial_no: None,
                firmware_version: None,
                notes: "Installed 6x BRUSH-600A-V4 with KIT-BRUSH-HOLDER-V3B retrofit kit.".into(),
            },
            &admin,
            &store,
            "field-test",
        )
        .unwrap();

    // 5. Verify deterministic replay from JsonlSqliteStore preserves full twin + service history!
    let replayed =
        InstalledAsset::replay_from_store(&store, &SerialNo::from("SN-REEL-2014-0104")).unwrap();
    assert_eq!(replayed.service_history.len(), 2);
    assert_eq!(replayed.service_history[0].action, ServiceAction::SpareQuoteGenerated);
    assert_eq!(replayed.service_history[1].action, ServiceAction::PartReplaced);

    // Clicking the same 3D solid AFTER retrofit now sees BRUSH-600A-V4 directly (no adapter kit needed!).
    let after_retrofit = preview_spare_from_3d_pick(
        &replayed,
        "slip_ring_brush_01",
        &supersessions,
        &catalog,
        d(2028, 1, 10),
        None,
    )
    .unwrap();
    assert_eq!(after_retrofit.as_built_part, PartId::from("BRUSH-600A-V4"));
    assert_eq!(after_retrofit.resolved_part, PartId::from("BRUSH-600A-V4"));
    assert!(after_retrofit.required_adapter_kits.is_empty());
    assert_eq!(after_retrofit.quote.lines.len(), 1);
    assert_eq!(after_retrofit.quote.subtotal, Money::new(dec("1110.00"), Currency::EUR));
    assert!(after_retrofit
        .compatibility_notes
        .iter()
        .any(|n| n.contains("BRUSH-600A-V1")));

    // Verify field.* events in store carry the original asset's pinned git_commit SHA!
    let events = store
        .query(&EventFilter {
            aggregate_type: Some("field".into()),
            aggregate_id: Some("SN-REEL-2014-0104".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(events.len(), 3);
    assert!(events
        .iter()
        .all(|e| e.git_commit.as_deref() == Some("1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d")));
}

#[test]
fn supersession_non_interchangeable_boundary_cycle_detection_and_fx_kit_pricing() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("field-eng");
    let asset = build_2014_motorized_reel(&store, &admin);

    // 1. NonInterchangeable boundary on VFD drive halts auto-substitution & flags engineering review!
    let mut sup = SupersessionMap::new();
    sup.add_rule(SupersessionRule::new(
        "CTRL-VFD-75KW-GEN1",
        "CTRL-VFD-75KW-GEN2",
        d(2019, 1, 1),
        Interchangeability::NonInterchangeable,
        "ECO-2019-301",
        "GEN2 switches from Profibus DP to Profinet; requires crane PLC cabinet re-engineering.",
    ))
    .unwrap();

    let mut cat = SpareCatalog::new();
    cat.insert(SpareCatalogPrice::new(
        "CTRL-VFD-75KW-GEN1",
        "75kW Gen1 Refurbished Legacy Drive (Limited Stock)",
        Unit::Ea,
        Money::new(dec("6200.00"), Currency::EUR),
        21,
    ));

    let vfd_res = preview_spare_from_3d_pick(
        &asset,
        "vfd_drive_enclosure",
        &sup,
        &cat,
        d(2026, 6, 15),
        None,
    )
    .unwrap();
    assert!(vfd_res.requires_engineering_review);
    assert_eq!(vfd_res.resolved_part, PartId::from("CTRL-VFD-75KW-GEN1"));
    assert!(vfd_res.compatibility_summary.contains("ENGINEERING REVIEW REQUIRED"));

    // 2. Cycle detection catches circular ECO rules cleanly.
    let mut cyclic = SupersessionMap::new();
    cyclic
        .add_rule(SupersessionRule::new(
            "P-A",
            "P-B",
            d(2020, 1, 1),
            Interchangeability::DropIn,
            "ECO-1",
            "A -> B",
        ))
        .unwrap();
    cyclic
        .add_rule(SupersessionRule::new(
            "P-B",
            "P-A",
            d(2021, 1, 1),
            Interchangeability::DropIn,
            "ECO-2",
            "B -> A cycle",
        ))
        .unwrap();
    assert!(cyclic.resolve_chain(&PartId::from("P-A"), None).is_err());

    // 3. Multi-currency adapter kit pricing converts USD kit into EUR spare quote cleanly via FxTable!
    let mut fx_sup = SupersessionMap::new();
    fx_sup
        .add_rule(SupersessionRule::new(
            "SEAL-IP66-V1",
            "SEAL-IP66-V2",
            d(2022, 4, 1),
            Interchangeability::AdapterKitRequired(PartId::from("KIT-SEAL-RING-US")),
            "ECO-2022-118",
            "Double-lip marine seal requiring machined sleeve adapter.",
        ))
        .unwrap();
    let mut fx_cat = SpareCatalog::new();
    fx_cat.insert(SpareCatalogPrice::new(
        "SEAL-IP66-V2",
        "Double-Lip Viton IP66 Seal",
        Unit::Ea,
        Money::new(dec("40.00"), Currency::EUR),
        3,
    ));
    fx_cat.insert(SpareCatalogPrice::new(
        "KIT-SEAL-RING-US",
        "Machined Sleeve Adapter (US Plant)",
        Unit::Ea,
        Money::new(dec("22.00"), Currency::USD),
        5,
    ));
    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::EUR, dec("0.90"), d(2026, 6, 1), "ECB")
        .unwrap();

    let seal_res = preview_spare_from_3d_pick(
        &asset,
        "slip_ring_seal_01",
        &fx_sup,
        &fx_cat,
        d(2026, 6, 15),
        Some(&fx),
    )
    .unwrap();
    // 2 * €40.00 = €80.00 + 2 * ($22.00 * 0.90 = €19.80) = €39.60 => €119.60 EUR!
    assert_eq!(seal_res.quote.subtotal, Money::new(dec("119.60"), Currency::EUR));

    // 4. Unknown 3D pick returns NotFound cleanly.
    assert!(preview_spare_from_3d_pick(
        &asset,
        "nonexistent_bracket_99",
        &fx_sup,
        &fx_cat,
        d(2026, 6, 15),
        Some(&fx),
    )
    .is_err());
}
