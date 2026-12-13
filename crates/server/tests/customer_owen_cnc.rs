//! Gate 2 Permanent End-to-End Customer Replay Suite #5:
//! **Owen Kowalski — Kowalski Precision Machining LLC (CNC Job Shop & Aerospace/Defense Machining)**
//!
//! Proves every CNC geometry, quoting, bar-stock remnant, MES Setup/Run timer, scrap+remake,
//! outside-processing `541`/`1315`/`101-SUB`, subtractive Rev B ECO, calibrated-gauge Quality/FAI/CoC,
//! merged cert packet PDF, partial invoicing, and Job Costing Sheet audit bug is permanently dead:
//! 1. Real STEP/mesh geometry CNC analysis (`examples/bracket/bracket.mesh` & `bracket.step` via
//!    `StepDiskCache` + `analyze_scene` with `DisplayUnits::Dual`) -> asserts `in`/`mm`, exact volume
//!    (`~29,705 mm³` / `~1.813 in³`), OBB billet + kerf, MRR, holes/pockets + Haas `.nc` G-code parser!
//! 2. Mutually exclusive Qty `1 / 5 / 10 / 25` Quote Matrix (`evaluate_qty_break_matrix`, NEVER summing
//!    options!) + white-label Quote PDF (`render_quote_pdf`) -> Award SO preserving
//!    `customer_po: "APX-PO-2026-4418"`, Net-30, NRE routed to `4300`!
//! 3. 6-dp 12-ft 6061-T6 bar stock (`144 in @ $1.333333/in = $192.00`) -> asserts **`2110 GR/IR == $0.00`**,
//!    discrete remnant `REM-H88412-01` tracks **`120.250 in`** after 10 cuts with Heat `#AL6061-H88412`
//!    & Ryerson MTR!
//! 4. Separate Setup (`2.0 hr`) vs Run (`3.3 hr`) MES timers posting live labor (`5200`) & overhead
//!    (`5210`) to WIP (`1310`), plus 1 scrapped part at Op 2 + remake pulling `+2.375"` extra bar stock!
//! 5. Outside processing (`541` -> `1315` -> `101-SUB`) to Milwaukee Anodizing (`$150` min lot)
//!    capitalizing `$15/pc` into WIP with **`reconcile().is_reconciled == true` (`0.00` variance)**!
//! 6. Subtractive mid-job Rev B ECO (`compare_scenes_with_fallback` on renamed solids `Bracket_RevA`
//!    vs `Bracket_RevB` with added metal): asserts 3 already-machined parts -> **`ScrapWip`
//!    (`SUBTRACTIVE_REWORK_IMPOSSIBLE`)**, 7 raw blanks -> `$0` cutover (`UseAsIs`), plus Customer
//!    Change Order delta!
//! 7. Quality & Honest Certs: `validate_coc_readiness` fails closed (`COC_EVIDENCE_MISSING`)
//!    pre-inspection; expired gauge rejected (`GAUGE_CALIBRATION_EXPIRED`); valid calibrated gauge
//!    inspection passes -> generates AS9102 FAI PDF + Honest CoC PDF + **Merged Shipment Cert Packet
//!    PDF (`merge_pdf_bytes`)**!
//! 8. Partial invoicing retaining BOTH invoice IDs on quote (`BooksEstimate.converted_invoice_ids`) +
//!    Quoted-vs-Actual `JobCostingSheet` showing realistic ~50–60% margin (NEVER 98.03%!)!

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use bomcad_books::{
    AccountingBasis, ActionSignOff, BooksWorkspace, CreateCompanyRequest, CreateEstimateV2Request,
    CreateInvoiceV2Request, CreatePoV2Request, EstimateMode, InvoiceLineV2, PoLineInput,
    ReceivePoLineInput, ReceivePoV2Request, RecordBillV2Request, create_customer_invoice,
    create_estimate, create_purchase_order, financial_statements, list_estimates,
    receive_purchase_order, record_vendor_bill,
};
use bomcad_configurator::{box_solid, finalize_scene};
use bomcad_docs_pdf::{
    As9102Characteristic, As9102FaiDoc, As9102Form1, As9102Form2, As9102MaterialRecord,
    As9102SpecialProcessRecord, AsBuiltComponentLot, CertificateOfConformanceData, PartyAddress,
    QaSignOff, QtyBreakTier as PdfQtyBreakTier, QuotePdfDoc, QuotePricing, merge_pdf_bytes,
    render_as9102_fai_pdf, render_coc_pdf, render_quote_pdf,
};
use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, DraftEcoInput, EcmEngine, EcoId, EcoReason,
    Interchangeability, ManufacturingProcessKind, RevisionBomLine,
    SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON, StockDisposition, WipDisposition, WorkOrderOpSplit,
};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyBranding, CompanyCode, Currency, CustomerId,
    InMemoryEventStore, LotId, PartId, PlantId, Qty, Revision, SerialNo, StorageLocation, Unit,
    accounts,
};
use bomcad_io::step_cache::sha256_file;
use bomcad_io::{LoadOptions, StepDiskCache};
use bomcad_ledger::{
    CrossSection, CutBlanksRequest, InventoryClass, LedgerPolicy, LedgerService, MovementRequest,
    PartValuationConfig, ReceiveBarRequest, RemnantLedger, RemnantService, StockBucket, StockKey,
    StockLedger, ValuationMethod,
};
use bomcad_mes::{
    CompleteOperationInput, CompleteSetupInput, MesEngine, MesStation, StartRunInput,
    StartSetupInput, StationId,
};
use bomcad_ops::{
    CompleteOrderInput, ComponentReservation, CreateWorkOrderInput, KitIssueLine,
    OperationConfirmationInput, OpsEngine, OutsideProcessReceiptInput, OutsideProcessSendInput,
    ReplacementMaterialInput, Routing, RoutingId, RoutingOperation, ScrapAndRemakeInput,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId, compute_job_costing_sheet,
};
use bomcad_print::nc_gcode::{NcAnalysisOptions, NcUnits, parse_nc_str};
use bomcad_quality::{
    As9102MaterialCert, As9102OutsideProcessCert, BuildAs9102FaiInput, Characteristic, GaugeRecord,
    InspectionPlan, InspectionPlanId, InspectionStage, InspectionVerdict, PhysicalMeasurement,
    QualityEngine, RecordInspectionInput,
};
use bomcad_query::cnc_analysis::{DisplayUnits, StockAllowances, analyze_scene};
use bomcad_sales::{
    JobOrderAwardContext, JobQuoteCostModel, award_qty_break_to_sales_order_with_context,
    evaluate_qty_break_matrix,
};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use flate2::read::ZlibDecoder;
use rust_decimal::Decimal;
use serde_json::json;

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().unwrap()
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn utc(y: i32, m: u32, day: u32, h: u32, min: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, day, h, min, 0).unwrap()
}

fn sign() -> ActionSignOff {
    ActionSignOff::owner_confirmed("Owen Kowalski (President, Kowalski Precision Machining LLC)")
}

fn kowalski_branding() -> CompanyBranding {
    CompanyBranding {
        legal_name: "Kowalski Precision Machining LLC".into(),
        street: "4410 W Bluemound Rd".into(),
        city: "Milwaukee".into(),
        state: "WI".into(),
        postal_code: "53208".into(),
        country_iso2: "US".into(),
        phone: "414-555-0188".into(),
        email: "quotes@kowalskiprecision.example".into(),
        website: "https://kowalskiprecision.example".into(),
        tax_id: "39-4418201".into(),
        remit_to_note: "Remit ACH to BMO Harris Milwaukee or check to 4410 W Bluemound Rd.".into(),
        logo_png_base64: None,
        show_barcode: false,
    }
}

fn extract_pdf_text(pdf: &[u8]) -> String {
    let mut out = String::from_utf8_lossy(pdf).into_owned();
    let needle_start = b"stream";
    let needle_end = b"endstream";
    let mut pos = 0;
    while let Some(rel) = pdf[pos..].windows(needle_start.len()).position(|w| w == needle_start) {
        let mut s = pos + rel + needle_start.len();
        if pdf.get(s) == Some(&b'\r') {
            s += 1;
        }
        if pdf.get(s) == Some(&b'\n') {
            s += 1;
        }
        if let Some(end_rel) = pdf[s..].windows(needle_end.len()).position(|w| w == needle_end) {
            let chunk = &pdf[s..s + end_rel];
            let mut dec = ZlibDecoder::new(chunk);
            let mut inflated = Vec::new();
            if dec.read_to_end(&mut inflated).is_ok() {
                out.push('\n');
                out.push_str(&String::from_utf8_lossy(&inflated));
            }
            pos = s + end_rel + needle_end.len();
        } else {
            break;
        }
    }
    out
}

