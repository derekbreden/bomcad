use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;

use bomcad_docs_pdf::{
    extract_embedded_xml, render_coc_pdf, render_commercial_invoice_pdf,
    render_hybrid_facturx_pdf, render_packing_slip_pdf, render_purchase_order_pdf,
    render_shop_floor_traveler_pdf, AsBuiltComponentLot, CertificateOfConformanceData,
    CommercialInvoiceData, CommercialInvoiceLine, CustomsParty, HandlingUnit, HybridInvoiceOptions,
    Incoterm, PackingSlipData, PackingSlipLine, PartDimensionsMm, PartyAddress,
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
