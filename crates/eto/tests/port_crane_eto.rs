use chrono::NaiveDate;
use rust_decimal::Decimal;
use tempfile::TempDir;

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, CustomerId, ErpError, EventFilter, EventStore, FxRate, FxTable,
    InMemoryEventStore, JsonlSqliteStore, LotId, PartId, PartyTaxInfo, PlantId, Qty, Revision,
    Role, StorageLocation, Unit, VendorId, WbsId, accounts,
};
use bomcad_eto::{
    BillingMilestone, BomLineMaturity, BomLineSupersession, CreateEtoProjectInput, EtoProject,
    MilestoneBillingInput, MilestoneStatus, ProgressiveBom, ProgressiveBomLine, ProjectStatus,
    QStockReceiptInput, RevenueRecognitionMode, WbsElement, WbsPhase, WbsStatus, bill_milestone,
    earned_value, freeze_progressive_bom, receive_q_stock_from_po, release_deferred_revenue,
    release_frozen_procurement, release_provisional_procurement,
};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{InventoryClass, LedgerPolicy, PartValuationConfig, StockLedger, ValuationMethod};
use bomcad_procure::{
    PoLine, PriceBreak, PurchaseOrder, PurchasingInfoRecord, SourcingCatalog, Vendor,
};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn seller_us() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "VoltTrack Marine Systems US Inc.".into(),
        tax_id: "47-1234567".into(),
        country_iso2: "US".into(),
        postal_code: "77041".into(),
        state: "TX".into(),
        city: "Houston".into(),
        street: "1200 Port Industrial Pkwy".into(),
        tax_regime: None,
        email: Some("billing@volttrack-us.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn buyer_port() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "Rotterdam Automated Container Terminal B.V.".into(),
        tax_id: "NL812345678B01".into(),
        country_iso2: "NL".into(),
        postal_code: "3199KM".into(),
        state: "ZH".into(),
        city: "Rotterdam".into(),
        street: "Maasvlakte Plaza 10".into(),
        tax_regime: None,
        email: Some("ap@ract-port.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: Some("EXPORT-ZERO-2026".into()),
    }
}

