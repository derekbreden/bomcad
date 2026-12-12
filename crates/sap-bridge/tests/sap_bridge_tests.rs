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
