use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use tempfile::TempDir;

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, CustomerId, ErpError, EventFilter, EventStore, FxTable,
    InMemoryEventStore, JsonlSqliteStore, LotId, Money, PartId, PartyTaxInfo, PlantId, Qty,
    Revision, SerialNo, Unit, accounts,
};
use bomcad_field::{
    AsBuiltComponent, InstalledAsset, Interchangeability, PartReplacementInput, RegisterAssetInput,
    ServiceAction, SiteLocation, SpareCatalog, SpareCatalogPrice, SpareLineRole, SupersessionMap,
    SupersessionRule, TestCertificate, preview_spare_from_3d_pick, resolve_spare_from_3d_pick,
    resolve_spare_from_3d_pick_with_fx,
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

#[test]
fn rt4_p1_07_fx_journal_rounding_nested_adapter_subkits_and_fx_resolve() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("field-rt4");
    let mut asset = build_2014_motorized_reel(&store, &admin);

    // (a) Multi-currency FX rounding: 0.01 EUR subtotal + 0.01 EUR tax at 1.4 USD/EUR
    //     must satisfy `validate_balanced()` without UnbalancedJournal!
    let mut tiny_cat = SpareCatalog::new();
    tiny_cat.insert(SpareCatalogPrice::new(
        "SEAL-IP66-V1",
        "Tiny Washer",
        Unit::Ea,
        Money::new(dec("0.005"), Currency::EUR), // qty 2 on asset -> subtotal = 0.01 EUR
        1,
    ));
    let tiny_res = preview_spare_from_3d_pick(
        &asset,
        "slip_ring_seal_01",
        &SupersessionMap::new(),
        &tiny_cat,
        d(2026, 6, 15),
        None,
    )
    .unwrap();
    assert_eq!(tiny_res.quote.subtotal, Money::new(dec("0.01"), Currency::EUR));

    let je = tiny_res
        .quote
        .build_revenue_journal_entry(
            "JE-FX-ROUND-01",
            d(2026, 6, 15),
            dec("0.01"),
            Currency::USD,
            dec("1.4"),
            "field-rt4",
        )
        .expect("multi-currency FX rounding journal must stay balanced");
    je.validate_balanced().unwrap();
    let fn_dr: Decimal = je.lines.iter().map(|l| l.functional_debit).sum();
    let fn_cr: Decimal = je.lines.iter().map(|l| l.functional_credit).sum();
    assert_eq!(fn_dr, fn_cr);
    assert_eq!(fn_dr, dec("0.02"));

    // (b) Nested adapter sub-kits: P-A -> P-B requiring K-1, where K-1 -> K-2 requires SUBKIT-1!
    let mut nested_sup = SupersessionMap::new();
    nested_sup
        .add_rule(SupersessionRule::new(
            "P-A",
            "P-B",
            d(2020, 1, 1),
            Interchangeability::AdapterKitRequired(PartId::from("K-1")),
            "ECO-NEST-1",
            "Requires K-1",
        ))
        .unwrap();
    nested_sup
        .add_rule(SupersessionRule::new(
            "K-1",
            "K-2",
            d(2023, 1, 1),
            Interchangeability::AdapterKitRequired(PartId::from("SUBKIT-1")),
            "ECO-NEST-2",
            "K-2 requires SUBKIT-1",
        ))
        .unwrap();
    let resolved = nested_sup
        .resolve_chain(&PartId::from("P-A"), Some(d(2026, 6, 15)))
        .expect("nested kit supersession resolves");
    assert_eq!(resolved.current_part, PartId::from("P-B"));
    let kit_ids: Vec<&str> = resolved
        .required_adapter_kits
        .iter()
        .map(|k| k.resolved_kit_part.as_str())
        .collect();
    assert!(
        kit_ids.contains(&"K-2") && kit_ids.contains(&"SUBKIT-1"),
        "must preserve BOTH K-2 and nested SUBKIT-1, got: {kit_ids:?}"
    );

    // (c) `resolve_spare_from_3d_pick_with_fx` (and `catalog.with_fx_table`) converts cross-currency
    //     adapter kit and persists `field.spare_resolved` event cleanly!
    let mut fx_sup = SupersessionMap::new();
    fx_sup
        .add_rule(SupersessionRule::new(
            "SEAL-IP66-V1",
            "SEAL-IP66-V2",
            d(2022, 1, 1),
            Interchangeability::AdapterKitRequired(PartId::from("KIT-SEAL-RING-US")),
            "ECO-FX-RESOLVE",
            "Requires US adapter ring",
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

    let persisted_res = resolve_spare_from_3d_pick_with_fx(
        &mut asset,
        "slip_ring_seal_01",
        &fx_sup,
        &fx_cat,
        d(2026, 6, 15),
        Some(&fx),
        &admin,
        &store,
        "field-test",
    )
    .expect("resolve_spare_from_3d_pick_with_fx succeeds with cross-currency kit");
    assert_eq!(
        persisted_res.quote.subtotal,
        Money::new(dec("119.60"), Currency::EUR)
    );
    assert!(persisted_res.service_event.is_some());

    // Also works via `resolve_spare_from_3d_pick` when `SpareCatalog::with_fx_table` is attached!
    let fx_cat_embedded = fx_cat.with_fx_table(fx);
    let persisted_res2 = resolve_spare_from_3d_pick(
        &mut asset,
        "slip_ring_seal_01",
        &fx_sup,
        &fx_cat_embedded,
        d(2026, 6, 15),
        &admin,
        &store,
        "field-test",
    )
    .expect("resolve_spare_from_3d_pick uses embedded catalog fx_table");
    assert_eq!(
        persisted_res2.quote.subtotal,
        Money::new(dec("119.60"), Currency::EUR)
    );
}

#[test]
fn regression_rt4_p0_05_preview_spare_boundary_date_and_decimal_overflow_return_validation_error() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("field-overflow");

    // 1. NaiveDate::MAX overflows valid_until (+30 days) -> ErpError::Validation, no panic.
    let asset = build_2014_motorized_reel(&store, &admin);
    let mut catalog = SpareCatalog::new();
    catalog.insert(SpareCatalogPrice::new(
        "SEAL-IP66-V1",
        "IP66 Seal",
        Unit::Ea,
        Money::new(dec("40.00"), Currency::EUR),
        3,
    ));
    let date_err = preview_spare_from_3d_pick(
        &asset,
        "slip_ring_seal_01",
        &SupersessionMap::new(),
        &catalog,
        NaiveDate::MAX,
        None,
    )
    .expect_err("NaiveDate::MAX must return Validation error instead of panicking");
    assert!(
        matches!(date_err, ErpError::Validation(_)),
        "expected Validation error for NaiveDate::MAX, got {date_err:?}"
    );

    // 2. AsBuiltComponent qty = Decimal::MAX * unit_price = 100.00 -> ErpError::Validation, no panic.
    let mut big_qty_asset = asset.clone();
    big_qty_asset.as_built_bom = vec![AsBuiltComponent::new(
        "overflow_node",
        vec!["overflow_solid".into()],
        "PART-MAX-QTY",
        "A",
        "Huge Qty Component",
        Qty::new(Decimal::MAX, Unit::Ea),
    )];
    catalog.insert(SpareCatalogPrice::new(
        "PART-MAX-QTY",
        "Huge Qty Part",
        Unit::Ea,
        Money::new(dec("100.00"), Currency::USD),
        2,
    ));
    let mul_err = preview_spare_from_3d_pick(
        &big_qty_asset,
        "overflow_solid",
        &SupersessionMap::new(),
        &catalog,
        d(2026, 6, 15),
        None,
    )
    .expect_err("Decimal::MAX * 100.00 must return Validation error instead of panicking");
    assert!(
        matches!(mul_err, ErpError::Validation(_)),
        "expected Validation error for replacement price overflow, got {mul_err:?}"
    );

    // 3. Adapter kit extended price overflow: replacement price = 1 (ok), kit price = 100 (overflow).
    let mut kit_sup = SupersessionMap::new();
    kit_sup
        .add_rule(SupersessionRule::new(
            "PART-MAX-QTY",
            "PART-MAX-QTY-V2",
            d(2024, 1, 1),
            Interchangeability::AdapterKitRequired(PartId::from("KIT-BIG")),
            "ECO-BIG-KIT",
            "Needs kit",
        ))
        .unwrap();
    catalog.insert(SpareCatalogPrice::new(
        "PART-MAX-QTY-V2",
        "Huge Qty Part V2",
        Unit::Ea,
        Money::new(dec("1.00"), Currency::USD),
        2,
    ));
    catalog.insert(SpareCatalogPrice::new(
        "KIT-BIG",
        "Expensive Adapter Kit",
        Unit::Ea,
        Money::new(dec("100.00"), Currency::USD),
        5,
    ));
    let kit_mul_err = preview_spare_from_3d_pick(
        &big_qty_asset,
        "overflow_solid",
        &kit_sup,
        &catalog,
        d(2026, 6, 15),
        None,
    )
    .expect_err("adapter kit qty*price overflow must return Validation error");
    assert!(
        matches!(kit_mul_err, ErpError::Validation(_)),
        "expected Validation error for kit price overflow, got {kit_mul_err:?}"
    );
}

#[test]
fn regression_rt4_p1_07_non_interchangeable_adapter_kit_blocks_supersession_and_cites_blocking_eco() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("field-kit-block");

    let mut sup = SupersessionMap::new();
    sup.add_rule(SupersessionRule::new(
        "PUMP-V1",
        "PUMP-V2",
        d(2022, 1, 1),
        Interchangeability::AdapterKitRequired(PartId::from("KIT-V1")),
        "ECO-100",
        "Upgrade pump with adapter kit",
    ))
    .unwrap();
    sup.add_rule(SupersessionRule::new(
        "KIT-V1",
        "KIT-V2",
        d(2024, 1, 1),
        Interchangeability::NonInterchangeable,
        "ECO-200",
        "Kit redesign requires manifold re-machining",
    ))
    .unwrap();

    let res = sup
        .resolve_chain(&PartId::from("PUMP-V1"), Some(d(2026, 6, 15)))
        .expect("resolve_chain succeeds with engineering review flag");
    assert_eq!(
        res.current_part,
        PartId::from("PUMP-V1"),
        "must not advance past blocked adapter kit to PUMP-V2"
    );
    assert!(res.requires_engineering_review);
    assert!(
        res.required_adapter_kits.is_empty(),
        "blocked kit must not be added to required_adapter_kits"
    );
    assert_eq!(
        res.blocked_by_rule.as_ref().map(|r| r.eco_id.as_str()),
        Some("ECO-200"),
        "blocked_by_rule must cite the real blocking kit ECO-200"
    );
    assert_eq!(
        res.overall_interchangeability,
        Interchangeability::NonInterchangeable
    );

    // End-to-end 3D pick preview must quote PUMP-V1 (not PUMP-V2 + KIT-V1) and cite ECO-200.
    let mut asset = build_2014_motorized_reel(&store, &admin);
    asset.as_built_bom = vec![AsBuiltComponent::new(
        "pump_node",
        vec!["pump_body_solid".into()],
        "PUMP-V1",
        "A",
        "Hydraulic Pump V1",
        Qty::each(1),
    )];
    let mut catalog = SpareCatalog::new();
    catalog.insert(SpareCatalogPrice::new(
        "PUMP-V1",
        "Hydraulic Pump V1 (Legacy)",
        Unit::Ea,
        Money::new(dec("500.00"), Currency::USD),
        10,
    ));
    catalog.insert(SpareCatalogPrice::new(
        "PUMP-V2",
        "Hydraulic Pump V2",
        Unit::Ea,
        Money::new(dec("650.00"), Currency::USD),
        5,
    ));
    catalog.insert(SpareCatalogPrice::new(
        "KIT-V1",
        "Adapter Kit V1",
        Unit::Ea,
        Money::new(dec("120.00"), Currency::USD),
        4,
    ));

    let pick = preview_spare_from_3d_pick(
        &asset,
        "pump_body_solid",
        &sup,
        &catalog,
        d(2026, 6, 15),
        None,
    )
    .expect("preview succeeds on partial chain PUMP-V1");
    assert_eq!(pick.resolved_part, PartId::from("PUMP-V1"));
    assert!(pick.requires_engineering_review);
    assert!(pick.required_adapter_kits.is_empty());
    assert_eq!(pick.quote.lines.len(), 1);
    assert_eq!(pick.quote.lines[0].part_id, PartId::from("PUMP-V1"));
    assert!(
        pick.compatibility_summary.contains("ECO-200")
            && !pick.compatibility_summary.contains("unknown"),
        "summary must cite ECO-200 and never 'unknown': {}",
        pick.compatibility_summary
    );
}

