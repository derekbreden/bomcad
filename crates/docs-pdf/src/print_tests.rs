use std::io::Read;

use bomcad_erp_core::{
    CompanyBranding, CompanyCode, Currency, LotId, PartId, PlantId, Qty, Revision, SerialNo, Unit,
};
use bomcad_quality::{
    Characteristic, CheckVerdict, DigitalCheckEvidence, DigitalCheckKind, InspectionPlan,
    InspectionPlanId, InspectionRecord, InspectionStage, PhysicalMeasurement,
    RecordInspectionInput,
};
use chrono::NaiveDate;
use flate2::read::ZlibDecoder;
use rust_decimal::Decimal;

use crate::{
    amount_to_check_words, merge_pdf_bytes, render_as9102_fai_pdf, render_bank_recon_pdf,
    render_coc_pdf, render_packing_slip_pdf, render_quote_pdf, render_voucher_check_pdf,
    resolved_quality_standard_badge, validate_coc_doc, As9102Characteristic, As9102FaiDoc,
    As9102Form1, As9102Form2, As9102MaterialRecord, As9102SpecialProcessRecord, BankReconPdfDoc,
    CertificateOfConformanceData, CheckStubLine, HandlingUnit, MicrLine, PackingSlipData,
    PackingSlipLine, PartyAddress, PdfError, QaSignOff, QtyBreakTier, QuoteKind, QuoteLineItem,
    QuotePdfDoc, QuotePricing, ReconLineItem, VoucherCheckDoc,
};

fn d(s: &str) -> Decimal {
    s.parse().expect("valid decimal")
}

