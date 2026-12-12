use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use bomcad_erp_core::{Currency, ErpOrigin, FxTable, InMemoryEventStore, PartId, PlantId};
use bomcad_sap_bridge::{
    AcdocaRow, AfkoRow, AnomalyCategory, B1CsvBundle, B1Extract, EkkoRow, EkpoRow,
    FederationAuditReport, Itt1Row, Jdt1Row, MaraRow, MarcRow, MardRow, Mb51Row, OcrdRow, OigeRow,
    OignRow, OitmRow, OittRow, OitwRow, OjdtRow, OporRow, OrdrRow, PlkoRow, PlpoRow, Por1Row,
    Rdr1Row, S4CsvBundle, S4Extract, SapLandscapeSnapshot, StkoRow, StpoRow, VariantDep,
    VariantTableRow, VbakRow, VbapRow, federate_and_audit,
};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date literal")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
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

fn make_drift_cad_scene() -> Scene {
    // US-01 S/4 BOM for VT-MCR-600-ATEX expects:
    //   VT-MOTOR-IEC100 (1), VT-DRUM-600 (1), VT-SLIPRING-8P (2), VT-BOLT-M10 (6 via phantom)
    // CAD Scene intentionally exhibits CAD <-> ERP drift:
    //   - VT-BOLT-M10 count is 4 instead of 6
    //   - Missing VT-SLIPRING-8P
    //   - Extra unaccounted solid CAD-GHOST-SHIELD
    let solid_names = [
        "VT-MOTOR-IEC100",
        "VT-DRUM-600",
        "VT-BOLT-M10/1",
        "VT-BOLT-M10/2",
        "VT-BOLT-M10/3",
        "VT-BOLT-M10/4",
        "CAD-GHOST-SHIELD",
    ];
    Scene {
        digest: "sha256-vt-mcr-600-atex-sap-shadow-rev-a".to_string(),
        format: Format::Step,
        units: Units::Millimetre,
        up: Up::Z,
        solids: solid_names.iter().map(|n| make_box_solid(n)).collect(),
        meta: serde_json::json!({"generator": "bomcad-volttrack-sim", "assembly": "VT-MCR-600-ATEX"}),
    }
}

