//! Integration tests proving every `erp.*` FFI op through `bc_call` returns 100% live reconciled
//! engine JSON backed by Wave 1–2 Rust crates (including live 3D `bomcad-fit` CPQ clash blocking,
//! exact `0.00` stock-to-GL reconciliation, balanced multi-entity consolidation, live MRP/APS,
//! live SAP S/4 + B1 shadow-diff audit, and live `xmllint` statutory compliance validation).

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::path::Path;

use bomcad_compliance::{
    CsdCredentials, DeEuCompliancePack, EuEInvoiceProfile, MockPacTransport, MxCfdiPack,
    NexusConfig, NexusType, StateNexus, UsSalesTaxPack,
};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompanyProfile, CompliancePack, Currency,
    EInvoiceTransport, ErpOrigin, FiscalPeriod, FxRate, InvoiceKind, JournalEntry, JournalLine,
    JsonlSqliteStore, PartId, PartyTaxInfo, PlantId, PlantProfile, Qty, Revision,
    SqliteWalServerStore, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit, WbsId, accounts,
};
use bomcad_ffi::{BCEngine, bc_call, bc_engine_free, bc_engine_new, bc_free};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest, StockBucket};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
    ScheduledReceipt, SupplySource,
};
use bomcad_ops::{Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind};
use bomcad_sap_bridge::{
    AcdocaRow, B1CsvBundle, B1Extract, MaraRow, MarcRow, MardRow, OcrdRow, OitmRow, OitwRow,
    OrdrRow, Rdr1Row, S4CsvBundle, S4Extract,
};
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tempfile::TempDir;

fn new_engine(cache_dir: &Path) -> *mut BCEngine {
    let options = CString::new(json!({ "cache_dir": cache_dir }).to_string()).unwrap();
    let engine = unsafe { bc_engine_new(options.as_ptr()) };
    assert!(!engine.is_null());
    engine
}

fn call(engine: *mut BCEngine, req: Value) -> Value {
    let c_req = CString::new(req.to_string()).unwrap();
    let reply = unsafe { bc_call(engine, c_req.as_ptr()) };
    assert!(!reply.is_null());
    let text = unsafe { CStr::from_ptr(reply) }.to_str().unwrap().to_owned();
    unsafe { bc_free(reply) };
    serde_json::from_str(&text).unwrap()
}