#[test]
fn customer_owen_cnc_geometry_gcode_and_quote_matrix() {
    // 1. Real STEP + .mesh geometry CNC analysis (`examples/bracket/bracket.mesh` & `bracket.step`)
    //    via `StepDiskCache` + `analyze_scene` with `DisplayUnits::Dual`!
    let bracket_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/bracket");
    let mesh_path = bracket_dir.join("bracket.mesh");
    let step_path = bracket_dir.join("bracket.step");
    assert!(mesh_path.is_file(), "expected {}", mesh_path.display());
    assert!(step_path.is_file(), "expected {}", step_path.display());

    let step_sha = sha256_file(&step_path).expect("sha256 bracket.step");
    let mesh_bytes = std::fs::read(&mesh_path).expect("read bracket.mesh");

    // Verify content-addressed StepDiskCache round-trip (cold miss -> warm hit!)
    let cache_dir = tempfile::tempdir().expect("cache dir");
    let cache = StepDiskCache::new(cache_dir.path());
    let (cached_1, hit_1) = cache
        .get_or_convert(&step_sha, "occt-test-v1", || Ok(mesh_bytes.clone()))
        .expect("cold cache put");
    assert!(!hit_1);
    assert_eq!(cached_1.len(), mesh_bytes.len());
    let (cached_2, hit_2) = cache
        .get_or_convert(&step_sha, "occt-test-v1", || {
            panic!("warm cache hit must NOT re-invoke STEP converter!")
        })
        .expect("warm cache hit");
    assert!(hit_2);
    assert_eq!(cached_2, cached_1);

    // Load real bracket mesh (10-solid assembly) and run Dual-unit CNC machinability analysis!
    let scene = bomcad_io::load(&mesh_path, &LoadOptions::default()).expect("load bracket.mesh");
    let cnc = analyze_scene(&scene, DisplayUnits::Dual, &StockAllowances::default());
    assert_eq!(cnc.display_units, DisplayUnits::Dual);
    assert_eq!(cnc.solid_count, 10, "examples/bracket/bracket.mesh has 10 solids");
    let bracket_solid = cnc
        .solids
        .iter()
        .find(|s| s.name == "bracket")
        .expect("bracket solid inside examples/bracket/bracket.mesh");
    assert!(
        (bracket_solid.volume_mm3 - 29_705.0).abs() < 500.0,
        "bracket solid volume must be ~29,705 mm³, got {:.1} mm³",
        bracket_solid.volume_mm3
    );
    assert!(
        (bracket_solid.volume_in3 - 1.813).abs() < 0.05,
        "bracket solid volume must be ~1.813 in³, got {:.4} in³",
        bracket_solid.volume_in3
    );
    assert!(cnc.total_material_removal_mm3 > 0.0, "MRR / removal volume must be positive");
    assert!(bracket_solid.recommended_bar_stock_in.saw_kerf_in > 0.1, "billet must include saw kerf");
    assert!(bracket_solid.mrr_pct > 0.0, "MRR % must be positive");
    let fmt_vol = DisplayUnits::Dual.format_volume_mm3(bracket_solid.volume_mm3);
    assert!(fmt_vol.contains("in³") && fmt_vol.contains("mm³"));
    // Verify feature detector runs cleanly and finds bracket holes/pockets
    assert!(
        cnc.total_holes + cnc.total_pockets >= 1,
        "expected detected CNC holes/pockets on real bracket geometry: holes={} pockets={}",
        cnc.total_holes,
        cnc.total_pockets
    );

    // Haas VF-2 `.nc` G-code parser proof!
    let haas_nc = r#"%
O04418 (APEX BRACKET REV A - HAAS VF-2)
(T1 1/2 IN 3FL CARBIDE ENDMILL - ROUGH)
(T2 1/4 IN CARBIDE DRILL - MOUNTING HOLES)
G90 G94 G17 G20
G54
T1 M06
S8500 M03
M08
G00 X0.0 Y0.0 Z1.0
G01 Z-0.250 F18.0
G01 X2.500 Y0.0 F45.0
G02 X2.500 Y1.500 I0.0 J0.750 F35.0
G01 X0.0 Y1.500 F45.0
G00 Z1.0
G55
T2 M06
S4200 M03
G81 X0.500 Y0.500 Z-0.625 R0.100 F12.0
X2.000 Y0.500
G80
G00 Z2.0
M09
M05
M30
%"#;
    let nc = parse_nc_str(haas_nc, &NcAnalysisOptions::default()).expect("parse Haas .nc");
    assert_eq!(nc.program_number.as_deref(), Some("O04418"));
    assert_eq!(nc.units, NcUnits::Inch);
    assert_eq!(nc.setup_count, 2, "G54 + G55 = 2 setups");
    assert_eq!(nc.tools.len(), 2);
    assert_eq!(nc.tool_changes, 2);
    assert!(nc.coolant_used);
    assert!(nc.arc_moves >= 1);
    assert!(nc.canned_cycle_hits >= 2);
    assert!(nc.estimated_cycle_time_min > 0.0);

    // 2. Mutually exclusive Qty 1 / 5 / 10 / 25 Quote Matrix (NEVER summing options!) +
    //    White-Label Quote PDF + Award SO preserving customer_po, Net-30, NRE -> 4300!
    let cost_model = JobQuoteCostModel {
        part_id: PartId::new("APX-BRKT-4418"),
        revision: Revision::new("A"),
        material_per_pc_with_kerf: d("3.1667"), // 2.375 in * $1.333333/in
        setup_hours: d("2.0"),
        setup_rate_per_hr: d("95.00"),
        cam_nre_flat: d("185.00"),
        cycle_minutes_per_pc: d("18.0"),
        machine_rate_per_hr: d("110.00"),
        outside_process_min_lot: d("150.00"),
        outside_process_per_pc: d("12.00"),
        scrap_allowance_pct: d("5"),
        target_margin_pct: d("45"),
        lead_days_base: 10,
    };
    let matrix = evaluate_qty_break_matrix(&cost_model, &[1, 5, 10, 25]).expect("qty break matrix");
    assert!(matrix.mutually_exclusive_options);
    assert_eq!(matrix.tiers.len(), 4);
    // Unit price MUST monotonically decline as setup/NRE & anodize min-lot amortize!
    for w in matrix.tiers.windows(2) {
        assert!(
            w[1].unit_price < w[0].unit_price,
            "higher qty tier ({}) must have lower unit price than ({}): {} vs {}",
            w[1].qty,
            w[0].qty,
            w[1].unit_price,
            w[0].unit_price
        );
    }

    // Render white-label Qty-Break Quote PDF (NEVER summing options & ZERO "BOMCAD INDUSTRIAL ERP"!)
    let apex_addr = PartyAddress {
        name: "Apex Automation Robotics Inc.".into(),
        attention: None,
        street: "9200 Industrial Pkwy".into(),
        city: "Waukesha".into(),
        state: "WI".into(),
        postal_code: "53186".into(),
        country_iso2: "US".into(),
        tax_id: None,
        email: Some("buyer@apexrobotics.example".into()),
        phone: None,
    };
    let pdf_tiers: Vec<PdfQtyBreakTier> = matrix
        .tiers
        .iter()
        .map(|t| PdfQtyBreakTier {
            quantity: Decimal::from(t.qty),
            unit_price: t.production_unit_price,
            setup_nre_fee: t.nre_charge_total,
            lead_time: format!("{} business days", t.lead_days),
            notes: Some(format!("All-in ${}/pc", t.unit_price)),
        })
        .collect();
    let quote_pdf = render_quote_pdf(&QuotePdfDoc {
        quote_number: "Q-KPM-2026-4418".into(),
        quote_date: date(2026, 6, 1),
        valid_until: date(2026, 7, 1),
        currency: Currency::USD,
        branding: kowalski_branding(),
        customer: apex_addr,
        service_or_property_address: None,
        project_title: Some("APX-BRKT-4418 Rev A — 6061-T6 Black Hard Anodized Bracket".into()),
        payment_terms: Some("Net 30".into()),
        pricing: QuotePricing::QtyBreakMatrix {
            part_number: "APX-BRKT-4418".into(),
            part_description: "CNC Machined Sensor Mounting Bracket".into(),
            revision: Some("A".into()),
            material_spec: Some("6061-T6 Aluminum Bar (DFARS Compliant, MTR Included)".into()),
            finish_spec: Some("MIL-A-8625 Type III Class 2 Black Hard Anodize".into()),
            setup_nre_amount: Some(matrix.tier_for_qty(10).unwrap().nre_charge_total),
            setup_nre_note: Some("One-time CAM programming & 2-op fixture setup".into()),
            tiers: pdf_tiers,
        },
        scope_notes: vec!["Includes AS9102 FAI + Honest CoC + Ryerson MTR".into()],
        terms_and_conditions: vec!["Mutually exclusive quantity options; select one tier only.".into()],
        include_acceptance_signature: true,
        page_size_a4: false,
    })
    .expect("render white-label CNC Quote PDF");
    assert!(quote_pdf.starts_with(b"%PDF-"));
    let quote_text = extract_pdf_text(&quote_pdf);
    assert!(!quote_text.to_uppercase().contains("BOMCAD INDUSTRIAL ERP"));
    assert!(quote_text.contains("Kowalski Precision Machining"));
    // Verify the bogus summed total of all 4 tiers is NEVER printed!
    let bogus_sum: Decimal = matrix.tiers.iter().map(|t| t.tier_total).sum();
    assert!(!quote_text.contains(&format!("{:.2}", bogus_sum)));

    // Award Qty 10 tier -> SO preserves customer_po = "APX-PO-2026-4418", Net 30, NRE -> 4300!
    let awarded = award_qty_break_to_sales_order_with_context(
        &matrix,
        10,
        CustomerId::new("CUST-APEX"),
        "APX-PO-2026-4418",
        30,
        "Apex Automation Robotics Inc., 9200 Industrial Pkwy, Waukesha, WI 53186",
        "Apex Receiving Dock B, 9200 Industrial Pkwy, Waukesha, WI 53186",
        JobOrderAwardContext {
            sales_order_id: "SO-KPM-4418".into(),
            company: CompanyCode::new("KPM"),
            plant: PlantId::new("MKE-01"),
            currency: Currency::USD,
            order_date: date(2026, 6, 2),
            quote_id: Some("Q-KPM-2026-4418".into()),
            created_by: "owen".into(),
        },
    )
    .expect("award Qty 10 tier to SO");

    assert_eq!(awarded.sales_order.customer_po.as_deref(), Some("APX-PO-2026-4418"));
    assert_eq!(awarded.payment_terms_days, 30);
    assert!(awarded.nre_revenue_total() > Decimal::ZERO);
    assert!(
        awarded
            .line_accounts
            .iter()
            .any(|la| la.revenue_account.as_str() == accounts::SERVICE_REVENUE),
        "NRE line MUST route to 4300 Service Revenue!"
    );
    assert!(
        awarded
            .line_accounts
            .iter()
            .any(|la| la.revenue_account.as_str() == accounts::PRODUCT_REVENUE),
        "Production parts MUST route to 4000 Product Revenue!"
    );
}