#[test]
fn regression_rt3_p4_p1_03_role_agent_cannot_persist_field_spare_resolved() {
    use bomcad_erp_core::Role;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("field-seed");
    let mut asset = build_2014_motorized_reel(&store, &admin);
    let history_before = asset.service_history.len();
    let events_before = store.query(&EventFilter::default()).unwrap().len();

    let mut catalog = SpareCatalog::new();
    catalog.insert(SpareCatalogPrice::new(
        "SEAL-IP66-V1",
        "IP66 Seal",
        Unit::Ea,
        Money::new(dec("40.00"), Currency::EUR),
        3,
    ));

    let agent = Actor {
        id: "ai-field-agent".into(),
        display_name: "AI Field Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![asset.company.clone()],
        allowed_plants: vec![asset.plant.clone()],
    };

    let err = resolve_spare_from_3d_pick_with_fx(
        &mut asset,
        "slip_ring_seal_01",
        &SupersessionMap::new(),
        &catalog,
        d(2026, 6, 15),
        None,
        &agent,
        &store,
        "field-test",
    )
    .expect_err("Role::Agent must be blocked from directly persisting field.spare_resolved");
    assert!(
        matches!(err, ErpError::Unauthorized { .. }),
        "expected ErpError::Unauthorized, got {err:?}"
    );
    assert_eq!(asset.service_history.len(), history_before);
    assert_eq!(store.query(&EventFilter::default()).unwrap().len(), events_before);
}

