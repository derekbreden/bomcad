use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

use bomcad_erp_core::{
    CompanyCode, Currency, ErpOrigin, EventFilter, EventStore, FxTable, InMemoryEventStore,
    JsonlSqliteStore, PartId, PlantId,
};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::StockLedger;
use bomcad_sap_bridge::{
    AcdocaRow, AfkoRow, AnomalyCategory, AnomalySeverity, AuditConfig, B1CsvBundle, B1Extract,
    EkkoRow, EkpoRow, Itt1Row, Jdt1Row, MaraRow, MarcRow, MardRow, Mb51Row, MbewRow, OcrdRow,
    OigeRow, OignRow, OitmRow, OittRow, OitwRow, OjdtRow, OporRow, OrdrRow, PlkoRow, PlpoRow,
    Por1Row, Rdr1Row, S4CsvBundle, S4Extract, SapLandscapeSnapshot, StkoRow, StpoRow, VariantDep,
    VariantTableRow, VbakRow, VbapRow, export_to_sap_s4_csv, federate_and_audit,
    migrate_lovc_to_avc,
};
use bomcad_scene::{Format, Scene, Solid, Units, Up};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn make_box_solid(name: &str) -> Solid {
    Solid {
        name: name.to_string(),
        positions: vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 10.0],
        ],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
        ..Solid::default()
    }
}

fn make_scene(digest: &str, solid_names: &[&str]) -> Scene {
    Scene {
        digest: digest.to_string(),
        format: Format::Step,
        units: Units::Millimetre,
        up: Up::Z,
        solids: solid_names.iter().map(|n| make_box_solid(n)).collect(),
        meta: serde_json::json!({"generator": "bomcad-test"}),
    }
}

fn make_fx_table() -> FxTable {
    let mut fx = FxTable::new();
    let dt = d(2026, 4, 1);
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), dt, "ECB")
        .unwrap();
    fx.add_rate(Currency::USD, Currency::MXN, dec("20.00"), dt, "BANXICO")
        .unwrap();
    fx
}

