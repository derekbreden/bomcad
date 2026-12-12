use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;

use bomcad_docs_pdf::{
    extract_embedded_xml, render_coc_pdf, render_commercial_invoice_pdf,
    render_hybrid_facturx_pdf, render_packing_slip_pdf, render_purchase_order_pdf,
    render_shop_floor_traveler_pdf, AsBuiltComponentLot, CertificateOfConformanceData,
    CommercialInvoiceData, CommercialInvoiceLine, CustomsParty, HandlingUnit, HybridInvoiceOptions,
    Incoterm, PackingSlipData, PackingSlipLine, PartDimensionsMm, PartyAddress, PdfError,
    PurchaseOrderDocContext, QaSignOff, SellerBankDetails, TravelerContext,
};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, InMemoryEventStore, InvoiceKind, LotId, PartId, PartyTaxInfo,
    PlantId, Qty, Revision, SerialNo, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit,
    VendorId, WbsId,
};
use bomcad_ops::{
    ComponentReservation, OperationConfirmation, Routing, RoutingId, RoutingOperation,
    WorkCenterId, WorkOrder, WorkOrderId, WorkOrderStatus,
};
use bomcad_procure::{PoLine, PurchaseOrder};
use bomcad_quality::{
    Characteristic, CheckVerdict, DigitalCheckEvidence, DigitalCheckKind, InspectionPlan,
    InspectionPlanId, InspectionRecord, InspectionStage, InspectionVerdict, PhysicalMeasurement,
    RecordInspectionInput,
};
use chrono::{NaiveDate, TimeZone, Utc};
use flate2::read::ZlibDecoder;
use rust_decimal::Decimal;
use tempfile::TempDir;

fn d(s: &str) -> Decimal {
    s.parse().expect("valid decimal literal")
}

// ============================================================================
// Low-level PDF 1.7 structural validation helpers
// ============================================================================

struct ParsedPdfStats {
    page_count: usize,
    object_count: usize,
    decompressed_page_streams: Vec<String>,
}

/// Strictly verifies PDF 1.7 header, exact `xref` byte offsets pointing to `N 0 obj`,
/// trailer `/Root` & `/Size`, `startxref`, `%%EOF`, and decompresses all Flate page content streams.
fn assert_valid_pdf17_structure(pdf: &[u8]) -> ParsedPdfStats {
    assert!(
        pdf.starts_with(b"%PDF-1.7\n"),
        "PDF must begin with %PDF-1.7 header"
    );
    assert!(
        pdf.ends_with(b"%%EOF\n") || pdf.ends_with(b"%%EOF\r\n") || pdf.ends_with(b"%%EOF"),
        "PDF must end with %%EOF trailer"
    );

    let startxref_pos = pdf
        .windows(b"startxref".len())
        .rposition(|w| w == b"startxref")
        .expect("missing startxref");
    let after = std::str::from_utf8(&pdf[startxref_pos + b"startxref".len()..])
        .expect("ASCII after startxref");
    let xref_offset: usize = after
        .split_whitespace()
        .next()
        .expect("missing startxref offset")
        .parse()
        .expect("invalid startxref offset integer");
    assert!(
        pdf[xref_offset..].starts_with(b"xref\n") || pdf[xref_offset..].starts_with(b"xref\r\n"),
        "startxref offset {xref_offset} does not point to xref table"
    );

    let trailer_rel = pdf[xref_offset..]
        .windows(b"trailer".len())
        .position(|w| w == b"trailer")
        .expect("missing trailer after xref");
    let xref_text = std::str::from_utf8(&pdf[xref_offset..xref_offset + trailer_rel])
        .expect("ASCII xref table");

    let mut lines = xref_text.lines();
    assert_eq!(lines.next().unwrap().trim(), "xref");
    let header_parts: Vec<&str> = lines.next().unwrap().split_whitespace().collect();
    assert_eq!(header_parts[0], "0");
    let size: usize = header_parts[1].parse().unwrap();

    // Entry 0 must be free head.
    let entry0 = lines.next().unwrap();
    assert!(
        entry0.starts_with("0000000000 65535 f"),
        "xref object 0 must be free list head, got '{entry0}'"
    );

    let mut obj_offsets = Vec::new();
    for obj_num in 1..size {
        let entry = lines.next().expect("truncated xref entry");
        let parts: Vec<&str> = entry.split_whitespace().collect();
        assert_eq!(parts.len(), 3, "malformed xref line '{entry}'");
        assert_eq!(parts[2], "n");
        let off: usize = parts[0].parse().unwrap();
        let expected_prefix = format!("{obj_num} 0 obj");
        assert!(
            pdf[off..].starts_with(expected_prefix.as_bytes()),
            "xref offset {off} for object {obj_num} does not start with '{expected_prefix}'"
        );
        obj_offsets.push((obj_num, off));
    }

    // Collect /Type /Page count and Flate-decompress all page content streams.
    let mut page_count = 0usize;
    let mut decompressed_page_streams = Vec::new();

    for (idx, &(obj_num, off)) in obj_offsets.iter().enumerate() {
        let next_off = obj_offsets
            .get(idx + 1)
            .map(|&(_, o)| o)
            .unwrap_or(xref_offset);
        let slice = &pdf[off..next_off];
        if slice.windows(b"/Type /Page ".len()).any(|w| w == b"/Type /Page ")
            || slice.windows(b"/Type /Page\n".len()).any(|w| w == b"/Type /Page\n")
        {
            page_count += 1;
        }
        // Page streams have `/Filter /FlateDecode /Length` without `/Type /EmbeddedFile` and without `/N 3`.
        let is_page_stream = slice.windows(b"/Filter /FlateDecode".len()).any(|w| w == b"/Filter /FlateDecode")
            && !slice.windows(b"/EmbeddedFile".len()).any(|w| w == b"/EmbeddedFile")
            && !slice.windows(b"/N 3".len()).any(|w| w == b"/N 3");
        if is_page_stream {
            let stream_pos = slice
                .windows(b"stream\n".len())
                .position(|w| w == b"stream\n")
                .expect("stream keyword in Flate object");
            let data_start = stream_pos + b"stream\n".len();
            let end_pos = slice[data_start..]
                .windows(b"\nendstream".len())
                .position(|w| w == b"\nendstream")
                .expect("endstream marker");
            let compressed = &slice[data_start..data_start + end_pos];
            let mut dec = ZlibDecoder::new(compressed);
            let mut text = String::new();
            dec.read_to_string(&mut text).unwrap_or_else(|e| {
                panic!("failed to Flate-decompress page content stream in obj {obj_num}: {e}")
            });
            decompressed_page_streams.push(text);
        }
    }

    assert!(page_count >= 1, "PDF must have at least 1 page");
    assert_eq!(
        decompressed_page_streams.len(),
        page_count,
        "every page must have a Flate-compressed content stream"
    );

    ParsedPdfStats {
        page_count,
        object_count: size - 1,
        decompressed_page_streams,
    }
}

fn count_vector_rect_fills(stream: &str) -> usize {
    stream.matches(" re f").count()
}

/// Builds a valid EN 16931 CrossIndustryInvoice (UN/CEFACT CII D16B) XML document matching
/// the official European Commission `CrossIndustryInvoice_100pD16B.xsd` schema.
fn sample_en16931_cii_xml(invoice: &TaxInvoice) -> String {
    let issue_102 = invoice.issue_datetime.format("%Y%m%d");
    let due_102 = invoice.due_date.format("%Y%m%d");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<rsm:CrossIndustryInvoice xmlns:rsm="urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100"
    xmlns:qdt="urn:un:unece:uncefact:data:standard:QualifiedDataType:100"
    xmlns:ram="urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100"
    xmlns:udt="urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100">
  <rsm:ExchangedDocumentContext>
    <ram:GuidelineSpecifiedDocumentContextParameter>
      <ram:ID>urn:cen.eu:en16931:2017</ram:ID>
    </ram:GuidelineSpecifiedDocumentContextParameter>
  </rsm:ExchangedDocumentContext>
  <rsm:ExchangedDocument>
    <ram:ID>{id}</ram:ID>
    <ram:TypeCode>380</ram:TypeCode>
    <ram:IssueDateTime>
      <udt:DateTimeString format="102">{issue_102}</udt:DateTimeString>
    </ram:IssueDateTime>
  </rsm:ExchangedDocument>
  <rsm:SupplyChainTradeTransaction>
    <ram:IncludedSupplyChainTradeLineItem>
      <ram:AssociatedDocumentLineDocument>
        <ram:LineID>1</ram:LineID>
      </ram:AssociatedDocumentLineDocument>
      <ram:SpecifiedTradeProduct>
        <ram:SellerAssignedID>ASM-STATOR-400V</ram:SellerAssignedID>
        <ram:Name>ATEX Stator Housing Assembly 400V Rev B</ram:Name>
      </ram:SpecifiedTradeProduct>
      <ram:SpecifiedLineTradeAgreement>
        <ram:NetPriceProductTradePrice>
          <ram:ChargeAmount>1850.00</ram:ChargeAmount>
        </ram:NetPriceProductTradePrice>
      </ram:SpecifiedLineTradeAgreement>
      <ram:SpecifiedLineTradeDelivery>
        <ram:BilledQuantity unitCode="H87">4</ram:BilledQuantity>
      </ram:SpecifiedLineTradeDelivery>
      <ram:SpecifiedLineTradeSettlement>
        <ram:ApplicableTradeTax>
          <ram:TypeCode>VAT</ram:TypeCode>
          <ram:CategoryCode>S</ram:CategoryCode>
          <ram:RateApplicablePercent>19.00</ram:RateApplicablePercent>
        </ram:ApplicableTradeTax>
        <ram:SpecifiedTradeSettlementLineMonetarySummation>
          <ram:LineTotalAmount>7400.00</ram:LineTotalAmount>
        </ram:SpecifiedTradeSettlementLineMonetarySummation>
      </ram:SpecifiedLineTradeSettlement>
    </ram:IncludedSupplyChainTradeLineItem>
    <ram:IncludedSupplyChainTradeLineItem>
      <ram:AssociatedDocumentLineDocument>
        <ram:LineID>2</ram:LineID>
      </ram:AssociatedDocumentLineDocument>
      <ram:SpecifiedTradeProduct>
        <ram:SellerAssignedID>KIT-SEAL-VITON</ram:SellerAssignedID>
        <ram:Name>High-Temp Viton Flamepath Seal Kit</ram:Name>
      </ram:SpecifiedTradeProduct>
      <ram:SpecifiedLineTradeAgreement>
        <ram:NetPriceProductTradePrice>
          <ram:ChargeAmount>150.00</ram:ChargeAmount>
        </ram:NetPriceProductTradePrice>
      </ram:SpecifiedLineTradeAgreement>
      <ram:SpecifiedLineTradeDelivery>
        <ram:BilledQuantity unitCode="SET">4</ram:BilledQuantity>
      </ram:SpecifiedLineTradeDelivery>
      <ram:SpecifiedLineTradeSettlement>
        <ram:ApplicableTradeTax>
          <ram:TypeCode>VAT</ram:TypeCode>
          <ram:CategoryCode>S</ram:CategoryCode>
          <ram:RateApplicablePercent>19.00</ram:RateApplicablePercent>
        </ram:ApplicableTradeTax>
        <ram:SpecifiedTradeSettlementLineMonetarySummation>
          <ram:LineTotalAmount>600.00</ram:LineTotalAmount>
        </ram:SpecifiedTradeSettlementLineMonetarySummation>
      </ram:SpecifiedLineTradeSettlement>
    </ram:IncludedSupplyChainTradeLineItem>
    <ram:ApplicableHeaderTradeAgreement>
      <ram:BuyerReference>991-12345-67</ram:BuyerReference>
      <ram:SellerTradeParty>
        <ram:Name>BOMCAD Precision GmbH</ram:Name>
        <ram:PostalTradeAddress>
          <ram:PostcodeCode>80333</ram:PostcodeCode>
          <ram:LineOne>Industriestrasse 42</ram:LineOne>
          <ram:CityName>Muenchen</ram:CityName>
          <ram:CountryID>DE</ram:CountryID>
        </ram:PostalTradeAddress>
        <ram:SpecifiedTaxRegistration>
          <ram:ID schemeID="VA">DE298765432</ram:ID>
        </ram:SpecifiedTaxRegistration>
      </ram:SellerTradeParty>
      <ram:BuyerTradeParty>
        <ram:Name>RheinDrive Automation AG</ram:Name>
        <ram:PostalTradeAddress>
          <ram:PostcodeCode>40213</ram:PostcodeCode>
          <ram:LineOne>Koenigsallee 18</ram:LineOne>
          <ram:CityName>Duesseldorf</ram:CityName>
          <ram:CountryID>DE</ram:CountryID>
        </ram:PostalTradeAddress>
        <ram:SpecifiedTaxRegistration>
          <ram:ID schemeID="VA">DE112233445</ram:ID>
        </ram:SpecifiedTaxRegistration>
      </ram:BuyerTradeParty>
      <ram:BuyerOrderReferencedDocument>
        <ram:IssuerAssignedID>PO-RD-2026-881</ram:IssuerAssignedID>
      </ram:BuyerOrderReferencedDocument>
    </ram:ApplicableHeaderTradeAgreement>
    <ram:ApplicableHeaderTradeDelivery>
      <ram:ActualDeliverySupplyChainEvent>
        <ram:OccurrenceDateTime>
          <udt:DateTimeString format="102">{issue_102}</udt:DateTimeString>
        </ram:OccurrenceDateTime>
      </ram:ActualDeliverySupplyChainEvent>
    </ram:ApplicableHeaderTradeDelivery>
    <ram:ApplicableHeaderTradeSettlement>
      <ram:InvoiceCurrencyCode>EUR</ram:InvoiceCurrencyCode>
      <ram:SpecifiedTradeSettlementPaymentMeans>
        <ram:TypeCode>58</ram:TypeCode>
        <ram:PayeePartyCreditorFinancialAccount>
          <ram:IBANID>DE89370400440532013000</ram:IBANID>
        </ram:PayeePartyCreditorFinancialAccount>
      </ram:SpecifiedTradeSettlementPaymentMeans>
      <ram:ApplicableTradeTax>
        <ram:CalculatedAmount>1520.00</ram:CalculatedAmount>
        <ram:TypeCode>VAT</ram:TypeCode>
        <ram:BasisAmount>8000.00</ram:BasisAmount>
        <ram:CategoryCode>S</ram:CategoryCode>
        <ram:RateApplicablePercent>19.00</ram:RateApplicablePercent>
      </ram:ApplicableTradeTax>
      <ram:SpecifiedTradePaymentTerms>
        <ram:Description>Net 30 days SEPA transfer</ram:Description>
        <ram:DueDateDateTime>
          <udt:DateTimeString format="102">{due_102}</udt:DateTimeString>
        </ram:DueDateDateTime>
      </ram:SpecifiedTradePaymentTerms>
      <ram:SpecifiedTradeSettlementHeaderMonetarySummation>
        <ram:LineTotalAmount>8000.00</ram:LineTotalAmount>
        <ram:TaxBasisTotalAmount>8000.00</ram:TaxBasisTotalAmount>
        <ram:TaxTotalAmount currencyID="EUR">1520.00</ram:TaxTotalAmount>
        <ram:GrandTotalAmount>9520.00</ram:GrandTotalAmount>
        <ram:DuePayableAmount>9520.00</ram:DuePayableAmount>
      </ram:SpecifiedTradeSettlementHeaderMonetarySummation>
    </ram:ApplicableHeaderTradeSettlement>
  </rsm:SupplyChainTradeTransaction>
</rsm:CrossIndustryInvoice>
"#,
        id = invoice.invoice_id
    )
}