#[test]
fn customer_owen_cnc_bar_remnant_mes_scrap_outside_eco_quality_and_job_costing() {
    let store = InMemoryEventStore::new();
    let owen = Actor::system_admin("owen.kowalski");
    let company = CompanyCode::new("KPM");
    let plant = PlantId::new("MKE-01");
    let cal = BusinessCalendar::standard_mon_fri("KPM-MKE");

    // ------------------------------------------------------------------------
    // 3. 6-dp 12-ft 6061-T6 bar stock (144 in @ $1.333333/in = $192.00) -> 2110 GR/IR == $0.00!
    //    AND discrete remnant `REM-H88412-01` tracks 120.250 in after 10 cuts with Heat #AL6061-H88412 & MTR!
    // ------------------------------------------------------------------------
    let tmp = tempfile::tempdir().expect("tempdir");
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("kowalski-books"),
        CreateCompanyRequest {
            company_code: "KPM".into(),
            legal_name: "Kowalski Precision Machining LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: Some("39-4418201".into()),
            street: Some("4410 W Bluemound Rd".into()),
            city: Some("Milwaukee".into()),
            state: Some("WI".into()),
            postal_code: Some("53208".into()),
            country_iso2: "US".into(),
        },
    )
    .expect("create Kowalski Books vault");

    create_purchase_order(
        &ws,
        CreatePoV2Request {
            po_id: "PO-RYERSON-88412".into(),
            date: date(2026, 6, 2),
            vendor_id: "V-RYERSON".into(),
            vendor_name: "Ryerson Metals Milwaukee".into(),
            part_id: String::new(),
            description: "12-ft 6061-T6 2x2 Aluminum Bar Stock (144 in)".into(),
            quantity: None,
            unit_price: None,
            unit: None,
            lines: vec![PoLineInput {
                part_id: "BAR-6061-2X2".into(),
                description: "6061-T6 Extruded Bar 2x2 in (144 in / 12 ft)".into(),
                quantity: d("144"),
                unit_cost: d("1.333333"), // 6-decimal-place exact unit cost!
                unit: Unit::In,
                line_no: Some(10),
            }],
            sign_off: sign(),
        },
    )
    .expect("create 6-dp bar stock PO");

    receive_purchase_order(
        &ws,
        ReceivePoV2Request {
            receipt_id: "GR-RYERSON-88412".into(),
            po_id: "PO-RYERSON-88412".into(),
            date: date(2026, 6, 3),
            lot_id: String::new(),
            quantity: None,
            unit_cost: None,
            unit: None,
            lines: vec![ReceivePoLineInput {
                part_id: "BAR-6061-2X2".into(),
                lot_id: "AL6061-H88412".into(),
                quantity: d("144"),
                unit_cost: Some(d("1.333333")),
                unit: Some(Unit::In),
            }],
            landed_cost_charges: vec![],
            sign_off: sign(),
        },
    )
    .expect("receive 144 in bar @ $1.333333/in");

    record_vendor_bill(
        &ws,
        RecordBillV2Request {
            bill_id: "BILL-RYERSON-192".into(),
            date: date(2026, 6, 3),
            due_date: Some(date(2026, 7, 3)),
            vendor_id: "V-RYERSON".into(),
            vendor_name: "Ryerson Metals Milwaukee".into(),
            printed_reference: "RYE-2026-88412".into(),
            receipt_id: Some("GR-RYERSON-88412".into()),
            offset_account: Some(accounts::GR_IR_CLEARING.into()),
            description: "12-ft 6061-T6 bar stock invoice ($192.00 exact)".into(),
            amount: Some(d("192.00")),
            lines: vec![],
            dimensions: None,
            final_receipt_match: true,
            attachment_id: Some("MTR-RYERSON-H88412.pdf".into()),
            sign_off: sign(),
        },
    )
    .expect("Ryerson $192.00 vendor bill");

    let books_stmts =
        financial_statements(&ws, date(2026, 1, 1), date(2026, 6, 30), AccountingBasis::Accrual)
            .expect("Books statements");
    assert_eq!(
        books_stmts.receipt_clearing_balance,
        Decimal::ZERO,
        "2110 GR/IR Clearing MUST equal $0.00 (no $0.48 2-dp rounding drift!)"
    );

    // Discrete bar remnant tracking on `store`: `REM-H88412-01`, 144" -> 10 cuts of 2.250" + 0.125" kerf = 23.750" -> 120.250"!
    let rem_recv = RemnantService::receive_bar(
        &store,
        &owen,
        "owen-remnant",
        ReceiveBarRequest {
            remnant_id: "REM-H88412-01".into(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::new("BAR-6061-2X2"),
            alloy: "6061-T6".into(),
            cross_section: CrossSection::Square { side_in: d("2.0") },
            original_length_in: d("144.000"),
            min_usable_length_in: d("4.000"),
            saw_kerf_in: d("0.125"),
            unit_cost_per_in: d("1.333333"),
            currency: Currency::USD,
            heat_number: "AL6061-H88412".into(),
            dfars_melt_country: Some("US".into()),
            mtr_attachment_id: Some("MTR-RYERSON-H88412.pdf".into()),
            lot_id: Some(LotId::new("AL6061-H88412")),
            rack_location: "RACK-A2".into(),
            posting_date: date(2026, 6, 3),
            reference: "PO-RYERSON-88412".into(),
        },
    )
    .expect("receive discrete 12-ft bar remnant");
    assert_eq!(rem_recv.remnant.original_value, d("192.00"));
    assert!(rem_recv.remnant.is_dfars_compliant());

    let cut_res = RemnantService::cut_blanks(
        &store,
        &owen,
        "owen-saw",
        CutBlanksRequest {
            company: company.clone(),
            remnant_id: "REM-H88412-01".into(),
            order_id: "WO-KPM-4418".into(),
            blank_count: 10,
            blank_length_in: d("2.250"),
            saw_kerf_override_in: Some(d("0.125")),
            posting_date: date(2026, 6, 4),
            reference: "SAW-WO-4418-10X".into(),
            wbs_id: None,
            cost_center: None,
        },
    )
    .expect("cut 10 blanks with 0.125 in kerf");
    assert_eq!(cut_res.total_consumed_in, d("23.750"));
    assert_eq!(
        cut_res.remnant.remaining_length_in,
        d("120.250"),
        "REM-H88412-01 MUST track exactly 120.250 in remaining after 10 cuts!"
    );

    let rem_ledger = RemnantLedger::project_from_store(&store, &company).expect("project remnants");
    let tracked_rem = rem_ledger.get("REM-H88412-01").expect("REM-H88412-01");
    assert_eq!(tracked_rem.remaining_length_in, d("120.250"));
    assert_eq!(tracked_rem.heat_number, "AL6061-H88412");
    assert_eq!(
        tracked_rem.mtr_attachment_id.as_deref(),
        Some("MTR-RYERSON-H88412.pdf")
    );

    // ------------------------------------------------------------------------
    // 4. Separate Setup (2.0 hr) vs Run (3.3 hr) MES timers posting live labor (5200) &
    //    overhead (5210) to WIP (1310) + 1 scrapped part at Op 2 + remake pulling +2.375" bar stock!
    // ------------------------------------------------------------------------
    let mut ops = OpsEngine::new("owen-ops");
    let wc_vf2 = WorkCenter::new(
        "WC-HAAS-VF2",
        plant.clone(),
        "Haas VF-2 3-Axis VMC",
        WorkCenterKind::Cnc,
        480,
        d("65.00"), // Direct labor rate / hr
        d("45.00"), // Machine overhead rate / hr
        cal.clone(),
    );
    let wc_anod = WorkCenter::new(
        "WC-OUT-ANOD",
        plant.clone(),
        "Outside Process - Milwaukee Anodizing",
        WorkCenterKind::Assembly,
        480,
        d("0.00"),
        d("0.00"),
        cal,
    );
    ops.register_work_center(wc_vf2).unwrap();
    ops.register_work_center(wc_anod).unwrap();

    let routing = Routing {
        id: RoutingId::new("RTG-APX-4418-A"),
        part_id: PartId::new("APX-BRKT-4418"),
        revision: Revision::new("A"),
        plant: plant.clone(),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-HAAS-VF2"),
                description: "Op 10 — CNC Mill Top Profile & Pockets".into(),
                setup_minutes: d("60"),
                run_minutes_per_unit: d("12"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("O04418.nc".into()),
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-HAAS-VF2"),
                description: "Op 20 — CNC Flip, Deck Bottom & Tap M6 Holes".into(),
                setup_minutes: d("60"),
                run_minutes_per_unit: d("8"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: Some("O04418.nc".into()),
            },
            RoutingOperation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-OUT-ANOD"),
                description: "Op 30 — Outside Process MIL-A-8625 Type III Black Anodize".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::ZERO,
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
        ],
    };
    ops.register_routing(routing.clone()).unwrap();

    let wo_id = WorkOrderId::new("WO-KPM-4418");
    let wo_created = ops
        .create_work_order(
            &store,
            &owen,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: PartId::new("APX-BRKT-4418"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::new("RTG-APX-4418-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(d("80.00")),
                planned_start: date(2026, 6, 4),
                planned_due: date(2026, 6, 15),
                git_commit: Some("rev-a-sha".into()),
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("BAR-6061-2X2"),
                    required_qty: Qty::new(d("23.750"), Unit::In),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: d("1.333333"),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .expect("create CNC work order");

    // Quoted revenue = $1,750.00 (10 parts + NRE), quoted cost = $820.00 (~53% quoted GM)
    ops.link_quoted_revenue(
        &store,
        &owen,
        &wo_id,
        d("1750.00"),
        Some(d("820.00")),
        Some("Q-KPM-2026-4418".into()),
    )
    .expect("link quoted revenue");
    ops.release_work_order(&store, &owen, &wo_id, date(2026, 6, 4))
        .expect("release WO");
    ops.issue_kit(
        &store,
        &owen,
        &wo_id,
        date(2026, 6, 4),
        Some(vec![KitIssueLine {
            part_id: PartId::new("BAR-6061-2X2"),
            qty: d("23.750"),
            actual_unit_cost: Some(d("1.333333")),
        }]),
    )
    .expect("issue 23.750 in bar stock kit");

    // Register Haas VF-2 MES station & run SEPARATE Setup (2.0 hr = 120 min) vs Run (3.3 hr = 198 min) timers!
    let mut mes = MesEngine::new("owen-mes");
    let stn_id = StationId::new("STN-VF2-01");
    mes.register_station(
        &store,
        &owen,
        MesStation::new(
            stn_id.clone(),
            company.clone(),
            plant.clone(),
            WorkCenterId::new("WC-HAAS-VF2"),
            "Haas VF-2 Kiosk #1",
            true,
        ),
    )
    .expect("register Haas MES station");
    mes.register_work_order(&store, &owen, wo_created.order.clone(), Some(routing))
        .expect("register WO in MES");
    mes.station_login(&store, &owen, &stn_id, utc(2026, 6, 5, 7, 55))
        .expect("operator login at Haas VF-2 station");

    // Op 10: Setup = 1.25 hr (75 min: 08:00..09:15), Run = 2.00 hr (120 min: 09:15..11:15)
    mes.start_setup(
        &store,
        &owen,
        StartSetupInput {
            station_id: stn_id.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 10,
            parent_serial: None,
            started_at: utc(2026, 6, 5, 8, 0),
            machine_ratio: Some(Decimal::ONE),
        },
    )
    .expect("start Op 10 setup");
    mes.complete_setup(
        &store,
        &owen,
        CompleteSetupInput {
            work_order_id: wo_id.clone(),
            routing_step_seq: 10,
            parent_serial: None,
            completed_at: utc(2026, 6, 5, 9, 15),
        },
    )
    .expect("complete Op 10 setup");
    mes.start_run(
        &store,
        &owen,
        StartRunInput {
            station_id: stn_id.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 10,
            parent_serial: None,
            started_at: utc(2026, 6, 5, 9, 15),
            machine_ratio: Some(Decimal::ONE),
        },
    )
    .expect("start Op 10 run");
    let op10_wip = mes
        .complete_operation_with_wip_posting(
            &store,
            &mut ops,
            &owen,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 10,
                parent_serial: None,
                completed_at: utc(2026, 6, 5, 11, 15),
                good_qty: d("10"),
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
            },
            None,
        )
        .expect("complete Op 10 with live WIP posting");

    assert_eq!(op10_wip.execution.actual_setup_minutes, d("75"));
    assert_eq!(op10_wip.execution.actual_run_minutes, d("120"));
    assert!(
        op10_wip.journal_entries.iter().any(|je| {
            je.lines.iter().any(|l| l.account.as_str() == accounts::INVENTORY_WIP && l.debit > Decimal::ZERO)
                && je.lines.iter().any(|l| l.account.as_str() == accounts::DIRECT_LABOR_APPLIED && l.credit > Decimal::ZERO)
                && je.lines.iter().any(|l| l.account.as_str() == accounts::MACHINE_OVERHEAD_APPLIED && l.credit > Decimal::ZERO)
        }),
        "MES completion MUST post live Direct Labor (5200) + Overhead (5210) into WIP (1310)!"
    );

    // Op 20: Setup = 0.75 hr (45 min: 12:00..12:45 -> total setup 75+45 = 120 min = 2.0 hr!),
    //        Run = 1.30 hr (78 min: 12:45..14:03 -> total run 120+78 = 198 min = 3.3 hr!)
    mes.start_setup(
        &store,
        &owen,
        StartSetupInput {
            station_id: stn_id.clone(),
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            parent_serial: None,
            started_at: utc(2026, 6, 5, 12, 0),
            machine_ratio: Some(Decimal::ONE),
        },
    )
    .expect("start Op 20 setup");
    mes.complete_setup(
        &store,
        &owen,
        CompleteSetupInput {
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            parent_serial: None,
            completed_at: utc(2026, 6, 5, 12, 45),
        },
    )
    .expect("complete Op 20 setup");
    mes.start_run(
        &store,
        &owen,
        StartRunInput {
            station_id: stn_id,
            work_order_id: wo_id.clone(),
            routing_step_seq: 20,
            parent_serial: None,
            started_at: utc(2026, 6, 5, 12, 45),
            machine_ratio: Some(Decimal::ONE),
        },
    )
    .expect("start Op 20 run");
    let op20_wip = mes
        .complete_operation_with_wip_posting(
            &store,
            &mut ops,
            &owen,
            CompleteOperationInput {
                work_order_id: wo_id.clone(),
                routing_step_seq: 20,
                parent_serial: None,
                completed_at: utc(2026, 6, 5, 14, 3),
                good_qty: d("9"),
                scrap_qty: Decimal::ZERO,
                actual_setup_minutes_override: None,
                actual_machine_minutes_override: None,
            },
            None,
        )
        .expect("complete Op 20 with live WIP posting");
    assert_eq!(
        op10_wip.execution.actual_setup_minutes + op20_wip.execution.actual_setup_minutes,
        d("120"),
        "Total clocked Setup = 2.0 hr (120 min)"
    );
    assert_eq!(
        op10_wip.execution.actual_run_minutes + op20_wip.execution.actual_run_minutes,
        d("198"),
        "Total clocked Run = 3.3 hr (198 min)"
    );

    // Scrap 1 part at Op 20 + Remake pulling +2.375" extra bar stock!
    let scrap_remake = ops
        .record_scrap_and_remake(
            &store,
            &owen,
            &wo_id,
            ScrapAndRemakeInput {
                seq: 20,
                scrap_qty: Decimal::ONE,
                reason: "M6 tap snapped in blind hole on part #10".into(),
                scrap_date: date(2026, 6, 5),
                replacement_materials: vec![ReplacementMaterialInput {
                    part_id: PartId::new("BAR-6061-2X2"),
                    qty: Qty::new(d("2.375"), Unit::In),
                    unit_standard_cost: Some(d("1.333333")),
                    storage_location: None,
                }],
                accrued_unit_wip_cost_override: None,
            },
        )
        .expect("record scrap & remake");
    assert_eq!(scrap_remake.summary.qty_remake, Decimal::ONE);
    assert_eq!(scrap_remake.summary.gross_qty_to_start, d("11"));
    assert_eq!(
        scrap_remake.record.replacement_requirements[0].additional_qty,
        Qty::new(d("2.375"), Unit::In)
    );
    // Cut +2.375" remake blank from REM-H88412-01 and machine the 1 remake part!
    ops.issue_kit(
        &store,
        &owen,
        &wo_id,
        date(2026, 6, 6),
        Some(vec![KitIssueLine {
            part_id: PartId::new("BAR-6061-2X2"),
            qty: d("2.375"),
            actual_unit_cost: Some(d("1.333333")),
        }]),
    )
    .expect("issue +2.375 in remake bar");
    ops.confirm_operation(
        &store,
        &owen,
        &wo_id,
        OperationConfirmationInput {
            seq: 20,
            actual_setup_minutes: Decimal::ZERO,
            actual_run_minutes: d("20"),
            actual_labor_minutes: d("20"),
            actual_machine_minutes: d("20"),
            good_qty: Decimal::ONE,
            scrap_qty: Decimal::ZERO,
            scrap_reason: None,
            confirmed_at: date(2026, 6, 6),
        },
    )
    .expect("machine remake part");

    // ------------------------------------------------------------------------
    // 5. Outside processing (541 -> 1315 -> 101-SUB) to Milwaukee Anodizing ($150 min lot = $15/pc)
    //    with StockLedger reconcile().is_reconciled == true (0.00 variance)!
    // ------------------------------------------------------------------------
    let sub_store = InMemoryEventStore::new();
    let mut sub_policy = LedgerPolicy::new(Currency::USD).with_writer("owen-subcon");
    sub_policy.parts.insert(
        PartId::new("APX-BRKT-4418"),
        PartValuationConfig::new(
            "APX-BRKT-4418",
            Unit::Ea,
            ValuationMethod::Fifo,
            InventoryClass::Wip,
            Currency::USD,
        ),
    );
    // Seed 10 machined WIP brackets @ $60.00/pc = $600.00 into WIP before sending out for anodizing
    LedgerService::post_movement(
        &sub_store,
        &owen,
        &sub_policy,
        MovementRequest::goods_receipt_po(
            "KPM",
            "MKE-01",
            "WIP",
            "APX-BRKT-4418",
            Qty::each(10),
            d("60.00"),
            date(2026, 6, 6),
            "WO-KPM-4418-PRE-ANOD",
        ),
    )
    .expect("seed 10 WIP brackets");

    // Mvt 541: Transfer 10 parts to Milwaukee Anodizing -> Dr 1315 / Cr 1310 ($600.00)
    LedgerService::post_movement(
        &sub_store,
        &owen,
        &sub_policy,
        MovementRequest::transfer_to_subcontractor(
            "KPM",
            "MKE-01",
            "WIP",
            "APX-BRKT-4418",
            "V-MILW-ANOD",
            Qty::each(10),
            date(2026, 6, 7),
            "PO-MILW-ANOD-541",
        )
        .with_dest_location("SUBCON"),
    )
    .expect("541 transfer to Milwaukee Anodizing");

    let mid_ledger = StockLedger::project(&sub_store, &company).expect("mid subcon ledger");
    let mid_rec = mid_ledger.reconcile();
    assert!(mid_rec.is_reconciled && mid_rec.difference == Decimal::ZERO);
    assert_eq!(mid_rec.gl_at_subcontractor_1315, d("600.00"));

    // Mvt 101-SUB: Receive 10 anodized parts back with $150.00 min lot fee ($15.00/pc capitalized!)
    LedgerService::post_movement(
        &sub_store,
        &owen,
        &sub_policy,
        MovementRequest::receive_from_subcontractor(
            "KPM",
            "MKE-01",
            "WIP",
            "APX-BRKT-4418",
            "V-MILW-ANOD",
            Qty::each(10),
            d("150.00"),
            date(2026, 6, 10),
            "CERT-MILW-ANOD-901",
        )
        .with_source_transit("MKE-01", "SUBCON"),
    )
    .expect("101-SUB receive from Milwaukee Anodizing");

    let post_sub_ledger = StockLedger::project(&sub_store, &company).expect("post subcon ledger");
    let post_rec = post_sub_ledger.reconcile();
    assert!(
        post_rec.is_reconciled,
        "Outside processing 541 -> 1315 -> 101-SUB MUST reconcile with 0.00 variance: {post_rec:?}"
    );
    assert_eq!(post_rec.difference, Decimal::ZERO);
    assert_eq!(post_rec.gl_at_subcontractor_1315, Decimal::ZERO);
    assert_eq!(
        post_rec.gl_wip_1310,
        d("750.00"),
        "10 parts * ($60 WIP + $15/pc Milwaukee Anodizing capitalized) = $750.00!"
    );
    let wip_key = StockKey::new(
        "KPM",
        "MKE-01",
        "WIP",
        "APX-BRKT-4418",
        StockBucket::Unrestricted,
        None,
        None,
    );
    let layers = post_sub_ledger.fifo_layers(&wip_key);
    assert_eq!(layers[0].unit_cost, d("75.00"), "$60 + $15/pc = $75.00/pc capitalized WIP!");

    // Also record outside processing + complete job inside OpsEngine for the Quoted-vs-Actual Job Costing Sheet!
    ops.send_to_outside_process(
        &store,
        &owen,
        OutsideProcessSendInput {
            work_order_id: wo_id.clone(),
            seq: 30,
            vendor_id: "V-MILW-ANOD".into(),
            qty: d("10"),
            transferred_wip_value: d("580.00"),
            sent_date: date(2026, 6, 7),
            po_ref: Some("PO-MILW-ANOD-541".into()),
            process_spec: Some("MIL-A-8625 Type III Black".into()),
        },
    )
    .expect("Ops send outside process");
    ops.receive_from_outside_process(
        &store,
        &owen,
        OutsideProcessReceiptInput {
            work_order_id: wo_id.clone(),
            seq: 30,
            vendor_id: "V-MILW-ANOD".into(),
            qty_received: d("10"),
            outside_service_cost: d("150.00"),
            release_wip_at_subcontractor: None,
            received_date: date(2026, 6, 10),
            cert_ref: Some("CERT-MILW-ANOD-901".into()),
            vendor_invoice_ref: Some("INV-MILW-901".into()),
        },
    )
    .expect("Ops receive outside process");
    ops.complete_order(
        &store,
        &owen,
        &wo_id,
        CompleteOrderInput {
            good_qty: d("10"),
            completion_date: date(2026, 6, 11),
            backflush_remaining: false,
        },
    )
    .expect("complete WO");
    ops.close_order(&store, &owen, &wo_id, date(2026, 6, 11))
        .expect("close WO");

    // ------------------------------------------------------------------------
    // 6. Subtractive mid-job Rev B ECO on renamed solids (`Bracket_RevA` vs `Bracket_RevB` with added metal):
    //    3 machined -> ScrapWip (`SUBTRACTIVE_REWORK_IMPOSSIBLE`), 7 raw blanks -> $0 cutover (`UseAsIs`),
    //    plus Customer Change Order delta!
    // ------------------------------------------------------------------------
    let eco_store = InMemoryEventStore::new();
    let rev_a_scene = finalize_scene(
        vec![box_solid("Bracket_RevA", [0.0, 0.0, 0.0], [50.0, 40.0, 12.0], None).unwrap()],
        json!({"rev": "A"}),
    )
    .unwrap();
    let rev_b_scene = finalize_scene(
        vec![box_solid("Bracket_RevB", [0.0, 0.0, 0.0], [50.0, 40.0, 18.0], None).unwrap()],
        json!({"rev": "B"}),
    )
    .unwrap();

    // Create an in-flight Rev A work order for the ECO blast-radius scan
    let mut eco_ops = OpsEngine::new("eco-ops");
    eco_ops
        .register_work_center(WorkCenter::new(
            "WC-HAAS-VF2",
            plant.clone(),
            "Haas VF-2",
            WorkCenterKind::Cnc,
            480,
            d("65"),
            d("45"),
            BusinessCalendar::standard_mon_fri("KPM-MKE"),
        ))
        .unwrap();
    eco_ops
        .register_routing(Routing {
            id: RoutingId::new("RTG-ECO-A"),
            part_id: PartId::new("APX-BRKT-4418"),
            revision: Revision::new("A"),
            plant: plant.clone(),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-HAAS-VF2"),
                description: "Mill Rev A".into(),
                setup_minutes: d("60"),
                run_minutes_per_unit: d("15"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        })
        .unwrap();
    let mid_wo_id = WorkOrderId::new("WO-MIDJOB-REVA");
    eco_ops
        .create_work_order(
            &eco_store,
            &owen,
            CreateWorkOrderInput {
                id: mid_wo_id.clone(),
                company: company.clone(),
                plant: plant.clone(),
                part_id: PartId::new("APX-BRKT-4418"),
                revision: Revision::new("A"),
                planned_qty: Qty::each(10),
                routing_id: RoutingId::new("RTG-ECO-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(d("85.00")),
                planned_start: date(2026, 6, 8),
                planned_due: date(2026, 6, 15),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("BAR-6061-2X2"),
                    required_qty: Qty::each(10),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: d("30.00"),
                    storage_location: StorageLocation::new("RAW"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
    eco_ops
        .release_work_order(&eco_store, &owen, &mid_wo_id, date(2026, 6, 8))
        .unwrap();
    eco_ops
        .issue_kit(&eco_store, &owen, &mid_wo_id, date(2026, 6, 8), None)
        .unwrap();
    eco_ops
        .confirm_operation(
            &eco_store,
            &owen,
            &mid_wo_id,
            OperationConfirmationInput {
                seq: 10,
                actual_setup_minutes: d("60"),
                actual_run_minutes: d("60"),
                actual_labor_minutes: d("120"),
                actual_machine_minutes: d("120"),
                good_qty: d("3"),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: date(2026, 6, 9),
            },
        )
        .unwrap();

    let eco_ledger = StockLedger::project(&eco_store, &company).unwrap();
    let mut ecm = EcmEngine::new("owen-ecm");
    let eco_id = EcoId::new("ECO-APX-REVB");
    ecm.draft_eco(
        &eco_store,
        &owen,
        DraftEcoInput {
            id: eco_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::new("APX-BRKT-4418"),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "Apex Rev B thickened mounting flange (+6 mm)".into(),
            description: "Adds +12,000 mm³ solid aluminum to flange mid-run".into(),
            reason: EcoReason::CustomerRequest,
            interchangeability: Interchangeability::NonInterchangeable,
            wbs_id: None,
            effective_date: date(2026, 6, 9),
            serial_from: None,
            git_commit: None,
            currency: Currency::USD,
            before_bom: vec![RevisionBomLine::new(
                10,
                "BAR-6061-2X2",
                Qty::each(1),
                d("30.00"),
            )],
            after_bom: vec![RevisionBomLine::new(
                10,
                "BAR-6061-2X2",
                Qty::each(1),
                d("32.00"),
            )],
            before_unit_cost: Some(d("85.00")),
            after_unit_cost: Some(d("87.00")),
            before_scene: None,
            after_scene: None,
            rework_cost_per_unit: Some(d("20.00")), // MUST be ignored — cannot add metal on a CNC mill!
        },
    )
    .expect("draft Rev B ECO");

    let mut splits = BTreeMap::new();
    splits.insert(
        mid_wo_id.clone(),
        WorkOrderOpSplit {
            affected_op_seq: Some(10),
            qty_past_affected_op: d("3"),
            qty_raw_unstarted: d("7"),
        },
    );
    let mid_wo = eco_ops.work_order(&mid_wo_id).unwrap().clone();
    let wos = [mid_wo];
    let mut br_input =
        BlastRadiusInput::with_scenes(&rev_a_scene, &rev_b_scene, &eco_ledger, &[], &wos);
    br_input.options = BlastRadiusOptions {
        process_kind: ManufacturingProcessKind::SubtractiveCnc,
        wip_op_splits: splits,
        replacement_bar_stock_unit_cost: Some(d("32.00")),
        change_order_setup_reprogram_fee: Some(d("185.00")),
        change_order_markup_pct: Some(d("20")),
        use_name_fallback_compare: true,
        ..BlastRadiusOptions::default()
    };

    let analyzed_eco = ecm
        .analyze_blast_radius(&eco_store, &owen, &eco_id, &br_input)
        .expect("analyze subtractive Rev B ECO");
    let report = analyzed_eco.eco.blast_radius.as_ref().unwrap();
    let geo = report.geometry.as_ref().unwrap();
    assert_eq!((geo.changed_count, geo.added_count, geo.removed_count), (1, 0, 0));
    assert!(geo.added_mm3.unwrap() > 11_000.0);

    let awo = &report.affected_work_orders[0];
    assert_eq!(awo.recommended_disposition, WipDisposition::ScrapWip);
    assert!(
        awo.rationale.contains(SUBTRACTIVE_REWORK_IMPOSSIBLE_REASON),
        "Subtractive CNC adding material MUST cite SUBTRACTIVE_REWORK_IMPOSSIBLE: {}",
        awo.rationale
    );
    let wip_split = awo.wip_split.as_ref().unwrap();
    assert_eq!(wip_split.qty_past_affected_op, d("3"));
    assert_eq!(wip_split.past_op_disposition, WipDisposition::ScrapWip);
    assert_eq!(wip_split.qty_raw_unstarted, d("7"));
    assert_eq!(wip_split.raw_unstarted_disposition, StockDisposition::UseAsIs);
    let co_delta = report.customer_change_order_delta.as_ref().unwrap();
    assert_eq!(co_delta.scrapped_wip_qty, d("3"));
    assert_eq!(co_delta.cutover_unstarted_qty, d("7"));
    assert!(co_delta.total_quote_delta > Decimal::ZERO);

    // ------------------------------------------------------------------------
    // 7. Quality & Honest Certs:
    //    - `validate_coc_readiness` fails closed (`COC_EVIDENCE_MISSING`) pre-inspection
    //    - Expired gauge rejected (`GAUGE_CALIBRATION_EXPIRED`)
    //    - Valid calibrated gauge inspection passes -> AS9102 FAI PDF + Honest CoC PDF +
    //      Merged Shipment Cert Packet PDF (`merge_pdf_bytes`)!
    // ------------------------------------------------------------------------
    let mut qm = QualityEngine::new("owen-qm");
    qm.set_require_registered_gauges(true);

    let plan_id = InspectionPlanId::new("IP-APX-4418-A");
    qm.register_plan(InspectionPlan {
        id: plan_id.clone(),
        part_id: PartId::new("APX-BRKT-4418"),
        revision: Revision::new("A"),
        stage: InspectionStage::FinalFat,
        title: "APX-BRKT-4418 Rev A Final Inspection Plan".into(),
        characteristics: vec![
            Characteristic::symmetric("CH-01", "Overall Length", d("2.1250"), d("0.0050"), Unit::In)
                .with_critical(true)
                .with_drawing_zone("B3"),
            Characteristic::diameter("CH-02", "Sensor Bore Dia", d("0.5000"), d("-0.0010"), d("0.0010"), Unit::In)
                .with_critical(true)
                .with_drawing_zone("C4"),
        ],
        required_digital_checks: vec![],
        atex_certificate_ref: None,
    })
    .expect("register inspection plan");

    // Fail-closed CoC check BEFORE any inspection exists -> COC_EVIDENCE_MISSING!
    let pre_coc_err = qm
        .validate_coc_readiness(wo_id.as_str())
        .expect_err("Pre-inspection CoC MUST fail closed with COC_EVIDENCE_MISSING!");
    assert!(
        pre_coc_err.to_string().contains("COC_EVIDENCE_MISSING"),
        "Pre-inspection CoC MUST fail closed with COC_EVIDENCE_MISSING: {pre_coc_err}"
    );

    // Register ONE expired gauge (expired 2026-01-31) and ONE valid NIST-calibrated gauge (due 2027-01-15)
    qm.register_gauge(
        &store,
        &owen,
        company.clone(),
        plant.clone(),
        GaugeRecord {
            gauge_id: "MIC-EXPIRED-09".into(),
            name: "Mitutoyo 2-3in Micrometer (EXPIRED)".into(),
            serial_no: "MIT-09-OLD".into(),
            calibration_due_date: date(2026, 1, 31),
            cert_ref: "NIST-2025-OLD".into(),
        },
    )
    .expect("register expired gauge");
    qm.register_gauge(
        &store,
        &owen,
        company.clone(),
        plant.clone(),
        GaugeRecord {
            gauge_id: "MIC-CAL-01".into(),
            name: "Mitutoyo Quantumike 0-3in".into(),
            serial_no: "MIT-26-4410".into(),
            calibration_due_date: date(2027, 1, 15),
            cert_ref: "NIST-2026-8841".into(),
        },
    )
    .expect("register calibrated gauge");

    // Attempt inspection using EXPIRED gauge -> MUST fail closed with GAUGE_CALIBRATION_EXPIRED!
    let expired_err = qm
        .record_inspection(
            &store,
            &owen,
            RecordInspectionInput {
                id: "INSP-EXPIRED-ATTEMPT".into(),
                company: company.clone(),
                plant: plant.clone(),
                plan_id: plan_id.clone(),
                lot_id: Some(LotId::new("AL6061-H88412")),
                serial_no: Some(SerialNo::new("APX-SN-001")),
                work_order_id: Some(wo_id.as_str().into()),
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: date(2026, 6, 11),
                git_commit: Some("rev-a-sha".into()),
                digital_checks: vec![],
                measurements: vec![PhysicalMeasurement {
                    characteristic_id: "CH-01".into(),
                    sample_no: 1,
                    measured: Qty::new(d("2.1251"), Unit::In),
                    is_coupon: false,
                    gauge_id: Some("MIC-EXPIRED-09".into()),
                    notes: None,
                }],
            },
        )
        .expect_err("Expired gauge MUST be rejected!");
    assert!(
        expired_err.to_string().contains("GAUGE_CALIBRATION_EXPIRED"),
        "expected GAUGE_CALIBRATION_EXPIRED, got {expired_err}"
    );

    // Record valid calibrated inspection with MIC-CAL-01 -> PASS!
    let valid_insp = qm
        .record_inspection(
            &store,
            &owen,
            RecordInspectionInput {
                id: "INSP-FAI-4418-01".into(),
                company: company.clone(),
                plant: plant.clone(),
                plan_id: plan_id.clone(),
                lot_id: Some(LotId::new("AL6061-H88412")),
                serial_no: Some(SerialNo::new("APX-SN-001")),
                work_order_id: Some(wo_id.as_str().into()),
                purchase_order_id: None,
                wbs_id: None,
                inspected_at: date(2026, 6, 11),
                git_commit: Some("rev-a-sha".into()),
                digital_checks: vec![],
                measurements: vec![
                    PhysicalMeasurement {
                        characteristic_id: "CH-01".into(),
                        sample_no: 1,
                        measured: Qty::new(d("2.1252"), Unit::In),
                        is_coupon: false,
                        gauge_id: Some("MIC-CAL-01".into()),
                        notes: None,
                    },
                    PhysicalMeasurement {
                        characteristic_id: "CH-02".into(),
                        sample_no: 1,
                        measured: Qty::new(d("0.5003"), Unit::In),
                        is_coupon: false,
                        gauge_id: Some("MIC-CAL-01".into()),
                        notes: None,
                    },
                ],
            },
        )
        .expect("record valid calibrated inspection");
    assert_eq!(valid_insp.record.verdict, InspectionVerdict::Pass);

    let post_coc = qm
        .validate_coc_readiness(wo_id.as_str())
        .expect("CoC must be ready after valid calibrated inspection");
    assert_eq!(post_coc.physical_measurement_count, 2);

    // Build real AS9102 FAI data package & render AS9102 FAI PDF + Honest CoC PDF + Merged Shipment Cert Packet PDF!
    let fai_pkg = qm
        .build_as9102_fai(BuildAs9102FaiInput {
            fai_report_number: "FAI-KPM-4418-01".into(),
            work_order_id: wo_id.as_str().into(),
            part_name: "Sensor Mounting Bracket".into(),
            organization_name: "Kowalski Precision Machining LLC".into(),
            fai_date: date(2026, 6, 11),
            prepared_by: "Owen Kowalski".into(),
            full_fai: true,
            sub_assembly_part_numbers: vec![],
            material_certs: vec![As9102MaterialCert {
                material_spec: "AMS-QQ-A-250/11 6061-T6".into(),
                part_or_alloy: "6061-T6 Aluminum Bar".into(),
                heat_lot_number: LotId::new("AL6061-H88412"),
                supplier_name: "Ryerson Metals Milwaukee".into(),
                mtr_cert_ref: "MTR-RYERSON-H88412.pdf".into(),
                received_date: Some(date(2026, 6, 3)),
            }],
            outside_process_certs: vec![As9102OutsideProcessCert {
                process_name: "Black Hard Anodize".into(),
                process_spec: "MIL-A-8625 Type III Class 2 Black".into(),
                vendor_name: "Milwaukee Anodizing Co.".into(),
                cert_ref: "CERT-MILW-ANOD-901".into(),
                lot_or_batch_ref: Some("LOT-ANOD-901".into()),
                completed_date: Some(date(2026, 6, 10)),
            }],
            functional_test_refs: vec![],
            require_mtr_certs: true,
        })
        .expect("build AS9102 FAI package");
    assert_eq!(fai_pkg.form3.passed_characteristics, 2);
    assert_eq!(fai_pkg.form3.failed_characteristics, 0);

    let mfr_addr = PartyAddress {
        name: "Kowalski Precision Machining LLC".into(),
        attention: Some("Owen Kowalski".into()),
        street: "4410 W Bluemound Rd".into(),
        city: "Milwaukee".into(),
        state: "WI".into(),
        postal_code: "53208".into(),
        country_iso2: "US".into(),
        tax_id: Some("39-4418201".into()),
        email: None,
        phone: Some("414-555-0188".into()),
    };
    let apex_addr = PartyAddress {
        name: "Apex Automation Robotics Inc.".into(),
        attention: Some("QA Receiving".into()),
        street: "9200 Industrial Pkwy".into(),
        city: "Waukesha".into(),
        state: "WI".into(),
        postal_code: "53186".into(),
        country_iso2: "US".into(),
        tax_id: None,
        email: None,
        phone: None,
    };
    let fai_pdf = render_as9102_fai_pdf(&As9102FaiDoc {
        branding: kowalski_branding(),
        customer: apex_addr.clone(),
        inspection_date: date(2026, 6, 11),
        inspector_name: "Owen Kowalski".into(),
        form1: As9102Form1 {
            fai_report_number: "FAI-KPM-4418-01".into(),
            part_number: "APX-BRKT-4418".into(),
            part_name: "Sensor Mounting Bracket".into(),
            serial_number: Some("APX-SN-001".into()),
            part_revision_level: "A".into(),
            drawing_number: "DWG-APX-4418".into(),
            drawing_revision_level: "A".into(),
            additional_changes: None,
            manufacturing_process_ref: "WO-KPM-4418".into(),
            supplier_code: Some("KPM-WI".into()),
            purchase_order_number: Some("APX-PO-2026-4418".into()),
            detail_or_assembly: "Detail".into(),
            full_or_partial_fai: "Full FAI".into(),
            reason_for_fai: Some("First production lot".into()),
            sub_assemblies: vec![],
            prepared_by: "Owen Kowalski".into(),
            prepared_date: date(2026, 6, 11),
            reviewed_by: None,
            reviewed_date: None,
            customer_approval: None,
            customer_approval_date: None,
        },
        form2: As9102Form2 {
            materials: vec![As9102MaterialRecord {
                material_name: "6061-T6 Aluminum Bar".into(),
                specification_number: "AMS-QQ-A-250/11".into(),
                material_code: Some("BAR-6061-2X2".into()),
                supplier: "Ryerson Metals Milwaukee".into(),
                heat_or_lot_number: "AL6061-H88412".into(),
                mtr_certificate_number: "MTR-RYERSON-H88412".into(),
                customer_approved_supplier: true,
            }],
            special_processes: vec![As9102SpecialProcessRecord {
                process_name: "Black Hard Anodize".into(),
                specification_number: "MIL-A-8625 Type III Class 2".into(),
                processor_name: "Milwaukee Anodizing Co.".into(),
                certificate_number: "CERT-MILW-ANOD-901".into(),
                customer_approved_processor: true,
            }],
            functional_tests: vec![],
            comments: vec!["DFARS melt country: US".into()],
        },
        form3_characteristics: vec![
            As9102Characteristic {
                char_no: "1".into(),
                reference_location: "B3".into(),
                characteristic_designator: Some("KPC".into()),
                requirement_description: "Overall Length 2.1250 +/-0.0050 in".into(),
                nominal: d("2.1250"),
                tolerance_plus: d("0.0050"),
                tolerance_minus: d("0.0050"),
                unit: "in".into(),
                measured: d("2.1252"),
                gauge_id: "MIC-CAL-01".into(),
                gauge_description: Some("Mitutoyo Quantumike 0-3in".into()),
                calibration_expiry: date(2027, 1, 15),
                non_conformance_number: None,
                notes: None,
            },
            As9102Characteristic {
                char_no: "2".into(),
                reference_location: "C4".into(),
                characteristic_designator: Some("KPC".into()),
                requirement_description: "Sensor Bore Dia 0.5000 +/-0.0010 in".into(),
                nominal: d("0.5000"),
                tolerance_plus: d("0.0010"),
                tolerance_minus: d("0.0010"),
                unit: "in".into(),
                measured: d("0.5003"),
                gauge_id: "MIC-CAL-01".into(),
                gauge_description: Some("Mitutoyo Quantumike 0-3in".into()),
                calibration_expiry: date(2027, 1, 15),
                non_conformance_number: None,
                notes: None,
            },
        ],
        page_size_a4: false,
    })
    .expect("render AS9102 FAI PDF");

    let coc_pdf = render_coc_pdf(&CertificateOfConformanceData {
        certificate_id: "COC-KPM-4418-01".into(),
        issue_date: date(2026, 6, 11),
        serial_no: SerialNo::new("APX-SN-001"),
        part_id: PartId::new("APX-BRKT-4418"),
        part_description: "Sensor Mounting Bracket".into(),
        revision: Revision::new("A"),
        work_order_id: wo_id.as_str().into(),
        sales_order_id: Some("SO-KPM-4418".into()),
        customer_po: Some("APX-PO-2026-4418".into()),
        wbs_id: None,
        git_commit: Some("rev-a-sha".into()),
        manufacturer: mfr_addr,
        customer: apex_addr,
        as_built_genealogy: vec![AsBuiltComponentLot {
            bom_position: "10".into(),
            part_id: PartId::new("BAR-6061-2X2"),
            revision: Revision::new("A"),
            description: "6061-T6 Bar Stock (Ryerson MTR)".into(),
            lot_id: LotId::new("AL6061-H88412"),
            child_serial_no: None,
            supplier_or_plant: "Ryerson Metals Milwaukee".into(),
            quantity: Qty::new(d("2.375"), Unit::In),
        }],
        inspections: vec![valid_insp.record],
        conformance_statement:
            "Certified manufactured and inspected per APX-PO-2026-4418 and DWG-APX-4418 Rev A."
                .into(),
        qa_sign_off: QaSignOff {
            qa_engineer_name: "Owen Kowalski".into(),
            qa_title: "President / Quality Manager".into(),
            inspector_id: "owen.kowalski".into(),
            signed_date: date(2026, 6, 11),
            quality_standard: Some("AS9100D / AS9102 Rev C".into()),
            atex_or_cert_ref: Some("CERT-MILW-ANOD-901".into()),
        },
        qr_uri_override: None,
        page_size_a4: false,
    })
    .expect("render Honest CoC PDF");

    // Merge AS9102 FAI PDF + Honest CoC PDF into ONE Shipment Cert Packet PDF!
    let merged_packet = merge_pdf_bytes(&[&fai_pdf, &coc_pdf]).expect("merge shipment cert packet");
    assert!(merged_packet.starts_with(b"%PDF-"));
    assert!(merged_packet.len() > fai_pdf.len());
    let merged_text = extract_pdf_text(&merged_packet);
    assert!(merged_text.contains("FAI-KPM-4418-01"));
    assert!(merged_text.contains("COC-KPM-4418-01"));
    assert!(merged_text.contains("AL6061-H88412"));

    // ------------------------------------------------------------------------
    // 8. Partial invoicing retaining BOTH invoice IDs on quote + Quoted-vs-Actual JobCostingSheet
    //    showing realistic ~50–60% margin (NEVER fake 98.03%!)
    // ------------------------------------------------------------------------
    create_estimate(
        &ws,
        CreateEstimateV2Request {
            estimate_id: "EST-KPM-4418".into(),
            date: date(2026, 6, 1),
            valid_until: Some(date(2026, 7, 1)),
            customer_id: "CUST-APEX".into(),
            customer_name: "Apex Automation Robotics Inc.".into(),
            mode: EstimateMode::Standard,
            lines: vec![
                InvoiceLineV2 {
                    part_id: "APX-BRKT-4418".into(),
                    description: "APX-BRKT-4418 Rev A Machined Bracket".into(),
                    quantity: d("10"),
                    unit_price: d("140.00"),
                    is_service: false,
                    revenue_account: Some("4000".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                },
                InvoiceLineV2 {
                    part_id: "NRE-CAM-4418".into(),
                    description: "Setup & CAM Programming NRE".into(),
                    quantity: d("1"),
                    unit_price: d("350.00"),
                    is_service: true,
                    revenue_account: Some("4300".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                },
            ],
            estimated_tax: None,
            sign_off: sign(),
        },
    )
    .expect("create KPM estimate");

    // Partial Invoice #1: Ship 6 brackets + NRE
    create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "INV-KPM-4418-1".into(),
            date: date(2026, 6, 11),
            due_date: Some(date(2026, 7, 11)),
            customer_id: "CUST-APEX".into(),
            customer_name: "Apex Automation Robotics Inc.".into(),
            shipment_id: None,
            estimate_id: Some("EST-KPM-4418".into()),
            selected_option_index: None,
            customer_po: Some("APX-PO-2026-4418".into()),
            revenue_account: None,
            lines: vec![
                InvoiceLineV2 {
                    part_id: "APX-BRKT-4418".into(),
                    description: "Partial Shipment 1/2 (6 of 10 pcs)".into(),
                    quantity: d("6"),
                    unit_price: d("140.00"),
                    is_service: false,
                    revenue_account: Some("4000".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                },
                InvoiceLineV2 {
                    part_id: "NRE-CAM-4418".into(),
                    description: "Setup & CAM Programming NRE".into(),
                    quantity: d("1"),
                    unit_price: d("350.00"),
                    is_service: true,
                    revenue_account: Some("4300".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                },
            ],
            dimensions: None,
            tax_amount: None,
            tax_note: "WI manufacturing resale exempt".into(),
            sign_off: sign(),
        },
    )
    .expect("partial invoice #1");

    // Partial Invoice #2: Ship remaining 4 brackets
    create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "INV-KPM-4418-2".into(),
            date: date(2026, 6, 14),
            due_date: Some(date(2026, 7, 14)),
            customer_id: "CUST-APEX".into(),
            customer_name: "Apex Automation Robotics Inc.".into(),
            shipment_id: None,
            estimate_id: Some("EST-KPM-4418".into()),
            selected_option_index: None,
            customer_po: Some("APX-PO-2026-4418".into()),
            revenue_account: None,
            lines: vec![InvoiceLineV2 {
                part_id: "APX-BRKT-4418".into(),
                description: "Partial Shipment 2/2 (4 of 10 pcs)".into(),
                quantity: d("4"),
                unit_price: d("140.00"),
                is_service: false,
                revenue_account: Some("4000".into()),
                deduction_expense_account: None,
                dimensions: None,
                option_label: None,
            }],
            dimensions: None,
            tax_amount: None,
            tax_note: "WI manufacturing resale exempt".into(),
            sign_off: sign(),
        },
    )
    .expect("partial invoice #2");

    let estimates = list_estimates(&ws).expect("list estimates");
    let kpm_est = estimates
        .iter()
        .find(|e| e.estimate_id == "EST-KPM-4418")
        .expect("EST-KPM-4418");
    assert_eq!(
        kpm_est.converted_invoice_ids,
        vec!["INV-KPM-4418-1".to_string(), "INV-KPM-4418-2".to_string()],
        "Partial invoicing MUST retain BOTH invoice IDs on the quote!"
    );

    // Quoted-vs-Actual Job Costing Sheet: realistic ~50–60% margin (NEVER fake 98.03%!)
    let wo_final = ops.work_order(&wo_id).unwrap();
    let sheet = compute_job_costing_sheet(wo_final, &store).expect("compute JobCostingSheet");
    assert_eq!(sheet.actual_setup_minutes, d("120"), "2.0 hr setup tracked");
    assert_eq!(sheet.actual_run_minutes, d("218"), "3.3 hr run + 20 min remake");
    assert!(sheet.actual_total_labor_cost > d("300.00"));
    assert!(sheet.actual_machine_overhead_cost > d("200.00"));
    assert_eq!(sheet.outside_processing_cost, d("150.00"));
    assert_eq!(sheet.qty_remake, Decimal::ONE);
    let actual_gm = sheet.actual_gross_margin_pct.expect("actual GM %");
    assert!(
        actual_gm >= d("45.00") && actual_gm <= d("65.00"),
        "Quoted-vs-Actual JobCostingSheet margin MUST be realistic ~50–60% (NEVER fake 98.03%!), got {actual_gm}%"
    );
}