/// Builds a realistic 3-entity SAP landscape (`US-01` S/4, `DE-01` S/4, `MX-01` B1) + 3D `Scene`
/// with ALL 6 real-world enterprise failure modes intentionally injected.
fn build_three_entity_dirty_snapshot() -> SapLandscapeSnapshot {
    let as_of = d(2026, 4, 20);

    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01")
        .with_customer_entity("CUST-IC-MX01", "MX01");

    // ---- MARA (includes clean parts + Defect #1: dup MATNR, invalid UoM, cross-system UoM dim mismatch) ----
    s4.mara = vec![
        MaraRow {
            matnr: "ASM-CHILLER-500".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Industrial Process Chiller 500kW".into(),
            brgew: dec("420.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "PUMP-480V".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Centrifugal Coolant Pump 480V".into(),
            brgew: dec("32.5"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "FRAME-STEEL".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Welded Steel Skid Frame".into(),
            brgew: dec("110.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VALVE-SOLENOID".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "24VDC Solenoid Bypass Valve".into(),
            brgew: dec("1.2"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "BOLT-M8".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "M8x30 Stainless Hex Bolt".into(),
            brgew: dec("0.02"),
            gewei: "KG".into(),
        },
        // Healthy phantom kit (explodes cleanly in CAD & BOM checks)
        MaraRow {
            matnr: "PHANTOM-FASTENER-KIT".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Fastener Phantom Grouping".into(),
            brgew: dec("0"),
            gewei: "KG".into(),
        },
        // Defect #2: Broken phantom (SOBSL=50, no child BOM + physical MARD stock)
        MaraRow {
            matnr: "PHANTOM-SUBKIT".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Broken Phantom Subassembly".into(),
            brgew: dec("0"),
            gewei: "KG".into(),
        },
        // Defect #1c: Length in S/4 (M) vs Count in B1 (EA) -> UoM dimension mismatch
        MaraRow {
            matnr: "COPPER-TUBE-12MM".into(),
            mtart: "ROH".into(),
            meins: "M".into(),
            maktx: "12mm Refrigerant Copper Tubing".into(),
            brgew: dec("0.45"),
            gewei: "KG".into(),
        },
        // Defect #1a: Exact duplicate MATNR in MARA
        MaraRow {
            matnr: "GASKET-EPDM".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "EPDM Flange Gasket".into(),
            brgew: dec("0.05"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "GASKET-EPDM".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "EPDM Flange Gasket (Duplicate Entry)".into(),
            brgew: dec("0.05"),
            gewei: "KG".into(),
        },
        // Defect #1b: Invalid UoM
        MaraRow {
            matnr: "BAD-UOM-PART".into(),
            mtart: "ROH".into(),
            meins: "WIDGETS".into(),
            maktx: "Part With Invalid UoM".into(),
            brgew: dec("0"),
            gewei: String::new(),
        },
        // Defect #2a: Cyclic BOM parts
        MaraRow {
            matnr: "CYC-A".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Cyclic Subassembly A".into(),
            brgew: dec("2.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "CYC-B".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Cyclic Subassembly B".into(),
            brgew: dec("2.0"),
            gewei: "KG".into(),
        },
    ];

    // ---- MARC (includes SOBSL="50" healthy & broken phantoms, plus EISBE/PLIFZ for ATP rescue) ----
    s4.marc = vec![
        MarcRow {
            matnr: "PUMP-480V".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 4,
            eisbe: dec("15"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "PUMP-480V".into(),
            werks: "DE-01".into(),
            dismm: "PD".into(),
            plifz: 7,
            eisbe: dec("10"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "PHANTOM-FASTENER-KIT".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 0,
            eisbe: dec("0"),
            beskz: "E".into(),
            sobsl: "50".into(),
        },
        MarcRow {
            matnr: "PHANTOM-SUBKIT".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 0,
            eisbe: dec("0"),
            beskz: "E".into(),
            sobsl: "50".into(),
        },
    ];

    // ---- MARD (US-01 & DE-01 stock balances) ----
    // US-01 PUMP-480V: MARD says 75 (unrestricted), whereas MB51 net says 80 -> Defect #5a!
    // US-01 PHANTOM-SUBKIT: MARD has 3 EA physical stock on a SOBSL=50 phantom -> Defect #2c!
    // DE-01 PUMP-480V: MARD has 30 EA (matches MB51 net 30).
    s4.mard = vec![
        MardRow {
            matnr: "PUMP-480V".into(),
            werks: "US-01".into(),
            lgort: "FG01".into(),
            labst: dec("75"),
            insme: dec("0"),
            speme: dec("0"),
        },
        MardRow {
            matnr: "PHANTOM-SUBKIT".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            labst: dec("3"),
            insme: dec("0"),
            speme: dec("0"),
        },
        MardRow {
            matnr: "PUMP-480V".into(),
            werks: "DE-01".into(),
            lgort: "FG01".into(),
            labst: dec("30"),
            insme: dec("0"),
            speme: dec("0"),
        },
    ];

    // ---- STKO / STPO ----
    s4.stko = vec![
        StkoRow {
            stlnr: "BOM-US-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
        },
        StkoRow {
            stlnr: "BOM-DE-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            werks: "DE-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
        },
    ];
    s4.stpo = vec![
        // US-01 ASM-CHILLER-500 BOM (used for CAD comparison)
        StpoRow {
            stlnr: "BOM-US-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            idnrk: "PUMP-480V".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            idnrk: "FRAME-STEEL".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0020".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            idnrk: "VALVE-SOLENOID".into(),
            menge: dec("2"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0030".into(),
            werks: "US-01".into(),
        },
        // Healthy phantom kit line -> explodes into 6 x BOLT-M8
        StpoRow {
            stlnr: "BOM-US-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            idnrk: "PHANTOM-FASTENER-KIT".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: "X".into(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0040".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-KIT".into(),
            matnr: "PHANTOM-FASTENER-KIT".into(),
            idnrk: "BOLT-M8".into(),
            menge: dec("6"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        // DE-01 ASM-CHILLER-500 BOM (will drift against MX-01 B1 BOM -> Defect #2d!)
        StpoRow {
            stlnr: "BOM-DE-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            idnrk: "PUMP-480V".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0010".into(),
            werks: "DE-01".into(),
        },
        StpoRow {
            stlnr: "BOM-DE-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            idnrk: "VALVE-SOLENOID".into(),
            menge: dec("2"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0020".into(),
            werks: "DE-01".into(),
        },
        StpoRow {
            stlnr: "BOM-DE-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            idnrk: "BOLT-M8".into(),
            menge: dec("6"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0030".into(),
            werks: "DE-01".into(),
        },
        // Defect #2b: Missing child part in MARA
        StpoRow {
            stlnr: "BOM-DE-500".into(),
            matnr: "ASM-CHILLER-500".into(),
            idnrk: "OBSOLETE-SENSOR-99".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0040".into(),
            werks: "DE-01".into(),
        },
        // Defect #2a: BOM Cycle CYC-A -> CYC-B -> CYC-A in DE-01
        StpoRow {
            stlnr: "BOM-DE-CYC1".into(),
            matnr: "CYC-A".into(),
            idnrk: "CYC-B".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "DE-01".into(),
        },
        StpoRow {
            stlnr: "BOM-DE-CYC2".into(),
            matnr: "CYC-B".into(),
            idnrk: "CYC-A".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "DE-01".into(),
        },
    ];

    // ---- PLKO / PLPO (Routing) ----
    s4.plko = vec![PlkoRow {
        plnnr: "RTG-CHILLER-500".into(),
        plnal: "01".into(),
        matnr: "ASM-CHILLER-500".into(),
        werks: "US-01".into(),
        ktext: "Final Assembly & Hydro Test".into(),
    }];
    s4.plpo = vec![
        PlpoRow {
            plnnr: "RTG-CHILLER-500".into(),
            vornr: "0010".into(),
            arbpl: "WC-ASM-01".into(),
            vgw01: dec("30"),
            vgw02: dec("180"),
            vge01: "MIN".into(),
            vge02: "MIN".into(),
            ltxa1: "Mount pump & manifold to steel frame".into(),
        },
        PlpoRow {
            plnnr: "RTG-CHILLER-500".into(),
            vornr: "0020".into(),
            arbpl: "WC-TEST-02".into(),
            vgw01: dec("15"),
            vgw02: dec("60"),
            vge01: "MIN".into(),
            vge02: "MIN".into(),
            ltxa1: "Pressure test & electrical Hi-Pot".into(),
        },
    ];

    // ---- EKKO / EKPO (with ETO WBS assignment KNTTP=Q) ----
    s4.ekko = vec![EkkoRow {
        ebeln: "4500001001".into(),
        bukrs: "US01".into(),
        lifnr: "VEND-VALVE-US".into(),
        waers: "USD".into(),
        bedat: Some(d(2026, 4, 2)),
    }];
    s4.ekpo = vec![EkpoRow {
        ebeln: "4500001001".into(),
        ebelp: "00010".into(),
        matnr: "VALVE-SOLENOID".into(),
        werks: "US-01".into(),
        menge: dec("40"),
        netpr: dec("85.00"),
        knttp: "Q".into(),
        ps_psp_pnr: "WBS-CHILLER-ETO-01".into(),
        meins: "EA".into(),
    }];

    // ---- AFKO (Production Order) ----
    s4.afko = vec![AfkoRow {
        aufnr: "1000450".into(),
        matnr: "ASM-CHILLER-500".into(),
        werks: "US-01".into(),
        gamng: dec("5"),
        gstrp: Some(d(2026, 4, 10)),
        gltrp: Some(d(2026, 4, 25)),
        gmein: "EA".into(),
    }];

    // ---- VBAK / VBAP (Intercompany SOs targeting MX01 -> Defect #4!) ----
    s4.vbak = vec![
        // Paired with MX-PO-7001 -> qty mismatch (12 vs 10), price mismatch (500 vs 450), date drift (14d)
        VbakRow {
            vbeln: "SO-IC-9001".into(),
            vkorg: "US01".into(),
            kunnr: "CUST-IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: "MX-PO-7001".into(),
            audat: Some(d(2026, 4, 15)),
            vdatu: Some(d(2026, 5, 1)),
        },
        // Paired with MX-PO-7002 -> currency mismatch (EUR vs MXN)
        VbakRow {
            vbeln: "SO-IC-9002".into(),
            vkorg: "DE01".into(),
            kunnr: "CUST-IC-MX01".into(),
            waerk: "EUR".into(),
            bstnk: "MX-PO-7002".into(),
            audat: Some(d(2026, 4, 5)),
            vdatu: Some(d(2026, 4, 25)),
        },
    ];
    s4.vbap = vec![
        VbapRow {
            vbeln: "SO-IC-9001".into(),
            posnr: "000010".into(),
            matnr: "PUMP-480V".into(),
            werks: "US-01".into(),
            kwmeng: dec("12"),
            netwr: dec("6000.00"), // 500.00 USD / EA
            bstnk: "MX-PO-7001".into(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "SO-IC-9002".into(),
            posnr: "000010".into(),
            matnr: "VALVE-SOLENOID".into(),
            werks: "DE-01".into(),
            kwmeng: dec("20"),
            netwr: dec("1600.00"), // 80.00 EUR / EA
            bstnk: "MX-PO-7002".into(),
            vrkme: "EA".into(),
        },
    ];

    // ---- MB51 (Material movements) ----
    // US-01 PUMP-480V: 100 in (101 @ $400 = $40,000) - 20 out (601 @ $400 = $8,000) = 80 EA net
    //   -> MARD has 75 EA -> MB51 vs MARD break (-5 EA)!
    //   -> MARD valued at $400 * 75 = $30,000 (plus PHANTOM-SUBKIT 3 @ $0) vs ACDOCA 1300 = $32,000 -> Subledger vs GL break!
    // DE-01 PUMP-480V: 30 in (101 @ €350 = €10,500) -> MARD has 30 EA (clean movement balance).
    s4.mb51 = vec![
        Mb51Row {
            mblnr: "5000000001".into(),
            bwart: "101".into(),
            matnr: "PUMP-480V".into(),
            werks: "US-01".into(),
            lgort: "FG01".into(),
            menge: dec("100"),
            dmbtr: dec("40000.00"),
            waers: "USD".into(),
            budat: d(2026, 4, 3),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: "4500001001".into(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "5000000002".into(),
            bwart: "601".into(),
            matnr: "PUMP-480V".into(),
            werks: "US-01".into(),
            lgort: "FG01".into(),
            menge: dec("20"),
            dmbtr: dec("8000.00"),
            waers: "USD".into(),
            budat: d(2026, 4, 8),
            meins: "EA".into(),
            shkzg: "H".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "5000000003".into(),
            bwart: "101".into(),
            matnr: "PUMP-480V".into(),
            werks: "DE-01".into(),
            lgort: "FG01".into(),
            menge: dec("30"),
            dmbtr: dec("10500.00"),
            waers: "EUR".into(),
            budat: d(2026, 4, 4),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: "4500002001".into(),
            aufnr: String::new(),
        },
    ];

    // ---- ACDOCA (Balanced Universal Journal entries for US01 & DE01, injecting GL/GR-IR breaks) ----
    s4.acdoca = vec![
        // US01 Doc 1900001: DR 1300 Inventory $40,000 / CR 2110 GR/IR $40,000
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1900001".into(),
            docln: "000001".into(),
            racct: "0000001300".into(),
            tsl: dec("40000.00"),
            rtcur: "USD".into(),
            hsl: dec("40000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 3),
            vbund: String::new(),
            ps_posid: "WBS-CHILLER-ETO-01".into(),
            sgtxt: "PO Goods Receipt".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1900001".into(),
            docln: "000002".into(),
            racct: "0000002110".into(),
            tsl: dec("-40000.00"),
            rtcur: "USD".into(),
            hsl: dec("-40000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 3),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR/IR Clearing".into(),
        },
        // US01 Doc 1900002: DR 5000 COGS $8,000 / CR 1300 Inventory $8,000 -> GL 1300 = $32,000 vs Subledger $30,000!
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1900002".into(),
            docln: "000001".into(),
            racct: "5000".into(),
            tsl: dec("8000.00"),
            rtcur: "USD".into(),
            hsl: dec("8000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 8),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Sales Delivery COGS".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1900002".into(),
            docln: "000002".into(),
            racct: "1300".into(),
            tsl: dec("-8000.00"),
            rtcur: "USD".into(),
            hsl: dec("-8000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 8),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Inventory Issue".into(),
        },
        // DE01 Doc 2900001: DR 1300 €10,500 / CR 2110 GR/IR €10,500
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "2900001".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("10500.00"),
            rtcur: "EUR".into(),
            hsl: dec("10500.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 4, 4),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "DE GR Receipt".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "2900001".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-10500.00"),
            rtcur: "EUR".into(),
            hsl: dec("-10500.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 4, 4),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "DE GR/IR Clearing".into(),
        },
        // DE01 Doc 2900002: Over-invoiced AP clears €12,000 from 2110 -> Net DEBIT €1,500 on 2110 -> INV-GRIR-BREAK!
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "2900002".into(),
            docln: "000001".into(),
            racct: "2110".into(),
            tsl: dec("12000.00"),
            rtcur: "EUR".into(),
            hsl: dec("12000.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 4, 9),
            vbund: "US01".into(),
            ps_posid: String::new(),
            sgtxt: "Over-invoiced Vendor AP Clear".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "2900002".into(),
            docln: "000002".into(),
            racct: "2100".into(),
            tsl: dec("-12000.00"),
            rtcur: "EUR".into(),
            hsl: dec("-12000.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 4, 9),
            vbund: "US01".into(),
            ps_posid: String::new(),
            sgtxt: "AP Liability".into(),
        },
    ];

    // ---- LOVC (LO-VC -> AVC Migration Data) ----
    s4.variant_tables = vec![
        VariantTableRow {
            var_table: "VT_CHILLER_POWER".into(),
            row_id: 1,
            characteristic: "VOLTAGE".into(),
            value: "480V".into(),
            class_name: "CL_CHILLER".into(),
        },
        VariantTableRow {
            var_table: "VT_CHILLER_POWER".into(),
            row_id: 1,
            characteristic: "PUMP_SKU".into(),
            value: "PUMP-480V".into(),
            class_name: "CL_CHILLER".into(),
        },
    ];
    s4.variant_deps = vec![VariantDep {
        dep_name: "DEP_SELECT_PUMP".into(),
        dep_type: "ACTION".into(),
        object_id: "ASM-CHILLER-500".into(),
        source_code: "$SELF.PUMP_SKU = 'PUMP-480V' IF $ROOT.VOLTAGE = '480V'".into(),
        status: "1".into(),
    }];

    // ---- Regional SAP Business One Island: MX01 / MX-01 (MXN) ----
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);

    b1.oitm = vec![
        OitmRow {
            item_code: "MX-CHILLER-500".into(),
            item_name: "Enfriador Industrial 500kW".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("120000.00"),
            on_hand: dec("0"),
            u_corp_matnr: "ASM-CHILLER-500".into(),
        },
        OitmRow {
            item_code: "MX-PUMP-480V".into(),
            item_name: "Bomba Centrífuga 480V".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("9000.00"),
            on_hand: dec("5"),
            u_corp_matnr: "PUMP-480V".into(),
        },
        // Defect #1d: Second B1 shadow SKU pointing to the same U_CorpMatnr PUMP-480V -> MD-SKU-COLLISION!
        OitmRow {
            item_code: "MX-PUMP-480V-DUP".into(),
            item_name: "Bomba 480V (Duplicado Local)".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("9000.00"),
            on_hand: dec("0"),
            u_corp_matnr: "PUMP-480V".into(),
        },
        OitmRow {
            item_code: "MX-BOLT-M8".into(),
            item_name: "Tornillo Hexagonal M8".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("5.00"),
            on_hand: dec("100"),
            u_corp_matnr: "BOLT-M8".into(),
        },
        OitmRow {
            item_code: "MX-VALVE-SOL".into(),
            item_name: "Válvula Solenoide 24V".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("1600.00"),
            on_hand: dec("0"),
            u_corp_matnr: "VALVE-SOLENOID".into(),
        },
        OitmRow {
            item_code: "OLD-RELAY-01".into(),
            item_name: "Relevador Obsoleto".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("300.00"),
            on_hand: dec("0"),
            u_corp_matnr: String::new(),
        },
        // Defect #1c: UoM dimension mismatch (EA Count in B1 vs M Length in S/4 MARA)
        OitmRow {
            item_code: "MX-TUBE-12".into(),
            item_name: "Tubo Cobre 12mm (Tramo)".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("250.00"),
            on_hand: dec("0"),
            u_corp_matnr: "COPPER-TUBE-12MM".into(),
        },
    ];

    // B1 BOM for MX-CHILLER-500: drifted vs DE-01 (missing VALVE-SOLENOID, qty 4 vs 6 on BOLT-M8, extra OLD-RELAY-01)
    b1.oitt = vec![OittRow {
        code: "MX-CHILLER-500".into(),
        tree_type: "P".into(),
        quantity: dec("1"),
        to_wh: "WHS-MTY".into(),
    }];
    b1.itt1 = vec![
        Itt1Row {
            father: "MX-CHILLER-500".into(),
            code: "MX-PUMP-480V".into(),
            quantity: dec("1"),
            warehouse: "WHS-MTY".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-CHILLER-500".into(),
            code: "MX-BOLT-M8".into(),
            quantity: dec("4"), // Drifted vs S/4 DE-01 qty 6!
            warehouse: "WHS-MTY".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-CHILLER-500".into(),
            code: "OLD-RELAY-01".into(), // Obsolete component still in MX-01!
            quantity: dec("1"),
            warehouse: "WHS-MTY".into(),
            issue_mthd: "M".into(),
        },
    ];

    // B1 Business Partners (intercompany sister suppliers US01 & DE01 + local MX customer)
    b1.ocrd = vec![
        OcrdRow {
            card_code: "V-IC-US01".into(),
            card_name: "BOMCAD USA Corp (Intercompany)".into(),
            card_type: "S".into(),
            lic_trad_num: "US-99-1234567".into(),
            currency: "USD".into(),
            u_intercompany_code: "US01".into(),
        },
        OcrdRow {
            card_code: "V-IC-DE01".into(),
            card_name: "BOMCAD GmbH (Intercompany)".into(),
            card_type: "S".into(),
            lic_trad_num: "DE123456789".into(),
            currency: "EUR".into(),
            u_intercompany_code: "DE01".into(),
        },
        OcrdRow {
            card_code: "C-MTY-ACME".into(),
            card_name: "Industrias Regiomontanas SA de CV".into(),
            card_type: "C".into(),
            lic_trad_num: "IRM200101AB1".into(),
            currency: "MXN".into(),
            u_intercompany_code: String::new(),
        },
    ];

    // B1 Intercompany POs (Defect #4)
    b1.opor = vec![
        // Paired with US01 SO-IC-9001: qty 10 vs 12, price $450 vs $500, date 2026-04-01 vs 2026-04-15
        OporRow {
            doc_entry: 7001,
            doc_num: "MX-PO-7001".into(),
            card_code: "V-IC-US01".into(),
            doc_date: d(2026, 4, 1),
            doc_due_date: Some(d(2026, 5, 1)),
            doc_cur: "USD".into(),
            num_at_card: "SO-IC-9001".into(),
        },
        // Paired with DE01 SO-IC-9002: currency MXN vs EUR!
        OporRow {
            doc_entry: 7002,
            doc_num: "MX-PO-7002".into(),
            card_code: "V-IC-DE01".into(),
            doc_date: d(2026, 4, 5),
            doc_due_date: Some(d(2026, 4, 25)),
            doc_cur: "MXN".into(),
            num_at_card: "SO-IC-9002".into(),
        },
        // Unmatched intercompany PO to US01 -> IC-MISSING-COUNTERPARTY!
        OporRow {
            doc_entry: 7003,
            doc_num: "MX-PO-7003".into(),
            card_code: "V-IC-US01".into(),
            doc_date: d(2026, 4, 12),
            doc_due_date: Some(d(2026, 5, 10)),
            doc_cur: "USD".into(),
            num_at_card: "SO-IC-MISSING".into(),
        },
    ];
    b1.por1 = vec![
        Por1Row {
            doc_entry: 7001,
            line_num: 1,
            item_code: "MX-PUMP-480V".into(),
            quantity: dec("10"),
            price: dec("450.00"),
            open_qty: dec("10"),
            whs_code: "WHS-MTY".into(),
        },
        Por1Row {
            doc_entry: 7002,
            line_num: 1,
            item_code: "MX-VALVE-SOL".into(),
            quantity: dec("20"),
            price: dec("1760.00"), // 80 EUR * 1.10 * 20 = 1760 MXN -> matches economically, currency mismatch!
            open_qty: dec("20"),
            whs_code: "WHS-MTY".into(),
        },
        Por1Row {
            doc_entry: 7003,
            line_num: 1,
            item_code: "MX-PUMP-480V".into(),
            quantity: dec("5"),
            price: dec("500.00"),
            open_qty: dec("5"),
            whs_code: "WHS-MTY".into(),
        },
    ];

    // B1 Customer Sales Order (Defect #6: Blind Regional ATP Gap -> demands 25 EA, only 5 EA locally!)
    b1.ordr = vec![OrdrRow {
        doc_entry: 5001,
        doc_num: "MX-SO-5001".into(),
        card_code: "C-MTY-ACME".into(),
        doc_date: d(2026, 4, 18),
        doc_due_date: d(2026, 4, 28),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![Rdr1Row {
        doc_entry: 5001,
        line_num: 1,
        item_code: "MX-PUMP-480V".into(),
        quantity: dec("25"),
        price: dec("12500.00"),
        whs_code: "WHS-MTY".into(),
        ship_date: Some(d(2026, 4, 26)),
        open_qty: Some(dec("25")),
    }];

    // B1 OITW Warehouse Balances
    // MX-PUMP-480V: OnHand=5 @ 9,000 = 45,000 MXN; MX-BOLT-M8: OnHand=100 @ 5 = 500 MXN -> Subledger = 45,500 MXN
    b1.oitw = vec![
        OitwRow {
            item_code: "MX-PUMP-480V".into(),
            whs_code: "WHS-MTY".into(),
            on_hand: dec("5"),
            is_commited: dec("25"),
            on_order: dec("10"),
            avg_price: dec("9000.00"),
        },
        OitwRow {
            item_code: "MX-BOLT-M8".into(),
            whs_code: "WHS-MTY".into(),
            on_hand: dec("100"),
            is_commited: dec("0"),
            on_order: dec("0"),
            avg_price: dec("5.00"),
        },
    ];

    // B1 OIGN / OIGE Movements (Defect #5: MX-PUMP-480V net = 10 - 3 = 7 vs OITW OnHand = 5!)
    b1.oign = vec![
        OignRow {
            doc_entry: 101,
            doc_num: "IGN-101".into(),
            doc_date: d(2026, 4, 2),
            item_code: "MX-PUMP-480V".into(),
            whs_code: "WHS-MTY".into(),
            quantity: dec("10"),
            price: dec("9000.00"),
            currency: "MXN".into(),
            comments: "Opening receipt".into(),
        },
        OignRow {
            doc_entry: 102,
            doc_num: "IGN-102".into(),
            doc_date: d(2026, 4, 2),
            item_code: "MX-BOLT-M8".into(),
            whs_code: "WHS-MTY".into(),
            quantity: dec("100"),
            price: dec("5.00"),
            currency: "MXN".into(),
            comments: "Bolts receipt".into(),
        },
    ];
    b1.oige = vec![OigeRow {
        doc_entry: 201,
        doc_num: "IGE-201".into(),
        doc_date: d(2026, 4, 6),
        item_code: "MX-PUMP-480V".into(),
        whs_code: "WHS-MTY".into(),
        quantity: dec("3"),
        price: dec("9000.00"),
        currency: "MXN".into(),
        comments: "Field issue".into(),
    }];

    // B1 OJDT / JDT1 (Balanced MXN journal: GL 1300 = 50,000 MXN vs OITW Subledger = 45,500 MXN -> INV-SUBLEDGER-GL-BREAK!)
    b1.ojdt = vec![OjdtRow {
        trans_id: 90001,
        ref_date: d(2026, 4, 2),
        memo: "Inventario inicial MX-01".into(),
        base_ref: "IGN-101".into(),
    }];
    b1.jdt1 = vec![
        Jdt1Row {
            trans_id: 90001,
            line_id: 0,
            account: "1300".into(),
            debit: dec("50000.00"),
            credit: dec("0"),
            fc_currency: String::new(),
            fc_debit: dec("0"),
            fc_credit: dec("0"),
            line_memo: "Inventory Raw MX".into(),
        },
        Jdt1Row {
            trans_id: 90001,
            line_id: 1,
            account: "3100".into(),
            debit: dec("0"),
            credit: dec("50000.00"),
            fc_currency: String::new(),
            fc_debit: dec("0"),
            fc_credit: dec("0"),
            line_memo: "Opening Balance Offset".into(),
        },
    ];

    // ---- 3D CAD Scene for ASM-CHILLER-500 at US-01 (Defect #3: CAD <-> ERP Drift) ----
    // US-01 ERP BOM expects: PUMP-480V (1), FRAME-STEEL (1), VALVE-SOLENOID (2), BOLT-M8 (6 via phantom kit)
    // CAD Scene has: PUMP-480V (1), FRAME-STEEL (1), BOLT-M8/1..4 (4 -> qty mismatch!), CAD-GHOST-BRACKET (1 -> unaccounted!),
    //   and is MISSING VALVE-SOLENOID!
    let cad_scene = make_scene(
        "sha256-chiller-500-rev-b",
        &[
            "PUMP-480V",
            "FRAME-STEEL",
            "BOLT-M8/1",
            "BOLT-M8/2",
            "BOLT-M8/3",
            "BOLT-M8/4",
            "CAD-GHOST-BRACKET",
        ],
    );

    SapLandscapeSnapshot::new("SNAP-2026-Q2-AUDIT", as_of)
        .with_s4(s4)
        .with_b1(b1)
        .with_cad_scene(
            Some(PartId::from("ASM-CHILLER-500")),
            Some(PlantId::from("US-01")),
            cad_scene,
        )
        .with_fx_table(make_fx_table())
}

#[test]
fn test_three_entity_federate_and_audit_all_six_failure_modes() {
    let snapshot = build_three_entity_dirty_snapshot();
    let store = InMemoryEventStore::new();

    let report = federate_and_audit(&snapshot, &store).expect("federate_and_audit succeeds");

    // Verify every single one of the 6 anomaly categories is detected!
    for cat in [
        AnomalyCategory::DirtyMasterData,
        AnomalyCategory::DriftedOrBrokenBom,
        AnomalyCategory::CadErpDrift,
        AnomalyCategory::IntercompanyRekeyBreak,
        AnomalyCategory::GrIrAndInventoryGlBreak,
        AnomalyCategory::BlindRegionalAtpGap,
    ] {
        let count = report.summary.by_category.get(&cat).copied().unwrap_or(0);
        assert!(
            count > 0,
            "expected anomalies in category {cat:?}, got 0 (all anomalies: {:#?})",
            report.anomalies
        );
    }

    let has_anomaly = |code: &str, record_substr: &str| -> bool {
        report.anomalies.iter().any(|a| {
            a.code == code
                && a.record_id.contains(record_substr)
                && !a.remediation.trim().is_empty()
                && !a.entities.is_empty()
        })
    };

    // ---- 1. Dirty Master Data exact assertions ----
    assert!(has_anomaly("MD-DUP-MATNR", "GASKET-EPDM"));
    assert!(has_anomaly("MD-INVALID-UOM", "BAD-UOM-PART"));
    assert!(has_anomaly("MD-UOM-DIM-MISMATCH", "MX-TUBE-12->COPPER-TUBE-12MM"));
    assert!(has_anomaly("MD-SKU-COLLISION", "CORP:PUMP-480V"));
    assert_eq!(
        report.summary.by_category[&AnomalyCategory::DirtyMasterData],
        4,
        "exact DirtyMasterData count"
    );

    // ---- 2. Drifted & Broken BOMs exact assertions ----
    assert!(has_anomaly("BOM-CYCLE", "STPO:DE-01:CYCLE:CYC-A"));
    assert!(has_anomaly("BOM-MISSING-CHILD", "OBSOLETE-SENSOR-99"));
    assert!(has_anomaly("BOM-BROKEN-PHANTOM", "PHANTOM:US-01:PHANTOM-SUBKIT"));
    assert!(has_anomaly("BOM-BROKEN-PHANTOM", "PHANTOM-STOCK:US-01:PHANTOM-SUBKIT"));
    assert!(has_anomaly("BOM-CROSS-ENTITY-DRIFT", "DE-01->MX-01:ASM-CHILLER-500"));
    assert!(has_anomaly("BOM-CROSS-ENTITY-DRIFT", "US-01->MX-01:ASM-CHILLER-500"));
    // Verify healthy phantom PHANTOM-FASTENER-KIT was NOT falsely flagged!
    assert!(
        !report
            .anomalies
            .iter()
            .any(|a| a.record_id.contains("PHANTOM-FASTENER-KIT")),
        "healthy phantom kit should not raise anomalies"
    );
    assert_eq!(
        report.summary.by_category[&AnomalyCategory::DriftedOrBrokenBom],
        6,
        "exact DriftedOrBrokenBom count"
    );

    // ---- 3. CAD <-> ERP Drift exact assertions ----
    assert!(has_anomaly("CAD-UNACCOUNTED-SOLID", "CAD-GHOST-BRACKET"));
    assert!(has_anomaly("CAD-MISSING-FROM-SCENE", "VALVE-SOLENOID"));
    assert!(has_anomaly("CAD-QTY-MISMATCH", "BOLT-M8"));
    assert_eq!(
        report.summary.by_category[&AnomalyCategory::CadErpDrift],
        3,
        "exact CadErpDrift count"
    );

    // ---- 4. B1 <-> S/4 Intercompany Re-Keying Breaks exact assertions ----
    assert!(has_anomaly("IC-QTY-MISMATCH", "MX-PO-7001<->US01:VBAK:SO-IC-9001:PUMP-480V"));
    assert!(has_anomaly("IC-PRICE-MISMATCH", "MX-PO-7001<->US01:VBAK:SO-IC-9001:PUMP-480V"));
    assert!(has_anomaly("IC-DATE-MISMATCH", "MX-PO-7001<->US01:VBAK:SO-IC-9001"));
    assert!(has_anomaly("IC-CURRENCY-MISMATCH", "MX-PO-7002<->DE01:VBAK:SO-IC-9002"));
    assert!(has_anomaly("IC-MISSING-COUNTERPARTY", "OPOR:MX01:MX-PO-7003"));
    assert_eq!(
        report.summary.by_category[&AnomalyCategory::IntercompanyRekeyBreak],
        5,
        "exact IntercompanyRekeyBreak count"
    );

    // ---- 5. GR/IR & Inventory-to-GL Breaks exact assertions ----
    assert!(has_anomaly("INV-MOVEMENT-BALANCE-BREAK", "MB51-MARD:US-01:FG01:PUMP-480V"));
    assert!(has_anomaly("INV-MOVEMENT-BALANCE-BREAK", "MB51-MARD:US-01:RAW1:PHANTOM-SUBKIT"));
    assert!(has_anomaly("INV-SUBLEDGER-GL-BREAK", "INV-GL:US01"));
    assert!(has_anomaly("INV-GRIR-BREAK", "GRIR:DE01:2110"));
    assert!(has_anomaly("INV-MOVEMENT-BALANCE-BREAK", "OIGN-OITW:MX01:WHS-MTY:MX-PUMP-480V"));
    assert!(has_anomaly("INV-SUBLEDGER-GL-BREAK", "INV-GL:MX01"));
    assert_eq!(
        report.summary.by_category[&AnomalyCategory::GrIrAndInventoryGlBreak],
        6,
        "exact GrIrAndInventoryGlBreak count"
    );

    // ---- 6. Blind Regional B1 ATP Gap + Exact Rescue Transfer Plan ----
    assert_eq!(
        report.summary.by_category[&AnomalyCategory::BlindRegionalAtpGap],
        1,
        "exact BlindRegionalAtpGap count"
    );
    assert!(has_anomaly("ATP-BLIND-B1-STOCKOUT", "ORDR:MX01:MX-SO-5001:MX-PUMP-480V"));
    assert_eq!(report.rescue_plans.len(), 1);
    let plan = &report.rescue_plans[0];
    assert_eq!(plan.b1_entity, CompanyCode::from("MX01"));
    assert_eq!(plan.b1_doc_num, "MX-SO-5001");
    assert_eq!(plan.canonical_part_id, PartId::from("PUMP-480V"));
    assert_eq!(plan.demanded_qty, dec("25"));
    assert_eq!(plan.local_available_qty, dec("5"));
    assert_eq!(plan.shortfall_qty, dec("20"));
    assert_eq!(plan.rescued_qty, dec("20"));
    assert_eq!(plan.remaining_gap_qty, dec("0"));
    assert_eq!(plan.legs.len(), 1);
    assert_eq!(plan.legs[0].from_company, CompanyCode::from("US01"));
    assert_eq!(plan.legs[0].from_plant, PlantId::from("US-01"));
    assert_eq!(plan.legs[0].transfer_qty, dec("20"));
    assert_eq!(plan.legs[0].estimated_lead_days, 4);

    // Verify severity summary adds up exactly
    assert_eq!(
        report.summary.total_anomalies,
        report.summary.critical_count + report.summary.error_count + report.summary.warning_count
    );
    assert_eq!(report.summary.total_anomalies, 25);
    assert!(report.summary.critical_count > 0);
    assert!(report.summary.error_count > 0);
    assert!(report.summary.warning_count > 0);

    // ---- Verify UnifiedEntityGraph spans all 3 entities + LO-VC migration ----
    assert_eq!(report.graph.entities.len(), 3);
    assert!(report.graph.entities.contains_key(&CompanyCode::from("US01")));
    assert!(report.graph.entities.contains_key(&CompanyCode::from("DE01")));
    assert!(report.graph.entities.contains_key(&CompanyCode::from("MX01")));
    assert_eq!(report.graph.avc_migration.tables.len(), 1);
    assert_eq!(report.graph.avc_migration.deprecated_action_count, 1);
    assert_eq!(report.graph.avc_migration.rules[0].avc_type, "PROCEDURE");
    assert!(report.graph.avc_migration.rules[0].avc_source.contains("self.PUMP_SKU"));

    // ---- Verify unified BOMCAD EventStore contains federated stock, orders, and journals across ALL 3 entities ----
    let finance = FinanceEngine::new("audit-verifier");
    for (co_str, expected_stock_positions) in [("US01", 2usize), ("DE01", 1usize), ("MX01", 2usize)] {
        let co = CompanyCode::from(co_str);

        // StockLedger replay works directly on the federated EventStore!
        let ledger = StockLedger::project(&store, &co).expect("project federated stock");
        assert_eq!(
            ledger.positions().count(),
            expected_stock_positions,
            "expected federated stock positions for {co_str}"
        );

        // Journals posted and trial balance balances cleanly for every entity!
        let tb = finance
            .trial_balance(&store, &co, d(2026, 4, 30))
            .expect("trial balance");
        assert!(tb.total_debits > Decimal::ZERO, "non-zero GL debits for {co_str}");
        assert_eq!(tb.total_debits, tb.total_credits, "balanced TB for {co_str}");
    }

    // Verify orders exist in EventStore across all 3 entities
    let us_pos = store
        .query(&EventFilter {
            company: Some(CompanyCode::from("US01")),
            aggregate_type: Some("po".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(!us_pos.is_empty(), "US01 federated PO events");

    let us_wos = store
        .query(&EventFilter {
            company: Some(CompanyCode::from("US01")),
            aggregate_type: Some("wo".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(us_wos.len(), 1, "US01 federated WO event");

    let de_sos = store
        .query(&EventFilter {
            company: Some(CompanyCode::from("DE01")),
            aggregate_type: Some("so".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(de_sos.len(), 1, "DE01 federated SO event");

    let mx_pos = store
        .query(&EventFilter {
            company: Some(CompanyCode::from("MX01")),
            aggregate_type: Some("po".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(!mx_pos.is_empty(), "MX01 federated B1 PO events");

    let mx_sos = store
        .query(&EventFilter {
            company: Some(CompanyCode::from("MX01")),
            aggregate_type: Some("so".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(mx_sos.len(), 1, "MX01 federated B1 SO event");

    // Verify S/4 CSV round-trip export of the unified federated graph + store
    let exported = export_to_sap_s4_csv(&report.graph, &store).expect("export S/4 CSV bundle");
    let mut companies = BTreeMap::new();
    companies.insert(CompanyCode::from("US01"), Currency::USD);
    companies.insert(CompanyCode::from("DE01"), Currency::EUR);
    companies.insert(CompanyCode::from("MX01"), Currency::MXN);
    let mut plants = BTreeMap::new();
    plants.insert(PlantId::from("US-01"), CompanyCode::from("US01"));
    plants.insert(PlantId::from("DE-01"), CompanyCode::from("DE01"));
    plants.insert(PlantId::from("MX-01"), CompanyCode::from("MX01"));

    let reimported = exported
        .to_extract(ErpOrigin::SapS4Hana, companies, plants)
        .expect("re-parse exported S/4 CSV bundle");
    assert!(!reimported.mara.is_empty());
    assert!(!reimported.mard.is_empty());
    assert!(!reimported.stpo.is_empty());
    assert!(!reimported.acdoca.is_empty());
    assert!(!reimported.ekko.is_empty());
    assert!(!reimported.vbak.is_empty());
}

#[test]
fn test_clean_three_entity_landscape_zero_anomalies_and_exact_gl_reconciliation() {
    let as_of = d(2026, 4, 20);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01")
        .with_customer_entity("IC-MX01", "MX01");

    s4.mara = vec![
        MaraRow {
            matnr: "ASM-PUMP-100".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Pump Assembly 100".into(),
            brgew: dec("25"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "HOUSING-AL".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Aluminum Housing".into(),
            brgew: dec("10"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "TUBE-CU".into(),
            mtart: "ROH".into(),
            meins: "M".into(),
            maktx: "Copper Tube".into(),
            brgew: dec("0.5"),
            gewei: "KG".into(),
        },
    ];
    s4.mard = vec![
        MardRow {
            matnr: "HOUSING-AL".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            labst: dec("50"),
            insme: dec("0"),
            speme: dec("0"),
        },
        MardRow {
            matnr: "HOUSING-AL".into(),
            werks: "DE-01".into(),
            lgort: "RAW1".into(),
            labst: dec("20"),
            insme: dec("0"),
            speme: dec("0"),
        },
    ];
    s4.mb51 = vec![
        Mb51Row {
            mblnr: "5001".into(),
            bwart: "101".into(),
            matnr: "HOUSING-AL".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            menge: dec("50"),
            dmbtr: dec("5000.00"),
            waers: "USD".into(),
            budat: d(2026, 4, 2),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: "PO-US-1".into(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "5002".into(),
            bwart: "101".into(),
            matnr: "HOUSING-AL".into(),
            werks: "DE-01".into(),
            lgort: "RAW1".into(),
            menge: dec("20"),
            dmbtr: dec("1800.00"),
            waers: "EUR".into(),
            budat: d(2026, 4, 2),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: "PO-DE-1".into(),
            aufnr: String::new(),
        },
    ];
    s4.stpo = vec![
        StpoRow {
            stlnr: "BOM-1".into(),
            matnr: "ASM-PUMP-100".into(),
            idnrk: "HOUSING-AL".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-1".into(),
            matnr: "ASM-PUMP-100".into(),
            idnrk: "TUBE-CU".into(),
            menge: dec("1"),
            meins: "M".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0020".into(),
            werks: "US-01".into(),
        },
    ];
    s4.vbak = vec![VbakRow {
        vbeln: "SO-IC-CLEAN".into(),
        vkorg: "US01".into(),
        kunnr: "IC-MX01".into(),
        waerk: "USD".into(),
        bstnk: "MX-PO-CLEAN".into(),
        audat: Some(d(2026, 4, 5)),
        vdatu: Some(d(2026, 4, 20)),
    }];
    s4.vbap = vec![VbapRow {
        vbeln: "SO-IC-CLEAN".into(),
        posnr: "000010".into(),
        matnr: "HOUSING-AL".into(),
        werks: "US-01".into(),
        kwmeng: dec("10"),
        netwr: dec("1000.00"),
        bstnk: "MX-PO-CLEAN".into(),
        vrkme: "EA".into(),
    }];
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-US-1".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("5000.00"),
            rtcur: "USD".into(),
            hsl: dec("5000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 2),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-US-1".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-5000.00"),
            rtcur: "USD".into(),
            hsl: dec("-5000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 2),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR/IR".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "DOC-DE-1".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("1800.00"),
            rtcur: "EUR".into(),
            hsl: dec("1800.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 4, 2),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "DOC-DE-1".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-1800.00"),
            rtcur: "EUR".into(),
            hsl: dec("-1800.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 4, 2),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR/IR".into(),
        },
    ];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "MX-ASM-100".into(),
            item_name: "Bomba Ensamblada 100".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("5000.00"),
            on_hand: dec("0"),
            u_corp_matnr: "ASM-PUMP-100".into(),
        },
        OitmRow {
            item_code: "MX-HOUSING".into(),
            item_name: "Carcasa Aluminio".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("2000.00"),
            on_hand: dec("15"),
            u_corp_matnr: "HOUSING-AL".into(),
        },
        // Compatible UoM in mm (1000 MM == 1 M in S/4!) -> zero drift!
        OitmRow {
            item_code: "MX-TUBE-MM".into(),
            item_name: "Tubo Cobre (mm)".into(),
            invntry_uom: "MM".into(),
            buy_unit_msr: "M".into(),
            avg_price: dec("1.00"),
            on_hand: dec("0"),
            u_corp_matnr: "TUBE-CU".into(),
        },
    ];
    b1.itt1 = vec![
        Itt1Row {
            father: "MX-ASM-100".into(),
            code: "MX-HOUSING".into(),
            quantity: dec("1"),
            warehouse: "WHS-MX".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-ASM-100".into(),
            code: "MX-TUBE-MM".into(),
            quantity: dec("1000"), // 1000 mm == 1 m -> exact match!
            warehouse: "WHS-MX".into(),
            issue_mthd: "B".into(),
        },
    ];
    b1.ocrd = vec![OcrdRow {
        card_code: "V-US01".into(),
        card_name: "BOMCAD USA".into(),
        card_type: "S".into(),
        lic_trad_num: "US-99-000".into(),
        currency: "USD".into(),
        u_intercompany_code: "US01".into(),
    }];
    b1.opor = vec![OporRow {
        doc_entry: 1,
        doc_num: "MX-PO-CLEAN".into(),
        card_code: "V-US01".into(),
        doc_date: d(2026, 4, 6),
        doc_due_date: Some(d(2026, 4, 20)),
        doc_cur: "USD".into(),
        num_at_card: "SO-IC-CLEAN".into(),
    }];
    b1.por1 = vec![Por1Row {
        doc_entry: 1,
        line_num: 1,
        item_code: "MX-HOUSING".into(),
        quantity: dec("10"),
        price: dec("100.00"),
        open_qty: dec("10"),
        whs_code: "WHS-MX".into(),
    }];
    b1.ordr = vec![OrdrRow {
        doc_entry: 10,
        doc_num: "MX-SO-OK".into(),
        card_code: "CUST-1".into(),
        doc_date: d(2026, 4, 15),
        doc_due_date: d(2026, 4, 25),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![Rdr1Row {
        doc_entry: 10,
        line_num: 1,
        item_code: "MX-HOUSING".into(),
        quantity: dec("10"),
        price: dec("3000.00"),
        whs_code: "WHS-MX".into(),
        ship_date: Some(d(2026, 4, 22)),
        open_qty: Some(dec("10")),
    }];
    b1.oitw = vec![OitwRow {
        item_code: "MX-HOUSING".into(),
        whs_code: "WHS-MX".into(),
        on_hand: dec("15"),
        is_commited: dec("10"),
        on_order: dec("10"),
        avg_price: dec("2000.00"),
    }];
    b1.oign = vec![OignRow {
        doc_entry: 1,
        doc_num: "IGN-1".into(),
        doc_date: d(2026, 4, 1),
        item_code: "MX-HOUSING".into(),
        whs_code: "WHS-MX".into(),
        quantity: dec("15"),
        price: dec("2000.00"),
        currency: "MXN".into(),
        comments: "Clean receipt".into(),
    }];
    b1.ojdt = vec![OjdtRow {
        trans_id: 1,
        ref_date: d(2026, 4, 1),
        memo: "Clean inventory".into(),
        base_ref: "IGN-1".into(),
    }];
    b1.jdt1 = vec![
        Jdt1Row {
            trans_id: 1,
            line_id: 0,
            account: "1300".into(),
            debit: dec("30000.00"),
            credit: dec("0"),
            fc_currency: String::new(),
            fc_debit: dec("0"),
            fc_credit: dec("0"),
            line_memo: "Inv".into(),
        },
        Jdt1Row {
            trans_id: 1,
            line_id: 1,
            account: "2110".into(),
            debit: dec("0"),
            credit: dec("30000.00"),
            fc_currency: String::new(),
            fc_debit: dec("0"),
            fc_credit: dec("0"),
            line_memo: "GR/IR".into(),
        },
    ];

    let cad = make_scene("sha256-clean-pump-100", &["HOUSING-AL", "TUBE-CU"]);
    let snapshot = SapLandscapeSnapshot::new("SNAP-CLEAN", as_of)
        .with_s4(s4)
        .with_b1(b1)
        .with_cad_scene(
            Some(PartId::from("ASM-PUMP-100")),
            Some(PlantId::from("US-01")),
            cad,
        )
        .with_fx_table(make_fx_table());

    let store = InMemoryEventStore::new();
    let report = federate_and_audit(&snapshot, &store).expect("clean federation succeeds");

    assert!(
        report.anomalies.is_empty(),
        "expected ZERO anomalies on clean landscape, got: {:#?}",
        report.anomalies
    );
    assert!(report.rescue_plans.is_empty());

    // Prove StockLedger subledger-to-GL reconciliation equals exact 0.00 on all 3 entities!
    for co_str in ["US01", "DE01", "MX01"] {
        let ledger = StockLedger::project(&store, &CompanyCode::from(co_str)).unwrap();
        let recon = ledger.reconcile();
        assert!(
            recon.is_reconciled,
            "expected exact 0.00 subledger-to-GL reconciliation for {co_str}, got diff={}",
            recon.difference
        );
    }
}

#[test]
fn test_s4_csv_and_json_roundtrip_all_tables() {
    let mut ext = S4Extract::new(ErpOrigin::SapR3)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");

    ext.mara = vec![MaraRow {
        matnr: "MOTOR-15KW".into(),
        mtart: "HALB".into(),
        meins: "ST".into(),
        maktx: "15kW Induction Motor".into(),
        brgew: dec("64.25"),
        gewei: "KG".into(),
    }];
    ext.marc = vec![MarcRow {
        matnr: "MOTOR-15KW".into(),
        werks: "US-01".into(),
        dismm: "PD".into(),
        plifz: 14,
        eisbe: dec("10"),
        beskz: "E".into(),
        sobsl: "50".into(),
    }];
    ext.mard = vec![MardRow {
        matnr: "MOTOR-15KW".into(),
        werks: "US-01".into(),
        lgort: "FG01".into(),
        labst: dec("42.5"),
        insme: dec("3"),
        speme: dec("1"),
    }];
    ext.stko = vec![StkoRow {
        stlnr: "00001234".into(),
        matnr: "MOTOR-15KW".into(),
        werks: "US-01".into(),
        stlan: "1".into(),
        stlal: "01".into(),
        bmeng: dec("1"),
        bmein: "EA".into(),
        datuv: Some(d(2026, 1, 1)),
        datub: Some(d(9999, 12, 31)),
    }];
    ext.stpo = vec![StpoRow {
        stlnr: "00001234".into(),
        matnr: "MOTOR-15KW".into(),
        idnrk: "STATOR-15KW".into(),
        menge: dec("1"),
        meins: "EA".into(),
        dumps: "X".into(),
        datuv: Some(d(2026, 1, 1)),
        datub: Some(d(9999, 12, 31)),
        posnr: "0010".into(),
        werks: "US-01".into(),
    }];
    ext.plko = vec![PlkoRow {
        plnnr: "500001".into(),
        plnal: "01".into(),
        matnr: "MOTOR-15KW".into(),
        werks: "US-01".into(),
        ktext: "Motor Winding".into(),
    }];
    ext.plpo = vec![PlpoRow {
        plnnr: "500001".into(),
        vornr: "0010".into(),
        arbpl: "WC-WIND-01".into(),
        vgw01: dec("20"),
        vgw02: dec("95.5"),
        vge01: "MIN".into(),
        vge02: "MIN".into(),
        ltxa1: "Wind copper stator".into(),
    }];
    ext.ekko = vec![EkkoRow {
        ebeln: "45000999".into(),
        bukrs: "US01".into(),
        lifnr: "VEND-001".into(),
        waers: "USD".into(),
        bedat: Some(d(2026, 4, 10)),
    }];
    ext.ekpo = vec![EkpoRow {
        ebeln: "45000999".into(),
        ebelp: "00010".into(),
        matnr: "STATOR-15KW".into(),
        werks: "US-01".into(),
        menge: dec("25"),
        netpr: dec("180.50"),
        knttp: "Q".into(),
        ps_psp_pnr: "WBS-9001".into(),
        meins: "EA".into(),
    }];
    ext.afko = vec![AfkoRow {
        aufnr: "0001000200".into(),
        matnr: "MOTOR-15KW".into(),
        werks: "US-01".into(),
        gamng: dec("10"),
        gstrp: Some(d(2026, 4, 12)),
        gltrp: Some(d(2026, 4, 22)),
        gmein: "EA".into(),
    }];
    ext.vbak = vec![VbakRow {
        vbeln: "0000088811".into(),
        vkorg: "US01".into(),
        kunnr: "CUST-99".into(),
        waerk: "USD".into(),
        bstnk: "PO-CUST-55".into(),
        audat: Some(d(2026, 4, 14)),
        vdatu: Some(d(2026, 5, 1)),
    }];
    ext.vbap = vec![VbapRow {
        vbeln: "0000088811".into(),
        posnr: "000010".into(),
        matnr: "MOTOR-15KW".into(),
        werks: "US-01".into(),
        kwmeng: dec("4"),
        netwr: dec("4800.00"),
        bstnk: "PO-CUST-55".into(),
        vrkme: "EA".into(),
    }];
    ext.mb51 = vec![Mb51Row {
        mblnr: "4900012345".into(),
        bwart: "101".into(),
        matnr: "MOTOR-15KW".into(),
        werks: "US-01".into(),
        lgort: "FG01".into(),
        menge: dec("10"),
        dmbtr: dec("4500.00"),
        waers: "USD".into(),
        budat: d(2026, 4, 15),
        meins: "EA".into(),
        shkzg: "S".into(),
        ebeln: "45000999".into(),
        aufnr: String::new(),
    }];
    ext.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "0100000055".into(),
            docln: "000001".into(),
            racct: "0000001300".into(),
            tsl: dec("4500.00"),
            rtcur: "USD".into(),
            hsl: dec("4500.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 15),
            vbund: "DE01".into(),
            ps_posid: "WBS-9001".into(),
            sgtxt: "Stator receipt".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "0100000055".into(),
            docln: "000002".into(),
            racct: "0000002110".into(),
            tsl: dec("-4500.00"),
            rtcur: "USD".into(),
            hsl: dec("-4500.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 15),
            vbund: "DE01".into(),
            ps_posid: String::new(),
            sgtxt: "GR/IR".into(),
        },
    ];
    ext.variant_tables = vec![VariantTableRow {
        var_table: "VT_MOTOR".into(),
        row_id: 1,
        characteristic: "VOLTAGE".into(),
        value: "480V".into(),
        class_name: "CL_300".into(),
    }];
    ext.variant_deps = vec![VariantDep {
        dep_name: "DEP_V480".into(),
        dep_type: "SELECTION_CONDITION".into(),
        object_id: "MOTOR-15KW".into(),
        source_code: "$ROOT.VOLTAGE = '480V'".into(),
        status: "1".into(),
    }];

    // Full CSV Bundle round-trip
    let csv_bundle = S4CsvBundle::from_extract(&ext).expect("serialize S4 CSV bundle");
    let parsed = csv_bundle
        .to_extract(
            ErpOrigin::SapR3,
            ext.companies.clone(),
            ext.plant_to_company.clone(),
        )
        .expect("parse S4 CSV bundle");

    assert_eq!(parsed.mara, ext.mara);
    assert_eq!(parsed.marc, ext.marc);
    assert_eq!(parsed.mard, ext.mard);
    assert_eq!(parsed.stko, ext.stko);
    assert_eq!(parsed.stpo, ext.stpo);
    assert_eq!(parsed.plko, ext.plko);
    assert_eq!(parsed.plpo, ext.plpo);
    assert_eq!(parsed.ekko, ext.ekko);
    assert_eq!(parsed.ekpo, ext.ekpo);
    assert_eq!(parsed.afko, ext.afko);
    assert_eq!(parsed.vbak, ext.vbak);
    assert_eq!(parsed.vbap, ext.vbap);
    assert_eq!(parsed.mb51, ext.mb51);
    assert_eq!(parsed.acdoca, ext.acdoca);
    assert_eq!(parsed.variant_tables, ext.variant_tables);
    assert_eq!(parsed.variant_deps, ext.variant_deps);

    // Full JSON round-trip
    let json = ext.to_json().expect("S4 JSON serialize");
    let from_json = S4Extract::from_json(&json).expect("S4 JSON deserialize");
    assert_eq!(from_json.mara, ext.mara);
    assert_eq!(from_json.stpo, ext.stpo);
    assert_eq!(from_json.acdoca, ext.acdoca);

    // Real SAP SE16N quirks: YYYYMMDD dates + trailing minus sign ("20.00-") on MB51
    let sap_quirk_mb51 = "\
MBLNR,BWART,MATNR,WERKS,LGORT,MENGE,DMBTR,WAERS,BUDAT
4900099999,261,MOTOR-15KW,US-01,FG01,20.00-,9000.00-,USD,20260418
";
    let parsed_quirk = S4Extract::parse_mb51_csv(sap_quirk_mb51).expect("parse SAP SE16N quirks");
    assert_eq!(parsed_quirk.len(), 1);
    assert_eq!(parsed_quirk[0].budat, d(2026, 4, 18));
    assert_eq!(parsed_quirk[0].signed_qty(), dec("-20.00"));
    assert_eq!(parsed_quirk[0].signed_amount(), dec("-9000.00"));
}

#[test]
fn test_b1_csv_and_json_roundtrip_all_tables() {
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![OitmRow {
        item_code: "MX-SKU-01".into(),
        item_name: "Sensor de Presión".into(),
        invntry_uom: "EA".into(),
        buy_unit_msr: "EA".into(),
        avg_price: dec("1450.25"),
        on_hand: dec("18"),
        u_corp_matnr: "SENS-PRESS-01".into(),
    }];
    b1.oitt = vec![OittRow {
        code: "MX-ASM-01".into(),
        tree_type: "P".into(),
        quantity: dec("1"),
        to_wh: "WHS-01".into(),
    }];
    b1.itt1 = vec![Itt1Row {
        father: "MX-ASM-01".into(),
        code: "MX-SKU-01".into(),
        quantity: dec("2"),
        warehouse: "WHS-01".into(),
        issue_mthd: "B".into(),
    }];
    b1.ocrd = vec![OcrdRow {
        card_code: "P-US01".into(),
        card_name: "BOMCAD US Intercompany".into(),
        card_type: "S".into(),
        lic_trad_num: "XEXX010101000".into(),
        currency: "USD".into(),
        u_intercompany_code: "US01".into(),
    }];
    b1.ordr = vec![OrdrRow {
        doc_entry: 1001,
        doc_num: "SO-MX-1001".into(),
        card_code: "C-MTY-01".into(),
        doc_date: d(2026, 4, 10),
        doc_due_date: d(2026, 4, 24),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![Rdr1Row {
        doc_entry: 1001,
        line_num: 1,
        item_code: "MX-SKU-01".into(),
        quantity: dec("5"),
        price: dec("2100.00"),
        whs_code: "WHS-01".into(),
        ship_date: Some(d(2026, 4, 20)),
        open_qty: Some(dec("5")),
    }];
    b1.opor = vec![OporRow {
        doc_entry: 2001,
        doc_num: "PO-MX-2001".into(),
        card_code: "P-US01".into(),
        doc_date: d(2026, 4, 8),
        doc_due_date: Some(d(2026, 4, 18)),
        doc_cur: "USD".into(),
        num_at_card: "SO-US-8801".into(),
    }];
    b1.por1 = vec![Por1Row {
        doc_entry: 2001,
        line_num: 1,
        item_code: "MX-SKU-01".into(),
        quantity: dec("10"),
        price: dec("72.50"),
        open_qty: dec("10"),
        whs_code: "WHS-01".into(),
    }];
    b1.ojdt = vec![OjdtRow {
        trans_id: 30001,
        ref_date: d(2026, 4, 9),
        memo: "Entrada de mercancía".into(),
        base_ref: "IGN-3001".into(),
    }];
    b1.jdt1 = vec![
        Jdt1Row {
            trans_id: 30001,
            line_id: 0,
            account: "1300".into(),
            debit: dec("26104.50"),
            credit: dec("0"),
            fc_currency: "USD".into(),
            fc_debit: dec("1305.23"),
            fc_credit: dec("0"),
            line_memo: "Inventario".into(),
        },
        Jdt1Row {
            trans_id: 30001,
            line_id: 1,
            account: "2110".into(),
            debit: dec("0"),
            credit: dec("26104.50"),
            fc_currency: "USD".into(),
            fc_debit: dec("0"),
            fc_credit: dec("1305.23"),
            line_memo: "GR/IR".into(),
        },
    ];
    b1.oitw = vec![OitwRow {
        item_code: "MX-SKU-01".into(),
        whs_code: "WHS-01".into(),
        on_hand: dec("18"),
        is_commited: dec("5"),
        on_order: dec("10"),
        avg_price: dec("1450.25"),
    }];
    b1.oign = vec![OignRow {
        doc_entry: 3001,
        doc_num: "IGN-3001".into(),
        doc_date: d(2026, 4, 9),
        item_code: "MX-SKU-01".into(),
        whs_code: "WHS-01".into(),
        quantity: dec("20"),
        price: dec("1450.25"),
        currency: "MXN".into(),
        comments: "Receipt".into(),
    }];
    b1.oige = vec![OigeRow {
        doc_entry: 4001,
        doc_num: "IGE-4001".into(),
        doc_date: d(2026, 4, 11),
        item_code: "MX-SKU-01".into(),
        whs_code: "WHS-01".into(),
        quantity: dec("2"),
        price: dec("1450.25"),
        currency: "MXN".into(),
        comments: "Sample issue".into(),
    }];

    // Full CSV Bundle round-trip
    let csv_bundle = B1CsvBundle::from_extract(&b1).expect("serialize B1 CSV bundle");
    let parsed = csv_bundle
        .to_extract("MX01", "MX-01", Currency::MXN)
        .expect("parse B1 CSV bundle");

    assert_eq!(parsed.oitm, b1.oitm);
    assert_eq!(parsed.oitt, b1.oitt);
    assert_eq!(parsed.itt1, b1.itt1);
    assert_eq!(parsed.ocrd, b1.ocrd);
    assert_eq!(parsed.ordr, b1.ordr);
    assert_eq!(parsed.rdr1, b1.rdr1);
    assert_eq!(parsed.opor, b1.opor);
    assert_eq!(parsed.por1, b1.por1);
    assert_eq!(parsed.ojdt, b1.ojdt);
    assert_eq!(parsed.jdt1, b1.jdt1);
    assert_eq!(parsed.oitw, b1.oitw);
    assert_eq!(parsed.oign, b1.oign);
    assert_eq!(parsed.oige, b1.oige);

    // Full JSON round-trip
    let json = b1.to_json().expect("B1 JSON serialize");
    let from_json = B1Extract::from_json(&json).expect("B1 JSON deserialize");
    assert_eq!(from_json.oitm, b1.oitm);
    assert_eq!(from_json.ojdt, b1.ojdt);
    assert_eq!(from_json.jdt1, b1.jdt1);

    // Real SAP B1 spelling quirk: `Qauntity` in OITT CSV
    let b1_quirk_oitt = "Code,TreeType,Qauntity,ToWH\nMX-ASM-01,P,2,WHS-01\n";
    let parsed_oitt = B1Extract::parse_oitt_csv(b1_quirk_oitt).expect("parse B1 Qauntity alias");
    assert_eq!(parsed_oitt[0].quantity, dec("2"));
}

#[test]
fn test_multi_donor_atp_rescue_split_protecting_safety_stock() {
    let as_of = d(2026, 4, 20);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01");

    s4.mara = vec![MaraRow {
        matnr: "DRIVE-VFD-20KW".into(),
        mtart: "FERT".into(),
        meins: "EA".into(),
        maktx: "20kW Variable Frequency Drive".into(),
        brgew: dec("18"),
        gewei: "KG".into(),
    }];
    // US-01: 35 on hand, 10 safety -> 25 transferable excess
    // DE-01: 20 on hand, 5 safety -> 15 transferable excess
    s4.marc = vec![
        MarcRow {
            matnr: "DRIVE-VFD-20KW".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 3,
            eisbe: dec("10"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "DRIVE-VFD-20KW".into(),
            werks: "DE-01".into(),
            dismm: "PD".into(),
            plifz: 6,
            eisbe: dec("5"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
    ];
    s4.mard = vec![
        MardRow {
            matnr: "DRIVE-VFD-20KW".into(),
            werks: "US-01".into(),
            lgort: "FG01".into(),
            labst: dec("35"),
            insme: dec("0"),
            speme: dec("0"),
        },
        MardRow {
            matnr: "DRIVE-VFD-20KW".into(),
            werks: "DE-01".into(),
            lgort: "FG01".into(),
            labst: dec("20"),
            insme: dec("0"),
            speme: dec("0"),
        },
    ];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![OitmRow {
        item_code: "MX-VFD-20KW".into(),
        item_name: "Variador 20kW".into(),
        invntry_uom: "EA".into(),
        buy_unit_msr: "EA".into(),
        avg_price: dec("15000"),
        on_hand: dec("2"),
        u_corp_matnr: "DRIVE-VFD-20KW".into(),
    }];
    b1.oitw = vec![OitwRow {
        item_code: "MX-VFD-20KW".into(),
        whs_code: "WHS-MTY".into(),
        on_hand: dec("2"),
        is_commited: dec("42"),
        on_order: dec("0"),
        avg_price: dec("15000"),
    }];
    // Customer demands 42 -> 2 local + 40 shortfall -> rescued by US-01 (25) + DE-01 (15) = 40!
    b1.ordr = vec![OrdrRow {
        doc_entry: 88,
        doc_num: "MX-SO-88".into(),
        card_code: "C-GDL-01".into(),
        doc_date: d(2026, 4, 19),
        doc_due_date: d(2026, 4, 30),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![Rdr1Row {
        doc_entry: 88,
        line_num: 1,
        item_code: "MX-VFD-20KW".into(),
        quantity: dec("42"),
        price: dec("24000"),
        whs_code: "WHS-MTY".into(),
        ship_date: Some(d(2026, 4, 28)),
        open_qty: Some(dec("42")),
    }];

    let snapshot = SapLandscapeSnapshot::new("SNAP-ATP-SPLIT", as_of)
        .with_s4(s4)
        .with_b1(b1);
    let store = InMemoryEventStore::new();
    let report = federate_and_audit(&snapshot, &store).expect("audit succeeds");

    assert_eq!(report.rescue_plans.len(), 1);
    let plan = &report.rescue_plans[0];
    assert_eq!(plan.shortfall_qty, dec("40"));
    assert_eq!(plan.rescued_qty, dec("40"));
    assert_eq!(plan.remaining_gap_qty, dec("0"));
    assert_eq!(plan.legs.len(), 2);
    assert_eq!(plan.legs[0].from_plant, PlantId::from("US-01"));
    assert_eq!(plan.legs[0].transfer_qty, dec("25"));
    assert_eq!(plan.legs[1].from_plant, PlantId::from("DE-01"));
    assert_eq!(plan.legs[1].transfer_qty, dec("15"));
}

#[test]
fn test_b1_cycles_broken_phantom_unbalanced_journal_and_lovc_migration() {
    let as_of = d(2026, 4, 20);
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "MX-A".into(),
            item_name: "Cycle A".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("10"),
            on_hand: dec("10"), // mismatches OITW=5 -> INV-OITM-OITW-BREAK!
            u_corp_matnr: String::new(),
        },
        OitmRow {
            item_code: "MX-B".into(),
            item_name: "Cycle B".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("10"),
            on_hand: dec("0"),
            u_corp_matnr: String::new(),
        },
        OitmRow {
            item_code: "MX-PHANTOM".into(),
            item_name: "Broken B1 Phantom".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("10"),
            on_hand: dec("4"),
            u_corp_matnr: String::new(),
        },
    ];
    b1.itt1 = vec![
        Itt1Row {
            father: "MX-A".into(),
            code: "MX-B".into(),
            quantity: dec("1"),
            warehouse: "WHS-1".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-B".into(),
            code: "MX-A".into(),
            quantity: dec("1"),
            warehouse: "WHS-1".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-A".into(),
            code: "MX-PHANTOM".into(),
            quantity: dec("1"),
            warehouse: "WHS-1".into(),
            issue_mthd: "P".into(),
        },
    ];
    b1.oitw = vec![
        OitwRow {
            item_code: "MX-A".into(),
            whs_code: "WHS-1".into(),
            on_hand: dec("5"),
            is_commited: dec("0"),
            on_order: dec("0"),
            avg_price: dec("10"),
        },
        OitwRow {
            item_code: "MX-PHANTOM".into(),
            whs_code: "WHS-1".into(),
            on_hand: dec("4"),
            is_commited: dec("0"),
            on_order: dec("0"),
            avg_price: dec("10"),
        },
    ];
    // Unbalanced B1 OJDT -> quarantined, never panics!
    b1.ojdt = vec![OjdtRow {
        trans_id: 555,
        ref_date: d(2026, 4, 15),
        memo: "Broken manual JE".into(),
        base_ref: "MAN-555".into(),
    }];
    b1.jdt1 = vec![Jdt1Row {
        trans_id: 555,
        line_id: 0,
        account: "1300".into(),
        debit: dec("90"),
        credit: dec("0"),
        fc_currency: String::new(),
        fc_debit: dec("0"),
        fc_credit: dec("0"),
        line_memo: "One-sided".into(),
    }];

    let snapshot = SapLandscapeSnapshot::new("SNAP-B1-EDGE", as_of).with_b1(b1);
    let store = InMemoryEventStore::new();
    let report = federate_and_audit(&snapshot, &store).expect("federation handles dirty B1 cleanly");

    assert!(report.anomalies.iter().any(|a| a.code == "BOM-CYCLE" && a.severity == AnomalySeverity::Critical));
    assert!(report.anomalies.iter().any(|a| a.code == "BOM-BROKEN-PHANTOM" && a.record_id.contains("MX-PHANTOM")));
    assert!(report.anomalies.iter().any(|a| a.code == "INV-OITM-OITW-BREAK"));
    assert!(report.anomalies.iter().any(|a| a.code == "GL-UNBALANCED-DOC"));
    assert_eq!(report.graph.federation_stats.journal_entries_quarantined, 1);

    // LO-VC -> AVC migration with incomplete table cell + ABAP variant function warning
    let tables = vec![
        VariantTableRow {
            var_table: "VT_PUMP".into(),
            row_id: 1,
            characteristic: "FLOW".into(),
            value: "100GPM".into(),
            class_name: "CL_PUMP".into(),
        },
        VariantTableRow {
            var_table: "VT_PUMP".into(),
            row_id: 1,
            characteristic: "HEAD".into(),
            value: "50M".into(),
            class_name: "CL_PUMP".into(),
        },
        VariantTableRow {
            var_table: "VT_PUMP".into(),
            row_id: 2,
            characteristic: "FLOW".into(),
            value: "200GPM".into(),
            class_name: "CL_PUMP".into(),
        },
    ];
    let deps = vec![VariantDep {
        dep_name: "ACT_LEGACY_FN".into(),
        dep_type: "ACTION".into(),
        object_id: "KMAT-PUMP".into(),
        source_code: "FUNCTION Z_CALC_HEAD (FLOW = $PARENT.FLOW, HEAD = $SELF.HEAD)".into(),
        status: "1".into(),
    }];
    let avc = migrate_lovc_to_avc(&tables, &deps);
    assert_eq!(avc.tables.len(), 1);
    assert_eq!(avc.tables[0].rows.len(), 2);
    assert_eq!(avc.deprecated_action_count, 1);
    assert_eq!(avc.rules[0].avc_type, "PROCEDURE");
    assert!(avc.rules[0].avc_source.contains("parent.FLOW"));
    assert!(avc.rules[0].avc_source.contains("self.HEAD"));
    assert!(avc.rules[0].migration_notes.len() >= 2);
    assert_eq!(avc.warnings.len(), 1);
}

#[test]
fn test_intercompany_unmatched_s4_so_line_mismatch_and_fx_price_mismatch() {
    let as_of = d(2026, 4, 20);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01")
        .with_customer_entity("IC-MX01", "MX01");

    s4.vbak = vec![
        // Paired with MX-PO-10: USD vs MXN + FX-converted economic price mismatch + extra S/4 line
        VbakRow {
            vbeln: "SO-US-10".into(),
            vkorg: "US01".into(),
            kunnr: "IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: "MX-PO-10".into(),
            audat: Some(d(2026, 4, 10)),
            vdatu: None,
        },
        // Orphan S/4 intercompany SO targeting MX01 with no matching B1 PO
        VbakRow {
            vbeln: "SO-US-ORPHAN".into(),
            vkorg: "US01".into(),
            kunnr: "IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: "MX-PO-NEVER-KEYED".into(),
            audat: Some(d(2026, 4, 11)),
            vdatu: None,
        },
    ];
    s4.vbap = vec![
        VbapRow {
            vbeln: "SO-US-10".into(),
            posnr: "000010".into(),
            matnr: "PART-A".into(),
            werks: "US-01".into(),
            kwmeng: dec("10"),
            netwr: dec("1000.00"), // $100/ea
            bstnk: "MX-PO-10".into(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "SO-US-10".into(),
            posnr: "000020".into(),
            matnr: "PART-EXTRA-S4".into(),
            werks: "US-01".into(),
            kwmeng: dec("5"),
            netwr: dec("250.00"),
            bstnk: "MX-PO-10".into(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "SO-US-ORPHAN".into(),
            posnr: "000010".into(),
            matnr: "PART-A".into(),
            werks: "US-01".into(),
            kwmeng: dec("2"),
            netwr: dec("200.00"),
            bstnk: "MX-PO-NEVER-KEYED".into(),
            vrkme: "EA".into(),
        },
    ];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.ocrd = vec![OcrdRow {
        card_code: "V-US01".into(),
        card_name: "US Corp".into(),
        card_type: "S".into(),
        lic_trad_num: "US-1".into(),
        currency: "USD".into(),
        u_intercompany_code: "US01".into(),
    }];
    b1.opor = vec![OporRow {
        doc_entry: 10,
        doc_num: "MX-PO-10".into(),
        card_code: "V-US01".into(),
        doc_date: d(2026, 4, 10),
        doc_due_date: None,
        doc_cur: "MXN".into(), // Mismatch vs USD; 1800 MXN / 20 = $90 != $100 -> FX price mismatch too!
        num_at_card: "SO-US-10".into(),
    }];
    b1.por1 = vec![
        Por1Row {
            doc_entry: 10,
            line_num: 1,
            item_code: "PART-A".into(),
            quantity: dec("10"),
            price: dec("1800.00"),
            open_qty: dec("10"),
            whs_code: "W1".into(),
        },
        Por1Row {
            doc_entry: 10,
            line_num: 2,
            item_code: "PART-EXTRA-B1".into(),
            quantity: dec("3"),
            price: dec("500.00"),
            open_qty: dec("3"),
            whs_code: "W1".into(),
        },
    ];

    let snapshot = SapLandscapeSnapshot::new("SNAP-IC-EDGE", as_of)
        .with_s4(s4)
        .with_b1(b1)
        .with_fx_table(make_fx_table());
    let store = InMemoryEventStore::new();
    let report = federate_and_audit(&snapshot, &store).unwrap();

    assert!(report.anomalies.iter().any(|a| a.code == "IC-CURRENCY-MISMATCH"));
    assert!(report.anomalies.iter().any(|a| a.code == "IC-PRICE-MISMATCH"));
    assert!(report.anomalies.iter().any(|a| a.code == "IC-LINE-MISMATCH" && a.record_id.contains("PART-EXTRA-S4")));
    assert!(report.anomalies.iter().any(|a| a.code == "IC-LINE-MISMATCH" && a.record_id.contains("PART-EXTRA-B1")));
    assert!(report.anomalies.iter().any(|a| a.code == "IC-MISSING-COUNTERPARTY" && a.record_id.contains("SO-US-ORPHAN")));
}

#[test]
fn test_s4_mbew_valuation_grir_mb51_mismatch_and_unbalanced_acdoca() {
    let as_of = d(2026, 4, 20);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");

    s4.mard = vec![MardRow {
        matnr: "VALVE-1".into(),
        werks: "US-01".into(),
        lgort: "RAW".into(),
        labst: dec("10"),
        insme: dec("0"),
        speme: dec("0"),
    }];
    // Explicit MBEW valuation: $1,500
    s4.mbew = vec![MbewRow {
        matnr: "VALVE-1".into(),
        bwkey: "US-01".into(),
        vprsv: "S".into(),
        stprs: dec("150.00"),
        verpr: dec("150.00"),
        peinh: dec("1"),
        lbkum: dec("10"),
        salk3: dec("1500.00"),
        waers: "USD".into(),
    }];
    // MB51 PO 101 receipt says $1,500, while ACDOCA 2110 credit only recorded $1,200!
    s4.mb51 = vec![Mb51Row {
        mblnr: "4901".into(),
        bwart: "101".into(),
        matnr: "VALVE-1".into(),
        werks: "US-01".into(),
        lgort: "RAW".into(),
        menge: dec("10"),
        dmbtr: dec("1500.00"),
        waers: "USD".into(),
        budat: d(2026, 4, 5),
        meins: "EA".into(),
        shkzg: "S".into(),
        ebeln: "PO-1".into(),
        aufnr: String::new(),
    }];
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-1".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("1200.00"),
            rtcur: "USD".into(),
            hsl: dec("1200.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 5),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Under-posted inv".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-1".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-1200.00"),
            rtcur: "USD".into(),
            hsl: dec("-1200.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 5),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Under-posted GR/IR".into(),
        },
        // Unbalanced ACDOCA document -> quarantined & flagged GL-UNBALANCED-DOC
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-BROKEN".into(),
            docln: "000001".into(),
            racct: "5000".into(),
            tsl: dec("99.00"),
            rtcur: "USD".into(),
            hsl: dec("99.00"),
            rhcur: "USD".into(),
            budat: d(2026, 4, 6),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Corrupt partial extract".into(),
        },
    ];

    let snapshot = SapLandscapeSnapshot::new("SNAP-MBEW-GRIR", as_of).with_s4(s4);
    let store = InMemoryEventStore::new();
    let report = federate_and_audit(&snapshot, &store).unwrap();

    assert!(report.anomalies.iter().any(|a| a.code == "GL-UNBALANCED-DOC" && a.record_id.contains("DOC-BROKEN")));
    assert!(report.anomalies.iter().any(|a| a.code == "INV-SUBLEDGER-GL-BREAK" && a.record_id == "INV-GL:US01"));
    assert!(report.anomalies.iter().any(|a| a.code == "INV-GRIR-BREAK" && a.record_id == "GRIR-MB51:US01:2110"));
    assert_eq!(report.graph.federation_stats.journal_entries_posted, 1);
    assert_eq!(report.graph.federation_stats.journal_entries_quarantined, 1);
}

#[test]
fn test_dirty_master_data_collisions_orphan_xref_and_stpo_uom_mismatch() {
    let as_of = d(2026, 4, 20);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");

    s4.mara = vec![
        // Colliding normalized SKUs: "0001001" vs "1001" and "VALVE-01" vs "VALVE_01"
        MaraRow {
            matnr: "0001001".into(),
            mtart: "ROH".into(),
            meins: "KG".into(),
            maktx: "Steel Rod (zero-padded)".into(),
            brgew: dec("5"),
            gewei: "NOTAMASS".into(), // Invalid weight unit!
        },
        MaraRow {
            matnr: "1001".into(),
            mtart: "ROH".into(),
            meins: "KG".into(),
            maktx: "Steel Rod".into(),
            brgew: dec("5"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VALVE-01".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Valve 01".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VALVE_01".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Valve 01 Underscore".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
    ];
    s4.stpo = vec![StpoRow {
        stlnr: "B1".into(),
        matnr: "VALVE-01".into(),
        idnrk: "1001".into(),
        menge: dec("2"),
        meins: "L".into(), // Volume vs child MARA Mass (KG) -> MD-UOM-DIM-MISMATCH!
        dumps: String::new(),
        datuv: None,
        datub: None,
        posnr: "0010".into(),
        werks: "US-01".into(),
    }];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        // Orphan U_CorpMatnr not in MARA
        OitmRow {
            item_code: "MX-ORPHAN".into(),
            item_name: "Orphan Item".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("10"),
            on_hand: dec("0"),
            u_corp_matnr: "DOES-NOT-EXIST".into(),
        },
        // Same ItemCode as MARA "VALVE-01", yet points U_CorpMatnr to "1001" -> Critical SKU collision!
        OitmRow {
            item_code: "VALVE-01".into(),
            item_name: "Conflicting Valve".into(),
            invntry_uom: "KG".into(),
            buy_unit_msr: "KG".into(),
            avg_price: dec("10"),
            on_hand: dec("0"),
            u_corp_matnr: "1001".into(),
        },
    ];

    let snapshot = SapLandscapeSnapshot::new("SNAP-MD-EDGE", as_of)
        .with_s4(s4)
        .with_b1(b1);
    let store = InMemoryEventStore::new();
    let report = federate_and_audit(&snapshot, &store).unwrap();

    assert!(report.anomalies.iter().any(|a| a.code == "MD-SKU-COLLISION" && a.record_id == "MARA:NORM:1001"));
    assert!(report.anomalies.iter().any(|a| a.code == "MD-SKU-COLLISION" && a.record_id == "MARA:NORM:VALVE-01"));
    assert!(report.anomalies.iter().any(|a| a.code == "MD-INVALID-WEIGHT-UOM" && a.record_id == "MARA:0001001"));
    assert!(report.anomalies.iter().any(|a| a.code == "MD-UOM-DIM-MISMATCH" && a.record_id.contains("STPO:B1")));
    assert!(report.anomalies.iter().any(|a| a.code == "MD-ORPHAN-XREF" && a.record_id.contains("MX-ORPHAN")));
    assert!(report.anomalies.iter().any(|a| {
        a.code == "MD-SKU-COLLISION"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "OITM:MX01:VALVE-01"
    }));
}

#[test]
fn test_cad_multilevel_subassembly_part_map_and_ignored_consumables() {
    let as_of = d(2026, 4, 20);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");

    for (m, u) in [
        ("TOP-MACHINE", "EA"),
        ("SUB-DRIVE", "EA"),
        ("MOTOR-CORE", "EA"),
        ("FRAME-STEEL", "EA"),
        ("GREASE-LITHIUM", "G"),
    ] {
        s4.mara.push(MaraRow {
            matnr: m.into(),
            mtart: "HALB".into(),
            meins: u.into(),
            maktx: m.into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        });
    }
    s4.stpo = vec![
        StpoRow {
            stlnr: "B-TOP".into(),
            matnr: "TOP-MACHINE".into(),
            idnrk: "SUB-DRIVE".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "B-TOP".into(),
            matnr: "TOP-MACHINE".into(),
            idnrk: "FRAME-STEEL".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0020".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "B-TOP".into(),
            matnr: "TOP-MACHINE".into(),
            idnrk: "GREASE-LITHIUM".into(),
            menge: dec("50"),
            meins: "G".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0030".into(),
            werks: "US-01".into(),
        },
        // Non-phantom subassembly child modeled as leaf solid in CAD
        StpoRow {
            stlnr: "B-SUB".into(),
            matnr: "SUB-DRIVE".into(),
            idnrk: "MOTOR-CORE".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
    ];

    let mut cfg = AuditConfig::default();
    cfg.cad_part_map
        .insert("chassis_body".into(), PartId::from("FRAME-STEEL"));
    cfg.cad_ignored_parts.insert(PartId::from("GREASE-LITHIUM"));

    let scene = make_scene("sha256-multilevel", &["MOTOR-CORE", "chassis_body"]);
    let snapshot = SapLandscapeSnapshot::new("SNAP-CAD-MULTI", as_of)
        .with_s4(s4)
        .with_cad_scene(
            Some(PartId::from("TOP-MACHINE")),
            Some(PlantId::from("US-01")),
            scene,
        )
        .with_config(cfg);

    let store = InMemoryEventStore::new();
    let report = federate_and_audit(&snapshot, &store).unwrap();
    assert!(
        report.anomalies.is_empty(),
        "expected zero CAD anomalies with multi-level leaf expansion + part_map + ignored consumables, got: {:#?}",
        report.anomalies
    );
}

#[test]
fn test_cross_unit_dimensional_atp_rescue_meters_to_millimeters() {
    let as_of = d(2026, 4, 20);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("DE01", Currency::EUR)
        .with_plant("DE-01", "DE01");

    s4.mara = vec![MaraRow {
        matnr: "COPPER-PIPE".into(),
        mtart: "ROH".into(),
        meins: "M".into(),
        maktx: "Copper Pipe (meters)".into(),
        brgew: dec("1"),
        gewei: "KG".into(),
    }];
    s4.mard = vec![MardRow {
        matnr: "COPPER-PIPE".into(),
        werks: "DE-01".into(),
        lgort: "RAW".into(),
        labst: dec("50"), // 50 m = 50,000 mm available in Germany
        insme: dec("0"),
        speme: dec("0"),
    }];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![OitmRow {
        item_code: "MX-PIPE-MM".into(),
        item_name: "Tubo Cobre (mm)".into(),
        invntry_uom: "MM".into(),
        buy_unit_msr: "MM".into(),
        avg_price: dec("0.50"),
        on_hand: dec("20000"), // 20,000 mm locally
        u_corp_matnr: "COPPER-PIPE".into(),
    }];
    b1.oitw = vec![OitwRow {
        item_code: "MX-PIPE-MM".into(),
        whs_code: "WHS-1".into(),
        on_hand: dec("20000"),
        is_commited: dec("60000"),
        on_order: dec("0"),
        avg_price: dec("0.50"),
    }];
    b1.ordr = vec![OrdrRow {
        doc_entry: 77,
        doc_num: "MX-SO-PIPE".into(),
        card_code: "CUST-MX".into(),
        doc_date: d(2026, 4, 18),
        doc_due_date: d(2026, 4, 25),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![Rdr1Row {
        doc_entry: 77,
        line_num: 1,
        item_code: "MX-PIPE-MM".into(),
        quantity: dec("60000"), // demands 60,000 mm -> 40,000 mm shortfall -> 40 m from DE-01!
        price: dec("1.00"),
        whs_code: "WHS-1".into(),
        ship_date: Some(d(2026, 4, 24)),
        open_qty: Some(dec("60000")),
    }];

    let snapshot = SapLandscapeSnapshot::new("SNAP-ATP-DIM", as_of)
        .with_s4(s4)
        .with_b1(b1);
    let store = InMemoryEventStore::new();
    let report = federate_and_audit(&snapshot, &store).unwrap();

    assert_eq!(report.rescue_plans.len(), 1);
    assert_eq!(report.rescue_plans[0].shortfall_qty, dec("40000"));
    assert_eq!(report.rescue_plans[0].rescued_qty, dec("40000"));
    assert_eq!(report.rescue_plans[0].remaining_gap_qty, dec("0"));
    assert_eq!(report.rescue_plans[0].legs[0].from_plant, PlantId::from("DE-01"));
    assert_eq!(report.rescue_plans[0].legs[0].transfer_qty, dec("40000"));
}

#[test]
fn test_jsonl_sqlite_disk_persistence_across_three_entities() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let snapshot = build_three_entity_dirty_snapshot();

    {
        let store = JsonlSqliteStore::open(tmp.path()).expect("open Tier 1 JsonlSqliteStore");
        let report = federate_and_audit(&snapshot, &store).expect("federate to disk store");
        assert!(report.graph.federation_stats.total_events_appended > 20);
    }

    // Reopen from disk and confirm all 3 entities' stock, orders, and journals persisted cleanly!
    let reopened = JsonlSqliteStore::open(tmp.path()).expect("reopen JsonlSqliteStore");
    for co_str in ["US01", "DE01", "MX01"] {
        let co = CompanyCode::from(co_str);
        let ledger = StockLedger::project(&reopened, &co).expect("replay disk stock");
        assert!(ledger.positions().count() > 0, "persisted stock for {co_str}");
        let journals = reopened
            .query(&EventFilter {
                company: Some(co),
                aggregate_type: Some("journal".into()),
                event_type: Some("journal.posted".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(!journals.is_empty(), "persisted journals for {co_str}");
    }
}

#[test]
fn rt4_p1_06_cross_scope_bom_cycle_between_plant_and_global_detected() {
    let as_of = d(2026, 5, 1);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("DE01", Currency::EUR)
        .with_plant("1000", "DE01");
    s4.mara = vec![
        MaraRow {
            matnr: "PART-A".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Subassembly A".into(),
            brgew: dec("1.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "PART-B".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Subassembly B".into(),
            brgew: dec("1.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "PART-C".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Leaf Part C".into(),
            brgew: dec("0.5"),
            gewei: "KG".into(),
        },
    ];
    s4.stko = vec![
        StkoRow {
            stlnr: "00010001".into(),
            matnr: "PART-A".into(),
            werks: "1000".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
        StkoRow {
            stlnr: "00010002".into(),
            matnr: "PART-B".into(),
            werks: String::new(), // GLOBAL scope!
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
    ];
    s4.stpo = vec![
        StpoRow {
            stlnr: "00010001".into(),
            matnr: "PART-A".into(),
            idnrk: "PART-B".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "1000".into(),
        },
        StpoRow {
            stlnr: "00010002".into(),
            matnr: "PART-B".into(),
            idnrk: "PART-A".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: String::new(), // GLOBAL scope!
        },
    ];

    let snap = SapLandscapeSnapshot::new("CROSS-SCOPE-CYCLE", as_of).with_s4(s4.clone());
    let report = federate_and_audit(&snap, &InMemoryEventStore::new()).expect("audit runs");
    let cycles: Vec<_> = report
        .anomalies
        .iter()
        .filter(|a| a.code == "BOM-CYCLE")
        .collect();
    assert_eq!(
        cycles.len(),
        1,
        "must detect cross-scope cycle PART-A -> PART-B -> PART-A at plant 1000, got: {:?}",
        report.anomalies
    );
    assert!(cycles[0].description.contains("1000"));
    assert!(cycles[0].description.contains("PART-A") && cycles[0].description.contains("PART-B"));

    // Plant-specific override of (PART-B, stlan="1", stlal="01") replacing PART-A with leaf PART-C
    // breaks the cross-scope cycle cleanly without false positives!
    let mut overridden = s4;
    overridden.stko.push(StkoRow {
        stlnr: "00010003".into(),
        matnr: "PART-B".into(),
        werks: "1000".into(),
        stlan: "1".into(),
        stlal: "01".into(),
        bmeng: dec("1"),
        bmein: "EA".into(),
        datuv: None,
        datub: None,
    });
    overridden.stpo.push(StpoRow {
        stlnr: "00010003".into(),
        matnr: "PART-B".into(),
        idnrk: "PART-C".into(),
        menge: dec("1"),
        meins: "EA".into(),
        dumps: String::new(),
        datuv: None,
        datub: None,
        posnr: "0010".into(),
        werks: "1000".into(),
    });
    let snap2 = SapLandscapeSnapshot::new("CROSS-SCOPE-OVERRIDE", as_of).with_s4(overridden);
    let report2 = federate_and_audit(&snap2, &InMemoryEventStore::new()).expect("audit runs");
    assert!(
        !report2.anomalies.iter().any(|a| a.code == "BOM-CYCLE"),
        "plant-specific override should shadow global BOM and have zero cycles, got: {:?}",
        report2.anomalies
    );
}

#[test]
fn rt4_p2_p0_05_s4_mbew_vbap_mb51_division_overflow_handled_without_panic() {
    use bomcad_sap_bridge::{MbewRow, SapBridgeError, run_shadow_audit};

    let as_of = d(2026, 4, 20);
    let huge = dec("1000000000000000000000000000");
    let tiny = dec("0.000001");

    // 1. MBEW STPRS / PEINH overflow -> Err(SapBridgeError::Validation) in federate_and_audit,
    //    and ShadowAnomaly in standalone run_shadow_audit (never panics!).
    let mut s4_mbew = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_mbew.mbew.push(MbewRow {
        matnr: "PART-OVF-MBEW".into(),
        bwkey: "US-01".into(),
        vprsv: "S".into(),
        stprs: huge,
        verpr: Decimal::ZERO,
        peinh: tiny,
        lbkum: dec("10"),
        salk3: Decimal::ZERO,
        waers: "USD".into(),
    });
    assert!(matches!(
        s4_mbew.mbew[0].checked_effective_unit_price(),
        Err(SapBridgeError::Validation(_))
    ));
    let snap_mbew = SapLandscapeSnapshot::new("MBEW-DIV-OVF", as_of).with_s4(s4_mbew);
    let err_mbew = federate_and_audit(&snap_mbew, &InMemoryEventStore::new())
        .expect_err("MBEW division overflow must fail cleanly with Validation error");
    assert!(matches!(err_mbew, SapBridgeError::Validation(_)));

    let audit_mbew = run_shadow_audit(&snap_mbew);
    assert!(
        audit_mbew
            .anomalies
            .iter()
            .any(|a| a.code == "INV-VALUATION-OVERFLOW"),
        "standalone run_shadow_audit must record INV-VALUATION-OVERFLOW instead of panicking"
    );

    // 2. VBAP NETWR / KWMENG overflow -> Err(SapBridgeError::Validation) in federate_and_audit!
    let mut s4_vbap = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_vbap.vbak.push(VbakRow {
        vbeln: "SO-OVF-1".into(),
        vkorg: "US01".into(),
        kunnr: "CUST-1".into(),
        waerk: "USD".into(),
        bstnk: String::new(),
        audat: Some(as_of),
        vdatu: None,
    });
    s4_vbap.vbap.push(VbapRow {
        vbeln: "SO-OVF-1".into(),
        posnr: "000010".into(),
        matnr: "PART-OVF-VBAP".into(),
        werks: "US-01".into(),
        kwmeng: tiny,
        netwr: huge,
        bstnk: String::new(),
        vrkme: "EA".into(),
    });
    assert!(matches!(
        s4_vbap.vbap[0].checked_unit_price(),
        Err(SapBridgeError::Validation(_))
    ));
    let snap_vbap = SapLandscapeSnapshot::new("VBAP-DIV-OVF", as_of).with_s4(s4_vbap);
    let err_vbap = federate_and_audit(&snap_vbap, &InMemoryEventStore::new())
        .expect_err("VBAP division overflow must fail cleanly with Validation error");
    assert!(matches!(err_vbap, SapBridgeError::Validation(_)));

    // 3. MB51 DMBTR / MENGE overflow with MARD -> Err(SapBridgeError::Validation), no panic!
    let mut s4_mb51 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_mb51.mard.push(MardRow {
        matnr: "PART-OVF-MB51".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        labst: dec("1"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    s4_mb51.mb51.push(Mb51Row {
        mblnr: "5000001".into(),
        bwart: "101".into(),
        matnr: "PART-OVF-MB51".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        menge: tiny,
        dmbtr: huge,
        waers: "USD".into(),
        budat: as_of,
        meins: "EA".into(),
        shkzg: "S".into(),
        ebeln: String::new(),
        aufnr: String::new(),
    });
    let snap_mb51 = SapLandscapeSnapshot::new("MB51-DIV-OVF", as_of).with_s4(s4_mb51);
    let err_mb51 = federate_and_audit(&snap_mb51, &InMemoryEventStore::new())
        .expect_err("MB51 unit cost division overflow must fail cleanly");
    assert!(matches!(err_mb51, SapBridgeError::Validation(_)));

    let audit_mb51 = run_shadow_audit(&snap_mb51);
    assert!(
        audit_mb51
            .anomalies
            .iter()
            .any(|a| a.code == "INV-VALUATION-OVERFLOW"),
        "standalone run_shadow_audit must record INV-VALUATION-OVERFLOW on MB51 overflow"
    );
}

#[test]
fn regression_rt4_p3_p0_05_hostile_sap_extract_decimal_overflows_never_panic() {
    use bomcad_sap_bridge::{SapBridgeError, run_shadow_audit};

    let as_of = d(2026, 5, 1);

    // 1. federate_and_audit: MARD.LABST = Decimal::MAX with MBEW.STPRS = 2 -> Err(Validation), no panic!
    let mut s4_mard = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_mard.mard.push(MardRow {
        matnr: "PART-MAX".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        labst: Decimal::MAX,
        insme: Decimal::ONE,
        speme: Decimal::ZERO,
    });
    s4_mard.mbew.push(MbewRow {
        matnr: "PART-MAX".into(),
        bwkey: "US-01".into(),
        vprsv: "S".into(),
        stprs: dec("2"),
        verpr: Decimal::ZERO,
        peinh: Decimal::ONE,
        lbkum: Decimal::MAX,
        salk3: Decimal::ZERO,
        waers: "USD".into(),
    });
    let snap_mard = SapLandscapeSnapshot::new("OVF-MARD-MBEW", as_of).with_s4(s4_mard);
    let err_mard = federate_and_audit(&snap_mard, &InMemoryEventStore::new())
        .expect_err("MARD.LABST * MBEW.STPRS overflow must return SapBridgeError::Validation");
    assert!(matches!(err_mard, SapBridgeError::Validation(_)));
    let audit_mard = run_shadow_audit(&snap_mard);
    assert!(
        audit_mard
            .anomalies
            .iter()
            .any(|a| a.code == "INV-VALUATION-OVERFLOW"),
        "run_shadow_audit must record INV-VALUATION-OVERFLOW without panicking"
    );

    // 2. federate_and_audit: B1 RDR1.Quantity = Decimal::MAX, Price = 2 -> Err(Validation), no panic!
    let mut b1_rdr = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1_rdr.ordr.push(OrdrRow {
        doc_entry: 1,
        doc_num: "SO-OVF-1".into(),
        card_code: "C-1".into(),
        doc_date: as_of,
        doc_due_date: as_of,
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    });
    b1_rdr.rdr1.push(Rdr1Row {
        doc_entry: 1,
        line_num: 1,
        item_code: "ITEM-OVF".into(),
        quantity: Decimal::MAX,
        price: dec("2"),
        whs_code: "WHS1".into(),
        ship_date: Some(as_of),
        open_qty: Some(Decimal::MAX),
    });
    let snap_rdr = SapLandscapeSnapshot::new("OVF-RDR1", as_of).with_b1(b1_rdr);
    let err_rdr = federate_and_audit(&snap_rdr, &InMemoryEventStore::new())
        .expect_err("RDR1.Quantity * Price overflow must return SapBridgeError::Validation");
    assert!(matches!(err_rdr, SapBridgeError::Validation(_)));

    // 3. run_shadow_audit + federate_and_audit: ACDOCA.HSL sum overflow (Decimal::MAX + 1) -> no panic!
    let mut s4_gl = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    for (ln, amt) in [("000001", Decimal::MAX), ("000002", Decimal::ONE)] {
        s4_gl.acdoca.push(AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-OVF-1".into(),
            docln: ln.into(),
            racct: "1300".into(),
            tsl: amt,
            rtcur: "USD".into(),
            hsl: amt,
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "overflow".into(),
        });
    }
    let snap_gl = SapLandscapeSnapshot::new("OVF-ACDOCA", as_of).with_s4(s4_gl);
    let audit_gl = run_shadow_audit(&snap_gl);
    assert!(
        audit_gl
            .anomalies
            .iter()
            .any(|a| a.code == "GL-AMOUNT-OVERFLOW"),
        "ACDOCA.HSL sum overflow must emit GL-AMOUNT-OVERFLOW without panicking"
    );
    let err_gl = federate_and_audit(&snap_gl, &InMemoryEventStore::new())
        .expect_err("ACDOCA TSL sum overflow must return Validation error");
    assert!(matches!(err_gl, SapBridgeError::Validation(_)));

    // 4. run_shadow_audit: POR1.Quantity * Price overflow in intercompany comparison -> no panic!
    let mut s4_ic = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_ic.vbak.push(VbakRow {
        vbeln: "SO-IC-OVF".into(),
        vkorg: "US01".into(),
        kunnr: "CUST-MX01".into(),
        bstnk: "PO-IC-OVF".into(),
        audat: Some(as_of),
        vdatu: Some(as_of),
        waerk: "USD".into(),
    });
    s4_ic.vbap.push(VbapRow {
        vbeln: "SO-IC-OVF".into(),
        posnr: "000010".into(),
        matnr: "PART-IC".into(),
        werks: "US-01".into(),
        kwmeng: dec("10"),
        netwr: dec("1000"),
        bstnk: "PO-IC-OVF".into(),
        vrkme: "EA".into(),
    });
    let mut b1_ic = B1Extract::new("MX01", "MX-01", Currency::USD);
    b1_ic.opor.push(OporRow {
        doc_entry: 10,
        doc_num: "PO-IC-OVF".into(),
        card_code: "V-US01".into(),
        doc_date: as_of,
        doc_due_date: Some(as_of),
        doc_cur: "USD".into(),
        num_at_card: "SO-IC-OVF".into(),
    });
    b1_ic.por1.push(Por1Row {
        doc_entry: 10,
        line_num: 1,
        item_code: "PART-IC".into(),
        quantity: Decimal::MAX,
        price: dec("2"),
        whs_code: "WHS1".into(),
        open_qty: Decimal::MAX,
    });
    let snap_ic = SapLandscapeSnapshot::new("OVF-POR1", as_of)
        .with_s4(s4_ic)
        .with_b1(b1_ic);
    let audit_ic = run_shadow_audit(&snap_ic);
    assert!(
        audit_ic
            .anomalies
            .iter()
            .any(|a| a.code == "IC-PRICE-OVERFLOW"),
        "POR1.Quantity * Price overflow must emit IC-PRICE-OVERFLOW without panicking"
    );

    // 5. run_shadow_audit: STPO BOM sum overflow + B1 JDT1 debit sum overflow -> no panic!
    let mut s4_bom = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    for pos in ["0010", "0020"] {
        s4_bom.stpo.push(StpoRow {
            stlnr: "0001".into(),
            matnr: "TOP".into(),
            idnrk: "COMP".into(),
            menge: Decimal::MAX,
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: pos.into(),
            werks: "US-01".into(),
        });
    }
    let mut b1_jdt = B1Extract::new("MX01", "MX-01", Currency::MXN);
    for lid in [0u32, 1u32] {
        b1_jdt.jdt1.push(Jdt1Row {
            trans_id: 99,
            line_id: lid,
            account: "1300".into(),
            debit: Decimal::MAX,
            credit: Decimal::ZERO,
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: "ovf".into(),
        });
    }
    let snap_mix = SapLandscapeSnapshot::new("OVF-BOM-JDT", as_of)
        .with_s4(s4_bom)
        .with_b1(b1_jdt);
    let audit_mix = run_shadow_audit(&snap_mix);
    assert!(
        audit_mix.anomalies.iter().any(|a| a.code == "BOM-QTY-OVERFLOW"),
        "STPO sum overflow must emit BOM-QTY-OVERFLOW"
    );
    assert!(
        audit_mix.anomalies.iter().any(|a| a.code == "GL-AMOUNT-OVERFLOW"),
        "JDT1 sum overflow must emit GL-AMOUNT-OVERFLOW"
    );
}

#[test]
fn regression_rt4_p0_03_shadow_audit_unchecked_decimal_panics_eliminated() {
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 5, 1);

    // 1. MARD.LABST = Decimal::MAX + MARC.EISBE = -1 + open B1 RDR1 demand ->
    //    must clamp negative EISBE to 0, emit MD-NEGATIVE-SAFETY-STOCK, and never panic at subtraction.
    let mut s4_1 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_1.mard.push(MardRow {
        matnr: "PART-RESCUE".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        labst: Decimal::MAX,
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    s4_1.marc.push(MarcRow {
        matnr: "PART-RESCUE".into(),
        werks: "US-01".into(),
        dismm: "PD".into(),
        beskz: "F".into(),
        sobsl: String::new(),
        plifz: 5,
        eisbe: dec("-1"),
    });
    let mut b1_1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1_1.ordr.push(OrdrRow {
        doc_entry: 1,
        doc_num: "SO-1".into(),
        card_code: "C-1".into(),
        doc_date: as_of,
        doc_due_date: as_of,
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    });
    b1_1.rdr1.push(Rdr1Row {
        doc_entry: 1,
        line_num: 0,
        item_code: "PART-RESCUE".into(),
        quantity: dec("10"),
        open_qty: Some(dec("10")),
        price: dec("50"),
        whs_code: "01".into(),
        ship_date: Some(as_of),
    });
    let snap_1 = SapLandscapeSnapshot::new("NEG-EISBE-MAX-LABST", as_of)
        .with_s4(s4_1)
        .with_b1(b1_1);
    let rep_1 = run_shadow_audit(&snap_1);
    assert!(
        rep_1
            .anomalies
            .iter()
            .any(|a| a.code == "MD-NEGATIVE-SAFETY-STOCK"),
        "negative MARC.EISBE must emit MD-NEGATIVE-SAFETY-STOCK"
    );
    assert_eq!(rep_1.rescue_plans.len(), 1);
    assert_eq!(rep_1.rescue_plans[0].rescued_qty, dec("10"));

    // 2. STPO.MENGE = Decimal::MAX + ITT1.Quantity = -1 ->
    //    must emit BOM-INVALID-QTY, skip inserting non-positive ITT1 into b1_canon_boms, and never panic.
    let mut s4_2 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_2.stpo.push(StpoRow {
        stlnr: "0001".into(),
        matnr: "ASM-1".into(),
        idnrk: "COMP-1".into(),
        menge: Decimal::MAX,
        meins: "EA".into(),
        dumps: String::new(),
        datuv: None,
        datub: None,
        posnr: "0010".into(),
        werks: "US-01".into(),
    });
    let mut b1_2 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1_2.itt1.push(Itt1Row {
        father: "ASM-1".into(),
        code: "COMP-1".into(),
        quantity: dec("-1"),
        warehouse: "01".into(),
        issue_mthd: "B".into(),
    });
    let snap_2 = SapLandscapeSnapshot::new("STPO-MAX-ITT1-NEG", as_of)
        .with_s4(s4_2)
        .with_b1(b1_2);
    let rep_2 = run_shadow_audit(&snap_2);
    assert!(
        rep_2.anomalies.iter().any(|a| a.code == "BOM-INVALID-QTY"),
        "negative ITT1 quantity must emit BOM-INVALID-QTY without panicking"
    );

    // 3. Two open B1 RDR1 lines each rescued for Decimal::MAX against two S/4 MARD storage locations ->
    //    AuditSummary::from_findings must saturate instead of panicking on addition overflow.
    let mut s4_3 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    for lgort in ["LOC1", "LOC2"] {
        s4_3.mard.push(MardRow {
            matnr: "PART-HUGE".into(),
            werks: "US-01".into(),
            lgort: lgort.into(),
            labst: Decimal::MAX,
            insme: Decimal::ZERO,
            speme: Decimal::ZERO,
        });
    }
    let mut b1_3 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    for (idx, doc_num) in [(1u64, "SO-H1"), (2u64, "SO-H2")] {
        b1_3.ordr.push(OrdrRow {
            doc_entry: idx,
            doc_num: doc_num.into(),
            card_code: "C-HUGE".into(),
            doc_date: as_of,
            doc_due_date: as_of,
            doc_cur: "MXN".into(),
            doc_status: "O".into(),
        });
        b1_3.rdr1.push(Rdr1Row {
            doc_entry: idx,
            line_num: 0,
            item_code: "PART-HUGE".into(),
            quantity: Decimal::MAX,
            open_qty: Some(Decimal::MAX),
            price: dec("1"),
            whs_code: "01".into(),
            ship_date: Some(as_of),
        });
    }
    let snap_3 = SapLandscapeSnapshot::new("DOUBLE-MAX-RESCUE", as_of)
        .with_s4(s4_3)
        .with_b1(b1_3);
    let rep_3 = run_shadow_audit(&snap_3);
    assert_eq!(rep_3.rescue_plans.len(), 2);
    assert_eq!(rep_3.summary.total_rescued_qty, Decimal::MAX);
}

#[test]
fn regression_rt4_p1_04_canonical_b1_cycle_and_diamond_dag_cad_audit_linear_time() {
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 5, 1);

    // 1. Canonical B1 cycle across aliased U_CorpMatnr codes:
    //    B1-A1 -> CORP-A, B1-A2 -> CORP-A, B1-B -> CORP-B
    //    ITT1 edges: B1-A1 -> B1-B, B1-B -> B1-A2  ==> canonical cycle CORP-A -> CORP-B -> CORP-A!
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    for (code, corp) in [
        ("B1-A1", "CORP-A"),
        ("B1-A2", "CORP-A"),
        ("B1-B", "CORP-B"),
    ] {
        b1.oitm.push(OitmRow {
            item_code: code.into(),
            item_name: code.into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            on_hand: Decimal::ZERO,
            u_corp_matnr: corp.into(),
            avg_price: dec("10"),
        });
    }
    b1.itt1.push(Itt1Row {
        father: "B1-A1".into(),
        code: "B1-B".into(),
        quantity: dec("1"),
        warehouse: "01".into(),
        issue_mthd: "B".into(),
    });
    b1.itt1.push(Itt1Row {
        father: "B1-B".into(),
        code: "B1-A2".into(),
        quantity: dec("1"),
        warehouse: "01".into(),
        issue_mthd: "B".into(),
    });
    let snap_cyc = SapLandscapeSnapshot::new("B1-CANON-CYCLE", as_of).with_b1(b1);
    let rep_cyc = run_shadow_audit(&snap_cyc);
    assert!(
        rep_cyc.anomalies.iter().any(|a| a.code == "BOM-CYCLE"),
        "aliased canonical B1 cycle CORP-A -> CORP-B -> CORP-A must emit BOM-CYCLE, got: {:?}",
        rep_cyc.anomalies
    );

    // 2. Depth-32 acyclic diamond DAG BOM attached to a 1-solid CAD scene:
    //    With O(2^depth) DFS this would take >4 billion steps (CPU DoS).
    //    With O(V + E) topological DAG DP this must finish in milliseconds and compute 2^32 accurately!
    let depth = 32usize;
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    // Level 0 root -> L1_A, L1_B; Level k -> L(k+1)_A, L(k+1)_B; Level depth -> LEAF_SOLID.
    s4.stpo.push(StpoRow {
        stlnr: "D0".into(),
        matnr: "DIAMOND-ROOT".into(),
        idnrk: "L1-A".into(),
        menge: dec("1"),
        meins: "EA".into(),
        dumps: String::new(),
        datuv: None,
        datub: None,
        posnr: "0010".into(),
        werks: "US-01".into(),
    });
    s4.stpo.push(StpoRow {
        stlnr: "D0".into(),
        matnr: "DIAMOND-ROOT".into(),
        idnrk: "L1-B".into(),
        menge: dec("1"),
        meins: "EA".into(),
        dumps: String::new(),
        datuv: None,
        datub: None,
        posnr: "0020".into(),
        werks: "US-01".into(),
    });
    for lvl in 1..depth {
        for side in ["A", "B"] {
            let parent = format!("L{lvl}-{side}");
            for (pos, next_side) in [("0010", "A"), ("0020", "B")] {
                s4.stpo.push(StpoRow {
                    stlnr: format!("D{lvl}{side}"),
                    matnr: parent.clone(),
                    idnrk: format!("L{}-{next_side}", lvl + 1),
                    menge: dec("1"),
                    meins: "EA".into(),
                    dumps: String::new(),
                    datuv: None,
                    datub: None,
                    posnr: pos.into(),
                    werks: "US-01".into(),
                });
            }
        }
    }
    for side in ["A", "B"] {
        s4.stpo.push(StpoRow {
            stlnr: format!("DL{side}"),
            matnr: format!("L{depth}-{side}"),
            idnrk: "LEAF-BOLT".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        });
    }

    let scene = make_scene("diamond-dag-32", &["LEAF-BOLT"]);
    let snap_dag = SapLandscapeSnapshot::new("DIAMOND-DAG-32", as_of)
        .with_s4(s4)
        .with_cad_scene(
            Some(PartId::from("DIAMOND-ROOT")),
            Some(PlantId::from("US-01")),
            scene,
        );

    let t0 = std::time::Instant::now();
    let rep_dag = run_shadow_audit(&snap_dag);
    let elapsed = t0.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "depth-32 diamond DAG CAD audit must run in O(V+E), took {elapsed:?}"
    );
    // Expected count of LEAF-BOLT across 2^32 paths = 4294967296 vs 1 CAD solid -> CAD-QTY-MISMATCH!
    let mismatch = rep_dag
        .anomalies
        .iter()
        .find(|a| a.code == "CAD-QTY-MISMATCH")
        .expect("expected CAD-QTY-MISMATCH for 2^32 ERP leaves vs 1 CAD solid");
    assert!(
        mismatch.description.contains("4294967296"),
        "expected exact 2^32 = 4294967296 accumulated quantity, got: {}",
        mismatch.description
    );
}

#[test]
fn regression_rt4_p6_p1_04_deep_bom_chain_no_stack_overflow_and_overlapping_cycles_break_cleanly() {
    let as_of = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();

    // 1) 15,000-node linear STPO BOM chain executed on a standard 2 MiB thread must NOT overflow stack!
    let handle = std::thread::Builder::new()
        .name("deep-bom-2mib".into())
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
                .with_company("US01", Currency::USD)
                .with_plant("US-01", "US01");
            for i in 0..15_000usize {
                s4.stpo.push(StpoRow {
                    stlnr: format!("B{i}"),
                    matnr: format!("N_{i}"),
                    idnrk: format!("N_{}", i + 1),
                    menge: dec("1"),
                    meins: "EA".into(),
                    dumps: String::new(),
                    datuv: None,
                    datub: None,
                    posnr: "0010".into(),
                    werks: "US-01".into(),
                });
            }
            let snap = SapLandscapeSnapshot::new("DEEP-15K", as_of).with_s4(s4);
            let report = federate_and_audit(&snap, &InMemoryEventStore::new())
                .expect("audit 15k linear BOM chain");
            assert!(
                !report.anomalies.iter().any(|a| a.code == "BOM-CYCLE"),
                "acyclic 15k linear chain must have 0 BOM-CYCLE anomalies"
            );
        })
        .expect("spawn 2 MiB thread");
    handle
        .join()
        .expect("15,000-node BOM chain must not stack-overflow on a 2 MiB stack");

    // 2) Overlapping cycle {A->D, D->C, C->B, B->D, D->E, E->B}:
    //    Removing the closing edge reported by BOM-CYCLE MUST eliminate ALL cycles (zero residual cycles)!
    let mut s4_ov = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    for (idx, (p, c)) in [
        ("A", "D"),
        ("D", "C"),
        ("C", "B"),
        ("B", "D"),
        ("D", "E"),
        ("E", "B"),
    ]
    .iter()
    .enumerate()
    {
        s4_ov.stpo.push(StpoRow {
            stlnr: format!("OV{idx}"),
            matnr: (*p).into(),
            idnrk: (*c).into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        });
    }
    let snap_ov = SapLandscapeSnapshot::new("OVERLAP-CYC", as_of).with_s4(s4_ov.clone());
    let rep_ov = federate_and_audit(&snap_ov, &InMemoryEventStore::new()).expect("audit overlap");
    let cyc_anomalies: Vec<_> = rep_ov
        .anomalies
        .iter()
        .filter(|a| a.code == "BOM-CYCLE")
        .collect();
    assert!(!cyc_anomalies.is_empty());

    // Simulate cutting the closing edge of every reported BOM-CYCLE path and re-auditing.
    let mut cut_edges: Vec<(String, String)> = Vec::new();
    for a in cyc_anomalies {
        let tail = a.description.rsplit_once(": ").unwrap().1.trim();
        let nodes: Vec<&str> = tail.split("->").map(str::trim).collect();
        cut_edges.push((
            nodes[nodes.len() - 2].to_string(),
            nodes[nodes.len() - 1].to_string(),
        ));
    }
    s4_ov
        .stpo
        .retain(|r| !cut_edges.contains(&(r.matnr.clone(), r.idnrk.clone())));
    let rep_after = federate_and_audit(
        &SapLandscapeSnapshot::new("OVERLAP-AFTER", as_of).with_s4(s4_ov),
        &InMemoryEventStore::new(),
    )
    .expect("re-audit after breaking back-edges");
    assert!(
        !rep_after.anomalies.iter().any(|a| a.code == "BOM-CYCLE"),
        "removing reported back-edges {cut_edges:?} must eliminate ALL overlapping cycles, remaining: {:?}",
        rep_after.anomalies
    );
}

#[test]
fn regression_rt4_p9_p0_02_and_p0_03_export_s4_csv_conserves_transfers_and_exports_journal_reversals() {
    use bomcad_erp_core::{
        AccountCode, Actor, FiscalPeriod, JournalEntry, JournalLine, Qty, Unit,
    };
    use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest};
    use bomcad_sap_bridge::{run_shadow_audit, CanonicalPart, FederatedEntity, UnifiedEntityGraph};
    use std::collections::BTreeSet;

    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("sap-export-test");
    let us01 = CompanyCode::new("US01");
    let us_p = PlantId::new("US-01");
    let policy = LedgerPolicy::default();

    // 1. RT4-P9-P0-02: Receive 50 EA @ $100 into RAW1, then execute 311 SLOC transfer RAW1 -> FG01.
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            us01.clone(),
            us_p.clone(),
            "RAW1",
            "VALVE-01",
            Qty::new(dec("50"), Unit::Ea),
            dec("100.00"),
            d(2026, 6, 1),
            "PO-XFER-1",
        ),
    )
    .expect("post GR 101");
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::storage_transfer(
            us01.clone(),
            us_p.clone(),
            "RAW1",
            "FG01",
            "VALVE-01",
            Qty::new(dec("50"), Unit::Ea),
            d(2026, 6, 2),
            "XFER-311-1",
        ),
    )
    .expect("post 311 transfer");

    // 2. RT4-P9-P0-03: Also post a stock receipt + reversal (creating both stock.reversed and journal.reversed)
    //    plus a standalone journal entry + FinanceEngine::reverse_journal.
    let gr_to_rev = LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            us01.clone(),
            us_p.clone(),
            "RAW1",
            "REV-PART",
            Qty::new(dec("10"), Unit::Ea),
            dec("200.00"),
            d(2026, 6, 3),
            "PO-REV-1",
        ),
    )
    .expect("post reversible GR");
    LedgerService::reverse_movement(
        &store,
        &actor,
        gr_to_rev.stock_event_id,
        "damaged delivery",
        d(2026, 6, 4),
    )
    .expect("reverse GR");

    let fin = FinanceEngine::new("test");
    let je = JournalEntry {
        id: "JE-MANUAL-1".into(),
        company: us01.clone(),
        posting_date: d(2026, 6, 5),
        document_date: d(2026, 6, 5),
        period: FiscalPeriod::from_date(d(2026, 6, 5)),
        reference: "REF-MAN-1".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "test".into(),
        lines: vec![
            JournalLine {
                account: AccountCode::new("1300"),
                debit: dec("10000.00"),
                credit: Decimal::ZERO,
                currency: Currency::USD,
                functional_debit: dec("10000.00"),
                functional_credit: Decimal::ZERO,
                functional_currency: Currency::USD,
                cost_center: None,
                wbs: None,
                partner_company: None,
                part_id: None,
                lot_id: None,
                dimensions: None,
                memo: "accrual".into(),
            },
            JournalLine {
                account: AccountCode::new("2110"),
                debit: Decimal::ZERO,
                credit: dec("10000.00"),
                currency: Currency::USD,
                functional_debit: Decimal::ZERO,
                functional_credit: dec("10000.00"),
                functional_currency: Currency::USD,
                cost_center: None,
                wbs: None,
                partner_company: None,
                part_id: None,
                lot_id: None,
                dimensions: None,
                memo: "accrual".into(),
            },
        ],
    };
    fin.post_journal(&store, &actor, je).expect("post manual JE");
    fin.reverse_journal(&store, &actor, "JE-MANUAL-1", d(2026, 6, 6))
        .expect("reverse manual JE");

    // Build minimal graph referencing US01/US-01 and parts, then export to S/4 CSV.
    let mut entities = BTreeMap::new();
    entities.insert(
        us01.clone(),
        FederatedEntity {
            company_code: us01.clone(),
            origin: ErpOrigin::SapS4Hana,
            functional_currency: Currency::USD,
            plants: BTreeSet::from([us_p.clone()]),
        },
    );
    let mut parts = BTreeMap::new();
    for p in ["VALVE-01", "REV-PART"] {
        parts.insert(
            PartId::new(p),
            CanonicalPart {
                part_id: PartId::new(p),
                description: p.into(),
                material_type: "ROH".into(),
                base_unit: Unit::Ea,
                inventory_class: bomcad_ledger::InventoryClass::Raw,
                gross_weight: dec("1"),
                weight_unit: "KG".into(),
                regional_aliases: BTreeMap::new(),
            },
        );
    }
    let graph = UnifiedEntityGraph {
        snapshot_id: "EXP-TEST".into(),
        as_of_date: d(2026, 6, 10),
        entities,
        parts,
        sku_crosswalk: BTreeMap::new(),
        plant_mrp: vec![],
        boms: BTreeMap::new(),
        routings: BTreeMap::new(),
        stock_balances: vec![],
        purchase_orders: vec![],
        sales_orders: vec![],
        production_orders: vec![],
        intercompany_links: vec![],
        variant_tables: vec![],
        variant_deps: vec![],
        avc_migration: bomcad_sap_bridge::AvcMigrationReport::default(),
        federation_stats: bomcad_sap_bridge::FederationStats::default(),
    };

    let bundle = export_to_sap_s4_csv(&graph, &store).expect("export S/4 CSV");
    let mut companies = BTreeMap::new();
    companies.insert(us01.clone(), Currency::USD);
    let mut plants = BTreeMap::new();
    plants.insert(us_p.clone(), us01.clone());
    let reimported = bundle
        .to_extract(ErpOrigin::SapS4Hana, companies, plants)
        .expect("re-parse exported S/4 CSV");

    // Verify paired 311 transfer rows share MBLNR: SHKZG="H" at RAW1 (-50) and SHKZG="S" at FG01 (+50).
    let xfer_rows: Vec<&Mb51Row> = reimported
        .mb51
        .iter()
        .filter(|r| r.bwart == "311" && r.matnr == "VALVE-01")
        .collect();
    assert_eq!(xfer_rows.len(), 2, "311 transfer must emit paired H/S MB51 rows: {xfer_rows:?}");
    assert_eq!(xfer_rows[0].mblnr, xfer_rows[1].mblnr);
    assert!(xfer_rows.iter().any(|r| r.lgort == "RAW1" && r.shkzg == "H" && r.menge == dec("50")));
    assert!(xfer_rows.iter().any(|r| r.lgort == "FG01" && r.shkzg == "S" && r.menge == dec("50")));

    // Verify ACDOCA includes journal.reversed so net 1300 is $5,000 (only VALVE-01) and 2110 is -$5,000.
    let net_1300: Decimal = reimported
        .acdoca
        .iter()
        .filter(|r| r.racct == "1300")
        .map(|r| r.hsl)
        .sum();
    let net_2110: Decimal = reimported
        .acdoca
        .iter()
        .filter(|r| r.racct == "2110")
        .map(|r| r.hsl)
        .sum();
    assert_eq!(net_1300, dec("5000.00"), "reversed JEs must be in ACDOCA so 1300 nets to $5,000");
    assert_eq!(net_2110, dec("-5000.00"), "reversed JEs must be in ACDOCA so 2110 nets to -$5,000");

    // Re-auditing the exported extract must produce ZERO movement or subledger/GL breaks!
    let reaudit = run_shadow_audit(&SapLandscapeSnapshot::new("REAUDIT", d(2026, 6, 10)).with_s4(reimported));
    assert!(
        !reaudit
            .anomalies
            .iter()
            .any(|a| a.code == "INV-MOVEMENT-BALANCE-BREAK" || a.code == "INV-SUBLEDGER-GL-BREAK"),
        "exported CSV must round-trip cleanly with 0 movement/GL breaks, got: {:?}",
        reaudit.anomalies
    );
}

#[test]
fn regression_rt4_p9_p0_04_acdoca_fx_clearing_posts_and_errors_quarantine_or_propagate_storage() {
    use bomcad_erp_core::{Checkpoint, ErpError, ErpResult, EventEnvelope, EventId};
    use bomcad_sap_bridge::SapBridgeError;

    let as_of = d(2026, 6, 15);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    // Standard SAP F-53/FAGL_FCV FX clearing doc 1900010:
    // Line 1: EUR +100 / USD +110; Line 2: EUR -100 / USD -108; Line 3: USD 0 / USD -2 (FX Gain 7200).
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1900010".into(),
            docln: "000001".into(),
            racct: "2100".into(),
            tsl: dec("100"),
            rtcur: "EUR".into(),
            hsl: dec("110"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "AP clear".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1900010".into(),
            docln: "000002".into(),
            racct: "1000".into(),
            tsl: dec("-100"),
            rtcur: "EUR".into(),
            hsl: dec("-108"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Bank payment".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1900010".into(),
            docln: "000003".into(),
            racct: "7200".into(),
            tsl: Decimal::ZERO,
            rtcur: "USD".into(),
            hsl: dec("-2"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Realized FX Gain".into(),
        },
    ];

    let snap = SapLandscapeSnapshot::new("FX-CLEAR", as_of).with_s4(s4);
    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(&snap, &store).expect("FX clearing journal must federate");
    assert_eq!(rep.graph.federation_stats.journal_entries_posted, 1);
    assert_eq!(rep.graph.federation_stats.journal_entries_quarantined, 0);
    assert!(rep.anomalies.is_empty(), "expected 0 anomalies: {:?}", rep.anomalies);

    // Re-running into the same store hits duplicate journal entry ID: MUST quarantine with reason, NOT silently drop!
    let rep_dup = federate_and_audit(&snap, &store).expect("duplicate journal must quarantine");
    assert_eq!(rep_dup.graph.federation_stats.journal_entries_posted, 0);
    assert_eq!(rep_dup.graph.federation_stats.journal_entries_quarantined, 1);
    let q_evs = store
        .query(&EventFilter {
            aggregate_type: Some("journal".into()),
            event_type: Some("journal.quarantined".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(q_evs.len(), 1);
    assert!(
        q_evs[0].payload["quarantine_reason"]
            .as_str()
            .is_some_and(|r| r.contains("duplicate")),
        "quarantined payload must record rejection reason: {:?}",
        q_evs[0].payload
    );

    // Storage errors from EventStore MUST propagate via Err(SapBridgeError::Erp(ErpError::Storage(_))).
    struct FailOnJournalStore(InMemoryEventStore);
    impl EventStore for FailOnJournalStore {
        fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
            if events.iter().any(|e| e.aggregate_type == "journal") {
                return Err(ErpError::Storage("simulated disk I/O failure".into()));
            }
            self.0.append(events)
        }
        fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
            self.0.get(id)
        }
        fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
            self.0.query(filter)
        }
        fn latest_seq(&self) -> ErpResult<u64> {
            self.0.latest_seq()
        }
        fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
            self.0.save_checkpoint(cp)
        }
        fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
            self.0.latest_checkpoint(company)
        }
    }
    let fail_store = FailOnJournalStore(InMemoryEventStore::new());
    let err = federate_and_audit(&snap, &fail_store).unwrap_err();
    assert!(
        matches!(err, SapBridgeError::Erp(ErpError::Storage(_))),
        "storage error must propagate instead of being swallowed, got: {err:?}"
    );
}

#[test]
fn regression_rt4_p9_p1_07_multicurrency_mb51_global_cost_and_missing_fx_handling() {
    use bomcad_sap_bridge::{run_shadow_audit, SapBridgeError};

    let as_of = d(2026, 6, 15);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("JP01", Currency::JPY)
        .with_plant("US-01", "US01")
        .with_plant("JP-01", "JP01");
    s4.mara.push(MaraRow {
        matnr: "VALVE-01".into(),
        mtart: "ROH".into(),
        meins: "EA".into(),
        maktx: "Industrial Valve".into(),
        brgew: dec("2"),
        gewei: "KG".into(),
    });
    // JP-01 receives 10 EA at 150,000 JPY (15,000 JPY/EA).
    s4.mb51.push(Mb51Row {
        mblnr: "5000001".into(),
        bwart: "561".into(),
        matnr: "VALVE-01".into(),
        werks: "JP-01".into(),
        lgort: "RAW1".into(),
        menge: dec("10"),
        dmbtr: dec("150000"),
        waers: "JPY".into(),
        budat: as_of,
        meins: "EA".into(),
        shkzg: "S".into(),
        ebeln: String::new(),
        aufnr: String::new(),
    });
    s4.mard.push(MardRow {
        matnr: "VALVE-01".into(),
        werks: "JP-01".into(),
        lgort: "RAW1".into(),
        labst: dec("10"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    // US-01 holds 5 EA in MARD (no MBEW, no US-01 MB51); at 1 USD = 150 JPY -> $100/EA -> $500 USD.
    s4.mard.push(MardRow {
        matnr: "VALVE-01".into(),
        werks: "US-01".into(),
        lgort: "RAW1".into(),
        labst: dec("5"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-US-1".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("500.00"),
            rtcur: "USD".into(),
            hsl: dec("500.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "US inv".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-US-1".into(),
            docln: "000002".into(),
            racct: "3900".into(),
            tsl: dec("-500.00"),
            rtcur: "USD".into(),
            hsl: dec("-500.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "US offset".into(),
        },
    ];

    // 1. With USD/JPY = 150 in FxTable: US-01 values at $100/EA ($500 USD), ZERO GL break!
    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::JPY, dec("150"), as_of, "BOJ")
        .unwrap();
    let snap_ok = SapLandscapeSnapshot::new("FX-OK", as_of)
        .with_s4(s4.clone())
        .with_fx_table(fx);
    let store_ok = InMemoryEventStore::new();
    let rep_ok = federate_and_audit(&snap_ok, &store_ok).expect("federate with JPY/USD FX");
    assert!(
        !rep_ok.anomalies.iter().any(|a| a.code == "INV-SUBLEDGER-GL-BREAK"),
        "US-01 must value VALVE-01 at $100/EA ($500) not $15,000/EA: {:?}",
        rep_ok.anomalies
    );
    let us_ledger = StockLedger::project(&store_ok, &CompanyCode::new("US01")).unwrap();
    let us_val: Decimal = us_ledger.positions().map(|p| p.total_value()).sum();
    assert_eq!(us_val, dec("500.00"), "US-01 StockLedger value must be $500.00 USD");

    // 2. Without JPY/USD in FxTable: audit emits FX-MISSING-RATE and federate fails (never 1:1)!
    let snap_no_fx = SapLandscapeSnapshot::new("FX-MISS", as_of).with_s4(s4);
    let audit_no_fx = run_shadow_audit(&snap_no_fx);
    assert!(
        audit_no_fx.anomalies.iter().any(|a| a.code == "FX-MISSING-RATE"),
        "missing FX rate must emit FX-MISSING-RATE: {:?}",
        audit_no_fx.anomalies
    );
    let fed_err = federate_and_audit(&snap_no_fx, &InMemoryEventStore::new()).unwrap_err();
    assert!(matches!(fed_err, SapBridgeError::Validation(_)));
}

#[test]
fn regression_rt4_p9_p1_08_stko_bmeng_and_oitt_quantity_normalized_everywhere() {
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 6, 15);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.mara = vec![
        MaraRow {
            matnr: "PANEL-ASM".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Panel Assembly".into(),
            brgew: dec("10"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "BOLT-M6".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "M6 Bolt".into(),
            brgew: dec("0.02"),
            gewei: "KG".into(),
        },
    ];
    // High-volume BOM: BMENG = 100 panels, MENGE = 400 bolts => 4 bolts per panel.
    s4.stko = vec![StkoRow {
        stlnr: "BOM-100".into(),
        matnr: "PANEL-ASM".into(),
        werks: "US-01".into(),
        stlan: "1".into(),
        stlal: "01".into(),
        bmeng: dec("100"),
        bmein: "EA".into(),
        datuv: None,
        datub: None,
    }];
    s4.stpo = vec![StpoRow {
        stlnr: "BOM-100".into(),
        matnr: "PANEL-ASM".into(),
        idnrk: "BOLT-M6".into(),
        menge: dec("400"),
        meins: "EA".into(),
        dumps: String::new(),
        datuv: None,
        datub: None,
        posnr: "0010".into(),
        werks: "US-01".into(),
    }];

    // B1 uses OITT.Quantity = 10, ITT1.Quantity = 40 => also 4 bolts per panel.
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "PANEL-ASM".into(),
            item_name: "Panel".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("1000"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "PANEL-ASM".into(),
        },
        OitmRow {
            item_code: "BOLT-M6".into(),
            item_name: "Bolt".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("5"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "BOLT-M6".into(),
        },
    ];
    b1.oitt = vec![OittRow {
        code: "PANEL-ASM".into(),
        tree_type: "P".into(),
        quantity: dec("10"),
        to_wh: "W1".into(),
    }];
    b1.itt1 = vec![Itt1Row {
        father: "PANEL-ASM".into(),
        code: "BOLT-M6".into(),
        quantity: dec("40"),
        warehouse: "W1".into(),
        issue_mthd: "B".into(),
    }];

    // 3D CAD scene has 4 bolt solids.
    let scene = make_scene(
        "cad-panel-4bolts",
        &["BOLT-M6", "BOLT-M6", "BOLT-M6", "BOLT-M6"],
    );
    let snap = SapLandscapeSnapshot::new("BMENG-NORM", as_of)
        .with_s4(s4.clone())
        .with_b1(b1.clone())
        .with_cad_scene(Some(PartId::new("PANEL-ASM")), Some(PlantId::new("US-01")), scene);
    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(&snap, &store).expect("federate BMENG BOM");
    assert!(
        rep.anomalies.is_empty(),
        "normalized STKO.BMENG=100 & OITT.Quantity=10 must have 0 drift/CAD anomalies: {:?}",
        rep.anomalies
    );
    // Exported S/4 CSV must have bmeng=1 and menge=4 (not 400!).
    let exported = export_to_sap_s4_csv(&rep.graph, &store).expect("export CSV");
    let parsed_ext = exported
        .to_extract(ErpOrigin::SapS4Hana, BTreeMap::new(), BTreeMap::new())
        .unwrap();
    let us_stpo = parsed_ext
        .stpo
        .iter()
        .find(|r| r.werks == "US-01" && r.idnrk == "BOLT-M6")
        .unwrap();
    assert_eq!(us_stpo.menge, dec("4"), "exported STPO.MENGE must be normalized to 4");

    // Non-positive STKO.BMENG=0 and OITT.Quantity=-5 must emit BOM-INVALID-QTY!
    let mut bad_s4 = s4;
    bad_s4.stko[0].bmeng = Decimal::ZERO;
    let mut bad_b1 = b1;
    bad_b1.oitt[0].quantity = dec("-5");
    let bad_rep = run_shadow_audit(
        &SapLandscapeSnapshot::new("BAD-BMENG", as_of)
            .with_s4(bad_s4)
            .with_b1(bad_b1),
    );
    assert!(bad_rep.anomalies.iter().any(|a| a.code == "BOM-INVALID-QTY" && a.record_id.starts_with("STKO:")));
    assert!(bad_rep.anomalies.iter().any(|a| a.code == "BOM-INVALID-QTY" && a.record_id.starts_with("OITT:")));
}

#[test]
fn regression_rt4_p9_p1_09_b1_zero_indexed_linenum_and_mard_mara_uom_export() {
    let as_of = d(2026, 6, 15);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("DE01", Currency::EUR)
        .with_plant("DE-01", "DE01");
    s4.mara = vec![
        MaraRow {
            matnr: "COPPER-PIPE".into(),
            mtart: "ROH".into(),
            meins: "M".into(),
            maktx: "Copper Pipe".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "BOLT-1".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Bolt 1".into(),
            brgew: dec("0.1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "NUT-1".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Nut 1".into(),
            brgew: dec("0.1"),
            gewei: "KG".into(),
        },
    ];
    s4.mard = vec![MardRow {
        matnr: "COPPER-PIPE".into(),
        werks: "DE-01".into(),
        lgort: "RAW".into(),
        labst: dec("50"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    }];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "MX-PIPE-MM".into(),
            item_name: "Tubo Cobre (mm)".into(),
            invntry_uom: "MM".into(),
            buy_unit_msr: "MM".into(),
            avg_price: dec("0.50"),
            on_hand: dec("20000"),
            u_corp_matnr: "COPPER-PIPE".into(),
        },
        OitmRow {
            item_code: "BOLT-1".into(),
            item_name: "Bolt 1".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("10"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "BOLT-1".into(),
        },
        OitmRow {
            item_code: "NUT-1".into(),
            item_name: "Nut 1".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("5"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "NUT-1".into(),
        },
    ];
    b1.oitw = vec![OitwRow {
        item_code: "MX-PIPE-MM".into(),
        whs_code: "WHS-1".into(),
        on_hand: dec("20000"),
        is_commited: Decimal::ZERO,
        on_order: Decimal::ZERO,
        avg_price: dec("0.50"),
    }];
    // Standard 0-based SAP B1 POR1 (LineNum = 0, 1, 2) and RDR1 (LineNum = 0, 1, 2).
    b1.opor = vec![OporRow {
        doc_entry: 100,
        doc_num: "B1-PO-0BASE".into(),
        card_code: "V-EXT".into(),
        doc_date: as_of,
        doc_due_date: Some(as_of),
        doc_cur: "MXN".into(),
        num_at_card: String::new(),
    }];
    b1.por1 = vec![
        Por1Row {
            doc_entry: 100,
            line_num: 0,
            item_code: "BOLT-1".into(),
            quantity: dec("10"),
            price: dec("10"),
            open_qty: dec("10"),
            whs_code: "WHS-1".into(),
        },
        Por1Row {
            doc_entry: 100,
            line_num: 1,
            item_code: "NUT-1".into(),
            quantity: dec("20"),
            price: dec("5"),
            open_qty: dec("20"),
            whs_code: "WHS-1".into(),
        },
        Por1Row {
            doc_entry: 100,
            line_num: 2,
            item_code: "MX-PIPE-MM".into(),
            quantity: dec("1000"),
            price: dec("0.50"),
            open_qty: dec("1000"),
            whs_code: "WHS-1".into(),
        },
    ];
    b1.ordr = vec![OrdrRow {
        doc_entry: 200,
        doc_num: "B1-SO-0BASE".into(),
        card_code: "C-EXT".into(),
        doc_date: as_of,
        doc_due_date: as_of,
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![
        Rdr1Row {
            doc_entry: 200,
            line_num: 0,
            item_code: "BOLT-1".into(),
            quantity: dec("5"),
            price: dec("20"),
            whs_code: "WHS-1".into(),
            ship_date: Some(as_of),
            open_qty: Some(dec("5")),
        },
        Rdr1Row {
            doc_entry: 200,
            line_num: 1,
            item_code: "NUT-1".into(),
            quantity: dec("5"),
            price: dec("10"),
            whs_code: "WHS-1".into(),
            ship_date: Some(as_of),
            open_qty: Some(dec("5")),
        },
    ];

    let snap = SapLandscapeSnapshot::new("B1-0BASE-UOM", as_of)
        .with_s4(s4)
        .with_b1(b1);
    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(&snap, &store).expect("federate B1 0-based PO/SO");

    // 0-based POR1 must federate as clean canonical PurchaseOrder (NOT po.federated_dirty)!
    let dirty_pos = store
        .query(&EventFilter {
            aggregate_type: Some("po".into()),
            event_type: Some("po.federated_dirty".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(dirty_pos.is_empty(), "0-based B1 PO must not degrade to po.federated_dirty");
    let po_lines: Vec<u32> = rep.graph.purchase_orders[0]
        .lines
        .iter()
        .map(|l| l.line_no)
        .collect();
    assert_eq!(po_lines, vec![1, 2, 3]);
    let so_lines: Vec<u32> = rep.graph.sales_orders[0]
        .lines
        .iter()
        .map(|l| l.line_no)
        .collect();
    assert_eq!(so_lines, vec![1, 2]);

    // Exported MARD for MX-01 COPPER-PIPE must be 20 M (NOT 20,000 M!).
    let exported = export_to_sap_s4_csv(&rep.graph, &store).expect("export CSV");
    let parsed = exported
        .to_extract(ErpOrigin::SapS4Hana, BTreeMap::new(), BTreeMap::new())
        .unwrap();
    let mx_mard = parsed
        .mard
        .iter()
        .find(|m| m.werks == "MX-01" && m.matnr == "COPPER-PIPE")
        .expect("MX-01 MARD row");
    assert_eq!(mx_mard.labst, dec("20"), "20,000 MM must export to MARD as 20 M (MARA.MEINS)");
    let mx_mb51 = parsed
        .mb51
        .iter()
        .find(|m| m.werks == "MX-01" && m.matnr == "COPPER-PIPE")
        .expect("MX-01 MB51 row");
    assert_eq!(mx_mb51.menge, dec("20"));
    assert_eq!(mx_mb51.meins, "M");
}

#[test]
fn regression_rt4_p9_p1_10_atp_rescue_enforces_plant_level_safety_stock_across_multiple_slocs() {
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 6, 15);
    let make_snap = |bin_a_qty: Decimal, fg01_qty: Decimal| {
        let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
            .with_company("US01", Currency::USD)
            .with_plant("US-01", "US01");
        s4.mara.push(MaraRow {
            matnr: "PUMP-1".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Pump".into(),
            brgew: dec("5"),
            gewei: "KG".into(),
        });
        s4.marc.push(MarcRow {
            matnr: "PUMP-1".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 5,
            eisbe: dec("50"),
            beskz: "E".into(),
            sobsl: String::new(),
        });
        s4.mard = vec![
            MardRow {
                matnr: "PUMP-1".into(),
                werks: "US-01".into(),
                lgort: "BIN-A".into(),
                labst: bin_a_qty,
                insme: Decimal::ZERO,
                speme: Decimal::ZERO,
            },
            MardRow {
                matnr: "PUMP-1".into(),
                werks: "US-01".into(),
                lgort: "FG01".into(),
                labst: fg01_qty,
                insme: Decimal::ZERO,
                speme: Decimal::ZERO,
            },
        ];

        let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
        b1.oitm.push(OitmRow {
            item_code: "PUMP-1".into(),
            item_name: "Pump".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("100"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "PUMP-1".into(),
        });
        b1.ordr.push(OrdrRow {
            doc_entry: 1,
            doc_num: "MX-SO-1".into(),
            card_code: "C1".into(),
            doc_date: as_of,
            doc_due_date: as_of,
            doc_cur: "MXN".into(),
            doc_status: "O".into(),
        });
        b1.rdr1.push(Rdr1Row {
            doc_entry: 1,
            line_num: 0,
            item_code: "PUMP-1".into(),
            quantity: dec("40"),
            price: dec("200"),
            whs_code: "W1".into(),
            ship_date: Some(as_of),
            open_qty: Some(dec("40")),
        });
        SapLandscapeSnapshot::new("MULTI-SLOC-EISBE", as_of)
            .with_s4(s4)
            .with_b1(b1)
    };

    // Case 1: BIN-A=10 + FG01=40 = 50 == EISBE (50) => 0 transferable excess!
    let rep_zero = run_shadow_audit(&make_snap(dec("10"), dec("40")));
    assert!(
        rep_zero.rescue_plans.is_empty(),
        "total plant stock 50 == EISBE 50 must withdraw 0 units across SLOCs: {:?}",
        rep_zero.rescue_plans
    );

    // Case 2: BIN-A=30 + FG01=40 = 70 vs EISBE 50 => exactly 20 transferable excess!
    let rep_20 = run_shadow_audit(&make_snap(dec("30"), dec("40")));
    assert_eq!(rep_20.rescue_plans.len(), 1);
    assert_eq!(rep_20.rescue_plans[0].rescued_qty, dec("20"));
    assert_eq!(rep_20.rescue_plans[0].remaining_gap_qty, dec("20"));
}

#[test]
fn regression_rt4_p9_p1_11_detector5_signed_mb51_102_reversals_and_exact_gl_validation() {
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 6, 15);
    // 1. Signed net MB51 valuation across price changes + 101 GR ($10,000) & 102 GR reversal ($1,000)
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.mara.push(MaraRow {
        matnr: "PART-AVG".into(),
        mtart: "ROH".into(),
        meins: "EA".into(),
        maktx: "Moving Avg Part".into(),
        brgew: dec("1"),
        gewei: "KG".into(),
    });
    // 101 receive 10 @ $100, 601 issue 10 @ $100, 101 receive 10 @ $150 => closing MARD=10 @ $150 = $1,500
    // Plus PO GR 101 $10,000 + 102 reversal $1,000 on PART-GRIR (closing MARD=9 @ $1,000 = $9,000)
    s4.mb51 = vec![
        Mb51Row {
            mblnr: "M1".into(),
            bwart: "561".into(),
            matnr: "PART-AVG".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            menge: dec("10"),
            dmbtr: dec("1000.00"),
            waers: "USD".into(),
            budat: d(2026, 6, 1),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "M2".into(),
            bwart: "601".into(),
            matnr: "PART-AVG".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            menge: dec("10"),
            dmbtr: dec("1000.00"),
            waers: "USD".into(),
            budat: d(2026, 6, 2),
            meins: "EA".into(),
            shkzg: "H".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "M3".into(),
            bwart: "561".into(),
            matnr: "PART-AVG".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            menge: dec("10"),
            dmbtr: dec("1500.00"),
            waers: "USD".into(),
            budat: d(2026, 6, 3),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "M4".into(),
            bwart: "101".into(),
            matnr: "PART-GRIR".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            menge: dec("10"),
            dmbtr: dec("10000.00"),
            waers: "USD".into(),
            budat: d(2026, 6, 4),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: "PO-101".into(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "M5".into(),
            bwart: "102".into(),
            matnr: "PART-GRIR".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            menge: dec("1"),
            dmbtr: dec("1000.00"),
            waers: "USD".into(),
            budat: d(2026, 6, 5),
            meins: "EA".into(),
            shkzg: "H".into(),
            ebeln: "PO-101".into(),
            aufnr: String::new(),
        },
    ];
    s4.mard = vec![
        MardRow {
            matnr: "PART-AVG".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            labst: dec("10"),
            insme: Decimal::ZERO,
            speme: Decimal::ZERO,
        },
        MardRow {
            matnr: "PART-GRIR".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            labst: dec("9"),
            insme: Decimal::ZERO,
            speme: Decimal::ZERO,
        },
    ];
    // GL 1300 = $1,500 + $10,000 - $1,000 = $10,500; GL 2110 CR $10,000, DR $1,000.
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-AVG".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("1500.00"),
            rtcur: "USD".into(),
            hsl: dec("1500.00"),
            rhcur: "USD".into(),
            budat: d(2026, 6, 3),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "closing avg".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-AVG".into(),
            docln: "000002".into(),
            racct: "3900".into(),
            tsl: dec("-1500.00"),
            rtcur: "USD".into(),
            hsl: dec("-1500.00"),
            rhcur: "USD".into(),
            budat: d(2026, 6, 3),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "offset".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-101".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("10000.00"),
            rtcur: "USD".into(),
            hsl: dec("10000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 6, 4),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR 101".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-101".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-10000.00"),
            rtcur: "USD".into(),
            hsl: dec("-10000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 6, 4),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GRIR 101".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-102".into(),
            docln: "000001".into(),
            racct: "2110".into(),
            tsl: dec("1000.00"),
            rtcur: "USD".into(),
            hsl: dec("1000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 6, 5),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GRIR 102 rev".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-102".into(),
            docln: "000002".into(),
            racct: "1300".into(),
            tsl: dec("-1000.00"),
            rtcur: "USD".into(),
            hsl: dec("-1000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 6, 5),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR 102 rev".into(),
        },
    ];
    let store = InMemoryEventStore::new();
    let clean_rep = federate_and_audit(
        &SapLandscapeSnapshot::new("DET5-CLEAN", as_of).with_s4(s4),
        &store,
    )
    .expect("clean signed MB51 + 102 rev");
    assert!(
        clean_rep.anomalies.is_empty(),
        "clean signed MB51 & 102 reversal must produce 0 anomalies: {:?}",
        clean_rep.anomalies
    );
    let ledger = StockLedger::project(&store, &CompanyCode::new("US01")).unwrap();
    let avg_pos = ledger
        .positions()
        .find(|p| p.key.part_id == PartId::new("PART-AVG"))
        .unwrap();
    assert_eq!(avg_pos.total_value(), dec("1500.00"));

    // 2. Sub-tolerance unbalanced ACDOCA ($0.03), mixed RHCUR, and negative B1 storno ALL emit GL-UNBALANCED-DOC!
    let mut s4_bad = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_bad.acdoca = vec![
        // Out of balance by $0.03 (below 0.05 valuation_tolerance)
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "SUBTOL-03".into(),
            docln: "000001".into(),
            racct: "1000".into(),
            tsl: dec("100.03"),
            rtcur: "USD".into(),
            hsl: dec("100.03"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "SUBTOL-03".into(),
            docln: "000002".into(),
            racct: "4000".into(),
            tsl: dec("-100.00"),
            rtcur: "USD".into(),
            hsl: dec("-100.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "".into(),
        },
        // Mixed RHCUR (USD + EUR)
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "MIX-RHCUR".into(),
            docln: "000001".into(),
            racct: "1000".into(),
            tsl: dec("100.00"),
            rtcur: "USD".into(),
            hsl: dec("100.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "MIX-RHCUR".into(),
            docln: "000002".into(),
            racct: "4000".into(),
            tsl: dec("-100.00"),
            rtcur: "EUR".into(),
            hsl: dec("-100.00"),
            rhcur: "EUR".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "".into(),
        },
    ];
    let mut b1_bad = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1_bad.ojdt.push(OjdtRow {
        trans_id: 901,
        ref_date: as_of,
        memo: "negative storno".into(),
        base_ref: "ST-1".into(),
    });
    b1_bad.jdt1 = vec![
        Jdt1Row {
            trans_id: 901,
            line_id: 0,
            account: "1000".into(),
            debit: dec("-100.00"),
            credit: Decimal::ZERO,
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: "".into(),
        },
        Jdt1Row {
            trans_id: 901,
            line_id: 1,
            account: "4000".into(),
            debit: Decimal::ZERO,
            credit: dec("-100.00"),
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: "".into(),
        },
    ];
    let bad_rep = run_shadow_audit(
        &SapLandscapeSnapshot::new("DET5-BAD", as_of)
            .with_s4(s4_bad)
            .with_b1(b1_bad),
    );
    assert!(bad_rep.anomalies.iter().any(|a| a.code == "GL-UNBALANCED-DOC" && a.record_id == "ACDOCA:US01:2026:SUBTOL-03"));
    assert!(bad_rep.anomalies.iter().any(|a| a.code == "GL-UNBALANCED-DOC" && a.record_id == "ACDOCA:US01:2026:MIX-RHCUR"));
    assert!(bad_rep.anomalies.iter().any(|a| a.code == "GL-UNBALANCED-DOC" && a.record_id == "OJDT:MX01:901"));
}

#[test]
fn regression_rt4_p9_p1_12_strict_ic_matching_uom_conversion_and_scoped_bom_cad_phantoms() {
    let as_of = d(2026, 6, 15);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01")
        .with_customer_entity("IC-MX01", "MX01")
        .with_customer_entity("IC-BR01", "BR01");

    s4.mara = vec![
        MaraRow {
            matnr: "CABLE-1".into(),
            mtart: "ROH".into(),
            meins: "M".into(),
            maktx: "Cable".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "ASM-TOP".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Top Assy".into(),
            brgew: dec("10"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "SUB-UNIT".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Sub Unit".into(),
            brgew: dec("2"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "BOLT-A".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Bolt".into(),
            brgew: dec("0.1"),
            gewei: "KG".into(),
        },
    ];

    // DE-01 marks SUB-UNIT as Phantom (SOBSL=50), while US-01 treats SUB-UNIT as normal non-phantom!
    s4.marc = vec![
        MarcRow {
            matnr: "SUB-UNIT".into(),
            werks: "DE-01".into(),
            dismm: "PD".into(),
            plifz: 3,
            eisbe: Decimal::ZERO,
            beskz: "E".into(),
            sobsl: "50".into(),
        },
        MarcRow {
            matnr: "SUB-UNIT".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 3,
            eisbe: Decimal::ZERO,
            beskz: "E".into(),
            sobsl: String::new(),
        },
    ];

    // Multi-plant + multi-usage (STLAN=1 Production, STLAN=2 Engineering) + alt (STLAL=02): must NOT double-count!
    s4.stko = vec![
        StkoRow {
            stlnr: "B-US-P1".into(),
            matnr: "ASM-TOP".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: Decimal::ONE,
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
        StkoRow {
            stlnr: "B-US-E1".into(),
            matnr: "ASM-TOP".into(),
            werks: "US-01".into(),
            stlan: "2".into(),
            stlal: "01".into(),
            bmeng: Decimal::ONE,
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
        StkoRow {
            stlnr: "B-DE-P1".into(),
            matnr: "ASM-TOP".into(),
            werks: "DE-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: Decimal::ONE,
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
        StkoRow {
            stlnr: "B-DE-SUB".into(),
            matnr: "SUB-UNIT".into(),
            werks: "DE-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: Decimal::ONE,
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
    ];
    s4.stpo = vec![
        StpoRow {
            stlnr: "B-US-P1".into(),
            matnr: "ASM-TOP".into(),
            idnrk: "SUB-UNIT".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "B-US-E1".into(),
            matnr: "ASM-TOP".into(),
            idnrk: "SUB-UNIT".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "B-DE-P1".into(),
            matnr: "ASM-TOP".into(),
            idnrk: "SUB-UNIT".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "DE-01".into(),
        },
        StpoRow {
            stlnr: "B-DE-SUB".into(),
            matnr: "SUB-UNIT".into(),
            idnrk: "BOLT-A".into(),
            menge: dec("2"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "DE-01".into(),
        },
    ];

    // S/4 SOs:
    // 1) SO-MX-1001 targeting MX01 (BSTNK="1001", 10 M @ 50 EUR = 500 EUR)
    // 2) SO-BR-1001 targeting BR01 (BSTNK="1001", 5 M @ 50 EUR = 250 EUR)
    // 3) SO-EXT-2002 for external customer CUST-EXT (BSTNK="2002", NOT IC!)
    s4.vbak = vec![
        VbakRow {
            vbeln: "SO-MX-1001".into(),
            vkorg: "DE01".into(),
            kunnr: "IC-MX01".into(),
            waerk: "EUR".into(),
            bstnk: "1001".into(),
            audat: Some(as_of),
            vdatu: Some(as_of),
        },
        VbakRow {
            vbeln: "SO-BR-1001".into(),
            vkorg: "DE01".into(),
            kunnr: "IC-BR01".into(),
            waerk: "EUR".into(),
            bstnk: "1001".into(),
            audat: Some(as_of),
            vdatu: Some(as_of),
        },
        VbakRow {
            vbeln: "SO-EXT-2002".into(),
            vkorg: "US01".into(),
            kunnr: "CUST-EXTERNAL".into(),
            waerk: "USD".into(),
            bstnk: "2002".into(),
            audat: Some(as_of),
            vdatu: Some(as_of),
        },
    ];
    s4.vbap = vec![
        VbapRow {
            vbeln: "SO-MX-1001".into(),
            posnr: "000010".into(),
            matnr: "CABLE-1".into(),
            werks: "DE-01".into(),
            kwmeng: dec("10"),
            netwr: dec("500.00"),
            bstnk: "1001".into(),
            vrkme: "M".into(),
        },
        VbapRow {
            vbeln: "SO-BR-1001".into(),
            posnr: "000010".into(),
            matnr: "CABLE-1".into(),
            werks: "DE-01".into(),
            kwmeng: dec("5"),
            netwr: dec("250.00"),
            bstnk: "1001".into(),
            vrkme: "M".into(),
        },
        VbapRow {
            vbeln: "SO-EXT-2002".into(),
            posnr: "000010".into(),
            matnr: "CABLE-1".into(),
            werks: "US-01".into(),
            kwmeng: dec("99"),
            netwr: dec("9999.00"),
            bstnk: "2002".into(),
            vrkme: "M".into(),
        },
    ];

    // B1 MX01: IC PO "1001" in MM (10,000 MM @ 0.05 EUR == 10 M @ 50 EUR!),
    // plus third-party PO "2002" (must NOT match SO-EXT-2002!), plus matching BOM ASM-TOP -> 1 SUB-UNIT.
    let mut b1_mx = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1_mx.oitm = vec![
        OitmRow {
            item_code: "MX-CABLE-MM".into(),
            item_name: "Cable (mm)".into(),
            invntry_uom: "MM".into(),
            buy_unit_msr: "MM".into(),
            avg_price: dec("1"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "CABLE-1".into(),
        },
        OitmRow {
            item_code: "ASM-TOP".into(),
            item_name: "Top Assy".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("100"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "ASM-TOP".into(),
        },
        OitmRow {
            item_code: "SUB-UNIT".into(),
            item_name: "Sub Unit".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("50"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "SUB-UNIT".into(),
        },
    ];
    b1_mx.itt1 = vec![Itt1Row {
        father: "ASM-TOP".into(),
        code: "SUB-UNIT".into(),
        quantity: dec("1"),
        warehouse: "W1".into(),
        issue_mthd: "B".into(),
    }];
    b1_mx.ocrd = vec![
        OcrdRow {
            card_code: "V-DE-IC".into(),
            card_name: "DE Sister".into(),
            card_type: "S".into(),
            lic_trad_num: String::new(),
            currency: "EUR".into(),
            u_intercompany_code: "DE01".into(),
        },
        OcrdRow {
            card_code: "V-EXT-LOCAL".into(),
            card_name: "External Vendor".into(),
            card_type: "S".into(),
            lic_trad_num: String::new(),
            currency: "MXN".into(),
            u_intercompany_code: String::new(),
        },
    ];
    b1_mx.opor = vec![
        OporRow {
            doc_entry: 1,
            doc_num: "1001".into(),
            card_code: "V-DE-IC".into(),
            doc_date: as_of,
            doc_due_date: Some(as_of),
            doc_cur: "EUR".into(),
            num_at_card: String::new(),
        },
        OporRow {
            doc_entry: 2,
            doc_num: "2002".into(),
            card_code: "V-EXT-LOCAL".into(),
            doc_date: as_of,
            doc_due_date: Some(as_of),
            doc_cur: "MXN".into(),
            num_at_card: String::new(),
        },
    ];
    b1_mx.por1 = vec![
        Por1Row {
            doc_entry: 1,
            line_num: 0,
            item_code: "MX-CABLE-MM".into(),
            quantity: dec("10000"),
            price: dec("0.05"),
            open_qty: dec("10000"),
            whs_code: "W1".into(),
        },
        Por1Row {
            doc_entry: 2,
            line_num: 0,
            item_code: "SUB-UNIT".into(),
            quantity: dec("1"),
            price: dec("50"),
            open_qty: dec("1"),
            whs_code: "W1".into(),
        },
    ];

    // B1 BR01: IC PO "1001" (same colliding DocNum!) for 5 M @ 50 EUR.
    let brl = Currency::new("BRL").unwrap();
    let mut b1_br = B1Extract::new("BR01", "BR-01", brl);
    b1_br.oitm.push(OitmRow {
        item_code: "BR-CABLE-M".into(),
        item_name: "Cabo (m)".into(),
        invntry_uom: "M".into(),
        buy_unit_msr: "M".into(),
        avg_price: dec("250"),
        on_hand: Decimal::ZERO,
        u_corp_matnr: "CABLE-1".into(),
    });
    b1_br.ocrd.push(OcrdRow {
        card_code: "V-DE-IC".into(),
        card_name: "DE Sister".into(),
        card_type: "S".into(),
        lic_trad_num: String::new(),
        currency: "EUR".into(),
        u_intercompany_code: "DE01".into(),
    });
    b1_br.opor.push(OporRow {
        doc_entry: 1,
        doc_num: "1001".into(),
        card_code: "V-DE-IC".into(),
        doc_date: as_of,
        doc_due_date: Some(as_of),
        doc_cur: "EUR".into(),
        num_at_card: String::new(),
    });
    b1_br.por1.push(Por1Row {
        doc_entry: 1,
        line_num: 0,
        item_code: "BR-CABLE-M".into(),
        quantity: dec("5"),
        price: dec("50.00"),
        open_qty: dec("5"),
        whs_code: "W-BR".into(),
    });

    // US-01 CAD scene contains 1 solid "SUB-UNIT":
    // Because DE-01's SOBSL=50 must NOT bleed into US-01, and US-01 STLAN=1+2 must NOT double-count,
    // CAD audit MUST see exactly 1 SUB-UNIT (not 2 SUB-UNIT, and not exploded into 2 BOLT-A)!
    let us_scene = make_scene("us01-cad-sub", &["SUB-UNIT"]);
    let mut fx = make_fx_table();
    fx.add_rate(Currency::EUR, brl, dec("6.00"), as_of, "BCB")
        .unwrap();
    let snap = SapLandscapeSnapshot::new("RT4-P9-P1-12", as_of)
        .with_s4(s4)
        .with_b1(b1_mx)
        .with_b1(b1_br)
        .with_fx_table(fx)
        .with_cad_scene(
            Some(PartId::new("ASM-TOP")),
            Some(PlantId::new("US-01")),
            us_scene,
        );
    let rep = federate_and_audit(&snap, &InMemoryEventStore::new()).expect("federate RT4-P9-P1-12");
    assert!(
        rep.anomalies.is_empty(),
        "colliding B1 DocNums, third-party PO/SO, cross-unit IC, multi-usage BOM, and DE-01 phantom must produce 0 anomalies: {:?}",
        rep.anomalies
    );
    // Verify intercompany_links has exactly 2 matched links (MX01->SO-MX-1001 and BR01->SO-BR-1001), NOT third-party 2002!
    assert_eq!(rep.graph.intercompany_links.len(), 2);
    assert!(rep.graph.intercompany_links.iter().any(|l| {
        l.buyer_company == CompanyCode::new("MX01")
            && l.seller_so_num.as_deref() == Some("SO-MX-1001")
            && l.matched
    }));
    assert!(rep.graph.intercompany_links.iter().any(|l| {
        l.buyer_company == CompanyCode::new("BR01")
            && l.seller_so_num.as_deref() == Some("SO-BR-1001")
            && l.matched
    }));
}


// ============================================================================
// RT4-P10 P0 & P1 Regression Tests (14 Findings)
// ============================================================================

#[test]
fn regression_rt4_p10_p0_04_acdoca_fiscal_year_keying_and_mixed_budat() {
    use bomcad_erp_core::JournalEntry;
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 2, 1);

    // 1. Multi-year BELNR reuse (FY2025 + FY2026) -> 2 distinct JournalEntries with exact posting dates.
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "5000000001".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("1000.00"),
            rtcur: "USD".into(),
            hsl: dec("1000.00"),
            rhcur: "USD".into(),
            budat: d(2025, 12, 15),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "FY2025 GR".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "5000000001".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-1000.00"),
            rtcur: "USD".into(),
            hsl: dec("-1000.00"),
            rhcur: "USD".into(),
            budat: d(2025, 12, 15),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "FY2025 GR/IR".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "5000000001".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("2500.00"),
            rtcur: "USD".into(),
            hsl: dec("2500.00"),
            rhcur: "USD".into(),
            budat: d(2026, 1, 10),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "FY2026 GR".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "5000000001".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-2500.00"),
            rtcur: "USD".into(),
            hsl: dec("-2500.00"),
            rhcur: "USD".into(),
            budat: d(2026, 1, 10),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "FY2026 GR/IR".into(),
        },
    ];
    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(&SapLandscapeSnapshot::new("P0-04-FY", as_of).with_s4(s4), &store)
        .expect("federate multi-year BELNR");
    assert!(rep.anomalies.is_empty(), "clean multi-year BELNR reuse: {:?}", rep.anomalies);
    assert_eq!(rep.graph.federation_stats.journal_entries_posted, 2);
    assert_eq!(rep.graph.federation_stats.journal_entries_quarantined, 0);

    let posted = store
        .query(&EventFilter {
            aggregate_type: Some("journal".into()),
            event_type: Some("journal.posted".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(posted.len(), 2);
    let entries: Vec<JournalEntry> = posted
        .iter()
        .map(|ev| serde_json::from_value(ev.payload.clone()).unwrap())
        .collect();
    assert!(entries
        .iter()
        .any(|je| je.id == "S4-US01-2025-5000000001" && je.posting_date == d(2025, 12, 15)));
    assert!(entries
        .iter()
        .any(|je| je.id == "S4-US01-2026-5000000001" && je.posting_date == d(2026, 1, 10)));

    // 2. Opposite imbalances across FY2025 (+500) and FY2026 (-500) sharing BELNR must NOT cancel!
    let mut s4_imb = S4Extract::new(ErpOrigin::SapS4Hana).with_company("US01", Currency::USD);
    s4_imb.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "5000000002".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("500.00"),
            rtcur: "USD".into(),
            hsl: dec("500.00"),
            rhcur: "USD".into(),
            budat: d(2025, 12, 20),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "FY25 imb".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "5000000002".into(),
            docln: "000001".into(),
            racct: "2110".into(),
            tsl: dec("-500.00"),
            rtcur: "USD".into(),
            hsl: dec("-500.00"),
            rhcur: "USD".into(),
            budat: d(2026, 1, 5),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "FY26 imb".into(),
        },
    ];
    let imb_rep = run_shadow_audit(&SapLandscapeSnapshot::new("P0-04-IMB", as_of).with_s4(s4_imb));
    assert!(imb_rep.anomalies.iter().any(|a| {
        a.code == "GL-UNBALANCED-DOC"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "ACDOCA:US01:2025:5000000002"
    }));
    assert!(imb_rep.anomalies.iter().any(|a| {
        a.code == "GL-UNBALANCED-DOC"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "ACDOCA:US01:2026:5000000002"
    }));

    // 3. Mixed BUDAT within same (co, year, belnr) emits Critical GL-MIXED-POSTING-DATE and quarantines.
    let mut s4_mixed = S4Extract::new(ErpOrigin::SapS4Hana).with_company("US01", Currency::USD);
    s4_mixed.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "5000000003".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("100.00"),
            rtcur: "USD".into(),
            hsl: dec("100.00"),
            rhcur: "USD".into(),
            budat: d(2026, 1, 10),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "line 1".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "5000000003".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-100.00"),
            rtcur: "USD".into(),
            hsl: dec("-100.00"),
            rhcur: "USD".into(),
            budat: d(2026, 2, 10),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "line 2".into(),
        },
    ];
    let mixed_store = InMemoryEventStore::new();
    let mixed_rep = federate_and_audit(
        &SapLandscapeSnapshot::new("P0-04-DATE", as_of).with_s4(s4_mixed),
        &mixed_store,
    )
    .expect("federate mixed budat");
    assert!(mixed_rep.anomalies.iter().any(|a| {
        a.code == "GL-MIXED-POSTING-DATE"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "ACDOCA-DATE:US01:2026:5000000003"
    }));
    assert_eq!(mixed_rep.graph.federation_stats.journal_entries_posted, 0);
    assert_eq!(mixed_rep.graph.federation_stats.journal_entries_quarantined, 1);
}

#[test]
fn regression_rt4_p10_p0_05_acdoca_rhcur_validated_against_company_functional_currency() {
    let as_of = d(2026, 5, 1);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.mbew.push(MbewRow {
        matnr: "VALVE-1".into(),
        bwkey: "US-01".into(),
        vprsv: "S".into(),
        verpr: Decimal::ZERO,
        stprs: dec("100.00"),
        peinh: Decimal::ONE,
        lbkum: dec("10"),
        salk3: dec("1000.00"),
        waers: "USD".into(),
    });
    // Rogue EUR doc sorts FIRST in BTreeMap before 100001..100010.
    s4.acdoca.push(AcdocaRow {
        rbukrs: "US01".into(),
        belnr: "000001".into(),
        docln: "000001".into(),
        racct: "1300".into(),
        tsl: dec("99999.00"),
        rtcur: "EUR".into(),
        hsl: dec("99999.00"),
        rhcur: "EUR".into(),
        budat: as_of,
        vbund: String::new(),
        ps_posid: String::new(),
        sgtxt: "Wrong RHCUR EUR".into(),
    });
    s4.acdoca.push(AcdocaRow {
        rbukrs: "US01".into(),
        belnr: "000001".into(),
        docln: "000002".into(),
        racct: "2110".into(),
        tsl: dec("-99999.00"),
        rtcur: "EUR".into(),
        hsl: dec("-99999.00"),
        rhcur: "EUR".into(),
        budat: as_of,
        vbund: String::new(),
        ps_posid: String::new(),
        sgtxt: "Wrong RHCUR EUR".into(),
    });
    // Invalid ISO RHCUR doc.
    s4.acdoca.push(AcdocaRow {
        rbukrs: "US01".into(),
        belnr: "000002".into(),
        docln: "000001".into(),
        racct: "1300".into(),
        tsl: dec("500.00"),
        rtcur: "NOPE".into(),
        hsl: dec("500.00"),
        rhcur: "NOPE".into(),
        budat: as_of,
        vbund: String::new(),
        ps_posid: String::new(),
        sgtxt: "Invalid RHCUR".into(),
    });
    s4.acdoca.push(AcdocaRow {
        rbukrs: "US01".into(),
        belnr: "000002".into(),
        docln: "000002".into(),
        racct: "2110".into(),
        tsl: dec("-500.00"),
        rtcur: "NOPE".into(),
        hsl: dec("-500.00"),
        rhcur: "NOPE".into(),
        budat: as_of,
        vbund: String::new(),
        ps_posid: String::new(),
        sgtxt: "Invalid RHCUR".into(),
    });
    // 10 legitimate balanced USD docs totaling $1,000 USD on 1300 (matching MBEW $1,000).
    for i in 1..=10 {
        let belnr = format!("1000{:02}", i);
        s4.acdoca.push(AcdocaRow {
            rbukrs: "US01".into(),
            belnr: belnr.clone(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("100.00"),
            rtcur: "USD".into(),
            hsl: dec("100.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Valid USD".into(),
        });
        s4.acdoca.push(AcdocaRow {
            rbukrs: "US01".into(),
            belnr,
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-100.00"),
            rtcur: "USD".into(),
            hsl: dec("-100.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Valid USD".into(),
        });
    }

    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(&SapLandscapeSnapshot::new("P0-05-RHCUR", as_of).with_s4(s4), &store)
        .expect("federate RHCUR test");

    assert!(rep.anomalies.iter().any(|a| {
        a.code == "GL-RHCUR-MISMATCH"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "ACDOCA-RHCUR:US01:2026:000001"
    }));
    assert!(rep.anomalies.iter().any(|a| {
        a.code == "GL-RHCUR-MISMATCH"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "ACDOCA-RHCUR:US01:2026:000002"
    }));
    // Mismatched-RHCUR lines must be excluded from USD inventory/GR-IR totals (no false GL break!).
    assert!(
        !rep.anomalies.iter().any(|a| a.code == "INV-SUBLEDGER-GL-BREAK"),
        "EUR/invalid RHCUR lines must not pollute USD inventory GL totals: {:?}",
        rep.anomalies
    );
    // All 10 valid USD journals post cleanly; only the 2 bad-RHCUR docs are quarantined.
    assert_eq!(rep.graph.federation_stats.journal_entries_posted, 10);
    assert_eq!(rep.graph.federation_stats.journal_entries_quarantined, 2);

    let tb = FinanceEngine::new("verify")
        .trial_balance(&store, &CompanyCode::new("US01"), as_of)
        .expect("USD trial balance");
    assert_eq!(tb.total_debits, dec("1000.00"));
    assert_eq!(tb.total_credits, dec("1000.00"));
}

#[test]
fn regression_rt4_p10_p0_06_idempotent_stock_replay_and_negative_stock_quarantine() {
    let as_of = d(2026, 5, 1);

    // 1. Replay idempotency: federating the same snapshot twice must NOT double stock or reservations.
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.mara.push(MaraRow {
        matnr: "PUMP-1".into(),
        mtart: "HALB".into(),
        meins: "EA".into(),
        maktx: "Pump".into(),
        brgew: dec("5"),
        gewei: "KG".into(),
    });
    s4.mard.push(MardRow {
        matnr: "PUMP-1".into(),
        werks: "US-01".into(),
        lgort: "FG01".into(),
        labst: dec("50"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm.push(OitmRow {
        item_code: "MX-PUMP-1".into(),
        item_name: "Bomba".into(),
        invntry_uom: "EA".into(),
        buy_unit_msr: "EA".into(),
        avg_price: dec("100.00"),
        on_hand: dec("20"),
        u_corp_matnr: "PUMP-1".into(),
    });
    b1.oitw.push(OitwRow {
        item_code: "MX-PUMP-1".into(),
        whs_code: "WH01".into(),
        on_hand: dec("20"),
        is_commited: dec("5"),
        on_order: Decimal::ZERO,
        avg_price: dec("100.00"),
    });
    let snap = SapLandscapeSnapshot::new("P0-06-REPLAY", as_of)
        .with_s4(s4)
        .with_b1(b1);
    let store = InMemoryEventStore::new();

    let first = federate_and_audit(&snap, &store).expect("first federation");
    assert_eq!(first.graph.federation_stats.stock_events_appended, 3);
    let second = federate_and_audit(&snap, &store).expect("replay federation");
    assert_eq!(
        second.graph.federation_stats.stock_events_appended, 0,
        "replaying same snapshot must append 0 duplicate stock events"
    );

    let us_ledger = StockLedger::project(&store, &CompanyCode::new("US01")).unwrap();
    let us_pos = us_ledger.positions().next().unwrap();
    assert_eq!(us_pos.on_hand, dec("50"), "S/4 stock must remain 1x (50, not 100)");

    let mx_ledger = StockLedger::project(&store, &CompanyCode::new("MX01")).unwrap();
    let mx_pos = mx_ledger.positions().next().unwrap();
    assert_eq!(mx_pos.on_hand, dec("20"), "B1 stock must remain 1x (20, not 40)");
    assert_eq!(mx_pos.reserved, dec("5"), "B1 reservation must remain 1x (5, not 10)");

    // 2. Negative B1 OITW & S/4 MARD balances emit Critical INV-NEGATIVE-STOCK and stock.quarantined.
    let mut s4_neg = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_neg.mard.push(MardRow {
        matnr: "PART-NEG".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        labst: dec("-5"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    let mut b1_neg = B1Extract::new("MX01", "MX-01", Currency::USD);
    b1_neg.oitm.push(OitmRow {
        item_code: "ITEM-NEG".into(),
        item_name: "Negative Item".into(),
        invntry_uom: "EA".into(),
        buy_unit_msr: "EA".into(),
        avg_price: dec("10.00"),
        on_hand: dec("80"),
        u_corp_matnr: String::new(),
    });
    b1_neg.oitw = vec![
        OitwRow {
            item_code: "ITEM-NEG".into(),
            whs_code: "WH01".into(),
            on_hand: dec("100"),
            is_commited: Decimal::ZERO,
            on_order: Decimal::ZERO,
            avg_price: dec("10.00"),
        },
        OitwRow {
            item_code: "ITEM-NEG".into(),
            whs_code: "WH02".into(),
            on_hand: dec("-20"),
            is_commited: Decimal::ZERO,
            on_order: Decimal::ZERO,
            avg_price: dec("10.00"),
        },
    ];
    b1_neg.ojdt.push(OjdtRow {
        trans_id: 1,
        ref_date: as_of,
        memo: "Inv".into(),
        base_ref: "1".into(),
    });
    b1_neg.jdt1 = vec![
        Jdt1Row {
            trans_id: 1,
            line_id: 0,
            account: "1300".into(),
            debit: dec("800.00"),
            credit: Decimal::ZERO,
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: String::new(),
        },
        Jdt1Row {
            trans_id: 1,
            line_id: 1,
            account: "3000".into(),
            debit: Decimal::ZERO,
            credit: dec("800.00"),
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: String::new(),
        },
    ];
    let neg_store = InMemoryEventStore::new();
    let neg_snap = SapLandscapeSnapshot::new("P0-06-NEG", as_of)
        .with_s4(s4_neg)
        .with_b1(b1_neg);
    let neg_rep = federate_and_audit(&neg_snap, &neg_store).expect("federate negative stock");
    assert!(neg_rep.anomalies.iter().any(|a| {
        a.code == "INV-NEGATIVE-STOCK"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "MARD-NEG:US-01:MAIN:PART-NEG"
    }));
    assert!(neg_rep.anomalies.iter().any(|a| {
        a.code == "INV-NEGATIVE-STOCK"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "OITW-NEG:MX01:WH02:ITEM-NEG"
    }));
    let q_evs = neg_store
        .query(&EventFilter {
            aggregate_type: Some("stock_quarantine".into()),
            event_type: Some("stock.quarantined".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(q_evs.len(), 2, "both negative S/4 and B1 balances must be explicitly quarantined");
    assert!(q_evs
        .iter()
        .all(|ev| ev.payload.get("quarantine_reason").and_then(|v| v.as_str()).is_some()));
    // Replaying must not duplicate stock.quarantined events, and StockLedger projection must remain valid.
    let _ = federate_and_audit(&neg_snap, &neg_store).expect("replay negative stock");
    let q_evs_after = neg_store
        .query(&EventFilter {
            aggregate_type: Some("stock_quarantine".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(q_evs_after.len(), 2);
    StockLedger::project(&neg_store, &CompanyCode::new("US01")).expect("US01 projection valid");
    StockLedger::project(&neg_store, &CompanyCode::new("MX01")).expect("MX01 projection valid");
}

#[test]
fn regression_rt4_p10_p0_07_normalized_company_keys_across_s4_and_b1() {
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 5, 1);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("DE-01", Currency::EUR)
        .with_plant("DE-P1", "DE-01")
        .with_customer_entity("IC-MX", "MX-01");
    assert_eq!(s4.functional_currency(&CompanyCode::new("DE01")), Currency::EUR);
    assert_eq!(s4.resolve_company_for_plant("DE-P1"), CompanyCode::new("DE01"));

    // Also verify JSON-deserialized extract with raw hyphenated keys resolves cleanly.
    let raw_json = r#"{
        "origin": "sap_s4_hana",
        "companies": {"DE-01": "EUR"},
        "plant_to_company": {"DE-P1": "DE-01"},
        "customer_to_entity": {"IC-MX": "MX-01"},
        "account_map": {},
        "mara": [], "marc": [], "mard": [], "mbew": [],
        "stko": [], "stpo": [], "plko": [], "plpo": [],
        "ekko": [], "ekpo": [], "afko": [], "vbak": [], "vbap": [],
        "mb51": [], "acdoca": [], "variant_tables": [], "variant_deps": []
    }"#;
    let parsed_s4 = S4Extract::from_json(raw_json).expect("parse hyphenated S4 json");
    assert_eq!(
        parsed_s4.functional_currency(&CompanyCode::new("DE01")),
        Currency::EUR
    );
    assert_eq!(
        parsed_s4.resolve_company_for_plant("DE-P1"),
        CompanyCode::new("DE01")
    );

    // Populate S/4 subledger + GL with intentional INV-SUBLEDGER-GL-BREAK and INV-GRIR-BREAK + IC SO.
    s4.mara.push(MaraRow {
        matnr: "VALVE-DE".into(),
        mtart: "ROH".into(),
        meins: "EA".into(),
        maktx: "German Valve".into(),
        brgew: dec("1"),
        gewei: "KG".into(),
    });
    s4.mard.push(MardRow {
        matnr: "VALVE-DE".into(),
        werks: "DE-P1".into(),
        lgort: "MAIN".into(),
        labst: dec("10"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    s4.mb51.push(Mb51Row {
        mblnr: "49001".into(),
        bwart: "101".into(),
        matnr: "VALVE-DE".into(),
        werks: "DE-P1".into(),
        lgort: "MAIN".into(),
        menge: dec("10"),
        dmbtr: dec("1000.00"),
        waers: "EUR".into(),
        budat: as_of,
        meins: "EA".into(),
        shkzg: "S".into(),
        ebeln: "PO-DE-1".into(),
        aufnr: String::new(),
    });
    // ACDOCA uses RBUKRS="DE01", inventory=800 EUR (200 EUR break), GR/IR debit 1200 vs credit 800 (400 break).
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "DOC-1".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("800.00"),
            rtcur: "EUR".into(),
            hsl: dec("800.00"),
            rhcur: "EUR".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "DOC-1".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-800.00"),
            rtcur: "EUR".into(),
            hsl: dec("-800.00"),
            rhcur: "EUR".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR/IR".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "DOC-2".into(),
            docln: "000001".into(),
            racct: "2110".into(),
            tsl: dec("1200.00"),
            rtcur: "EUR".into(),
            hsl: dec("1200.00"),
            rhcur: "EUR".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Over-invoiced".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "DOC-2".into(),
            docln: "000002".into(),
            racct: "2000".into(),
            tsl: dec("-1200.00"),
            rtcur: "EUR".into(),
            hsl: dec("-1200.00"),
            rhcur: "EUR".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "AP".into(),
        },
    ];
    s4.vbak.push(VbakRow {
        vbeln: "SO-DE-IC-1".into(),
        vkorg: "DE-P1".into(),
        kunnr: "IC-MX".into(),
        waerk: "EUR".into(),
        bstnk: "PO-MX-1".into(),
        audat: Some(as_of),
        vdatu: Some(as_of),
    });
    s4.vbap.push(VbapRow {
        vbeln: "SO-DE-IC-1".into(),
        posnr: "000010".into(),
        matnr: "VALVE-DE".into(),
        werks: "DE-P1".into(),
        kwmeng: dec("5"),
        netwr: dec("500.00"),
        bstnk: String::new(),
        vrkme: "EA".into(),
    });

    let mut b1 = B1Extract::new("MX-01", "MX-P1", Currency::MXN);
    assert_eq!(b1.company_code, CompanyCode::new("MX01"));
    b1.ocrd.push(OcrdRow {
        card_code: "V-DE".into(),
        card_name: "DE Sister".into(),
        card_type: "S".into(),
        lic_trad_num: String::new(),
        currency: "EUR".into(),
        u_intercompany_code: "DE-01".into(),
    });
    b1.opor.push(OporRow {
        doc_entry: 1,
        doc_num: "PO-MX-1".into(),
        card_code: "V-DE".into(),
        doc_date: as_of,
        doc_due_date: Some(as_of),
        doc_cur: "EUR".into(),
        num_at_card: "SO-DE-IC-1".into(),
    });
    b1.por1.push(Por1Row {
        doc_entry: 1,
        line_num: 0,
        item_code: "VALVE-DE".into(),
        quantity: dec("5"),
        price: dec("100.00"),
        open_qty: dec("5"),
        whs_code: "WH1".into(),
    });

    let rep = run_shadow_audit(
        &SapLandscapeSnapshot::new("P0-07-NORM", as_of)
            .with_s4(s4)
            .with_b1(b1),
    );
    assert!(
        rep.anomalies
            .iter()
            .any(|a| a.code == "INV-SUBLEDGER-GL-BREAK" && a.record_id == "INV-GL:DE01"),
        "S/4 Inv-to-GL check must NOT be silently skipped on hyphenated with_company: {:?}",
        rep.anomalies
    );
    assert!(
        rep.anomalies
            .iter()
            .any(|a| a.code == "INV-GRIR-BREAK" && a.record_id == "GRIR:DE01:2110"),
        "S/4 GR/IR check must NOT be silently skipped: {:?}",
        rep.anomalies
    );
    assert!(
        !rep.anomalies.iter().any(|a| a.code == "IC-MISSING-COUNTERPARTY"),
        "normalized company keys must match IC orders cleanly: {:?}",
        rep.anomalies
    );
}

#[test]
fn regression_rt4_p10_p0_08_mbew_waers_fx_conversion_and_per_material_mard_fallback() {
    use bomcad_sap_bridge::{run_shadow_audit, SapBridgeError};

    let as_of = d(2026, 5, 1);

    // 1. MBEW.WAERS="JPY" in US01 (USD): 10 EA @ 15,000 JPY = 150,000 JPY == $1,000 USD @ 150 JPY/USD.
    let mut s4_fx = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_fx.mara.push(MaraRow {
        matnr: "JP-VALVE".into(),
        mtart: "ROH".into(),
        meins: "EA".into(),
        maktx: "Imported Valve".into(),
        brgew: dec("1"),
        gewei: "KG".into(),
    });
    s4_fx.mard.push(MardRow {
        matnr: "JP-VALVE".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        labst: dec("10"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    s4_fx.mbew.push(MbewRow {
        matnr: "JP-VALVE".into(),
        bwkey: "US-01".into(),
        vprsv: "S".into(),
        verpr: Decimal::ZERO,
        stprs: dec("15000"),
        peinh: Decimal::ONE,
        lbkum: dec("10"),
        salk3: dec("150000"),
        waers: "JPY".into(),
    });
    s4_fx.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-1".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("1000.00"),
            rtcur: "USD".into(),
            hsl: dec("1000.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Inv".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-1".into(),
            docln: "000002".into(),
            racct: "3000".into(),
            tsl: dec("-1000.00"),
            rtcur: "USD".into(),
            hsl: dec("-1000.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Equity".into(),
        },
    ];

    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::JPY, dec("150"), as_of, "BOJ")
        .unwrap();
    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(
        &SapLandscapeSnapshot::new("P0-08-FX", as_of)
            .with_s4(s4_fx.clone())
            .with_fx_table(fx),
        &store,
    )
    .expect("federate MBEW JPY->USD");
    assert!(
        rep.anomalies.is_empty(),
        "MBEW JPY converted at 150 JPY/USD must equal $1,000 USD with 0 anomalies: {:?}",
        rep.anomalies
    );
    let ledger = StockLedger::project(&store, &CompanyCode::new("US01")).unwrap();
    let pos = ledger.positions().next().unwrap();
    assert_eq!(pos.total_value(), dec("1000.00"), "StockLedger must value at $1,000 not $150,000");

    // Without JPY/USD rate: audit emits FX-MISSING-RATE (no false INV-SUBLEDGER-GL-BREAK) and federate fails.
    let no_fx_snap = SapLandscapeSnapshot::new("P0-08-NOFX", as_of).with_s4(s4_fx);
    let no_fx_rep = run_shadow_audit(&no_fx_snap);
    assert!(no_fx_rep.anomalies.iter().any(|a| a.code == "FX-MISSING-RATE"));
    assert!(!no_fx_rep.anomalies.iter().any(|a| a.code == "INV-SUBLEDGER-GL-BREAK"));
    let err = federate_and_audit(&no_fx_snap, &InMemoryEventStore::new()).unwrap_err();
    assert!(matches!(err, SapBridgeError::Validation(_)));

    // 2. One MBEW row in US01 must NOT skip or overwrite MARD valuation of other materials in US01!
    let mut s4_partial = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_partial.mard = vec![
        MardRow {
            matnr: "MAT-MBEW".into(),
            werks: "US-01".into(),
            lgort: "MAIN".into(),
            labst: dec("10"),
            insme: Decimal::ZERO,
            speme: Decimal::ZERO,
        },
        MardRow {
            matnr: "MAT-MARD-ONLY".into(),
            werks: "US-01".into(),
            lgort: "MAIN".into(),
            labst: dec("5"),
            insme: Decimal::ZERO,
            speme: Decimal::ZERO,
        },
    ];
    s4_partial.mbew.push(MbewRow {
        matnr: "MAT-MBEW".into(),
        bwkey: "US-01".into(),
        vprsv: "S".into(),
        verpr: Decimal::ZERO,
        stprs: dec("100.00"),
        peinh: Decimal::ONE,
        lbkum: dec("10"),
        salk3: dec("1000.00"),
        waers: "USD".into(),
    });
    s4_partial.mb51 = vec![
        Mb51Row {
            mblnr: "4901".into(),
            bwart: "561".into(),
            matnr: "MAT-MBEW".into(),
            werks: "US-01".into(),
            lgort: "MAIN".into(),
            menge: dec("10"),
            dmbtr: dec("1000.00"),
            waers: "USD".into(),
            budat: as_of,
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "4902".into(),
            bwart: "561".into(),
            matnr: "MAT-MARD-ONLY".into(),
            werks: "US-01".into(),
            lgort: "MAIN".into(),
            menge: dec("5"),
            dmbtr: dec("1000.00"),
            waers: "USD".into(),
            budat: as_of,
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
    ];
    s4_partial.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-2K".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("2000.00"),
            rtcur: "USD".into(),
            hsl: dec("2000.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Both materials".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-2K".into(),
            docln: "000002".into(),
            racct: "3000".into(),
            tsl: dec("-2000.00"),
            rtcur: "USD".into(),
            hsl: dec("-2000.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Equity".into(),
        },
    ];
    let ok_rep = run_shadow_audit(&SapLandscapeSnapshot::new("P0-08-PARTIAL-OK", as_of).with_s4(s4_partial.clone()));
    assert!(
        ok_rep.anomalies.is_empty(),
        "combined MBEW ($1k) + MARD-only ($1k) must reconcile with $2k GL: {:?}",
        ok_rep.anomalies
    );
    // If GL only had $1k (missing MAT-MARD-ONLY), audit MUST flag INV-SUBLEDGER-GL-BREAK!
    s4_partial.acdoca[0].hsl = dec("1000.00");
    s4_partial.acdoca[0].tsl = dec("1000.00");
    s4_partial.acdoca[1].hsl = dec("-1000.00");
    s4_partial.acdoca[1].tsl = dec("-1000.00");
    let break_rep = run_shadow_audit(&SapLandscapeSnapshot::new("P0-08-PARTIAL-BRK", as_of).with_s4(s4_partial));
    assert!(break_rep
        .anomalies
        .iter()
        .any(|a| a.code == "INV-SUBLEDGER-GL-BREAK" && a.record_id == "INV-GL:US01"));
}

#[test]
fn regression_rt4_p10_p0_09_export_skips_reversed_reserves_excludes_non_atp_buckets_and_propagates_storage_errors() {
    use bomcad_erp_core::{
        Actor, Checkpoint, ErpError, ErpResult, EventEnvelope, EventId, Qty, Unit, WbsId,
    };
    use bomcad_ledger::{InventoryClass, LedgerPolicy, LedgerService, MovementRequest, StockBucket};
    use bomcad_sap_bridge::{
        run_shadow_audit, AvcMigrationReport, CanonicalPart, FederatedEntity, FederationStats,
        SapBridgeError, UnifiedEntityGraph,
    };
    use std::collections::BTreeSet;

    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("p0-09-test");
    let us01 = CompanyCode::new("US01");
    let us_p1 = PlantId::new("US-01");
    let us_p2 = PlantId::new("US-02");
    let policy = LedgerPolicy::default();

    // 1. Receive 10 EA unrestricted, post a soft Reserve of 4 EA, then reverse that Reserve.
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            us01.clone(),
            us_p1.clone(),
            "MAIN",
            "PUMP-1",
            Qty::new(dec("10"), Unit::Ea),
            dec("50.00"),
            d(2026, 5, 1),
            "PO-RES-1",
        ),
    )
    .unwrap();
    let res = LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::reserve(
            us01.clone(),
            us_p1.clone(),
            "MAIN",
            "PUMP-1",
            Qty::new(dec("4"), Unit::Ea),
            d(2026, 5, 2),
            "RES-1",
        ),
    )
    .unwrap();
    LedgerService::reverse_movement(&store, &actor, res.stock_event_id, "cancel res", d(2026, 5, 3))
        .unwrap();

    // Build graph for US01/US-01 + US-02 and verify MB51 has ZERO phantom receipt for reversed Reserve.
    let mut entities = BTreeMap::new();
    entities.insert(
        us01.clone(),
        FederatedEntity {
            company_code: us01.clone(),
            origin: ErpOrigin::SapS4Hana,
            functional_currency: Currency::USD,
            plants: BTreeSet::from([us_p1.clone(), us_p2.clone()]),
        },
    );
    let mut parts = BTreeMap::new();
    for p in ["PUMP-1", "WBS-PART"] {
        parts.insert(
            PartId::new(p),
            CanonicalPart {
                part_id: PartId::new(p),
                description: p.into(),
                material_type: "ROH".into(),
                base_unit: Unit::Ea,
                inventory_class: InventoryClass::Raw,
                gross_weight: dec("1"),
                weight_unit: "KG".into(),
                regional_aliases: BTreeMap::new(),
            },
        );
    }
    let graph = UnifiedEntityGraph {
        snapshot_id: "P0-09".into(),
        as_of_date: d(2026, 5, 10),
        entities,
        parts,
        sku_crosswalk: BTreeMap::new(),
        plant_mrp: vec![],
        boms: BTreeMap::new(),
        routings: BTreeMap::new(),
        stock_balances: vec![],
        purchase_orders: vec![],
        sales_orders: vec![],
        production_orders: vec![],
        intercompany_links: vec![],
        variant_tables: vec![],
        variant_deps: vec![],
        avc_migration: AvcMigrationReport::default(),
        federation_stats: FederationStats::default(),
    };

    let bundle_res = export_to_sap_s4_csv(&graph, &store).expect("export after reversed reserve");
    let mut cos = BTreeMap::new();
    cos.insert(us01.clone(), Currency::USD);
    let mut pls = BTreeMap::new();
    pls.insert(us_p1.clone(), us01.clone());
    pls.insert(us_p2.clone(), us01.clone());
    let re_res = bundle_res
        .to_extract(ErpOrigin::SapS4Hana, cos.clone(), pls.clone())
        .unwrap();
    assert_eq!(
        re_res.mb51.len(),
        1,
        "reversed soft reservation must NOT emit a phantom MB51 row: {:?}",
        re_res.mb51
    );
    let reaudit = run_shadow_audit(&SapLandscapeSnapshot::new("P0-09-RE", d(2026, 5, 10)).with_s4(re_res));
    assert!(
        !reaudit.anomalies.iter().any(|a| a.code == "INV-MOVEMENT-BALANCE-BREAK"),
        "reversed reservation must preserve MB51-vs-MARD conservation: {:?}",
        reaudit.anomalies
    );

    // 2. Post StoShip (3 EA InTransit to US-02) and ProjectQStock WBS receipt (7 EA) ->
    //    neither InTransit nor ProjectQStock may leak into unrestricted MARD.LABST!
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::sto_ship(
            us01.clone(),
            us_p1.clone(),
            "MAIN",
            us_p2.clone(),
            "MAIN",
            "PUMP-1",
            Qty::new(dec("3"), Unit::Ea),
            d(2026, 5, 4),
            "STO-1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            us01.clone(),
            us_p1.clone(),
            "MAIN",
            "WBS-PART",
            Qty::new(dec("7"), Unit::Ea),
            dec("20.00"),
            d(2026, 5, 5),
            "PO-WBS-1",
        )
        .with_bucket(StockBucket::ProjectQStock(WbsId::new("WBS-01")))
        .with_wbs("WBS-01"),
    )
    .unwrap();

    let bundle_buckets = export_to_sap_s4_csv(&graph, &store).expect("export buckets");
    let re_buckets = bundle_buckets
        .to_extract(ErpOrigin::SapS4Hana, cos, pls)
        .unwrap();
    assert_eq!(
        re_buckets.mard.len(),
        1,
        "only remaining unrestricted stock at US-01 must appear in MARD (no InTransit/ProjectQStock): {:?}",
        re_buckets.mard
    );
    assert_eq!(re_buckets.mard[0].werks, "US-01");
    assert_eq!(re_buckets.mard[0].matnr, "PUMP-1");
    assert_eq!(re_buckets.mard[0].labst, dec("7"));

    // 3. Storage error from StockLedger::project must propagate instead of being swallowed.
    struct FailStockQueryStore;
    impl EventStore for FailStockQueryStore {
        fn append(&self, _events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
            Ok(vec![])
        }
        fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
            if filter.aggregate_type.as_deref() == Some("stock") {
                return Err(ErpError::Storage("simulated stock read failure".into()));
            }
            Ok(vec![])
        }
        fn get(&self, _id: EventId) -> ErpResult<Option<EventEnvelope>> {
            Ok(None)
        }
        fn latest_seq(&self) -> ErpResult<u64> {
            Ok(0)
        }
        fn save_checkpoint(&self, _cp: &Checkpoint) -> ErpResult<()> {
            Ok(())
        }
        fn latest_checkpoint(&self, _company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
            Ok(None)
        }
    }
    let err = export_to_sap_s4_csv(&graph, &FailStockQueryStore).unwrap_err();
    assert!(
        matches!(err, SapBridgeError::Erp(ErpError::Storage(_))),
        "Storage error in StockLedger::project must propagate, got: {err:?}"
    );
}

#[test]
fn regression_rt4_p10_p0_10_po_federation_quarantines_corrupt_lines_and_propagates_approve_storage_error() {
    use bomcad_erp_core::{Checkpoint, ErpError, ErpResult, EventEnvelope, EventId};
    use bomcad_sap_bridge::SapBridgeError;

    let as_of = d(2026, 5, 1);

    // 1. Corrupt lines (negative qty, negative price, all-zero qty) must quarantine whole PO, never approve mutilated PO!
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.ekko = vec![
        EkkoRow {
            ebeln: "PO-MIXED-QTY".into(),
            bukrs: "US01".into(),
            lifnr: "V-1".into(),
            waers: "USD".into(),
            bedat: Some(as_of),
        },
        EkkoRow {
            ebeln: "PO-NEG-PRICE".into(),
            bukrs: "US01".into(),
            lifnr: "V-1".into(),
            waers: "USD".into(),
            bedat: Some(as_of),
        },
        EkkoRow {
            ebeln: "PO-ALL-BAD".into(),
            bukrs: "US01".into(),
            lifnr: "V-1".into(),
            waers: "USD".into(),
            bedat: Some(as_of),
        },
    ];
    s4.ekpo = vec![
        EkpoRow {
            ebeln: "PO-MIXED-QTY".into(),
            ebelp: "00010".into(),
            matnr: "P1".into(),
            werks: "US-01".into(),
            menge: dec("10"),
            netpr: dec("100"),
            knttp: String::new(),
            ps_psp_pnr: String::new(),
            meins: "EA".into(),
        },
        EkpoRow {
            ebeln: "PO-MIXED-QTY".into(),
            ebelp: "00020".into(),
            matnr: "P2".into(),
            werks: "US-01".into(),
            menge: dec("-5"),
            netpr: dec("50"),
            knttp: String::new(),
            ps_psp_pnr: String::new(),
            meins: "EA".into(),
        },
        EkpoRow {
            ebeln: "PO-NEG-PRICE".into(),
            ebelp: "00010".into(),
            matnr: "P1".into(),
            werks: "US-01".into(),
            menge: dec("5"),
            netpr: dec("20"),
            knttp: String::new(),
            ps_psp_pnr: String::new(),
            meins: "EA".into(),
        },
        EkpoRow {
            ebeln: "PO-NEG-PRICE".into(),
            ebelp: "00020".into(),
            matnr: "P2".into(),
            werks: "US-01".into(),
            menge: dec("2"),
            netpr: dec("-10"),
            knttp: String::new(),
            ps_psp_pnr: String::new(),
            meins: "EA".into(),
        },
        EkpoRow {
            ebeln: "PO-ALL-BAD".into(),
            ebelp: "00010".into(),
            matnr: "P1".into(),
            werks: "US-01".into(),
            menge: dec("0"),
            netpr: dec("10"),
            knttp: String::new(),
            ps_psp_pnr: String::new(),
            meins: "EA".into(),
        },
    ];

    let store = InMemoryEventStore::new();
    let _ = federate_and_audit(&SapLandscapeSnapshot::new("P0-10-DIRTY", as_of).with_s4(s4), &store)
        .expect("quarantine dirty POs");
    let approved = store
        .query(&EventFilter {
            aggregate_type: Some("po".into()),
            event_type: Some("po.approved".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(approved.is_empty(), "mutilated POs must NOT be approved: {approved:?}");
    let dirty = store
        .query(&EventFilter {
            aggregate_type: Some("po".into()),
            event_type: Some("po.federated_dirty".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dirty.len(), 3, "all 3 corrupt POs must emit po.federated_dirty");
    assert!(dirty
        .iter()
        .all(|ev| ev.payload.get("quarantine_reason").and_then(|v| v.as_str()).is_some()));

    // 2. Storage error during po.approve must propagate instead of being swallowed.
    let mut s4_ok = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_ok.ekko.push(EkkoRow {
        ebeln: "PO-GOOD".into(),
        bukrs: "US01".into(),
        lifnr: "V-1".into(),
        waers: "USD".into(),
        bedat: Some(as_of),
    });
    s4_ok.ekpo.push(EkpoRow {
        ebeln: "PO-GOOD".into(),
        ebelp: "00010".into(),
        matnr: "P1".into(),
        werks: "US-01".into(),
        menge: dec("5"),
        netpr: dec("25"),
        knttp: String::new(),
        ps_psp_pnr: String::new(),
        meins: "EA".into(),
    });
    struct FailOnPoApproveStore(InMemoryEventStore);
    impl EventStore for FailOnPoApproveStore {
        fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
            if events.iter().any(|e| e.event_type == "po.approved") {
                return Err(ErpError::Storage("disk full on po.approved".into()));
            }
            self.0.append(events)
        }
        fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
            self.0.query(filter)
        }
        fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
            self.0.get(id)
        }
        fn latest_seq(&self) -> ErpResult<u64> {
            self.0.latest_seq()
        }
        fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
            self.0.save_checkpoint(cp)
        }
        fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
            self.0.latest_checkpoint(company)
        }
    }
    let fail_store = FailOnPoApproveStore(InMemoryEventStore::new());
    let err = federate_and_audit(
        &SapLandscapeSnapshot::new("P0-10-ERR", as_of).with_s4(s4_ok),
        &fail_store,
    )
    .unwrap_err();
    assert!(
        matches!(err, SapBridgeError::Erp(ErpError::Storage(_))),
        "po.approve storage error must propagate, got: {err:?}"
    );
}

#[test]
fn regression_rt4_p10_p1_10_incompatible_uom_not_equated_in_ic_bom_and_export() {
    use bomcad_erp_core::{StorageLocation, Unit};
    use bomcad_ledger::InventoryClass;
    use bomcad_sap_bridge::{
        run_shadow_audit, AvcMigrationReport, CanonicalPart, FederatedEntity, FederationStats,
        SapBridgeError, UnifiedEntityGraph, UnifiedStockPosition,
    };
    use std::collections::BTreeSet;

    let as_of = d(2026, 5, 1);

    // 1. IC: B1 PO 10 PACK @ $100 vs S/4 SO 10 EA @ $100 -> must emit IC-UOM-MISMATCH!
    // 2. BOM: S/4 4 EA vs B1 4 PACK (and 4 KG) -> must emit BOM-CROSS-ENTITY-DRIFT!
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01")
        .with_customer_entity("IC-MX01", "MX01");
    s4.mara = vec![
        MaraRow {
            matnr: "ASM-UOM".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Asm".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "SCREW-1".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Screw".into(),
            brgew: dec("0.01"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "GASKET-1".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Gasket".into(),
            brgew: dec("0.05"),
            gewei: "KG".into(),
        },
    ];
    s4.stko.push(StkoRow {
        stlnr: "BOM-UOM".into(),
        matnr: "ASM-UOM".into(),
        werks: "US-01".into(),
        stlan: "1".into(),
        stlal: "01".into(),
        bmeng: Decimal::ONE,
        bmein: "EA".into(),
        datuv: None,
        datub: None,
    });
    s4.stpo = vec![
        StpoRow {
            stlnr: "BOM-UOM".into(),
            matnr: "ASM-UOM".into(),
            idnrk: "SCREW-1".into(),
            menge: dec("4"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-UOM".into(),
            matnr: "ASM-UOM".into(),
            idnrk: "GASKET-1".into(),
            menge: dec("4"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0020".into(),
            werks: "US-01".into(),
        },
    ];
    s4.vbak.push(VbakRow {
        vbeln: "SO-UOM-1".into(),
        vkorg: "US-01".into(),
        kunnr: "IC-MX01".into(),
        waerk: "USD".into(),
        bstnk: "PO-UOM-1".into(),
        audat: Some(as_of),
        vdatu: Some(as_of),
    });
    s4.vbap.push(VbapRow {
        vbeln: "SO-UOM-1".into(),
        posnr: "000010".into(),
        matnr: "SCREW-1".into(),
        werks: "US-01".into(),
        kwmeng: dec("10"),
        netwr: dec("1000.00"),
        bstnk: String::new(),
        vrkme: "EA".into(),
    });

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::USD);
    b1.oitm = vec![
        OitmRow {
            item_code: "ASM-UOM".into(),
            item_name: "Asm".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("100"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "ASM-UOM".into(),
        },
        OitmRow {
            item_code: "SCREW-1".into(),
            item_name: "Screw Pack".into(),
            invntry_uom: "PACK".into(),
            buy_unit_msr: "PACK".into(),
            avg_price: dec("100"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "SCREW-1".into(),
        },
        OitmRow {
            item_code: "GASKET-1".into(),
            item_name: "Gasket KG".into(),
            invntry_uom: "KG".into(),
            buy_unit_msr: "KG".into(),
            avg_price: dec("10"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "GASKET-1".into(),
        },
    ];
    b1.itt1 = vec![
        Itt1Row {
            father: "ASM-UOM".into(),
            code: "SCREW-1".into(),
            quantity: dec("4"),
            warehouse: "W1".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "ASM-UOM".into(),
            code: "GASKET-1".into(),
            quantity: dec("4"),
            warehouse: "W1".into(),
            issue_mthd: "B".into(),
        },
    ];
    b1.ocrd.push(OcrdRow {
        card_code: "V-US01".into(),
        card_name: "US01".into(),
        card_type: "S".into(),
        lic_trad_num: String::new(),
        currency: "USD".into(),
        u_intercompany_code: "US01".into(),
    });
    b1.opor.push(OporRow {
        doc_entry: 1,
        doc_num: "PO-UOM-1".into(),
        card_code: "V-US01".into(),
        doc_date: as_of,
        doc_due_date: Some(as_of),
        doc_cur: "USD".into(),
        num_at_card: "SO-UOM-1".into(),
    });
    b1.por1.push(Por1Row {
        doc_entry: 1,
        line_num: 0,
        item_code: "SCREW-1".into(),
        quantity: dec("10"),
        price: dec("100.00"),
        open_qty: dec("10"),
        whs_code: "W1".into(),
    });

    let rep = run_shadow_audit(
        &SapLandscapeSnapshot::new("P1-10-UOM", as_of)
            .with_s4(s4)
            .with_b1(b1),
    );
    assert!(
        rep.anomalies.iter().any(|a| a.code == "IC-UOM-MISMATCH"),
        "10 PACK vs 10 EA IC order must emit IC-UOM-MISMATCH: {:?}",
        rep.anomalies
    );
    let bom_drift = rep
        .anomalies
        .iter()
        .find(|a| a.code == "BOM-CROSS-ENTITY-DRIFT")
        .expect("4 EA vs 4 PACK / 4 KG BOM must emit BOM-CROSS-ENTITY-DRIFT");
    assert!(bom_drift.description.contains("SCREW-1"));
    assert!(bom_drift.description.contains("GASKET-1"));

    // 3. Export: 5 PACK stock against MARA.MEINS=EA must fail with SapBridgeError::Validation!
    let us01 = CompanyCode::new("US01");
    let us_p = PlantId::new("US-01");
    let mut entities = BTreeMap::new();
    entities.insert(
        us01.clone(),
        FederatedEntity {
            company_code: us01.clone(),
            origin: ErpOrigin::SapS4Hana,
            functional_currency: Currency::USD,
            plants: BTreeSet::from([us_p.clone()]),
        },
    );
    let mut parts = BTreeMap::new();
    parts.insert(
        PartId::new("SCREW-1"),
        CanonicalPart {
            part_id: PartId::new("SCREW-1"),
            description: "Screw".into(),
            material_type: "ROH".into(),
            base_unit: Unit::Ea,
            inventory_class: InventoryClass::Raw,
            gross_weight: dec("1"),
            weight_unit: "KG".into(),
            regional_aliases: BTreeMap::new(),
        },
    );
    let bad_graph = UnifiedEntityGraph {
        snapshot_id: "P1-10-EXP".into(),
        as_of_date: as_of,
        entities,
        parts,
        sku_crosswalk: BTreeMap::new(),
        plant_mrp: vec![],
        boms: BTreeMap::new(),
        routings: BTreeMap::new(),
        stock_balances: vec![UnifiedStockPosition {
            company: us01,
            plant: us_p,
            storage_location: StorageLocation::from("MAIN"),
            part_id: PartId::new("SCREW-1"),
            local_sku: "SCREW-1".into(),
            origin: ErpOrigin::SapBusinessOne,
            unrestricted: dec("5"),
            quarantine: Decimal::ZERO,
            blocked: Decimal::ZERO,
            committed: Decimal::ZERO,
            unit: Unit::Pack,
            unit_cost: dec("10"),
            currency: Currency::USD,
        }],
        purchase_orders: vec![],
        sales_orders: vec![],
        production_orders: vec![],
        intercompany_links: vec![],
        variant_tables: vec![],
        variant_deps: vec![],
        avc_migration: AvcMigrationReport::default(),
        federation_stats: FederationStats::default(),
    };
    let err = export_to_sap_s4_csv(&bad_graph, &InMemoryEventStore::new()).unwrap_err();
    assert!(
        matches!(err, SapBridgeError::Validation(_)),
        "incompatible Pack -> EA MARD export must fail validation, got: {err:?}"
    );
}

#[test]
fn regression_rt4_p10_p1_11_bom_routing_keying_stlan_stlal_uom_sum_and_phantom_scope() {
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 5, 15);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01");
    s4.mara = vec![
        MaraRow {
            matnr: "ASM-ALT".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Alt BOM Asm".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "ASM-EXP".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Expired BOM Asm".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "ASM-USAGE".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Multi-usage Asm".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "ASM-WIRE".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Wire Asm".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "WIRE-1".into(),
            mtart: "ROH".into(),
            meins: "M".into(),
            maktx: "Copper Wire".into(),
            brgew: dec("0.1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "BOLT-1".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Bolt".into(),
            brgew: dec("0.01"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "PH-1".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Phantom".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
    ];
    // 1. Two STKO headers sharing STLNR="BOM-ALT" across STLAL 01 (BMENG=1) and STLAL 02 (BMENG=100):
    //    STLAL=01 must NOT be clobbered by STLAL=02!
    // 2. Expired STKO ("BOM-EXP", DATUB < as_of) must suppress its STPO lines.
    // 3. Multi-usage BOMs (STLAN=1 Production & STLAN=2 Engineering) must survive CSV export round-trip without 2x doubling.
    s4.stko = vec![
        StkoRow {
            stlnr: "BOM-ALT".into(),
            matnr: "ASM-ALT".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
        StkoRow {
            stlnr: "BOM-ALT".into(),
            matnr: "ASM-ALT".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "02".into(),
            bmeng: dec("100"),
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
        StkoRow {
            stlnr: "BOM-EXP".into(),
            matnr: "ASM-EXP".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: Some(d(2020, 1, 1)),
            datub: Some(d(2025, 12, 31)),
        },
        StkoRow {
            stlnr: "BOM-PROD".into(),
            matnr: "ASM-USAGE".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
        StkoRow {
            stlnr: "BOM-ENG".into(),
            matnr: "ASM-USAGE".into(),
            werks: "US-01".into(),
            stlan: "2".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
    ];
    s4.stpo = vec![
        StpoRow {
            stlnr: "BOM-ALT".into(),
            matnr: "ASM-ALT".into(),
            idnrk: "BOLT-1".into(),
            menge: dec("4"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        // Under expired STKO -> must be suppressed!
        StpoRow {
            stlnr: "BOM-EXP".into(),
            matnr: "ASM-EXP".into(),
            idnrk: "BOLT-1".into(),
            menge: dec("99"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        // Production + Engineering BOMs for ASM-USAGE
        StpoRow {
            stlnr: "BOM-PROD".into(),
            matnr: "ASM-USAGE".into(),
            idnrk: "BOLT-1".into(),
            menge: dec("3"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-ENG".into(),
            matnr: "ASM-USAGE".into(),
            idnrk: "BOLT-1".into(),
            menge: dec("3"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        // Mixed-UoM summation (1 M + 500 MM = 1.5 M) + negative STPO line on BOLT-1 (-2 EA must not pollute +4 EA)
        StpoRow {
            stlnr: "BOM-WIRE".into(),
            matnr: "ASM-WIRE".into(),
            idnrk: "WIRE-1".into(),
            menge: dec("1"),
            meins: "M".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-WIRE".into(),
            matnr: "ASM-WIRE".into(),
            idnrk: "WIRE-1".into(),
            menge: dec("500"),
            meins: "MM".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0020".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-WIRE".into(),
            matnr: "ASM-WIRE".into(),
            idnrk: "BOLT-1".into(),
            menge: dec("4"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0030".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-WIRE".into(),
            matnr: "ASM-WIRE".into(),
            idnrk: "BOLT-1".into(),
            menge: dec("-2"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0040".into(),
            werks: "US-01".into(),
        },
        // Plant-A (US-01) has child BOM for PH-1, while Plant-B (DE-01) marks PH-1 phantom with NO DE-01/GLOBAL children!
        StpoRow {
            stlnr: "BOM-PH-US".into(),
            matnr: "PH-1".into(),
            idnrk: "BOLT-1".into(),
            menge: dec("2"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
    ];
    s4.marc.push(MarcRow {
        matnr: "PH-1".into(),
        werks: "DE-01".into(),
        dismm: "PD".into(),
        plifz: 1,
        eisbe: Decimal::ZERO,
        beskz: "E".into(),
        sobsl: "50".into(),
    });
    // 4. Two PLKO headers sharing PLNNR="50000100" across PLNAL 01 and 02.
    s4.plko = vec![
        PlkoRow {
            plnnr: "50000100".into(),
            plnal: "01".into(),
            matnr: "ASM-ALT".into(),
            werks: "US-01".into(),
            ktext: "Routing A".into(),
        },
        PlkoRow {
            plnnr: "50000100".into(),
            plnal: "02".into(),
            matnr: "ASM-WIRE".into(),
            werks: "US-01".into(),
            ktext: "Routing B".into(),
        },
    ];
    s4.plpo = vec![
        PlpoRow {
            plnnr: "50000100".into(),
            vornr: "0010".into(),
            arbpl: "WC-1".into(),
            vgw01: dec("10"),
            vge01: "MIN".into(),
            vgw02: dec("5"),
            vge02: "MIN".into(),
            ltxa1: "Cut".into(),
        },
        PlpoRow {
            plnnr: "50000100".into(),
            vornr: "0020".into(),
            arbpl: "WC-2".into(),
            vgw01: dec("5"),
            vge01: "MIN".into(),
            vgw02: dec("8"),
            vge02: "MIN".into(),
            ltxa1: "Assemble".into(),
        },
    ];

    // B1 BOM matches normalized ASM-ALT (4 EA), ASM-WIRE (1.5 M wire + 4 EA bolt), and ASM-USAGE (3 EA bolt).
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "ASM-ALT".into(),
            item_name: "Asm".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("10"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "ASM-ALT".into(),
        },
        OitmRow {
            item_code: "ASM-WIRE".into(),
            item_name: "Wire Asm".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("10"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "ASM-WIRE".into(),
        },
        OitmRow {
            item_code: "ASM-USAGE".into(),
            item_name: "Usage Asm".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("10"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "ASM-USAGE".into(),
        },
        OitmRow {
            item_code: "WIRE-1".into(),
            item_name: "Wire".into(),
            invntry_uom: "M".into(),
            buy_unit_msr: "M".into(),
            avg_price: dec("1"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "WIRE-1".into(),
        },
        OitmRow {
            item_code: "BOLT-1".into(),
            item_name: "Bolt".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("1"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "BOLT-1".into(),
        },
    ];
    b1.itt1 = vec![
        Itt1Row {
            father: "ASM-ALT".into(),
            code: "BOLT-1".into(),
            quantity: dec("4"),
            warehouse: "W1".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "ASM-WIRE".into(),
            code: "WIRE-1".into(),
            quantity: dec("1.5"),
            warehouse: "W1".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "ASM-WIRE".into(),
            code: "BOLT-1".into(),
            quantity: dec("4"),
            warehouse: "W1".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "ASM-USAGE".into(),
            code: "BOLT-1".into(),
            quantity: dec("3"),
            warehouse: "W1".into(),
            issue_mthd: "B".into(),
        },
    ];

    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(
        &SapLandscapeSnapshot::new("P1-11-BOM", as_of)
            .with_s4(s4)
            .with_b1(b1.clone()),
        &store,
    )
    .expect("federate BOM/routing test");

    // Verify zero cross-entity drift (STLAL=01 BMENG=1 won, 1M+500MM=1.5M, negative -2 skipped).
    assert!(
        !rep.anomalies.iter().any(|a| a.code == "BOM-CROSS-ENTITY-DRIFT"),
        "normalized BOMs must match B1 with zero drift: {:?}",
        rep.anomalies
    );
    // Negative STPO line emitted BOM-INVALID-QTY.
    assert!(rep
        .anomalies
        .iter()
        .any(|a| a.code == "BOM-INVALID-QTY" && a.record_id == "STPO:BOM-WIRE:ASM-WIRE:BOLT-1"));
    // Plant-B (DE-01) broken phantom was NOT masked by Plant-A (US-01) child BOM.
    assert!(rep
        .anomalies
        .iter()
        .any(|a| a.code == "BOM-BROKEN-PHANTOM" && a.record_id == "PHANTOM:DE-01:PH-1"));
    // Expired STKO suppressed ASM-EXP from unified graph.
    assert!(!rep
        .graph
        .boms
        .contains_key(&(CompanyCode::new("US01"), PlantId::new("US-01"), PartId::new("ASM-EXP"))));
    // Both PLNAL=01 and PLNAL=02 routings preserved under (PLNNR, PLNAL).
    assert_eq!(rep.graph.routings.len(), 2);
    assert!(rep.graph.routings.contains_key("50000100:01"));
    assert!(rep.graph.routings.contains_key("50000100:02"));

    // CSV round-trip preserves STLAN=1 and STLAN=2 and deduplicates PLPO rows (2 PLKO, 2 PLPO).
    let exported = export_to_sap_s4_csv(&rep.graph, &store).expect("export CSV");
    let mut cos = BTreeMap::new();
    cos.insert(CompanyCode::new("US01"), Currency::USD);
    cos.insert(CompanyCode::new("DE01"), Currency::EUR);
    cos.insert(CompanyCode::new("MX01"), Currency::MXN);
    let mut pls = BTreeMap::new();
    pls.insert(PlantId::new("US-01"), CompanyCode::new("US01"));
    pls.insert(PlantId::new("DE-01"), CompanyCode::new("DE01"));
    pls.insert(PlantId::new("MX-01"), CompanyCode::new("MX01"));
    let reimported = exported
        .to_extract(ErpOrigin::SapS4Hana, cos, pls)
        .expect("reimport CSV");
    assert!(reimported
        .stko
        .iter()
        .any(|h| h.matnr == "ASM-USAGE" && h.stlan == "1"));
    assert!(reimported
        .stko
        .iter()
        .any(|h| h.matnr == "ASM-USAGE" && h.stlan == "2"));
    assert_eq!(reimported.plko.len(), 2);
    assert_eq!(reimported.plpo.len(), 2, "PLPO rows must not duplicate across PLNAL counters");
    // Re-auditing reimported S/4 vs B1 must NOT show 2x doubling drift on ASM-USAGE!
    let reaudit = run_shadow_audit(
        &SapLandscapeSnapshot::new("P1-11-RE", as_of)
            .with_s4(reimported)
            .with_b1(b1),
    );
    assert!(
        !reaudit
            .anomalies
            .iter()
            .any(|a| a.code == "BOM-CROSS-ENTITY-DRIFT" && a.record_id.contains("ASM-USAGE")),
        "preserving STLAN/STLAL must prevent 2x round-trip doubling: {:?}",
        reaudit.anomalies
    );
}

#[test]
fn regression_rt4_p10_p1_12_mbew_csv_bundle_mb51_ebeln_and_doc_collision_disambiguation() {
    use bomcad_erp_core::{Actor, Qty, Unit};
    use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest};

    let as_of = d(2026, 5, 1);

    // 1. S4CsvBundle::from_extract -> to_extract preserves MBEW rows verbatim!
    let mut s4_mbew = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_mbew.mbew.push(MbewRow {
        matnr: "VALVE-MBEW".into(),
        bwkey: "US-01".into(),
        vprsv: "S".into(),
        verpr: dec("0"),
        stprs: dec("125.50"),
        peinh: dec("1"),
        lbkum: dec("8"),
        salk3: dec("1004.00"),
        waers: "USD".into(),
    });
    let bundle = S4CsvBundle::from_extract(&s4_mbew).expect("serialize bundle with MBEW");
    assert!(!bundle.mbew.is_empty(), "S4CsvBundle.mbew must be populated");
    let re = bundle
        .to_extract(
            ErpOrigin::SapS4Hana,
            s4_mbew.companies.clone(),
            s4_mbew.plant_to_company.clone(),
        )
        .expect("reparse bundle with MBEW");
    assert_eq!(re.mbew, s4_mbew.mbew);

    // 2. Two entities sharing doc_num="1001" on PO & SO + live PO GR 101 & reversal 102 in EventStore:
    //    export_to_sap_s4_csv must populate MB51.EBELN and disambiguate colliding EBELN/VBELN across companies!
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.mara = vec![
        MaraRow {
            matnr: "US-PART".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "US Part".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "MX-PART".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "MX Part".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
    ];
    s4.ekko.push(EkkoRow {
        ebeln: "1001".into(),
        bukrs: "US01".into(),
        lifnr: "V-US".into(),
        waers: "USD".into(),
        bedat: Some(as_of),
    });
    s4.ekpo.push(EkpoRow {
        ebeln: "1001".into(),
        ebelp: "00010".into(),
        matnr: "US-PART".into(),
        werks: "US-01".into(),
        menge: dec("5"),
        netpr: dec("10"),
        knttp: String::new(),
        ps_psp_pnr: String::new(),
        meins: "EA".into(),
    });
    s4.vbak.push(VbakRow {
        vbeln: "1001".into(),
        vkorg: "US-01".into(),
        kunnr: "C-US".into(),
        waerk: "USD".into(),
        bstnk: String::new(),
        audat: Some(as_of),
        vdatu: Some(as_of),
    });
    s4.vbap.push(VbapRow {
        vbeln: "1001".into(),
        posnr: "000010".into(),
        matnr: "US-PART".into(),
        werks: "US-01".into(),
        kwmeng: dec("2"),
        netwr: dec("40"),
        bstnk: String::new(),
        vrkme: "EA".into(),
    });

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm.push(OitmRow {
        item_code: "MX-PART".into(),
        item_name: "MX Part".into(),
        invntry_uom: "EA".into(),
        buy_unit_msr: "EA".into(),
        avg_price: dec("20"),
        on_hand: Decimal::ZERO,
        u_corp_matnr: "MX-PART".into(),
    });
    b1.opor.push(OporRow {
        doc_entry: 1,
        doc_num: "1001".into(),
        card_code: "V-MX".into(),
        doc_date: as_of,
        doc_due_date: Some(as_of),
        doc_cur: "MXN".into(),
        num_at_card: String::new(),
    });
    b1.por1.push(Por1Row {
        doc_entry: 1,
        line_num: 0,
        item_code: "MX-PART".into(),
        quantity: dec("7"),
        price: dec("20"),
        open_qty: dec("7"),
        whs_code: "W1".into(),
    });
    b1.ordr.push(OrdrRow {
        doc_entry: 1,
        doc_num: "1001".into(),
        card_code: "C-MX".into(),
        doc_date: as_of,
        doc_due_date: as_of,
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    });
    b1.rdr1.push(Rdr1Row {
        doc_entry: 1,
        line_num: 0,
        item_code: "MX-PART".into(),
        quantity: dec("3"),
        price: dec("50"),
        whs_code: "W1".into(),
        ship_date: Some(as_of),
        open_qty: Some(dec("3")),
    });

    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(
        &SapLandscapeSnapshot::new("P1-12-COLLIDE", as_of)
            .with_s4(s4)
            .with_b1(b1),
        &store,
    )
    .expect("federate colliding docs");

    // Post PO GR 101 + reversal via LedgerService to verify MB51.EBELN export on both 101 and 102!
    let actor = Actor::system_admin("p1-12-test");
    let policy = LedgerPolicy::default();
    let gr = LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            CompanyCode::new("US01"),
            PlantId::new("US-01"),
            "MAIN",
            "US-PART",
            Qty::new(dec("10"), Unit::Ea),
            dec("15.00"),
            as_of,
            "PO-888",
        ),
    )
    .unwrap();
    LedgerService::reverse_movement(&store, &actor, gr.stock_event_id, "shortage", as_of).unwrap();

    let exported = export_to_sap_s4_csv(&rep.graph, &store).expect("export colliding docs & MB51");
    let mut cos = BTreeMap::new();
    cos.insert(CompanyCode::new("US01"), Currency::USD);
    cos.insert(CompanyCode::new("MX01"), Currency::MXN);
    let mut pls = BTreeMap::new();
    pls.insert(PlantId::new("US-01"), CompanyCode::new("US01"));
    pls.insert(PlantId::new("MX-01"), CompanyCode::new("MX01"));
    let reimp = exported.to_extract(ErpOrigin::SapS4Hana, cos, pls).unwrap();

    // MB51 must populate EBELN="PO-888" on BOTH the 101 receipt and the 102 reversal.
    assert!(reimp
        .mb51
        .iter()
        .any(|m| m.bwart == "101" && m.ebeln == "PO-888"));
    assert!(reimp
        .mb51
        .iter()
        .any(|m| m.bwart == "102" && m.ebeln == "PO-888"));

    // Colliding PO "1001" and SO "1001" must have distinct exported EBELN/VBELN per entity!
    assert_eq!(reimp.ekko.len(), 2);
    assert_ne!(reimp.ekko[0].ebeln, reimp.ekko[1].ebeln);
    assert_eq!(reimp.vbak.len(), 2);
    assert_ne!(reimp.vbak[0].vbeln, reimp.vbak[1].vbeln);

    // Re-federating the exported extract must keep each order's 1 line cleanly separated (never merged to 2 lines).
    let re_rep = federate_and_audit(
        &SapLandscapeSnapshot::new("P1-12-RE", as_of).with_s4(reimp),
        &InMemoryEventStore::new(),
    )
    .unwrap();
    assert_eq!(re_rep.graph.purchase_orders.len(), 2);
    assert!(re_rep.graph.purchase_orders.iter().all(|po| po.lines.len() == 1));
    assert_eq!(re_rep.graph.sales_orders.len(), 2);
    assert!(re_rep.graph.sales_orders.iter().all(|so| so.lines.len() == 1));
}

#[test]
fn regression_rt4_p10_p1_13_grir_mr8m_reversals_foc_511_and_mr21_revaluations() {
    use bomcad_erp_core::{Actor, Qty, Unit};
    use bomcad_ledger::{
        InventoryClass, LedgerPolicy, LedgerService, MovementRequest,
        StandardCostRevaluationCommand, ValuationMethod,
    };
    use bomcad_sap_bridge::{
        run_shadow_audit, AvcMigrationReport, CanonicalPart, FederatedEntity, FederationStats,
        UnifiedEntityGraph,
    };
    use std::collections::BTreeSet;

    let as_of = d(2026, 5, 10);

    // 1. MR8M invoice reversal: GR 101 ($1000 Cr 2110) + MIRO ($1000 Dr 2110) + MR8M ($1000 Cr 2110) ->
    //    net GR/IR liability == $1,000 == net PO GR $1,000 -> ZERO INV-GRIR-BREAK!
    let mut s4_mr8m = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_mr8m.mard.push(MardRow {
        matnr: "P1".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        labst: dec("10"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    s4_mr8m.mb51.push(Mb51Row {
        mblnr: "4901".into(),
        bwart: "101".into(),
        matnr: "P1".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        menge: dec("10"),
        dmbtr: dec("1000.00"),
        waers: "USD".into(),
        budat: as_of,
        meins: "EA".into(),
        shkzg: "S".into(),
        ebeln: "PO-1".into(),
        aufnr: String::new(),
    });
    s4_mr8m.acdoca = vec![
        // GR 101: Dr 1300 1000, Cr 2110 -1000
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "GR-1".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("1000"),
            rtcur: "USD".into(),
            hsl: dec("1000"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "GR-1".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-1000"),
            rtcur: "USD".into(),
            hsl: dec("-1000"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR/IR".into(),
        },
        // MIRO invoice: Dr 2110 +1000, Cr 2000 -1000
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "MIRO-1".into(),
            docln: "000001".into(),
            racct: "2110".into(),
            tsl: dec("1000"),
            rtcur: "USD".into(),
            hsl: dec("1000"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "MIRO".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "MIRO-1".into(),
            docln: "000002".into(),
            racct: "2000".into(),
            tsl: dec("-1000"),
            rtcur: "USD".into(),
            hsl: dec("-1000"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "AP".into(),
        },
        // MR8M reversal: Dr 2000 +1000, Cr 2110 -1000
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "MR8M-1".into(),
            docln: "000001".into(),
            racct: "2000".into(),
            tsl: dec("1000"),
            rtcur: "USD".into(),
            hsl: dec("1000"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "MR8M".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "MR8M-1".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-1000"),
            rtcur: "USD".into(),
            hsl: dec("-1000"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "MR8M GR/IR".into(),
        },
    ];
    let mr8m_rep = run_shadow_audit(&SapLandscapeSnapshot::new("P1-13-MR8M", as_of).with_s4(s4_mr8m));
    assert!(
        mr8m_rep.anomalies.is_empty(),
        "MR8M invoice reversal must produce 0 INV-GRIR-BREAK anomalies: {:?}",
        mr8m_rep.anomalies
    );

    // 2. 511 FOC receipt (DMBTR=0) + MR21 positive & negative revaluations (MENGE=0, blank SHKZG with negative DMBTR):
    //    10 EA @ $100 ($1,000) + 10 EA FOC ($0) + MR21 +$50 + MR21 -$20 (blank SHKZG) -> 20 EA = $1,030 ($51.50/EA).
    let neg_mr21 = Mb51Row {
        mblnr: "4904".into(),
        bwart: "MR21".into(),
        matnr: "FOC-PART".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        menge: Decimal::ZERO,
        dmbtr: dec("-20.00"),
        waers: "USD".into(),
        budat: as_of,
        meins: "EA".into(),
        shkzg: String::new(),
        ebeln: String::new(),
        aufnr: String::new(),
    };
    assert_eq!(neg_mr21.direction_sign(), -1, "negative DMBTR with blank SHKZG and MENGE=0 must be -1");

    let mut s4_val = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_val.mard.push(MardRow {
        matnr: "FOC-PART".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        labst: dec("20"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    s4_val.mb51 = vec![
        Mb51Row {
            mblnr: "4901".into(),
            bwart: "101".into(),
            matnr: "FOC-PART".into(),
            werks: "US-01".into(),
            lgort: "MAIN".into(),
            menge: dec("10"),
            dmbtr: dec("1000.00"),
            waers: "USD".into(),
            budat: as_of,
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: "PO-1".into(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "4902".into(),
            bwart: "511".into(),
            matnr: "FOC-PART".into(),
            werks: "US-01".into(),
            lgort: "MAIN".into(),
            menge: dec("10"),
            dmbtr: Decimal::ZERO,
            waers: "USD".into(),
            budat: as_of,
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "4903".into(),
            bwart: "MR21".into(),
            matnr: "FOC-PART".into(),
            werks: "US-01".into(),
            lgort: "MAIN".into(),
            menge: Decimal::ZERO,
            dmbtr: dec("50.00"),
            waers: "USD".into(),
            budat: as_of,
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        neg_mr21,
    ];
    s4_val.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-1".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("1000.00"),
            rtcur: "USD".into(),
            hsl: dec("1000.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-1".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-1000.00"),
            rtcur: "USD".into(),
            hsl: dec("-1000.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR/IR".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-2".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("30.00"),
            rtcur: "USD".into(),
            hsl: dec("30.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Net MR21".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-2".into(),
            docln: "000002".into(),
            racct: "5400".into(),
            tsl: dec("-30.00"),
            rtcur: "USD".into(),
            hsl: dec("-30.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Reval offset".into(),
        },
    ];
    let val_store = InMemoryEventStore::new();
    let val_rep = federate_and_audit(
        &SapLandscapeSnapshot::new("P1-13-FOC-MR21", as_of).with_s4(s4_val),
        &val_store,
    )
    .expect("federate 511 FOC & MR21");
    assert!(
        val_rep.anomalies.is_empty(),
        "511 FOC + MR21 must reconcile subledger ($1,030) to GL ($1,030) with 0 anomalies: {:?}",
        val_rep.anomalies
    );
    assert_eq!(val_rep.graph.stock_balances[0].unit_cost, dec("51.5"));

    // 3. Live MR21 round-trip via LedgerService::revalue_standard_cost -> export_to_sap_s4_csv -> re-audit!
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("mr21-rt");
    let us01 = CompanyCode::new("US01");
    let us_p = PlantId::new("US-01");
    let policy = LedgerPolicy {
        default_valuation: ValuationMethod::StandardCost {
            standard_unit_cost: dec("100.00"),
        },
        ..LedgerPolicy::default()
    };
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            us01.clone(),
            us_p.clone(),
            "MAIN",
            "STD-PART",
            Qty::new(dec("10"), Unit::Ea),
            dec("100.00"),
            d(2026, 5, 1),
            "PO-STD-1",
        ),
    )
    .unwrap();
    LedgerService::revalue_standard_cost(
        &store,
        &actor,
        &policy,
        StandardCostRevaluationCommand {
            company: us01.clone(),
            part_id: PartId::new("STD-PART"),
            posting_date: d(2026, 5, 2),
            new_standard_cost: dec("105.00"),
            reference: "MR21-UP".into(),
            variance_account: None,
            cost_center: None,
            wbs_id: None,
        },
    )
    .unwrap();
    let mut entities = BTreeMap::new();
    entities.insert(
        us01.clone(),
        FederatedEntity {
            company_code: us01.clone(),
            origin: ErpOrigin::SapS4Hana,
            functional_currency: Currency::USD,
            plants: BTreeSet::from([us_p.clone()]),
        },
    );
    let mut parts = BTreeMap::new();
    parts.insert(
        PartId::new("STD-PART"),
        CanonicalPart {
            part_id: PartId::new("STD-PART"),
            description: "Std Part".into(),
            material_type: "ROH".into(),
            base_unit: Unit::Ea,
            inventory_class: InventoryClass::Raw,
            gross_weight: dec("1"),
            weight_unit: "KG".into(),
            regional_aliases: BTreeMap::new(),
        },
    );
    let graph = UnifiedEntityGraph {
        snapshot_id: "P1-13-RT".into(),
        as_of_date: as_of,
        entities,
        parts,
        sku_crosswalk: BTreeMap::new(),
        plant_mrp: vec![],
        boms: BTreeMap::new(),
        routings: BTreeMap::new(),
        stock_balances: vec![],
        purchase_orders: vec![],
        sales_orders: vec![],
        production_orders: vec![],
        intercompany_links: vec![],
        variant_tables: vec![],
        variant_deps: vec![],
        avc_migration: AvcMigrationReport::default(),
        federation_stats: FederationStats::default(),
    };
    let exported = export_to_sap_s4_csv(&graph, &store).expect("export MR21 CSV");
    let mut cos = BTreeMap::new();
    cos.insert(us01.clone(), Currency::USD);
    let mut pls = BTreeMap::new();
    pls.insert(us_p, us01);
    let reimp = exported.to_extract(ErpOrigin::SapS4Hana, cos, pls).unwrap();
    let rt_audit = run_shadow_audit(&SapLandscapeSnapshot::new("P1-13-RT-AUD", as_of).with_s4(reimp));
    assert!(
        rt_audit.anomalies.is_empty(),
        "MR21 revaluation CSV round-trip must produce 0 anomalies: {:?}",
        rt_audit.anomalies
    );
}

#[test]
fn regression_rt4_p10_p1_14_ic_duplicate_pos_jpy_fx_rounding_non_iso_and_vbap_bstnk() {
    let as_of = d(2026, 5, 1);

    // Build S/4 with 4 IC SOs:
    //  - SO-DUP (matched twice by PO-1 and PO-2 -> IC-DUPLICATE-COUNTERPARTY!)
    //  - SO-JPY (10 EA @ 150.45 JPY/EA = 1504.50 JPY vs B1 $1.00 USD @ 150.45 JPY/USD -> 0 price mismatch!)
    //  - SO-NONISO (non-ISO "US$" @ 120 vs B1 "US$" @ 100 -> IC-PRICE-MISMATCH!)
    //  - SO-NOFX (USD vs B1 CAD with no CAD/USD rate -> FX-MISSING-RATE!)
    //  - SO-LINE-BSTNK (blank VBAK.BSTNK, populated VBAP.BSTNK="B1-LINE-PO" -> matched in intercompany_links!)
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("JP01", Currency::JPY)
        .with_plant("US-01", "US01")
        .with_plant("JP-01", "JP01")
        .with_customer_entity("IC-MX01", "MX01");
    s4.mara.push(MaraRow {
        matnr: "ITEM-1".into(),
        mtart: "ROH".into(),
        meins: "EA".into(),
        maktx: "Item 1".into(),
        brgew: dec("1"),
        gewei: "KG".into(),
    });
    s4.vbak = vec![
        VbakRow {
            vbeln: "SO-DUP".into(),
            vkorg: "US-01".into(),
            kunnr: "IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: "PO-DUP-1".into(),
            audat: Some(as_of),
            vdatu: Some(as_of),
        },
        VbakRow {
            vbeln: "SO-JPY".into(),
            vkorg: "JP-01".into(),
            kunnr: "IC-MX01".into(),
            waerk: "JPY".into(),
            bstnk: "PO-JPY".into(),
            audat: Some(as_of),
            vdatu: Some(as_of),
        },
        VbakRow {
            vbeln: "SO-NONISO".into(),
            vkorg: "US-01".into(),
            kunnr: "IC-MX01".into(),
            waerk: "US$".into(),
            bstnk: "PO-NONISO".into(),
            audat: Some(as_of),
            vdatu: Some(as_of),
        },
        VbakRow {
            vbeln: "SO-NOFX".into(),
            vkorg: "US-01".into(),
            kunnr: "IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: "PO-NOFX".into(),
            audat: Some(as_of),
            vdatu: Some(as_of),
        },
        VbakRow {
            vbeln: "SO-LINE-BSTNK".into(),
            vkorg: "US-01".into(),
            kunnr: "IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: String::new(),
            audat: Some(as_of),
            vdatu: Some(as_of),
        },
    ];
    s4.vbap = vec![
        VbapRow {
            vbeln: "SO-DUP".into(),
            posnr: "000010".into(),
            matnr: "ITEM-1".into(),
            werks: "US-01".into(),
            kwmeng: dec("10"),
            netwr: dec("1000.00"),
            bstnk: String::new(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "SO-JPY".into(),
            posnr: "000010".into(),
            matnr: "ITEM-1".into(),
            werks: "JP-01".into(),
            kwmeng: dec("10"),
            netwr: dec("1504.50"),
            bstnk: String::new(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "SO-NONISO".into(),
            posnr: "000010".into(),
            matnr: "ITEM-1".into(),
            werks: "US-01".into(),
            kwmeng: dec("5"),
            netwr: dec("600.00"),
            bstnk: String::new(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "SO-NOFX".into(),
            posnr: "000010".into(),
            matnr: "ITEM-1".into(),
            werks: "US-01".into(),
            kwmeng: dec("5"),
            netwr: dec("500.00"),
            bstnk: String::new(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "SO-LINE-BSTNK".into(),
            posnr: "000010".into(),
            matnr: "ITEM-1".into(),
            werks: "US-01".into(),
            kwmeng: dec("2"),
            netwr: dec("200.00"),
            bstnk: "B1-LINE-PO".into(),
            vrkme: "EA".into(),
        },
    ];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.ocrd = vec![
        OcrdRow {
            card_code: "V-US01".into(),
            card_name: "US".into(),
            card_type: "S".into(),
            lic_trad_num: String::new(),
            currency: "USD".into(),
            u_intercompany_code: "US01".into(),
        },
        OcrdRow {
            card_code: "V-JP01".into(),
            card_name: "JP".into(),
            card_type: "S".into(),
            lic_trad_num: String::new(),
            currency: "JPY".into(),
            u_intercompany_code: "JP01".into(),
        },
    ];
    b1.opor = vec![
        OporRow {
            doc_entry: 1,
            doc_num: "PO-DUP-1".into(),
            card_code: "V-US01".into(),
            doc_date: as_of,
            doc_due_date: Some(as_of),
            doc_cur: "USD".into(),
            num_at_card: "SO-DUP".into(),
        },
        OporRow {
            doc_entry: 2,
            doc_num: "PO-DUP-2".into(),
            card_code: "V-US01".into(),
            doc_date: as_of,
            doc_due_date: Some(as_of),
            doc_cur: "USD".into(),
            num_at_card: "SO-DUP".into(),
        },
        OporRow {
            doc_entry: 3,
            doc_num: "PO-JPY".into(),
            card_code: "V-JP01".into(),
            doc_date: as_of,
            doc_due_date: Some(as_of),
            doc_cur: "USD".into(),
            num_at_card: "SO-JPY".into(),
        },
        OporRow {
            doc_entry: 4,
            doc_num: "PO-NONISO".into(),
            card_code: "V-US01".into(),
            doc_date: as_of,
            doc_due_date: Some(as_of),
            doc_cur: "US$".into(),
            num_at_card: "SO-NONISO".into(),
        },
        OporRow {
            doc_entry: 5,
            doc_num: "PO-NOFX".into(),
            card_code: "V-US01".into(),
            doc_date: as_of,
            doc_due_date: Some(as_of),
            doc_cur: "CAD".into(),
            num_at_card: "SO-NOFX".into(),
        },
        OporRow {
            doc_entry: 6,
            doc_num: "B1-LINE-PO".into(),
            card_code: "V-US01".into(),
            doc_date: as_of,
            doc_due_date: Some(as_of),
            doc_cur: "USD".into(),
            num_at_card: String::new(),
        },
    ];
    b1.por1 = vec![
        Por1Row {
            doc_entry: 1,
            line_num: 0,
            item_code: "ITEM-1".into(),
            quantity: dec("10"),
            price: dec("100.00"),
            open_qty: dec("10"),
            whs_code: "W1".into(),
        },
        Por1Row {
            doc_entry: 2,
            line_num: 0,
            item_code: "ITEM-1".into(),
            quantity: dec("10"),
            price: dec("100.00"),
            open_qty: dec("10"),
            whs_code: "W1".into(),
        },
        Por1Row {
            doc_entry: 3,
            line_num: 0,
            item_code: "ITEM-1".into(),
            quantity: dec("10"),
            price: dec("1.00"),
            open_qty: dec("10"),
            whs_code: "W1".into(),
        },
        Por1Row {
            doc_entry: 4,
            line_num: 0,
            item_code: "ITEM-1".into(),
            quantity: dec("5"),
            price: dec("100.00"),
            open_qty: dec("5"),
            whs_code: "W1".into(),
        },
        Por1Row {
            doc_entry: 5,
            line_num: 0,
            item_code: "ITEM-1".into(),
            quantity: dec("5"),
            price: dec("100.00"),
            open_qty: dec("5"),
            whs_code: "W1".into(),
        },
        Por1Row {
            doc_entry: 6,
            line_num: 0,
            item_code: "ITEM-1".into(),
            quantity: dec("2"),
            price: dec("100.00"),
            open_qty: dec("2"),
            whs_code: "W1".into(),
        },
    ];

    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::JPY, dec("150.45"), as_of, "BOJ")
        .unwrap();
    fx.add_rate(Currency::USD, Currency::MXN, dec("20.00"), as_of, "BANXICO")
        .unwrap();

    let rep = federate_and_audit(
        &SapLandscapeSnapshot::new("P1-14-IC", as_of)
            .with_s4(s4)
            .with_b1(b1)
            .with_fx_table(fx),
        &InMemoryEventStore::new(),
    )
    .expect("federate IC test");

    // 1. Duplicate B1 PO-DUP-2 claiming already-matched SO-DUP emits Critical IC-DUPLICATE-COUNTERPARTY.
    assert!(rep.anomalies.iter().any(|a| {
        a.code == "IC-DUPLICATE-COUNTERPARTY"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "OPOR:MX01:PO-DUP-2->VBAK:US01:SO-DUP"
    }));
    // 2. USD $1.00 @ 150.45 JPY/USD vs 150.45 JPY must NOT emit false IC-PRICE-MISMATCH!
    assert!(
        !rep.anomalies
            .iter()
            .any(|a| a.code == "IC-PRICE-MISMATCH" && a.record_id.contains("PO-JPY")),
        "JPY unit price must not truncate to 0dp: {:?}",
        rep.anomalies
    );
    // 3. Non-ISO "US$" price mismatch (100 vs 120) MUST emit IC-PRICE-MISMATCH!
    assert!(rep
        .anomalies
        .iter()
        .any(|a| a.code == "IC-PRICE-MISMATCH" && a.record_id.contains("PO-NONISO")));
    // 4. Missing CAD->USD FX rate MUST emit FX-MISSING-RATE!
    assert!(rep
        .anomalies
        .iter()
        .any(|a| a.code == "FX-MISSING-RATE" && a.record_id.contains("PO-NOFX")));
    // 5. Line-level VBAP.BSTNK="B1-LINE-PO" MUST match in graph.intercompany_links!
    assert!(rep.graph.intercompany_links.iter().any(|l| {
        l.buyer_po_num == "B1-LINE-PO"
            && l.seller_so_num.as_deref() == Some("SO-LINE-BSTNK")
            && l.matched
    }));
}

#[test]
fn regression_rt4_p10_p1_15_multi_s4_extract_pure_s4_safety_stock_and_atp_donor_balance() {
    use bomcad_sap_bridge::run_shadow_audit;

    let as_of = d(2026, 5, 1);

    // 1. Pure S/4 snapshot (no B1 extracts) with MARC.EISBE = -100 MUST emit MD-NEGATIVE-SAFETY-STOCK!
    let mut s4_pure = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_pure.marc.push(MarcRow {
        matnr: "P-NEG-SS".into(),
        werks: "US-01".into(),
        dismm: "PD".into(),
        plifz: 5,
        eisbe: dec("-100"),
        beskz: "F".into(),
        sobsl: String::new(),
    });
    let pure_rep = run_shadow_audit(&SapLandscapeSnapshot::new("P1-15-PURE", as_of).with_s4(s4_pure));
    assert!(pure_rep.anomalies.iter().any(|a| {
        a.code == "MD-NEGATIVE-SAFETY-STOCK"
            && a.category == AnomalyCategory::DirtyMasterData
            && a.record_id == "MARC:US-01:P-NEG-SS"
    }));

    // 2. Multi-order ATP rescue from same donor slot:
    //    - Donor LABST=50, EISBE=10, protect_donor_safety_stock=false.
    //    - Order 1 needs 45 (Pass 1 takes 40 + Pass 2 takes 5 -> coalesced to 1 leg of 45, donor_before=50).
    //    - Order 2 needs 5 -> donor_before MUST be live remaining 5 (NOT stale 50)!
    let mut s4_atp = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4_atp.mard.push(MardRow {
        matnr: "P-ATP".into(),
        werks: "US-01".into(),
        lgort: "FG01".into(),
        labst: dec("50"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    s4_atp.marc.push(MarcRow {
        matnr: "P-ATP".into(),
        werks: "US-01".into(),
        dismm: "PD".into(),
        plifz: 3,
        eisbe: dec("10"),
        beskz: "E".into(),
        sobsl: String::new(),
    });
    let mut b1_atp = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1_atp.ordr = vec![
        OrdrRow {
            doc_entry: 1,
            doc_num: "SO-1".into(),
            card_code: "C1".into(),
            doc_date: as_of,
            doc_due_date: d(2026, 5, 5),
            doc_cur: "MXN".into(),
            doc_status: "O".into(),
        },
        OrdrRow {
            doc_entry: 2,
            doc_num: "SO-2".into(),
            card_code: "C2".into(),
            doc_date: as_of,
            doc_due_date: d(2026, 5, 6),
            doc_cur: "MXN".into(),
            doc_status: "O".into(),
        },
    ];
    b1_atp.rdr1 = vec![
        Rdr1Row {
            doc_entry: 1,
            line_num: 0,
            item_code: "P-ATP".into(),
            quantity: dec("45"),
            price: dec("100"),
            whs_code: "W1".into(),
            ship_date: Some(d(2026, 5, 5)),
            open_qty: Some(dec("45")),
        },
        Rdr1Row {
            doc_entry: 2,
            line_num: 0,
            item_code: "P-ATP".into(),
            quantity: dec("5"),
            price: dec("100"),
            whs_code: "W1".into(),
            ship_date: Some(d(2026, 5, 6)),
            open_qty: Some(dec("5")),
        },
    ];
    let mut cfg = AuditConfig::default();
    cfg.protect_donor_safety_stock = false;
    let atp_rep = run_shadow_audit(
        &SapLandscapeSnapshot::new("P1-15-ATP", as_of)
            .with_s4(s4_atp)
            .with_b1(b1_atp)
            .with_config(cfg),
    );
    assert_eq!(atp_rep.rescue_plans.len(), 2);
    assert_eq!(atp_rep.rescue_plans[0].b1_doc_num, "SO-1");
    assert_eq!(
        atp_rep.rescue_plans[0].legs.len(),
        1,
        "Pass 1 + Pass 2 legs from same donor must coalesce into 1 leg"
    );
    assert_eq!(atp_rep.rescue_plans[0].legs[0].transfer_qty, dec("45"));
    assert_eq!(atp_rep.rescue_plans[0].legs[0].donor_unrestricted_before, dec("50"));
    assert_eq!(atp_rep.rescue_plans[1].b1_doc_num, "SO-2");
    assert_eq!(atp_rep.rescue_plans[1].legs[0].transfer_qty, dec("5"));
    assert_eq!(
        atp_rep.rescue_plans[1].legs[0].donor_unrestricted_before,
        dec("5"),
        "second order must report live remaining donor balance (5), not stale initial (50)"
    );

    // 3. Split S4Extracts for one company:
    //    Extract 1 has company US01, plant US-01, MARA, ACDOCA; Extract 2 has STPO (wrong UoM KG vs EA), MARD, MB51.
    let mut ext1 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    ext1.mara = vec![
        MaraRow {
            matnr: "ASM-SPLIT".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "Asm".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "COMP-SPLIT".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "Comp".into(),
            brgew: dec("1"),
            gewei: "KG".into(),
        },
    ];
    ext1.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-SP".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("1000.00"),
            rtcur: "USD".into(),
            hsl: dec("1000.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-SP".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-1000.00"),
            rtcur: "USD".into(),
            hsl: dec("-1000.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR/IR".into(),
        },
    ];

    let mut ext2 = S4Extract::new(ErpOrigin::SapS4Hana);
    ext2.stpo.push(StpoRow {
        stlnr: "BOM-SP".into(),
        matnr: "ASM-SPLIT".into(),
        idnrk: "COMP-SPLIT".into(),
        menge: dec("2"),
        meins: "KG".into(), // Mass vs MARA EA Count -> MD-UOM-DIM-MISMATCH across split extracts!
        dumps: String::new(),
        datuv: None,
        datub: None,
        posnr: "0010".into(),
        werks: "US-01".into(),
    });
    ext2.mard.push(MardRow {
        matnr: "COMP-SPLIT".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        labst: dec("10"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    });
    ext2.mb51.push(Mb51Row {
        mblnr: "4901".into(),
        bwart: "101".into(),
        matnr: "COMP-SPLIT".into(),
        werks: "US-01".into(),
        lgort: "MAIN".into(),
        menge: dec("10"),
        dmbtr: dec("1000.00"),
        waers: "USD".into(),
        budat: as_of,
        meins: "EA".into(),
        shkzg: "S".into(),
        ebeln: "PO-SP".into(),
        aufnr: String::new(),
    });

    let split_rep = run_shadow_audit(
        &SapLandscapeSnapshot::new("P1-15-SPLIT", as_of)
            .with_s4(ext1)
            .with_s4(ext2),
    );
    assert!(
        split_rep
            .anomalies
            .iter()
            .any(|a| a.code == "MD-UOM-DIM-MISMATCH" && a.record_id == "STPO:BOM-SP:ASM-SPLIT:COMP-SPLIT"),
        "Detector 1 must validate STPO against MARA across split S4Extracts: {:?}",
        split_rep.anomalies
    );
    assert!(
        !split_rep
            .anomalies
            .iter()
            .any(|a| a.category == AnomalyCategory::GrIrAndInventoryGlBreak),
        "Detector 5 must reconcile ACDOCA/MARD/MB51 across split S4Extracts with 0 GL/GR-IR breaks: {:?}",
        split_rep.anomalies
    );
}

#[test]
fn regression_rt4_p10_p1_16_csv_bom_strict_columns_double_minus_blank_gl_and_signed_oige() {
    use bomcad_erp_core::AccountCode;
    use bomcad_sap_bridge::{map_sap_account_code, SapBridgeError};

    let as_of = d(2026, 5, 1);

    // 1. UTF-8 BOM prefixed CSV & JSON parse cleanly!
    let bom_csv = "\u{feff}MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\nP1,ROH,EA,Part 1,2.5,KG\n";
    let mara_rows = S4Extract::parse_mara_csv(bom_csv).expect("UTF-8 BOM CSV must parse");
    assert_eq!(mara_rows.len(), 1);
    assert_eq!(mara_rows[0].matnr, "P1");

    let bom_json = "\u{feff}[{\"MATNR\":\"P2\",\"MTART\":\"ROH\",\"MEINS\":\"EA\",\"MAKTX\":\"Part 2\",\"BRGEW\":\"1\",\"GEWEI\":\"KG\"}]";
    let mara_json = S4Extract::parse_table_json::<MaraRow>(bom_json).expect("UTF-8 BOM JSON must parse");
    assert_eq!(mara_json.len(), 1);
    assert_eq!(mara_json[0].matnr, "P2");

    // 2. Strict CSV column counts (.flexible(false)): extra unquoted comma or truncated row MUST error!
    let bad_extra_col = "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\nP1,ROH,EA,Bolt, M8,1.0,KG\n";
    assert!(
        matches!(S4Extract::parse_mara_csv(bad_extra_col), Err(SapBridgeError::Csv(_))),
        "extra unquoted comma must return Csv error instead of silently shifting columns"
    );
    let bad_short_row = "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\nP1,ROH,EA\n";
    assert!(
        matches!(S4Extract::parse_mara_csv(bad_short_row), Err(SapBridgeError::Csv(_))),
        "missing trailing columns must return Csv error instead of silently defaulting"
    );

    // 3. Double-minus ("-125.00-") and "+125.00-" rejected; valid SAP trailing minus ("125.00-") parses to -125.00.
    let double_minus_csv = "MBLNR,BWART,MATNR,WERKS,LGORT,MENGE,DMBTR,WAERS,BUDAT,MEINS,SHKZG,EBELN,AUFNR\n\
                            4901,261,P1,US-01,MAIN,1,-125.00-,USD,20260501,EA,H,,\n";
    assert!(
        S4Extract::parse_mb51_csv(double_minus_csv).is_err(),
        "double-minus '-125.00-' must be rejected instead of flipping sign to +125.00"
    );
    let plus_minus_csv = "MBLNR,BWART,MATNR,WERKS,LGORT,MENGE,DMBTR,WAERS,BUDAT,MEINS,SHKZG,EBELN,AUFNR\n\
                          4901,261,P1,US-01,MAIN,1,+125.00-,USD,20260501,EA,H,,\n";
    assert!(S4Extract::parse_mb51_csv(plus_minus_csv).is_err());
    let valid_trailing_minus_csv = "MBLNR,BWART,MATNR,WERKS,LGORT,MENGE,DMBTR,WAERS,BUDAT,MEINS,SHKZG,EBELN,AUFNR\n\
                                    4901,261,P1,US-01,MAIN,1,125.00-,USD,20260501,EA,H,,\n";
    let parsed_mb51 = S4Extract::parse_mb51_csv(valid_trailing_minus_csv).expect("valid SAP trailing minus");
    assert_eq!(parsed_mb51[0].dmbtr, dec("-125.00"));

    // 4. Blank ACDOCA.RACCT & JDT1.Account map to "" (not "0"), emit Critical GL-BLANK-ACCOUNT, and quarantine!
    assert_eq!(map_sap_account_code("   ", &BTreeMap::new()), AccountCode::new(""));
    assert_eq!(map_sap_account_code("000000", &BTreeMap::new()), AccountCode::new("0"));

    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-BLANK".into(),
            docln: "000001".into(),
            racct: "   ".into(),
            tsl: dec("100.00"),
            rtcur: "USD".into(),
            hsl: dec("100.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Blank RACCT".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "DOC-BLANK".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-100.00"),
            rtcur: "USD".into(),
            hsl: dec("-100.00"),
            rhcur: "USD".into(),
            budat: as_of,
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Offset".into(),
        },
    ];

    // 5. Signed negative B1 OIGE (Quantity=-10) decreases stock (30 - |-10| = 20 == OITW 20, 0 break!),
    //    negative OIGN emits INV-INVALID-MOVEMENT-QTY, and blank JDT1.Account emits GL-BLANK-ACCOUNT & quarantines!
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitw.push(OitwRow {
        item_code: "ITEM-GI".into(),
        whs_code: "W1".into(),
        on_hand: dec("20"),
        is_commited: Decimal::ZERO,
        on_order: Decimal::ZERO,
        avg_price: dec("10"),
    });
    b1.oign = vec![
        OignRow {
            doc_entry: 1,
            doc_num: "GR-1".into(),
            doc_date: as_of,
            item_code: "ITEM-GI".into(),
            whs_code: "W1".into(),
            quantity: dec("30"),
            price: dec("10"),
            currency: "MXN".into(),
            comments: String::new(),
        },
        OignRow {
            doc_entry: 2,
            doc_num: "GR-NEG".into(),
            doc_date: as_of,
            item_code: "ITEM-GI".into(),
            whs_code: "W1".into(),
            quantity: dec("-5"),
            price: dec("10"),
            currency: "MXN".into(),
            comments: String::new(),
        },
    ];
    b1.oige.push(OigeRow {
        doc_entry: 1,
        doc_num: "GI-NEG".into(),
        doc_date: as_of,
        item_code: "ITEM-GI".into(),
        whs_code: "W1".into(),
        quantity: dec("-10"), // Signed negative export: must subtract 10, NOT add 10!
        price: dec("10"),
        currency: "MXN".into(),
        comments: String::new(),
    });
    b1.ojdt.push(OjdtRow {
        trans_id: 50,
        ref_date: as_of,
        memo: "Blank JDT1".into(),
        base_ref: "50".into(),
    });
    b1.jdt1 = vec![
        Jdt1Row {
            trans_id: 50,
            line_id: 0,
            account: String::new(),
            debit: dec("200.00"),
            credit: Decimal::ZERO,
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: String::new(),
        },
        Jdt1Row {
            trans_id: 50,
            line_id: 1,
            account: "3000".into(),
            debit: Decimal::ZERO,
            credit: dec("200.00"),
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: String::new(),
        },
    ];

    let store = InMemoryEventStore::new();
    let rep = federate_and_audit(
        &SapLandscapeSnapshot::new("P1-16-PARSE", as_of)
            .with_s4(s4)
            .with_b1(b1),
        &store,
    )
    .expect("federate blank GL & signed OIGE");

    assert!(rep.anomalies.iter().any(|a| {
        a.code == "GL-BLANK-ACCOUNT"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "ACDOCA-ACCT:US01:2026:DOC-BLANK"
    }));
    assert!(rep.anomalies.iter().any(|a| {
        a.code == "GL-BLANK-ACCOUNT"
            && a.severity == AnomalySeverity::Critical
            && a.record_id == "OJDT-ACCT:MX01:50"
    }));
    assert_eq!(rep.graph.federation_stats.journal_entries_posted, 0);
    assert_eq!(rep.graph.federation_stats.journal_entries_quarantined, 2);

    // Signed negative OIGE (-10) subtracted cleanly from OIGN (+30) -> net 20 == OITW 20 (NO movement break!).
    assert!(
        !rep.anomalies.iter().any(|a| a.code == "INV-MOVEMENT-BALANCE-BREAK"),
        "signed negative OIGE (-10) must decrease stock to 20 matching OITW: {:?}",
        rep.anomalies
    );
    assert!(rep
        .anomalies
        .iter()
        .any(|a| a.code == "INV-INVALID-MOVEMENT-QTY" && a.record_id == "OIGN-QTY:MX01:GR-NEG:ITEM-GI"));
}