#[test]
fn regression_rt4_p5_p1_04_agent_and_auditor_cannot_register_or_replace_field_assets() {
    use bomcad_erp_core::Role;

    let store = InMemoryEventStore::new();
    let company = CompanyCode::from("DE01");
    let plant = PlantId::from("DE-01");

    let make_input = || RegisterAssetInput {
        asset_id: "AST-GUARD-01".into(),
        serial_no: SerialNo::from("SN-GUARD-2026-01"),
        part_id: PartId::from("REEL-MOT-600A"),
        revision: Revision::from("B"),
        description: "600A Cable Reel".into(),
        company: company.clone(),
        plant: plant.clone(),
        customer_id: CustomerId::from("CUST-DE-01"),
        sales_order_id: Some("SO-2026-01".into()),
        wbs_id: None,
        site_location: SiteLocation {
            site_name: "Hamburg Berth 2".into(),
            street: "Hafenstr 1".into(),
            city: "Hamburg".into(),
            state: "HH".into(),
            country_iso2: "DE".into(),
            postal_code: "20457".into(),
            coordinates: None,
            operating_environment: None,
        },
        ship_date: d(2026, 4, 1),
        warranty_end: d(2028, 4, 1),
        git_commit: "abcdef1234567890abcdef1234567890abcdef12".into(),
        assembly_3d_path: "releases/2026/reel.mesh".into(),
        as_built_bom: vec![AsBuiltComponent::new(
            "reel_assy/brush_01",
            vec!["brush_01".into()],
            "BRUSH-V1",
            "A",
            "Brush Cartridge V1",
            Qty::each(2),
        )],
        certificates: vec![],
    };

    let agent = Actor {
        id: "ai-field-bot".into(),
        display_name: "AI Field Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![company.clone()],
        allowed_plants: vec![plant.clone()],
    };
    let auditor = Actor {
        id: "ext-auditor".into(),
        display_name: "External Auditor".into(),
        roles: vec![Role::Auditor],
        allowed_companies: vec![company.clone()],
        allowed_plants: vec![plant.clone()],
    };
    let agent_auditor = Actor {
        id: "ai-auditor".into(),
        display_name: "AI Auditor".into(),
        roles: vec![Role::Agent, Role::Auditor],
        allowed_companies: vec![company.clone()],
        allowed_plants: vec![plant.clone()],
    };
    let engineer = Actor {
        id: "eng-hamburg".into(),
        display_name: "Field Engineer".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![company.clone()],
        allowed_plants: vec![plant.clone()],
    };

    // 1. Agent-only, Auditor-only, and Agent+Auditor actors MUST be rejected on register() with 0 events persisted.
    for blocked in [&agent, &auditor, &agent_auditor] {
        let err = InstalledAsset::register(make_input(), blocked, &store, "field-test")
            .expect_err("Agent/Auditor-only actor must be rejected on InstalledAsset::register");
        assert!(
            matches!(err, ErpError::Unauthorized { .. }),
            "expected Unauthorized for {}, got {err:?}",
            blocked.id
        );
    }
    assert!(
        store.query(&EventFilter::default()).unwrap().is_empty(),
        "rejected registrations must persist 0 events"
    );

    // 2. Human Engineer succeeds in registering the shipped asset.
    let mut asset = InstalledAsset::register(make_input(), &engineer, &store, "field-test")
        .expect("human Engineer can register shipped asset");
    assert_eq!(store.query(&EventFilter::default()).unwrap().len(), 1);

    // 3. Agent-only, Auditor-only, and Agent+Auditor actors MUST be rejected on record_part_replacement() with 0 events persisted.
    let repl_input = || PartReplacementInput {
        service_id: "SRV-UNAUTH-01".into(),
        service_date: d(2026, 5, 1),
        node_id: "reel_assy/brush_01".into(),
        installed_part_id: PartId::from("BRUSH-V2"),
        installed_revision: Revision::from("B"),
        installed_lot_id: None,
        installed_serial_no: None,
        firmware_version: None,
        notes: "Unauthorized mutation attempt".into(),
    };
    for blocked in [&agent, &auditor, &agent_auditor] {
        let err = asset
            .record_part_replacement(repl_input(), blocked, &store, "field-test")
            .expect_err(
                "Agent/Auditor-only actor must be rejected on InstalledAsset::record_part_replacement",
            );
        assert!(
            matches!(err, ErpError::Unauthorized { .. }),
            "expected Unauthorized for {}, got {err:?}",
            blocked.id
        );
    }
    assert!(asset.service_history.is_empty());
    assert_eq!(asset.as_built_bom[0].part_id, PartId::from("BRUSH-V1"));
    assert_eq!(
        store.query(&EventFilter::default()).unwrap().len(),
        1,
        "rejected replacements must persist 0 additional events"
    );
}