fn sample_party(name: &str, street: &str, city: &str, state: &str, zip: &str, country: &str) -> PartyAddress {
    PartyAddress {
        name: name.into(),
        attention: Some("Receiving / QA Dock B".into()),
        street: street.into(),
        city: city.into(),
        state: state.into(),
        postal_code: zip.into(),
        country_iso2: country.into(),
        tax_id: Some("US-EIN-84-2910442".into()),
        email: Some("ops@bomcad.example".into()),
        phone: Some("+1 (512) 555-0194".into()),
    }
}

fn build_sample_po(line_count: u32) -> PurchaseOrder {
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("buyer.anna");
    let approver = Actor::system_admin("dir.marcus");

    let mut lines = Vec::new();
    for i in 1..=line_count {
        lines.push(PoLine {
            line_no: i * 10,
            part_id: PartId::new(format!("CNC-HSG-{i:03}")),
            description: format!(
                "6061-T6 Machined Stator Endbell Plate Variant {i} — Anodized Teal Clearances Verified"
            ),
            ordered_qty: Decimal::from(5 * i),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("142.50") + Decimal::from(i),
            weight_kg_per_unit: Some(d("1.45")),
            wbs_id: Some(WbsId::new("WBS-ETO-2026-07")),
            expected_delivery: Some(NaiveDate::from_ymd_opt(2026, 7, 15).unwrap()),
        });
    }

    let mut po = PurchaseOrder::draft(
        "PO-2026-0418",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("VEND-ALPS-DE"),
        Currency::EUR,
        Currency::USD,
        d("1.085"),
        Some("RFQ-2026-0112".into()),
        lines,
        &actor,
        &store,
        "test-writer",
    )
    .expect("draft PO");
    po.approve(&approver, &store, "test-writer").expect("approve PO");
    po
}