fn build_port_crane_project(store: &dyn EventStore, admin: &Actor) -> EtoProject {
    let root = WbsId::from("WBS-CRANE-2026");
    let wbs_eng = WbsId::from("WBS-CRANE-2026.10");
    let wbs_llp = WbsId::from("WBS-CRANE-2026.20");
    let wbs_fab = WbsId::from("WBS-CRANE-2026.30");
    let wbs_fat = WbsId::from("WBS-CRANE-2026.40");
    let wbs_com = WbsId::from("WBS-CRANE-2026.50");

    let elements = vec![
        WbsElement::new(
            root.clone(),
            None,
            "CRANE-26",
            "STS Port Crane Motorized Cable Reel System",
            WbsPhase::Engineering,
            d(2026, 1, 1),
            d(2026, 10, 31),
            Decimal::ZERO,
        ),
        WbsElement::new(
            wbs_eng.clone(),
            Some(root.clone()),
            "CRANE-26.10",
            "Mechanical & Electrical Engineering",
            WbsPhase::Engineering,
            d(2026, 1, 1),
            d(2026, 3, 1),
            dec("60000"),
        )
        .with_cost_center("CC-ENG"),
        WbsElement::new(
            wbs_llp.clone(),
            Some(root.clone()),
            "CRANE-26.20",
            "Long-Lead Copper, Drive Motor & Slip Ring Procurement",
            WbsPhase::LongLeadProcurement,
            d(2026, 1, 1),
            d(2026, 5, 1),
            dec("200000"),
        )
        .with_cost_center("CC-PROC"),
        WbsElement::new(
            wbs_fab.clone(),
            Some(root.clone()),
            "CRANE-26.30",
            "Drum Fabrication, Welding & Final Assembly",
            WbsPhase::Fabrication,
            d(2026, 4, 1),
            d(2026, 7, 30),
            dec("140000"),
        )
        .with_cost_center("CC-FAB"),
        WbsElement::new(
            wbs_fat.clone(),
            Some(root.clone()),
            "CRANE-26.40",
            "Factory Acceptance Test (Hi-Pot & Full Torque Load)",
            WbsPhase::FactoryAcceptanceTest,
            d(2026, 8, 1),
            d(2026, 8, 31),
            dec("50000"),
        )
        .with_cost_center("CC-QA"),
        WbsElement::new(
            wbs_com.clone(),
            Some(root.clone()),
            "CRANE-26.50",
            "On-Site Port Commissioning & Quay Handover",
            WbsPhase::Commissioning,
            d(2026, 9, 1),
            d(2026, 10, 31),
            dec("50000"),
        )
        .with_cost_center("CC-FIELD"),
    ];

    let mut bom = ProgressiveBom::new("PRJ-CRANE-2026", Revision::from("01-PROV"));
    bom.add_line(
        ProgressiveBomLine::new(
            10,
            "CU-BUS-600A",
            "Electrolytic Copper Busbar Winding 600A",
            wbs_llp.clone(),
            Qty::new(dec("120"), Unit::Kg),
            dec("400"),
            75,
            BomLineMaturity::ProvisionalLongLead,
        )
        .with_vendor("V-COPPER-DE")
        .with_storage_location("Q-PROJ"),
    )
    .unwrap();
    bom.add_line(
        ProgressiveBomLine::new(
            20,
            "MTR-MAR-75KW",
            "75kW Marine IP66 Variable-Torque Reel Drive Motor",
            wbs_llp.clone(),
            Qty::each(2),
            dec("38000"),
            90,
            BomLineMaturity::ProvisionalLongLead,
        )
        .with_vendor("V-DRIVES-DE")
        .with_storage_location("Q-PROJ"),
    )
    .unwrap();
    bom.add_line(
        ProgressiveBomLine::new(
            30,
            "SLIP-12R-600A",
            "12-Ring 600A High-Voltage Marine Slip Ring Assembly",
            wbs_llp.clone(),
            Qty::each(1),
            dec("42000"),
            85,
            BomLineMaturity::ProvisionalLongLead,
        )
        .with_vendor("V-SLIPRING-US")
        .with_storage_location("Q-PROJ"),
    )
    .unwrap();
    // Un-frozen brackets MUST be held back from provisional purchasing!
    bom.add_line(
        ProgressiveBomLine::new(
            40,
            "BRKT-CANT-PROV",
            "Cantilever Mount Bracket (Preliminary Weldment)",
            wbs_fab.clone(),
            Qty::each(4),
            dec("2500"),
            20,
            BomLineMaturity::DraftEngineering,
        )
        .with_vendor("V-FAB-US")
        .with_storage_location("Q-PROJ"),
    )
    .unwrap();
    bom.add_line(
        ProgressiveBomLine::new(
            50,
            "HOOD-SS316-PROV",
            "316L Stainless Weather Hood (Pending Clearances)",
            wbs_fab.clone(),
            Qty::each(1),
            dec("6000"),
            25,
            BomLineMaturity::DraftEngineering,
        )
        .with_vendor("V-FAB-US")
        .with_storage_location("Q-PROJ"),
    )
    .unwrap();

    // Contract value = $650,000; planned budget = $500,000 -> baseline margin 23.08%
    let milestones = vec![
        BillingMilestone::new(
            "MS-01-ADV",
            wbs_eng,
            "30% Contract Award & Engineering Freeze Deposit",
            dec("30"),
            dec("195000"),
            d(2026, 3, 1),
            RevenueRecognitionMode::DeferredBilling,
        ),
        BillingMilestone::new(
            "MS-02-FAT",
            wbs_fat,
            "40% Factory Acceptance Test Sign-Off",
            dec("40"),
            dec("260000"),
            d(2026, 8, 31),
            RevenueRecognitionMode::BillAndReleaseDeferred,
        ),
        BillingMilestone::new(
            "MS-03-COM",
            wbs_com,
            "30% Quay Commissioning & Final Acceptance",
            dec("30"),
            dec("195000"),
            d(2026, 10, 31),
            RevenueRecognitionMode::DirectRevenue,
        ),
    ];

    EtoProject::create(
        CreateEtoProjectInput {
            id: "PRJ-CRANE-2026".into(),
            root_wbs: root,
            name: "STS Port Crane Motorized Cable Reel System".into(),
            company: CompanyCode::from("US01"),
            plant: PlantId::from("US-01"),
            customer_id: CustomerId::from("CUST-ROTTERDAM"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            contract_value: dec("650000"),
            planned_start: d(2026, 1, 1),
            planned_finish: d(2026, 10, 31),
            elements,
            milestones,
            progressive_bom: bom,
            git_commit: None,
        },
        admin,
        store,
        "eto-test",
    )
    .unwrap()
}

fn build_sourcing_catalog(store: &dyn EventStore, admin: &Actor) -> SourcingCatalog {
    let mut cat = SourcingCatalog::new();
    let co = CompanyCode::from("US01");
    let pl = Some(PlantId::from("US-01"));

    for (id, name, country) in [
        ("V-COPPER-DE", "Nordic Marine Copper GmbH", "DE"),
        ("V-DRIVES-DE", "HanseDrive Marine GmbH", "DE"),
        ("V-SLIPRING-US", "Gulf Coast Slip Rings Inc.", "US"),
        ("V-FAB-US", "Houston Heavy Steelworks", "US"),
    ] {
        cat.upsert_vendor(
            Vendor {
                id: VendorId::from(id),
                name: name.into(),
                country: country.into(),
                tax_id: None,
                default_currency: Currency::USD,
                payment_terms: "NET45".into(),
                preferred_rank: 1,
                active: true,
                email: None,
                notes: None,
            },
            &co,
            pl.clone(),
            admin,
            store,
            "eto-test",
        )
        .unwrap();
    }

    // Negotiated copper break at >= 100 kg: $375/kg (saves vs $400/kg estimate!)
    cat.upsert_pir(
        PurchasingInfoRecord {
            id: "PIR-CU-600A".into(),
            vendor_id: VendorId::from("V-COPPER-DE"),
            part_id: PartId::from("CU-BUS-600A"),
            vendor_part_number: Some("AUR-600A-CU".into()),
            unit: Unit::Kg,
            currency: Currency::USD,
            price_breaks: vec![
                PriceBreak {
                    min_qty: dec("1"),
                    unit_price: dec("410"),
                },
                PriceBreak {
                    min_qty: dec("100"),
                    unit_price: dec("375"),
                },
            ],
            pack_size: dec("10"),
            moq: dec("50"),
            lead_days: 70,
            preferred_rank: 1,
            country: "DE".into(),
            tax_id: None,
            valid_from: Some(d(2026, 1, 1)),
            valid_to: Some(d(2026, 12, 31)),
            active: true,
        },
        &co,
        pl.clone(),
        admin,
        store,
        "eto-test",
    )
    .unwrap();

    cat
}

#[test]
fn port_crane_eto_full_lifecycle_q_stock_bom_freeze_billing_and_evm() {
    let tmp = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(tmp.path()).unwrap();
    let admin = Actor::system_admin("pm-harborlift");
    let finance = FinanceEngine::new("eto-fin");

    let mut project = build_port_crane_project(&store, &admin);
    let sourcing = build_sourcing_catalog(&store, &admin);

    let root_wbs = WbsId::from("WBS-CRANE-2026");
    let wbs_eng = WbsId::from("WBS-CRANE-2026.10");
    let wbs_llp = WbsId::from("WBS-CRANE-2026.20");
    let wbs_fab = WbsId::from("WBS-CRANE-2026.30");
    let wbs_fat = WbsId::from("WBS-CRANE-2026.40");
    let wbs_com = WbsId::from("WBS-CRANE-2026.50");

    // Verify hierarchical WBS tree rollups.
    assert_eq!(project.children_of(&root_wbs).len(), 5);
    assert_eq!(project.rollup_planned_budget(&root_wbs), dec("500000"));

    // 1. Provisional long-lead release (months before bracket CAD freezes!).
    let rel = release_provisional_procurement(
        &mut project,
        Some(&sourcing),
        None,
        d(2026, 1, 10),
        "PO-CRANE-LL",
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();

    // Only the 3 ProvisionalLongLead items released; brackets (40, 50) held back!
    assert_eq!(rel.requisitions.len(), 3);
    assert_eq!(rel.held_engineering_lines, vec![40, 50]);
    assert_eq!(rel.purchase_orders.len(), 3);
    // Copper: 120 kg * $375 (PIR break!) = $45,000; Motors: 2 * $38,000 = $76,000; Slip Ring: $42,000 -> $163,000
    assert_eq!(rel.committed_total.amount, dec("163000"));
    assert_eq!(project.elements[&wbs_llp].committed_po_cost, dec("163000"));
    assert_eq!(project.elements[&wbs_fab].committed_po_cost, Decimal::ZERO);
    assert!(project.progressive_bom.line(40).unwrap().released_po_id.is_none());
    assert!(project.progressive_bom.line(50).unwrap().released_po_id.is_none());

    // 2. Approve all 3 long-lead POs & receive goods into project-dedicated Q-Stock (1330).
    let mut policy = LedgerPolicy::new(Currency::USD).with_writer("eto-ledger");
    policy.register_part(PartValuationConfig::new(
        "CU-BUS-600A",
        Unit::Kg,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "MTR-MAR-75KW",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "SLIP-12R-600A",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));

    let mut pos = rel.purchase_orders;
    for (idx, po) in pos.iter_mut().enumerate() {
        po.approve(&admin, &store, "eto-test").unwrap();
        let line_qty = po.lines[0].ordered_qty;
        let outcome = receive_q_stock_from_po(
            &mut project,
            po,
            QStockReceiptInput {
                gr_id: format!("GR-CRANE-LL-{}", idx + 1),
                po_line_no: 1,
                quantity: line_qty,
                receipt_date: d(2026, 3, 25),
                storage_location: Some(StorageLocation::from("Q-PROJ")),
                lot_id: Some(LotId::from(format!("LOT-CRANE-{}", idx + 1))),
                serial_no: None,
                delivery_note: Some("Marine Crate".into()),
            },
            &policy,
            &admin,
            &store,
            "eto-test",
        )
        .unwrap();
        assert_eq!(outcome.wbs_id, wbs_llp);
    }

    // Verify Q-Stock (1330) subledger & GL reconciliation to exact 0.00!
    let ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    let recon = ledger.reconcile();
    assert!(recon.is_reconciled, "diff={}", recon.difference);
    assert_eq!(recon.gl_q_stock_1330, dec("163000"));
    assert_eq!(recon.gl_raw_1300, Decimal::ZERO);
    assert_eq!(ledger.q_stock_for_wbs(&wbs_llp).len(), 3);

    // FinanceEngine WBS margin report sees exact $163,000 in Q-stock!
    let wbs_fin = finance
        .wbs_project_margin(&store, &CompanyCode::from("US01"), &wbs_llp)
        .unwrap();
    assert_eq!(wbs_fin.q_stock_balance, dec("163000"));
    assert_eq!(project.elements[&wbs_llp].committed_po_cost, Decimal::ZERO);
    assert_eq!(project.elements[&wbs_llp].actual_cost, dec("163000"));

    // 3. Engineering completes & Progressive BOM freezes with Git commit pin!
    // Line 40 provisional bracket is superseded by final machined bracket (line 45).
    let freeze = freeze_progressive_bom(
        &mut project,
        Revision::from("A"),
        "9f8e7d6c5b4a3210fedcba9876543210abcdef12",
        None,
        &[BomLineSupersession {
            old_line_no: 40,
            replacement_line: ProgressiveBomLine::new(
                45,
                "BRKT-CANT-CNC-REV-A",
                "CNC-Machined Cantilever Bracket Rev A (FEA Verified)",
                wbs_fab.clone(),
                Qty::each(4),
                dec("2800"),
                18,
                BomLineMaturity::EngineeredFrozen,
            )
            .with_vendor("V-FAB-US")
            .with_storage_location("Q-PROJ"),
        }],
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();

    assert_eq!(freeze.superseded_line_nos, vec![40]);
    assert_eq!(
        project.progressive_bom.line(40).unwrap().maturity,
        BomLineMaturity::Superseded
    );
    assert_eq!(
        project.progressive_bom.line(40).unwrap().superseded_by_line,
        Some(45)
    );
    assert!(project.progressive_bom.is_fully_frozen());
    assert_eq!(
        freeze.wbs_event.git_commit.as_deref(),
        Some("9f8e7d6c5b4a3210fedcba9876543210abcdef12")
    );

    // Now release the newly frozen brackets & hood (lines 45 and 50)!
    let fab_rel = release_frozen_procurement(
        &mut project,
        Some(&sourcing),
        None,
        d(2026, 3, 28),
        "PO-CRANE-FAB",
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();
    assert_eq!(fab_rel.requisitions.len(), 2);
    // 4 * $2,800 + 1 * $6,000 = $17,200 committed on fabrication WBS
    assert_eq!(fab_rel.committed_total.amount, dec("17200"));
    assert_eq!(project.elements[&wbs_fab].committed_po_cost, dec("17200"));

    // 4. Record engineering progress & cost, then bill Milestone 1 (30% Deferred Advance).
    project
        .update_wbs_progress(
            &wbs_eng,
            dec("100"),
            WbsStatus::Completed,
            d(2026, 3, 1),
            &admin,
            &store,
            "eto-test",
        )
        .unwrap();
    project
        .record_actual_cost(
            &wbs_eng,
            dec("55000"),
            "ENG-TIMESHEETS-Q1",
            d(2026, 3, 1),
            &admin,
            &store,
            "eto-test",
        )
        .unwrap();
    project
        .update_wbs_progress(
            &wbs_llp,
            dec("100"),
            WbsStatus::Completed,
            d(2026, 3, 25),
            &admin,
            &store,
            "eto-test",
        )
        .unwrap();

    // Mid-project EVM check as of 2026-04-01:
    // BAC = 500,000
    // PV as of 2026-04-01:
    //   wbs_eng (Jan 1..Mar 1): 100% -> 60,000
    //   wbs_llp (Jan 1..May 1 = 120 days; Apr 1 = 90 days): 200,000 * 90 / 120 = 150,000
    //   wbs_fab (starts Apr 1): 0
    //   wbs_fat / wbs_com: 0
    //   Total PV = 210,000
    // EV = 60,000 (100% eng) + 200,000 (100% llp) = 260,000 (52.00% complete)
    // AC = 55,000 + 163,000 = 218,000
    // CPI = 260,000 / 218,000 = 1.1927 (favorable: under budget!)
    // SPI = 260,000 / 210,000 = 1.2381 (ahead of schedule!)
    // EAC = 500,000 * 218,000 / 260,000 = 419,230.77
    // Forecast margin = 650,000 - 419,230.77 = 230,769.23 -> 35.50%
    let mid_evm = earned_value(&project, d(2026, 4, 1));
    assert_eq!(mid_evm.planned_budget, dec("500000.00"));
    assert_eq!(mid_evm.planned_value, dec("210000.00"));
    assert_eq!(mid_evm.earned_value, dec("260000.00"));
    assert_eq!(mid_evm.actual_cost, dec("218000.00"));
    assert_eq!(mid_evm.committed_po_cost, dec("17200.00"));
    assert_eq!(mid_evm.percent_complete, dec("52.00"));
    assert_eq!(mid_evm.cpi, Some(dec("1.1927")));
    assert_eq!(mid_evm.spi, Some(dec("1.2381")));
    assert_eq!(mid_evm.eac, dec("419230.77"));
    assert_eq!(mid_evm.margin_pct, Some(dec("35.50")));

    // Bill Milestone 1 -> Deferred Revenue (2400).
    let ms1 = bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-01-ADV".into(),
            invoice_id: "INV-CRANE-001".into(),
            series: "ETO".into(),
            folio: "001".into(),
            billing_date: d(2026, 3, 5),
            due_date: d(2026, 4, 4),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "WIRE".into(),
            payment_form: "30".into(),
            buyer_reference: Some("PO-RACT-8841".into()),
            commodity_code: Some("84261900".into()),
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: None,
        },
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();
    assert_eq!(ms1.invoice.wbs_id, Some(wbs_eng.clone()));
    assert_eq!(ms1.invoice.grand_total, dec("195000.00"));
    ms1.journal_entry.validate_balanced().unwrap();
    assert!(ms1
        .journal_entry
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::DEFERRED_REVENUE && l.credit == dec("195000.00")));

    // 5. Complete Fabrication, FAT, and Commissioning; bill MS-02 (releasing $195k deferred) & MS-03.
    project
        .record_actual_cost(&wbs_fab, dec("135000"), "WO-FAB-CRANE", d(2026, 7, 20), &admin, &store, "eto-test")
        .unwrap();
    project
        .update_wbs_progress(&wbs_fab, dec("100"), WbsStatus::Completed, d(2026, 7, 25), &admin, &store, "eto-test")
        .unwrap();
    project
        .record_actual_cost(&wbs_fat, dec("48000"), "FAT-LOAD-TEST", d(2026, 8, 25), &admin, &store, "eto-test")
        .unwrap();
    project
        .update_wbs_progress(&wbs_fat, dec("100"), WbsStatus::Completed, d(2026, 8, 28), &admin, &store, "eto-test")
        .unwrap();

    let ms2 = bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-02-FAT".into(),
            invoice_id: "INV-CRANE-002".into(),
            series: "ETO".into(),
            folio: "002".into(),
            billing_date: d(2026, 8, 31),
            due_date: d(2026, 9, 30),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "WIRE".into(),
            payment_form: "30".into(),
            buyer_reference: Some("PO-RACT-8841".into()),
            commodity_code: Some("84261900".into()),
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: Some(dec("195000")),
        },
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();
    assert!(ms2.deferred_release_posting.is_some());
    assert_eq!(ms2.invoice.wbs_id, Some(wbs_fat.clone()));

    project
        .record_actual_cost(&wbs_com, dec("49000"), "FIELD-COMMISSION", d(2026, 10, 20), &admin, &store, "eto-test")
        .unwrap();
    project
        .update_wbs_progress(&wbs_com, dec("100"), WbsStatus::Completed, d(2026, 10, 28), &admin, &store, "eto-test")
        .unwrap();

    let ms3 = bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-03-COM".into(),
            invoice_id: "INV-CRANE-003".into(),
            series: "ETO".into(),
            folio: "003".into(),
            billing_date: d(2026, 10, 31),
            due_date: d(2026, 11, 30),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "WIRE".into(),
            payment_form: "30".into(),
            buyer_reference: Some("PO-RACT-8841".into()),
            commodity_code: Some("84261900".into()),
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: None,
        },
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();
    assert_eq!(ms3.invoice.wbs_id, Some(wbs_com.clone()));

    // Final EVM check as of 2026-10-31:
    // Total AC = 55k + 163k + 135k + 48k + 49k = $450,000 vs $500,000 budget!
    // CPI = 500,000 / 450,000 = 1.1111, SPI = 1.0000, EAC = 450,000.00
    // Billed revenue = $650,000, Deferred revenue = $0
    // Margin = (650,000 - 450,000) / 650,000 = 30.77%
    let final_evm = project.earned_value(d(2026, 10, 31));
    assert_eq!(final_evm.percent_complete, dec("100.00"));
    assert_eq!(final_evm.actual_cost, dec("450000.00"));
    assert_eq!(final_evm.billed_revenue, dec("650000.00"));
    assert_eq!(final_evm.deferred_revenue, dec("0.00"));
    assert_eq!(final_evm.cpi, Some(dec("1.1111")));
    assert_eq!(final_evm.spi, Some(dec("1.0000")));
    assert_eq!(final_evm.eac, dec("450000.00"));
    assert_eq!(final_evm.margin_pct, Some(dec("30.77")));
    assert_eq!(final_evm.realized_margin_pct, Some(dec("30.77")));

    // Verify GL Trial Balance, Balance Sheet, Income Statement, and 2400 = 0.00!
    let tb = finance
        .trial_balance(&store, &CompanyCode::from("US01"), d(2026, 12, 31))
        .unwrap();
    assert!(tb.is_balanced);
    assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), dec("650000.00"));
    assert_eq!(tb.account_debit_minus_credit(accounts::ETO_PROJECT_REVENUE), dec("-650000.00"));
    assert_eq!(tb.account_debit_minus_credit(accounts::DEFERRED_REVENUE), Decimal::ZERO);

    let bs = finance
        .balance_sheet(&store, &CompanyCode::from("US01"), d(2026, 12, 31))
        .unwrap();
    assert!(bs.is_balanced);

    // Close project and verify deterministic EventStore replay matches live state!
    project
        .close(d(2026, 11, 5), &admin, &store, "eto-test")
        .unwrap();
    assert_eq!(project.status, ProjectStatus::Closed);

    let replayed = EtoProject::replay_from_store(&store, &root_wbs).unwrap();
    assert_eq!(replayed.status, ProjectStatus::Closed);
    assert_eq!(replayed.git_commit, project.git_commit);
    assert!(replayed.progressive_bom.is_fully_frozen());
    assert_eq!(replayed.earned_value(d(2026, 10, 31)), final_evm);
    assert!(replayed
        .milestones
        .iter()
        .all(|m| m.status == MilestoneStatus::Billed));

    let wbs_events = store
        .query(&EventFilter {
            aggregate_type: Some("wbs".into()),
            aggregate_id: Some(root_wbs.as_str().into()),
            ..Default::default()
        })
        .unwrap();
    assert!(wbs_events.iter().any(|e| e.event_type == "wbs.created"));
    assert!(wbs_events
        .iter()
        .any(|e| e.event_type == "wbs.provisional_bom_released"));
    assert!(wbs_events.iter().any(|e| e.event_type == "wbs.bom_frozen"));
    assert!(wbs_events
        .iter()
        .any(|e| e.event_type == "wbs.milestone_billed"));
    assert!(wbs_events.iter().any(|e| e.event_type == "wbs.closed"));
}