fn dec(v: i64) -> Decimal {
    Decimal::from(v)
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn build_enterprise_workspace(root: &Path) {
    let state_dir = root.join("state");
    let sap_s4_dir = root.join("sap").join("s4");
    let sap_b1_dir = root.join("sap").join("b1");
    let comp_dir = root.join("compliance");
    fs::create_dir_all(&state_dir).unwrap();
    fs::create_dir_all(&sap_s4_dir).unwrap();
    fs::create_dir_all(&sap_b1_dir).unwrap();
    fs::create_dir_all(&comp_dir).unwrap();

    // 1. Live ACID server.sqlite with multi-entity stock movements + balanced universal journals.
    let store = SqliteWalServerStore::open(root.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("test-admin");
    let fx_rates = vec![
        FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: Decimal::new(110, 2),
            as_of: d(2026, 1, 1),
            source: "ECB".into(),
        },
        FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: Decimal::new(110, 2),
            as_of: d(2026, 6, 30),
            source: "ECB".into(),
        },
        FxRate {
            from: Currency::MXN,
            to: Currency::USD,
            rate: Decimal::new(55, 3),
            as_of: d(2026, 1, 1),
            source: "BANXICO".into(),
        },
    ];

    let policy = LedgerPolicy::new(Currency::USD)
        .with_writer("ffi-test")
        .with_company_currency(CompanyCode::new("US01"), Currency::USD)
        .with_company_currency(CompanyCode::new("DE01"), Currency::EUR);

    // US01 unrestricted receipt + ETO Project Q-stock receipt.
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "RAW",
            "VT-DRUM-600",
            Qty::new(dec(10), Unit::Ea),
            dec(420),
            d(2026, 3, 10),
            "PO-US-1001",
        ),
    )
    .unwrap();

    let mut q_req = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "Q-PROJ",
        "VT-SLIPRING-12P",
        Qty::new(dec(4), Unit::Ea),
        dec(850),
        d(2026, 3, 12),
        "PO-US-1002",
    );
    q_req.bucket = StockBucket::ProjectQStock(WbsId::new("WBS-PORT-01"));
    q_req.wbs_id = Some(WbsId::new("WBS-PORT-01"));
    LedgerService::post_movement(&store, &admin, &policy, q_req).unwrap();

    // DE01 receipt in EUR.
    let mut de_req = MovementRequest::goods_receipt_po(
        "DE01",
        "DE-01",
        "RAW",
        "VT-MOTOR-IEC100",
        Qty::new(dec(6), Unit::Ea),
        dec(500),
        d(2026, 3, 15),
        "PO-DE-2001",
    );
    de_req.currency = Some(Currency::EUR);
    LedgerService::post_movement(&store, &admin, &policy, de_req).unwrap();

    // Matched intercompany US01 -> DE01 sale & purchase so consolidation eliminates them cleanly.
    let fin = FinanceEngine::new("ffi-test");
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-US-IC-01".into(),
            company: CompanyCode::new("US01"),
            posting_date: d(2026, 3, 20),
            document_date: d(2026, 3, 20),
            period: FiscalPeriod::new(2026, 3).unwrap(),
            reference: "IC-INV-01".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::INTERCOMPANY_RECEIVABLE, dec(1100), Currency::USD, "IC AR DE01")
                    .with_partner(Some(CompanyCode::new("DE01"))),
                JournalLine::credit(accounts::INTERCOMPANY_REVENUE, dec(1100), Currency::USD, "IC Rev DE01")
                    .with_partner(Some(CompanyCode::new("DE01"))),
            ],
            posted_by: "test-admin".into(),
        },
    )
    .unwrap();

    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-DE-IC-01".into(),
            company: CompanyCode::new("DE01"),
            posting_date: d(2026, 3, 20),
            document_date: d(2026, 3, 20),
            period: FiscalPeriod::new(2026, 3).unwrap(),
            reference: "IC-BILL-01".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::INTERCOMPANY_COGS, dec(1000), Currency::EUR, "IC COGS US01")
                    .with_partner(Some(CompanyCode::new("US01"))),
                JournalLine::credit(accounts::INTERCOMPANY_PAYABLE, dec(1000), Currency::EUR, "IC AP US01")
                    .with_partner(Some(CompanyCode::new("US01"))),
            ],
            posted_by: "test-admin".into(),
        },
    )
    .unwrap();

    // 2. Real MRP + APS input serialized in state/erp_state.json.
    let cal = BusinessCalendar::standard_mon_fri("US-01-STD");
    let wc = WorkCenter::new(
        "WC-ASM-01",
        PlantId::new("US-01"),
        "Motorized Reel Assembly Bay",
        WorkCenterKind::Assembly,
        480,
        dec(85),
        dec(45),
        cal.clone(),
    );
    let routing = Routing {
        id: RoutingId::new("RTG-REEL-600"),
        part_id: PartId::new("VT-REEL-600"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-ASM-01"),
            description: "Assemble drum, motor & slip ring".into(),
            setup_minutes: dec(60),
            run_minutes_per_unit: dec(120),
            queue_minutes: dec(15),
            linked_plate_or_guide: None,
        }],
    };
    let mrp_input = MrpInput {
        planning_date: d(2026, 4, 1),
        calendar: cal,
        parts: vec![
            MrpPart {
                part_id: PartId::new("VT-REEL-600"),
                plant: PlantId::new("US-01"),
                lead_days: 3,
                safety_stock: dec(1),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec(2200),
            },
            MrpPart {
                part_id: PartId::new("VT-DRUM-600"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: dec(2),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec(420),
            },
        ],
        bom_edges: vec![BomEdge {
            parent: PartId::new("VT-REEL-600"),
            child: PartId::new("VT-DRUM-600"),
            qty_per: dec(1),
            scrap_rate: Decimal::ZERO,
        }],
        initial_stock: BTreeMap::from([
            (PartId::new("VT-REEL-600"), dec(0)),
            (PartId::new("VT-DRUM-600"), dec(1)),
        ]),
        scheduled_receipts: vec![ScheduledReceipt {
            id: "PO-LATE-01".into(),
            part_id: PartId::new("VT-DRUM-600"),
            plant: PlantId::new("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: d(2026, 4, 24),
            qty: dec(5),
        }],
        independent_demands: vec![IndependentDemand {
            id: "SO-2026-010".into(),
            part_id: PartId::new("VT-REEL-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 4, 14),
            qty: dec(4),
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
            name: "Chicago Main Plant".into(),
            city: "Chicago".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01-STD".into(),
            default_storage_location: StorageLocation::new("RAW"),
        },
        PlantProfile {
            id: PlantId::new("DE-01"),
            company: CompanyCode::new("DE01"),
            name: "Stuttgart Drives Plant".into(),
            city: "Stuttgart".into(),
            country_iso2: "DE".into(),
            calendar_id: "DE-01-STD".into(),
            default_storage_location: StorageLocation::new("RAW"),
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

    let state_json = json!({
        "schema_version": 1,
        "workspace_name": "VoltTrack Motion Systems",
        "fiscal_year": 2026,
        "companies": companies,
        "plants": plants,
        "fx_table": { "rates": fx_rates },
        "work_centers": [wc],
        "routings": [routing],
        "work_orders": [],
        "mrp_input": mrp_input,
        "ecos": [],
        "eco_blast_reports": [],
        "compliance_records": [],
    });
    fs::write(
        state_dir.join("erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();

    // 3. Live SAP S/4 + B1 CSV extracts with real shadow-diff anomalies (unbalanced ACDOCA + blind B1 ATP stockout).
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana);
    s4.companies.insert(CompanyCode::new("US01"), Currency::USD);
    s4.plant_to_company
        .insert(PlantId::new("US-01"), CompanyCode::new("US01"));
    s4.mara.push(MaraRow {
        matnr: "VT-DRUM-600".into(),
        mtart: "HALB".into(),
        meins: "EA".into(),
        maktx: "600mm Cable Reel Drum".into(),
        brgew: dec(45),
        gewei: "KG".into(),
    });
    s4.marc.push(MarcRow {
        matnr: "VT-DRUM-600".into(),
        werks: "US-01".into(),
        dismm: "PD".into(),
        plifz: 5,
        eisbe: dec(2),
        beskz: "F".into(),
        sobsl: String::new(),
    });
    s4.mard.push(MardRow {
        matnr: "VT-DRUM-600".into(),
        werks: "US-01".into(),
        lgort: "RAW".into(),
        labst: dec(15),
        insme: dec(0),
        speme: dec(0),
    });
    // Deliberately unbalanced ACDOCA document so shadow audit catches GrIrAndInventoryGlBreak!
    s4.acdoca.push(AcdocaRow {
        rbukrs: "US01".into(),
        belnr: "5000001001".into(),
        docln: "000001".into(),
        racct: "1300".into(),
        tsl: dec(1500),
        rtcur: "USD".into(),
        hsl: dec(1500),
        rhcur: "USD".into(),
        budat: d(2026, 3, 25),
        vbund: String::new(),
        ps_posid: String::new(),
        sgtxt: "Unbalanced migration test doc".into(),
    });
    let s4_csv = S4CsvBundle::from_extract(&s4).unwrap();
    fs::write(sap_s4_dir.join("MARA.csv"), &s4_csv.mara).unwrap();
    fs::write(sap_s4_dir.join("MARC.csv"), &s4_csv.marc).unwrap();
    fs::write(sap_s4_dir.join("MARD.csv"), &s4_csv.mard).unwrap();
    fs::write(sap_s4_dir.join("ACDOCA.csv"), &s4_csv.acdoca).unwrap();

    // Regional B1 island stocked out on VT-DRUM-600 while S/4 US-01 holds 15 EA -> BlindRegionalAtpGap + RescueTransferPlan!
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm.push(OitmRow {
        item_code: "MX-DRUM-600".into(),
        item_name: "Tambor 600mm".into(),
        invntry_uom: "EA".into(),
        buy_unit_msr: "EA".into(),
        avg_price: dec(8400),
        on_hand: dec(0),
        u_corp_matnr: "VT-DRUM-600".into(),
    });
    b1.oitw.push(OitwRow {
        item_code: "MX-DRUM-600".into(),
        whs_code: "WH-MX".into(),
        on_hand: dec(0),
        is_commited: dec(0),
        on_order: dec(0),
        avg_price: dec(8400),
    });
    b1.ocrd.push(OcrdRow {
        card_code: "C-MTY-01".into(),
        card_name: "Aceros Monterrey S.A.".into(),
        card_type: "C".into(),
        lic_trad_num: "AMO990512XY3".into(),
        currency: "MXN".into(),
        u_intercompany_code: String::new(),
    });
    b1.ordr.push(OrdrRow {
        doc_entry: 9001,
        doc_num: "B1-SO-9001".into(),
        card_code: "C-MTY-01".into(),
        doc_date: d(2026, 3, 28),
        doc_due_date: d(2026, 4, 10),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    });
    b1.rdr1.push(Rdr1Row {
        doc_entry: 9001,
        line_num: 1,
        item_code: "MX-DRUM-600".into(),
        quantity: dec(5),
        open_qty: Some(dec(5)),
        price: dec(12000),
        whs_code: "WH-MX".into(),
        ship_date: Some(d(2026, 4, 10)),
    });
    let b1_csv = B1CsvBundle::from_extract(&b1).unwrap();
    fs::write(sap_b1_dir.join("OITM.csv"), &b1_csv.oitm).unwrap();
    fs::write(sap_b1_dir.join("OITW.csv"), &b1_csv.oitw).unwrap();
    fs::write(sap_b1_dir.join("OCRD.csv"), &b1_csv.ocrd).unwrap();
    fs::write(sap_b1_dir.join("ORDR.csv"), &b1_csv.ordr).unwrap();
    fs::write(sap_b1_dir.join("RDR1.csv"), &b1_csv.rdr1).unwrap();

    // 4. Real statutory compliance artifacts validated live by xmllint + OpenSSL RSA-SHA256!
    // 4a. DE XRechnung 3.0 UBL 2.1 XML
    let de_pack = DeEuCompliancePack::default();
    let de_invoice = TaxInvoice {
        invoice_id: "INV-DE-2026-001".into(),
        company: CompanyCode::new("DE01"),
        series: "DE".into(),
        folio: "2026001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 3, 22, 10, 0, 0).unwrap(),
        due_date: d(2026, 4, 21),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Antriebstechnik GmbH".into(),
            tax_id: "DE298451209".into(),
            country_iso2: "DE".into(),
            postal_code: "70173".into(),
            state: "BW".into(),
            city: "Stuttgart".into(),
            street: "Industriestrasse 14".into(),
            tax_regime: None,
            email: Some("billing@volttrack.de".into()),
            electronic_address: Some("billing@volttrack.de".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Hafenlogistik Hamburg GmbH".into(),
            tax_id: "DE118514231".into(),
            country_iso2: "DE".into(),
            postal_code: "20457".into(),
            state: "HH".into(),
            city: "Hamburg".into(),
            street: "Am Sandtorkai 50".into(),
            tax_regime: None,
            email: Some("ap@hafenlogistik.de".into()),
            electronic_address: Some("ap@hafenlogistik.de".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("04011000-12345-03".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-REEL-600"),
            description: "Motorized Cable Reel 600mm".into(),
            quantity: dec(2),
            unit: Unit::Ea,
            unit_price: dec(4800),
            line_total: dec(9600),
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: Decimal::new(19, 2),
            tax_amount: dec(1824),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(9600),
        tax_total: dec(1824),
        withholding_total: Decimal::ZERO,
        grand_total: dec(11424),
        reference_po: Some("PO-HH-881".into()),
        reference_so: Some("SO-DE-101".into()),
        wbs_id: None,
        partner_company: None,
    };
    let de_art = de_pack
        .generate_einvoice_with_profile(&de_invoice, EuEInvoiceProfile::XRechnung30)
        .unwrap();
    fs::write(comp_dir.join("de-xrechnung-001.xml"), &de_art.content).unwrap();

    // 4b. MX CFDI 4.0 XML signed with RSA-2048 CSD + stamped via MockPacTransport (TimbreFiscalDigital 1.1)
    let csd = CsdCredentials::generate_rsa2048(
        "VOLTTRACK MX CSD",
        "VTM200101AB1",
        "30001000000500003416",
    )
    .unwrap();
    let mx_pack = MxCfdiPack::new().with_csd(csd);
    let pac = MockPacTransport::new();
    let mut mx_invoice = TaxInvoice {
        invoice_id: "INV-MX-2026-001".into(),
        company: CompanyCode::new("MX01"),
        series: "MX".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 3, 24, 14, 30, 0).unwrap(),
        due_date: d(2026, 4, 23),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VOLTTRACK SISTEMAS DE MOVIMIENTO".into(),
            tax_id: "VTM200101AB1".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Av. Constitucion 400".into(),
            tax_regime: Some("601".into()),
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "ACEROS MONTERREY".into(),
            tax_id: "AMO990512XY3".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Parque Industrial 12".into(),
            tax_regime: Some("601".into()),
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-DRUM-600"),
            description: "Tambor de cable motorizado 600mm".into(),
            quantity: dec(2),
            unit: Unit::Ea,
            unit_price: dec(12000),
            line_total: dec(24000),
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: Decimal::new(16, 2),
            tax_amount: dec(3840),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(24000),
        tax_total: dec(3840),
        withholding_total: Decimal::ZERO,
        grand_total: dec(27840),
        reference_po: None,
        reference_so: Some("B1-SO-9001".into()),
        wbs_id: None,
        partner_company: None,
    };
    mx_pack.calculate_tax(&mut mx_invoice).unwrap();
    let mx_art = mx_pack.generate_einvoice(&mx_invoice).unwrap();
    let stamped_mx = pac.submit(mx_art).unwrap();
    fs::write(comp_dir.join("mx-cfdi-001.xml"), &stamped_mx.content).unwrap();

    // 4c. US Sales Tax Artifact JSON
    let mut nexus = NexusConfig::new();
    nexus
        .add_nexus(StateNexus {
            state: "IL".into(),
            nexus_type: NexusType::Physical,
            registration_id: "IL-842190441".into(),
            effective_from: d(2020, 1, 1),
            effective_until: None,
        })
        .unwrap();
    let us_pack = UsSalesTaxPack::with_default_rates(nexus);
    let mut us_invoice = TaxInvoice {
        invoice_id: "INV-US-2026-001".into(),
        company: CompanyCode::new("US01"),
        series: "US".into(),
        folio: "5001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 3, 25, 12, 0, 0).unwrap(),
        due_date: d(2026, 4, 24),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Motion Systems Inc.".into(),
            tax_id: "84-2190441".into(),
            country_iso2: "US".into(),
            postal_code: "60607".into(),
            state: "IL".into(),
            city: "Chicago".into(),
            street: "1200 W Fulton Market".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Midwest Crane Works LLC".into(),
            tax_id: "36-4411220".into(),
            country_iso2: "US".into(),
            postal_code: "60607".into(),
            state: "IL".into(),
            city: "Chicago".into(),
            street: "900 W Madison St".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "30".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-REEL-600"),
            description: "VoltTrack 600mm Motorized Cable Reel".into(),
            quantity: dec(1),
            unit: Unit::Ea,
            unit_price: dec(5400),
            line_total: dec(5400),
            commodity_code: None,
            tax_category: "TAXABLE".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(5400),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: dec(5400),
        reference_po: Some("PO-MCW-19".into()),
        reference_so: Some("SO-US-5001".into()),
        wbs_id: None,
        partner_company: None,
    };
    us_pack.calculate_tax(&mut us_invoice).unwrap();
    let us_art = us_pack.generate_einvoice(&us_invoice).unwrap();
    fs::write(comp_dir.join("us-sales-tax-001.json"), &us_art.content).unwrap();
}

#[test]
fn erp_ffi_enterprise_workspace_overview_ledger_mrp_audit() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("volttrack");
    let cache = tmp.path().join("cache");
    build_enterprise_workspace(&ws);

    let engine = new_engine(&cache);

    // 1. erp.overview
    let overview = call(
        engine,
        json!({ "op": "erp.overview", "workspace": ws, "include_hsm": false }),
    );
    assert_eq!(overview["ok"], true, "{overview}");
    let ov = &overview["result"];
    assert_eq!(ov["mode"], "enterprise_server");
    assert_eq!(ov["workspace_name"], "VoltTrack Motion Systems");
    assert!(ov["event_count"].as_u64().unwrap() >= 8);
    assert_eq!(ov["all_ledgers_reconciled"], true);
    assert_eq!(ov["consolidation"]["is_balanced"], true);
    assert_eq!(ov["consolidation"]["balance_difference"], "0.00");
    assert!(ov["consolidation"]["eliminations_count"].as_u64().unwrap() >= 2);
    assert!(ov["mrp"]["planned_orders_count"].as_u64().unwrap() >= 1);
    assert!(ov["sap"]["total_anomalies"].as_u64().unwrap() >= 2);
    assert_eq!(ov["compliance"]["total"], 3);
    assert_eq!(ov["compliance"]["passed"], 3);
    assert_eq!(ov["compliance"]["failed"], 0);

    // 2. erp.ledger
    let ledger = call(engine, json!({ "op": "erp.ledger", "workspace": ws }));
    assert_eq!(ledger["ok"], true, "{ledger}");
    let lr = &ledger["result"];
    assert_eq!(lr["all_reconciled"], true);
    let companies = lr["companies"].as_array().unwrap();
    let us01 = companies.iter().find(|c| c["company"] == "US01").unwrap();
    assert_eq!(us01["reconciliation"]["difference"], "0.00");
    assert_eq!(us01["reconciliation"]["is_reconciled"], true);
    assert_eq!(us01["reconciliation"]["subledger_total_value"], "7600.00");
    assert_eq!(us01["reconciliation"]["gl_raw_1300"], "4200.00");
    assert_eq!(us01["reconciliation"]["gl_q_stock_1330"], "3400.00");
    assert_eq!(us01["bucket_totals"]["unrestricted_qty"], "10");
    assert_eq!(us01["bucket_totals"]["q_stock_qty"], "4");

    let de01 = companies.iter().find(|c| c["company"] == "DE01").unwrap();
    assert_eq!(de01["reconciliation"]["difference"], "0.00");
    assert_eq!(de01["reconciliation"]["subledger_total_value"], "3000.00");

    // 3. erp.mrp
    let mrp = call(engine, json!({ "op": "erp.mrp", "workspace": ws }));
    assert_eq!(mrp["ok"], true, "{mrp}");
    let mr = &mrp["result"];
    assert_eq!(mr["has_mrp_data"], true);
    assert!(!mr["planned_orders"].as_array().unwrap().is_empty());
    assert!(!mr["md04_lists"].as_array().unwrap().is_empty());
    assert!(!mr["exceptions"].as_array().unwrap().is_empty());
    assert!(!mr["work_center_loads"].as_array().unwrap().is_empty());
    assert_eq!(mr["work_center_loads"][0]["work_center_id"], "WC-ASM-01");

    // 4. erp.audit (live SAP S/4 + B1 CSV audit + live xmllint US/DE/MX compliance validation!)
    let audit = call(engine, json!({ "op": "erp.audit", "workspace": ws }));
    assert_eq!(audit["ok"], true, "{audit}");
    let ar = &audit["result"];
    assert_eq!(ar["sap"]["source"], "live_csv");
    let anomalies = ar["sap"]["anomalies"].as_array().unwrap();
    assert!(
        anomalies
            .iter()
            .any(|a| a["category"] == "gr_ir_and_inventory_gl_break"),
        "expected unbalanced ACDOCA anomaly: {anomalies:?}"
    );
    assert!(
        anomalies
            .iter()
            .any(|a| a["category"] == "blind_regional_atp_gap"),
        "expected blind regional B1 ATP gap: {anomalies:?}"
    );
    assert!(!ar["sap"]["rescue_plans"].as_array().unwrap().is_empty());

    let comp = &ar["compliance"];
    assert_eq!(comp["total_count"], 3);
    assert_eq!(comp["passed_count"], 3);
    assert_eq!(comp["failed_count"], 0);
    let artifacts = comp["artifacts"].as_array().unwrap();
    assert!(
        artifacts
            .iter()
            .any(|a| a["jurisdiction"] == "DE" && a["valid"] == true && a["validator"].as_str().unwrap().contains("xmllint")),
        "DE XRechnung must validate via xmllint: {artifacts:?}"
    );
    assert!(
        artifacts
            .iter()
            .any(|a| a["jurisdiction"] == "MX" && a["valid"] == true && a["fiscal_uuid"].is_string()),
        "MX CFDI 4.0 must validate via SAT XSD + TFD UUID: {artifacts:?}"
    );
    assert!(
        artifacts
            .iter()
            .any(|a| a["jurisdiction"] == "US" && a["valid"] == true),
        "US Sales Tax artifact must validate clean: {artifacts:?}"
    );

    unsafe { bc_engine_free(engine) };
}

#[test]
fn erp_ffi_configure_live_3d_cpq_verified_and_clash_blocked() {
    let tmp = TempDir::new().unwrap();
    let cache = tmp.path().join("cache");
    let engine = new_engine(&cache);

    // 1. Discover live product families.
    let fams = call(engine, json!({ "op": "erp.families" }));
    assert_eq!(fams["ok"], true, "{fams}");
    let list = fams["result"]["families"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["family_id"], "VT-MCR");
    assert_eq!(list[1]["family_id"], "HSM-CFG");

    // 2. VT-MCR Verified configuration -> real bomcad-fit pass + real .mesh file written on disk!
    let vt_ok = call(
        engine,
        json!({
            "op": "erp.configure",
            "family_id": "VT-MCR",
            "selections": {
                "drum_diameter_mm": 600,
                "motor_frame": "IEC100",
                "bracket_profile": "Standard",
                "travel_length_m": 80,
                "voltage": "400V",
                "slip_ring_poles": 8,
                "atex_zone": "None"
            }
        }),
    );
    assert_eq!(vt_ok["ok"], true, "{vt_ok}");
    let ok_res = &vt_ok["result"];
    assert_eq!(ok_res["status"], "verified", "{ok_res}");
    assert!(ok_res["min_clearance_mm"].as_f64().unwrap() > 0.0);
    assert!(ok_res["violations"].as_array().unwrap().is_empty());
    assert!(!ok_res["bom"].as_array().unwrap().is_empty());
    assert!(!ok_res["routing"].as_array().unwrap().is_empty());
    let mesh_path = ok_res["mesh_path"].as_str().unwrap();
    assert!(Path::new(mesh_path).is_file(), "generated .mesh missing at {mesh_path}");
    let loaded_scene = bomcad_io::load(Path::new(mesh_path), &bomcad_io::LoadOptions::default()).unwrap();
    assert_eq!(loaded_scene.solids.len(), 6);

    // 3. VT-MCR 3D Clash configuration -> real bomcad-fit blocks quote with geometry violation!
    let vt_clash = call(
        engine,
        json!({
            "op": "erp.configure",
            "family_id": "VT-MCR",
            "selections": {
                "drum_diameter_mm": 400,
                "motor_frame": "IEC132",
                "bracket_profile": "Compact",
                "travel_length_m": 50,
                "voltage": "400V",
                "slip_ring_poles": 8,
                "atex_zone": "None"
            }
        }),
    );
    assert_eq!(vt_clash["ok"], true, "{vt_clash}");
    let clash_res = &vt_clash["result"];
    assert_eq!(clash_res["status"], "blocked_by_geometry", "{clash_res}");
    assert!(!clash_res["violations"].as_array().unwrap().is_empty());
    assert!(clash_res["max_interference_mm3"].as_f64().unwrap() > 0.0 || clash_res["min_clearance_mm"].as_f64().unwrap() < 0.0);
    let clash_mesh = clash_res["mesh_path"].as_str().unwrap();
    assert!(Path::new(clash_mesh).is_file(), "diagnostic clash .mesh missing at {clash_mesh}");

    // 4. HSM-CFG Verified vs Clashing (Integrated CO2 tank in 360mm vs 280mm chassis)
    let hsm_ok = call(
        engine,
        json!({
            "op": "erp.configure",
            "family_id": "HSM-CFG",
            "selections": {
                "flavors": 4,
                "carbonator": "Integrated",
                "chassis_depth_mm": 360,
                "voltage": "120V",
                "finish": "BrushedSteel"
            }
        }),
    );
    assert_eq!(hsm_ok["ok"], true, "{hsm_ok}");
    assert_eq!(hsm_ok["result"]["status"], "verified", "{hsm_ok}");

    let hsm_clash = call(
        engine,
        json!({
            "op": "erp.configure",
            "family_id": "HSM-CFG",
            "selections": {
                "flavors": 4,
                "carbonator": "Integrated",
                "chassis_depth_mm": 280,
                "voltage": "120V",
                "finish": "MatteBlack"
            }
        }),
    );
    assert_eq!(hsm_clash["ok"], true, "{hsm_clash}");
    assert_eq!(hsm_clash["result"]["status"], "blocked_by_geometry", "{hsm_clash}");
    assert!(!hsm_clash["result"]["violations"].as_array().unwrap().is_empty());

    // 5. Declarative constraint violation (ATEX Zone1 + 230V)
    let invalid = call(
        engine,
        json!({
            "op": "erp.configure",
            "family_id": "VT-MCR",
            "selections": {
                "drum_diameter_mm": 600,
                "motor_frame": "IEC100",
                "bracket_profile": "Standard",
                "travel_length_m": 60,
                "voltage": "230V",
                "slip_ring_poles": 8,
                "atex_zone": "Zone1"
            }
        }),
    );
    assert_eq!(invalid["ok"], true, "{invalid}");
    assert_eq!(invalid["result"]["status"], "invalid_constraints", "{invalid}");
    assert!(
        invalid["result"]["constraint_violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["rule_id"] == "R-VT-03")
    );

    unsafe { bc_engine_free(engine) };
}

#[test]
fn erp_ffi_tier1_jsonl_and_errors_and_homesodamachine() {
    let tmp = TempDir::new().unwrap();
    let tier1 = tmp.path().join("solo-project");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(&tier1).unwrap();

    // Populate Tier 1 Git JSONL ledger
    let store = JsonlSqliteStore::open(&tier1).unwrap();
    let admin = Actor::system_admin("maker");
    let policy = LedgerPolicy::new(Currency::USD).with_writer("maker-mac");
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "SOLO",
            "SHOP",
            "BIN-A1",
            "PUMP-24V",
            Qty::new(dec(3), Unit::Ea),
            dec(48),
            d(2026, 5, 1),
            "PO-SOLO-01",
        ),
    )
    .unwrap();

    let engine = new_engine(&cache);

    let ov = call(
        engine,
        json!({ "op": "erp.overview", "workspace": tier1, "include_hsm": false }),
    );
    assert_eq!(ov["ok"], true, "{ov}");
    assert_eq!(ov["result"]["mode"], "tier1_jsonl");
    assert_eq!(ov["result"]["all_ledgers_reconciled"], true);
    assert_eq!(ov["result"]["companies"][0]["stock_value"], "144.00");
    assert_eq!(ov["result"]["companies"][0]["gl_variance"], "0.00");

    // Validation & error paths
    assert_eq!(
        call(engine, json!({ "op": "erp.nope" }))["error"]["code"],
        "unsupported"
    );
    assert_eq!(
        call(engine, json!({ "op": "erp.overview", "workspace": "/nonexistent/bomcad/ws" }))["error"]["code"],
        "not_found"
    );
    assert_eq!(
        call(engine, json!({ "op": "erp.overview", "bogus": true }))["error"]["code"],
        "bad_request"
    );

    // Live read-only homesodamachine reconciliation when repo exists on this Mac!
    let hsm_path = Path::new("/Users/derekbredensteiner/Developer/homesodamachine");
    if hsm_path.join("hardware/ledger/materials.json").is_file() {
        let hsm_ov = call(engine, json!({ "op": "erp.overview", "workspace": hsm_path }));
        assert_eq!(hsm_ov["ok"], true, "{hsm_ov}");
        assert_eq!(hsm_ov["result"]["mode"], "homesodamachine");
        let hsm = &hsm_ov["result"]["homesodamachine"];
        assert_eq!(hsm["is_clean"], true, "{hsm}");
        assert_eq!(hsm["purchase_spend_delta"], "0.00");
        assert!(hsm["parts_total"].as_u64().unwrap() > 100);
        assert!(hsm["events_ingested"].as_u64().unwrap() > 100);
    }

    unsafe { bc_engine_free(engine) };
}
