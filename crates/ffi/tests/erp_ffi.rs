//! Integration tests proving every `erp.*` FFI op through `bc_call` returns 100% live reconciled
//! engine JSON backed by Wave 1–2 Rust crates (including live 3D `bomcad-fit` CPQ clash blocking,
//! exact `0.00` stock-to-GL reconciliation, balanced multi-entity consolidation, live MRP/APS,
//! live SAP S/4 + B1 shadow-diff audit, and live `xmllint` statutory compliance validation).

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};

use bomcad_compliance::{
    CfdiCancellationFolio, CfdiCancellationMotivo, CfdiCancellationRequest, CsdCredentials,
    DeEuCompliancePack, EuEInvoiceProfile, FacturXProfile, FatturaPaFormat, FecExportRequest,
    FecJournalMetadata, FrFacturXPack, FrSellerConfig, ItFatturaPaPack, ItSellerConfig,
    MockPacTransport, MxCfdiPack, NexusConfig, NexusType, StateNexus, UsSalesTaxPack,
    compute_fr_vat_id_from_siren, generate_fec_export,
};
use bomcad_compliance_global::{
    BrNfePack, InGstPack, MockNicIrpTransport, MockSefazTransport, compute_cnpj_with_check_digits,
    make_valid_gstin,
};
use bomcad_copilots::{
    ApprovalQueue, CopilotKind, ProposalAction, ProposalRequest, ProposalSeverity,
};
use bomcad_docs_pdf::extract_embedded_xml;
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompanyProfile, ComplianceArtifact, CompliancePack,
    Currency, EInvoiceTransport, ErpOrigin, FiscalPeriod, FxRate, InvoiceKind, JournalEntry,
    JournalLine, JsonlSqliteStore, PartId, PartyTaxInfo, PlantId, PlantProfile, Qty, Revision,
    Role, SqliteWalServerStore, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit, VendorId,
    WbsId, accounts,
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

    // Optional live read-only homesodamachine reconciliation when BOMCAD_HSM_ROOT is set.
    if let Some(hsm_path) = std::env::var_os("BOMCAD_HSM_ROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        && hsm_path.join("hardware/ledger/materials.json").is_file()
    {
        let hsm_ov = call(engine, json!({ "op": "erp.overview", "workspace": hsm_path }));
        assert_eq!(hsm_ov["ok"], true, "{hsm_ov}");
        assert_eq!(hsm_ov["result"]["mode"], "homesodamachine");
        let hsm = &hsm_ov["result"]["homesodamachine"];
        assert_eq!(hsm["is_clean"], true, "{hsm}");
        assert_eq!(hsm["purchase_spend_delta"], "0.00");
        assert!(hsm["parts_total"].as_u64().unwrap() > 0);
        assert!(hsm["events_ingested"].as_u64().unwrap() > 0);
    }

    unsafe { bc_engine_free(engine) };
}

#[test]
fn erp_ffi_copilots_live_queue_and_dry_run_preview() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("volttrack-copilots");
    let cache = tmp.path().join("cache");
    build_enterprise_workspace(&ws);

    let engine = new_engine(&cache);

    // 1. Fresh workspace with zero copilot.* events -> dry-run preview synthesizes real proposals
    //    from live SAP S/4+B1 anomalies & MRP shortages, plus lists all 6 printable PDF docs.
    let preview = call(engine, json!({ "op": "erp.copilots", "workspace": ws }));
    assert_eq!(preview["ok"], true, "{preview}");
    let pr = &preview["result"];
    assert_eq!(pr["source"], "dry_run_preview", "{pr}");
    assert_eq!(pr["rbac"]["agent_can_propose"], true);
    assert_eq!(pr["rbac"]["agent_can_approve"], false);
    assert_eq!(pr["rbac"]["agent_can_execute"], false);
    assert_eq!(pr["rbac"]["human_approval_required"], true);
    let preview_props = pr["proposals"].as_array().unwrap();
    assert!(
        !preview_props.is_empty(),
        "expected dry-run copilot proposals from live SAP/MRP anomalies: {pr}"
    );
    assert!(
        preview_props.iter().all(|p| p["status"] == "pending_approval"),
        "all dry-run proposals must await human approval: {preview_props:?}"
    );
    let docs = pr["documents"].as_array().unwrap();
    let doc_kinds: Vec<&str> = docs.iter().filter_map(|d| d["kind"].as_str()).collect();
    assert_eq!(
        doc_kinds,
        vec![
            "po",
            "packing-slip",
            "commercial-invoice",
            "coc",
            "hybrid-facturx",
            "traveler",
        ]
    );
    let hybrid_doc = docs.iter().find(|d| d["kind"] == "hybrid-facturx").unwrap();
    assert_eq!(hybrid_doc["embedded_xml_name"], "factur-x.xml");

    // 2. Persist real copilot.* events into server.sqlite (Role::Agent proposes; human Buyer approves).
    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let agent = Actor {
        id: "copilot-shortage-bot".into(),
        display_name: "Shortage Copilot".into(),
        roles: vec![Role::Agent],
        allowed_companies: Vec::new(),
        allowed_plants: Vec::new(),
    };
    let buyer = Actor {
        id: "human-buyer-us".into(),
        display_name: "Alice Buyer".into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let mut queue = ApprovalQueue::new();
    let p1 = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-FFI-001".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Expedite 5 EA VT-DRUM-600 for SO-2026-010".into(),
                summary: "Expedited replenishment closes April 14 shortage window.".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer, Role::Planner],
                evidence: json!({ "shortage_qty": "5", "recovery_days": 5 }),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-EXP-2026-99".into(),
                    vendor_id: VendorId::new("V-HEARTLAND"),
                    part_id: PartId::new("VT-DRUM-600"),
                    description: "600mm Cable Reel Drum (Expedite)".into(),
                    quantity: dec(5),
                    unit: Unit::Ea,
                    unit_price: dec(450),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 4, 9),
                    lead_days: 3,
                    expedite: true,
                },
            },
        )
        .unwrap();
    let p2 = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-FFI-002".into()),
                copilot_kind: CopilotKind::SapDirtyDataRepair,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Rescue B1 Monterrey stockout from US-01".into(),
                summary: "Transfer 5 EA VT-DRUM-600 across S/4 -> B1.".into(),
                severity: ProposalSeverity::Critical,
                required_human_roles: vec![Role::Buyer, Role::Planner],
                evidence: json!({ "b1_doc_num": "B1-SO-9001" }),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-RESCUE-9001".into(),
                    vendor_id: VendorId::new("V-HEARTLAND"),
                    part_id: PartId::new("VT-DRUM-600"),
                    description: "600mm Drum Rescue Replenishment".into(),
                    quantity: dec(5),
                    unit: Unit::Ea,
                    unit_price: dec(420),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 4, 10),
                    lead_days: 5,
                    expedite: false,
                },
            },
        )
        .unwrap();
    // Prove Role::Agent cannot approve, while human Buyer can approve p1.
    assert!(queue.approve(&store, &p1.id, &agent, None).is_err());
    queue
        .approve(&store, &p1.id, &buyer, Some("Approved expedite".into()))
        .unwrap();
    drop(store);

    // 3. erp.copilots now replays the live EventStore queue!
    let live = call(engine, json!({ "op": "erp.copilots", "workspace": ws }));
    assert_eq!(live["ok"], true, "{live}");
    let lr = &live["result"];
    assert_eq!(lr["source"], "event_store", "{lr}");
    assert_eq!(lr["summary"]["total"], 2);
    assert_eq!(lr["summary"]["approved"], 1);
    assert_eq!(lr["summary"]["pending_approval"], 1);
    let live_props = lr["proposals"].as_array().unwrap();
    let rec1 = live_props.iter().find(|p| p["id"] == p1.id).unwrap();
    assert_eq!(rec1["status"], "approved");
    assert_eq!(rec1["decided_by"], "human-buyer-us");
    let rec2 = live_props.iter().find(|p| p["id"] == p2.id).unwrap();
    assert_eq!(rec2["status"], "pending_approval");

    // Overview reflects live copilot queue summary too.
    let ov = call(
        engine,
        json!({ "op": "erp.overview", "workspace": ws, "include_hsm": false }),
    );
    assert_eq!(ov["ok"], true, "{ov}");
    assert_eq!(ov["result"]["phase2"]["copilots"]["total"], 2);
    assert_eq!(ov["result"]["phase2"]["copilots"]["pending_approval"], 1);
    assert_eq!(ov["result"]["phase2"]["copilots"]["approved"], 1);

    unsafe { bc_engine_free(engine) };
}

#[test]
fn erp_ffi_export_all_six_real_pdfs_including_hybrid_pdfa3b() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("volttrack-pdfs");
    let out_dir = ws.join("exported-pdfs");
    let cache = tmp.path().join("cache");
    build_enterprise_workspace(&ws);

    let engine = new_engine(&cache);

    for kind in [
        "po",
        "packing-slip",
        "commercial-invoice",
        "coc",
        "hybrid-facturx",
        "traveler",
    ] {
        let out_path = out_dir.join(format!("test-{kind}.pdf"));
        let res = call(
            engine,
            json!({
                "op": "erp.export_pdf",
                "workspace": ws,
                "kind": kind,
                "out_path": out_path,
            }),
        );
        assert_eq!(res["ok"], true, "export_pdf failed for {kind}: {res}");
        let r = &res["result"];
        assert_eq!(r["kind"], kind);
        assert_eq!(r["path"], out_path.to_string_lossy().as_ref());
        let bytes_len = r["bytes"].as_u64().unwrap() as usize;
        assert!(bytes_len > 1500, "{kind} PDF unexpectedly small: {bytes_len}");

        let raw = fs::read(&out_path).unwrap();
        assert_eq!(raw.len(), bytes_len);
        assert!(raw.starts_with(b"%PDF-1."), "{kind} missing %PDF header");
        let tail = String::from_utf8_lossy(&raw[raw.len().saturating_sub(64)..]);
        assert!(tail.contains("%%EOF"), "{kind} missing %%EOF trailer");

        if kind == "hybrid-facturx" {
            assert_eq!(r["embedded_xml_name"], "factur-x.xml");
            let (xml_name, xml_bytes) = extract_embedded_xml(&raw).unwrap();
            assert_eq!(xml_name, "factur-x.xml");
            let fr_pack = FrFacturXPack::default();
            let rep = fr_pack
                .validate_artifact(&ComplianceArtifact {
                    format: "factur-x-en16931-cii-xml".into(),
                    filename: xml_name,
                    mime_type: "application/xml".into(),
                    content: xml_bytes,
                    fiscal_uuid: None,
                    digital_signature: None,
                    validation: None,
                })
                .unwrap();
            assert!(
                rep.valid,
                "extracted PDF/A-3b factur-x.xml failed official xmllint XSD validation: {:?}",
                rep.errors
            );
        }
    }

    // Default cache path when out_path is omitted works too.
    let default_out = call(
        engine,
        json!({ "op": "erp.export_pdf", "workspace": ws, "kind": "traveler" }),
    );
    assert_eq!(default_out["ok"], true, "{default_out}");
    let default_path = default_out["result"]["path"].as_str().unwrap();
    assert!(Path::new(default_path).is_file());

    // Invalid PDF kind returns clean bad_request error.
    let bad = call(
        engine,
        json!({ "op": "erp.export_pdf", "workspace": ws, "kind": "nonexistent-doc" }),
    );
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["error"]["code"], "bad_request");

    unsafe { bc_engine_free(engine) };
}