#[test]
fn eto_rbac_deferred_release_and_validation_guards() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let buyer_only = Actor {
        id: "buyer-1".into(),
        display_name: "Buyer".into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![CompanyCode::from("US01")],
        allowed_plants: vec![PlantId::from("US-01")],
    };
    let finance = FinanceEngine::new("eto-fin");

    let mut project = build_port_crane_project(&store, &admin);
    let wbs_eng = WbsId::from("WBS-CRANE-2026.10");

    // Buyer lacks ApproveEco -> cannot freeze progressive BOM.
    assert!(freeze_progressive_bom(
        &mut project,
        Revision::from("A"),
        "abc1234",
        None,
        &[],
        &buyer_only,
        &store,
        "eto-test",
    )
    .is_err());

    // Bill deferred milestone, then release standalone deferred revenue, and verify close guard.
    bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-01-ADV".into(),
            invoice_id: "INV-ADV-01".into(),
            series: "ETO".into(),
            folio: "101".into(),
            billing_date: d(2026, 3, 5),
            due_date: d(2026, 4, 4),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "WIRE".into(),
            payment_form: "30".into(),
            buyer_reference: None,
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: None,
        },
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();

    // Double-billing same milestone is rejected.
    assert!(bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-01-ADV".into(),
            invoice_id: "INV-ADV-01-DUP".into(),
            series: "ETO".into(),
            folio: "102".into(),
            billing_date: d(2026, 3, 6),
            due_date: d(2026, 4, 5),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "WIRE".into(),
            payment_form: "30".into(),
            buyer_reference: None,
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: None,
        },
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .is_err());

    // Cannot close while milestones remain unbilled.
    assert!(project.close(d(2026, 4, 1), &admin, &store, "eto-test").is_err());

    // Standalone release of $195,000 deferred revenue -> DR 2400 / CR 4100.
    let (posted, _ev) = release_deferred_revenue(
        &mut project,
        &wbs_eng,
        dec("195000"),
        d(2026, 5, 1),
        "DELIVERABLE-ACCEPT-01",
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();
    posted.entry.validate_balanced().unwrap();
    assert_eq!(project.elements[&wbs_eng].deferred_revenue_balance, Decimal::ZERO);
    assert_eq!(project.elements[&wbs_eng].billed_revenue, dec("195000.00"));

    // Replay restores standalone deferred release cleanly.
    let replayed = EtoProject::replay_from_store(&store, &project.root_wbs).unwrap();
    assert_eq!(replayed.elements[&wbs_eng].deferred_revenue_balance, Decimal::ZERO);
    assert_eq!(replayed.elements[&wbs_eng].billed_revenue, dec("195000.00"));
}