#[test]
fn regression_rt4_p5_p1_05_duplicate_serial_and_cross_company_replay_isolation() {
    use bomcad_erp_core::{EventEnvelope, Role};
    use bomcad_field::ServiceRecord;

    let store = InMemoryEventStore::new();
    let de01 = CompanyCode::from("DE01");
    let de_plant = PlantId::from("DE-01");
    let us01 = CompanyCode::from("US01");
    let us_plant = PlantId::from("US-01");

    let de_eng = Actor {
        id: "eng-de01".into(),
        display_name: "DE01 Engineer".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![de01.clone()],
        allowed_plants: vec![de_plant.clone()],
    };
    let us_eng = Actor {
        id: "eng-us01".into(),
        display_name: "US01 Engineer".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![us01.clone()],
        allowed_plants: vec![us_plant.clone()],
    };

    let make_input = |asset_id: &str, serial: &str, company: &CompanyCode, plant: &PlantId| {
        RegisterAssetInput {
            asset_id: asset_id.into(),
            serial_no: SerialNo::from(serial),
            part_id: PartId::from("REEL-MOT-600A"),
            revision: Revision::from("B"),
            description: "600A Cable Reel".into(),
            company: company.clone(),
            plant: plant.clone(),
            customer_id: CustomerId::from("CUST-PORT"),
            sales_order_id: Some("SO-2026-100".into()),
            wbs_id: None,
            site_location: SiteLocation {
                site_name: "Quay 4".into(),
                street: "Port Way 1".into(),
                city: "Hamburg".into(),
                state: "HH".into(),
                country_iso2: "DE".into(),
                postal_code: "20457".into(),
                coordinates: None,
                operating_environment: None,
            },
            ship_date: d(2026, 4, 1),
            warranty_end: d(2028, 4, 1),
            git_commit: "1111222233334444555566667777888899990000".into(),
            assembly_3d_path: "releases/2026/reel.mesh".into(),
            as_built_bom: vec![AsBuiltComponent::new(
                "reel_assy/brush_01",
                vec!["brush_01".into()],
                "BRUSH-V1",
                "A",
                "Brush Cartridge V1",
                Qty::each(2),
            )],
            certificates: vec![],
        }
    };

    let serial = SerialNo::from("SN-SHARED-2026-01");

    // 1. DE01 legitimately registers SN-SHARED-2026-01 and records a field replacement.
    let mut de_asset = InstalledAsset::register(
        make_input("AST-DE-01", serial.as_str(), &de01, &de_plant),
        &de_eng,
        &store,
        "field-de01",
    )
    .expect("initial DE01 registration succeeds");

    de_asset
        .record_part_replacement(
            PartReplacementInput {
                service_id: "SRV-DE-01".into(),
                service_date: d(2026, 5, 10),
                node_id: "reel_assy/brush_01".into(),
                installed_part_id: PartId::from("BRUSH-V2"),
                installed_revision: Revision::from("B"),
                installed_lot_id: Some(LotId::from("LOT-DE-V2")),
                installed_serial_no: None,
                firmware_version: None,
                notes: "Legitimate DE01 field replacement".into(),
            },
            &de_eng,
            &store,
            "field-de01",
        )
        .expect("DE01 replacement succeeds");

    // 2. Same-company duplicate registration (exact and whitespace-padded) MUST be rejected!
    let dup_same = InstalledAsset::register(
        make_input("AST-DE-DUP", serial.as_str(), &de01, &de_plant),
        &de_eng,
        &store,
        "field-de01",
    )
    .expect_err("same-company duplicate serial_no registration must fail");
    assert!(
        matches!(dup_same, ErpError::Validation(_)),
        "expected Validation on duplicate serial_no, got {dup_same:?}"
    );
    let dup_padded = InstalledAsset::register(
        make_input("AST-DE-PAD", "  SN-SHARED-2026-01  ", &de01, &de_plant),
        &de_eng,
        &store,
        "field-de01",
    )
    .expect_err("whitespace-padded duplicate serial_no registration must fail");
    assert!(matches!(dup_padded, ErpError::Validation(_)));

    // 3. Cross-company duplicate registration (US01 attempting takeover of DE01's serial) MUST be rejected!
    let dup_cross = InstalledAsset::register(
        make_input("AST-US-TAKEOVER", serial.as_str(), &us01, &us_plant),
        &us_eng,
        &store,
        "field-us01",
    )
    .expect_err("cross-company duplicate serial_no registration must fail");
    assert!(
        matches!(dup_cross, ErpError::Validation(_)),
        "expected Validation on cross-company duplicate serial_no, got {dup_cross:?}"
    );
    assert_eq!(
        store.query(&EventFilter::default()).unwrap().len(),
        2,
        "rejected duplicate registrations must not append events"
    );

    // 4. Defense-in-depth: manually inject forged duplicate/cross-company events directly into store
    //    and verify neither replay_from_store nor replay_from_store_for_company can hijack or wipe DE01!
    let mut forged_us_asset = de_asset.clone();
    forged_us_asset.asset_id = "AST-HIJACKED-US".into();
    forged_us_asset.company = us01.clone();
    forged_us_asset.plant = us_plant.clone();
    forged_us_asset.service_history.clear();

    let mut forged_dup_de_asset = de_asset.clone();
    forged_dup_de_asset.asset_id = "AST-WIPED-DE".into();
    forged_dup_de_asset.service_history.clear();

    let forged_us_repl = ServiceRecord {
        service_id: "SRV-US-HIJACK".into(),
        service_date: d(2026, 6, 1),
        technician: "rogue-us01".into(),
        action: ServiceAction::PartReplaced,
        picked_solid_or_part: Some("reel_assy/brush_01".into()),
        node_id: Some("reel_assy/brush_01".into()),
        old_part_id: Some(PartId::from("BRUSH-V2")),
        new_part_id: Some(PartId::from("BRUSH-MALICIOUS")),
        new_revision: Some(Revision::from("Z")),
        installed_lot_id: None,
        installed_serial_no: None,
        firmware_version: None,
        quote_id: None,
        notes: "Cross-company forged part replacement".into(),
    };
    let forged_us_spare = ServiceRecord {
        service_id: "SRV-US-SPARE".into(),
        service_date: d(2026, 6, 2),
        technician: "rogue-us01".into(),
        action: ServiceAction::SpareQuoteGenerated,
        picked_solid_or_part: Some("brush_01".into()),
        node_id: Some("reel_assy/brush_01".into()),
        old_part_id: Some(PartId::from("BRUSH-V2")),
        new_part_id: Some(PartId::from("BRUSH-MALICIOUS")),
        new_revision: None,
        installed_lot_id: None,
        installed_serial_no: None,
        firmware_version: None,
        quote_id: Some("SQ-FORGED".into()),
        notes: "Cross-company forged spare event".into(),
    };

    store
        .append(&[
            EventEnvelope::new(
                us01.clone(),
                Some(us_plant.clone()),
                "rogue-us01",
                "forged-writer",
                "field",
                serial.as_str(),
                "field.asset_registered",
                serde_json::to_value(&forged_us_asset).unwrap(),
            ),
            EventEnvelope::new(
                de01.clone(),
                Some(de_plant.clone()),
                "rogue-de01",
                "forged-writer",
                "field",
                serial.as_str(),
                "field.asset_registered",
                serde_json::to_value(&forged_dup_de_asset).unwrap(),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(us_plant.clone()),
                "rogue-us01",
                "forged-writer",
                "field",
                serial.as_str(),
                "field.part_replaced",
                serde_json::to_value(&forged_us_repl).unwrap(),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(us_plant.clone()),
                "rogue-us01",
                "forged-writer",
                "field",
                serial.as_str(),
                "field.spare_resolved",
                serde_json::to_value(&forged_us_spare).unwrap(),
            ),
        ])
        .unwrap();

    let replayed = InstalledAsset::replay_from_store(&store, &serial)
        .expect("replay_from_store preserves DE01 canonical asset");
    assert_eq!(replayed.company, de01);
    assert_eq!(replayed.asset_id, "AST-DE-01");
    assert_eq!(
        replayed.service_history.len(),
        1,
        "duplicate registration and cross-company events must neither wipe nor pollute service_history"
    );
    assert_eq!(replayed.service_history[0].service_id, "SRV-DE-01");
    assert_eq!(
        replayed.find_components("brush_01")[0].part_id,
        PartId::from("BRUSH-V2"),
        "cross-company field.part_replaced must not mutate DE01 as-built BOM"
    );

    let de_scoped = InstalledAsset::replay_from_store_for_company(&store, &de01, &serial)
        .expect("DE01 company-scoped replay succeeds");
    assert_eq!(de_scoped, Some(replayed));

    let us_scoped = InstalledAsset::replay_from_store_for_company(&store, &us01, &serial)
        .expect("US01 company-scoped replay returns Ok(None)");
    assert!(
        us_scoped.is_none(),
        "US01 must NEVER hijack DE01's serial via forged duplicate field.asset_registered"
    );

    let missing = InstalledAsset::replay_from_store_for_company(
        &store,
        &de01,
        &SerialNo::from("SN-DOES-NOT-EXIST"),
    )
    .unwrap();
    assert!(missing.is_none());
}