#[test]
fn erp_ffi_audit_all_seven_compliance_jurisdictions() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("volttrack-7country");
    let cache = tmp.path().join("cache");
    // Starts with US, DE, MX artifacts on disk.
    build_enterprise_workspace(&ws);
    let comp_dir = ws.join("compliance");

    // 4. Add FR Factur-X EN 16931 CII XML + FR 18-column DGFiP FEC TXT
    let fr_seller_vat = compute_fr_vat_id_from_siren("732829320").unwrap();
    let fr_buyer_vat = compute_fr_vat_id_from_siren("552100554").unwrap();
    let fr_pack = FrFacturXPack::new(FrSellerConfig {
        siret: Some("73282932000074".into()),
        iban: "FR7630006000011234567890189".into(),
        bic: "AGRIFRPPXXX".into(),
        account_name: "VoltTrack Motion France SAS".into(),
        contact_name: "Camille Laurent".into(),
        contact_phone: "+33 1 42 68 50 10".into(),
        contact_email: "facturation-fr@volttrack.example".into(),
        profile: FacturXProfile::En16931,
    });
    let mut fr_invoice = TaxInvoice {
        invoice_id: "FR-FX-2026-0001".into(),
        company: CompanyCode::new("FR01"),
        series: "FX".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 7, 15, 10, 0, 0).unwrap(),
        due_date: d(2026, 8, 14),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Motion France SAS".into(),
            tax_id: fr_seller_vat,
            country_iso2: "FR".into(),
            postal_code: "75008".into(),
            state: "IDF".into(),
            city: "Paris".into(),
            street: "25 Rue du Faubourg Saint-Honore".into(),
            tax_regime: None,
            email: Some("facturation-fr@volttrack.example".into()),
            electronic_address: Some("facturation-fr@volttrack.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Lyon Port Systems SAS".into(),
            tax_id: fr_buyer_vat,
            country_iso2: "FR".into(),
            postal_code: "69002".into(),
            state: "ARA".into(),
            city: "Lyon".into(),
            street: "14 Rue de la Republique".into(),
            tax_regime: None,
            email: Some("ap@lyon-port.example".into()),
            electronic_address: Some("ap@lyon-port.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("BC-LYON-0742".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "Enrouleur de cable motorise 600mm".into(),
            quantity: dec(2),
            unit: Unit::Ea,
            unit_price: dec(6400),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030099".into()),
            tax_category: "S".into(),
            tax_rate: Decimal::new(20, 2),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("BC-LYON-0742".into()),
        reference_so: Some("SO-FR-001".into()),
        wbs_id: None,
        partner_company: None,
    };
    fr_pack.calculate_tax(&mut fr_invoice).unwrap();
    let fr_art = fr_pack
        .generate_einvoice_with_profile(&fr_invoice, FacturXProfile::En16931)
        .unwrap();
    fs::write(comp_dir.join("fr-facturx-2026-001.xml"), &fr_art.content).unwrap();

    let fec_je = JournalEntry {
        id: "JE-FR-001".into(),
        company: CompanyCode::new("FR01"),
        posting_date: d(2026, 7, 15),
        document_date: d(2026, 7, 15),
        period: FiscalPeriod::new(2026, 7).unwrap(),
        reference: "FR-FX-2026-0001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::ACCOUNTS_RECEIVABLE, dec(15360), Currency::EUR, "Client Lyon Port"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, dec(12800), Currency::EUR, "Vente enrouleurs"),
            JournalLine::credit(accounts::TAX_PAYABLE, dec(2560), Currency::EUR, "TVA collectee 20%"),
        ],
        posted_by: "comptable-fr".into(),
    };
    let fec_bundle = generate_fec_export(&FecExportRequest {
        siren: "732829320".into(),
        closing_date: d(2026, 12, 31),
        company: CompanyCode::new("FR01"),
        journal_entries: vec![fec_je],
        entry_metadata: BTreeMap::from([(
            "JE-FR-001".into(),
            FecJournalMetadata {
                journal_code: "VE".into(),
                journal_lib: "Journal des Ventes".into(),
                valid_date: Some(d(2026, 7, 15)),
                comp_aux_num: Some("C-LYON-01".into()),
                comp_aux_lib: Some("Lyon Port Systems SAS".into()),
                ecriture_let: None,
                date_let: None,
            },
        )]),
        account_labels: BTreeMap::new(),
    })
    .unwrap();
    fs::write(comp_dir.join(&fec_bundle.filename), &fec_bundle.content).unwrap();

    // 5. Add IT FatturaPA v1.2.2 XML (SDI FPR12)
    let it_pack = ItFatturaPaPack::new(ItSellerConfig {
        regime_fiscale: "RF01".into(),
        rea_ufficio: Some("MI".into()),
        rea_numero: Some("2104590".into()),
        iban: "IT60X0542811101000000123456".into(),
        bic: "BCITITMMXXX".into(),
        istituto_finanziario: "Intesa Sanpaolo S.p.A.".into(),
        telefono: "0212345678".into(),
        email: "fatturazione-it@volttrack.example".into(),
        transmission_format: Some(FatturaPaFormat::Fpr12),
    });
    let mut it_invoice = TaxInvoice {
        invoice_id: "IT-FPA-2026-0001".into(),
        company: CompanyCode::new("IT01"),
        series: "IT".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 8, 12, 11, 30, 0).unwrap(),
        due_date: d(2026, 9, 11),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Motion Italia S.r.l.".into(),
            tax_id: "IT12345670157".into(),
            country_iso2: "IT".into(),
            postal_code: "20121".into(),
            state: "MI".into(),
            city: "Milano".into(),
            street: "Via Monte Napoleone 12".into(),
            tax_regime: Some("RF01".into()),
            email: Some("fatturazione-it@volttrack.example".into()),
            electronic_address: Some("SUBM70N".into()),
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Automazione Portuale Genova S.p.A.".into(),
            tax_id: "IT09876540155".into(),
            country_iso2: "IT".into(),
            postal_code: "16121".into(),
            state: "GE".into(),
            city: "Genova".into(),
            street: "Via XX Settembre 44".into(),
            tax_regime: None,
            email: Some("fatture@automazione-ge.pec.it".into()),
            electronic_address: Some("SUBM70N".into()),
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Bonifico 30 gg".into(),
        payment_method: "MP05".into(),
        payment_form: "MP05".into(),
        buyer_reference: Some("ORD-GE-410".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-SLIPRING-8P"),
            description: "Collettore rotante ATEX 8 poli 400A".into(),
            quantity: dec(5),
            unit: Unit::Ea,
            unit_price: dec(920),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030099".into()),
            tax_category: "S".into(),
            tax_rate: Decimal::new(22, 2),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("ORD-GE-410".into()),
        reference_so: Some("SO-IT-001".into()),
        wbs_id: None,
        partner_company: None,
    };
    it_pack.calculate_tax(&mut it_invoice).unwrap();
    let it_art = it_pack
        .generate_einvoice_with_format(&it_invoice, FatturaPaFormat::Fpr12)
        .unwrap();
    fs::write(comp_dir.join("it-fatturapa-2026-001.xml"), &it_art.content).unwrap();

    // 6. Add BR SEFAZ NF-e 4.00 XML (<nfeProc> authorized + OpenSSL XMLDSig + Chave mod-11)
    let br_pack = BrNfePack::new();
    let sefaz = MockSefazTransport::new();
    let brl = Currency::new("BRL").unwrap();
    let mut br_invoice = TaxInvoice {
        invoice_id: "BR-NFE-2026-0001".into(),
        company: CompanyCode::new("BR01"),
        series: "1".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 9, 10, 14, 20, 0).unwrap(),
        due_date: d(2026, 10, 10),
        currency: brl,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VOLTTRACK MOTION SYSTEMS DO BRASIL LTDA".into(),
            tax_id: compute_cnpj_with_check_digits("112223330001").unwrap(),
            country_iso2: "BR".into(),
            postal_code: "01310-100".into(),
            state: "SP".into(),
            city: "Sao Paulo".into(),
            street: "Avenida Paulista, 1578".into(),
            tax_regime: Some("3".into()),
            email: Some("fiscal-br@volttrack.example".into()),
            electronic_address: Some("110042490114".into()),
            electronic_scheme: Some("IE".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "SANTOS TERMINAIS PORTUARIOS SA".into(),
            tax_id: compute_cnpj_with_check_digits("223334440001").unwrap(),
            country_iso2: "BR".into(),
            postal_code: "13010-111".into(),
            state: "SP".into(),
            city: "Campinas".into(),
            street: "Rua Barao de Jaguara, 901".into(),
            tax_regime: Some("3".into()),
            email: Some("nfe@santosportos.example".into()),
            electronic_address: Some("244123456118".into()),
            electronic_scheme: Some("IE".into()),
            exemption_certificate: None,
        },
        payment_terms: "30 dias boleto".into(),
        payment_method: "BOLETO".into(),
        payment_form: "15".into(),
        buyer_reference: Some("PO-BR-01".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "Enrolador de Cabo Motorizado 600mm".into(),
            quantity: dec(2),
            unit: Unit::Ea,
            unit_price: dec(32000),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030090".into()),
            tax_category: String::new(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-BR-01".into()),
        reference_so: Some("SO-BR-001".into()),
        wbs_id: None,
        partner_company: None,
    };
    br_pack.calculate_tax(&mut br_invoice).unwrap();
    let br_pre = br_pack.generate_einvoice(&br_invoice).unwrap();
    let br_proc = sefaz.submit(br_pre).unwrap();
    fs::write(comp_dir.join("br-nfe-2026-001.xml"), &br_proc.content).unwrap();

    // 7. Add IN NIC GST e-Invoice v1.1 JSON (JSON Schema + SHA-256 IRN + OpenSSL RS256 JWT)
    let in_pack = InGstPack::new();
    let nic_irp = MockNicIrpTransport::new();
    let inr = Currency::new("INR").unwrap();
    let mut in_invoice = TaxInvoice {
        invoice_id: "IN-GST-2026-0001".into(),
        company: CompanyCode::new("IN01"),
        series: "VTIN".into(),
        folio: "2601".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 10, 14, 9, 45, 0).unwrap(),
        due_date: d(2026, 11, 13),
        currency: inr,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Motion India Private Limited".into(),
            tax_id: make_valid_gstin("29AABCV4829A1Z").unwrap(),
            country_iso2: "IN".into(),
            postal_code: "560001".into(),
            state: "KA".into(),
            city: "Bengaluru".into(),
            street: "42 Peenya Industrial Area".into(),
            tax_regime: None,
            email: Some("gst-in@volttrack.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Nhava Sheva Crane Drives Limited".into(),
            tax_id: make_valid_gstin("27AADCM9012B1Z").unwrap(),
            country_iso2: "IN".into(),
            postal_code: "400001".into(),
            state: "MH".into(),
            city: "Mumbai".into(),
            street: "18 Nariman Point Tower".into(),
            tax_regime: None,
            email: Some("ap@nhavasheva.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30 RTGS".into(),
        payment_method: "RTGS".into(),
        payment_form: "RTGS".into(),
        buyer_reference: Some("PO-IN-88".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "ATEX Motorized Cable Reel 600mm".into(),
            quantity: dec(2),
            unit: Unit::Ea,
            unit_price: dec(520000),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030090".into()),
            tax_category: String::new(),
            tax_rate: Decimal::new(18, 2),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-IN-88".into()),
        reference_so: Some("SO-IN-001".into()),
        wbs_id: None,
        partner_company: None,
    };
    in_pack.calculate_tax(&mut in_invoice).unwrap();
    let in_pre = in_pack.generate_einvoice(&in_invoice).unwrap();
    let in_signed = nic_irp.submit(in_pre).unwrap();
    fs::write(comp_dir.join("in-gst-einvoice-2026-001.json"), &in_signed.content).unwrap();

    // Bonus: Add MX SAT Cancellation Acuse XML to prove Acuse XMLDSig + W3C XSD validation!
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();
    let cancel_art = mx_pack
        .generate_cancellation(&CfdiCancellationRequest {
            rfc_emisor: "VTM200101AB1".into(),
            fecha: Utc.with_ymd_and_hms(2026, 5, 21, 9, 0, 0).unwrap(),
            folios: vec![CfdiCancellationFolio {
                uuid: "11111111-2222-4333-8444-555555555555".into(),
                motivo: CfdiCancellationMotivo::ErrorsWithoutRelation,
                folio_sustitucion: None,
            }],
        })
        .unwrap();
    let acuse = pac.cancel_cfdi(&cancel_art).unwrap();
    fs::write(comp_dir.join("mx-cancel-2026-001.xml"), acuse.xml.as_bytes()).unwrap();

    let engine = new_engine(&cache);
    let audit = call(engine, json!({ "op": "erp.audit", "workspace": ws }));
    assert_eq!(audit["ok"], true, "{audit}");
    let comp = &audit["result"]["compliance"];
    assert_eq!(comp["total_count"], 9, "{comp}");
    assert_eq!(comp["passed_count"], 9, "{comp}");
    assert_eq!(comp["failed_count"], 0, "{comp}");
    assert_eq!(
        comp["jurisdictions_supported"],
        json!(["US", "DE", "MX", "FR", "IT", "BR", "IN"])
    );
    let by_jur = comp["by_jurisdiction"].as_object().unwrap();
    for code in ["US", "DE", "MX", "FR", "IT", "BR", "IN"] {
        let entry = by_jur.get(code).unwrap_or_else(|| panic!("missing jurisdiction {code} in {by_jur:?}"));
        assert!(
            entry["passed"].as_u64().unwrap() >= 1 && entry["passed"] == entry["total"],
            "jurisdiction {code} not 100% valid: {entry}"
        );
    }

    let artifacts = comp["artifacts"].as_array().unwrap();
    assert!(artifacts.iter().any(|a| a["jurisdiction"] == "FR" && a["format"].as_str().unwrap().contains("Factur-X")));
    assert!(artifacts.iter().any(|a| a["jurisdiction"] == "FR" && a["format"].as_str().unwrap().contains("FEC")));
    assert!(artifacts.iter().any(|a| a["jurisdiction"] == "IT" && a["valid"] == true));
    assert!(artifacts.iter().any(|a| a["jurisdiction"] == "BR" && a["valid"] == true && a["fiscal_uuid"].as_str().unwrap().len() == 44));
    assert!(artifacts.iter().any(|a| a["jurisdiction"] == "IN" && a["valid"] == true && a["fiscal_uuid"].as_str().unwrap().len() == 64));

    unsafe { bc_engine_free(engine) };
}

fn decompress_pdf_text_streams(pdf_bytes: &[u8]) -> String {
    use std::io::Read;
    let mut out = String::from_utf8_lossy(pdf_bytes).into_owned();
    let mut i = 0usize;
    let marker = b"stream";
    let end_marker = b"endstream";
    while i + marker.len() < pdf_bytes.len() {
        if &pdf_bytes[i..i + marker.len()] == marker {
            let mut start = i + marker.len();
            if start < pdf_bytes.len() && pdf_bytes[start] == b'\r' {
                start += 1;
            }
            if start < pdf_bytes.len() && pdf_bytes[start] == b'\n' {
                start += 1;
            }
            if let Some(rel_end) = pdf_bytes[start..]
                .windows(end_marker.len())
                .position(|w| w == end_marker)
            {
                let mut slice = &pdf_bytes[start..start + rel_end];
                while slice.ends_with(b"\n") || slice.ends_with(b"\r") {
                    slice = &slice[..slice.len() - 1];
                }
                let mut decoder = flate2::read::ZlibDecoder::new(slice);
                let mut buf = Vec::new();
                if decoder.read_to_end(&mut buf).is_ok() {
                    out.push('\n');
                    out.push_str(&String::from_utf8_lossy(&buf));
                }
                i = start + rel_end + end_marker.len();
                continue;
            }
        }
        i += 1;
    }
    out
}

#[test]
fn rt3_p0_05_ffi_export_pdf_confines_out_path_against_traversal_and_symlinks() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    let cache = tmp.path().join("cache");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(ws.join("state")).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let _ = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();

    let engine = new_engine(&cache);

    // 1. Absolute path outside workspace & cache -> rejected!
    let outside_pdf = outside.join("escaped.pdf");
    let res_abs = call(
        engine,
        json!({
            "op": "erp.export_pdf",
            "workspace": ws,
            "kind": "po",
            "out_path": outside_pdf,
        }),
    );
    assert_eq!(res_abs["ok"], false, "outside absolute out_path must fail: {res_abs}");
    assert!(!outside_pdf.exists());

    // 2. Relative `..` traversal -> rejected!
    let res_dotdot = call(
        engine,
        json!({
            "op": "erp.export_pdf",
            "workspace": ws,
            "kind": "po",
            "out_path": "../outside/escaped2.pdf",
        }),
    );
    assert_eq!(res_dotdot["ok"], false, "dotdot out_path must fail: {res_dotdot}");
    assert!(!outside.join("escaped2.pdf").exists());

    // 3. Non-.pdf extension -> rejected!
    let res_ext = call(
        engine,
        json!({
            "op": "erp.export_pdf",
            "workspace": ws,
            "kind": "po",
            "out_path": ws.join("out/not_a_pdf.txt"),
        }),
    );
    assert_eq!(res_ext["ok"], false, "non-.pdf out_path must fail: {res_ext}");

    // 4. Symlink inside workspace pointing outside -> rejected!
    #[cfg(unix)]
    {
        let sym_target = outside.join("sym_victim.pdf");
        let sym_link = ws.join("out_sym.pdf");
        std::os::unix::fs::symlink(&sym_target, &sym_link).unwrap();
        let res_sym = call(
            engine,
            json!({
                "op": "erp.export_pdf",
                "workspace": ws,
                "kind": "po",
                "out_path": sym_link,
            }),
        );
        assert_eq!(res_sym["ok"], false, "symlink out_path must fail: {res_sym}");
        assert!(!sym_target.exists());
    }

    // 5. Valid path inside workspace succeeds.
    let valid_pdf = ws.join("out/valid-po.pdf");
    let res_ok = call(
        engine,
        json!({
            "op": "erp.export_pdf",
            "workspace": ws,
            "kind": "po",
            "out_path": valid_pdf,
        }),
    );
    assert_eq!(res_ok["ok"], true, "valid out_path failed: {res_ok}");
    assert!(fs::read(&valid_pdf).unwrap().starts_with(b"%PDF-1."));

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt3_p1_03_ffi_non_volttrack_workspace_pdfs_have_zero_volttrack_demo_data() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("acme_ws");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(ws.join("state")).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let state_json = json!({
        "schema_version": 1,
        "workspace_name": "ACME Precision Hydraulics",
        "fiscal_year": 2026,
        "companies": [
            {
                "code": "ACUS",
                "legal_name": "ACME US Hydraulics Inc.",
                "country_iso2": "US",
                "functional_currency": "USD",
                "tax_id": "12-3456789",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            },
            {
                "code": "ACDE",
                "legal_name": "ACME DE GmbH",
                "country_iso2": "DE",
                "functional_currency": "EUR",
                "tax_id": "DE123456789",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            }
        ],
        "plants": [
            {
                "id": "AC-US-01",
                "company": "ACUS",
                "name": "ACME Austin Plant",
                "city": "Austin",
                "country_iso2": "US",
                "calendar_id": "US-STD",
                "default_storage_location": "RAW1"
            },
            {
                "id": "AC-DE-01",
                "company": "ACDE",
                "name": "ACME Munich Plant",
                "city": "Munich",
                "country_iso2": "DE",
                "calendar_id": "DE-STD",
                "default_storage_location": "RAW1"
            }
        ],
        "purchase_orders": [
            {
                "id": "PO-ACME-2026-001",
                "company": "ACUS",
                "plant": "AC-US-01",
                "vendor_id": "VEND-ACME-1",
                "currency": "USD",
                "functional_currency": "USD",
                "fx_rate_to_functional": "1",
                "status": "approved",
                "lines": [
                    {
                        "line_no": 1,
                        "part_id": "ACME-VALVE-500",
                        "description": "ACME Hydraulic Control Valve 500",
                        "ordered_qty": "6",
                        "received_qty": "0",
                        "invoiced_qty": "0",
                        "unit": "ea",
                        "unit_price": "425.00"
                    }
                ],
                "receipts": [],
                "created_by": "buyer-acme",
                "created_at": "2026-03-10T10:00:00Z"
            }
        ]
    });
    fs::write(
        ws.join("state/erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();

    let engine = new_engine(&cache);
    let forbidden = [
        "VoltTrack",
        "Midwest Industrial Cranes",
        "Klara Weber",
        "Lyon Port Systems",
        "VT-MCR-600",
        "Elena Rostova",
        "Camille Laurent",
        "Heartland Steel",
    ];

    for kind in [
        "po",
        "packing-slip",
        "commercial-invoice",
        "coc",
        "hybrid-facturx",
        "traveler",
    ] {
        let out_path = ws.join(format!("out/acme-{kind}.pdf"));
        let res = call(
            engine,
            json!({
                "op": "erp.export_pdf",
                "workspace": ws,
                "kind": kind,
                "out_path": out_path,
            }),
        );
        assert_eq!(res["ok"], true, "FFI export_pdf failed for {kind}: {res}");
        let bytes = fs::read(&out_path).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.7"));
        let text = decompress_pdf_text_streams(&bytes);
        assert!(
            text.contains("ACME"),
            "FFI {kind} PDF should render workspace ACME data"
        );
        for bad in forbidden {
            assert!(
                !text.contains(bad),
                "FFI {kind} PDF leaked hardcoded VoltTrack demo string '{bad}' on non-VoltTrack workspace"
            );
        }
    }

    unsafe { bc_engine_free(engine) };
}

// ============================================================================
// RT3-P2-006: `erp.export_pdf` sanitizes default_filename stems & confines
// default output paths strictly inside `cache_dir` when `out_path` is omitted.
// ============================================================================

#[test]
fn rt3_p2_006_ffi_export_pdf_default_out_path_sanitizes_and_confines_document_ids() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws_escape");
    let cache = tmp.path().join("sub_cache");
    fs::create_dir_all(ws.join("state")).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let state_json = json!({
        "schema_version": 1,
        "workspace_name": "FFI Confinement Test",
        "fiscal_year": 2026,
        "companies": [
            {
                "code": "US01",
                "legal_name": "Confinement Corp.",
                "country_iso2": "US",
                "functional_currency": "USD",
                "tax_id": "12-3456789",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            }
        ],
        "plants": [
            {
                "id": "US-01",
                "company": "US01",
                "name": "Plant 1",
                "city": "Austin",
                "country_iso2": "US",
                "calendar_id": "US-STD",
                "default_storage_location": "RAW1"
            }
        ],
        "purchase_orders": [
            {
                "id": "../../escaped_po",
                "company": "US01",
                "plant": "US-01",
                "vendor_id": "V-01",
                "currency": "USD",
                "functional_currency": "USD",
                "fx_rate_to_functional": "1",
                "status": "approved",
                "lines": [
                    {
                        "line_no": 1,
                        "part_id": "PART-01",
                        "description": "Bracket",
                        "ordered_qty": "2",
                        "received_qty": "0",
                        "invoiced_qty": "0",
                        "unit": "ea",
                        "unit_price": "100.00"
                    }
                ],
                "receipts": [],
                "created_by": "buyer",
                "created_at": "2026-03-10T10:00:00Z"
            }
        ],
        "work_orders": [
            {
                "id": "/tmp/abs_escaped_wo",
                "company": "US01",
                "plant": "US-01",
                "part_id": "../../escaped_part",
                "revision": "A",
                "routing_id": "RTG-1",
                "planned_qty": { "value": "1", "unit": "ea" },
                "completed_qty": "0",
                "scrapped_qty": "0",
                "currency": "USD",
                "functional_currency": "USD",
                "fx_rate": "1",
                "standard_unit_cost": "100.00",
                "status": "released",
                "planned_start": "2026-03-10",
                "planned_due": "2026-03-20",
                "reservations": [],
                "confirmations": [],
                "wip_material_cost": "0",
                "wip_labor_cost": "0",
                "wip_machine_cost": "0",
                "wip_scrapped_cost": "0",
                "wip_completed_fg_cost": "0",
                "variance_posted": "0",
                "wip_functional_balance": "0"
            }
        ]
    });
    fs::write(
        ws.join("state/erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();
    let _ = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();

    let engine = new_engine(&cache);
    let canon_cache = fs::canonicalize(&cache).unwrap();

    for kind in ["po", "coc", "traveler"] {
        let res = call(
            engine,
            json!({
                "op": "erp.export_pdf",
                "workspace": ws,
                "kind": kind,
            }),
        );
        assert_eq!(res["ok"], true, "export_pdf ({kind}) failed: {res}");
        let written = PathBuf::from(res["result"]["path"].as_str().unwrap());
        let canon_written = fs::canonicalize(&written).unwrap();
        assert!(
            canon_written.starts_with(canon_cache.join("docs")),
            "default PDF export for {kind} escaped cache_dir/docs: {}",
            canon_written.display()
        );
        let bytes = fs::read(&canon_written).unwrap();
        assert!(bytes.starts_with(b"%PDF-1."));
    }
    assert!(
        !tmp.path().join("escaped_po.pdf").exists(),
        "path traversal escaped outside cache_dir!"
    );
    assert!(
        !Path::new("/tmp/abs_escaped_wo.pdf").exists(),
        "absolute WO ID escaped outside cache_dir!"
    );

    // If `<cache>/docs` is a symlink pointing outside `cache_dir`, omitting `out_path` MUST be rejected!
    #[cfg(unix)]
    {
        let sym_cache = tmp.path().join("sym_cache");
        let outside_dir = tmp.path().join("outside_sink");
        fs::create_dir_all(&sym_cache).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        std::os::unix::fs::symlink(&outside_dir, sym_cache.join("docs")).unwrap();

        let sym_engine = new_engine(&sym_cache);
        let res = call(
            sym_engine,
            json!({
                "op": "erp.export_pdf",
                "workspace": ws,
                "kind": "po",
            }),
        );
        assert_eq!(
            res["ok"], false,
            "omitting out_path into symlinked cache_dir/docs must be rejected: {res}"
        );
        assert!(
            fs::read_dir(&outside_dir).unwrap().next().is_none(),
            "zero files may be written into symlink target outside cache_dir"
        );
        unsafe { bc_engine_free(sym_engine) };
    }

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt3_p8_p1_01_ffi_mx_acuse_validator_accepts_default_ns_and_rejects_malformed_self_signed() {
    use bomcad_compliance::{CsdCredentials, xml_util::canonicalize_xml_c14n};
    use std::io::Write;
    use std::process::{Command, Stdio};

    let sha256_b64 = |data: &[u8]| -> String {
        let mut dgst = Command::new("openssl")
            .args(["dgst", "-sha256", "-binary"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn openssl dgst");
        dgst.stdin.as_mut().unwrap().write_all(data).unwrap();
        let digest_out = dgst.wait_with_output().unwrap();
        assert!(digest_out.status.success());

        let mut b64 = Command::new("openssl")
            .args(["base64", "-A"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn openssl base64");
        b64.stdin
            .as_mut()
            .unwrap()
            .write_all(&digest_out.stdout)
            .unwrap();
        let b64_out = b64.wait_with_output().unwrap();
        assert!(b64_out.status.success());
        String::from_utf8(b64_out.stdout).unwrap().trim().to_string()
    };

    let csd = CsdCredentials::generate_rsa2048("BMM200101AB1", "TEST", "30001000000500003416")
        .expect("generate test CSD");

    let sign_acuse = |unsigned: &str, default_ns: bool| -> String {
        let c14n = canonicalize_xml_c14n(unsigned).expect("c14n unsigned");
        let digest = sha256_b64(&c14n);
        let sig_xml = if default_ns {
            let si = format!(
                "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\"><CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><Reference URI=\"\"><Transforms><Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></Transforms><DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><DigestValue>{digest}</DigestValue></Reference></SignedInfo>"
            );
            let si_inner = si.replacen(
                "<SignedInfo xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
                "<SignedInfo>",
                1,
            );
            let c14n_si = canonicalize_xml_c14n(&si).unwrap();
            let sig_val = csd
                .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
                .unwrap();
            format!(
                "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<SignatureValue>{sig_val}</SignatureValue><KeyInfo><X509Data><X509Certificate>{}</X509Certificate></X509Data></KeyInfo></Signature>",
                csd.cert_der_b64
            )
        } else {
            let si = format!(
                "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\"><ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/><ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/><ds:Reference URI=\"\"><ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><ds:Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/></ds:Transforms><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
            );
            let si_inner = si.replacen(
                "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">",
                "<ds:SignedInfo>",
                1,
            );
            let c14n_si = canonicalize_xml_c14n(&si).unwrap();
            let sig_val = csd
                .sign_sha256_base64(std::str::from_utf8(&c14n_si).unwrap())
                .unwrap();
            format!(
                "<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{si_inner}<ds:SignatureValue>{sig_val}</ds:SignatureValue><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></ds:Signature>",
                csd.cert_der_b64
            )
        };
        let pos = unsigned.rfind("</Acuse>").unwrap();
        format!("{}{}{}", &unsigned[..pos], sig_xml, &unsigned[pos..])
    };

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws-acuse");
    let cache = tmp.path().join("cache-acuse");
    let comp_dir = ws.join("compliance");
    fs::create_dir_all(&comp_dir).unwrap();
    fs::create_dir_all(ws.join("state")).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::write(ws.join("state/erp_state.json"), "{}").unwrap();
    let _ = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();

    // 1. Valid default-namespace <Signature xmlns="http://www.w3.org/2000/09/xmldsig#"> Acuse
    //    with a decoy comment MUST pass in bomcad-ffi (`erp.audit` & `erp.overview`).
    let valid_default_ns = sign_acuse(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse xmlns=\"http://cancelacfd.sat.gob.mx\" RfcEmisor=\"BMM200101AB1\" Fecha=\"2026-07-15T10:00:00\"><!-- <ds:Signature>decoy</ds:Signature> --><Folios><UUID>11111111-2222-4333-8444-555555555555</UUID><EstatusUUID>201</EstatusUUID></Folios></Acuse>\n",
        true,
    );
    fs::write(comp_dir.join("mx-cancel-acuse-valid.xml"), &valid_default_ns).unwrap();

    // 2. Malformed self-signed Acuse missing xmlns, with invalid RfcEmisor, garbage fractional
    //    Fecha, decoy comment UUID/EstatusUUID, and invalid real Folios MUST fail!
    let malformed_self_signed = sign_acuse(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Acuse RfcEmisor=\"!!!!!!!!!!!!\" Fecha=\"2026-07-15T10:00:00.GARBAGE\"><!-- <UUID>11111111-2222-4333-8444-555555555555</UUID><EstatusUUID>201</EstatusUUID> --><Folios><UUID>INVALID</UUID><EstatusUUID>999</EstatusUUID></Folios></Acuse>\n",
        false,
    );
    fs::write(comp_dir.join("mx-cancel-acuse-bad.xml"), &malformed_self_signed).unwrap();

    let engine = new_engine(&cache);
    let audit = call(engine, json!({ "op": "erp.audit", "workspace": ws }));
    assert_eq!(audit["ok"], true, "{audit}");
    let comp = &audit["result"]["compliance"];
    assert_eq!(comp["total_count"], 2, "{comp}");
    assert_eq!(comp["passed_count"], 1, "{comp}");
    assert_eq!(comp["failed_count"], 1, "{comp}");

    let artifacts = comp["artifacts"].as_array().unwrap();
    let valid_art = artifacts
        .iter()
        .find(|a| a["filename"] == "mx-cancel-acuse-valid.xml")
        .expect("valid default-ns acuse present");
    assert_eq!(
        valid_art["valid"], true,
        "valid default-namespace <Signature> Acuse must pass in FFI: {valid_art}"
    );

    let bad_art = artifacts
        .iter()
        .find(|a| a["filename"] == "mx-cancel-acuse-bad.xml")
        .expect("malformed self-signed acuse present");
    assert_eq!(
        bad_art["valid"], false,
        "malformed self-signed Acuse must be rejected in FFI: {bad_art}"
    );
    let errs: Vec<&str> = bad_art["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(errs.iter().any(|e| e.contains("xmlns")), "missing xmlns error: {errs:?}");
    assert!(errs.iter().any(|e| e.contains("RfcEmisor")), "missing RfcEmisor error: {errs:?}");
    assert!(errs.iter().any(|e| e.contains("Fecha")), "missing Fecha error: {errs:?}");
    assert!(errs.iter().any(|e| e.contains("INVALID")), "missing UUID error: {errs:?}");
    assert!(errs.iter().any(|e| e.contains("999")), "missing EstatusUUID error: {errs:?}");

    // Verify `erp.overview` reports the exact same pass/fail counts.
    let overview = call(engine, json!({ "op": "erp.overview", "workspace": ws }));
    assert_eq!(overview["ok"], true, "{overview}");
    assert_eq!(overview["result"]["compliance"]["passed"], 1, "{overview}");
    assert_eq!(overview["result"]["compliance"]["failed"], 1, "{overview}");
    assert_eq!(overview["result"]["compliance"]["total"], 2, "{overview}");

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt3_p9_p1_01_ffi_compliance_honors_metadata_root_element_and_fails_missing_files() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws-rt3-p9-p1-01");
    let cache = tmp.path().join("cache-rt3-p9-p1-01");
    let comp_dir = ws.join("compliance");
    fs::create_dir_all(&comp_dir).unwrap();
    fs::create_dir_all(ws.join("state")).unwrap();
    fs::create_dir_all(&cache).unwrap();
    let _ = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();

    // Generate a REAL valid German XRechnung 3.0 UBL 2.1 invoice whose line description contains
    // decoy strings ("CrossIndustryInvoice" and "FatturaElettronica") AND save it under filename
    // `fr-export-2026-001.xml` (which starts with `fr-`!).
    let de_pack = DeEuCompliancePack::default();
    let mut de_inv = TaxInvoice {
        invoice_id: "DE-XR-2026-P9".into(),
        company: CompanyCode::new("DE01"),
        series: "XR".into(),
        folio: "P9".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 7, 15, 10, 0, 0).unwrap(),
        due_date: d(2026, 8, 14),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Motion GmbH".into(),
            tax_id: "DE123456789".into(),
            country_iso2: "DE".into(),
            postal_code: "20457".into(),
            state: "HH".into(),
            city: "Hamburg".into(),
            street: "Am Sandtorkai 10".into(),
            tax_regime: None,
            email: Some("rechnungen@volttrack.example".into()),
            electronic_address: Some("rechnungen@volttrack.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "Nordsee Kranbau GmbH".into(),
            tax_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "28195".into(),
            state: "HB".into(),
            city: "Bremen".into(),
            street: "Hafenstr 22".into(),
            tax_regime: None,
            email: Some("ap@nordsee-kran.example".into()),
            electronic_address: Some("ap@nordsee-kran.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-CBL-1"),
            description: "Adapter compatible with CrossIndustryInvoice and FatturaElettronica".into(),
            quantity: dec(1),
            unit: Unit::Ea,
            unit_price: dec(1000),
            line_total: Decimal::ZERO,
            commodity_code: Some("85030099".into()),
            tax_category: "S".into(),
            tax_rate: Decimal::new(19, 2),
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-DE-1".into()),
        reference_so: Some("SO-DE-1".into()),
        wbs_id: None,
        partner_company: None,
    };
    de_pack.calculate_tax(&mut de_inv).unwrap();
    let de_art = de_pack.generate_einvoice(&de_inv).unwrap();
    // Write 1) with explicit metadata in erp_state.json AND `fr-` prefix; 2) without metadata AND `fr-` prefix!
    fs::write(comp_dir.join("fr-export-2026-001.xml"), &de_art.content).unwrap();
    fs::write(comp_dir.join("fr-export-no-meta.xml"), &de_art.content).unwrap();

    // State declares explicit DE metadata for fr-export-2026-001.xml AND a ghost record for a missing file marked valid=true!
    let state_json = json!({
        "compliance_records": [
            {
                "id": "COMP-DE-1",
                "jurisdiction": "DE",
                "format": "xrechnung-3.0-ubl-2.1",
                "filename": "fr-export-2026-001.xml",
                "company": "DE01",
                "invoice_id": "DE-XR-2026-P9",
                "valid": true,
                "validator": "xmllint",
                "errors": [],
                "warnings": [],
                "summary": "DE XRechnung"
            },
            {
                "id": "COMP-MISSING-1",
                "jurisdiction": "DE",
                "format": "xrechnung-3.0-ubl-2.1",
                "filename": "does-not-exist-on-disk.xml",
                "company": "DE01",
                "invoice_id": "DE-MISSING",
                "valid": true,
                "validator": "xmllint",
                "errors": [],
                "warnings": [],
                "summary": "Previously valid"
            }
        ]
    });
    fs::write(ws.join("state/erp_state.json"), serde_json::to_string_pretty(&state_json).unwrap()).unwrap();

    let engine = new_engine(&cache);
    let audit = call(engine, json!({ "op": "erp.audit", "workspace": ws }));
    assert_eq!(audit["ok"], true, "{audit}");
    let comp = &audit["result"]["compliance"];
    let artifacts = comp["artifacts"].as_array().unwrap();
    assert_eq!(comp["total_count"], 3, "{comp}");
    assert_eq!(comp["passed_count"], 2, "{comp}");
    assert_eq!(comp["failed_count"], 1, "{comp}");

    for fname in ["fr-export-2026-001.xml", "fr-export-no-meta.xml"] {
        let art = artifacts
            .iter()
            .find(|a| a["filename"] == fname)
            .expect("DE UBL artifact must be audited");
        assert_eq!(art["jurisdiction"], "DE", "must route to DE, got {art}");
        assert_eq!(art["valid"], true, "valid DE UBL must pass despite fr- prefix and body substrings: {art}");
    }

    let missing_art = artifacts
        .iter()
        .find(|a| a["filename"] == "does-not-exist-on-disk.xml")
        .expect("missing compliance record must appear");
    assert_eq!(
        missing_art["valid"], false,
        "missing compliance file MUST fail validation instead of copying valid=true: {missing_art}"
    );
    assert!(
        missing_art["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e.as_str().unwrap_or("").contains("file missing or unreadable")),
        "missing compliance file must report file missing or unreadable: {missing_art}"
    );

    unsafe { bc_engine_free(engine) };
}

#[test]
fn erp_ffi_wave9_parity_fec_consolidation_date_and_sap_cad_drift() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-parity");
    let cache = tmp.path().join("cache");
    let comp_dir = ws.join("compliance");
    let sap_s4_dir = ws.join("sap").join("s4");
    fs::create_dir_all(ws.join("state")).unwrap();
    fs::create_dir_all(&comp_dir).unwrap();
    fs::create_dir_all(&sap_s4_dir).unwrap();
    fs::create_dir_all(&cache).unwrap();

    // 1. Live SQLite event store with journals ending in March (2026-03-15), while FX table spans
    //    Jan 1 .. Dec 31. Consolidation must use the full fiscal year (2026-01-01..=2026-12-31)
    //    matching bomcad-server to the exact cent.
    let store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("parity-admin");
    let fin = FinanceEngine::new("parity-test");
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-DE-REV-01".into(),
            company: CompanyCode::new("DE01"),
            posting_date: d(2026, 3, 15),
            document_date: d(2026, 3, 15),
            period: FiscalPeriod::new(2026, 3).unwrap(),
            reference: "INV-DE-001".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::CASH, dec(1000), Currency::EUR, "Customer cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec(1000), Currency::EUR, "Sales"),
            ],
            posted_by: "parity-admin".into(),
        },
    )
    .unwrap();
    fin.post_journal(
        &store,
        &admin,
        JournalEntry {
            id: "JE-US-REV-01".into(),
            company: CompanyCode::new("US01"),
            posting_date: d(2026, 3, 15),
            document_date: d(2026, 3, 15),
            period: FiscalPeriod::new(2026, 3).unwrap(),
            reference: "INV-US-001".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::CASH, dec(500), Currency::USD, "Customer cash"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec(500), Currency::USD, "Sales"),
            ],
            posted_by: "parity-admin".into(),
        },
    )
    .unwrap();

    let fx_rates = vec![
        FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: Decimal::new(108, 2),
            as_of: d(2026, 1, 1),
            source: "ECB".into(),
        },
        FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: Decimal::new(110, 2),
            as_of: d(2026, 3, 15),
            source: "ECB".into(),
        },
        FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: Decimal::new(120, 2),
            as_of: d(2026, 12, 31),
            source: "ECB".into(),
        },
    ];
    let mut fx_table = bomcad_erp_core::FxTable::new();
    for r in &fx_rates {
        fx_table.insert(r.clone()).unwrap();
    }
    let expected_cons = fin
        .consolidate_group(
            &store,
            &[CompanyCode::new("DE01"), CompanyCode::new("US01")],
            Currency::USD,
            &fx_table,
            d(2026, 1, 1),
            d(2026, 12, 31),
        )
        .unwrap();

    // 2. Valid FR DGFiP FEC written to canonical statutory DGFiP disk filename `<SIREN>FEC<YYYYMMDD>.txt`
    //    (matching volttrack-workspace; non-canonical disk names are rejected even if metadata hints exist).
    let fec_je = JournalEntry {
        id: "JE-FR-FEC-01".into(),
        company: CompanyCode::new("FR01"),
        posting_date: d(2026, 7, 15),
        document_date: d(2026, 7, 15),
        period: FiscalPeriod::new(2026, 7).unwrap(),
        reference: "FR-FX-2026-0001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit("411000", dec(1200), Currency::EUR, "Client TTC"),
            JournalLine::credit("707000", dec(1000), Currency::EUR, "Ventes HT"),
            JournalLine::credit("445710", dec(200), Currency::EUR, "TVA 20%"),
        ],
        posted_by: "parity-admin".into(),
    };
    let fec_bundle = generate_fec_export(&FecExportRequest {
        siren: "732829320".into(),
        closing_date: d(2026, 12, 31),
        company: CompanyCode::new("FR01"),
        journal_entries: vec![fec_je],
        entry_metadata: BTreeMap::from([(
            "JE-FR-FEC-01".into(),
            FecJournalMetadata {
                journal_code: "VE".into(),
                journal_lib: "Journal des Ventes".into(),
                valid_date: Some(d(2026, 7, 15)),
                comp_aux_num: None,
                comp_aux_lib: None,
                ecriture_let: None,
                date_let: None,
            },
        )]),
        account_labels: BTreeMap::new(),
    })
    .unwrap();
    assert_eq!(fec_bundle.filename, "732829320FEC20261231.txt");
    fs::write(comp_dir.join(&fec_bundle.filename), &fec_bundle.content).unwrap();

    // 3. Live SAP S/4 CSV with 1 master-data anomaly + state sap_audit carrying the same CSV
    //    anomaly plus 3 CAD-drift anomalies (which cannot be derived from CSVs alone).
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.mara.push(MaraRow {
        matnr: "VT-BAD-UOM".into(),
        mtart: "ROH".into(),
        meins: "SPOOLS".into(),
        maktx: "Invalid UoM material".into(),
        brgew: dec(1),
        gewei: "KG".into(),
    });
    let s4_csv = S4CsvBundle::from_extract(&s4).unwrap();
    fs::write(sap_s4_dir.join("MARA.csv"), &s4_csv.mara).unwrap();

    let state_sap_audit = bomcad_sap_bridge::ShadowAuditResult {
        anomalies: vec![
            bomcad_sap_bridge::ShadowAnomaly {
                code: "MD-INVALID-UOM".into(),
                severity: bomcad_sap_bridge::AnomalySeverity::Error,
                category: bomcad_sap_bridge::AnomalyCategory::DirtyMasterData,
                entities: vec![CompanyCode::new("US01")],
                record_id: "MARA:VT-BAD-UOM".into(),
                description: "S/4 MARA material 'VT-BAD-UOM' has invalid or missing base UoM 'SPOOLS'".into(),
                remediation: "Normalize UoM".into(),
                rescue_plan: None,
            },
            bomcad_sap_bridge::ShadowAnomaly {
                code: "CAD-UNACCOUNTED-SOLID".into(),
                severity: bomcad_sap_bridge::AnomalySeverity::Error,
                category: bomcad_sap_bridge::AnomalyCategory::CadErpDrift,
                entities: vec![CompanyCode::new("US01")],
                record_id: "CAD:VT-MCR-600-ATEX:CAD-GHOST-SHIELD".into(),
                description: "Unaccounted 3D CAD solid CAD-GHOST-SHIELD".into(),
                remediation: "Add to BOM or remove solid".into(),
                rescue_plan: None,
            },
            bomcad_sap_bridge::ShadowAnomaly {
                code: "CAD-QTY-MISMATCH".into(),
                severity: bomcad_sap_bridge::AnomalySeverity::Warning,
                category: bomcad_sap_bridge::AnomalyCategory::CadErpDrift,
                entities: vec![CompanyCode::new("US01")],
                record_id: "CAD-QTY:VT-MCR-600-ATEX:VT-BOLT-M10".into(),
                description: "CAD instance count 4 != ERP BOM qty 6".into(),
                remediation: "Align bolt count".into(),
                rescue_plan: None,
            },
            bomcad_sap_bridge::ShadowAnomaly {
                code: "CAD-MISSING-FROM-SCENE".into(),
                severity: bomcad_sap_bridge::AnomalySeverity::Error,
                category: bomcad_sap_bridge::AnomalyCategory::CadErpDrift,
                entities: vec![CompanyCode::new("US01")],
                record_id: "BOM-CAD:VT-MCR-600-ATEX:VT-SLIPRING-8P".into(),
                description: "ERP BOM calls out VT-SLIPRING-8P missing from 3D scene".into(),
                remediation: "Add 3D solid to assembly".into(),
                rescue_plan: None,
            },
        ],
        rescue_plans: Vec::new(),
        summary: bomcad_sap_bridge::AuditSummary::default(),
    };

    let state_json = json!({
        "workspace_name": "ParityTest",
        "fiscal_year": 2026,
        "companies": [
            {
                "code": "US01",
                "legal_name": "Parity US Inc.",
                "country_iso2": "US",
                "functional_currency": "USD",
                "tax_id": "84-2190441",
                "fiscal_year_start_month": 1,
                "erp_origin": "sap_s4_hana"
            },
            {
                "code": "DE01",
                "legal_name": "Parity DE GmbH",
                "country_iso2": "DE",
                "functional_currency": "EUR",
                "tax_id": "DE123456789",
                "fiscal_year_start_month": 1,
                "erp_origin": "sap_s4_hana"
            }
        ],
        "plants": [
            {
                "id": "US-01",
                "company": "US01",
                "name": "US Plant",
                "city": "Austin",
                "country_iso2": "US",
                "calendar_id": "US-01-STD"
            }
        ],
        "fx_table": { "rates": fx_rates },
        "sap_audit": state_sap_audit,
        "compliance_records": [
            {
                "id": "COMP-FR-FEC",
                "jurisdiction": "FR",
                "format": "fr-fec-txt",
                "filename": "compliance/732829320FEC20261231.txt",
                "invoice_id": "732829320FEC20261231.txt",
                "company": "FR01",
                "valid": true,
                "validator": "dgfip-fec-a47-a1-lpf",
                "errors": [],
                "warnings": [],
                "summary": "FR 18-column DGFiP FEC"
            }
        ]
    });
    fs::write(
        ws.join("state/erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();

    let engine = new_engine(&cache);

    // Check erp.overview parity
    let overview = call(engine, json!({ "op": "erp.overview", "workspace": ws, "include_hsm": false }));
    assert_eq!(overview["ok"], true, "{overview}");
    let ov = &overview["result"];

    // (a) Consolidation date & cent-exact translation parity
    assert_eq!(ov["consolidation"]["from"], "2026-01-01", "{ov}");
    assert_eq!(ov["consolidation"]["to"], "2026-12-31", "{ov}");
    assert_eq!(
        ov["consolidation"]["total_revenue"],
        format!("{:.2}", expected_cons.income_statement.statement.total_revenue.round_dp(2)),
        "{ov}"
    );
    assert_eq!(
        ov["consolidation"]["net_income"],
        format!("{:.2}", expected_cons.income_statement.statement.net_income.round_dp(2)),
        "{ov}"
    );
    assert_eq!(
        ov["consolidation"]["cta_total"],
        format!("{:.2}", expected_cons.balance_sheet.cta_total.round_dp(2)),
        "{ov}"
    );

    // (b) France FEC parity
    assert_eq!(ov["compliance"]["total"], 1, "{ov}");
    assert_eq!(ov["compliance"]["passed"], 1, "{ov}");
    assert_eq!(ov["compliance"]["by_jurisdiction"]["FR"]["passed"], 1, "{ov}");
    assert_eq!(ov["compliance"]["by_jurisdiction"]["FR"]["total"], 1, "{ov}");

    // (c) SAP live CSV + merged CAD-drift parity (1 live CSV + 3 CAD drift = 4 total, no dup)
    assert_eq!(ov["sap"]["source"], "live_csv", "{ov}");
    assert_eq!(ov["sap"]["total_anomalies"], 4, "{ov}");
    assert_eq!(ov["sap"]["error_count"], 3, "{ov}");
    assert_eq!(ov["sap"]["warning_count"], 1, "{ov}");
    assert_eq!(ov["sap"]["by_category"]["dirty_master_data"], 1, "{ov}");
    assert_eq!(ov["sap"]["by_category"]["cad_erp_drift"], 3, "{ov}");

    // Check erp.audit parity
    let audit = call(engine, json!({ "op": "erp.audit", "workspace": ws }));
    assert_eq!(audit["ok"], true, "{audit}");
    let ar = &audit["result"];
    assert_eq!(ar["sap"]["source"], "live_csv", "{ar}");
    assert_eq!(ar["sap"]["summary"]["total_anomalies"], 4, "{ar}");
    assert_eq!(ar["sap"]["anomalies"].as_array().unwrap().len(), 4, "{ar}");
    assert_eq!(ar["compliance"]["passed_count"], 1, "{ar}");
    assert_eq!(ar["compliance"]["failed_count"], 0, "{ar}");
    assert_eq!(ar["compliance"]["artifacts"][0]["valid"], true, "{ar}");

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt2_p1_03_04_tampered_unprefixed_us_tax_json_and_raw_compliance_path_matching() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("rt2-p1-compliance-ws");
    let cache = tmp.path().join("cache");
    let comp_dir = ws.join("compliance");
    let nested_dir = comp_dir.join("nested");
    fs::create_dir_all(&nested_dir).unwrap();
    fs::create_dir_all(ws.join("state")).unwrap();

    // Create minimal empty server.sqlite
    let _store = SqliteWalServerStore::open(ws.join("server.sqlite")).unwrap();

    // 1. RT2-P1-03: Generate a real US sales tax invoice JSON, then write a TAMPERED valid-JSON
    //    copy under a NON-`us-` filename (`invoice-001.json`) that fails `UsSalesTaxArtifact`
    //    deserialization while keeping real `UsSalesTaxArtifact` keys (`schema_version`, `seller_ein`,
    //    `breakdown`, `nexus_applicable`, `sha256_digest`, `subtotal`, `tax_total`, `grand_total`).
    let mut nexus = NexusConfig::new();
    nexus
        .add_nexus(StateNexus {
            state: "TX".into(),
            nexus_type: NexusType::Physical,
            registration_id: "TX-RT2-001".into(),
            effective_from: d(2020, 1, 1),
            effective_until: None,
        })
        .unwrap();
    let us_pack = UsSalesTaxPack::with_default_rates(nexus);
    let mut us_inv = TaxInvoice {
        invoice_id: "INV-US-RT2-001".into(),
        company: CompanyCode::new("US01"),
        series: "US".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap(),
        due_date: d(2026, 7, 15),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack US Inc.".into(),
            tax_id: "84-2190441".into(),
            country_iso2: "US".into(),
            postal_code: "78701".into(),
            state: "TX".into(),
            city: "Austin".into(),
            street: "100 Congress Ave".into(),
            tax_regime: None,
            email: Some("billing@volttrack.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "HarborLift Houston LLC".into(),
            tax_id: "74-9988776".into(),
            country_iso2: "US".into(),
            postal_code: "77002".into(),
            state: "TX".into(),
            city: "Houston".into(),
            street: "500 Main St".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "Motorized Cable Reel".into(),
            commodity_code: Some("842890".into()),
            quantity: dec(1),
            unit: Unit::Ea,
            unit_price: dec(1000),
            line_total: dec(1000),
            tax_category: "TAXABLE".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(1000),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: dec(1000),
        payment_terms: "NET30".into(),
        payment_method: "ACH".into(),
        payment_form: "03".into(),
        buyer_reference: None,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        export_code: None,
        partner_company: None,
    };
    us_pack.calculate_tax(&mut us_inv).unwrap();
    let us_art = us_pack.generate_einvoice(&us_inv).unwrap();
    let mut tampered_us_json: Value = serde_json::from_slice(&us_art.content).unwrap();
    // Corrupt `subtotal` into an invalid decimal string while staying valid JSON and preserving
    // real UsSalesTaxArtifact keys (`schema_version`, `seller_ein`, `breakdown`, etc.).
    tampered_us_json["subtotal"] = json!("CORRUPTED-AMOUNT");
    fs::write(
        comp_dir.join("invoice-001.json"),
        serde_json::to_string_pretty(&tampered_us_json).unwrap(),
    )
    .unwrap();

    // 2. RT2-P1-04 & RT2-P1-06: Generate a real DE XRechnung XML and put it ONLY inside
    //    `compliance/nested/` (NOT at `compliance/` root), while `erp_state.json` declares:
    //    (a) `compliance/de-xrechnung-001.xml` -> MUST fail missing, NEVER matched by nested copy!
    //    (b) `bare-legacy-xrechnung.xml` -> ALSO MUST fail missing, NEVER masked or hijacked by nested copy!
    let de_pack = DeEuCompliancePack::default();
    let mut de_inv = TaxInvoice {
        invoice_id: "INV-DE-RT2-001".into(),
        company: CompanyCode::new("DE01"),
        series: "DE".into(),
        folio: "0001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap(),
        due_date: d(2026, 7, 15),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "VoltTrack Motion Systems GmbH".into(),
            tax_id: "DE123456789".into(),
            country_iso2: "DE".into(),
            postal_code: "44137".into(),
            state: "NW".into(),
            city: "Dortmund".into(),
            street: "Industrieparkweg 88".into(),
            tax_regime: None,
            email: Some("billing@volttrack-de.example".into()),
            electronic_address: Some("billing@volttrack-de.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "HarborLift North Sea Terminal GmbH".into(),
            tax_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "20457".into(),
            state: "HH".into(),
            city: "Hamburg".into(),
            street: "Hafenbeckenallee 14".into(),
            tax_regime: None,
            email: Some("ap@harborlift.example".into()),
            electronic_address: Some("ap@harborlift.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MCR-600"),
            description: "Motorized Cable Reel".into(),
            commodity_code: Some("842890".into()),
            quantity: dec(1),
            unit: Unit::Ea,
            unit_price: dec(1000),
            line_total: dec(1000),
            tax_category: "S".into(),
            tax_rate: Decimal::new(19, 2),
            tax_amount: Decimal::new(190, 0),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(1000),
        tax_total: dec(190),
        withholding_total: Decimal::ZERO,
        grand_total: dec(1190),
        payment_terms: "NET30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()),
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        export_code: None,
        partner_company: None,
    };
    de_pack.calculate_tax(&mut de_inv).unwrap();
    let de_art = de_pack
        .generate_einvoice_with_profile(&de_inv, EuEInvoiceProfile::XRechnung30)
        .unwrap();
    fs::write(nested_dir.join("de-xrechnung-001.xml"), &de_art.content).unwrap();
    fs::write(nested_dir.join("bare-legacy-xrechnung.xml"), &de_art.content).unwrap();

    let state_json = json!({
        "workspace_name": "RT2ComplianceTest",
        "fiscal_year": 2026,
        "companies": [
            {
                "code": "US01",
                "legal_name": "VoltTrack US Inc.",
                "country_iso2": "US",
                "functional_currency": "USD",
                "tax_id": "84-2190441",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            },
            {
                "code": "DE01",
                "legal_name": "VoltTrack Motion Systems GmbH",
                "country_iso2": "DE",
                "functional_currency": "EUR",
                "tax_id": "DE123456789",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            }
        ],
        "plants": [],
        "compliance_records": [
            {
                "id": "COMP-DE-ROOT-REQUIRED",
                "jurisdiction": "DE",
                "format": "XRechnung-3.0",
                "filename": "compliance/de-xrechnung-001.xml",
                "invoice_id": "INV-DE-RT2-001",
                "company": "DE01",
                "valid": true,
                "validator": "xmllint",
                "errors": [],
                "warnings": [],
                "summary": "Root XRechnung required at compliance/de-xrechnung-001.xml"
            },
            {
                "id": "COMP-DE-BARE-LEGACY",
                "jurisdiction": "DE",
                "format": "XRechnung-3.0",
                "filename": "bare-legacy-xrechnung.xml",
                "invoice_id": "INV-DE-RT2-BARE",
                "company": "DE01",
                "valid": true,
                "validator": "xmllint",
                "errors": [],
                "warnings": [],
                "summary": "Legacy bare-name record"
            }
        ]
    });
    fs::write(
        ws.join("state/erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();

    let engine = new_engine(&cache);
    let audit = call(engine, json!({ "op": "erp.audit", "workspace": ws }));
    assert_eq!(audit["ok"], true, "{audit}");
    let artifacts = audit["result"]["compliance"]["artifacts"]
        .as_array()
        .expect("artifacts array");

    // RT2-P1-03 assertion: tampered valid-JSON `invoice-001.json` (without `us-` prefix) MUST fail closed!
    let us_tampered = artifacts
        .iter()
        .find(|a| a["filename"] == "invoice-001.json")
        .unwrap_or_else(|| panic!("invoice-001.json was silently skipped! artifacts={artifacts:?}"));
    assert_eq!(
        us_tampered["valid"], false,
        "tampered unprefixed US sales tax JSON must fail closed: {us_tampered}"
    );
    assert_eq!(us_tampered["jurisdiction"], "US");

    // RT2-P1-04 assertion: `compliance/de-xrechnung-001.xml` MUST NOT be masked by `nested/de-xrechnung-001.xml`!
    let missing_root = artifacts
        .iter()
        .find(|a| a["id"] == "COMP-DE-ROOT-REQUIRED")
        .unwrap_or_else(|| {
            panic!("COMP-DE-ROOT-REQUIRED must be reported as missing: {artifacts:?}")
        });
    assert_eq!(
        missing_root["valid"], false,
        "missing compliance/de-xrechnung-001.xml must fail closed: {missing_root}"
    );
    assert_eq!(missing_root["filename"], "compliance/de-xrechnung-001.xml");
    assert!(
        missing_root["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e.as_str().unwrap_or("").contains("file missing or unreadable")),
        "expected missing-file error: {missing_root}"
    );

    // And the decoy at `nested/de-xrechnung-001.xml` must NOT inherit COMP-DE-ROOT-REQUIRED metadata!
    let nested_decoy = artifacts
        .iter()
        .find(|a| a["filename"] == "nested/de-xrechnung-001.xml")
        .unwrap_or_else(|| panic!("nested decoy should be scanned independently: {artifacts:?}"));
    assert_ne!(nested_decoy["id"], "COMP-DE-ROOT-REQUIRED");

    // RT2-P1-06: Bare root filename record (`bare-legacy-xrechnung.xml`) MUST ALSO fail missing
    // when only `nested/bare-legacy-xrechnung.xml` exists, and nested file must NOT hijack its ID!
    let bare_missing = artifacts
        .iter()
        .find(|a| a["id"] == "COMP-DE-BARE-LEGACY")
        .unwrap_or_else(|| panic!("bare root record should be reported as missing: {artifacts:?}"));
    assert_eq!(
        bare_missing["valid"], false,
        "deleted root record bare-legacy-xrechnung.xml must never be masked by nested file: {bare_missing}"
    );
    assert_eq!(bare_missing["filename"], "bare-legacy-xrechnung.xml");
    let nested_bare = artifacts
        .iter()
        .find(|a| a["filename"] == "nested/bare-legacy-xrechnung.xml")
        .unwrap_or_else(|| panic!("nested file should still be scanned independently: {artifacts:?}"));
    assert_ne!(
        nested_bare["id"], "COMP-DE-BARE-LEGACY",
        "untracked nested file must never hijack missing root record metadata: {nested_bare}"
    );

    assert!(
        audit["result"]["compliance"]["failed_count"].as_u64().unwrap() >= 3,
        "tampered US JSON and both missing root DE records must count as failures: {}",
        audit["result"]["compliance"]
    );

    unsafe { bc_engine_free(engine) };
}

#[test]
fn rt3_pass3_compliance_confinement_exact_match_gst_fec_overflow_and_pdf_symlinks() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws-rt3-pass3");
    let cache = tmp.path().join("cache");
    build_enterprise_workspace(&ws);

    let comp_dir = ws.join("compliance");
    let gobd_dir = comp_dir.join("gobd");
    fs::create_dir_all(&gobd_dir).unwrap();

    // Remove existing compliance files from helper so our assertions are exact and deterministic.
    for entry in fs::read_dir(&comp_dir).unwrap().flatten() {
        let p = entry.path();
        if p.is_file() {
            let _ = fs::remove_file(p);
        }
    }

    // 1. RT2-P1-06: Untracked `compliance/gobd/index.xml` while root `compliance/index.xml` is deleted.
    fs::write(
        gobd_dir.join("index.xml"),
        "<?xml version=\"1.0\"?><DataSet><Version>1.0</Version></DataSet>",
    )
    .unwrap();

    // 2. RT2-P1-06: `looks_like_in_gst` alignment with `in_gst.rs` (unprefixed JSON with SignedInvoice
    //    only, SignedQRCode only, or ValDtls only -> must route to IN, NOT US!).
    fs::write(
        comp_dir.join("irp-no-invoice.json"),
        r#"{"SignedInvoice":"eyJhbGciOiJSUzI1NiJ9.e30.sig"}"#,
    )
    .unwrap();
    fs::write(
        comp_dir.join("irp-qr-only.json"),
        r#"{"SignedQRCode":"eyJhbGciOiJSUzI1NiJ9.e30.sig"}"#,
    )
    .unwrap();
    fs::write(
        comp_dir.join("gst-valdtls-only.json"),
        r#"{"ValDtls":{"AssVal":100}}"#,
    )
    .unwrap();

    // 3. RT2-P1-06: `fec` token splitting (`fr_fec_txt`, `fec-export`) routes to FrFec.
    fs::write(comp_dir.join("ledger-export-a.dat.xml"), "not valid fec").unwrap();
    fs::write(comp_dir.join("ledger-export-b.xml"), "not valid fec").unwrap();

    // 4. RT2-P1-07: US sales tax return with Decimal::MAX must fail validation cleanly (never panic!).
    let max_dec = Decimal::MAX.to_string();
    let overflow_us_return = json!({
        "company": "US01",
        "period": "2026-Q1",
        "currency": "USD",
        "total_gross_sales": max_dec,
        "total_exempt_sales": max_dec,
        "total_out_of_nexus_sales": "10.00",
        "total_taxable_sales": max_dec,
        "total_tax_due": max_dec,
        "lines": [
            {
                "state": "CA",
                "county": "LA",
                "city": "Los Angeles",
                "gross_sales": max_dec,
                "exempt_sales": max_dec,
                "taxable_sales": "10.00",
                "state_tax": max_dec,
                "county_tax": "10.00",
                "city_tax": "0.00",
                "special_tax": "0.00",
                "total_tax_due": max_dec,
                "invoice_count": 1
            }
        ]
    });
    fs::write(
        comp_dir.join("us-sales-tax-return-overflow.json"),
        serde_json::to_string(&overflow_us_return).unwrap(),
    )
    .unwrap();

    // 5. RT3-P0-1: Symlinked file & symlinked directory inside `compliance/` pointing outside workspace
    //    must NEVER be read or included in compliance results.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside_dir = tmp.path().join("outside-secrets");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_file = outside_dir.join("secret-tax.json");
        fs::write(&outside_file, r#"{"total_tax_due":"0"}"#).unwrap();
        symlink(&outside_file, comp_dir.join("sym-secret.json")).unwrap();
        symlink(&outside_dir, comp_dir.join("sym-dir")).unwrap();
    }

    // 6. RT3-P0-1: `phase2_docs` filename confinement under canonical `<ws>/docs`.
    let docs_dir = ws.join("docs");
    fs::create_dir_all(&docs_dir).unwrap();
    fs::write(docs_dir.join("legit-po.pdf"), b"%PDF-1.7\n%%EOF\n").unwrap();
    let outside_pdf = tmp.path().join("outside-secret.pdf");
    fs::write(&outside_pdf, b"%PDF-1.7\nsecret\n%%EOF\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_pdf, docs_dir.join("sym-escape.pdf")).unwrap();

    let phase2_json = json!({
        "docs": [
            { "kind": "po", "filename": "docs/legit-po.pdf", "title": "Legit PO" },
            { "kind": "packing-slip", "filename": "../outside-secret.pdf", "title": "Traversal" },
            { "kind": "commercial-invoice", "filename": outside_pdf.to_string_lossy(), "title": "Absolute" },
            { "kind": "coc", "filename": "server.sqlite", "title": "Root Escape" },
            { "kind": "hybrid-facturx", "filename": "docs/sym-escape.pdf", "title": "Symlink Escape" }
        ]
    });
    fs::write(
        ws.join("state/phase2_state.json"),
        serde_json::to_string_pretty(&phase2_json).unwrap(),
    )
    .unwrap();

    let state_json = json!({
        "workspace_name": "RT3Pass3Workspace",
        "fiscal_year": 2026,
        "companies": [
            {
                "code": "US01",
                "legal_name": "VoltTrack US Inc.",
                "country_iso2": "US",
                "functional_currency": "USD",
                "tax_id": "84-2190441",
                "fiscal_year_start_month": 1,
                "erp_origin": "native"
            }
        ],
        "plants": [],
        "compliance_records": [
            {
                "id": "COMP-ROOT-INDEX-DELETED",
                "jurisdiction": "DE",
                "format": "GoBD",
                "filename": "index.xml",
                "invoice_id": "GOBD-ROOT",
                "company": "DE01",
                "valid": true,
                "validator": "xmllint",
                "errors": [],
                "warnings": [],
                "summary": "Root index.xml deleted"
            },
            {
                "id": "COMP-FR-FEC-UNDERSCORE",
                "jurisdiction": "",
                "format": "fr_fec_txt",
                "filename": "ledger-export-a.dat.xml",
                "invoice_id": "FEC-A",
                "company": "FR01",
                "valid": true,
                "validator": "dgfip-fec",
                "errors": [],
                "warnings": [],
                "summary": "Underscore FEC"
            },
            {
                "id": "COMP-FR-FEC-PREFIX",
                "jurisdiction": "FR",
                "format": "fec-export",
                "filename": "ledger-export-b.xml",
                "invoice_id": "FEC-B",
                "company": "FR01",
                "valid": true,
                "validator": "dgfip-fec",
                "errors": [],
                "warnings": [],
                "summary": "Prefix FEC"
            }
        ]
    });
    fs::write(
        ws.join("state/erp_state.json"),
        serde_json::to_string_pretty(&state_json).unwrap(),
    )
    .unwrap();

    let engine = new_engine(&cache);

    // Verify compliance audit findings
    let audit = call(engine, json!({ "op": "erp.audit", "workspace": ws }));
    assert_eq!(audit["ok"], true, "{audit}");
    let artifacts = audit["result"]["compliance"]["artifacts"].as_array().unwrap();

    // Symlinked compliance file/dir MUST NEVER appear!
    assert!(
        !artifacts.iter().any(|a| {
            let f = a["filename"].as_str().unwrap_or("");
            f.contains("sym-secret") || f.contains("sym-dir") || f.contains("secret-tax")
        }),
        "symlinked compliance artifacts must never be scanned: {artifacts:?}"
    );

    // Deleted root `index.xml` MUST fail missing, and untracked `gobd/index.xml` MUST NOT hijack its ID!
    let missing_root = artifacts
        .iter()
        .find(|a| a["id"] == "COMP-ROOT-INDEX-DELETED")
        .expect("missing root index.xml record must be emitted");
    assert_eq!(missing_root["valid"], false, "{missing_root}");
    assert_eq!(missing_root["filename"], "index.xml");
    let subdir_gobd = artifacts
        .iter()
        .find(|a| a["filename"] == "gobd/index.xml")
        .expect("gobd/index.xml scanned independently");
    assert_ne!(subdir_gobd["id"], "COMP-ROOT-INDEX-DELETED");

    // IN GST routing alignment: all 3 unprefixed files route to IN and fail closed
    for fname in ["irp-no-invoice.json", "irp-qr-only.json", "gst-valdtls-only.json"] {
        let art = artifacts
            .iter()
            .find(|a| a["filename"] == fname)
            .unwrap_or_else(|| panic!("missing {fname} in {artifacts:?}"));
        assert_eq!(art["jurisdiction"], "IN", "{fname} must route to IN: {art}");
        assert_eq!(art["valid"], false, "{fname} must fail closed: {art}");
    }

    // FR FEC token matching (`fr_fec_txt` and `fec-export`) routes to FEC validator, not CII XML
    for id in ["COMP-FR-FEC-UNDERSCORE", "COMP-FR-FEC-PREFIX"] {
        let art = artifacts
            .iter()
            .find(|a| a["id"] == id)
            .unwrap_or_else(|| panic!("missing {id} in {artifacts:?}"));
        assert_eq!(art["jurisdiction"], "FR", "{art}");
        assert!(
            art["validator"].as_str().unwrap_or("").contains("fec")
                || art["format"].as_str().unwrap_or("").contains("fec"),
            "{id} should route to FR FEC validator: {art}"
        );
        assert_eq!(art["valid"], false, "{art}");
    }

    // US sales tax Decimal overflow returns clean validation error (no panic)
    let overflow_art = artifacts
        .iter()
        .find(|a| a["filename"] == "us-sales-tax-return-overflow.json")
        .expect("overflow return must be audited");
    assert_eq!(overflow_art["valid"], false, "{overflow_art}");
    assert!(
        overflow_art["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e.as_str().unwrap_or("").contains("decimal overflow")),
        "expected decimal overflow error: {overflow_art}"
    );

    // Verify `phase2_docs` confinement in `erp.copilots`
    let cop = call(engine, json!({ "op": "erp.copilots", "workspace": ws }));
    assert_eq!(cop["ok"], true, "{cop}");
    let docs = cop["result"]["documents"].as_array().unwrap();
    let doc_by_kind = |k: &str| docs.iter().find(|d| d["kind"] == k).unwrap();
    assert!(
        doc_by_kind("po")["existing_path"]
            .as_str()
            .is_some_and(|p| p.ends_with("legit-po.pdf")),
        "legit doc inside ws/docs must resolve: {}",
        doc_by_kind("po")
    );
    for blocked_kind in ["packing-slip", "commercial-invoice", "coc", "hybrid-facturx"] {
        assert!(
            doc_by_kind(blocked_kind)["existing_path"].is_null(),
            "{blocked_kind} escape path must be rejected: {}",
            doc_by_kind(blocked_kind)
        );
    }

    // 7. RT3-P1-2: `confine_pdf_output_path` rejects symlinks across BOTH existing & non-existing branches!
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let real_exports = ws.join("real_exports");
        fs::create_dir_all(&real_exports).unwrap();
        let existing_pdf = real_exports.join("existing.pdf");
        fs::write(&existing_pdf, b"%PDF-1.4\n%%EOF\n").unwrap();

        let sym_internal = ws.join("sym_internal");
        symlink(&real_exports, &sym_internal).unwrap();
        let sym_dangling = ws.join("sym_dangling");
        symlink(tmp.path().join("does-not-exist"), &sym_dangling).unwrap();
        let sym_leaf = real_exports.join("sym_leaf.pdf");
        symlink(&existing_pdf, &sym_leaf).unwrap();

        for bad_out in [
            sym_internal.join("existing.pdf"),
            sym_internal.join("new-file.pdf"),
            PathBuf::from("sym_internal/existing.pdf"),
            PathBuf::from("sym_internal/new-file.pdf"),
            sym_dangling.join("new-file.pdf"),
            sym_leaf,
        ] {
            let res = call(
                engine,
                json!({
                    "op": "erp.export_pdf",
                    "workspace": ws,
                    "kind": "po",
                    "out_path": bad_out,
                }),
            );
            assert_eq!(
                res["ok"], false,
                "symlink PDF output path {} must be rejected: {res}",
                bad_out.display()
            );
            assert_eq!(res["error"]["code"], "bad_request", "{res}");
        }

        // 8. RT3-P1-1: Private 0700 workspace PDF export tightens newly created dirs & output .pdf!
        fs::set_permissions(&ws, fs::Permissions::from_mode(0o700)).unwrap();
        let priv_out = ws.join("priv_exports").join("nested").join("invoice.pdf");
        let ok_res = call(
            engine,
            json!({
                "op": "erp.export_pdf",
                "workspace": ws,
                "kind": "po",
                "out_path": priv_out,
            }),
        );
        assert_eq!(ok_res["ok"], true, "{ok_res}");
        for check_path in [
            ws.join("priv_exports"),
            ws.join("priv_exports").join("nested"),
            priv_out,
        ] {
            let mode = fs::symlink_metadata(&check_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(
                mode & 0o077,
                0,
                "private workspace PDF output {} leaked group/other bits: {mode:o}",
                check_path.display()
            );
        }
    }

    unsafe { bc_engine_free(engine) };
}