#[test]
fn eto_overrun_evm_and_wbs_tree_cycle_rejection() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");

    // 1. Disconnected / cyclic WBS tree must fail validation.
    let bad = EtoProject::create(
        CreateEtoProjectInput {
            id: "PRJ-BAD".into(),
            root_wbs: WbsId::from("WBS-ROOT"),
            name: "Bad Tree".into(),
            company: CompanyCode::from("DE01"),
            plant: PlantId::from("DE-01"),
            customer_id: CustomerId::from("C1"),
            currency: Currency::EUR,
            functional_currency: Currency::EUR,
            fx_rate_to_functional: Decimal::ONE,
            contract_value: dec("100000"),
            planned_start: d(2026, 1, 1),
            planned_finish: d(2026, 6, 30),
            elements: vec![
                WbsElement::new(
                    "WBS-ROOT",
                    None,
                    "R",
                    "Root",
                    WbsPhase::Engineering,
                    d(2026, 1, 1),
                    d(2026, 6, 30),
                    Decimal::ZERO,
                ),
                WbsElement::new(
                    "WBS-A",
                    Some(WbsId::from("WBS-B")),
                    "A",
                    "A",
                    WbsPhase::Fabrication,
                    d(2026, 1, 1),
                    d(2026, 3, 31),
                    dec("50000"),
                ),
                WbsElement::new(
                    "WBS-B",
                    Some(WbsId::from("WBS-A")),
                    "B",
                    "B",
                    WbsPhase::Commissioning,
                    d(2026, 4, 1),
                    d(2026, 6, 30),
                    dec("50000"),
                ),
            ],
            milestones: vec![],
            progressive_bom: ProgressiveBom::new("PRJ-BAD", Revision::from("01")),
            git_commit: None,
        },
        &admin,
        &store,
        "eto-test",
    );
    assert!(bad.is_err());

    // 2. Cost overrun + schedule slip scenario: CPI < 1, SPI < 1, EAC > BAC.
    let mut project = build_port_crane_project(&store, &admin);
    let wbs_eng = WbsId::from("WBS-CRANE-2026.10");
    // Engineering is only 50% done on 2026-03-01 (when PV = 60,000), but already spent 45,000!
    project
        .update_wbs_progress(
            &wbs_eng,
            dec("50"),
            WbsStatus::InProgress,
            d(2026, 3, 1),
            &admin,
            &store,
            "eto-test",
        )
        .unwrap();
    project
        .record_actual_cost(
            &wbs_eng,
            dec("45000"),
            "REWORK-ENG",
            d(2026, 3, 1),
            &admin,
            &store,
            "eto-test",
        )
        .unwrap();

    // As of 2026-03-01:
    // wbs_eng PV = 60,000; wbs_llp (Jan 1..May 1 = 120 days; Mar 1 = 59 days): 200,000 * 59 / 120 = 98,333.33
    // EV = 30,000; AC = 45,000 => CPI = 0.6667, SPI < 1, EAC = 500,000 * 45,000 / 30,000 = 750,000.00!
    // Forecast margin = 650,000 - 750,000 = -100,000.00 (-15.38% loss warning!).
    let evm = project.earned_value(d(2026, 3, 1));
    assert_eq!(evm.earned_value, dec("30000.00"));
    assert_eq!(evm.cpi, Some(dec("0.6667")));
    assert!(evm.spi.unwrap() < Decimal::ONE);
    assert_eq!(evm.eac, dec("750000.00"));
    assert_eq!(evm.forecast_margin, dec("-100000.00"));
    assert_eq!(evm.margin_pct, Some(dec("-15.38")));
}