/// Generates realistic VoltTrack Motion Systems SAP S/4HANA (`US01`/`DE01`) and SAP Business One
/// (`MX01`) CSV extracts containing all 6 enterprise anomaly categories, writes them to
/// `<out_dir>/sap/s4/*.csv` and `<out_dir>/sap/b1/*.csv`, and runs `federate_and_audit` against
/// an isolated shadow `InMemoryEventStore` (keeping `server.sqlite` 100% clean & reconciled).
pub fn generate_sap_federation_and_audit(
    out_dir: &Path,
    fx_table: &FxTable,
) -> Result<FederationAuditReport> {
    let as_of = d(2026, 12, 15);

    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01")
        .with_customer_entity("CUST-IC-MX01", "MX01");

    // ---- MARA (Master Material Data + Category #1 Dirty Master Data defects) ----
    s4.mara = vec![
        MaraRow {
            matnr: "VT-MCR-600-ATEX".into(),
            mtart: "FERT".into(),
            meins: "EA".into(),
            maktx: "VoltTrack ATEX Motorized Cable Reel 600mm".into(),
            brgew: dec("285.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-MOTOR-IEC100".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "IEC100 ATEX Zone 1 Flameproof Gearmotor 400V".into(),
            brgew: dec("48.5"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-DRUM-600".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "600mm Welded Steel Cable Spool Drum".into(),
            brgew: dec("92.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-SLIPRING-8P".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "8-Pole 400A ATEX Rotary Slip Ring Assembly".into(),
            brgew: dec("14.2"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-BOLT-M10".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "M10x35 Stainless Steel Hex Cap Bolt".into(),
            brgew: dec("0.04"),
            gewei: "KG".into(),
        },
        // Healthy phantom fastener kit
        MaraRow {
            matnr: "VT-PHANTOM-FASTENERS".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Reel Fastener Phantom Grouping".into(),
            brgew: dec("0"),
            gewei: "KG".into(),
        },
        // Category #2: Broken phantom (SOBSL=50, no child BOM + physical MARD stock)
        MaraRow {
            matnr: "VT-PHANTOM-BROKEN".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Legacy Slip-Ring Phantom Subkit (Broken)".into(),
            brgew: dec("0"),
            gewei: "KG".into(),
        },
        // Category #1c: Length in S/4 (M) vs Count in B1 (EA) -> UoM dimension mismatch
        MaraRow {
            matnr: "VT-CU-BUSBAR".into(),
            mtart: "ROH".into(),
            meins: "M".into(),
            maktx: "C11000 Copper Conductor Busbar Profile".into(),
            brgew: dec("3.6"),
            gewei: "KG".into(),
        },
        // Category #1a: Exact duplicate MATNR in S/4 MARA
        MaraRow {
            matnr: "VT-GASKET-ATEX".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "ATEX Flameproof Enclosure Gasket".into(),
            brgew: dec("0.12"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-GASKET-ATEX".into(),
            mtart: "ROH".into(),
            meins: "EA".into(),
            maktx: "ATEX Flameproof Enclosure Gasket (Duplicate Entry)".into(),
            brgew: dec("0.12"),
            gewei: "KG".into(),
        },
        // Category #1b: Invalid UoM
        MaraRow {
            matnr: "VT-BAD-UOM".into(),
            mtart: "ROH".into(),
            meins: "SPOOLS".into(),
            maktx: "Legacy Harness Tape With Invalid UoM".into(),
            brgew: dec("0"),
            gewei: String::new(),
        },
        // Category #2a: Cyclic BOM parts
        MaraRow {
            matnr: "VT-CYC-A".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Cyclic Collector Subassembly A".into(),
            brgew: dec("4.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-CYC-B".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Cyclic Collector Subassembly B".into(),
            brgew: dec("4.0"),
            gewei: "KG".into(),
        },
    ];

    // ---- MARC (Plant MRP & Phantom indicators) ----
    s4.marc = vec![
        MarcRow {
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 4,
            eisbe: dec("15"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "DE-01".into(),
            dismm: "PD".into(),
            plifz: 7,
            eisbe: dec("10"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-PHANTOM-FASTENERS".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 0,
            eisbe: dec("0"),
            beskz: "E".into(),
            sobsl: "50".into(),
        },
        MarcRow {
            matnr: "VT-PHANTOM-BROKEN".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 0,
            eisbe: dec("0"),
            beskz: "E".into(),
            sobsl: "50".into(),
        },
    ];

    // ---- MARD (Plant Storage Balances — surplus motors in US-01/DE-01 + MB51/MARD break + phantom stock) ----
    s4.mard = vec![
        MardRow {
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            lgort: "FG01".into(),
            labst: dec("75"), // MB51 net = 80 -> Category #5 MB51 vs MARD break!
            insme: dec("0"),
            speme: dec("0"),
        },
        MardRow {
            matnr: "VT-PHANTOM-BROKEN".into(),
            werks: "US-01".into(),
            lgort: "RAW1".into(),
            labst: dec("4"), // Physical stock on SOBSL=50 phantom -> Category #2!
            insme: dec("0"),
            speme: dec("0"),
        },
        MardRow {
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "DE-01".into(),
            lgort: "FG01".into(),
            labst: dec("35"), // Clean surplus stock available for MX-01 rescue transfer!
            insme: dec("0"),
            speme: dec("0"),
        },
    ];

    // ---- STKO / STPO (BOM Headers & Lines) ----
    s4.stko = vec![
        StkoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: dec("1"),
            bmein: "EA".into(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
        },
        StkoRow {
            stlnr: "BOM-DE-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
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
        // US-01 VT-MCR-600-ATEX BOM
        StpoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-MOTOR-IEC100".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-DRUM-600".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0020".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-SLIPRING-8P".into(),
            menge: dec("2"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0030".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-PHANTOM-FASTENERS".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: "X".into(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0040".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "BOM-US-FAST".into(),
            matnr: "VT-PHANTOM-FASTENERS".into(),
            idnrk: "VT-BOLT-M10".into(),
            menge: dec("6"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        // DE-01 VT-MCR-600-ATEX BOM (drifted vs MX-01 B1 + missing child in MARA)
        StpoRow {
            stlnr: "BOM-DE-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-MOTOR-IEC100".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0010".into(),
            werks: "DE-01".into(),
        },
        StpoRow {
            stlnr: "BOM-DE-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-SLIPRING-8P".into(),
            menge: dec("2"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0020".into(),
            werks: "DE-01".into(),
        },
        StpoRow {
            stlnr: "BOM-DE-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-BOLT-M10".into(),
            menge: dec("6"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0030".into(),
            werks: "DE-01".into(),
        },
        // Category #2b: Missing child part in MARA
        StpoRow {
            stlnr: "BOM-DE-MCR600".into(),
            matnr: "VT-MCR-600-ATEX".into(),
            idnrk: "VT-OBSOLETE-SENSOR".into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2099, 12, 31)),
            posnr: "0040".into(),
            werks: "DE-01".into(),
        },
        // Category #2a: BOM cycle VT-CYC-A <-> VT-CYC-B in DE-01
        StpoRow {
            stlnr: "BOM-DE-CYC1".into(),
            matnr: "VT-CYC-A".into(),
            idnrk: "VT-CYC-B".into(),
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
            matnr: "VT-CYC-B".into(),
            idnrk: "VT-CYC-A".into(),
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
        plnnr: "RTG-VT-MCR600".into(),
        plnal: "01".into(),
        matnr: "VT-MCR-600-ATEX".into(),
        werks: "US-01".into(),
        ktext: "Motorized Cable Reel Assembly & ATEX Hi-Pot Test".into(),
    }];
    s4.plpo = vec![
        PlpoRow {
            plnnr: "RTG-VT-MCR600".into(),
            vornr: "0010".into(),
            arbpl: "WC-US-ASM".into(),
            vgw01: dec("30"),
            vgw02: dec("180"),
            vge01: "MIN".into(),
            vge02: "MIN".into(),
            ltxa1: "Mount IEC100 flameproof gearmotor & slip ring on 600mm drum".into(),
        },
        PlpoRow {
            plnnr: "RTG-VT-MCR600".into(),
            vornr: "0020".into(),
            arbpl: "WC-US-TEST".into(),
            vgw01: dec("20"),
            vgw02: dec("60"),
            vge01: "MIN".into(),
            vge02: "MIN".into(),
            ltxa1: "ATEX Zone 1 dielectric Hi-Pot & torque load bench".into(),
        },
    ];

    // ---- EKKO / EKPO (with ETO WBS assignment KNTTP=Q) ----
    s4.ekko = vec![EkkoRow {
        ebeln: "4500002601".into(),
        bukrs: "US01".into(),
        lifnr: "VEND-NORDDRIVE-DE".into(),
        waers: "USD".into(),
        bedat: Some(d(2026, 11, 2)),
    }];
    s4.ekpo = vec![EkpoRow {
        ebeln: "4500002601".into(),
        ebelp: "00010".into(),
        matnr: "VT-SLIPRING-8P".into(),
        werks: "US-01".into(),
        menge: dec("20"),
        netpr: dec("640.00"),
        knttp: "Q".into(),
        ps_psp_pnr: "WBS-CRANE-2026.20".into(),
        meins: "EA".into(),
    }];

    // ---- AFKO (Production Order) ----
    s4.afko = vec![AfkoRow {
        aufnr: "1002026".into(),
        matnr: "VT-MCR-600-ATEX".into(),
        werks: "US-01".into(),
        gamng: dec("6"),
        gstrp: Some(d(2026, 11, 10)),
        gltrp: Some(d(2026, 12, 5)),
        gmein: "EA".into(),
    }];

    // ---- VBAK / VBAP (Intercompany SOs targeting MX01 -> Category #4 Intercompany Re-key Breaks) ----
    s4.vbak = vec![
        VbakRow {
            vbeln: "SO-IC-VT-9001".into(),
            vkorg: "US01".into(),
            kunnr: "CUST-IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: "MX-PO-7101".into(),
            audat: Some(d(2026, 11, 18)),
            vdatu: Some(d(2026, 12, 5)),
        },
        VbakRow {
            vbeln: "SO-IC-VT-9002".into(),
            vkorg: "DE01".into(),
            kunnr: "CUST-IC-MX01".into(),
            waerk: "EUR".into(),
            bstnk: "MX-PO-7102".into(),
            audat: Some(d(2026, 11, 6)),
            vdatu: Some(d(2026, 11, 28)),
        },
    ];
    s4.vbap = vec![
        VbapRow {
            vbeln: "SO-IC-VT-9001".into(),
            posnr: "000010".into(),
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            kwmeng: dec("12"),
            netwr: dec("16200.00"), // $1,350/ea vs B1 PO qty 10 @ $1,250/ea!
            bstnk: "MX-PO-7101".into(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "SO-IC-VT-9002".into(),
            posnr: "000010".into(),
            matnr: "VT-SLIPRING-8P".into(),
            werks: "DE-01".into(),
            kwmeng: dec("15"),
            netwr: dec("9000.00"), // €600/ea vs B1 PO in MXN -> currency mismatch!
            bstnk: "MX-PO-7102".into(),
            vrkme: "EA".into(),
        },
    ];

    // ---- MB51 (Material movements -> Category #5 MB51 vs MARD & Subledger vs GL break) ----
    s4.mb51 = vec![
        Mb51Row {
            mblnr: "5000002601".into(),
            bwart: "101".into(),
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            lgort: "FG01".into(),
            menge: dec("100"),
            dmbtr: dec("120000.00"),
            waers: "USD".into(),
            budat: d(2026, 11, 3),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: "4500002601".into(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "5000002602".into(),
            bwart: "601".into(),
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            lgort: "FG01".into(),
            menge: dec("20"),
            dmbtr: dec("24000.00"),
            waers: "USD".into(),
            budat: d(2026, 11, 8),
            meins: "EA".into(),
            shkzg: "H".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "5000002603".into(),
            bwart: "101".into(),
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "DE-01".into(),
            lgort: "FG01".into(),
            menge: dec("35"),
            dmbtr: dec("38500.00"),
            waers: "EUR".into(),
            budat: d(2026, 11, 4),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: "4500002602".into(),
            aufnr: String::new(),
        },
    ];

    // ---- ACDOCA (Balanced S/4 Universal Journals with intentional GL/GR-IR anomalies) ----
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1902601".into(),
            docln: "000001".into(),
            racct: "0000001300".into(),
            tsl: dec("120000.00"),
            rtcur: "USD".into(),
            hsl: dec("120000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 11, 3),
            vbund: String::new(),
            ps_posid: "WBS-CRANE-2026.20".into(),
            sgtxt: "PO Goods Receipt Motors".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1902601".into(),
            docln: "000002".into(),
            racct: "0000002110".into(),
            tsl: dec("-120000.00"),
            rtcur: "USD".into(),
            hsl: dec("-120000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 11, 3),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "GR/IR Clearing".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1902602".into(),
            docln: "000001".into(),
            racct: "5000".into(),
            tsl: dec("24000.00"),
            rtcur: "USD".into(),
            hsl: dec("24000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 11, 8),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Sales Delivery COGS".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1902602".into(),
            docln: "000002".into(),
            racct: "1300".into(),
            tsl: dec("-24000.00"),
            rtcur: "USD".into(),
            hsl: dec("-24000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 11, 8),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Inventory Delivery Issue".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "2902601".into(),
            docln: "000001".into(),
            racct: "1300".into(),
            tsl: dec("38500.00"),
            rtcur: "EUR".into(),
            hsl: dec("38500.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 11, 4),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "DE GR Receipt Motors".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "2902601".into(),
            docln: "000002".into(),
            racct: "2110".into(),
            tsl: dec("-38500.00"),
            rtcur: "EUR".into(),
            hsl: dec("-38500.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 11, 4),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "DE GR/IR Clearing".into(),
        },
        // DE01 over-invoiced AP clears €41,000 from 2110 -> Net DEBIT €2,500 on 2110 -> INV-GRIR-BREAK!
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "2902602".into(),
            docln: "000001".into(),
            racct: "2110".into(),
            tsl: dec("41000.00"),
            rtcur: "EUR".into(),
            hsl: dec("41000.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 11, 9),
            vbund: "US01".into(),
            ps_posid: String::new(),
            sgtxt: "Over-invoiced Vendor AP Clear".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "2902602".into(),
            docln: "000002".into(),
            racct: "2100".into(),
            tsl: dec("-41000.00"),
            rtcur: "EUR".into(),
            hsl: dec("-41000.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 11, 9),
            vbund: "US01".into(),
            ps_posid: String::new(),
            sgtxt: "AP Liability".into(),
        },
    ];

    // ---- LO-VC -> S/4HANA AVC Variant Table & Dependency Migration ----
    s4.variant_tables = vec![
        VariantTableRow {
            var_table: "VT_MCR_DRIVE".into(),
            row_id: 1,
            characteristic: "ATEX_ZONE".into(),
            value: "Zone1".into(),
            class_name: "CL_VT_MCR".into(),
        },
        VariantTableRow {
            var_table: "VT_MCR_DRIVE".into(),
            row_id: 1,
            characteristic: "MOTOR_FRAME".into(),
            value: "IEC100".into(),
            class_name: "CL_VT_MCR".into(),
        },
    ];
    s4.variant_deps = vec![VariantDep {
        dep_name: "DEP_VT_ATEX_MOTOR".into(),
        dep_type: "ACTION".into(),
        object_id: "VT-MCR-600-ATEX".into(),
        source_code: "$SELF.MOTOR_FRAME = 'IEC100' IF $ROOT.ATEX_ZONE = 'Zone1'".into(),
        status: "1".into(),
    }];

    // ---- Regional SAP Business One Island: MX01 / MX-01 (Monterrey, MXN) ----
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);

    b1.oitm = vec![
        OitmRow {
            item_code: "MX-MCR-600".into(),
            item_name: "Carrete Motorizado ATEX 600mm".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("145000.00"),
            on_hand: dec("0"),
            u_corp_matnr: "VT-MCR-600-ATEX".into(),
        },
        OitmRow {
            item_code: "MX-MOTOR-IEC100".into(),
            item_name: "Motorreductor ATEX IEC100 400V".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("22500.00"),
            on_hand: dec("5"),
            u_corp_matnr: "VT-MOTOR-IEC100".into(),
        },
        // Category #1d: Second B1 shadow SKU mapped to same U_CorpMatnr VT-MOTOR-IEC100 -> MD-SKU-COLLISION!
        OitmRow {
            item_code: "MX-MOTOR-IEC100-DUP".into(),
            item_name: "Motorreductor IEC100 (Duplicado Local)".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("22500.00"),
            on_hand: dec("0"),
            u_corp_matnr: "VT-MOTOR-IEC100".into(),
        },
        OitmRow {
            item_code: "MX-BOLT-M10".into(),
            item_name: "Tornillo Hexagonal Inox M10".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("12.00"),
            on_hand: dec("120"),
            u_corp_matnr: "VT-BOLT-M10".into(),
        },
        OitmRow {
            item_code: "MX-SLIPRING-8P".into(),
            item_name: "Anillo Colector Rotativo 8 Polos".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("12800.00"),
            on_hand: dec("0"),
            u_corp_matnr: "VT-SLIPRING-8P".into(),
        },
        OitmRow {
            item_code: "MX-OLD-RELAY".into(),
            item_name: "Relevador Termico Obsoleto".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("450.00"),
            on_hand: dec("0"),
            u_corp_matnr: String::new(),
        },
        // Category #1c: Count (EA) in B1 vs Length (M) in S/4 -> MD-UOM-DIM-MISMATCH!
        OitmRow {
            item_code: "MX-CU-BUSBAR".into(),
            item_name: "Barra Colectora Cobre (Tramo)".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("780.00"),
            on_hand: dec("0"),
            u_corp_matnr: "VT-CU-BUSBAR".into(),
        },
    ];

    b1.oitt = vec![OittRow {
        code: "MX-MCR-600".into(),
        tree_type: "P".into(),
        quantity: dec("1"),
        to_wh: "WHS-MTY".into(),
    }];
    b1.itt1 = vec![
        Itt1Row {
            father: "MX-MCR-600".into(),
            code: "MX-MOTOR-IEC100".into(),
            quantity: dec("1"),
            warehouse: "WHS-MTY".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-MCR-600".into(),
            code: "MX-BOLT-M10".into(),
            quantity: dec("4"), // Drifted vs S/4 qty 6!
            warehouse: "WHS-MTY".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-MCR-600".into(),
            code: "MX-OLD-RELAY".into(), // Obsolete component still in MX-01 B1 BOM!
            quantity: dec("1"),
            warehouse: "WHS-MTY".into(),
            issue_mthd: "M".into(),
        },
    ];

    b1.ocrd = vec![
        OcrdRow {
            card_code: "V-IC-US01".into(),
            card_name: "VoltTrack Motion Systems Inc. (Intercompany)".into(),
            card_type: "S".into(),
            lic_trad_num: "47-4829104".into(),
            currency: "USD".into(),
            u_intercompany_code: "US01".into(),
        },
        OcrdRow {
            card_code: "V-IC-DE01".into(),
            card_name: "VoltTrack Motion Systems GmbH (Intercompany)".into(),
            card_type: "S".into(),
            lic_trad_num: "DE812345678".into(),
            currency: "EUR".into(),
            u_intercompany_code: "DE01".into(),
        },
        OcrdRow {
            card_code: "C-MTY-GRUAS".into(),
            card_name: "Gruas Portuarias del Noreste SA de CV".into(),
            card_type: "C".into(),
            lic_trad_num: "GPN190512XY3".into(),
            currency: "MXN".into(),
            u_intercompany_code: String::new(),
        },
    ];

    // B1 Intercompany POs (Category #4)
    b1.opor = vec![
        OporRow {
            doc_entry: 7101,
            doc_num: "MX-PO-7101".into(),
            card_code: "V-IC-US01".into(),
            doc_date: d(2026, 11, 2),
            doc_due_date: Some(d(2026, 12, 5)),
            doc_cur: "USD".into(),
            num_at_card: "SO-IC-VT-9001".into(),
        },
        OporRow {
            doc_entry: 7102,
            doc_num: "MX-PO-7102".into(),
            card_code: "V-IC-DE01".into(),
            doc_date: d(2026, 11, 6),
            doc_due_date: Some(d(2026, 11, 28)),
            doc_cur: "MXN".into(), // Currency mismatch vs DE01 EUR!
            num_at_card: "SO-IC-VT-9002".into(),
        },
        OporRow {
            doc_entry: 7103,
            doc_num: "MX-PO-7103".into(),
            card_code: "V-IC-US01".into(),
            doc_date: d(2026, 11, 14),
            doc_due_date: Some(d(2026, 12, 12)),
            doc_cur: "USD".into(),
            num_at_card: "SO-IC-VT-MISSING".into(), // Unmatched counterparty!
        },
    ];
    b1.por1 = vec![
        Por1Row {
            doc_entry: 7101,
            line_num: 1,
            item_code: "MX-MOTOR-IEC100".into(),
            quantity: dec("10"),
            price: dec("1250.00"),
            open_qty: dec("10"),
            whs_code: "WHS-MTY".into(),
        },
        Por1Row {
            doc_entry: 7102,
            line_num: 1,
            item_code: "MX-SLIPRING-8P".into(),
            quantity: dec("15"),
            price: dec("12000.00"),
            open_qty: dec("15"),
            whs_code: "WHS-MTY".into(),
        },
        Por1Row {
            doc_entry: 7103,
            line_num: 1,
            item_code: "MX-MOTOR-IEC100".into(),
            quantity: dec("4"),
            price: dec("1350.00"),
            open_qty: dec("4"),
            whs_code: "WHS-MTY".into(),
        },
    ];

    // Category #6: Blind Regional B1 ATP Gap (MX-01 customer demands 25 motors, local OITW only has 5!)
    b1.ordr = vec![OrdrRow {
        doc_entry: 5101,
        doc_num: "MX-SO-5101".into(),
        card_code: "C-MTY-GRUAS".into(),
        doc_date: d(2026, 12, 10),
        doc_due_date: d(2026, 12, 22),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![Rdr1Row {
        doc_entry: 5101,
        line_num: 1,
        item_code: "MX-MOTOR-IEC100".into(),
        quantity: dec("25"),
        price: dec("29500.00"),
        whs_code: "WHS-MTY".into(),
        ship_date: Some(d(2026, 12, 20)),
        open_qty: Some(dec("25")),
    }];

    // B1 Warehouse stock + OIGN/OIGE movement mismatch + OJDT/JDT1 GL break
    b1.oitw = vec![
        OitwRow {
            item_code: "MX-MOTOR-IEC100".into(),
            whs_code: "WHS-MTY".into(),
            on_hand: dec("5"),
            is_commited: dec("25"),
            on_order: dec("10"),
            avg_price: dec("22500.00"),
        },
        OitwRow {
            item_code: "MX-BOLT-M10".into(),
            whs_code: "WHS-MTY".into(),
            on_hand: dec("120"),
            is_commited: dec("0"),
            on_order: dec("0"),
            avg_price: dec("12.00"),
        },
    ];
    b1.oign = vec![
        OignRow {
            doc_entry: 101,
            doc_num: "IGN-2601".into(),
            doc_date: d(2026, 11, 2),
            item_code: "MX-MOTOR-IEC100".into(),
            whs_code: "WHS-MTY".into(),
            quantity: dec("10"),
            price: dec("22500.00"),
            currency: "MXN".into(),
            comments: "Recepcion motores Monterrey".into(),
        },
        OignRow {
            doc_entry: 102,
            doc_num: "IGN-2602".into(),
            doc_date: d(2026, 11, 2),
            item_code: "MX-BOLT-M10".into(),
            whs_code: "WHS-MTY".into(),
            quantity: dec("120"),
            price: dec("12.00"),
            currency: "MXN".into(),
            comments: "Recepcion tornilleria".into(),
        },
    ];
    b1.oige = vec![OigeRow {
        doc_entry: 201,
        doc_num: "IGE-2601".into(),
        doc_date: d(2026, 11, 6),
        item_code: "MX-MOTOR-IEC100".into(),
        whs_code: "WHS-MTY".into(),
        quantity: dec("3"), // Net 10 - 3 = 7 vs OITW OnHand = 5!
        price: dec("22500.00"),
        currency: "MXN".into(),
        comments: "Salida planta".into(),
    }];
    b1.ojdt = vec![OjdtRow {
        trans_id: 90261,
        ref_date: d(2026, 11, 2),
        memo: "Inventario inicial Monterrey MX-01".into(),
        base_ref: "IGN-2601".into(),
    }];
    b1.jdt1 = vec![
        Jdt1Row {
            trans_id: 90261,
            line_id: 0,
            account: "1300".into(),
            debit: dec("130000.00"), // GL 130,000 MXN vs OITW subledger 113,940 MXN!
            credit: dec("0"),
            fc_currency: String::new(),
            fc_debit: dec("0"),
            fc_credit: dec("0"),
            line_memo: "Inventario Materia Prima MX".into(),
        },
        Jdt1Row {
            trans_id: 90261,
            line_id: 1,
            account: "3100".into(),
            debit: dec("0"),
            credit: dec("130000.00"),
            fc_currency: String::new(),
            fc_debit: dec("0"),
            fc_credit: dec("0"),
            line_memo: "Contrapartida Apertura".into(),
        },
    ];

    // Write S/4 and B1 CSV bundles to <out_dir>/sap/s4/ and <out_dir>/sap/b1/
    write_csv_bundles(out_dir, &s4, &b1)?;

    // Build landscape snapshot with CAD drift scene & live FY 2026 FX table
    let snapshot = SapLandscapeSnapshot::new("VOLTTRACK-FY2026-SHADOW-AUDIT", as_of)
        .with_s4(s4)
        .with_b1(b1)
        .with_cad_scene(
            Some(PartId::from("VT-MCR-600-ATEX")),
            Some(PlantId::from("US-01")),
            make_drift_cad_scene(),
        )
        .with_fx_table(fx_table.clone());

    // Run federation + 6-category audit against an isolated shadow store so legacy SAP defects
    // never contaminate the live reconciled FY 2026 server.sqlite books.
    let shadow_store = InMemoryEventStore::new();
    let report =
        federate_and_audit(&snapshot, &shadow_store).context("run SAP S/4 + B1 shadow audit")?;

    // Verify ALL 6 enterprise anomaly categories + automatic rescue transfer plans fired!
    for cat in [
        AnomalyCategory::DirtyMasterData,
        AnomalyCategory::DriftedOrBrokenBom,
        AnomalyCategory::CadErpDrift,
        AnomalyCategory::IntercompanyRekeyBreak,
        AnomalyCategory::GrIrAndInventoryGlBreak,
        AnomalyCategory::BlindRegionalAtpGap,
    ] {
        let count = report.summary.by_category.get(&cat).copied().unwrap_or(0);
        ensure!(
            count > 0,
            "SAP shadow audit missed anomaly category {cat:?} (found summary: {:?})",
            report.summary.by_category
        );
    }
    ensure!(
        !report.rescue_plans.is_empty(),
        "SAP shadow audit should generate at least one cross-plant rescue transfer plan for MX-01"
    );

    Ok(report)
}

fn write_csv_bundles(out_dir: &Path, s4: &S4Extract, b1: &B1Extract) -> Result<()> {
    let s4_dir = out_dir.join("sap").join("s4");
    let b1_dir = out_dir.join("sap").join("b1");
    fs::create_dir_all(&s4_dir).with_context(|| format!("create {}", s4_dir.display()))?;
    fs::create_dir_all(&b1_dir).with_context(|| format!("create {}", b1_dir.display()))?;

    let s4_csv = S4CsvBundle::from_extract(s4).context("serialize S/4 CSV bundle")?;
    for (name, body) in [
        ("MARA.csv", &s4_csv.mara),
        ("MARC.csv", &s4_csv.marc),
        ("MARD.csv", &s4_csv.mard),
        ("STKO.csv", &s4_csv.stko),
        ("STPO.csv", &s4_csv.stpo),
        ("PLKO.csv", &s4_csv.plko),
        ("PLPO.csv", &s4_csv.plpo),
        ("EKKO.csv", &s4_csv.ekko),
        ("EKPO.csv", &s4_csv.ekpo),
        ("AFKO.csv", &s4_csv.afko),
        ("VBAK.csv", &s4_csv.vbak),
        ("VBAP.csv", &s4_csv.vbap),
        ("MB51.csv", &s4_csv.mb51),
        ("ACDOCA.csv", &s4_csv.acdoca),
        ("LOVC_TABLES.csv", &s4_csv.variant_tables),
        ("LOVC_DEPS.csv", &s4_csv.variant_deps),
    ] {
        let p = s4_dir.join(name);
        fs::write(&p, body).with_context(|| format!("write {}", p.display()))?;
    }

    let b1_csv = B1CsvBundle::from_extract(b1).context("serialize B1 CSV bundle")?;
    for (name, body) in [
        ("OITM.csv", &b1_csv.oitm),
        ("OITT.csv", &b1_csv.oitt),
        ("ITT1.csv", &b1_csv.itt1),
        ("OCRD.csv", &b1_csv.ocrd),
        ("ORDR.csv", &b1_csv.ordr),
        ("RDR1.csv", &b1_csv.rdr1),
        ("OPOR.csv", &b1_csv.opor),
        ("POR1.csv", &b1_csv.por1),
        ("OJDT.csv", &b1_csv.ojdt),
        ("JDT1.csv", &b1_csv.jdt1),
        ("OITW.csv", &b1_csv.oitw),
        ("OIGN.csv", &b1_csv.oign),
        ("OIGE.csv", &b1_csv.oige),
    ] {
        let p = b1_dir.join(name);
        fs::write(&p, body).with_context(|| format!("write {}", p.display()))?;
    }

    Ok(())
}