fn build_sample_tax_invoice() -> TaxInvoice {
    TaxInvoice {
        invoice_id: "RE-2026-00942".into(),
        company: CompanyCode::new("DE01"),
        series: "RE".into(),
        folio: "00942".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 6, 18, 10, 30, 0).unwrap(),
        due_date: NaiveDate::from_ymd_opt(2026, 7, 18).unwrap(),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "BOMCAD Precision GmbH".into(),
            tax_id: "DE298765432".into(),
            country_iso2: "DE".into(),
            postal_code: "80333".into(),
            state: "BY".into(),
            city: "München".into(),
            street: "Industriestraße 42".into(),
            tax_regime: Some("Regelbesteuerung § 19 UStG".into()),
            email: Some("billing@bomcad-de.example".into()),
            electronic_address: Some("billing@bomcad-de.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "RheinDrive Automation AG".into(),
            tax_id: "DE112233445".into(),
            country_iso2: "DE".into(),
            postal_code: "40213".into(),
            state: "NW".into(),
            city: "Düsseldorf".into(),
            street: "Königsallee 18".into(),
            tax_regime: None,
            email: Some("ap@rheindrive.example".into()),
            electronic_address: Some("991-12345-67".into()),
            electronic_scheme: Some("0204".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30 days SEPA transfer".into(),
        payment_method: "SEPA Credit Transfer".into(),
        payment_form: "58".into(),
        buyer_reference: Some("991-12345-67".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("ASM-STATOR-400V"),
                description: "ATEX Stator Housing Assembly 400V Rev B".into(),
                quantity: d("4"),
                unit: Unit::Ea,
                unit_price: d("1850.00"),
                line_total: d("7400.00"),
                commodity_code: Some("26101100".into()),
                tax_category: "S".into(),
                tax_rate: d("0.19"),
                tax_amount: d("1406.00"),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("KIT-SEAL-VITON"),
                description: "High-Temp Viton Flamepath Seal Kit".into(),
                quantity: d("4"),
                unit: Unit::Set,
                unit_price: d("150.00"),
                line_total: d("600.00"),
                commodity_code: Some("31401500".into()),
                tax_category: "S".into(),
                tax_rate: d("0.19"),
                tax_amount: d("114.00"),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: d("8000.00"),
        tax_total: d("1520.00"),
        withholding_total: Decimal::ZERO,
        grand_total: d("9520.00"),
        reference_po: Some("PO-RD-2026-881".into()),
        reference_so: Some("SO-DE-2026-309".into()),
        wbs_id: Some(WbsId::new("WBS-RHEIN-04")),
        partner_company: None,
    }
}

fn build_sample_inspection() -> InspectionRecord {
    let plan = InspectionPlan {
        id: InspectionPlanId::new("IP-STATOR-ATEX-B"),
        part_id: PartId::new("ASM-STATOR-400V"),
        revision: Revision::new("B"),
        stage: InspectionStage::FinalFat,
        title: "ATEX 400V Stator Final Acceptance & 3D Fit Clearance Proof".into(),
        characteristics: vec![
            Characteristic::bilateral(
                "CH-FLAME-GAP",
                "Flamepath Radial Clearance",
                d("0.200"),
                d("-0.050"),
                d("0.080"),
                Unit::Mm,
            )
            .with_critical(true)
            .with_method("Pin Gauge + CMM"),
            Characteristic::symmetric(
                "CH-BORE-ID",
                "Bearing Seat Bore Diameter",
                d("62.000"),
                d("0.015"),
                Unit::Mm,
            )
            .with_critical(true)
            .with_method("CMM"),
            Characteristic::limits(
                "CH-IR-MEGOHM",
                "Stator Winding Insulation Clearance",
                d("2.500"),
                d("4.000"),
                Unit::Mm,
            ),
        ],
        required_digital_checks: vec![DigitalCheckKind::Fit, DigitalCheckKind::Rule],
        atex_certificate_ref: Some("TUV-26-ATEX-9941X".into()),
    };

    let rec = InspectionRecord::evaluate(
        &plan,
        "qa.elena",
        RecordInspectionInput {
            id: "INSP-2026-7712".into(),
            company: CompanyCode::new("DE01"),
            plant: PlantId::new("DE-01"),
            plan_id: plan.id.clone(),
            lot_id: Some(LotId::new("LOT-2026-0612-A")),
            serial_no: Some(SerialNo::new("SN-VT400-000842")),
            work_order_id: Some("WO-2026-0042".into()),
            purchase_order_id: None,
            wbs_id: Some(WbsId::new("WBS-RHEIN-04")),
            inspected_at: NaiveDate::from_ymd_opt(2026, 6, 17).unwrap(),
            git_commit: Some("a4f89c1e23b0".into()),
            digital_checks: vec![
                DigitalCheckEvidence {
                    check_id: "FIT-FLAME-01".into(),
                    kind: DigitalCheckKind::Fit,
                    name: "bomcad-fit Rotor-to-Stator Flamepath Clearance".into(),
                    verdict: CheckVerdict::Pass,
                    git_commit: Some("a4f89c1e23b0".into()),
                    measured_value: Some(d("0.212")),
                    limit_min: Some(d("0.150")),
                    limit_max: Some(d("0.280")),
                    unit: Some(Unit::Mm),
                    linked_characteristic_id: Some("CH-FLAME-GAP".into()),
                    artifact_ref: Some("fit/stator-flamepath.json".into()),
                    notes: "3D solid intersection check = 0.000 mm interference; min radial clearance 0.212 mm".into(),
                },
                DigitalCheckEvidence {
                    check_id: "RULE-ATEX-02".into(),
                    kind: DigitalCheckKind::Rule,
                    name: "IEC 60079-1 Flamepath Length >= 12.5 mm".into(),
                    verdict: CheckVerdict::Pass,
                    git_commit: Some("a4f89c1e23b0".into()),
                    measured_value: Some(d("14.200")),
                    limit_min: Some(d("12.500")),
                    limit_max: None,
                    unit: Some(Unit::Mm),
                    linked_characteristic_id: None,
                    artifact_ref: None,
                    notes: "All flamepath joints exceed IEC 60079-1 minimum".into(),
                },
                DigitalCheckEvidence {
                    check_id: "PRINT-COUPON-03".into(),
                    kind: DigitalCheckKind::Print,
                    name: "PA12-CF Seal Retainer Coupon Slice Check".into(),
                    verdict: CheckVerdict::Pass,
                    git_commit: Some("a4f89c1e23b0".into()),
                    measured_value: Some(d("0.180")),
                    limit_min: Some(d("0.100")),
                    limit_max: Some(d("0.250")),
                    unit: Some(Unit::Mm),
                    linked_characteristic_id: None,
                    artifact_ref: Some("plates/retainer-coupon.gcode.3mf".into()),
                    notes: "Zero unsupported overhangs; bed bounds verified".into(),
                },
            ],
            measurements: vec![
                PhysicalMeasurement {
                    characteristic_id: "CH-FLAME-GAP".into(),
                    sample_no: 1,
                    measured: Qty::new(d("0.224"), Unit::Mm),
                    is_coupon: true,
                    gauge_id: Some("CMM-ZEISS-01".into()),
                    notes: Some("Physical test coupon".into()),
                },
                PhysicalMeasurement {
                    characteristic_id: "CH-FLAME-GAP".into(),
                    sample_no: 2,
                    measured: Qty::new(d("0.218"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: Some("CMM-ZEISS-01".into()),
                    notes: Some("Production unit S/N SN-VT400-000842".into()),
                },
                PhysicalMeasurement {
                    characteristic_id: "CH-BORE-ID".into(),
                    sample_no: 1,
                    measured: Qty::new(d("62.004"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: Some("CMM-ZEISS-01".into()),
                    notes: None,
                },
                PhysicalMeasurement {
                    characteristic_id: "CH-IR-MEGOHM".into(),
                    sample_no: 1,
                    measured: Qty::new(d("3.150"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: Some("CAL-MIT-04".into()),
                    notes: None,
                },
            ],
        },
    )
    .expect("evaluate inspection");
    assert_eq!(rec.verdict, InspectionVerdict::Pass);
    assert_eq!(rec.coupon_vs_cad_deltas.len(), 1);
    rec
}

// ============================================================================
// Master End-to-End Test: All 6 Production PDFs + PDF/A-3b Round-Trip + XSD + macOS CoreGraphics
// ============================================================================

#[test]
fn generate_and_verify_all_six_industrial_pdfs_and_macos_rasterization() {
    let tmp = TempDir::new().expect("create tempdir");

    // ------------------------------------------------------------------------
    // 1. Purchase Order PDF (Letter)
    // ------------------------------------------------------------------------
    let po = build_sample_po(5);
    let po_ctx = PurchaseOrderDocContext {
        buyer: sample_party(
            "BOMCAD Robotics Inc.",
            "740 Congress Ave Suite 900",
            "Austin",
            "TX",
            "78701",
            "US",
        ),
        vendor: sample_party(
            "Alps Precision CNC GmbH",
            "Werkstrasse 14",
            "Augsburg",
            "BY",
            "86153",
            "DE",
        ),
        ship_to: sample_party(
            "BOMCAD Plant US-01 — Receiving Dock 3",
            "4100 Industrial Pkwy",
            "Round Rock",
            "TX",
            "78664",
            "US",
        ),
        wbs_id: Some(WbsId::new("WBS-ETO-2026-07")),
        payment_terms: "Net 30 Days".into(),
        delivery_terms: "DAP Austin Plant US-01".into(),
        shipping_method: Some("DHL Express Worldwide".into()),
        freight_amount: d("285.00"),
        tax_amount: Decimal::ZERO,
        notes: vec![
            "Material certifications (EN 10204 3.1) required with every aluminum billet lot.".into(),
        ],
        qr_uri_override: None,
        page_size_a4: false,
    };
    let po_pdf = render_purchase_order_pdf(&po, &po_ctx).expect("render PO PDF");
    let po_path = tmp.path().join("01_purchase_order.pdf");
    std::fs::write(&po_path, &po_pdf).unwrap();

    let po_stats = assert_valid_pdf17_structure(&po_pdf);
    assert!(
        po_stats.object_count >= 7,
        "PO PDF must contain catalog, pages, fonts, info, page, and stream objects"
    );
    assert_eq!(po_stats.page_count, 1);
    assert!(
        count_vector_rect_fills(&po_stats.decompressed_page_streams[0]) > 50,
        "PO PDF must contain real vector QR and Code128 barcode rectangles"
    );
    assert!(po_stats.decompressed_page_streams[0].contains("PURCHASE ORDER"));
    assert!(po_stats.decompressed_page_streams[0].contains("PO-2026-0418"));
    assert!(po_stats.decompressed_page_streams[0].contains("WBS-ETO-2026-07"));
    assert!(po_stats.decompressed_page_streams[0].contains("0.0000 0.4784 0.4627"));
    assert!(po_stats.decompressed_page_streams[0].contains("Page 1 of 1"));

    // ------------------------------------------------------------------------
    // 2. Packing Slip PDF (Letter)
    // ------------------------------------------------------------------------
    let packing = PackingSlipData {
        shipment_id: "SHP-2026-0881".into(),
        sales_order_id: "SO-US-2026-441".into(),
        customer_po: Some("CPO-99412".into()),
        ship_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        carrier: "FedEx Freight".into(),
        service_level: "Priority Air".into(),
        tracking_number: Some("7748-9921-0042".into()),
        incoterms: Some("DAP Munich".into()),
        ship_from: sample_party(
            "BOMCAD Plant US-01",
            "4100 Industrial Pkwy",
            "Round Rock",
            "TX",
            "78664",
            "US",
        ),
        ship_to: sample_party(
            "RheinDrive Automation AG",
            "Koenigsallee 18",
            "Duesseldorf",
            "NW",
            "40213",
            "DE",
        ),
        handling_units: vec![
            HandlingUnit {
                unit_id: "PLT-01".into(),
                package_type: "ISPM-15 Euro Pallet".into(),
                dimensions_cm: "120 x 80 x 95 cm".into(),
                net_weight_kg: d("118.40"),
                gross_weight_kg: d("142.00"),
                tracking_or_sscc: Some("003761234500000018".into()),
            },
            HandlingUnit {
                unit_id: "CTN-02".into(),
                package_type: "ESD Double-Wall Carton".into(),
                dimensions_cm: "45 x 35 x 28 cm".into(),
                net_weight_kg: d("6.80"),
                gross_weight_kg: d("7.95"),
                tracking_or_sscc: Some("003761234500000025".into()),
            },
        ],
        lines: vec![
            PackingSlipLine {
                line_no: 1,
                part_id: PartId::new("ASM-STATOR-400V"),
                description: "ATEX Stator Housing Assembly 400V Rev B".into(),
                quantity_shipped: d("2"),
                unit: Unit::Ea,
                lot_id: Some(LotId::new("LOT-2026-0612-A")),
                serial_numbers: vec![
                    SerialNo::new("SN-VT400-000842"),
                    SerialNo::new("SN-VT400-000843"),
                ],
                handling_unit_id: "PLT-01".into(),
                net_weight_kg: d("118.40"),
                country_of_origin: Some("US".into()),
            },
            PackingSlipLine {
                line_no: 2,
                part_id: PartId::new("KIT-SEAL-VITON"),
                description: "High-Temp Viton Flamepath Seal Kit".into(),
                quantity_shipped: d("4"),
                unit: Unit::Set,
                lot_id: Some(LotId::new("LOT-SEAL-2605")),
                serial_numbers: vec![],
                handling_unit_id: "CTN-02".into(),
                net_weight_kg: d("6.80"),
                country_of_origin: Some("DE".into()),
            },
        ],
        special_instructions: vec![
            "Keep dry. ShockWatch indicator attached to PLT-01; inspect prior to signing BOL.".into(),
        ],
        qr_uri_override: None,
        page_size_a4: false,
    };
    let ps_pdf = render_packing_slip_pdf(&packing).expect("render packing slip PDF");
    let ps_path = tmp.path().join("02_packing_slip.pdf");
    std::fs::write(&ps_path, &ps_pdf).unwrap();

    let ps_stats = assert_valid_pdf17_structure(&ps_pdf);
    assert_eq!(ps_stats.page_count, 1);
    assert!(count_vector_rect_fills(&ps_stats.decompressed_page_streams[0]) > 50);
    assert!(ps_stats.decompressed_page_streams[0].contains("PACKING SLIP"));
    assert!(ps_stats.decompressed_page_streams[0].contains("PLT-01"));
    assert!(ps_stats.decompressed_page_streams[0].contains("SN-VT400-000842"));

    // ------------------------------------------------------------------------
    // 3. International Customs Commercial Invoice PDF (A4)
    // ------------------------------------------------------------------------
    let comm_inv = CommercialInvoiceData {
        invoice_number: "CI-2026-00519".into(),
        invoice_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        export_reference: Some("EXP-US-2026-0881".into()),
        awb_or_bl_number: Some("020-88412095".into()),
        incoterm: Incoterm::Dap,
        incoterm_place: "Munich, Germany".into(),
        currency: Currency::USD,
        secondary_currency: Some(Currency::EUR),
        secondary_fx_rate: Some(d("0.9215")),
        exporter: CustomsParty {
            legal_name: "BOMCAD Robotics Inc.".into(),
            tax_id_label: "EIN".into(),
            tax_id: "84-2910442".into(),
            eori: Some("US842910442000".into()),
            street: "4100 Industrial Pkwy".into(),
            city: "Round Rock".into(),
            state: "TX".into(),
            postal_code: "78664".into(),
            country_iso2: "US".into(),
            contact: Some("export-desk@bomcad.example".into()),
        },
        importer: CustomsParty {
            legal_name: "RheinDrive Automation AG".into(),
            tax_id_label: "USt-IdNr".into(),
            tax_id: "DE112233445".into(),
            eori: Some("DE4819203847120".into()),
            street: "Koenigsallee 18".into(),
            city: "Duesseldorf".into(),
            state: "".into(),
            postal_code: "40213".into(),
            country_iso2: "DE".into(),
            contact: Some("customs@rheindrive.example".into()),
        },
        reason_for_export: "Permanent Commercial Sale".into(),
        total_packages: 2,
        lines: vec![
            CommercialInvoiceLine {
                line_no: 1,
                part_id: PartId::new("ASM-STATOR-400V"),
                description: "Industrial Brushless Motor Stator Assembly 400V".into(),
                hs_code: "8503.00.99".into(),
                country_of_origin: "US".into(),
                quantity: d("2"),
                unit: Unit::Ea,
                unit_value: d("2100.00"),
                net_mass_kg: d("118.40"),
                gross_mass_kg: d("142.00"),
            },
            CommercialInvoiceLine {
                line_no: 2,
                part_id: PartId::new("KIT-SEAL-VITON"),
                description: "Fluoroelastomer Rotary Shaft Seal Kit".into(),
                hs_code: "4016.93.50".into(),
                country_of_origin: "MX".into(),
                quantity: d("4"),
                unit: Unit::Set,
                unit_value: d("165.00"),
                net_mass_kg: d("6.80"),
                gross_mass_kg: d("7.95"),
            },
        ],
        freight_cost: d("420.00"),
        insurance_cost: d("65.00"),
        origin_declaration: "The exporter of the products covered by this document declares that, \
            except where otherwise clearly indicated, these products are of US / MX preferential \
            origin under applicable trade rules and contain no dual-use military controlled items."
            .into(),
        signatory_name: "Elena Vance".into(),
        signatory_title: "Director of Trade Compliance".into(),
        qr_uri_override: None,
        page_size_a4: true,
    };
    let ci_pdf = render_commercial_invoice_pdf(&comm_inv).expect("render commercial invoice PDF");
    let ci_path = tmp.path().join("03_commercial_invoice.pdf");
    std::fs::write(&ci_path, &ci_pdf).unwrap();

    let ci_stats = assert_valid_pdf17_structure(&ci_pdf);
    assert_eq!(ci_stats.page_count, 1);
    assert!(count_vector_rect_fills(&ci_stats.decompressed_page_streams[0]) > 50);
    assert!(ci_stats.decompressed_page_streams[0].contains("COMMERCIAL INVOICE"));
    assert!(ci_stats.decompressed_page_streams[0].contains("8503.00.99"));
    assert!(ci_stats.decompressed_page_streams[0].contains("DAP Munich"));
    assert!(ci_stats.decompressed_page_streams[0].contains("DE112233445"));

    // ------------------------------------------------------------------------
    // 4. Certificate of Conformance PDF (A4, with 3D `fit` clearance proof + QA measurements)
    // ------------------------------------------------------------------------
    let inspection = build_sample_inspection();
    let coc = CertificateOfConformanceData {
        certificate_id: "COC-2026-00842".into(),
        issue_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        serial_no: SerialNo::new("SN-VT400-000842"),
        part_id: PartId::new("ASM-STATOR-400V"),
        part_description: "ATEX Stator Housing Assembly 400V".into(),
        revision: Revision::new("B"),
        work_order_id: "WO-2026-0042".into(),
        sales_order_id: Some("SO-DE-2026-309".into()),
        customer_po: Some("PO-RD-2026-881".into()),
        wbs_id: Some(WbsId::new("WBS-RHEIN-04")),
        git_commit: Some("a4f89c1e23b0d912".into()),
        manufacturer: sample_party(
            "BOMCAD Precision GmbH",
            "Industriestrasse 42",
            "Muenchen",
            "BY",
            "80333",
            "DE",
        ),
        customer: sample_party(
            "RheinDrive Automation AG",
            "Koenigsallee 18",
            "Duesseldorf",
            "NW",
            "40213",
            "DE",
        ),
        as_built_genealogy: vec![
            AsBuiltComponentLot {
                bom_position: "10".into(),
                part_id: PartId::new("CNC-HSG-001"),
                revision: Revision::new("B"),
                description: "6061-T6 Machined Stator Housing Shell".into(),
                lot_id: LotId::new("LOT-ALU-260411"),
                child_serial_no: Some(SerialNo::new("HSG-SN-9012")),
                supplier_or_plant: "Alps CNC".into(),
                quantity: Qty::each(1),
            },
            AsBuiltComponentLot {
                bom_position: "20".into(),
                part_id: PartId::new("WND-COIL-400V"),
                revision: Revision::new("A"),
                description: "Class-H Vacuum Impregnated Copper Stator Winding".into(),
                lot_id: LotId::new("LOT-CU-260503"),
                child_serial_no: Some(SerialNo::new("WND-SN-4402")),
                supplier_or_plant: "DE-01".into(),
                quantity: Qty::each(1),
            },
            AsBuiltComponentLot {
                bom_position: "30".into(),
                part_id: PartId::new("KIT-SEAL-VITON"),
                revision: Revision::new("C"),
                description: "Viton Flamepath O-Ring & Retainer Set".into(),
                lot_id: LotId::new("LOT-SEAL-2605"),
                child_serial_no: None,
                supplier_or_plant: "Freudenberg".into(),
                quantity: Qty::new(d("1"), Unit::Set),
            },
        ],
        inspections: vec![inspection],
        conformance_statement: "We hereby certify that serialized unit SN-VT400-000842 was \
            manufactured, digitally verified via BOMCAD 3D fit clearance analysis, and physically \
            inspected in full compliance with engineering revision B and ISO 9001:2015 / ATEX \
            Directive 2014/34/EU requirements."
            .into(),
        qa_sign_off: QaSignOff {
            qa_engineer_name: "Dr. Elena Weber".into(),
            qa_title: "Lead Quality Engineer".into(),
            inspector_id: "qa.elena".into(),
            signed_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
            quality_standard: Some("ISO 9001:2015 / ATEX".into()),
            atex_or_cert_ref: Some("TUV-26-ATEX-9941X".into()),
        },
        qr_uri_override: None,
        page_size_a4: true,
    };
    let coc_pdf = render_coc_pdf(&coc).expect("render CoC PDF");
    let coc_path = tmp.path().join("04_certificate_of_conformance.pdf");
    std::fs::write(&coc_path, &coc_pdf).unwrap();

    let coc_stats = assert_valid_pdf17_structure(&coc_pdf);
    assert!(coc_stats.page_count >= 1);
    let coc_all_text = coc_stats.decompressed_page_streams.join("\n");
    assert!(count_vector_rect_fills(&coc_stats.decompressed_page_streams[0]) > 50);
    assert!(coc_all_text.contains("CERTIFICATE OF CONFORMANCE"));
    assert!(coc_all_text.contains("SN-VT400-000842"));
    assert!(coc_all_text.contains("FIT-FLAME-01"));
    assert!(coc_all_text.contains("0.212 mm"));
    assert!(coc_all_text.contains("LOT-ALU-260411"));
    assert!(coc_all_text.contains("PASS"));

    // ------------------------------------------------------------------------
    // 5. Hybrid PDF/A-3b Factur-X Invoice (A4 + embedded EN 16931 CII XML)
    // ------------------------------------------------------------------------
    let tax_inv = build_sample_tax_invoice();
    let cii_xml = sample_en16931_cii_xml(&tax_inv);
    let cii_bytes = cii_xml.as_bytes().to_vec();

    let fx_opts = HybridInvoiceOptions {
        xml_filename: "factur-x.xml".into(),
        conformance_level: "EN 16931".into(),
        bank_details: Some(SellerBankDetails {
            account_holder: "BOMCAD Precision GmbH".into(),
            iban: "DE89 3704 0044 0532 0130 00".into(),
            bic: "COBADEFFXXX".into(),
            bank_name: Some("Commerzbank Muenchen".into()),
        }),
        legal_notes: vec![
            "USt-IdNr: DE298765432 · Amtsgericht Muenchen HRB 294812".into(),
        ],
        compress_embedded_xml: true,
        qr_payload_override: None,
    };
    let fx_pdf = render_hybrid_facturx_pdf(&tax_inv, &cii_bytes, &fx_opts)
        .expect("render hybrid Factur-X PDF/A-3b");
    let fx_path = tmp.path().join("05_hybrid_facturx_pdfa3b.pdf");
    std::fs::write(&fx_path, &fx_pdf).unwrap();

    let fx_stats = assert_valid_pdf17_structure(&fx_pdf);
    assert_eq!(fx_stats.page_count, 1);
    assert!(count_vector_rect_fills(&fx_stats.decompressed_page_streams[0]) > 50);

    // Assert PDF/A-3b specification markers in PDF bytes.
    let fx_lossy = String::from_utf8_lossy(&fx_pdf);
    assert!(fx_lossy.contains("/AFRelationship /Alternative"));
    assert!(fx_lossy.contains("/OutputIntents"));
    assert!(fx_lossy.contains("/GTS_PDFA1"));
    assert!(fx_lossy.contains("/DestOutputProfile"));
    assert!(fx_lossy.contains("/Type /EmbeddedFile"));
    assert!(fx_lossy.contains("/Subtype /text#2Fxml"));
    assert!(fx_lossy.contains("/Names << /EmbeddedFiles"));
    assert!(fx_lossy.contains("/AF ["));
    assert!(fx_lossy.contains("<pdfaid:part>3</pdfaid:part>"));
    assert!(fx_lossy.contains("<pdfaid:conformance>B</pdfaid:conformance>"));
    assert!(fx_lossy.contains("<fx:DocumentFileName>factur-x.xml</fx:DocumentFileName>"));
    assert!(fx_lossy.contains("<fx:DocumentType>INVOICE</fx:DocumentType>"));
    assert!(fx_lossy.contains("<fx:ConformanceLevel>EN 16931</fx:ConformanceLevel>"));

    // Assert 100% byte-identical round-trip via our pure-Rust PDF parser!
    let (extracted_name, extracted_xml) =
        extract_embedded_xml(&fx_pdf).expect("extract_embedded_xml from PDF/A-3b");
    assert_eq!(extracted_name, "factur-x.xml");
    assert_eq!(
        extracted_xml, cii_bytes,
        "extracted XML must be 100% byte-identical to original CII XML"
    );

    // Validate the extracted CII XML offline via REAL `xmllint --nonet --schema` against
    // the official UN/CEFACT CrossIndustryInvoice_100pD16B.xsd!
    let extracted_xml_path = tmp.path().join("extracted_facturx.xml");
    std::fs::write(&extracted_xml_path, &extracted_xml).unwrap();
    let schema_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("schemas")
        .join("cii")
        .join("CrossIndustryInvoice_100pD16B.xsd");
    assert!(schema_path.exists(), "official CII D16B XSD must exist");

    let xmllint_out = Command::new("xmllint")
        .arg("--nonet")
        .arg("--noout")
        .arg("--schema")
        .arg(&schema_path)
        .arg(&extracted_xml_path)
        .output()
        .expect("run xmllint");
    assert!(
        xmllint_out.status.success(),
        "xmllint CII D16B validation failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&xmllint_out.stdout),
        String::from_utf8_lossy(&xmllint_out.stderr)
    );

    // Also validate well-formedness of our embedded XMP packet via xmllint.
    let xmp_start = fx_lossy.find("<x:xmpmeta").expect("xmpmeta start");
    let xmp_end = fx_lossy.find("</x:xmpmeta>").expect("xmpmeta end") + "</x:xmpmeta>".len();
    let xmp_path = tmp.path().join("extracted_xmp.xml");
    std::fs::write(&xmp_path, &fx_lossy[xmp_start..xmp_end]).unwrap();
    let xmp_check = Command::new("xmllint")
        .arg("--noout")
        .arg(&xmp_path)
        .output()
        .expect("run xmllint on XMP");
    assert!(
        xmp_check.status.success(),
        "XMP XML packet not well-formed: {}",
        String::from_utf8_lossy(&xmp_check.stderr)
    );

    // Also test third-party Poppler `pdfdetach` if available on this host.
    if let Ok(detach_list) = Command::new("pdfdetach").arg("-list").arg(&fx_path).output() {
        assert!(detach_list.status.success());
        let list_out = String::from_utf8_lossy(&detach_list.stdout);
        assert!(
            list_out.contains("factur-x.xml"),
            "pdfdetach must detect embedded factur-x.xml, got: {list_out}"
        );
        let detach_dir = tmp.path().join("detached");
        std::fs::create_dir_all(&detach_dir).unwrap();
        let save_out = Command::new("pdfdetach")
            .arg("-saveall")
            .arg("-o")
            .arg(&detach_dir)
            .arg(&fx_path)
            .output()
            .expect("pdfdetach -saveall");
        assert!(save_out.status.success());
        let detached_bytes = std::fs::read(detach_dir.join("factur-x.xml")).unwrap();
        assert_eq!(
            detached_bytes, cii_bytes,
            "Poppler pdfdetach extracted XML must also match input byte-for-byte"
        );
    }

    // ------------------------------------------------------------------------
    // 6. QR Shop-Floor Traveler PDF (Letter)
    // ------------------------------------------------------------------------
    let routing = Routing {
        id: RoutingId::new("RTG-STATOR-400V-B"),
        part_id: PartId::new("ASM-STATOR-400V"),
        revision: Revision::new("B"),
        plant: PlantId::new("DE-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CNC-02"),
                description: "Finish-bore bearing seats & ATEX flamepath diameter".into(),
                setup_minutes: d("35"),
                run_minutes_per_unit: d("22"),
                queue_minutes: d("15"),
                linked_plate_or_guide: Some("cnc/stator-bore-revB.nc".into()),
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-3DP-01"),
                description: "Print PA12-CF seal retainer & clearance coupon".into(),
                setup_minutes: d("10"),
                run_minutes_per_unit: d("45"),
                queue_minutes: d("10"),
                linked_plate_or_guide: Some("plates/retainer-revB.gcode.3mf".into()),
            },
            RoutingOperation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-ASM-01"),
                description: "Press-fit stator winding, install Viton flamepath seals, torque M6 bolts 10 Nm".into(),
                setup_minutes: d("15"),
                run_minutes_per_unit: d("30"),
                queue_minutes: d("5"),
                linked_plate_or_guide: Some("guides/stator-final-assy.md".into()),
            },
            RoutingOperation {
                seq: 40,
                work_center_id: WorkCenterId::new("WC-QA-CMM"),
                description: "CMM flamepath clearance verification & Hi-Pot 2.5 kV test".into(),
                setup_minutes: d("10"),
                run_minutes_per_unit: d("15"),
                queue_minutes: d("5"),
                linked_plate_or_guide: Some("qa/IP-STATOR-ATEX-B.json".into()),
            },
        ],
    };
    routing.validate().expect("valid routing");

    let work_order = WorkOrder {
        id: WorkOrderId::new("WO-2026-0042"),
        company: CompanyCode::new("DE01"),
        plant: PlantId::new("DE-01"),
        part_id: PartId::new("ASM-STATOR-400V"),
        revision: Revision::new("B"),
        planned_qty: Qty::each(4),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::InProgress,
        routing_id: routing.id.clone(),
        wbs_id: Some(WbsId::new("WBS-RHEIN-04")),
        currency: Currency::EUR,
        functional_currency: Currency::EUR,
        fx_rate: Decimal::ONE,
        standard_unit_cost: d("1120.00"),
        planned_start: NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
        planned_due: NaiveDate::from_ymd_opt(2026, 6, 20).unwrap(),
        actual_start: Some(NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()),
        actual_finish: None,
        git_commit: Some("a4f89c1e23b0".into()),
        reservations: vec![
            ComponentReservation {
                part_id: PartId::new("CNC-HSG-001"),
                required_qty: Qty::each(4),
                issued_qty: d("4"),
                unit_standard_cost: d("310.00"),
                storage_location: StorageLocation::new("Q-PROJ"),
                backflush: false,
            },
            ComponentReservation {
                part_id: PartId::new("WND-COIL-400V"),
                required_qty: Qty::each(4),
                issued_qty: d("4"),
                unit_standard_cost: d("480.00"),
                storage_location: StorageLocation::new("RAW"),
                backflush: false,
            },
            ComponentReservation {
                part_id: PartId::new("KIT-SEAL-VITON"),
                required_qty: Qty::new(d("4"), Unit::Set),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: d("65.00"),
                storage_location: StorageLocation::new("RAW"),
                backflush: true,
            },
        ],
        confirmations: vec![OperationConfirmation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-CNC-02"),
            actual_setup_minutes: d("32"),
            actual_run_minutes: d("86"),
            actual_labor_minutes: d("118"),
            actual_machine_minutes: d("118"),
            good_qty: d("4"),
            scrap_qty: Decimal::ZERO,
            scrap_reason: None,
            labor_cost: d("135.00"),
            machine_cost: d("210.00"),
            scrap_cost: Decimal::ZERO,
            confirmed_at: NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
            operator_id: "op.lukas".into(),
        }],
        wip_material_cost: d("3160.00"),
        wip_labor_cost: d("135.00"),
        wip_machine_cost: d("210.00"),
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: d("3505.00"),
    };

    let mut wc_names = BTreeMap::new();
    wc_names.insert(WorkCenterId::new("WC-CNC-02"), "DMG 5-Axis Mill".into());
    wc_names.insert(WorkCenterId::new("WC-3DP-01"), "Bambu X1E PA12-CF".into());
    wc_names.insert(WorkCenterId::new("WC-ASM-01"), "Clean Assembly Cell".into());
    wc_names.insert(WorkCenterId::new("WC-QA-CMM"), "Zeiss CMM & Hi-Pot".into());

    let trav_ctx = TravelerContext {
        facility_name: "BOMCAD Precision GmbH — Plant DE-01".into(),
        part_description: "ATEX Stator Housing Assembly 400V".into(),
        part_dimensions: Some(PartDimensionsMm {
            length_mm: d("215.0"),
            width_mm: d("215.0"),
            height_mm: d("168.5"),
            mass_g: Some(d("5920.0")),
        }),
        material_spec: Some("6061-T6 Housing + Class-H Cu Winding + PA12-CF Retainer".into()),
        mes_base_url: "http://mes.bomcad.local".into(),
        work_center_names: wc_names,
        safety_and_tooling_notes: vec![
            "ESD wrist strap mandatory at WC-ASM-01. Verify ATEX flamepath gap [0.150, 0.280] mm before closing housing.".into(),
        ],
        page_size_a4: false,
    };

    let trav_pdf = render_shop_floor_traveler_pdf(&work_order, &routing, &trav_ctx)
        .expect("render shop-floor traveler PDF");
    let trav_path = tmp.path().join("06_shop_floor_traveler.pdf");
    std::fs::write(&trav_path, &trav_pdf).unwrap();

    let trav_stats = assert_valid_pdf17_structure(&trav_pdf);
    assert!(trav_stats.page_count >= 1);
    let trav_all = trav_stats.decompressed_page_streams.join("\n");
    assert!(count_vector_rect_fills(&trav_stats.decompressed_page_streams[0]) > 50);
    assert!(trav_all.contains("SHOP-FLOOR TRAVELER"));
    assert!(trav_all.contains("WO-2026-0042"));
    assert!(trav_all.contains("http://mes.bomcad.local/mes?wo=WO-2026-0042"));
    assert!(trav_all.contains("215.0 x 215.0 x 168.5 mm"));
    assert!(trav_all.contains("plates/retainer-revB.gcode.3mf"));

    // ------------------------------------------------------------------------
    // 7. Real macOS CoreGraphics (`qlmanage -t`) + Poppler + Python Verification
    // ------------------------------------------------------------------------
    let all_pdfs = [
        (&po_path, "Letter", 612.0_f64, 792.0_f64),
        (&ps_path, "Letter", 612.0, 792.0),
        (&ci_path, "A4", 595.28, 841.89),
        (&coc_path, "A4", 595.28, 841.89),
        (&fx_path, "A4", 595.28, 841.89),
        (&trav_path, "Letter", 612.0, 792.0),
    ];

    // Python byte/xref/stream sanity check across all 6 generated PDFs.
    let py_check = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import sys, zlib
for p in sys.argv[1:]:
    data = open(p, "rb").read()
    assert data.startswith(b"%PDF-1.7\n"), f"{p}: bad header"
    assert data.rstrip().endswith(b"%%EOF"), f"{p}: bad EOF"
    idx = data.rfind(b"startxref")
    assert idx != -1, f"{p}: no startxref"
    xref_off = int(data[idx+9:].split()[0])
    assert data[xref_off:xref_off+4] == b"xref", f"{p}: bad xref offset"
    assert b"/FlateDecode" in data, f"{p}: missing FlateDecode"
print(f"Python verified {len(sys.argv)-1} PDF 1.7 files cleanly")
"#,
        )
        .args(all_pdfs.iter().map(|(p, _, _, _)| p.as_os_str()))
        .output()
        .expect("run python3 PDF structure check");
    assert!(
        py_check.status.success(),
        "python3 check failed: {}",
        String::from_utf8_lossy(&py_check.stderr)
    );

    // Optional diagnostic dump when inspecting rendered pages locally.
    if let Ok(dump_dir) = std::env::var("BOMCAD_DOCS_PDF_DUMP_DIR") {
        let out_dir = PathBuf::from(dump_dir);
        let _ = std::fs::create_dir_all(&out_dir);
        for (src, _, _, _) in &all_pdfs {
            if let Some(name) = src.file_name() {
                let _ = std::fs::copy(src, out_dir.join(name));
            }
        }
    }

    // Poppler `pdftotext` extraction sanity check (including German WinAnsi umlauts).
    if let Ok(txt_out) = Command::new("pdftotext").arg(&fx_path).arg("-").output() {
        assert!(txt_out.status.success());
        let extracted_txt = String::from_utf8_lossy(&txt_out.stdout);
        assert!(
            extracted_txt.contains("RE-2026-00942")
                && extracted_txt.contains("München")
                && extracted_txt.contains("Düsseldorf")
                && extracted_txt.contains("9,520.00 EUR"),
            "pdftotext output missing expected invoice fields or WinAnsi umlauts:\n{extracted_txt}"
        );
    }

    // Poppler `pdfinfo` sanity check (when installed).
    if let Ok(info_probe) = Command::new("pdfinfo").arg(&fx_path).output() {
        assert!(
            info_probe.status.success(),
            "pdfinfo failed: {}",
            String::from_utf8_lossy(&info_probe.stderr)
        );
        for (path, label, exp_w, exp_h) in &all_pdfs {
            let out = Command::new("pdfinfo").arg(path).output().expect("pdfinfo");
            assert!(
                out.status.success(),
                "pdfinfo failed on {}: {}",
                path.display(),
                String::from_utf8_lossy(&out.stderr)
            );
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                stdout.contains("PDF version:") && stdout.contains("1.7"),
                "expected PDF 1.7 in pdfinfo for {}: {stdout}",
                path.display()
            );
            // Verify MediaBox dimensions reported by Poppler match Letter/A4.
            let expected_w_str = format!("{}", *exp_w as i32);
            let expected_h_str = format!("{}", *exp_h as i32);
            assert!(
                stdout.contains(&expected_w_str) && stdout.contains(&expected_h_str),
                "expected {label} ({exp_w}x{exp_h}) in pdfinfo for {}: {stdout}",
                path.display()
            );
        }
    }

    // macOS CoreGraphics QuickLook rasterization (`qlmanage -t`) proving real Apple PDF parser
    // parses and rasterizes our generated PDFs cleanly with zero errors.
    #[cfg(target_os = "macos")]
    {
        let ql_dir = tmp.path().join("ql_thumbs");
        std::fs::create_dir_all(&ql_dir).unwrap();
        let ql = Command::new("/usr/bin/qlmanage")
            .arg("-t")
            .arg("-s")
            .arg("900")
            .arg("-o")
            .arg(&ql_dir)
            .arg(&fx_path)
            .arg(&trav_path)
            .output()
            .expect("run qlmanage");
        assert!(
            ql.status.success(),
            "qlmanage CoreGraphics rasterization failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&ql.stdout),
            String::from_utf8_lossy(&ql.stderr)
        );
        let fx_thumb = ql_dir.join("05_hybrid_facturx_pdfa3b.pdf.png");
        let trav_thumb = ql_dir.join("06_shop_floor_traveler.pdf.png");
        for thumb in [&fx_thumb, &trav_thumb] {
            let png = std::fs::read(thumb).unwrap_or_else(|e| {
                panic!("missing qlmanage CoreGraphics PNG {}: {e}", thumb.display())
            });
            assert!(
                png.starts_with(b"\x89PNG\r\n\x1a\n") && png.len() > 5_000,
                "invalid CoreGraphics rasterized PNG at {} ({} bytes)",
                thumb.display(),
                png.len()
            );
        }
    }
}

// ============================================================================
// Multi-Page Pagination & Automatic Page-Break Footer Test
// ============================================================================

#[test]
fn multi_page_po_auto_paginates_with_repeated_headers_and_page_x_of_y_footers() {
    let big_po = build_sample_po(36);
    let ctx = PurchaseOrderDocContext {
        buyer: sample_party("BOMCAD Robotics Inc.", "740 Congress Ave", "Austin", "TX", "78701", "US"),
        vendor: sample_party("Alps Precision CNC GmbH", "Werkstrasse 14", "Augsburg", "BY", "86153", "DE"),
        ship_to: sample_party("BOMCAD Plant US-01", "4100 Industrial Pkwy", "Round Rock", "TX", "78664", "US"),
        wbs_id: Some(WbsId::new("WBS-ETO-2026-07")),
        payment_terms: "Net 45 Days".into(),
        delivery_terms: "EXW Augsburg".into(),
        shipping_method: None,
        freight_amount: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        notes: vec![],
        qr_uri_override: None,
        page_size_a4: false,
    };

    let pdf = render_purchase_order_pdf(&big_po, &ctx).expect("render multi-page PO");
    let stats = assert_valid_pdf17_structure(&pdf);
    assert!(
        stats.page_count >= 2,
        "36-line PO must automatically span >= 2 pages, got {}",
        stats.page_count
    );
    let total = stats.page_count;
    for (i, stream) in stats.decompressed_page_streams.iter().enumerate() {
        let expected_footer = format!("Page {} of {total}", i + 1);
        assert!(
            stream.contains(&expected_footer),
            "page {} missing expected footer '{expected_footer}'",
            i + 1
        );
        if i > 0 {
            assert!(
                stream.contains("\\(continued\\)"),
                "continuation page {} missing continuation header",
                i + 1
            );
            assert!(
                stream.contains("PART ID"),
                "continuation page {} must repeat table column header",
                i + 1
            );
        }
    }
}

// ============================================================================
// PDF/A-3b ZUGFeRD Uncompressed Round-Trip & Error Handling Tests
// ============================================================================

#[test]
fn hybrid_zugferd_uncompressed_xml_round_trip_and_non_hybrid_error() {
    let tax_inv = build_sample_tax_invoice();
    let cii_xml = sample_en16931_cii_xml(&tax_inv);
    let opts = HybridInvoiceOptions {
        xml_filename: "zugferd-invoice.xml".into(),
        conformance_level: "EN 16931".into(),
        bank_details: None,
        legal_notes: vec![],
        compress_embedded_xml: false,
        qr_payload_override: None,
    };

    let pdf = render_hybrid_facturx_pdf(&tax_inv, cii_xml.as_bytes(), &opts)
        .expect("render ZUGFeRD PDF/A-3b");
    assert_valid_pdf17_structure(&pdf);

    let (fname, extracted) = extract_embedded_xml(&pdf).expect("extract uncompressed XML");
    assert_eq!(fname, "zugferd-invoice.xml");
    assert_eq!(extracted, cii_xml.as_bytes());

    let lossy = String::from_utf8_lossy(&pdf);
    assert!(lossy.contains("<fx:DocumentFileName>zugferd-invoice.xml</fx:DocumentFileName>"));

    // A regular non-hybrid PDF must return EmbeddedXmlNotFound cleanly.
    let po = build_sample_po(1);
    let po_ctx = PurchaseOrderDocContext {
        buyer: sample_party("Buyer", "1 Main", "Austin", "TX", "78701", "US"),
        vendor: sample_party("Vendor", "2 Main", "Munich", "BY", "80333", "DE"),
        ship_to: sample_party("Plant", "3 Main", "Austin", "TX", "78701", "US"),
        wbs_id: None,
        payment_terms: "Net 30".into(),
        delivery_terms: "FOB".into(),
        shipping_method: None,
        freight_amount: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        notes: vec![],
        qr_uri_override: None,
        page_size_a4: false,
    };
    let plain_pdf = render_purchase_order_pdf(&po, &po_ctx).unwrap();
    assert!(extract_embedded_xml(&plain_pdf).is_err());
}

#[test]
fn coc_failed_inspection_renders_fail_badge_and_validation_errors_reject_bad_inputs() {
    use bomcad_docs_pdf::encode_code128b;

    // 1. Code128B rejects empty or non-ASCII characters.
    assert!(encode_code128b("").is_err());
    assert!(encode_code128b("PO-€-2026").is_err());

    // 2. Commercial invoice rejects HS code shorter than 8 digits.
    let bad_ci = CommercialInvoiceData {
        invoice_number: "CI-BAD".into(),
        invoice_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        export_reference: None,
        awb_or_bl_number: None,
        incoterm: Incoterm::Fob,
        incoterm_place: "Houston".into(),
        currency: Currency::USD,
        secondary_currency: None,
        secondary_fx_rate: None,
        exporter: CustomsParty {
            legal_name: "Exp".into(),
            tax_id_label: "EIN".into(),
            tax_id: "12-3456789".into(),
            eori: None,
            street: "1 St".into(),
            city: "Austin".into(),
            state: "TX".into(),
            postal_code: "78701".into(),
            country_iso2: "US".into(),
            contact: None,
        },
        importer: CustomsParty {
            legal_name: "Imp".into(),
            tax_id_label: "RFC".into(),
            tax_id: "VTM200101AB1".into(),
            eori: None,
            street: "2 Av".into(),
            city: "Monterrey".into(),
            state: "NL".into(),
            postal_code: "64000".into(),
            country_iso2: "MX".into(),
            contact: None,
        },
        reason_for_export: "Sale".into(),
        total_packages: 1,
        lines: vec![CommercialInvoiceLine {
            line_no: 1,
            part_id: PartId::new("P-1"),
            description: "Part".into(),
            hs_code: "8503".into(), // too short: < 8 digits
            country_of_origin: "US".into(),
            quantity: d("1"),
            unit: Unit::Ea,
            unit_value: d("100.00"),
            net_mass_kg: d("1.0"),
            gross_mass_kg: d("1.2"),
        }],
        freight_cost: Decimal::ZERO,
        insurance_cost: Decimal::ZERO,
        origin_declaration: "Origin US".into(),
        signatory_name: "A".into(),
        signatory_title: "B".into(),
        qr_uri_override: None,
        page_size_a4: true,
    };
    assert!(render_commercial_invoice_pdf(&bad_ci).is_err());

    // 3. CoC with a failed BOMCAD 3D fit check renders NON-CONFORMANT FAIL badge cleanly.
    let plan = InspectionPlan {
        id: InspectionPlanId::new("IP-FAIL-TEST"),
        part_id: PartId::new("PART-X"),
        revision: Revision::new("A"),
        stage: InspectionStage::FinalFat,
        title: "Clearance Gate".into(),
        characteristics: vec![Characteristic::bilateral(
            "GAP",
            "Clearance",
            d("0.200"),
            d("-0.050"),
            d("0.050"),
            Unit::Mm,
        )],
        required_digital_checks: vec![DigitalCheckKind::Fit],
        atex_certificate_ref: None,
    };
    let failed_rec = InspectionRecord::evaluate(
        &plan,
        "qa.bot",
        RecordInspectionInput {
            id: "INSP-FAIL-1".into(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            plan_id: plan.id.clone(),
            lot_id: None,
            serial_no: Some(SerialNo::new("SN-FAIL-001")),
            work_order_id: Some("WO-FAIL".into()),
            purchase_order_id: None,
            wbs_id: None,
            inspected_at: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
            git_commit: None,
            digital_checks: vec![DigitalCheckEvidence {
                check_id: "FIT-INTERF".into(),
                kind: DigitalCheckKind::Fit,
                name: "Interference Detected".into(),
                verdict: CheckVerdict::Fail,
                git_commit: None,
                measured_value: Some(d("-0.040")),
                limit_min: Some(d("0.150")),
                limit_max: Some(d("0.250")),
                unit: Some(Unit::Mm),
                linked_characteristic_id: None,
                artifact_ref: None,
                notes: "0.040 mm interference between housing and cover".into(),
            }],
            measurements: vec![PhysicalMeasurement {
                characteristic_id: "GAP".into(),
                sample_no: 1,
                measured: Qty::new(d("0.080"), Unit::Mm),
                is_coupon: false,
                gauge_id: None,
                notes: None,
            }],
        },
    )
    .expect("evaluate failed inspection");
    assert_eq!(failed_rec.verdict, InspectionVerdict::Fail);

    let failed_coc = CertificateOfConformanceData {
        certificate_id: "COC-FAIL-001".into(),
        issue_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        serial_no: SerialNo::new("SN-FAIL-001"),
        part_id: PartId::new("PART-X"),
        part_description: "Test Part".into(),
        revision: Revision::new("A"),
        work_order_id: "WO-FAIL".into(),
        sales_order_id: None,
        customer_po: None,
        wbs_id: None,
        git_commit: None,
        manufacturer: sample_party("Mfg", "1 St", "Austin", "TX", "78701", "US"),
        customer: sample_party("Cust", "2 St", "Austin", "TX", "78701", "US"),
        as_built_genealogy: vec![],
        inspections: vec![failed_rec],
        conformance_statement: "Quarantined pending NCR disposition.".into(),
        qa_sign_off: QaSignOff {
            qa_engineer_name: "QA Lead".into(),
            qa_title: "QA".into(),
            inspector_id: "qa.bot".into(),
            signed_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
            quality_standard: None,
            atex_or_cert_ref: None,
        },
        qr_uri_override: None,
        page_size_a4: false,
    };
    let pdf = render_coc_pdf(&failed_coc).expect("render failed CoC");
    let stats = assert_valid_pdf17_structure(&pdf);
    let all = stats.decompressed_page_streams.join("\n");
    assert!(all.contains("NON-CONFORMANT"));
    assert!(all.contains("FAIL"));
}

#[test]
fn hybrid_credit_note_pdfa3b_renders_credit_note_banner_and_round_trips() {
    let mut cn = build_sample_tax_invoice();
    cn.invoice_id = "CN-2026-00015".into();
    cn.kind = InvoiceKind::CreditNote;
    let xml = sample_en16931_cii_xml(&cn);
    let opts = HybridInvoiceOptions::default();
    let pdf = render_hybrid_facturx_pdf(&cn, xml.as_bytes(), &opts).expect("render credit note");
    let stats = assert_valid_pdf17_structure(&pdf);
    assert!(stats.decompressed_page_streams[0].contains("CREDIT NOTE"));
    let (fname, extracted) = extract_embedded_xml(&pdf).expect("extract credit note XML");
    assert_eq!(fname, "factur-x.xml");
    assert_eq!(extracted, xml.as_bytes());
}

// ============================================================================
// Wave 8 Regression Tests (RT2-P0-02, RT2-P0-03, RT2-P0-04, RT5-P0-02, RT2-P1-06)
// ============================================================================

#[test]
fn pdf_parser_rejects_self_referential_and_cyclic_indirect_length_without_stack_overflow() {
    // Regression test for RT2-P0-02: exact 190-byte self-referential indirect /Length PDF.
    let self_ref_pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Length 1 0 R >>\nstream\nabc\nendstream\nendobj\nxref\n0 2\n0000000000 65535 f \n0000000009 00000 n \ntrailer\n<< /Size 2 /Root 1 0 R >>\nstartxref\n83\n%%EOF\n";
    let err = extract_embedded_xml(self_ref_pdf)
        .expect_err("self-referential indirect /Length must return Err without stack overflow");
    assert!(
        matches!(err, PdfError::Parse(_) | PdfError::EmbeddedXmlNotFound(_)),
        "unexpected error variant: {err:?}"
    );

    // Mutual 2-object cycle where indirect /Length points to another stream object.
    let mut cyclic = b"%PDF-1.7\n".to_vec();
    let off1 = cyclic.len();
    cyclic.extend_from_slice(
        b"1 0 obj\n<< /Type /Catalog /AF [ 2 0 R ] /Length 2 0 R >>\nstream\nabc\nendstream\nendobj\n",
    );
    let off2 = cyclic.len();
    cyclic.extend_from_slice(
        b"2 0 obj\n<< /Type /Filespec /Length 1 0 R >>\nstream\ndef\nendstream\nendobj\n",
    );
    let xref_off = cyclic.len();
    cyclic.extend_from_slice(
        format!(
            "xref\n0 3\n0000000000 65535 f \n{off1:010} 00000 n \n{off2:010} 00000 n \ntrailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n"
        )
        .as_bytes(),
    );
    assert!(
        extract_embedded_xml(&cyclic).is_err(),
        "cyclic indirect /Length must error cleanly"
    );

    // Valid PDF with a legitimate non-stream indirect integer /Length still extracts cleanly.
    let payload = b"<Invoice>ok</Invoice>";
    let mut valid_indirect = b"%PDF-1.7\n".to_vec();
    let o1 = valid_indirect.len();
    valid_indirect.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /AF [ 2 0 R ] >>\nendobj\n");
    let o2 = valid_indirect.len();
    valid_indirect.extend_from_slice(
        b"2 0 obj\n<< /Type /Filespec /F (indirect.xml) /UF (indirect.xml) /EF << /F 3 0 R /UF 3 0 R >> >>\nendobj\n",
    );
    let o3 = valid_indirect.len();
    valid_indirect.extend_from_slice(
        b"3 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length 4 0 R >>\nstream\n",
    );
    valid_indirect.extend_from_slice(payload);
    valid_indirect.extend_from_slice(b"\nendstream\nendobj\n");
    let o4 = valid_indirect.len();
    valid_indirect.extend_from_slice(format!("4 0 obj\n{}\nendobj\n", payload.len()).as_bytes());
    let xref_off2 = valid_indirect.len();
    valid_indirect.extend_from_slice(
        format!(
            "xref\n0 5\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n{o3:010} 00000 n \n{o4:010} 00000 n \ntrailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_off2}\n%%EOF\n"
        )
        .as_bytes(),
    );
    let (fname, extracted) =
        extract_embedded_xml(&valid_indirect).expect("valid indirect /Length must extract");
    assert_eq!(fname, "indirect.xml");
    assert_eq!(extracted, payload);
}

#[test]
fn pdf_parser_rejects_startxref_before_xref_and_xref_obj_overflow_without_panic() {
    // Regression test for RT2-P0-03: startxref appearing before xref must return PdfError::Parse.
    let hostile = b"%PDF-1.7\nstartxref\n22\nxref\n0 1\n0000000000 65535 f \ntrailer\n<<>>";
    let err = extract_embedded_xml(hostile)
        .expect_err("startxref before xref must return Err without slice panic");
    assert!(matches!(err, PdfError::Parse(_)));

    // Crafted xref subsection header with start_obj = usize::MAX and count = 2 must not overflow.
    let overflow_pdf = format!(
        "%PDF-1.7\nxref\n{} 2\n0000000000 00000 n \n0000000000 00000 n \ntrailer\n<< /Size 2 >>\nstartxref\n9\n%%EOF\n",
        usize::MAX
    );
    let err2 = extract_embedded_xml(overflow_pdf.as_bytes())
        .expect_err("xref object number overflow must return Err without panic");
    assert!(matches!(err2, PdfError::Parse(_)));
}

#[test]
fn coc_and_traveler_handle_multibyte_utf8_git_commits_without_panic() {
    // Regression tests for RT2-P0-04 and RT5-P0-02: UTF-8 multi-byte chars crossing byte indices
    // 8, 10, and 12 in git_commit must truncate on char boundaries without panicking.
    let mut rec = build_sample_inspection();
    rec.git_commit = Some("aaaaaaaébbbb".into()); // byte 8 falls inside 'é' (bytes 7..9)
    if let Some(dc) = rec.digital_checks.first_mut() {
        dc.git_commit = Some("aaaaaaaébbbb".into());
    }
    let coc = CertificateOfConformanceData {
        certificate_id: "COC-UTF8-001".into(),
        issue_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        serial_no: SerialNo::new("SN-UTF8-001"),
        part_id: PartId::new("ASM-STATOR-400V"),
        part_description: "Stator Assembly".into(),
        revision: Revision::new("B"),
        work_order_id: "WO-UTF8-001".into(),
        sales_order_id: None,
        customer_po: None,
        wbs_id: None,
        git_commit: Some("aaaaaaaaaaaébbbb".into()), // byte 12 falls inside 'é' (bytes 11..13)
        manufacturer: sample_party("Mfg", "1 St", "Austin", "TX", "78701", "US"),
        customer: sample_party("Cust", "2 St", "Austin", "TX", "78701", "US"),
        as_built_genealogy: vec![],
        inspections: vec![rec],
        conformance_statement: "Verified.".into(),
        qa_sign_off: QaSignOff {
            qa_engineer_name: "QA Lead".into(),
            qa_title: "QA".into(),
            inspector_id: "qa.lead".into(),
            signed_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
            quality_standard: None,
            atex_or_cert_ref: None,
        },
        qr_uri_override: None,
        page_size_a4: true,
    };
    let coc_pdf = render_coc_pdf(&coc).expect("render CoC with multi-byte git_commit");
    assert_valid_pdf17_structure(&coc_pdf);

    let routing = Routing {
        id: RoutingId::new("RTG-UTF8"),
        part_id: PartId::new("ASM-STATOR-400V"),
        revision: Revision::new("B"),
        plant: PlantId::new("DE-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-01"),
            description: "Machine housing".into(),
            setup_minutes: d("10"),
            run_minutes_per_unit: d("20"),
            queue_minutes: d("5"),
            linked_plate_or_guide: None,
        }],
    };
    let ctx = TravelerContext {
        facility_name: "BOMCAD Plant".into(),
        part_description: "Stator Assembly".into(),
        part_dimensions: None,
        material_spec: None,
        mes_base_url: "http://mes.bomcad.local".into(),
        work_center_names: BTreeMap::new(),
        safety_and_tooling_notes: vec![],
        page_size_a4: false,
    };

    for commit in ["aaaaaaaaaébbbb", "rev-2026—final"] {
        let wo = WorkOrder {
            id: WorkOrderId::new("WO-UTF8-002"),
            company: CompanyCode::new("DE01"),
            plant: PlantId::new("DE-01"),
            part_id: PartId::new("ASM-STATOR-400V"),
            revision: Revision::new("B"),
            planned_qty: Qty::each(2),
            completed_qty: Decimal::ZERO,
            scrapped_qty: Decimal::ZERO,
            status: WorkOrderStatus::Released,
            routing_id: routing.id.clone(),
            wbs_id: None,
            currency: Currency::EUR,
            functional_currency: Currency::EUR,
            fx_rate: Decimal::ONE,
            standard_unit_cost: d("100.00"),
            planned_start: NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
            planned_due: NaiveDate::from_ymd_opt(2026, 6, 20).unwrap(),
            actual_start: None,
            actual_finish: None,
            git_commit: Some(commit.into()),
            reservations: vec![],
            confirmations: vec![],
            wip_material_cost: Decimal::ZERO,
            wip_labor_cost: Decimal::ZERO,
            wip_machine_cost: Decimal::ZERO,
            wip_scrapped_cost: Decimal::ZERO,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        };
        let pdf = render_shop_floor_traveler_pdf(&wo, &routing, &ctx)
            .expect("render Traveler with multi-byte git_commit");
        assert_valid_pdf17_structure(&pdf);
    }
}

#[test]
fn pdf_extractor_avoids_endobj_bleeding_and_preserves_accented_filenames() {
    // Regression tests for RT2-P1-06:
    let inv = build_sample_tax_invoice();
    let xml = sample_en16931_cii_xml(&inv);

    // 1. Filename containing `/Length 99999999` must not bleed past `endobj` into adjacent sRGB ICC stream.
    let mut opts_len = HybridInvoiceOptions::default();
    opts_len.xml_filename = "factur-x /Length 99999999.xml".into();
    let pdf_len =
        render_hybrid_facturx_pdf(&inv, xml.as_bytes(), &opts_len).expect("render hybrid PDF");
    let (fname_len, extracted_len) =
        extract_embedded_xml(&pdf_len).expect("extract XML despite /Length in filename");
    assert_eq!(fname_len, "factur-x /Length 99999999.xml");
    assert_eq!(extracted_len, xml.as_bytes());

    // 2. Non-hybrid commercial invoice whose exporter name contains `/AF [ 7 0 R ]` must not
    //    bleed `/Info` into `/Catalog`; must return EmbeddedXmlNotFound (not Parse).
    let ci = CommercialInvoiceData {
        invoice_number: "CI-BLEED-001".into(),
        invoice_date: NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        export_reference: None,
        awb_or_bl_number: None,
        incoterm: Incoterm::Fob,
        incoterm_place: "Houston".into(),
        currency: Currency::USD,
        secondary_currency: None,
        secondary_fx_rate: None,
        exporter: CustomsParty {
            legal_name: "ACME /AF [ 7 0 R ] Exports Inc.".into(),
            tax_id_label: "EIN".into(),
            tax_id: "12-3456789".into(),
            eori: None,
            street: "1 St".into(),
            city: "Austin".into(),
            state: "TX".into(),
            postal_code: "78701".into(),
            country_iso2: "US".into(),
            contact: None,
        },
        importer: CustomsParty {
            legal_name: "Buyer Corp".into(),
            tax_id_label: "RFC".into(),
            tax_id: "BMM200101AB1".into(),
            eori: None,
            street: "2 Av".into(),
            city: "Monterrey".into(),
            state: "NL".into(),
            postal_code: "64000".into(),
            country_iso2: "MX".into(),
            contact: None,
        },
        reason_for_export: "Commercial Sale".into(),
        total_packages: 1,
        lines: vec![CommercialInvoiceLine {
            line_no: 1,
            part_id: PartId::new("P-1"),
            description: "Steel Housing".into(),
            hs_code: "85030099".into(),
            country_of_origin: "US".into(),
            quantity: d("1"),
            unit: Unit::Ea,
            unit_value: d("100.00"),
            net_mass_kg: d("1.0"),
            gross_mass_kg: d("1.2"),
        }],
        freight_cost: Decimal::ZERO,
        insurance_cost: Decimal::ZERO,
        origin_declaration: "US Origin".into(),
        signatory_name: "Alice".into(),
        signatory_title: "Export Mgr".into(),
        qr_uri_override: None,
        page_size_a4: true,
    };
    let ci_pdf = render_commercial_invoice_pdf(&ci).expect("render commercial invoice");
    let ci_err = extract_embedded_xml(&ci_pdf).expect_err("non-hybrid PDF has no embedded XML");
    assert!(
        matches!(ci_err, PdfError::EmbeddedXmlNotFound(_)),
        "expected EmbeddedXmlNotFound, got {ci_err:?}"
    );

    // 3. Accented and Unicode filenames round-trip losslessly (no U+FFFD replacement chars).
    for expected_name in ["facture-été.xml", "rechnung-€-été.xml"] {
        let mut opts_uni = HybridInvoiceOptions::default();
        opts_uni.xml_filename = expected_name.into();
        let pdf_uni = render_hybrid_facturx_pdf(&inv, xml.as_bytes(), &opts_uni)
            .expect("render accented hybrid PDF");
        let (fname_uni, extracted_uni) =
            extract_embedded_xml(&pdf_uni).expect("extract accented filename");
        assert_eq!(fname_uni, expected_name);
        assert_eq!(extracted_uni, xml.as_bytes());
    }

    // 4. External PDF with WinAnsi octal-escaped literal `/F (facture-\351t\351.xml)` (no `/UF`)
    //    and a >1024-byte stream dictionary also decodes losslessly.
    let payload = b"<Invoice>winansi</Invoice>";
    let long_pad = "X".repeat(1200);
    let mut ext_pdf = b"%PDF-1.7\n".to_vec();
    let o1 = ext_pdf.len();
    ext_pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /AF [ 2 0 R ] >>\nendobj\n");
    let o2 = ext_pdf.len();
    ext_pdf.extend_from_slice(
        b"2 0 obj\n<< /Type /Filespec /F (facture-\\351t\\351.xml) /EF << /F 3 0 R >> >>\nendobj\n",
    );
    let o3 = ext_pdf.len();
    ext_pdf.extend_from_slice(
        format!(
            "3 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fxml /Note ({long_pad}) /Length {} >>\nstream\n",
            payload.len()
        )
        .as_bytes(),
    );
    ext_pdf.extend_from_slice(payload);
    ext_pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let xref_off = ext_pdf.len();
    ext_pdf.extend_from_slice(
        format!(
            "xref\n0 4\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n{o3:010} 00000 n \ntrailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n"
        )
        .as_bytes(),
    );
    let (ext_fname, ext_bytes) =
        extract_embedded_xml(&ext_pdf).expect("extract WinAnsi literal filename & >1024B dict");
    assert_eq!(ext_fname, "facture-été.xml");
    assert_eq!(ext_bytes, payload);
}

#[test]
fn rt2_p2_p1_02_hybrid_facturx_pdf_vat_summary_matches_subtotal_and_preserves_fractional_rate() {
    // Regression test for RT2-P2-P1-02:
    // 45 lines @ 10.02 EUR with French 5.5% reduced TVA:
    //   Subtotal = 450.90 EUR
    //   Per-line rounded tax = 0.55 * 45 = 24.75 EUR
    //   EN 16931 BR-CO-17 subtotal-level VAT = round(450.90 * 0.055, 2) = 24.80 EUR
    // Both the VAT Summary Breakdown table and Totals Box MUST render 24.80 (never 24.75),
    // and line VAT percentages MUST render "5.5% (S)" (and "2.1% (S)") rather than "6% (S)".
    let mut inv = build_sample_tax_invoice();
    inv.invoice_id = "FA-2026-0055".into();
    inv.company = CompanyCode::new("FR01");
    inv.lines = (1..=45)
        .map(|i| TaxInvoiceLine {
            line_no: i,
            part_id: PartId::new(format!("FR-RED-{i:02}")),
            description: format!("Composant Reduit TVA 5.5% Lot {i}"),
            quantity: d("1"),
            unit: Unit::Ea,
            unit_price: d("10.02"),
            line_total: d("10.02"),
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: d("0.055"),
            tax_amount: d("0.55"),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        })
        .collect();
    inv.subtotal = d("450.90");
    inv.tax_total = d("24.80");
    inv.grand_total = d("475.70");

    let xml = sample_en16931_cii_xml(&inv);
    let pdf = render_hybrid_facturx_pdf(&inv, xml.as_bytes(), &HybridInvoiceOptions::default())
        .expect("render 45-line 5.5% hybrid Factur-X PDF");
    let stats = assert_valid_pdf17_structure(&pdf);
    let full_text = stats.decompressed_page_streams.join("\n");

    assert!(
        stats.decompressed_page_streams[0].contains("(5.5% (S))")
            || stats.decompressed_page_streams[0].contains("5.5% \\(S\\)"),
        "page 1 must render exact fractional '5.5% (S)' rate"
    );
    assert!(
        !full_text.contains("6% \\(S\\)") && !full_text.contains("(6% (S))"),
        "5.5% rate must NEVER be truncated/rounded to '6% (S)'"
    );
    assert!(
        !full_text.contains("(24.75)"),
        "VAT Summary must NOT render per-line summed 24.75 when subtotal VAT is 24.80"
    );
    // 24.80 must appear at least twice: once in VAT Summary Breakdown and once in Totals Box.
    assert!(
        full_text.matches("24.80").count() >= 2,
        "expected '24.80' in both VAT Summary Breakdown and Totals Box, found {} occurrence(s)",
        full_text.matches("24.80").count()
    );

    // Also verify French 2.1% super-reduced TVA rate is preserved verbatim on lines.
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("FR-SR-01"),
        description: "Super-Reduced TVA Item 2.1%".into(),
        quantity: d("1"),
        unit: Unit::Ea,
        unit_price: d("100.00"),
        line_total: d("100.00"),
        commodity_code: None,
        tax_category: "S".into(),
        tax_rate: d("0.021"),
        tax_amount: d("2.10"),
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];
    inv.subtotal = d("100.00");
    inv.tax_total = d("2.10");
    inv.grand_total = d("102.10");

    let pdf_21 = render_hybrid_facturx_pdf(&inv, xml.as_bytes(), &HybridInvoiceOptions::default())
        .expect("render 2.1% hybrid Factur-X PDF");
    let stats_21 = assert_valid_pdf17_structure(&pdf_21);
    let text_21 = stats_21.decompressed_page_streams.join("\n");
    assert!(
        text_21.contains("2.1% \\(S\\)") || text_21.contains("(2.1% (S))"),
        "2.1% super-reduced rate must render as '2.1% (S)'"
    );
    assert!(!text_21.contains("2% \\(S\\)") && !text_21.contains("(2% (S))"));
}