fn nd(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn decompress_all_pdf_streams(pdf: &[u8]) -> (usize, String) {
    assert!(pdf.starts_with(b"%PDF-1.7"), "PDF must start with %PDF-1.7");
    let raw_lossy = String::from_utf8_lossy(pdf);
    assert!(raw_lossy.contains("xref"), "PDF must contain xref");
    assert!(raw_lossy.contains("startxref"), "PDF must contain startxref");
    assert!(raw_lossy.contains("%%EOF"), "PDF must contain %%EOF");

    // Extract page count from root /Pages `/Count N`.
    let mut page_count = 0usize;
    if let Some(pos) = raw_lossy.find("/Type /Pages") {
        let slice = &raw_lossy[pos..];
        if let Some(cpos) = slice.find("/Count ") {
            let after = &slice[cpos + 7..];
            let digits: String = after
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            page_count = digits.parse().unwrap_or(0);
        }
    }

    // Collect every stream (Flate-decompressed or plain) that contains PDF text operators.
    let mut combined = String::new();
    let mut pos = 0usize;
    while let Some(rel) = find_sub(&pdf[pos..], b"stream") {
        let st = pos + rel + 6;
        let data_start = if pdf.get(st) == Some(&b'\r') && pdf.get(st + 1) == Some(&b'\n') {
            st + 2
        } else if matches!(pdf.get(st), Some(b'\n' | b'\r')) {
            st + 1
        } else {
            pos = st;
            continue;
        };
        let Some(end_rel) = find_sub(&pdf[data_start..], b"endstream") else {
            break;
        };
        let mut chunk = &pdf[data_start..data_start + end_rel];
        if chunk.ends_with(b"\r\n") {
            chunk = &chunk[..chunk.len() - 2];
        } else if chunk.ends_with(b"\n") || chunk.ends_with(b"\r") {
            chunk = &chunk[..chunk.len() - 1];
        }

        let mut decoded = Vec::new();
        let mut decoder = ZlibDecoder::new(chunk);
        if decoder.read_to_end(&mut decoded).is_ok() {
            let txt = String::from_utf8_lossy(&decoded);
            if txt.contains("Tj") || txt.contains("BT") {
                combined.push_str(&txt);
                combined.push('\n');
            }
        } else {
            let txt = String::from_utf8_lossy(chunk);
            if txt.contains("Tj") || txt.contains("BT") {
                combined.push_str(&txt);
                combined.push('\n');
            }
        }
        pos = data_start + end_rel + 9;
    }

    (page_count, combined)
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn sample_branding(name: &str) -> CompanyBranding {
    CompanyBranding {
        legal_name: name.into(),
        street: "420 Oak Creek Rd".into(),
        city: "Cedar Rapids".into(),
        state: "IA".into(),
        postal_code: "52402".into(),
        country_iso2: "US".into(),
        phone: "(319) 555-0148".into(),
        email: "office@example-co.com".into(),
        website: "https://example-co.com".into(),
        tax_id: "42-1234567".into(),
        remit_to_note: "Checks payable to company legal name; ACH available upon request.".into(),
        logo_png_base64: None,
        show_barcode: false,
    }
}

fn sample_party(name: &str, street: &str) -> PartyAddress {
    PartyAddress {
        name: name.into(),
        attention: None,
        street: street.into(),
        city: "Marion".into(),
        state: "IA".into(),
        postal_code: "52302".into(),
        country_iso2: "US".into(),
        tax_id: None,
        email: Some("customer@example.com".into()),
        phone: Some("(319) 555-0199".into()),
    }
}

#[test]
fn white_label_service_quote_has_no_bomcad_erp_stamp_and_no_default_barcode() {
    let mut devon_brand = sample_branding("GreenRidge Lawn & Landscape LLC");
    devon_brand.show_barcode = false;

    let quote = QuotePdfDoc {
        kind: QuoteKind::Quotation(crate::quote::QuoteState::Open),
        quote_number: "EST-2026-104".into(),
        quote_date: nd(2026, 4, 10),
        valid_until: Some(nd(2026, 5, 10)),
        currency: Currency::USD,
        branding: devon_brand,
        customer: sample_party("Sarah Henderson", "814 Maple Ave"),
        service_or_property_address: Some(sample_party(
            "Henderson Residence — Front & Side Beds",
            "814 Maple Ave",
        )),
        project_title: Some("Spring Mulch Install & Bed Edging".into()),
        payment_terms: Some("50% Deposit, Balance Upon Completion".into()),
        pricing: QuotePricing::LineItems {
            lines: vec![
                QuoteLineItem {
                    line_no: 1,
                    item_code: Some("MULCH-HD".into()),
                    description: "Double-shredded hardwood mulch (installed 3\" depth)".into(),
                    quantity: d("8"),
                    unit: "cu yd".into(),
                    unit_price: d("85.00"),
                    taxable: true,
                },
                QuoteLineItem {
                    line_no: 2,
                    item_code: Some("SVC-EDGE".into()),
                    description: "Spade bed edging, weed barrier prep & haul-away".into(),
                    quantity: d("1"),
                    unit: "job".into(),
                    unit_price: d("320.00"),
                    taxable: false,
                },
            ],
            tax_rate_pct: Some(d("7")),
            tax_amount: d("47.60"),
            discount_amount: Decimal::ZERO,
        },
        scope_notes: vec!["Includes cleanup and driveway blower sweep.".into()],
        terms_and_conditions: vec![],
        include_acceptance_signature: true,
        page_size_a4: false,
    };

    let bytes = render_quote_pdf(&quote).expect("render Devon service estimate");
    let (pages, text) = decompress_all_pdf_streams(&bytes);
    assert!(pages >= 1);
    assert!(
        !text.contains("BOMCAD INDUSTRIAL ERP"),
        "Customer-facing quote must NEVER stamp BOMCAD INDUSTRIAL ERP"
    );
    assert!(text.contains("GreenRidge Lawn & Landscape LLC"));
    assert!(text.contains("Henderson Residence"));
    assert!(text.contains("Spring Mulch Install & Bed Edging"));
    assert!(text.contains("1,047.60 USD"));
    assert!(text.contains("CUSTOMER AUTHORIZED SIGNATURE"));
    let mut expired = quote;
    expired.kind = QuoteKind::Quotation(crate::quote::QuoteState::Expired);
    let reprint = crate::page_text::page_text(&render_quote_pdf(&expired).unwrap());
    assert!(reprint.contains("EXPIRED"));
    assert!(!reprint.to_uppercase().contains("VALID UNTIL"));
    assert!(!reprint.contains("valid through"));
    assert!(!reprint.contains("CUSTOMER AUTHORIZED SIGNATURE"));
    // Barcode is opt-in (show_barcode=false): ensure no barcode caption rendered at top-right.
    assert!(
        !text.contains("1.600 30.000 re f"),
        "Barcode bars must not render when show_barcode is false"
    );
}

#[test]
fn configured_quote_keeps_the_full_part_number_with_its_options() {
    let code = "MHC-VLV-CFG-24V-DC-280-SAE-8-CE5585";
    let quote = QuotePdfDoc {
        kind: QuoteKind::Quotation(crate::quote::QuoteState::Open),
        quote_number: "QT-1".into(),
        quote_date: nd(2026, 12, 15),
        valid_until: None,
        currency: Currency::USD,
        branding: sample_branding("Hydraulic Controls"),
        customer: sample_party("Northstar", "4820 W Greenfield Ave"),
        service_or_property_address: None,
        project_title: None,
        payment_terms: None,
        pricing: QuotePricing::LineItems {
            lines: vec![QuoteLineItem {
                line_no: 10,
                item_code: Some(code.into()),
                description: "Valve, Buna-N seal, 280 bar".into(),
                quantity: d("4"),
                unit: "ea".into(),
                unit_price: d("590"),
                taxable: false,
            }],
            tax_rate_pct: None,
            tax_amount: Decimal::ZERO,
            discount_amount: Decimal::ZERO,
        },
        scope_notes: vec![],
        terms_and_conditions: vec![],
        include_acceptance_signature: true,
        page_size_a4: false,
    };
    let text = crate::page_text::page_text(&render_quote_pdf(&quote).unwrap());
    assert!(text.contains(code));
    assert!(text.contains("Buna-N seal, 280 bar"));
    assert!(text.contains("2,360.00 USD"));
}

#[test]
fn cnc_qty_break_matrix_quote_never_sums_mutually_exclusive_tiers() {
    let owen_brand = sample_branding("Heartland Precision CNC LLC");
    let quote = QuotePdfDoc {
        kind: QuoteKind::Quotation(crate::quote::QuoteState::Open),
        quote_number: "Q-2026-4410".into(),
        quote_date: nd(2026, 5, 1),
        valid_until: Some(nd(2026, 5, 31)),
        currency: Currency::USD,
        branding: owen_brand,
        customer: sample_party("Midwest Hydraulics Corp", "1900 Industrial Dr"),
        service_or_property_address: None,
        project_title: Some("5-Axis Hydraulic Manifold Block".into()),
        payment_terms: Some("Net 30".into()),
        pricing: QuotePricing::QtyBreakMatrix {
            part_number: Some("MH-4410-B".into()),
            part_description: "CNC Machined 6061-T6 Manifold Block with Type III Hard Anodize".into(),
            revision: Some("C".into()),
            material_spec: Some("6061-T651 AMS-QQ-A-250/11 (US MTR)".into()),
            finish_spec: Some("MIL-A-8625 Type III Class 2 Black".into()),
            setup_nre_amount: Some(d("450.00")),
            setup_nre_note: Some("One-time CAM programming & soft-jaw fixture NRE waived at Qty 25+.".into()),
            tiers: vec![
                QtyBreakTier {
                    quantity: d("1"),
                    unit_price: d("320.00"),
                    setup_nre_fee: d("450.00"),
                    lead_time: Some("5 business days".into()),
                    notes: Some("Prototype FAI included".into()),
                },
                QtyBreakTier {
                    quantity: d("5"),
                    unit_price: d("185.00"),
                    setup_nre_fee: d("450.00"),
                    lead_time: Some("8 business days".into()),
                    notes: None,
                },
                QtyBreakTier {
                    quantity: d("10"),
                    unit_price: d("142.00"),
                    setup_nre_fee: d("450.00"),
                    lead_time: Some("2 weeks".into()),
                    notes: None,
                },
                QtyBreakTier {
                    quantity: d("25"),
                    unit_price: d("108.00"),
                    setup_nre_fee: Decimal::ZERO,
                    lead_time: Some("3 weeks".into()),
                    notes: Some("NRE waived".into()),
                },
            ],
        },
        scope_notes: vec!["Includes MTR heat traceability and AS9102 FAI on first piece.".into()],
        terms_and_conditions: vec![],
        include_acceptance_signature: true,
        page_size_a4: false,
    };

    let bytes = render_quote_pdf(&quote).expect("render Owen CNC qty-break quote");
    let (_pages, text) = decompress_all_pdf_streams(&bytes);
    assert!(!text.contains("BOMCAD INDUSTRIAL ERP"));
    assert!(text.contains("Heartland Precision CNC LLC"));
    assert!(text.contains("Each quantity has its own price"));
    assert!(text.contains("MH-4410-B"));
    assert!(text.contains("6061-T651"));
    assert!(text.contains("770.00 USD")); // Qty 1 * 320 + 450 = 770.00
    assert!(text.contains("1,375.00 USD")); // Qty 5 * 185 + 450 = 1,375.00
    assert!(text.contains("1,870.00 USD")); // Qty 10 * 142 + 450 = 1,870.00
    assert!(text.contains("2,700.00 USD")); // Qty 25 * 108 + 0 = 2,700.00
    // Sum of all 4 tiers would be 6,715.00 — MUST NOT APPEAR!
    assert!(
        !text.contains("6,715.00"),
        "Mutually exclusive qty-break tiers must NEVER be summed!"
    );
    assert!(!text.contains("ESTIMATED TOTAL"));
}

#[test]
fn voucher_check_words_and_three_part_laser_layout() {
    assert_eq!(
        amount_to_check_words(d("2450.00")).unwrap(),
        "Two Thousand Four Hundred Fifty and 00/100 Dollars"
    );
    assert_eq!(
        amount_to_check_words(d("0.75")).unwrap(),
        "Zero and 75/100 Dollars"
    );
    assert_eq!(
        amount_to_check_words(d("12345.67")).unwrap(),
        "Twelve Thousand Three Hundred Forty-Five and 67/100 Dollars"
    );
    assert_eq!(
        amount_to_check_words(d("1000000.05")).unwrap(),
        "One Million and 05/100 Dollars"
    );
    assert!(amount_to_check_words(d("-10.00")).is_err());

    let check = VoucherCheckDoc {
        check_number: "1042".into(),
        date: nd(2026, 4, 15),
        branding: sample_branding("Prairie Creek Farms LLC"),
        bank_name: Some("Heartland Ag State Bank".into()),
        bank_account_label: Some("Operating Checking (1100)".into()),
        payee_name: "Cedar Valley Co-op".into(),
        payee_address_lines: vec!["PO Box 412".into(), "Vinton, IA 52349".into()],
        amount: d("2450.00"),
        currency: Currency::USD,
        memo: "Spring seed & off-road diesel split".into(),
        stub_lines: vec![
            CheckStubLine {
                reference: "INV-8810".into(),
                date: Some(nd(2026, 4, 10)),
                account_code: Some("5410".into()),
                description: "Pioneer P1197 Seed Corn".into(),
                class_or_enterprise: Some("Corn 2026".into()),
                amount: d("1800.00"),
            },
            CheckStubLine {
                reference: "INV-8824".into(),
                date: Some(nd(2026, 4, 12)),
                account_code: Some("6400".into()),
                description: "Off-road dyed diesel (200 gal)".into(),
                class_or_enterprise: Some("Corn 2026".into()),
                amount: d("650.00"),
            },
        ],
        micr: Some(MicrLine {
            routing_number: "073902145".into(),
            account_number: "884019283".into(),
            check_number: None,
        }),
        draw_form_guides: true,
        is_copy: false,
        is_void: false,
    };

    let bytes = render_voucher_check_pdf(&check).expect("render 3-part voucher check");
    let (pages, text) = decompress_all_pdf_streams(&bytes);
    assert_eq!(pages, 1, "3-part voucher check fits cleanly on 1 US Letter sheet");
    assert!(!text.contains("BOMCAD INDUSTRIAL ERP"));
    assert!(!text.contains("Page 1 of 1"), "Voucher check must suppress standard footer");
    assert!(text.contains("Prairie Creek Farms LLC"));
    assert!(text.contains("Cedar Valley Co-op"));
    assert!(text.contains("**2,450.00"));
    assert!(text.contains("Two Thousand Four Hundred Fifty and 00/100 Dollars"));
    // Fake Courier ASCII MICR must NOT be printed on blank check stock.
    assert!(!text.contains("C1042C   A073902145A   884019283C"));
    assert!(text.contains("REMITTANCE ADVICE"));
    assert!(text.contains("CHECK VOUCHER"));
    assert!(text.contains("Pioneer P1197 Seed Corn"));
    assert!(text.contains("5410"));

    // Mismatched stub lines must be rejected honestly!
    let mut bad_check = check.clone();
    bad_check.amount = d("2500.00");
    assert!(matches!(
        render_voucher_check_pdf(&bad_check),
        Err(PdfError::InvalidInput(_))
    ));
}

#[test]
fn bank_reconciliation_pdf_shows_zero_difference_and_cpa_signoff() {
    let recon = BankReconPdfDoc {
        report_id: "RECON-1100-2026-04".into(),
        branding: sample_branding("Prairie Creek Farms LLC"),
        account_code: "1100".into(),
        account_name: "Operating Checking".into(),
        statement_period_start: Some(nd(2026, 4, 1)),
        statement_period_end: nd(2026, 4, 30),
        currency: Currency::USD,
        statement_on_file: true,
        statement_beginning_balance: d("10000.00"),
        statement_ending_balance: d("12050.00"),
        cleared_deposits: vec![ReconLineItem {
            date: nd(2026, 4, 8),
            reference: "DEP-001".into(),
            payee_or_description: "ADM Grain Elevator Settlement".into(),
            amount: d("4500.00"),
            check_number: None,
        }],
        cleared_payments: vec![ReconLineItem {
            date: nd(2026, 4, 15),
            reference: "CHK-1042".into(),
            payee_or_description: "Cedar Valley Co-op".into(),
            amount: d("-2450.00"),
            check_number: Some("1042".into()),
        }],
        uncleared_items: vec![ReconLineItem {
            date: nd(2026, 4, 29),
            reference: "CHK-1043".into(),
            payee_or_description: "Midwest Implement Repair".into(),
            amount: d("-375.00"),
            check_number: Some("1043".into()),
        }],
        register_balance: d("11675.00"),
        prepared_by: Some("Kari B.".into()),
        reviewed_by: Some("Delbert CPA".into()),
        reconciled_date: Some(nd(2026, 5, 2)),
        notes: vec![],
        has_open_exceptions: false,
        page_size_a4: false,
    };

    assert_eq!(recon.cleared_balance(), d("12050.00"));
    assert_eq!(recon.reconciliation_difference(), Decimal::ZERO);
    assert_eq!(recon.adjusted_register_balance(), d("11675.00"));

    let bytes = render_bank_recon_pdf(&recon).expect("render bank reconciliation PDF");
    let (pages, text) = decompress_all_pdf_streams(&bytes);
    assert!(pages >= 1);
    assert!(!text.contains("BOMCAD INDUSTRIAL ERP"));
    assert!(text.contains("Difference: $0.00"));
    assert!(text.contains("RECONCILED"));
    assert!(text.contains("ADM Grain Elevator Settlement"));
    assert!(text.contains("Midwest Implement Repair"));
    assert!(text.contains("Delbert CPA"));
}

#[test]
fn as9102_fai_renders_all_three_forms_and_flags_expired_gauge_calibration() {
    let mut fai = As9102FaiDoc {
        branding: sample_branding("Heartland Precision CNC LLC"),
        customer: Some(sample_party("AeroActuator Systems Inc.", "800 Hangar Way")),
        inspection_date: nd(2026, 6, 12),
        inspector_name: Some("Owen Miller".into()),
        form1: As9102Form1 {
            fai_report_number: "FAI-2026-0088".into(),
            part_number: "AA-7075-HSG".into(),
            part_name: "Actuator Gimbal Housing".into(),
            serial_number: Some("SN-001".into()),
            part_revision_level: "D".into(),
            drawing_number: Some("DWG-AA-7075".into()),
            drawing_revision_level: Some("D".into()),
            additional_changes: None,
            manufacturing_process_ref: "WO-2026-0312".into(),
            supplier_code: Some("SUP-HPC-09".into()),
            purchase_order_number: Some("PO-AA-90210".into()),
            detail_or_assembly: "Detail".into(),
            full_or_partial_fai: "Full FAI".into(),
            reason_for_fai: Some("New part revision D release".into()),
            sub_assemblies: vec![],
            prepared_by: Some("Owen Miller".into()),
            prepared_date: nd(2026, 6, 12),
            reviewed_by: Some("QA Lead".into()),
            reviewed_date: Some(nd(2026, 6, 12)),
            customer_approval: None,
            customer_approval_date: None,
        },
        form2: As9102Form2 {
            materials: vec![As9102MaterialRecord {
                material_name: "7075-T651 Aluminum Plate".into(),
                specification_number: Some("AMS-QQ-A-250/12".into()),
                material_code: Some("AL-7075".into()),
                supplier: Some("Alro Steel".into()),
                heat_or_lot_number: Some("HEAT-7075-88241".into()),
                mtr_certificate_number: Some("MTR-2026-4419".into()),
                customer_approved_supplier: Some(true),
            }],
            special_processes: vec![As9102SpecialProcessRecord {
                process_name: "Type III Hard Anodize (Black)".into(),
                specification_number: Some("MIL-A-8625F Type III Class 2".into()),
                processor_name: "Iowa Metal Finishing".into(),
                certificate_number: Some("ANO-2026-1192".into()),
                customer_approved_processor: Some(true),
            }],
            functional_tests: vec![],
            comments: vec!["MTR and Anodize certificates attached to shipment packet.".into()],
        },
        form3_characteristics: vec![
            As9102Characteristic {
                char_no: "1".into(),
                reference_location: "S1 / B4".into(),
                characteristic_designator: Some("Critical".into()),
                requirement_description: "Bearing Bore Diameter".into(),
                nominal: d("25.000"),
                tolerance_plus: d("0.015"),
                tolerance_minus: d("0.000"),
                unit: "mm".into(),
                measured: Some(d("25.008")),
                gauge_id: Some("CMM-MIT-01".into()),
                gauge_description: Some("Mitutoyo Crysta-Apex".into()),
                calibration_expiry: Some(nd(2026, 12, 31)),
                non_conformance_number: None,
                notes: None,
            },
            As9102Characteristic {
                char_no: "2".into(),
                reference_location: "S1 / C2".into(),
                characteristic_designator: Some("Major".into()),
                requirement_description: "Overall Flange Thickness".into(),
                nominal: d("12.500"),
                tolerance_plus: d("0.050"),
                tolerance_minus: d("0.050"),
                unit: "mm".into(),
                measured: Some(d("12.492")),
                gauge_id: Some("MIC-042".into()),
                gauge_description: None,
                calibration_expiry: Some(nd(2026, 11, 15)),
                non_conformance_number: None,
                notes: None,
            },
        ],
        page_size_a4: false,
    };

    let bytes = render_as9102_fai_pdf(&fai).expect("render AS9102 FAI PDF");
    let (pages, text) = decompress_all_pdf_streams(&bytes);
    assert!(pages >= 1);
    assert!(!text.contains("BOMCAD INDUSTRIAL ERP"));
    assert!(text.contains("AS9102 FORM 1"));
    assert!(text.contains("AS9102 FORM 2"));
    assert!(text.contains("AS9102 FORM 3"));
    assert!(text.contains("HEAT-7075-88241"));
    assert!(text.contains("Type III Hard Anodize"));
    assert!(text.contains("CMM-MIT-01"));
    assert!(text.contains("FAI COMPLETE"));

    // A gauge whose calibration had run out does not pass.
    fai.form3_characteristics[1].calibration_expiry = Some(nd(2026, 5, 1));
    let exp_bytes = render_as9102_fai_pdf(&fai).expect("render FAI with expired gauge");
    let (_, exp_text) = decompress_all_pdf_streams(&exp_bytes);
    assert!(exp_text.contains("GAUGE CAL EXPIRED"));
    assert!(exp_text.contains("CAL EXP"));

    // A characteristic nobody measured reads as open and keeps the report from passing.
    fai.form3_characteristics[1].calibration_expiry = Some(nd(2027, 5, 1));
    fai.form3_characteristics[1].measured = None;
    fai.form3_characteristics[1].gauge_id = None;
    let open_bytes = render_as9102_fai_pdf(&fai).expect("render FAI with an open characteristic");
    let (_, open_text) = decompress_all_pdf_streams(&open_bytes);
    assert!(open_text.contains("FAI INCOMPLETE"), "{open_text}");
    assert!(open_text.contains("Not measured"), "{open_text}");
    assert!(open_text.contains("OPEN"), "{open_text}");
    assert!(!open_text.contains("FAI COMPLETE"), "{open_text}");
}

#[test]
fn honest_coc_gate_rejects_missing_physical_measurements_and_strips_uncertified_iso9001() {
    let plan = InspectionPlan {
        id: InspectionPlanId::new("IP-1"),
        part_id: PartId::new("AA-7075-HSG"),
        revision: Revision::new("D"),
        stage: InspectionStage::FinalFat,
        title: "Final Dimensional".into(),
        characteristics: vec![Characteristic::symmetric(
            "CH-BORE",
            "Bore Diameter",
            d("25.000"),
            d("0.015"),
            Unit::Mm,
        )],
        required_digital_checks: vec![],
        atex_certificate_ref: None,
    };

    let valid_insp = InspectionRecord::evaluate(
        &plan,
        "owen.miller",
        RecordInspectionInput {
            id: "INSP-1".into(),
            company: CompanyCode::new("HPC"),
            plant: PlantId::new("MAIN"),
            plan_id: plan.id.clone(),
            lot_id: Some(LotId::new("HEAT-7075-88241")),
            serial_no: Some(SerialNo::new("SN-001")),
            work_order_id: Some("WO-2026-0312".into()),
            purchase_order_id: None,
            wbs_id: None,
            inspected_at: nd(2026, 6, 12),
            git_commit: None,
            digital_checks: vec![],
            measurements: vec![PhysicalMeasurement {
                characteristic_id: "CH-BORE".into(),
                sample_no: 1,
                measured: Qty::new(d("25.005"), Unit::Mm),
                is_coupon: false,
                gauge_id: Some("CMM-MIT-01".into()),
                notes: None,
            }],
        },
    )
    .expect("evaluate inspection");

    let mut coc = CertificateOfConformanceData {
        certificate_id: "COC-2026-0088".into(),
        issue_date: nd(2026, 6, 12),
        serial_no: Some(SerialNo::new("SN-001")),
        part_id: PartId::new("AA-7075-HSG"),
        part_description: "Actuator Gimbal Housing".into(),
        revision: Revision::new("D"),
        work_order_id: "WO-2026-0312".into(),
        sales_order_id: None,
        customer_po: Some("PO-AA-90210".into()),
        wbs_id: None,
        manufacturer: sample_party("Heartland Precision CNC LLC", "420 Oak Creek Rd"),
        customer: Some(sample_party("AeroActuator Systems Inc.", "800 Hangar Way")),
        as_built_genealogy: vec![],
        inspections: vec![valid_insp.clone()],
        conformance_statement:
            "Heartland Precision CNC LLC certifies that unit SN-001 meets Drawing DWG-AA-7075 Rev D."
                .into(),
        qa_sign_off: QaSignOff {
            qa_engineer_name: Some("Owen Miller".into()),
            qa_title: Some("Shop Owner / QA".into()),
            inspector_name: Some("owen.miller".into()),
            signed_date: nd(2026, 6, 12),
            // Uncertified ISO 9001 claim with NO certification number!
            quality_standard: Some("ISO 9001:2015".into()),
            atex_or_cert_ref: None,
        },
        page_size_a4: false,
    };

    // 1. Empty inspections -> MUST fail!
    let mut empty_coc = coc.clone();
    empty_coc.inspections.clear();
    assert!(validate_coc_doc(&empty_coc).is_err());
    assert!(render_coc_pdf(&empty_coc).is_err());

    // 2. Digital check ONLY with zero physical measurements -> MUST fail!
    let mut digital_only = coc.clone();
    let mut dig_rec = valid_insp.clone();
    dig_rec.measurements.clear();
    dig_rec.evaluated_results.clear();
    dig_rec.digital_checks.push(DigitalCheckEvidence {
        check_id: "FIT-1".into(),
        kind: DigitalCheckKind::Fit,
        name: "CAD Fit".into(),
        verdict: CheckVerdict::Pass,
        git_commit: None,
        measured_value: Some(d("0.200")),
        limit_min: Some(d("0.100")),
        limit_max: Some(d("0.300")),
        unit: Some(Unit::Mm),
        linked_characteristic_id: None,
        artifact_ref: None,
        notes: String::new(),
    });
    digital_only.inspections = vec![dig_rec];
    assert!(validate_coc_doc(&digital_only).is_err());
    assert!(render_coc_pdf(&digital_only).is_err());

    // 3. Missing inspector_id on physical measurement record -> MUST fail!
    let mut no_insp_coc = coc.clone();
    no_insp_coc.inspections[0].inspector_id = "   ".into();
    assert!(validate_coc_doc(&no_insp_coc).is_err());
    assert!(render_coc_pdf(&no_insp_coc).is_err());

    // 4. Uncertified ISO 9001:2015 claim (no cert number) MUST NOT be stamped on the PDF!
    assert_eq!(resolved_quality_standard_badge(&coc.qa_sign_off), None);
    let pdf_no_iso = render_coc_pdf(&coc).expect("render honest CoC without ISO claim");
    let (_, text_no_iso) = decompress_all_pdf_streams(&pdf_no_iso);
    assert!(!text_no_iso.contains("BOMCAD INDUSTRIAL ERP"));
    assert!(
        !text_no_iso.contains("ISO 9001"),
        "Must never stamp ISO 9001:2015 when company has not supplied its certification number"
    );

    // 5. Explicit certification number allows ISO 9001:2015 badge + cert reference!
    coc.qa_sign_off.atex_or_cert_ref = Some("CERT-ISO-9001-77412".into());
    assert_eq!(
        resolved_quality_standard_badge(&coc.qa_sign_off),
        Some("ISO 9001:2015".into())
    );
    let pdf_with_iso = render_coc_pdf(&coc).expect("render certified CoC");
    let (_, text_with_iso) = decompress_all_pdf_streams(&pdf_with_iso);
    assert!(text_with_iso.contains("ISO 9001:2015"));
    assert!(text_with_iso.contains("CERT-ISO-9001-77412"));
}

/// Builds a minimal external supplier PDF 1.4 with inherited `/MediaBox` & `/Resources` on `/Pages`.
fn synthetic_external_supplier_pdf(title_marker: &str) -> Vec<u8> {
    let stream_body = format!(
        "BT /F1 12 Tf 72 720 Td ({title_marker}) Tj ET\n"
    );
    let objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [ 3 0 R ] /Count 1 /MediaBox [ 0 0 612 792 ] /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_string(),
        format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            stream_body.len(),
            stream_body
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offs = Vec::new();
    for (idx, body) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", idx + 1, body).as_bytes());
    }
    let xref_off = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in offs {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn merge_pdf_bytes_combines_five_doc_shipment_cert_packet() {
    let ps = PackingSlipData {
        shipment_id: "SHP-2026-0088".into(),
        sales_order_id: "SO-2026-0088".into(),
        customer_po: Some("PO-AA-90210".into()),
        ship_date: nd(2026, 6, 13),
        carrier: "UPS".into(),
        service_level: "2nd Day Air".into(),
        tracking_number: Some("1Z999AA10123456784".into()),
        incoterms: None,
        ship_from: sample_party("Heartland Precision CNC LLC", "420 Oak Creek Rd"),
        ship_to: sample_party("AeroActuator Systems Inc.", "800 Hangar Way"),
        handling_units: vec![HandlingUnit {
            unit_id: "CTN-01".into(),
            package_type: "Carton".into(),
            dimensions_cm: "30 x 25 x 20 cm".into(),
            net_weight_kg: d("4.20"),
            gross_weight_kg: d("4.85"),
            tracking_or_sscc: None,
        }],
        lines: vec![PackingSlipLine {
            line_no: 1,
            part_id: PartId::new("AA-7075-HSG"),
            description: "Actuator Gimbal Housing".into(),
            quantity_shipped: d("1"),
            unit: Unit::Ea,
            lot_id: Some(LotId::new("HEAT-7075-88241")),
            serial_numbers: vec![SerialNo::new("SN-001")],
            handling_unit_id: "CTN-01".into(),
            net_weight_kg: d("4.20"),
            country_of_origin: Some("US".into()),
        }],
        special_instructions: vec![],
        page_size_a4: false,
    };
    let ps_pdf = render_packing_slip_pdf(&ps).expect("packing slip PDF");

    let plan = InspectionPlan {
        id: InspectionPlanId::new("IP-PKT"),
        part_id: PartId::new("AA-7075-HSG"),
        revision: Revision::new("D"),
        stage: InspectionStage::FinalFat,
        title: "Final".into(),
        characteristics: vec![Characteristic::symmetric(
            "CH-1",
            "Bore",
            d("25.000"),
            d("0.015"),
            Unit::Mm,
        )],
        required_digital_checks: vec![],
        atex_certificate_ref: None,
    };
    let insp = InspectionRecord::evaluate(
        &plan,
        "owen.miller",
        RecordInspectionInput {
            id: "INSP-PKT".into(),
            company: CompanyCode::new("HPC"),
            plant: PlantId::new("MAIN"),
            plan_id: plan.id.clone(),
            lot_id: None,
            serial_no: Some(SerialNo::new("SN-001")),
            work_order_id: Some("WO-2026-0312".into()),
            purchase_order_id: None,
            wbs_id: None,
            inspected_at: nd(2026, 6, 12),
            git_commit: None,
            digital_checks: vec![],
            measurements: vec![PhysicalMeasurement {
                characteristic_id: "CH-1".into(),
                sample_no: 1,
                measured: Qty::new(d("25.002"), Unit::Mm),
                is_coupon: false,
                gauge_id: Some("CMM-01".into()),
                notes: None,
            }],
        },
    )
    .unwrap();
    let coc = CertificateOfConformanceData {
        certificate_id: "COC-PKT-001".into(),
        issue_date: nd(2026, 6, 12),
        serial_no: Some(SerialNo::new("SN-001")),
        part_id: PartId::new("AA-7075-HSG"),
        part_description: "Actuator Gimbal Housing".into(),
        revision: Revision::new("D"),
        work_order_id: "WO-2026-0312".into(),
        sales_order_id: None,
        customer_po: Some("PO-AA-90210".into()),
        wbs_id: None,
        manufacturer: sample_party("Heartland Precision CNC LLC", "420 Oak Creek Rd"),
        customer: Some(sample_party("AeroActuator Systems Inc.", "800 Hangar Way")),
        as_built_genealogy: vec![],
        inspections: vec![insp],
        conformance_statement: "Conforms to drawing DWG-AA-7075 Rev D.".into(),
        qa_sign_off: QaSignOff {
            qa_engineer_name: Some("Owen Miller".into()),
            qa_title: Some("QA".into()),
            inspector_name: Some("owen.miller".into()),
            signed_date: nd(2026, 6, 12),
            quality_standard: None,
            atex_or_cert_ref: None,
        },
        page_size_a4: false,
    };
    let coc_pdf = render_coc_pdf(&coc).expect("CoC PDF");

    let fai = As9102FaiDoc {
        branding: sample_branding("Heartland Precision CNC LLC"),
        customer: Some(sample_party("AeroActuator Systems Inc.", "800 Hangar Way")),
        inspection_date: nd(2026, 6, 12),
        inspector_name: Some("Owen Miller".into()),
        form1: As9102Form1 {
            fai_report_number: "FAI-PKT-001".into(),
            part_number: "AA-7075-HSG".into(),
            part_name: "Actuator Gimbal Housing".into(),
            serial_number: Some("SN-001".into()),
            part_revision_level: "D".into(),
            drawing_number: Some("DWG-AA-7075".into()),
            drawing_revision_level: Some("D".into()),
            additional_changes: None,
            manufacturing_process_ref: "WO-2026-0312".into(),
            supplier_code: None,
            purchase_order_number: Some("PO-AA-90210".into()),
            detail_or_assembly: "Detail".into(),
            full_or_partial_fai: "Full FAI".into(),
            reason_for_fai: None,
            sub_assemblies: vec![],
            prepared_by: Some("Owen Miller".into()),
            prepared_date: nd(2026, 6, 12),
            reviewed_by: None,
            reviewed_date: None,
            customer_approval: None,
            customer_approval_date: None,
        },
        form2: As9102Form2::default(),
        form3_characteristics: vec![As9102Characteristic {
            char_no: "1".into(),
            reference_location: "S1/B4".into(),
            characteristic_designator: None,
            requirement_description: "Bore".into(),
            nominal: d("25.000"),
            tolerance_plus: d("0.015"),
            tolerance_minus: d("0.000"),
            unit: "mm".into(),
            measured: Some(d("25.002")),
            gauge_id: Some("CMM-01".into()),
            gauge_description: None,
            calibration_expiry: Some(nd(2026, 12, 31)),
            non_conformance_number: None,
            notes: None,
        }],
        page_size_a4: false,
    };
    let fai_pdf = render_as9102_fai_pdf(&fai).expect("FAI PDF");
    let mtr_pdf = synthetic_external_supplier_pdf("SUPPLIER-MTR-HEAT-7075-88241");
    let anodize_pdf = synthetic_external_supplier_pdf("ANODIZE-CERT-MIL-A-8625-TYPE-III");

    let expected_pages = decompress_all_pdf_streams(&ps_pdf).0
        + decompress_all_pdf_streams(&coc_pdf).0
        + decompress_all_pdf_streams(&fai_pdf).0
        + 1
        + 1;

    let merged = merge_pdf_bytes(&[
        &ps_pdf,
        &coc_pdf,
        &fai_pdf,
        &mtr_pdf,
        &anodize_pdf,
    ])
    .expect("merge 5-doc cert packet");

    let (merged_pages, merged_text) = decompress_all_pdf_streams(&merged);
    assert_eq!(merged_pages, expected_pages);
    assert!(merged_text.contains("SHP-2026-0088"));
    assert!(merged_text.contains("COC-PKT-001"));
    assert!(merged_text.contains("FAI-PKT-001"));
    assert!(merged_text.contains("SUPPLIER-MTR-HEAT-7075-88241"));
    assert!(merged_text.contains("ANODIZE-CERT-MIL-A-8625-TYPE-III"));

    // Recursive merge of an already-merged PDF + another PDF works cleanly.
    let extra = synthetic_external_supplier_pdf("EXTRA-CERT-PAGE");
    let re_merged = merge_pdf_bytes(&[&merged, &extra]).expect("re-merge packet");
    let (re_pages, re_text) = decompress_all_pdf_streams(&re_merged);
    assert_eq!(re_pages, expected_pages + 1);
    assert!(re_text.contains("EXTRA-CERT-PAGE"));

    // Error paths: empty input list and non-PDF garbage must return Err.
    assert!(merge_pdf_bytes(&[]).is_err());
    assert!(merge_pdf_bytes(&[b"not a pdf at all"]).is_err());
}

#[test]
fn opt_in_barcode_renders_only_when_branding_show_barcode_is_true() {
    let mut brand = sample_branding("Timberline Service Co.");
    brand.show_barcode = true;
    let quote = QuotePdfDoc {
        kind: QuoteKind::Quotation(crate::quote::QuoteState::Open),
        quote_number: "Q-BC-101".into(),
        quote_date: nd(2026, 4, 1),
        valid_until: Some(nd(2026, 5, 1)),
        currency: Currency::USD,
        branding: brand,
        customer: sample_party("Warehouse Client", "500 Dock Rd"),
        service_or_property_address: None,
        project_title: None,
        payment_terms: Some("Net 15".into()),
        pricing: QuotePricing::LineItems {
            lines: vec![QuoteLineItem {
                line_no: 1,
                item_code: Some("SVC-1".into()),
                description: "Warehouse floor striping".into(),
                quantity: d("1"),
                unit: "job".into(),
                unit_price: d("500.00"),
                taxable: false,
            }],
            tax_rate_pct: None,
            tax_amount: Decimal::ZERO,
            discount_amount: Decimal::ZERO,
        },
        scope_notes: vec![],
        terms_and_conditions: vec![],
        include_acceptance_signature: false,
        page_size_a4: false,
    };

    let pdf_with_bc = render_quote_pdf(&quote).expect("quote with opt-in barcode");
    let (_, text_with_bc) = decompress_all_pdf_streams(&pdf_with_bc);
    assert!(
        text_with_bc.contains("30.000 re f"),
        "Opt-in show_barcode=true must render Code 128 barcode bars"
    );
    assert!(!text_with_bc.contains("BOMCAD INDUSTRIAL ERP"));
}