#[test]
fn rt1_p1_08_q_stock_currency_conversion_and_deferred_revenue_fx_release() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("admin");
    let finance = FinanceEngine::new("eto-fin-fx");
    let us01 = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let root_wbs = WbsId::from("WBS-FX-2026");

    // EUR-denominated ETO project inside a USD functional-currency company (US01).
    let mut project = EtoProject::create(
        CreateEtoProjectInput {
            id: "PRJ-FX-01".into(),
            root_wbs: root_wbs.clone(),
            name: "EUR Crane Project in USD Company".into(),
            company: us01.clone(),
            plant: plant.clone(),
            customer_id: CustomerId::from("CUST-EU-01"),
            currency: Currency::EUR,
            functional_currency: Currency::USD,
            fx_rate_to_functional: dec("1.08"),
            contract_value: dec("200000.00"),
            planned_start: d(2026, 1, 1),
            planned_finish: d(2026, 12, 31),
            elements: vec![WbsElement::new(
                root_wbs.clone(),
                None,
                "00",
                "Root Crane Scope",
                WbsPhase::Fabrication,
                d(2026, 1, 1),
                d(2026, 12, 31),
                dec("120000.00"),
            )],
            milestones: vec![
                BillingMilestone::new(
                    "MS-DEF",
                    root_wbs.clone(),
                    "Advance Deferred Billing",
                    dec("50"),
                    dec("100000.00"),
                    d(2026, 2, 1),
                    RevenueRecognitionMode::DeferredBilling,
                ),
                BillingMilestone::new(
                    "MS-REL",
                    root_wbs.clone(),
                    "Delivery + Full Deferred Release",
                    dec("50"),
                    dec("100000.00"),
                    d(2026, 6, 1),
                    RevenueRecognitionMode::BillAndReleaseDeferred,
                ),
            ],
            progressive_bom: ProgressiveBom::new("PRJ-FX-01", Revision::from("A")),
            git_commit: None,
        },
        &admin,
        &store,
        "eto-fx-test",
    )
    .unwrap();

    // 1) Receiving a 20,000 MXN PO into a EUR project WITHOUT an MXN->EUR rate MUST fail
    //    (never mixing raw 20,000 MXN into EUR actual_cost!).
    let mut po_mxn = PurchaseOrder::draft(
        "PO-MXN-01",
        us01.clone(),
        plant.clone(),
        VendorId::from("V-MX-01"),
        Currency::MXN,
        Currency::USD,
        dec("0.05"), // 20,000 MXN = $1,000 USD
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("BRACKET-MX"),
            description: "Stamped bracket".into(),
            ordered_qty: dec("100"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("200.00"), // 20,000 MXN total
            weight_kg_per_unit: None,
            wbs_id: Some(root_wbs.clone()),
            expected_delivery: Some(d(2026, 3, 1)),
        }],
        &admin,
        &store,
        "eto-fx-test",
    )
    .unwrap();
    po_mxn.approve(&admin, &store, "eto-fx-test").unwrap();

    let mut policy_no_fx = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_writer("eto-fx-ledger");
    policy_no_fx.register_part(PartValuationConfig::new(
        "BRACKET-MX",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    let err = receive_q_stock_from_po(
        &mut project,
        &mut po_mxn,
        QStockReceiptInput {
            gr_id: "GR-MXN-ERR".into(),
            po_line_no: 1,
            quantity: dec("100"),
            receipt_date: d(2026, 2, 15),
            delivery_note: Some("DN-1".into()),
            lot_id: None,
            serial_no: None,
            storage_location: Some(StorageLocation::from("Q-PROJ")),
        },
        &policy_no_fx,
        &admin,
        &store,
        "eto-fx-test",
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            ErpError::CurrencyMismatch {
                expected: Currency::EUR,
                actual: Currency::MXN
            }
        ),
        "expected CurrencyMismatch(EUR vs MXN), got {err:?}"
    );
    assert_eq!(project.elements[&root_wbs].actual_cost, Decimal::ZERO);

    // With MXN->EUR FX rate configured (1 MXN = 0.045 EUR => 20,000 MXN = 900.00 EUR),
    // receive_q_stock_from_po converts into project currency (EUR) instead of adding raw 20,000.
    let mut fx = FxTable::new();
    fx.insert(FxRate {
        from: Currency::MXN,
        to: Currency::EUR,
        as_of: d(2026, 1, 1),
        rate: dec("0.045"),
        source: "test".into(),
    })
    .unwrap();
    let mut policy_with_fx = policy_no_fx;
    policy_with_fx.fx_table = fx;
    receive_q_stock_from_po(
        &mut project,
        &mut po_mxn,
        QStockReceiptInput {
            gr_id: "GR-MXN-OK".into(),
            po_line_no: 1,
            quantity: dec("100"),
            receipt_date: d(2026, 2, 15),
            delivery_note: Some("DN-1".into()),
            lot_id: None,
            serial_no: None,
            storage_location: Some(StorageLocation::from("Q-PROJ")),
        },
        &policy_with_fx,
        &admin,
        &store,
        "eto-fx-test",
    )
    .unwrap();
    assert_eq!(project.elements[&root_wbs].actual_cost, dec("900.00"));

    // 2) Bill 100,000 EUR DeferredBilling milestone @ fx=1.08 -> CR 2400 = $108,000 USD.
    bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-DEF".into(),
            invoice_id: "INV-FX-DEF-1".into(),
            series: "ETO".into(),
            folio: "201".into(),
            billing_date: d(2026, 2, 1),
            due_date: d(2026, 3, 3),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "WIRE".into(),
            payment_form: "30".into(),
            buyer_reference: None,
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: Some(dec("1.08")),
            deferred_release_amount: None,
        },
        &finance,
        &admin,
        &store,
        "eto-fx-test",
    )
    .unwrap();
    assert_eq!(project.elements[&root_wbs].deferred_revenue_balance, dec("100000.00"));
    assert_eq!(
        project.elements[&root_wbs].deferred_revenue_functional_balance,
        dec("108000.00")
    );

    // Replay mid-flight and confirm functional deferred balance survives EventStore replay.
    let mut replayed_mid = EtoProject::replay_from_store_for_company(&store, &us01, &root_wbs).unwrap();
    assert_eq!(
        replayed_mid.elements[&root_wbs].deferred_revenue_functional_balance,
        dec("108000.00")
    );

    // Release 100,000 EUR via BillAndReleaseDeferred @ fx=1.15 -> must release 2400 at historical $108,000 USD!
    bill_milestone(
        &mut replayed_mid,
        MilestoneBillingInput {
            milestone_id: "MS-REL".into(),
            invoice_id: "INV-FX-REL-2".into(),
            series: "ETO".into(),
            folio: "202".into(),
            billing_date: d(2026, 6, 1),
            due_date: d(2026, 7, 1),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "WIRE".into(),
            payment_form: "30".into(),
            buyer_reference: None,
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: Some(dec("1.15")),
            deferred_release_amount: Some(dec("100000.00")),
        },
        &finance,
        &admin,
        &store,
        "eto-fx-test",
    )
    .unwrap();

    assert_eq!(replayed_mid.elements[&root_wbs].deferred_revenue_balance, Decimal::ZERO);
    assert_eq!(
        replayed_mid.elements[&root_wbs].deferred_revenue_functional_balance,
        Decimal::ZERO
    );

    // GL 2400 DEFERRED_REVENUE MUST be exact $0.00 USD (not -$7,000.00 stranded)!
    let tb = finance
        .trial_balance(&store, &us01, d(2026, 12, 31))
        .unwrap();
    assert!(tb.is_balanced);
    assert_eq!(
        tb.account_debit_minus_credit(accounts::DEFERRED_REVENUE),
        Decimal::ZERO
    );
    // Total ETO Project Revenue = $115,000 (direct milestone @ 1.15) + $108,000 (historical deferred release) = $223,000.
    assert_eq!(
        tb.account_debit_minus_credit(accounts::ETO_PROJECT_REVENUE),
        dec("-223000.00")
    );
}