#[test]
fn rt5_p2_p1_06_purchase_order_pdf_preserves_subcent_unit_prices_and_reconciles_extended() {
    // Regression test for RT5-P2-P1-06: sub-cent industrial wire/fastener unit prices must use
    // adaptive decimal precision (min minor_units, up to 6 significant dp) so they never print as
    // `0.00` or `0.04` and `ordered_qty * displayed_unit_price` reconciles with `Extended`.
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("buyer.derek");
    let approver = Actor::system_admin("dir.ops");

    let wire_unit_price = d("21.46") / d("600"); // 0.0357666666... -> displays as 0.035767
    let fastener_unit_price = d("4.00") / d("1000"); // 0.004 -> displays as 0.004
    let std_unit_price = d("142.50"); // normal 2dp -> displays as 142.50

    let lines = vec![
        PoLine {
            line_no: 10,
            part_id: PartId::new("B07C9ZV4PG"),
            description: "18 AWG Silicone Hookup Wire Spool (600 in pack)".into(),
            ordered_qty: d("1800"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::In,
            unit_price: wire_unit_price,
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(NaiveDate::from_ymd_opt(2026, 8, 1).unwrap()),
        },
        PoLine {
            line_no: 20,
            part_id: PartId::new("FAST-M3-NUT-1000"),
            description: "M3 Stainless Hex Nut DIN 934 (1000-pk)".into(),
            ordered_qty: d("1000"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: fastener_unit_price,
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(NaiveDate::from_ymd_opt(2026, 8, 1).unwrap()),
        },
        PoLine {
            line_no: 30,
            part_id: PartId::new("CNC-MANIFOLD-01"),
            description: "Machined Carbonator Manifold".into(),
            ordered_qty: d("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: std_unit_price,
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(NaiveDate::from_ymd_opt(2026, 8, 1).unwrap()),
        },
    ];

    let mut po = PurchaseOrder::draft(
        "PO-HSM-SUBCENT-01",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("VEND-AMAZON"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        lines,
        &actor,
        &store,
        "test-writer",
    )
    .expect("draft sub-cent PO");
    po.approve(&approver, &store, "test-writer")
        .expect("approve sub-cent PO");

    let ctx = PurchaseOrderDocContext {
        buyer: sample_party("BOMCAD Inc.", "100 Main St", "Austin", "TX", "78701", "US"),
        vendor: sample_party("Amazon Business", "410 Terry Ave", "Seattle", "WA", "98109", "US"),
        ship_to: sample_party("Shop Floor 1", "100 Main St", "Austin", "TX", "78701", "US"),
        wbs_id: None,
        payment_terms: "Net 30".into(),
        delivery_terms: "DAP".into(),
        shipping_method: None,
        freight_amount: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        notes: Vec::new(),
        qr_uri_override: None,
        page_size_a4: false,
    };

    let pdf = render_purchase_order_pdf(&po, &ctx).expect("render sub-cent PO PDF");
    let stats = assert_valid_pdf17_structure(&pdf);
    let full_text = stats.decompressed_page_streams.join("\n");

    // Line 1: 1800 * 0.035767 = 64.3806 -> rounds to 64.38 (exact match with Extended!)
    assert!(
        full_text.contains("(0.035767)"),
        "wire line must print adaptive 6dp unit price '0.035767'"
    );
    assert!(
        full_text.contains("(64.38)"),
        "wire line must print extended '64.38'"
    );
    assert!(
        !full_text.contains("(0.04)"),
        "wire line must NOT round 0.0357666... to '0.04'"
    );
    assert_eq!((d("1800") * d("0.035767")).round_dp(2), d("64.38"));

    // Line 2: 1000 * 0.004 = 4.00 (never prints 0.00!)
    assert!(
        full_text.contains("(0.004)"),
        "sub-cent fastener line must print exact '0.004' unit price"
    );
    assert!(
        full_text.contains("(4.00)"),
        "sub-cent fastener line must print extended '4.00'"
    );
    assert!(
        !full_text.contains("(0.00)"),
        "sub-cent fastener line must NEVER print '0.00'"
    );
    assert_eq!((d("1000") * d("0.004")).round_dp(2), d("4.00"));

    // Line 3: standard 2dp item keeps exact 2dp formatting.
    assert!(full_text.contains("(142.50)"));
    assert!(full_text.contains("(712.50)"));
}

// ============================================================================
// Wave 8 Pass 3 Regression Tests (RT2-P3-P1-04, 10, 11, 12)
// ============================================================================

#[test]
fn rt2_p3_p1_04_hybrid_pdf_xmp_strips_illegal_xml10_control_chars() {
    // Regression test for RT2-P3-P1-04:
    // Seller legal_name / invoice description containing XML 1.0 illegal control characters
    // (0x01, 0x0B, 0x0C, 0x1F, 0xFFFE) must be stripped from the PDF/A-3b XMP metadata packet
    // so xmllint validates the extracted XMP packet as well-formed XML.
    use std::io::Write;
    use std::process::Stdio;

    let mut inv = build_sample_tax_invoice();
    inv.invoice_id = "FX-CTRL-01".into();
    inv.seller.legal_name = "Müller\x0bGmbH\u{FFFE}".into();
    inv.lines[0].description = "Part\x01\x0b\x0c\x1fTest".into();

    let clean_xml = sample_en16931_cii_xml(&build_sample_tax_invoice());
    let pdf = render_hybrid_facturx_pdf(&inv, clean_xml.as_bytes(), &HybridInvoiceOptions::default())
        .expect("render hybrid PDF with control chars in metadata");
    assert_valid_pdf17_structure(&pdf);

    let pdf_str = String::from_utf8_lossy(&pdf);
    let xmp_start = pdf_str
        .find("<x:xmpmeta")
        .expect("PDF/A-3b must embed <x:xmpmeta> XMP packet");
    let xmp_end = pdf_str[xmp_start..]
        .find("</x:xmpmeta>")
        .expect("unterminated </x:xmpmeta>")
        + xmp_start
        + "</x:xmpmeta>".len();
    let xmp_xml = &pdf_str[xmp_start..xmp_end];

    assert!(!xmp_xml.contains('\x0b') && !xmp_xml.contains('\x01') && !xmp_xml.contains('\x1f'));
    assert!(xmp_xml.contains("MüllerGmbH"));

    // Verify with real offline xmllint!
    let mut child = Command::new("xmllint")
        .args(["--nonet", "--noout", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn xmllint");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(xmp_xml.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "XMP packet must be well-formed XML under xmllint, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn rt2_p3_p1_10_hybrid_and_commercial_invoice_pdfs_preserve_subcent_unit_prices() {
    // Regression test for RT2-P3-P1-10:
    // qty=1000, unit_price=0.0025 in both render_hybrid_facturx_pdf and
    // render_commercial_invoice_pdf must print "0.0025" alongside extended "2.50" (never "0.00").
    let mut inv = build_sample_tax_invoice();
    inv.invoice_id = "FX-SUBCENT-01".into();
    inv.lines = vec![TaxInvoiceLine {
        line_no: 1,
        part_id: PartId::new("FAST-M2-WSHR"),
        description: "M2 Stainless Micro Washer".into(),
        quantity: d("1000"),
        unit: Unit::Ea,
        unit_price: d("0.0025"),
        line_total: d("2.50"),
        commodity_code: None,
        tax_category: "S".into(),
        tax_rate: d("0.20"),
        tax_amount: d("0.50"),
        withholding_rate: Decimal::ZERO,
        withholding_amount: Decimal::ZERO,
    }];
    inv.subtotal = d("2.50");
    inv.tax_total = d("0.50");
    inv.grand_total = d("3.00");

    let xml = sample_en16931_cii_xml(&inv);
    let fx_pdf = render_hybrid_facturx_pdf(&inv, xml.as_bytes(), &HybridInvoiceOptions::default())
        .expect("render sub-cent hybrid Factur-X PDF");
    let fx_text = assert_valid_pdf17_structure(&fx_pdf)
        .decompressed_page_streams
        .join("\n");
    assert!(
        fx_text.contains("(0.0025)"),
        "hybrid invoice PDF must render sub-cent unit price '0.0025'"
    );
    assert!(fx_text.contains("(2.50)"));
    assert!(
        !fx_text.contains("(0.00)"),
        "hybrid invoice PDF must NEVER truncate 0.0025 to '0.00'"
    );

    let ci = CommercialInvoiceData {
        invoice_number: "CI-SUBCENT-01".into(),
        invoice_date: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
        export_reference: Some("EXP-9001".into()),
        awb_or_bl_number: Some("AWB-9001".into()),
        incoterm: Incoterm::Dap,
        incoterm_place: "Hamburg".into(),
        currency: Currency::EUR,
        secondary_currency: None,
        secondary_fx_rate: None,
        exporter: CustomsParty {
            legal_name: "BOMCAD GmbH".into(),
            tax_id_label: "USt-IdNr".into(),
            tax_id: "DE123456789".into(),
            eori: Some("DE1234567890".into()),
            street: "Marienplatz 10".into(),
            city: "Muenchen".into(),
            state: "BY".into(),
            postal_code: "80331".into(),
            country_iso2: "DE".into(),
            contact: None,
        },
        importer: CustomsParty {
            legal_name: "Heartland Robotics".into(),
            tax_id_label: "EIN".into(),
            tax_id: "47-9876543".into(),
            eori: None,
            street: "1500 Dodge St".into(),
            city: "Omaha".into(),
            state: "NE".into(),
            postal_code: "68102".into(),
            country_iso2: "US".into(),
            contact: None,
        },
        reason_for_export: "Commercial Sale".into(),
        total_packages: 1,
        lines: vec![CommercialInvoiceLine {
            line_no: 1,
            part_id: PartId::new("FAST-M2-WSHR"),
            description: "M2 Stainless Micro Washer".into(),
            hs_code: "73182200".into(),
            country_of_origin: "DE".into(),
            quantity: d("1000"),
            unit: Unit::Ea,
            unit_value: d("0.0025"),
            net_mass_kg: d("0.15"),
            gross_mass_kg: d("0.20"),
        }],
        freight_cost: Decimal::ZERO,
        insurance_cost: Decimal::ZERO,
        origin_declaration: "EU Origin".into(),
        signatory_name: "Export Mgr".into(),
        signatory_title: "Customs Lead".into(),
        qr_uri_override: None,
        page_size_a4: true,
    };
    let ci_pdf = render_commercial_invoice_pdf(&ci).expect("render sub-cent commercial invoice PDF");
    let ci_text = assert_valid_pdf17_structure(&ci_pdf)
        .decompressed_page_streams
        .join("\n");
    assert!(
        ci_text.contains("(0.0025)"),
        "commercial invoice PDF must render sub-cent unit value '0.0025'"
    );
    assert!(ci_text.contains("(2.50)"));
    assert!(
        !ci_text.contains("(0.00)"),
        "commercial invoice PDF must NEVER truncate 0.0025 to '0.00'"
    );
}

#[test]
fn rt2_p3_p1_11_non_ascii_doc_ids_succeed_across_all_six_pdf_generators() {
    // Regression test for RT2-P3-P1-11:
    // Non-ASCII document IDs (e.g., "FAC-É2026-001", "CI-MÜLLER-001") must NOT crash
    // draw_header_banner via Code128B across all 6 PDF generators; the visible header keeps
    // the full WinAnsi/UTF-8 document ID while the barcode encodes transliterated ASCII.
    let mut inv = build_sample_tax_invoice();
    inv.invoice_id = "FAC-É2026-001".into();
    let xml = sample_en16931_cii_xml(&inv);
    let fx_pdf = render_hybrid_facturx_pdf(&inv, xml.as_bytes(), &HybridInvoiceOptions::default())
        .expect("render hybrid PDF with accented invoice_id");
    let fx_text = assert_valid_pdf17_structure(&fx_pdf)
        .decompressed_page_streams
        .join("\n");
    assert!(
        fx_text.contains("FAC-\\3112026-001"),
        "visible header text must preserve WinAnsi accented 'FAC-É2026-001'"
    );
    assert!(
        fx_text.contains("(FAC-E2026-001)"),
        "Code128B barcode caption must render transliterated ASCII 'FAC-E2026-001'"
    );

    let ci = CommercialInvoiceData {
        invoice_number: "CI-MÜLLER-001".into(),
        invoice_date: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
        export_reference: None,
        awb_or_bl_number: Some("AWB-1".into()),
        incoterm: Incoterm::Fob,
        incoterm_place: "Hamburg".into(),
        currency: Currency::EUR,
        secondary_currency: None,
        secondary_fx_rate: None,
        exporter: CustomsParty {
            legal_name: "Müller GmbH".into(),
            tax_id_label: "USt-IdNr".into(),
            tax_id: "DE123456789".into(),
            eori: None,
            street: "Hauptstr 1".into(),
            city: "Muenchen".into(),
            state: "BY".into(),
            postal_code: "80331".into(),
            country_iso2: "DE".into(),
            contact: None,
        },
        importer: CustomsParty {
            legal_name: "US Buyer".into(),
            tax_id_label: "EIN".into(),
            tax_id: "47-9876543".into(),
            eori: None,
            street: "1 Main".into(),
            city: "Omaha".into(),
            state: "NE".into(),
            postal_code: "68102".into(),
            country_iso2: "US".into(),
            contact: None,
        },
        reason_for_export: "Sale".into(),
        total_packages: 1,
        lines: vec![CommercialInvoiceLine {
            line_no: 1,
            part_id: PartId::new("P-1"),
            description: "Machined Housing".into(),
            hs_code: "84834000".into(),
            country_of_origin: "DE".into(),
            quantity: d("2"),
            unit: Unit::Ea,
            unit_value: d("50.00"),
            net_mass_kg: d("1.00"),
            gross_mass_kg: d("1.20"),
        }],
        freight_cost: Decimal::ZERO,
        insurance_cost: Decimal::ZERO,
        origin_declaration: "EU Origin".into(),
        signatory_name: "H. Müller".into(),
        signatory_title: "Export Mgr".into(),
        qr_uri_override: None,
        page_size_a4: true,
    };
    let ci_pdf = render_commercial_invoice_pdf(&ci).expect("render CI PDF with umlaut ID");
    let ci_text = assert_valid_pdf17_structure(&ci_pdf)
        .decompressed_page_streams
        .join("\n");
    assert!(ci_text.contains("CI-M\\334LLER-001"));
    assert!(ci_text.contains("(CI-MULLER-001)"));

    // Remaining 4 generators: PO, Packing Slip, CoC, Traveler (including pure non-Latin fallback).
    let mut po = build_sample_po(1);
    po.id = "PO-ÅNGSTRÖM-01".into();
    let po_ctx = PurchaseOrderDocContext {
        buyer: sample_party("BOMCAD", "1 Main", "Austin", "TX", "78701", "US"),
        vendor: sample_party("Vendor", "2 Main", "Seattle", "WA", "98109", "US"),
        ship_to: sample_party("Plant", "1 Main", "Austin", "TX", "78701", "US"),
        wbs_id: None,
        payment_terms: "Net 30".into(),
        delivery_terms: "DAP".into(),
        shipping_method: None,
        freight_amount: Decimal::ZERO,
        tax_amount: Decimal::ZERO,
        notes: vec![],
        qr_uri_override: None,
        page_size_a4: false,
    };
    assert_valid_pdf17_structure(&render_purchase_order_pdf(&po, &po_ctx).expect("PO accented ID"));

    let ps = PackingSlipData {
        shipment_id: "PS-ÇEDILLA-01".into(),
        sales_order_id: "SO-1".into(),
        customer_po: None,
        ship_date: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
        carrier: "UPS".into(),
        service_level: "Ground".into(),
        tracking_number: Some("1Z999".into()),
        incoterms: None,
        ship_from: sample_party("BOMCAD", "1 Main", "Austin", "TX", "78701", "US"),
        ship_to: sample_party("Buyer", "2 Main", "Omaha", "NE", "68102", "US"),
        handling_units: vec![HandlingUnit {
            unit_id: "HU-1".into(),
            package_type: "Carton".into(),
            dimensions_cm: "30x20x15".into(),
            net_weight_kg: d("2.0"),
            gross_weight_kg: d("2.5"),
            tracking_or_sscc: None,
        }],
        lines: vec![PackingSlipLine {
            line_no: 1,
            part_id: PartId::new("P-1"),
            description: "Part".into(),
            quantity_shipped: d("1"),
            unit: Unit::Ea,
            lot_id: None,
            serial_numbers: vec![],
            handling_unit_id: "HU-1".into(),
            net_weight_kg: d("2.0"),
            country_of_origin: Some("US".into()),
        }],
        special_instructions: vec![],
        qr_uri_override: None,
        page_size_a4: false,
    };
    assert_valid_pdf17_structure(&render_packing_slip_pdf(&ps).expect("Packing slip accented ID"));

    let coc = CertificateOfConformanceData {
        certificate_id: "COC-PRÜF-01".into(),
        issue_date: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
        serial_no: SerialNo::new("SN-1"),
        part_id: PartId::new("P-1"),
        part_description: "Part".into(),
        revision: Revision::new("A"),
        work_order_id: "WO-1".into(),
        sales_order_id: None,
        customer_po: Some("PO-1".into()),
        wbs_id: None,
        git_commit: Some("abc12345".into()),
        manufacturer: sample_party("BOMCAD", "1 Main", "Austin", "TX", "78701", "US"),
        customer: sample_party("Buyer", "2 Main", "Omaha", "NE", "68102", "US"),
        as_built_genealogy: vec![],
        inspections: vec![build_sample_inspection()],
        conformance_statement: "Conforms".into(),
        qa_sign_off: QaSignOff {
            qa_engineer_name: "QA".into(),
            qa_title: "Eng".into(),
            inspector_id: "qa.1".into(),
            signed_date: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
            quality_standard: None,
            atex_or_cert_ref: None,
        },
        qr_uri_override: None,
        page_size_a4: false,
    };
    assert_valid_pdf17_structure(&render_coc_pdf(&coc).expect("CoC accented ID"));

    let routing = Routing {
        id: RoutingId::new("RTG-1"),
        part_id: PartId::new("P-1"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![RoutingOperation {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-1"),
            description: "Machine part".into(),
            setup_minutes: d("10"),
            run_minutes_per_unit: d("5"),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        }],
    };
    let wo = WorkOrder {
        id: WorkOrderId::new("WO-ÑANDÚ-01"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("P-1"),
        revision: Revision::new("A"),
        planned_qty: Qty::each(1),
        completed_qty: Decimal::ZERO,
        scrapped_qty: Decimal::ZERO,
        status: WorkOrderStatus::InProgress,
        routing_id: routing.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: d("100.00"),
        planned_start: NaiveDate::from_ymd_opt(2026, 7, 10).unwrap(),
        planned_due: NaiveDate::from_ymd_opt(2026, 7, 20).unwrap(),
        actual_start: None,
        actual_finish: None,
        git_commit: Some("abc12345".into()),
        reservations: vec![],
        confirmations: vec![],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: Decimal::ZERO,
        wip_machine_cost: Decimal::ZERO,
        wip_scrapped_cost: Decimal::ZERO,
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: Decimal::ZERO,
    };
    let trav_ctx = TravelerContext {
        facility_name: "BOMCAD Plant".into(),
        part_description: "Part".into(),
        part_dimensions: None,
        material_spec: None,
        mes_base_url: "http://mes.bomcad.local".into(),
        work_center_names: BTreeMap::new(),
        safety_and_tooling_notes: vec![],
        page_size_a4: false,
    };
    assert_valid_pdf17_structure(
        &render_shop_floor_traveler_pdf(&wo, &routing, &trav_ctx).expect("Traveler accented ID"),
    );

    // Pure non-Latin document ID falls back cleanly to a deterministic ASCII barcode token.
    let mut wo_cjk = wo;
    wo_cjk.id = WorkOrderId::new("发票编号");
    assert_valid_pdf17_structure(
        &render_shop_floor_traveler_pdf(&wo_cjk, &routing, &trav_ctx)
            .expect("Traveler pure non-Latin ID"),
    );
}

#[test]
fn rt2_p3_p1_12_extract_embedded_xml_caps_flatedecode_bomb_and_handles_indirect_names_with_non_xml_af() {
    // Regression test for RT2-P3-P1-12:
    // (1) FlateDecode decompression bomb expanding past MAX_EMBEDDED_XML_BYTES (>16 MiB) must
    //     fail fast with PdfError::Compression before allocating unbounded RAM.
    // (2) PDF with /AF [ 5 0 R ] pointing to readme.txt and indirect /Names 4 0 R -> /EmbeddedFiles
    //     -> factur-x.xml must extract factur-x.xml cleanly.
    // (3) PDF with /AF [ 5 0 R ] pointing to readme.txt and NO /Names (XML only in xref) must
    //     still find factur-x.xml via xref /Filespec fallback scan.
    use bomcad_docs_pdf::MAX_EMBEDDED_XML_BYTES;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    // 1. Decompression bomb: ~16.01 MiB of 'A's inside <root>...</root>, compressed to ~16 KiB!
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(b"<root>").unwrap();
    let chunk = vec![b'A'; 65_536];
    let mut written = 6usize;
    while written <= MAX_EMBEDDED_XML_BYTES + 4096 {
        enc.write_all(&chunk).unwrap();
        written += chunk.len();
    }
    enc.write_all(b"</root>").unwrap();
    let compressed_bomb = enc.finish().unwrap();
    assert!(
        compressed_bomb.len() < 64 * 1024,
        "sanity check: bomb payload must be tiny compressed ({} bytes)",
        compressed_bomb.len()
    );

    let mut bomb_pdf = Vec::new();
    bomb_pdf.extend_from_slice(b"%PDF-1.7\n");
    let b1 = bomb_pdf.len();
    bomb_pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /AF [ 2 0 R ] >>\nendobj\n");
    let b2 = bomb_pdf.len();
    bomb_pdf.extend_from_slice(
        b"2 0 obj\n<< /Type /Filespec /UF (bomb.xml) /EF << /UF 3 0 R >> >>\nendobj\n",
    );
    let b3 = bomb_pdf.len();
    bomb_pdf.extend_from_slice(
        format!(
            "3 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter /FlateDecode /Length {} >>\nstream\n",
            compressed_bomb.len()
        )
        .as_bytes(),
    );
    bomb_pdf.extend_from_slice(&compressed_bomb);
    bomb_pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let b_xref = bomb_pdf.len();
    bomb_pdf.extend_from_slice(
        format!(
            "xref\n0 4\n0000000000 65535 f \n{b1:010} 00000 n \n{b2:010} 00000 n \n{b3:010} 00000 n \ntrailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{b_xref}\n%%EOF\n"
        )
        .as_bytes(),
    );

    let bomb_err = extract_embedded_xml(&bomb_pdf)
        .expect_err("FlateDecode bomb > MAX_EMBEDDED_XML_BYTES MUST be rejected");
    assert!(
        matches!(bomb_err, PdfError::Compression(_)),
        "expected PdfError::Compression for decompression bomb, got {bomb_err:?}"
    );

    // 2. Non-XML /AF [ 5 0 R ] (readme.txt) + indirect /Names 4 0 R -> /EmbeddedFiles -> factur-x.xml
    let xml_payload = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>ok</CrossIndustryInvoice>";
    let txt_payload = b"Read me before opening invoice.";
    let mut ind_pdf = Vec::new();
    ind_pdf.extend_from_slice(b"%PDF-1.7\n");
    let o1 = ind_pdf.len();
    ind_pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /AF [ 5 0 R ] /Names 4 0 R >>\nendobj\n");
    let o2 = ind_pdf.len();
    ind_pdf.extend_from_slice(
        b"2 0 obj\n<< /Type /Filespec /UF (factur-x.xml) /EF << /UF 3 0 R >> >>\nendobj\n",
    );
    let o3 = ind_pdf.len();
    ind_pdf.extend_from_slice(
        format!(
            "3 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml_payload.len()
        )
        .as_bytes(),
    );
    ind_pdf.extend_from_slice(xml_payload);
    ind_pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let o4 = ind_pdf.len();
    ind_pdf.extend_from_slice(
        b"4 0 obj\n<< /EmbeddedFiles 7 0 R >>\nendobj\n",
    );
    let o5 = ind_pdf.len();
    ind_pdf.extend_from_slice(
        b"5 0 obj\n<< /Type /Filespec /UF (readme.txt) /EF << /UF 6 0 R >> >>\nendobj\n",
    );
    let o6 = ind_pdf.len();
    ind_pdf.extend_from_slice(
        format!(
            "6 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fplain /Length {} >>\nstream\n",
            txt_payload.len()
        )
        .as_bytes(),
    );
    ind_pdf.extend_from_slice(txt_payload);
    ind_pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let o7 = ind_pdf.len();
    ind_pdf.extend_from_slice(
        b"7 0 obj\n<< /Names [ (factur-x.xml) 2 0 R ] >>\nendobj\n",
    );
    let xref_off = ind_pdf.len();
    ind_pdf.extend_from_slice(
        format!(
            "xref\n0 8\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n{o3:010} 00000 n \n{o4:010} 00000 n \n{o5:010} 00000 n \n{o6:010} 00000 n \n{o7:010} 00000 n \ntrailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n"
        )
        .as_bytes(),
    );

    let (fname, extracted) = extract_embedded_xml(&ind_pdf)
        .expect("extract factur-x.xml via indirect /Names -> /EmbeddedFiles when /AF is readme.txt");
    assert_eq!(fname, "factur-x.xml");
    assert_eq!(extracted, xml_payload);

    // 3. Non-XML /AF [ 5 0 R ] (readme.txt) with NO /Names -> xref /Filespec fallback finds XML!
    let mut fb_pdf = Vec::new();
    fb_pdf.extend_from_slice(b"%PDF-1.7\n");
    let f1 = fb_pdf.len();
    fb_pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /AF [ 4 0 R ] >>\nendobj\n");
    let f2 = fb_pdf.len();
    fb_pdf.extend_from_slice(
        b"2 0 obj\n<< /Type /Filespec /UF (fallback-factur-x.xml) /EF << /UF 3 0 R >> >>\nendobj\n",
    );
    let f3 = fb_pdf.len();
    fb_pdf.extend_from_slice(
        format!(
            "3 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml_payload.len()
        )
        .as_bytes(),
    );
    fb_pdf.extend_from_slice(xml_payload);
    fb_pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let f4 = fb_pdf.len();
    fb_pdf.extend_from_slice(
        b"4 0 obj\n<< /Type /Filespec /UF (readme.txt) /EF << /UF 5 0 R >> >>\nendobj\n",
    );
    let f5 = fb_pdf.len();
    fb_pdf.extend_from_slice(
        format!(
            "5 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fplain /Length {} >>\nstream\n",
            txt_payload.len()
        )
        .as_bytes(),
    );
    fb_pdf.extend_from_slice(txt_payload);
    fb_pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let f_xref = fb_pdf.len();
    fb_pdf.extend_from_slice(
        format!(
            "xref\n0 6\n0000000000 65535 f \n{f1:010} 00000 n \n{f2:010} 00000 n \n{f3:010} 00000 n \n{f4:010} 00000 n \n{f5:010} 00000 n \ntrailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{f_xref}\n%%EOF\n"
        )
        .as_bytes(),
    );

    let (fb_name, fb_bytes) = extract_embedded_xml(&fb_pdf)
        .expect("xref /Filespec fallback must find XML when /AF only lists non-XML readme.txt");
    assert_eq!(fb_name, "fallback-factur-x.xml");
    assert_eq!(fb_bytes, xml_payload);
}

#[test]
fn rt2_p4_p1_10_extract_embedded_xml_handles_alphabetical_filespec_keys_with_ef_first() {
    // Regression test for RT2-P4-P1-10:
    // Standard PDF/A-3b writers sort dictionary keys alphabetically, placing `/EF << /F 5 0 R /UF 5 0 R >>`
    // BEFORE `/F (factur-x.xml)`, `/Type /Filespec`, and `/UF (factur-x.xml)`.
    // Depth-aware key lookup + bounded `/EF` dictionary slicing must extract both filename and stream.
    let xml_payload = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><rsm:CrossIndustryInvoice>alphabetical-ok</rsm:CrossIndustryInvoice>";

    let build_pdf = |filespec_dict: &[u8]| -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.7\n");
        let o1 = pdf.len();
        pdf.extend_from_slice(b"1 0 obj\n<< /AF [ 4 0 R ] /Pages 2 0 R /Type /Catalog >>\nendobj\n");
        let o2 = pdf.len();
        pdf.extend_from_slice(b"2 0 obj\n<< /Count 1 /Kids [ 3 0 R ] /Type /Pages >>\nendobj\n");
        let o3 = pdf.len();
        pdf.extend_from_slice(
            b"3 0 obj\n<< /MediaBox [ 0 0 595 842 ] /Parent 2 0 R /Type /Page >>\nendobj\n",
        );
        let o4 = pdf.len();
        pdf.extend_from_slice(b"4 0 obj\n");
        pdf.extend_from_slice(filespec_dict);
        pdf.extend_from_slice(b"\nendobj\n");
        let o5 = pdf.len();
        pdf.extend_from_slice(
            format!(
                "5 0 obj\n<< /Length {} /Params << /Size {} >> /Subtype /text#2Fxml /Type /EmbeddedFile >>\nstream\n",
                xml_payload.len(),
                xml_payload.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(xml_payload);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!(
                "xref\n0 6\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n{o3:010} 00000 n \n{o4:010} 00000 n \n{o5:010} 00000 n \ntrailer\n<< /Root 1 0 R /Size 6 >>\nstartxref\n{xref}\n%%EOF\n"
            )
            .as_bytes(),
        );
        pdf
    };

    // 1. Exact repro: alphabetical /Filespec keys where /EF << /F 5 0 R /UF 5 0 R >> precedes /F and /UF.
    let pdf1 = build_pdf(
        b"<< /AFRelationship /Alternative /Desc (Factur-X) /EF << /F 5 0 R /UF 5 0 R >> /F (factur-x.xml) /Type /Filespec /UF (factur-x.xml) >>",
    );
    let (name1, bytes1) = extract_embedded_xml(&pdf1)
        .expect("extract_embedded_xml must handle alphabetical /Filespec with /EF before /F and /UF");
    assert_eq!(name1, "factur-x.xml");
    assert_eq!(bytes1, xml_payload);

    // 2. Bounded /EF slice: /EF has ONLY /F 5 0 R (no /UF inside /EF) while outer /Filespec has /UF (zugferd-invoice.xml) after /EF.
    let pdf2 = build_pdf(
        b"<< /AFRelationship /Alternative /EF << /F 5 0 R >> /F (zugferd-invoice.xml) /Type /Filespec /UF (zugferd-invoice.xml) >>",
    );
    let (name2, bytes2) = extract_embedded_xml(&pdf2)
        .expect("extract_embedded_xml must bound /EF slice and fall back to /EF /F without bleeding into outer /UF");
    assert_eq!(name2, "zugferd-invoice.xml");
    assert_eq!(bytes2, xml_payload);
}

#[test]
fn rt5_p10_p1_03_traveler_aggregates_multishift_confirmations_and_renders_accurate_qa_badges() {
    let routing = Routing {
        id: RoutingId::new("RTG-HSM-BATCH25"),
        part_id: PartId::new("HSM-BODY-01"),
        revision: Revision::new("A"),
        plant: PlantId::new("US-01"),
        operations: vec![
            RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CNC-01"),
                description: "Rough & Finish Mill".into(),
                setup_minutes: d("60"),
                run_minutes_per_unit: d("100"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
            RoutingOperation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-ASM-01"),
                description: "Subassembly".into(),
                setup_minutes: d("10"),
                run_minutes_per_unit: d("20"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
            RoutingOperation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-QA-01"),
                description: "Leak & Pressure Test".into(),
                setup_minutes: d("5"),
                run_minutes_per_unit: d("15"),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            },
        ],
    };

    let work_order = WorkOrder {
        id: WorkOrderId::new("WO-HSM-BATCH25"),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        part_id: PartId::new("HSM-BODY-01"),
        revision: Revision::new("A"),
        planned_qty: Qty::each(25),
        completed_qty: Decimal::ZERO,
        scrapped_qty: d("2"),
        status: WorkOrderStatus::InProgress,
        routing_id: routing.id.clone(),
        wbs_id: None,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate: Decimal::ONE,
        standard_unit_cost: d("120.00"),
        planned_start: NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
        planned_due: NaiveDate::from_ymd_opt(2026, 6, 20).unwrap(),
        actual_start: Some(NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()),
        actual_finish: None,
        git_commit: None,
        reservations: vec![],
        confirmations: vec![
            // Op 10 Shift 1 + Shift 2 -> total 60 / 2500 m, 25/25 good -> OK
            OperationConfirmation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CNC-01"),
                actual_setup_minutes: d("60"),
                actual_run_minutes: d("1000"),
                actual_labor_minutes: d("1060"),
                actual_machine_minutes: d("1060"),
                good_qty: d("10"),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                labor_cost: d("500.00"),
                machine_cost: d("500.00"),
                scrap_cost: Decimal::ZERO,
                confirmed_at: NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
                operator_id: "alice".into(),
            },
            OperationConfirmation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-CNC-01"),
                actual_setup_minutes: Decimal::ZERO,
                actual_run_minutes: d("1500"),
                actual_labor_minutes: d("1500"),
                actual_machine_minutes: d("1500"),
                good_qty: d("15"),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                labor_cost: d("750.00"),
                machine_cost: d("750.00"),
                scrap_cost: Decimal::ZERO,
                confirmed_at: NaiveDate::from_ymd_opt(2026, 6, 16).unwrap(),
                operator_id: "bob".into(),
            },
            // Op 20 partial confirmation (1/25 good) -> PARTIAL
            OperationConfirmation {
                seq: 20,
                work_center_id: WorkCenterId::new("WC-ASM-01"),
                actual_setup_minutes: d("10"),
                actual_run_minutes: d("50"),
                actual_labor_minutes: d("60"),
                actual_machine_minutes: d("50"),
                good_qty: d("1"),
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                labor_cost: d("40.00"),
                machine_cost: d("20.00"),
                scrap_cost: Decimal::ZERO,
                confirmed_at: NaiveDate::from_ymd_opt(2026, 6, 16).unwrap(),
                operator_id: "carol".into(),
            },
            // Op 30 100%-scrap confirmation (0 good, 2 scrap) -> SCRAP
            OperationConfirmation {
                seq: 30,
                work_center_id: WorkCenterId::new("WC-QA-01"),
                actual_setup_minutes: d("5"),
                actual_run_minutes: d("40"),
                actual_labor_minutes: d("45"),
                actual_machine_minutes: d("40"),
                good_qty: Decimal::ZERO,
                scrap_qty: d("2"),
                scrap_reason: Some("Leaked at 8 bar".into()),
                labor_cost: d("30.00"),
                machine_cost: d("15.00"),
                scrap_cost: d("240.00"),
                confirmed_at: NaiveDate::from_ymd_opt(2026, 6, 16).unwrap(),
                operator_id: "dave".into(),
            },
        ],
        wip_material_cost: Decimal::ZERO,
        wip_labor_cost: d("1320.00"),
        wip_machine_cost: d("1285.00"),
        wip_scrapped_cost: d("240.00"),
        wip_completed_fg_cost: Decimal::ZERO,
        variance_posted: Decimal::ZERO,
        wip_functional_balance: d("2365.00"),
    };

    let ctx = TravelerContext {
        facility_name: "BOMCAD Austin".into(),
        part_description: "Home Soda Machine Main Body".into(),
        part_dimensions: None,
        material_spec: None,
        mes_base_url: "http://mes.bomcad.local".into(),
        work_center_names: BTreeMap::new(),
        safety_and_tooling_notes: vec![],
        page_size_a4: false,
    };

    let pdf = render_shop_floor_traveler_pdf(&work_order, &routing, &ctx)
        .expect("render multi-shift traveler PDF");
    let stats = assert_valid_pdf17_structure(&pdf);
    let stream = stats.decompressed_page_streams.join("\n");

    // Multi-shift Op 10 must aggregate both shifts (60 / 2500 m) and show both operators!
    assert!(
        stream.contains("60 / 2500 m"),
        "expected aggregated Op 10 setup/run mins '60 / 2500 m' in PDF stream"
    );
    assert!(
        !stream.contains("(0 / 1500 m)"),
        "Shift 1 must not be overwritten by Shift 2"
    );
    assert!(
        stream.contains("alice, bob") && stream.contains("2026-06-16"),
        "expected both shift operators and latest date in PDF stream"
    );
    assert!(stream.contains("(OK)"));
    // Op 20 partial must show PARTIAL badge and Op 30 100%-scrap must show SCRAP badge.
    assert!(stream.contains("(PARTIAL)"));
    assert!(stream.contains("(SCRAP)"));
    assert!(stream.contains("10 / 50 m"));
    assert!(stream.contains("5 / 40 m"));
}