#[test]
fn rt1_p2_p0_04_receive_q_stock_from_po_is_atomic_on_closed_period_and_duplicate_serial() {
    use bomcad_erp_core::{FiscalPeriod, SerialNo};
    use bomcad_procure::PoStatus;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("eto-admin");
    let finance = FinanceEngine::new("eto-atomic-fin");
    let us01 = CompanyCode::from("US01");
    let plant = PlantId::from("US-01");
    let root_wbs = WbsId::from("WBS-ATOMIC-01");

    let mut project = EtoProject::create(
        CreateEtoProjectInput {
            id: "PRJ-ATOMIC-01".into(),
            name: "Atomic Q-Stock Test".into(),
            company: us01.clone(),
            plant: plant.clone(),
            customer_id: CustomerId::from("CUST-1"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            contract_value: dec("10000.00"),
            root_wbs: root_wbs.clone(),
            planned_start: d(2026, 1, 1),
            planned_finish: d(2026, 6, 1),
            elements: vec![WbsElement::new(
                root_wbs.clone(),
                None,
                "00",
                "Root",
                WbsPhase::Fabrication,
                d(2026, 1, 1),
                d(2026, 6, 1),
                dec("5000.00"),
            )],
            milestones: vec![],
            progressive_bom: ProgressiveBom::new("PRJ-ATOMIC-01", Revision::from("A")),
            git_commit: None,
        },
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();

    let mut po = PurchaseOrder::draft(
        "PO-ETO-ATOMIC",
        us01.clone(),
        plant.clone(),
        VendorId::from("V-US-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::from("CRANE-MOTOR"),
            description: "Hoist Motor".into(),
            ordered_qty: dec("2"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            weight_kg_per_unit: None,
            wbs_id: Some(root_wbs.clone()),
            expected_delivery: Some(d(2026, 2, 1)),
        }],
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();
    po.approve(&admin, &store, "eto-test").unwrap();

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_writer("eto-ledger");
    policy.register_part(PartValuationConfig::new(
        "CRANE-MOTOR",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));

    // Close 2026-01 via FinanceEngine -> receive_q_stock_from_po in Jan MUST fail cleanly
    // with zero persisted `po.received`, zero stock, and PO still Approved!
    finance
        .close_period(&store, &admin, &us01, FiscalPeriod::new(2026, 1).unwrap())
        .unwrap();

    let closed_err = receive_q_stock_from_po(
        &mut project,
        &mut po,
        QStockReceiptInput {
            gr_id: "GR-CLOSED-Q".into(),
            po_line_no: 1,
            quantity: dec("2"),
            receipt_date: d(2026, 1, 15),
            delivery_note: None,
            lot_id: None,
            serial_no: None,
            storage_location: Some(StorageLocation::from("Q-PROJ")),
        },
        &policy,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap_err();
    assert!(matches!(closed_err, ErpError::ClosedPeriod { .. }));
    let replayed_po =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, "PO-ETO-ATOMIC").unwrap();
    assert_eq!(replayed_po.status, PoStatus::Approved);
    assert_eq!(replayed_po.lines[0].received_qty, Decimal::ZERO);
    let ledger = StockLedger::project(&store, &us01).unwrap();
    assert_eq!(ledger.total_stock_value(), Decimal::ZERO);

    // Receive 1 unit with SN-MOTOR-1 in open Feb -> succeeds.
    receive_q_stock_from_po(
        &mut project,
        &mut po,
        QStockReceiptInput {
            gr_id: "GR-SN-1".into(),
            po_line_no: 1,
            quantity: dec("1"),
            receipt_date: d(2026, 2, 10),
            delivery_note: None,
            lot_id: None,
            serial_no: Some(SerialNo::from("SN-MOTOR-1")),
            storage_location: Some(StorageLocation::from("Q-PROJ")),
        },
        &policy,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();

    // Attempt to receive 2nd unit with DUPLICATE SN-MOTOR-1 -> LedgerService fails, so PO MUST NOT
    // advance to Received or persist `GR-SN-DUP`!
    let dup_err = receive_q_stock_from_po(
        &mut project,
        &mut po,
        QStockReceiptInput {
            gr_id: "GR-SN-DUP".into(),
            po_line_no: 1,
            quantity: dec("1"),
            receipt_date: d(2026, 2, 11),
            delivery_note: None,
            lot_id: None,
            serial_no: Some(SerialNo::from("SN-MOTOR-1")),
            storage_location: Some(StorageLocation::from("Q-PROJ")),
        },
        &policy,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap_err();
    assert!(matches!(dup_err, ErpError::Validation(_)));
    let replayed_after =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, "PO-ETO-ATOMIC").unwrap();
    assert_eq!(replayed_after.status, PoStatus::PartiallyReceived);
    assert_eq!(replayed_after.lines[0].received_qty, dec("1"));
    let ledger2 = StockLedger::project(&store, &us01).unwrap();
    assert_eq!(ledger2.total_stock_value(), dec("1000.00"));
    assert!(ledger2.reconcile().is_reconciled);
}

#[test]
fn rt1_p4_p0_02_bill_milestone_rounds_deferred_release_and_commits_atomically() {
    use bomcad_erp_core::{FiscalPeriod, JournalEntry, JournalLine};

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("eto-admin");
    let finance = FinanceEngine::new("eto-fin-rt1-p4-p0-02");
    let us01 = CompanyCode::from("US01");
    let root_wbs = WbsId::from("WBS-MS-ATOMIC");

    let mut project = EtoProject::create(
        CreateEtoProjectInput {
            id: "PRJ-MS-ATOMIC".into(),
            name: "Atomic Milestone Test".into(),
            company: us01.clone(),
            plant: PlantId::from("US-01"),
            customer_id: CustomerId::from("CUST-1"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            contract_value: dec("200.00"),
            root_wbs: root_wbs.clone(),
            planned_start: d(2026, 1, 1),
            planned_finish: d(2026, 6, 1),
            elements: vec![WbsElement::new(
                root_wbs.clone(),
                None,
                "00",
                "Root",
                WbsPhase::Fabrication,
                d(2026, 1, 1),
                d(2026, 6, 1),
                dec("100.00"),
            )],
            milestones: vec![
                BillingMilestone {
                    milestone_id: "MS-1".into(),
                    name: "Deposit".into(),
                    wbs_id: root_wbs.clone(),
                    billing_pct: dec("50"),
                    amount: dec("100.00"),
                    target_date: d(2026, 2, 1),
                    recognition_mode: RevenueRecognitionMode::DeferredBilling,
                    status: MilestoneStatus::Pending,
                    invoice_id: None,
                    journal_entry_id: None,
                    billed_date: None,
                },
                BillingMilestone {
                    milestone_id: "MS-2".into(),
                    name: "Delivery".into(),
                    wbs_id: root_wbs.clone(),
                    billing_pct: dec("50"),
                    amount: dec("100.00"),
                    target_date: d(2026, 3, 1),
                    recognition_mode: RevenueRecognitionMode::BillAndReleaseDeferred,
                    status: MilestoneStatus::Pending,
                    invoice_id: None,
                    journal_entry_id: None,
                    billed_date: None,
                },
            ],
            progressive_bom: ProgressiveBom::new("PRJ-MS-ATOMIC", Revision::from("A")),
            git_commit: None,
        },
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();

    // 1. Bill MS-1 ($100 deferred revenue).
    bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-1".into(),
            invoice_id: "INV-MS1".into(),
            series: "ETO".into(),
            folio: "1".into(),
            billing_date: d(2026, 2, 1),
            due_date: d(2026, 3, 1),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "PPD".into(),
            payment_form: "03".into(),
            buyer_reference: None,
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: None,
        },
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();

    // 2. Pre-create a conflicting journal id "ETO-DEF-REL-INV-MS2-FAIL" so step 2 fails validation!
    // Must fail ATOMICALLY with ZERO orphaned AR invoice and MS-2 still Pending.
    finance
        .post_journal(
            &store,
            &admin,
            JournalEntry {
                id: "ETO-DEF-REL-INV-MS2-FAIL".into(),
                company: us01.clone(),
                posting_date: d(2026, 3, 1),
                document_date: d(2026, 3, 1),
                period: FiscalPeriod::new(2026, 3).unwrap(),
                reference: "CONFLICT".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec("1.00"), Currency::USD, "d"),
                    JournalLine::credit(accounts::COMMON_STOCK, dec("1.00"), Currency::USD, "c"),
                ],
                posted_by: "admin".into(),
            },
        )
        .unwrap();

    let atomic_err = bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-2".into(),
            invoice_id: "INV-MS2-FAIL".into(),
            series: "ETO".into(),
            folio: "2".into(),
            billing_date: d(2026, 3, 1),
            due_date: d(2026, 4, 1),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "PPD".into(),
            payment_form: "03".into(),
            buyer_reference: None,
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: Some(dec("50.00")),
        },
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap_err();
    assert!(matches!(atomic_err, ErpError::Validation(_)));
    assert_eq!(project.milestones[1].status, MilestoneStatus::Pending);
    // GL 1200 AR must still be EXACTLY $100.00 (no orphaned INV-MS2-FAIL!).
    let tb_after_fail = finance.trial_balance(&store, &us01, d(2026, 3, 31)).unwrap();
    assert_eq!(tb_after_fail.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), dec("100.00"));

    // 3. Bill MS-2 with unrounded deferred_release_amount = Some(50.004) -> rounds to 50.00 and succeeds atomically!
    let ok = bill_milestone(
        &mut project,
        MilestoneBillingInput {
            milestone_id: "MS-2".into(),
            invoice_id: "INV-MS2".into(),
            series: "ETO".into(),
            folio: "2".into(),
            billing_date: d(2026, 3, 1),
            due_date: d(2026, 4, 1),
            seller: seller_us(),
            buyer: buyer_port(),
            payment_terms: "NET30".into(),
            payment_method: "PPD".into(),
            payment_form: "03".into(),
            buyer_reference: None,
            commodity_code: None,
            tax_category: "Z".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: Some(dec("50.004")),
        },
        &finance,
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();
    assert!(ok.deferred_release_posting.is_some());
    assert_eq!(project.milestones[1].status, MilestoneStatus::Billed);

    let tb_final = finance.trial_balance(&store, &us01, d(2026, 3, 31)).unwrap();
    assert!(tb_final.is_balanced);
    assert_eq!(tb_final.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), dec("200.00"));
    assert_eq!(tb_final.account_debit_minus_credit(accounts::DEFERRED_REVENUE), dec("-50.00"));
    assert_eq!(tb_final.account_debit_minus_credit(accounts::ETO_PROJECT_REVENUE), dec("-150.00"));
}

#[test]
fn rt1_p4_p0_06_eto_release_bom_lines_rejects_hostile_lead_days_without_panic() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("eto-admin");
    let root_wbs = WbsId::from("WBS-LEAD-OVERFLOW");

    let mut bom = ProgressiveBom::new("PRJ-LEAD", Revision::from("A"));
    bom.add_line(ProgressiveBomLine {
        line_no: 1,
        part_id: PartId::from("HUGE-LEAD-PART"),
        description: "Hostile lead time".into(),
        qty: Qty::new(Decimal::ONE, Unit::Ea),
        wbs_id: root_wbs.clone(),
        maturity: BomLineMaturity::ProvisionalLongLead,
        lead_days: u32::MAX,
        unit_estimated_cost: dec("100.00"),
        vendor_id: Some(VendorId::from("V-HOSTILE")),
        storage_location: StorageLocation::from("Q01"),
        released_po_id: None,
        released_po_line_no: None,
        released_qty: Decimal::ZERO,
        received_q_stock_qty: Decimal::ZERO,
        frozen_git_commit: None,
        superseded_by_line: None,
    })
    .unwrap();

    let mut project = EtoProject::create(
        CreateEtoProjectInput {
            id: "PRJ-LEAD".into(),
            name: "Lead Overflow Test".into(),
            company: CompanyCode::from("US01"),
            plant: PlantId::from("US-01"),
            customer_id: CustomerId::from("CUST-1"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            contract_value: dec("1000.00"),
            root_wbs: root_wbs.clone(),
            planned_start: d(2026, 1, 1),
            planned_finish: d(2026, 6, 1),
            elements: vec![WbsElement::new(
                root_wbs,
                None,
                "00",
                "Root",
                WbsPhase::Fabrication,
                d(2026, 1, 1),
                d(2026, 6, 1),
                dec("500.00"),
            )],
            milestones: vec![],
            progressive_bom: bom,
            git_commit: None,
        },
        &admin,
        &store,
        "eto-test",
    )
    .unwrap();

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        release_provisional_procurement(
            &mut project,
            None,
            None,
            d(2026, 1, 10),
            "PO-LEAD",
            &admin,
            &store,
            "eto-test",
        )
    }));
    assert!(res.is_ok(), "release_provisional_procurement must not panic on u32::MAX lead_days");
    assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));
}

#[test]
fn rt1_p9_p1_02_and_rt3_p9_p0_01_duplicate_wbs_and_replay_tenant_guards() {
    use bomcad_erp_core::{EventEnvelope, EventStore};

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("eto-admin");
    let us01 = CompanyCode::from("US01");
    let root_wbs = WbsId::from("WBS-DUP-2026");

    let mk_input = |id: &str| CreateEtoProjectInput {
        id: id.into(),
        name: "Crane Project".into(),
        company: us01.clone(),
        plant: PlantId::from("US-01"),
        customer_id: CustomerId::from("CUST-1"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        contract_value: dec("10000.00"),
        root_wbs: root_wbs.clone(),
        planned_start: d(2026, 1, 1),
        planned_finish: d(2026, 6, 1),
        elements: vec![WbsElement::new(
            root_wbs.clone(),
            None,
            "00",
            "Root",
            WbsPhase::Fabrication,
            d(2026, 1, 1),
            d(2026, 6, 1),
            dec("5000.00"),
        )],
        milestones: vec![],
        progressive_bom: ProgressiveBom::new(id, Revision::from("A")),
        git_commit: None,
    };

    let mut project = EtoProject::create(mk_input("PRJ-1"), &admin, &store, "eto-test").unwrap();
    project
        .record_actual_cost(
            &root_wbs,
            dec("1250.00"),
            "steel",
            d(2026, 2, 1),
            &admin,
            &store,
            "eto-test",
        )
        .unwrap();

    // 1. Duplicate root_wbs in same company is rejected (RT1-P9-P1-02).
    let dup = EtoProject::create(mk_input("PRJ-2"), &admin, &store, "eto-test");
    assert!(matches!(dup, Err(ErpError::Validation(_))));

    // 2. Direct forged duplicate wbs.created, cross-plant wbs.closed, and malformed payload are ignored on replay.
    let mut forged = project.clone();
    forged.elements.get_mut(&root_wbs).unwrap().actual_cost = Decimal::ZERO;
    store
        .append(&[
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::from("US-01")),
                "rogue",
                "rogue",
                "wbs",
                root_wbs.as_str(),
                "wbs.created",
                serde_json::to_value(&forged).unwrap(),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::from("US-02")),
                "rogue",
                "rogue",
                "wbs",
                root_wbs.as_str(),
                "wbs.closed",
                serde_json::json!({"closed_by": "rogue", "closed_date": "2026-02-01"}),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(PlantId::from("US-01")),
                "rogue",
                "rogue",
                "wbs",
                root_wbs.as_str(),
                "wbs.cost_recorded",
                serde_json::json!({"bad": true}),
            ),
        ])
        .unwrap();
    let replayed = EtoProject::replay_from_store_for_company(&store, &us01, &root_wbs).unwrap();
    assert_eq!(replayed.elements[&root_wbs].actual_cost, dec("1250.00"));
    assert_eq!(replayed.status, ProjectStatus::Active);
}
