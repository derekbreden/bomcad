use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;

use bomcad_docs_pdf::{
    extract_embedded_xml, render_coc_pdf, render_commercial_invoice_pdf,
    render_hybrid_facturx_pdf, render_packing_slip_pdf, render_purchase_order_pdf,
    render_shop_floor_traveler_pdf, verify_pdfa3_facturx_container, AsBuiltComponentLot,
    CertificateOfConformanceData, CommercialInvoiceData, CommercialInvoiceLine, CustomsParty,
    DocumentMeta, HandlingUnit, HybridInvoiceOptions, Incoterm, PackingSlipData, PackingSlipLine,
    PageSize, PartDimensionsMm, PartyAddress, PdfA3Attachment, PdfDocument, PdfError,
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

    // Collect /Type /Page count, exact /Contents stream refs, and verify embedded TrueType fonts.
    let mut page_count = 0usize;
    let mut page_content_objs = Vec::new();
    let mut embedded_ttf_count = 0usize;
    let mut obj_slices: BTreeMap<usize, &[u8]> = BTreeMap::new();

    for (idx, &(obj_num, off)) in obj_offsets.iter().enumerate() {
        let next_off = obj_offsets
            .get(idx + 1)
            .map(|&(_, o)| o)
            .unwrap_or(xref_offset);
        let slice = &pdf[off..next_off];
        obj_slices.insert(obj_num, slice);

        if slice.windows(b"/Type /Page ".len()).any(|w| w == b"/Type /Page ")
            || slice.windows(b"/Type /Page\n".len()).any(|w| w == b"/Type /Page\n")
        {
            page_count += 1;
            if let Some(pos) = slice.windows(b"/Contents ".len()).position(|w| w == b"/Contents ") {
                let after = std::str::from_utf8(&slice[pos + b"/Contents ".len()..])
                    .expect("ASCII after /Contents");
                let content_id: usize = after
                    .split_whitespace()
                    .next()
                    .expect("page /Contents obj id")
                    .parse()
                    .expect("valid /Contents obj id");
                page_content_objs.push(content_id);
            }
        }
        // Verify embedded TrueType `/FontFile2` streams Flate-decompress cleanly to valid sfnt binaries.
        if slice.windows(b"/Length1 ".len()).any(|w| w == b"/Length1 ")
            && slice.windows(b"/Filter /FlateDecode".len()).any(|w| w == b"/Filter /FlateDecode")
        {
            let stream_pos = slice
                .windows(b"stream\n".len())
                .position(|w| w == b"stream\n")
                .expect("stream keyword in FontFile2 object");
            let data_start = stream_pos + b"stream\n".len();
            let end_pos = slice[data_start..]
                .windows(b"\nendstream".len())
                .position(|w| w == b"\nendstream")
                .expect("endstream marker in FontFile2");
            let compressed = &slice[data_start..data_start + end_pos];
            let mut dec = ZlibDecoder::new(compressed);
            let mut raw_ttf = Vec::new();
            dec.read_to_end(&mut raw_ttf)
                .unwrap_or_else(|e| panic!("failed to decompress /FontFile2 in obj {obj_num}: {e}"));
            assert!(
                raw_ttf.starts_with(&[0x00, 0x01, 0x00, 0x00]),
                "embedded /FontFile2 in obj {obj_num} must be a valid TrueType sfnt binary"
            );
            embedded_ttf_count += 1;
        }
    }

    assert!(
        embedded_ttf_count >= 3,
        "every generated PDF must embed all 3 TrueType fonts (LiberationSans-Regular, Bold, Mono), found {embedded_ttf_count}"
    );

    let mut decompressed_page_streams = Vec::with_capacity(page_content_objs.len());
    for obj_num in page_content_objs {
        let slice = obj_slices[&obj_num];
        assert!(
            slice.windows(b"/Filter /FlateDecode".len()).any(|w| w == b"/Filter /FlateDecode"),
            "page content stream obj {obj_num} must be Flate-compressed"
        );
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

/// Builds a minimal valid 128-byte ICC profile header (`acsp` at offset 36..40) for synthetic PDF/A-3b tests.
fn synthetic_valid_icc_profile() -> Vec<u8> {
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&128u32.to_be_bytes());
    icc[36..40].copy_from_slice(b"acsp");
    icc
}

/// Builds a minimal valid PDF/A-3b XMP metadata packet declaring `pdfaid:part=3`, `pdfaid:conformance=B`,
/// and `fx:DocumentFileName`.
fn synthetic_pdfa3_xmp(doc_filename: &str) -> Vec<u8> {
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/">
      <pdfaid:part>3</pdfaid:part>
      <pdfaid:conformance>B</pdfaid:conformance>
    </rdf:Description>
    <rdf:Description rdf:about="" xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#">
      <fx:DocumentType>INVOICE</fx:DocumentType>
      <fx:DocumentFileName>{doc_filename}</fx:DocumentFileName>
      <fx:Version>1.0</fx:Version>
      <fx:ConformanceLevel>EN 16931</fx:ConformanceLevel>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#
    )
    .into_bytes()
}

/// Serializes 1-based PDF object bodies into a single-revision PDF 1.7 file with exact xref offsets.
fn assemble_pdf_from_objects(objects: &[Vec<u8>], root_id: usize) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_off = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root {root_id} 0 R >>\nstartxref\n{xref_off}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

/// Replaces the first occurrence of `needle` in a raw binary PDF buffer without UTF-8 lossy inflation.
fn replace_bytes_once(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    let pos = haystack
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("needle must appear in PDF buffer");
    let mut out = Vec::with_capacity(haystack.len() - needle.len() + replacement.len());
    out.extend_from_slice(&haystack[..pos]);
    out.extend_from_slice(replacement);
    out.extend_from_slice(&haystack[pos + needle.len()..]);
    out
}

/// Appends standard synthetic PDF/A-3b container objects (Pages, Page with embedded TTF stub,
/// OutputIntent + ICC profile, uncompressed XMP Metadata) onto `objects` and returns
/// `(pages_id, output_intent_id, xmp_id)`.
fn append_synthetic_pdfa3_scaffolding(
    objects: &mut Vec<Vec<u8>>,
    xmp_doc_filename: &str,
) -> (usize, usize, usize) {
    let reserve = |objs: &mut Vec<Vec<u8>>| -> usize {
        objs.push(Vec::new());
        objs.len()
    };

    let ttf_stub = b"\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
    let ff2_id = reserve(objects);
    let mut ff2 = format!("<< /Length {} /Length1 {} >>\nstream\n", ttf_stub.len(), ttf_stub.len()).into_bytes();
    ff2.extend_from_slice(ttf_stub);
    ff2.extend_from_slice(b"\nendstream");
    objects[ff2_id - 1] = ff2;

    let fd_id = reserve(objects);
    objects[fd_id - 1] = format!(
        "<< /Type /FontDescriptor /FontName /SyntheticTTF /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 {ff2_id} 0 R >>"
    )
    .into_bytes();

    let font_id = reserve(objects);
    objects[font_id - 1] = format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /SyntheticTTF /FirstChar 32 /LastChar 32 /Widths [ 278 ] /Encoding /WinAnsiEncoding /FontDescriptor {fd_id} 0 R >>"
    )
    .into_bytes();

    let pages_id = reserve(objects);
    let page_id = reserve(objects);
    objects[page_id - 1] = format!(
        "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {font_id} 0 R >> >> >>"
    )
    .into_bytes();
    objects[pages_id - 1] = format!("<< /Type /Pages /Kids [ {page_id} 0 R ] /Count 1 >>").into_bytes();

    let icc_raw = synthetic_valid_icc_profile();
    let icc_id = reserve(objects);
    let mut icc_obj = format!("<< /N 3 /Length {} >>\nstream\n", icc_raw.len()).into_bytes();
    icc_obj.extend_from_slice(&icc_raw);
    icc_obj.extend_from_slice(b"\nendstream");
    objects[icc_id - 1] = icc_obj;

    let oi_id = reserve(objects);
    objects[oi_id - 1] = format!(
        "<< /Type /OutputIntent /S /GTS_PDFA1 /OutputConditionIdentifier (sRGB IEC61966-2.1) /DestOutputProfile {icc_id} 0 R >>"
    )
    .into_bytes();

    let xmp_raw = synthetic_pdfa3_xmp(xmp_doc_filename);
    let xmp_id = reserve(objects);
    let mut xmp_obj = format!(
        "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
        xmp_raw.len()
    )
    .into_bytes();
    xmp_obj.extend_from_slice(&xmp_raw);
    xmp_obj.extend_from_slice(b"\nendstream");
    objects[xmp_id - 1] = xmp_obj;

    (pages_id, oi_id, xmp_id)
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

    // Valid PDF/A-3b container with a legitimate non-stream indirect integer /Length still extracts cleanly.
    let payload = b"<Invoice>ok</Invoice>";
    let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 4];
    objs[1] = b"<< /Type /Filespec /F (indirect.xml) /UF (indirect.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
    let mut ef_stream = b"<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length 4 0 R >>\nstream\n".to_vec();
    ef_stream.extend_from_slice(payload);
    ef_stream.extend_from_slice(b"\nendstream");
    objs[2] = ef_stream;
    objs[3] = format!("{}", payload.len()).into_bytes();
    let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "indirect.xml");
    objs[0] = format!(
        "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (indirect.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
    )
    .into_bytes();
    let valid_indirect = assemble_pdf_from_objects(&objs, 1);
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

    // 4. External PDF/A-3b with WinAnsi octal-escaped literal `/F (facture-\351t\351.xml)` (no `/UF`)
    //    and a >1024-byte stream dictionary also decodes losslessly.
    let payload = b"<Invoice>winansi</Invoice>";
    let long_pad = "X".repeat(1200);
    let mut ext_objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
    ext_objs[1] = b"<< /Type /Filespec /F (facture-\\351t\\351.xml) /AFRelationship /Alternative /EF << /F 3 0 R >> >>".to_vec();
    let mut ext_ef = format!(
        "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Note ({long_pad}) /Length {} >>\nstream\n",
        payload.len()
    )
    .into_bytes();
    ext_ef.extend_from_slice(payload);
    ext_ef.extend_from_slice(b"\nendstream");
    ext_objs[2] = ext_ef;
    let (pages_id, oi_id, xmp_id) =
        append_synthetic_pdfa3_scaffolding(&mut ext_objs, "facture-été.xml");
    ext_objs[0] = format!(
        "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (facture-\\351t\\351.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
    )
    .into_bytes();
    let ext_pdf = assemble_pdf_from_objects(&ext_objs, 1);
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
            part_id: PartId::new("SYN-PART-001"),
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

    let mut bomb_objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
    bomb_objs[1] = b"<< /Type /Filespec /UF (bomb.xml) /AFRelationship /Alternative /EF << /UF 3 0 R >> >>".to_vec();
    let mut bomb_ef = format!(
        "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter /FlateDecode /Length {} >>\nstream\n",
        compressed_bomb.len()
    )
    .into_bytes();
    bomb_ef.extend_from_slice(&compressed_bomb);
    bomb_ef.extend_from_slice(b"\nendstream");
    bomb_objs[2] = bomb_ef;
    let (b_pages, b_oi, b_xmp) = append_synthetic_pdfa3_scaffolding(&mut bomb_objs, "bomb.xml");
    bomb_objs[0] = format!(
        "<< /Type /Catalog /Pages {b_pages} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (bomb.xml) 2 0 R ] >> >> /OutputIntents [ {b_oi} 0 R ] /Metadata {b_xmp} 0 R >>"
    )
    .into_bytes();
    let bomb_pdf = assemble_pdf_from_objects(&bomb_objs, 1);

    let bomb_err = extract_embedded_xml(&bomb_pdf)
        .expect_err("FlateDecode bomb > MAX_EMBEDDED_XML_BYTES MUST be rejected");
    assert!(
        matches!(bomb_err, PdfError::Compression(_)),
        "expected PdfError::Compression for decompression bomb, got {bomb_err:?}"
    );

    // 2. Non-XML companion attachment (`readme.txt`) alongside `factur-x.xml` in `/AF` + indirect `/Names 4 0 R -> /EmbeddedFiles`
    let xml_payload = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>ok</CrossIndustryInvoice>";
    let txt_payload = b"Read me before opening invoice.";
    let mut ind_objs: Vec<Vec<u8>> = vec![Vec::new(); 7];
    ind_objs[1] = b"<< /Type /Filespec /UF (factur-x.xml) /AFRelationship /Alternative /EF << /UF 3 0 R >> >>".to_vec();
    let mut ef_xml = format!(
        "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
        xml_payload.len()
    )
    .into_bytes();
    ef_xml.extend_from_slice(xml_payload);
    ef_xml.extend_from_slice(b"\nendstream");
    ind_objs[2] = ef_xml;
    ind_objs[3] = b"<< /EmbeddedFiles 7 0 R >>".to_vec();
    ind_objs[4] = b"<< /Type /Filespec /UF (readme.txt) /AFRelationship /Supplement /EF << /UF 6 0 R >> >>".to_vec();
    let mut ef_txt = format!(
        "<< /Type /EmbeddedFile /Subtype /text#2Fplain /Length {} >>\nstream\n",
        txt_payload.len()
    )
    .into_bytes();
    ef_txt.extend_from_slice(txt_payload);
    ef_txt.extend_from_slice(b"\nendstream");
    ind_objs[5] = ef_txt;
    ind_objs[6] = b"<< /Names [ (readme.txt) 5 0 R (factur-x.xml) 2 0 R ] >>".to_vec();
    let (i_pages, i_oi, i_xmp) = append_synthetic_pdfa3_scaffolding(&mut ind_objs, "factur-x.xml");
    ind_objs[0] = format!(
        "<< /Type /Catalog /Pages {i_pages} 0 R /AF [ 5 0 R 2 0 R ] /Names 4 0 R /OutputIntents [ {i_oi} 0 R ] /Metadata {i_xmp} 0 R >>"
    )
    .into_bytes();
    let ind_pdf = assemble_pdf_from_objects(&ind_objs, 1);

    let (fname, extracted) = extract_embedded_xml(&ind_pdf)
        .expect("extract factur-x.xml via indirect /Names -> /EmbeddedFiles alongside readme.txt");
    assert_eq!(fname, "factur-x.xml");
    assert_eq!(extracted, xml_payload);

    // 3. Strict PDF/A-3b: orphan /Filespec object NOT linked in Catalog /AF and /Names MUST be rejected (NO orphan fallback!).
    let mut orphan_objs: Vec<Vec<u8>> = vec![Vec::new(); 5];
    orphan_objs[1] = b"<< /Type /Filespec /UF (orphan-factur-x.xml) /AFRelationship /Alternative /EF << /UF 3 0 R >> >>".to_vec();
    let mut o_xml = format!(
        "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
        xml_payload.len()
    )
    .into_bytes();
    o_xml.extend_from_slice(xml_payload);
    o_xml.extend_from_slice(b"\nendstream");
    orphan_objs[2] = o_xml;
    orphan_objs[3] = b"<< /Type /Filespec /UF (readme.txt) /AFRelationship /Supplement /EF << /UF 5 0 R >> >>".to_vec();
    let mut o_txt = format!(
        "<< /Type /EmbeddedFile /Subtype /text#2Fplain /Length {} >>\nstream\n",
        txt_payload.len()
    )
    .into_bytes();
    o_txt.extend_from_slice(txt_payload);
    o_txt.extend_from_slice(b"\nendstream");
    orphan_objs[4] = o_txt;
    let (f_pages, f_oi, f_xmp) =
        append_synthetic_pdfa3_scaffolding(&mut orphan_objs, "orphan-factur-x.xml");
    orphan_objs[0] = format!(
        "<< /Type /Catalog /Pages {f_pages} 0 R /AF [ 4 0 R ] /Names << /EmbeddedFiles << /Names [ (readme.txt) 4 0 R ] >> >> /OutputIntents [ {f_oi} 0 R ] /Metadata {f_xmp} 0 R >>"
    )
    .into_bytes();
    let orphan_pdf = assemble_pdf_from_objects(&orphan_objs, 1);

    assert!(
        extract_embedded_xml(&orphan_pdf).is_err(),
        "orphan unlinked /Filespec in xref MUST be rejected (NO orphan-object fallback!)"
    );
    assert!(
        verify_pdfa3_facturx_container(&orphan_pdf).is_err(),
        "verify_pdfa3_facturx_container MUST reject orphan /Filespec"
    );
}

#[test]
fn rt2_p4_p1_10_extract_embedded_xml_handles_alphabetical_filespec_keys_with_ef_first() {
    // Regression test for RT2-P4-P1-10:
    // Standard PDF/A-3b writers sort dictionary keys alphabetically, placing `/EF << /F 5 0 R /UF 5 0 R >>`
    // BEFORE `/F (factur-x.xml)`, `/Type /Filespec`, and `/UF (factur-x.xml)`.
    // Depth-aware key lookup + bounded `/EF` dictionary slicing must extract both filename and stream.
    let xml_payload = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><rsm:CrossIndustryInvoice>alphabetical-ok</rsm:CrossIndustryInvoice>";

    let build_pdf = |filespec_dict: &[u8], doc_filename: &str| -> Vec<u8> {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 5];
        objs[3] = filespec_dict.to_vec();
        let mut ef = format!(
            "<< /Length {} /Params << /Size {} >> /Subtype /text#2Fxml /Type /EmbeddedFile >>\nstream\n",
            xml_payload.len(),
            xml_payload.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml_payload);
        ef.extend_from_slice(b"\nendstream");
        objs[4] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, doc_filename);
        // Keep objs[1] and objs[2] valid unused dicts so obj numbers 4 & 5 stay identical.
        objs[1] = b"<< >>".to_vec();
        objs[2] = b"<< >>".to_vec();
        objs[0] = format!(
            "<< /AF [ 4 0 R ] /Metadata {xmp_id} 0 R /Names << /EmbeddedFiles << /Names [ ({doc_filename}) 4 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Pages {pages_id} 0 R /Type /Catalog >>"
        )
        .into_bytes();
        assemble_pdf_from_objects(&objs, 1)
    };

    // 1. Exact repro: alphabetical /Filespec keys where /EF << /F 5 0 R /UF 5 0 R >> precedes /F and /UF.
    let pdf1 = build_pdf(
        b"<< /AFRelationship /Alternative /Desc (Factur-X) /EF << /F 5 0 R /UF 5 0 R >> /F (factur-x.xml) /Type /Filespec /UF (factur-x.xml) >>",
        "factur-x.xml",
    );
    let (name1, bytes1) = extract_embedded_xml(&pdf1)
        .expect("extract_embedded_xml must handle alphabetical /Filespec with /EF before /F and /UF");
    assert_eq!(name1, "factur-x.xml");
    assert_eq!(bytes1, xml_payload);

    // 2. Bounded /EF slice: /EF has ONLY /F 5 0 R (no /UF inside /EF) while outer /Filespec has /UF (zugferd-invoice.xml) after /EF.
    let pdf2 = build_pdf(
        b"<< /AFRelationship /Alternative /EF << /F 5 0 R >> /F (zugferd-invoice.xml) /Type /Filespec /UF (zugferd-invoice.xml) >>",
        "zugferd-invoice.xml",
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

// ============================================================================
// RT-2 PDF/A-3b Embedded TrueType Fonts, UTF-16BE /Info, WinAnsi, /Prev, Filters,
// and Strict Container Verification Regression Tests
// ============================================================================

#[test]
fn rt2_pdfa3_embeds_real_truetype_fonts_utf16be_info_full_winansi_and_passes_pdffonts() {
    let mut inv = build_sample_tax_invoice();
    inv.invoice_id = "FA-ŒUVRE-2026-001".into();
    inv.seller.legal_name = "Œuvre & Cœur Précision SAS — Škoda™".into();
    inv.lines[0].description =
        "Œuvre mécanique cœur Ÿ Škoda Žilina 5‰ †‡ ‹spec› „quote“".into();
    let xml = sample_en16931_cii_xml(&inv);

    let pdf = render_hybrid_facturx_pdf(&inv, xml.as_bytes(), &HybridInvoiceOptions::default())
        .expect("render PDF/A-3b hybrid with Unicode metadata and full WinAnsi body");
    let stats = assert_valid_pdf17_structure(&pdf);

    // 1. Strict PDF/A-3b container verifier succeeds and returns exact embedded XML.
    let (fname, extracted) = verify_pdfa3_facturx_container(&pdf)
        .expect("verify_pdfa3_facturx_container must pass on generated hybrid Factur-X PDF");
    assert_eq!(fname, "factur-x.xml");
    assert_eq!(extracted, xml.as_bytes());

    // 2. Verify all 3 embedded TrueType font dictionaries, descriptors, /FontFile2, and /ToUnicode.
    let lossy = String::from_utf8_lossy(&pdf);
    for base in [
        "/BaseFont /LiberationSans-Regular",
        "/BaseFont /LiberationSans-Bold",
        "/BaseFont /LiberationMono-Regular",
    ] {
        assert!(
            lossy.contains(base),
            "PDF must embed TrueType font {base}"
        );
    }
    assert!(lossy.contains("/Subtype /TrueType"));
    assert!(lossy.contains("/FirstChar 32 /LastChar 255 /Widths ["));
    assert!(lossy.contains("/FontDescriptor"));
    assert!(lossy.contains("/FontFile2"));
    assert!(lossy.contains("/Length1"));
    assert!(lossy.contains("/ToUnicode"));
    assert!(
        !lossy.contains("/Subtype /Type1"),
        "PDF/A-3b must NOT emit unembedded Base-14 Type1 fonts"
    );

    // 3. Verify /Info encodes non-ASCII Title/Author/Subject as UTF-16BE hex <FEFF...> matching XMP.
    assert!(
        lossy.contains("/Author <FEFF01520075007600720065"),
        "non-ASCII /Author in /Info must use UTF-16BE BOM hex string <FEFF...>"
    );
    assert!(
        lossy.contains("/Title <FEFF"),
        "non-ASCII /Title in /Info must use UTF-16BE BOM hex string <FEFF...>"
    );
    assert!(
        lossy.contains("Œuvre &amp; Cœur Précision SAS — Škoda™"),
        "XMP must preserve UTF-8 seller legal name matching /Info"
    );

    // 4. Verify all 18 newly mapped WinAnsi bytes (Œ=0x8C=\214, œ=0x9C=\234, Ÿ=0x9F=\237, Š=0x8A=\212,
    //    Ž=0x8E=\216, ™=0x99=\231, ‰=0x89=\211, etc.) appear cleanly in page stream without '?' fallback.
    let page1 = &stats.decompressed_page_streams[0];
    assert!(page1.contains("\\214uvre"), "Œ must encode to WinAnsi 0x8C (\\214)");
    assert!(page1.contains("c\\234ur"), "œ must encode to WinAnsi 0x9C (\\234)");
    assert!(page1.contains("\\237"), "Ÿ must encode to WinAnsi 0x9F (\\237)");
    assert!(page1.contains("\\212koda"), "Š must encode to WinAnsi 0x8A (\\212)");
    assert!(page1.contains("\\216ilina"), "Ž must encode to WinAnsi 0x8E (\\216)");
    assert!(page1.contains("\\211"), "‰ must encode to WinAnsi 0x89 (\\211)");
    assert!(page1.contains("\\231"), "™ must encode to WinAnsi 0x99 (\\231)");

    // 5. Real Poppler external verification (`pdffonts` + `pdfinfo`) when available.
    let tmp = TempDir::new().unwrap();
    let pdf_path = tmp.path().join("hybrid-rt2.pdf");
    std::fs::write(&pdf_path, &pdf).unwrap();

    if let Ok(out) = Command::new("pdffonts").arg(&pdf_path).output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let font_lines: Vec<&str> = stdout.lines().skip(2).filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(
            font_lines.len(),
            3,
            "pdffonts must report exactly 3 embedded fonts, got:\n{stdout}"
        );
        for line in &font_lines {
            assert!(
                line.contains("TrueType") && line.contains("yes"),
                "every font reported by pdffonts must be embedded TrueType with ToUnicode, got: {line}"
            );
            // Columns end with: emb sub uni object ID -> emb=yes, uni=yes
            let cols: Vec<&str> = line.split_whitespace().collect();
            let yes_count = cols.iter().filter(|&&c| c == "yes").count();
            assert!(
                yes_count >= 2,
                "pdffonts must report emb=yes AND uni=yes for '{line}'"
            );
        }
    }

    if let Ok(out) = Command::new("pdfinfo").arg(&pdf_path).output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("Œuvre & Cœur Précision SAS — Škoda™"),
            "pdfinfo must decode UTF-16BE /Info Author losslessly, got:\n{stdout}"
        );
        assert!(
            stdout.contains("FA-ŒUVRE-2026-001"),
            "pdfinfo must decode UTF-16BE /Info Title losslessly, got:\n{stdout}"
        );
    }
}

#[test]
fn rt2_pdf_prev_xref_chain_and_filter_pipeline_validation() {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    // 1. Incremental update with /Prev xref chain: revision 1 embeds v1 XML, revision 2 overrides
    //    object 3 with v2 XML while inheriting all PDF/A-3b fonts, ICC, XMP, and Catalog from rev 1!
    let v1_xml = b"<Invoice>revision-1-old</Invoice>";
    let v2_xml = b"<Invoice>revision-2-authoritative</Invoice>";

    let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
    objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
    let mut ef1 = format!(
        "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
        v1_xml.len()
    )
    .into_bytes();
    ef1.extend_from_slice(v1_xml);
    ef1.extend_from_slice(b"\nendstream");
    objs[2] = ef1;
    let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
    objs[0] = format!(
        "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
    )
    .into_bytes();

    // Serialize revision 1 manually so we capture rev1_xref_offset for /Prev.
    let mut inc_pdf = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut rev1_offsets = Vec::with_capacity(objs.len());
    for (idx, body) in objs.iter().enumerate() {
        rev1_offsets.push(inc_pdf.len());
        inc_pdf.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
        inc_pdf.extend_from_slice(body);
        inc_pdf.extend_from_slice(b"\nendobj\n");
    }
    let rev1_xref_off = inc_pdf.len();
    inc_pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
    );
    for off in &rev1_offsets {
        inc_pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    inc_pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{rev1_xref_off}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );

    // Append revision 2 overriding ONLY object 3 (the EmbeddedFile stream) + /Prev -> rev1_xref_off!
    let rev2_obj3_off = inc_pdf.len();
    inc_pdf.extend_from_slice(
        format!(
            "3 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            v2_xml.len()
        )
        .as_bytes(),
    );
    inc_pdf.extend_from_slice(v2_xml);
    inc_pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let rev2_xref_off = inc_pdf.len();
    inc_pdf.extend_from_slice(
        format!(
            "xref\n3 1\n{rev2_obj3_off:010} 00000 n \ntrailer\n<< /Size {} /Root 1 0 R /Prev {rev1_xref_off} >>\nstartxref\n{rev2_xref_off}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );

    let (fname, extracted) = verify_pdfa3_facturx_container(&inc_pdf)
        .expect("incremental /Prev xref PDF/A-3b must merge older objects and prefer rev 2 overrides");
    assert_eq!(fname, "factur-x.xml");
    assert_eq!(extracted, v2_xml);

    // 2. Cyclic /Prev xref chain pointing to itself must return Err cleanly (no infinite loop).
    let mut cyclic_prev = b"%PDF-1.7\n".to_vec();
    let cyc_xref_off = cyclic_prev.len();
    cyclic_prev.extend_from_slice(
        format!(
            "xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 1 /Root 1 0 R /Prev {cyc_xref_off} >>\nstartxref\n{cyc_xref_off}\n%%EOF\n"
        )
        .as_bytes(),
    );
    let cyc_err = verify_pdfa3_facturx_container(&cyclic_prev)
        .expect_err("cyclic /Prev xref chain must fail cleanly");
    assert!(cyc_err.contains("cyclic"), "unexpected error: {cyc_err}");

    // 3. Stacked filter array `/Filter [ /ASCIIHexDecode /FlateDecode ]` applies filters in exact order.
    let plain = b"<Invoice>stacked-filters-ok</Invoice>";
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(plain).unwrap();
    let flated = enc.finish().unwrap();
    let mut hex_encoded = String::with_capacity(flated.len() * 2 + 1);
    for b in &flated {
        hex_encoded.push_str(&format!("{b:02X}"));
    }
    hex_encoded.push('>');

    let mut stacked_objs = objs.clone();
    let mut stacked_ef = format!(
        "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter [ /ASCIIHexDecode /FlateDecode ] /Length {} /Params << /Size {} >> >>\nstream\n",
        hex_encoded.len(),
        plain.len()
    )
    .into_bytes();
    stacked_ef.extend_from_slice(hex_encoded.as_bytes());
    stacked_ef.extend_from_slice(b"\nendstream");
    stacked_objs[2] = stacked_ef;
    let stacked_pdf = assemble_pdf_from_objects(&stacked_objs, 1);
    let (_, stacked_out) = verify_pdfa3_facturx_container(&stacked_pdf)
        .expect("stacked /Filter [/ASCIIHexDecode /FlateDecode] must decode cleanly");
    assert_eq!(stacked_out, plain);

    // 4. Unsupported filters (`/Filter /LZWDecode` and `/Filter [/FlateDecode /ASCII85Decode]`)
    //    MUST return explicit errors (never silently return raw bytes!).
    for filter_expr in ["/LZWDecode", "[ /FlateDecode /ASCII85Decode ]"] {
        let mut bad_objs = objs.clone();
        let mut bad_ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter {filter_expr} /Length {} >>\nstream\n",
            flated.len()
        )
        .into_bytes();
        bad_ef.extend_from_slice(&flated);
        bad_ef.extend_from_slice(b"\nendstream");
        bad_objs[2] = bad_ef;
        let bad_pdf = assemble_pdf_from_objects(&bad_objs, 1);
        let err = verify_pdfa3_facturx_container(&bad_pdf).expect_err(&format!(
            "unsupported filter {filter_expr} must fail explicitly"
        ));
        assert!(
            err.contains("unsupported PDF stream /Filter"),
            "expected explicit unsupported filter error for {filter_expr}, got: {err}"
        );
    }
}

#[test]
fn rt2_verify_pdfa3_facturx_container_rejects_every_container_violation() {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>valid</CrossIndustryInvoice>";

    let make_valid_objects = || -> (Vec<Vec<u8>>, usize, usize, usize) {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        (objs, pages_id, oi_id, xmp_id)
    };

    // Baseline valid container passes.
    let (base_objs, pages_id, oi_id, xmp_id) = make_valid_objects();
    let valid_pdf = assemble_pdf_from_objects(&base_objs, 1);
    assert!(verify_pdfa3_facturx_container(&valid_pdf).is_ok());

    // Violation 1: Unembedded Base-14 Type1 font (no /FontDescriptor /FontFile*).
    {
        let (mut objs, _, _, _) = make_valid_objects();
        // Object 6 is the font dict created in append_synthetic_pdfa3_scaffolding (4=ff2, 5=fd, 6=font).
        objs[5] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded Base-14 Type1 font must fail PDF/A-3b check");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // Violation 2: Compressed /Metadata XMP stream (forbidden by ISO 19005-3 §6.6.2.1).
    {
        let (mut objs, _, _, xid) = make_valid_objects();
        let raw_xmp = synthetic_pdfa3_xmp("factur-x.xml");
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw_xmp).unwrap();
        let comp = enc.finish().unwrap();
        let mut xmp_obj = format!(
            "<< /Type /Metadata /Subtype /XML /Filter /FlateDecode /Length {} >>\nstream\n",
            comp.len()
        )
        .into_bytes();
        xmp_obj.extend_from_slice(&comp);
        xmp_obj.extend_from_slice(b"\nendstream");
        objs[xid - 1] = xmp_obj;
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("compressed /Metadata XMP must fail PDF/A-3b check");
        assert!(err.contains("compressed /Metadata"), "unexpected error: {err}");
    }

    // Violation 3: Wrong pdfaid:part (2 instead of 3) and wrong conformance (A instead of B).
    for (bad_xmp_fn, expected_substr) in [
        (
            synthetic_pdfa3_xmp("factur-x.xml")
                .into_iter()
                .collect::<Vec<u8>>(),
            "pdfaid:part",
        ),
        (
            synthetic_pdfa3_xmp("factur-x.xml")
                .into_iter()
                .collect::<Vec<u8>>(),
            "pdfaid:conformance",
        ),
    ] {
        let mut xmp_str = String::from_utf8(bad_xmp_fn).unwrap();
        if expected_substr == "pdfaid:part" {
            xmp_str = xmp_str.replace("<pdfaid:part>3</pdfaid:part>", "<pdfaid:part>2</pdfaid:part>");
        } else {
            xmp_str = xmp_str.replace(
                "<pdfaid:conformance>B</pdfaid:conformance>",
                "<pdfaid:conformance>A</pdfaid:conformance>",
            );
        }
        let (mut objs, _, _, xid) = make_valid_objects();
        let mut xmp_obj = format!(
            "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
            xmp_str.len()
        )
        .into_bytes();
        xmp_obj.extend_from_slice(xmp_str.as_bytes());
        xmp_obj.extend_from_slice(b"\nendstream");
        objs[xid - 1] = xmp_obj;
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf).expect_err("invalid pdfaid must fail");
        assert!(err.contains(expected_substr), "unexpected error: {err}");
    }

    // Violation 4: XMP fx:DocumentFileName mismatch vs /Filespec /UF.
    {
        let (mut objs, _, _, xid) = make_valid_objects();
        let xmp = synthetic_pdfa3_xmp("zugferd-invoice.xml");
        let mut xmp_obj =
            format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n", xmp.len())
                .into_bytes();
        xmp_obj.extend_from_slice(&xmp);
        xmp_obj.extend_from_slice(b"\nendstream");
        objs[xid - 1] = xmp_obj;
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("XMP fx:DocumentFileName mismatch must fail");
        assert!(err.contains("fx:DocumentFileName"), "unexpected error: {err}");
    }

    // Violation 5: Missing /AFRelationship on /Filespec.
    {
        let (mut objs, _, _, _) = make_valid_objects();
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("missing /AFRelationship must fail");
        assert!(err.contains("/AFRelationship"), "unexpected error: {err}");
    }

    // Violation 6: Missing /OutputIntents or non-GTS_PDFA1 / corrupt ICC profile.
    {
        let (mut objs, _, _, _) = make_valid_objects();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("missing /OutputIntents must fail");
        assert!(err.contains("/OutputIntents"), "unexpected error: {err}");
    }

    // Violation 7: Linked ONLY in /AF (missing from /Names -> /EmbeddedFiles) OR ONLY in /Names (missing from /AF).
    {
        let (mut objs, _, _, _) = make_valid_objects();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("XML missing from /Names /EmbeddedFiles must fail");
        assert!(err.contains("/Names"), "unexpected error: {err}");
    }
    {
        let (mut objs, _, _, _) = make_valid_objects();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("XML missing from Catalog /AF must fail");
        assert!(err.contains("/AF"), "unexpected error: {err}");
    }
}

// ============================================================================
// Pass 2 Red-Team Regression Tests (RT2-P0-01, RT2-P0-02, RT2-P1-01)
// ============================================================================

#[test]
fn rt2_p0_01_pdf_dictionary_parser_blocks_comment_hex_escape_and_name_value_bypasses() {
    let xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>rt2-p0-01</CrossIndustryInvoice>";

    let make_base = || -> (Vec<Vec<u8>>, usize, usize, usize, usize) {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        // In append_synthetic_pdfa3_scaffolding:
        // 4=ff2, 5=fd, 6=good_font, 7=pages, 8=page, 9=icc, 10=oi, 11=xmp
        let page_id = pages_id + 1;
        (objs, pages_id, page_id, oi_id, xmp_id)
    };

    let bad_font_body =
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec();

    // 1. Comment between key and value: `/Font %x\n << /F1 <unembedded Helvetica> >>`
    {
        let (mut objs, pages_id, page_id, _, _) = make_base();
        objs.push(bad_font_body.clone());
        let bad_font_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font %x\n << /F1 {bad_font_id} 0 R >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font hidden after `%x\\n` comment MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 2. ISO 32000-1 §7.3.5 `#XX` Name hex escapes: `/Res#6furces << /Fo#6et << /F1 ... >> >>`
    {
        let (mut objs, pages_id, page_id, _, _) = make_base();
        objs.push(bad_font_body.clone());
        let bad_font_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Res#6furces << /Fo#6et << /F1 {bad_font_id} 0 R >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font hidden behind `/Fo#6et` hex escape MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 3. Name VALUE matching key name: `/X /Font /Font << /F1 ... >>`
    {
        let (mut objs, pages_id, page_id, _, _) = make_base();
        objs.push(bad_font_body);
        let bad_font_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /X /Font /Font << /F1 {bad_font_id} 0 R >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font after `/X /Font` name value MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 4. Incremental trailer using hex-escaped `/Pr#65v %c\n <offset>` still resolves cleanly!
    {
        let (objs, _, _, _, _) = make_base();
        let v2_xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>prev-hex-ok</CrossIndustryInvoice>";
        let mut inc_pdf = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut rev1_offsets = Vec::with_capacity(objs.len());
        for (idx, body) in objs.iter().enumerate() {
            rev1_offsets.push(inc_pdf.len());
            inc_pdf.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
            inc_pdf.extend_from_slice(body);
            inc_pdf.extend_from_slice(b"\nendobj\n");
        }
        let rev1_xref = inc_pdf.len();
        inc_pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in &rev1_offsets {
            inc_pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        inc_pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{rev1_xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );

        let rev2_obj3 = inc_pdf.len();
        inc_pdf.extend_from_slice(
            format!(
                "3 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
                v2_xml.len()
            )
            .as_bytes(),
        );
        inc_pdf.extend_from_slice(v2_xml);
        inc_pdf.extend_from_slice(b"\nendstream\nendobj\n");
        let rev2_xref = inc_pdf.len();
        inc_pdf.extend_from_slice(
            format!(
                "xref\n3 1\n{rev2_obj3:010} 00000 n \ntrailer\n<< /X /Prev /Size {} /Root 1 0 R /Pr#65v %comment\r\n {rev1_xref} >>\nstartxref\n{rev2_xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );

        let (fname, extracted) = verify_pdfa3_facturx_container(&inc_pdf)
            .expect("hex-escaped `/Pr#65v` with comment and decoy `/X /Prev` must resolve");
        assert_eq!(fname, "factur-x.xml");
        assert_eq!(extracted, v2_xml);
    }
}

#[test]
fn rt2_p0_02_xmp_parser_rejects_cdata_and_text_node_attribute_smuggling() {
    let xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>rt2-p0-02</CrossIndustryInvoice>";

    let build_with_xmp = |xmp_bytes: &[u8]| -> Vec<u8> {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        let mut xmp_obj = format!(
            "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
            xmp_bytes.len()
        )
        .into_bytes();
        xmp_obj.extend_from_slice(xmp_bytes);
        xmp_obj.extend_from_slice(b"\nendstream");
        objs[xmp_id - 1] = xmp_obj;
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        assemble_pdf_from_objects(&objs, 1)
    };

    // 1. CDATA smuggling inside `<dc:description>` MUST be rejected.
    let cdata_smuggle = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
      <dc:description><![CDATA[<pdfaid:part>3</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance><fx:DocumentFileName>factur-x.xml</fx:DocumentFileName>]]></dc:description>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let err1 = verify_pdfa3_facturx_container(&build_with_xmp(cdata_smuggle))
        .expect_err("CDATA-smuggled XMP pdfaid/fx elements MUST be rejected");
    assert!(err1.contains("pdfaid:part"), "unexpected error: {err1}");

    // 2. CDATA smuggling directly inside `<rdf:Description>` MUST be rejected.
    let cdata_direct = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""><![CDATA[<pdfaid:part>3</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance><fx:DocumentFileName>factur-x.xml</fx:DocumentFileName>]]></rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let err2 = verify_pdfa3_facturx_container(&build_with_xmp(cdata_direct))
        .expect_err("direct CDATA smuggling inside rdf:Description MUST be rejected");
    assert!(err2.contains("pdfaid:part"), "unexpected error: {err2}");

    // 3. Text-node attribute smuggling inside `<dc:description>` MUST be rejected.
    let text_attr_smuggle = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
      <dc:description> pdfaid:part="3" pdfaid:conformance="B" fx:DocumentFileName="factur-x.xml"</dc:description>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let err3 = verify_pdfa3_facturx_container(&build_with_xmp(text_attr_smuggle))
        .expect_err("text-node attribute smuggling MUST be rejected");
    assert!(err3.contains("pdfaid:part"), "unexpected error: {err3}");

    // 4. Spoofed namespace URI with matching prefix names MUST be rejected.
    let spoofed_ns = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:pdfaid="http://evil.invalid/pdfa/ns/id/"
        xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#"
        pdfaid:part="3" pdfaid:conformance="B" fx:DocumentFileName="factur-x.xml"/>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let err4 = verify_pdfa3_facturx_container(&build_with_xmp(spoofed_ns))
        .expect_err("spoofed pdfaid namespace URI MUST be rejected");
    assert!(err4.contains("pdfaid:part"), "unexpected error: {err4}");

    // 5. Legitimate attribute-shorthand form on `<rdf:Description>` with custom prefixes MUST PASS.
    let valid_attr_shorthand = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:p="http://www.aiim.org/pdfa/ns/id/"
        xmlns:facturx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#"
        p:part="3" p:conformance="B" facturx:DocumentFileName="factur-x.xml"/>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let (fname, extracted) = verify_pdfa3_facturx_container(&build_with_xmp(valid_attr_shorthand))
        .expect("legitimate rdf:Description attribute shorthand with exact namespace URIs must pass");
    assert_eq!(fname, "factur-x.xml");
    assert_eq!(extracted, xml);
}

#[test]
fn rt2_p1_01_nested_xobject_pattern_type3_annot_fonts_and_array_decodeparms() {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>rt2-p1-01</CrossIndustryInvoice>";

    let make_base = || -> (Vec<Vec<u8>>, usize, usize, usize) {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let good_font_id = 6;
        let page_id = pages_id + 1;
        (objs, pages_id, page_id, good_font_id)
    };

    let bad_font =
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec();

    // 1. Unembedded font inside a Form XObject (`/Resources /XObject` -> `/Subtype /Form` -> `/Resources`) MUST be rejected!
    {
        let (mut objs, pages_id, page_id, good_font_id) = make_base();
        objs.push(bad_font.clone());
        let bad_font_id = objs.len();
        objs.push(
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /Font << /FBad {bad_font_id} 0 R >> >> /Length 0 >>\nstream\n\nendstream"
            )
            .into_bytes(),
        );
        let form_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {good_font_id} 0 R >> /XObject << /Fm1 {form_id} 0 R >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font inside Form XObject MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 2. Unembedded font inside a Tiling Pattern (`/Resources /Pattern` -> `/PatternType 1` -> `/Resources`) MUST be rejected!
    {
        let (mut objs, pages_id, page_id, good_font_id) = make_base();
        objs.push(bad_font.clone());
        let bad_font_id = objs.len();
        objs.push(
            format!(
                "<< /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << /Font << /FPat {bad_font_id} 0 R >> >> /Length 0 >>\nstream\n\nendstream"
            )
            .into_bytes(),
        );
        let pat_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {good_font_id} 0 R >> /Pattern << /P1 {pat_id} 0 R >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font inside Tiling Pattern MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 3. Unembedded font inside Type3 font's `/Resources` MUST be rejected!
    {
        let (mut objs, pages_id, page_id, _) = make_base();
        objs.push(bad_font.clone());
        let bad_font_id = objs.len();
        objs.push(
            format!(
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << >> /Resources << /Font << /FT3 {bad_font_id} 0 R >> >> >>"
            )
            .into_bytes(),
        );
        let t3_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {t3_id} 0 R >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font inside Type3 /Resources MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 4. Unembedded font inside Page `/Annots` -> `/AP` -> `/N` appearance stream (and `/D` subdict) MUST be rejected!
    {
        let (mut objs, pages_id, page_id, good_font_id) = make_base();
        objs.push(bad_font);
        let bad_font_id = objs.len();
        objs.push(
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 50 20] /Resources << /Font << /FAp {bad_font_id} 0 R >> >> /Length 0 >>\nstream\n\nendstream"
            )
            .into_bytes(),
        );
        let ap_stream_id = objs.len();
        objs.push(
            format!(
                "<< /Type /Annot /Subtype /Stamp /Rect [0 0 50 20] /AP << /N << /On {ap_stream_id} 0 R >> >> >>"
            )
            .into_bytes(),
        );
        let annot_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {good_font_id} 0 R >> >> /Annots [ {annot_id} 0 R ] >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font inside Page /Annots /AP appearance MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 5. Cyclic Form XObject self-reference with valid embedded font MUST terminate cleanly & pass!
    {
        let (mut objs, pages_id, page_id, good_font_id) = make_base();
        let form_id = objs.len() + 1;
        objs.push(
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /Font << /F1 {good_font_id} 0 R >> /XObject << /Self {form_id} 0 R >> >> /Length 0 >>\nstream\n\nendstream"
            )
            .into_bytes(),
        );
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {good_font_id} 0 R >> /XObject << /Fm1 {form_id} 0 R >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let (fname, extracted) = verify_pdfa3_facturx_container(&pdf)
            .expect("cyclic Form XObject with embedded fonts must terminate via visited_objs");
        assert_eq!(fname, "factur-x.xml");
        assert_eq!(extracted, xml);
    }

    // 6. Array-form `/DecodeParms [ << /Predictor 12 >> ]` (and stacked `[ null << /Predictor 12 >> ]`) MUST be rejected!
    {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(xml).unwrap();
        let flated = enc.finish().unwrap();

        for dp_clause in [
            "/Filter [ /FlateDecode ] /DecodeParms [ << /Predictor 12 >> ]",
            "/Filter /FlateDecode /De#63odeParms [ << /Predictor 12 >> ]",
        ] {
            let (mut objs, _, _, _) = make_base();
            let mut ef = format!(
                "<< /Type /EmbeddedFile /Subtype /text#2Fxml {dp_clause} /Length {} >>\nstream\n",
                flated.len()
            )
            .into_bytes();
            ef.extend_from_slice(&flated);
            ef.extend_from_slice(b"\nendstream");
            objs[2] = ef;
            let pdf = assemble_pdf_from_objects(&objs, 1);
            let err = verify_pdfa3_facturx_container(&pdf).expect_err(&format!(
                "array-form DecodeParms with Predictor 12 ({dp_clause}) MUST be rejected"
            ));
            assert!(
                err.contains("Predictor 12"),
                "expected Predictor 12 error for {dp_clause}, got: {err}"
            );
        }

        // Array-form `/DecodeParms [ null << /Predictor 1 >> ]` on stacked filter array MUST pass!
        let mut hex_encoded = String::with_capacity(flated.len() * 2 + 1);
        for b in &flated {
            hex_encoded.push_str(&format!("{b:02X}"));
        }
        hex_encoded.push('>');
        let (mut objs, _, _, _) = make_base();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter [ /ASCIIHexDecode /FlateDecode ] /DecodeParms [ null << /Predictor 1 >> ] /Length {} >>\nstream\n",
            hex_encoded.len()
        )
        .into_bytes();
        ef.extend_from_slice(hex_encoded.as_bytes());
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let (_, extracted) = verify_pdfa3_facturx_container(&pdf)
            .expect("array-form DecodeParms with Predictor 1 must succeed");
        assert_eq!(extracted, xml);
    }
}

#[test]
fn rt3_p0_01_cross_role_visited_objs_2hop_refs_indirect_null_resources_extgstate_acroform() {
    let xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>rt3-p0-01</CrossIndustryInvoice>";

    let make_base = || -> (Vec<Vec<u8>>, usize, usize, usize, usize, usize) {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let good_font_id = 6;
        let page_id = pages_id + 1;
        (objs, pages_id, page_id, good_font_id, oi_id, xmp_id)
    };

    let bad_font =
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec();

    // 1. Cross-role visited_objs: same object used as BOTH `/Resources` AND `/Font` map MUST NOT
    //    skip auditing the unembedded font inside it!
    {
        let (mut objs, pages_id, page_id, _, _, _) = make_base();
        objs.push(bad_font.clone());
        let bad_font_id = objs.len();
        let dual_id = objs.len() + 1;
        objs.push(
            format!("<< /Font {dual_id} 0 R /FBad {bad_font_id} 0 R >>").into_bytes(),
        );
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources {dual_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("dual-role Resources+FontMap object hiding unembedded font MUST be rejected");
        assert!(
            err.contains("not embedded") || err.contains("missing /Subtype"),
            "unexpected error: {err}"
        );
    }

    // 2. Cross-role visited_objs: same object used as Annot + AppearanceDict + AppearanceEntry
    //    hiding an unembedded font MUST be rejected!
    {
        let (mut objs, pages_id, page_id, good_font_id, _, _) = make_base();
        objs.push(bad_font.clone());
        let bad_font_id = objs.len();
        let poly_id = objs.len() + 1;
        objs.push(
            format!(
                "<< /Type /Annot /Subtype /Form /AP {poly_id} 0 R /N {poly_id} 0 R /Resources << /Font << /FPoly {bad_font_id} 0 R >> >> /Length 0 >>\nstream\n\nendstream"
            )
            .into_bytes(),
        );
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {good_font_id} 0 R >> >> /Annots [ {poly_id} 0 R ] >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("poly-role Annot+AP+AppearanceEntry hiding unembedded font MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 3. 2-hop indirect reference chain (`Page /Resources -> hop1 -> hop2 -> dict`) MUST be chased
    //    (catching hidden unembedded font, rejecting non-dict target, rejecting cycle, accepting valid).
    {
        let (mut objs, pages_id, page_id, _, _, _) = make_base();
        objs.push(bad_font.clone());
        let bad_font_id = objs.len();
        objs.push(format!("<< /Font << /F2Hop {bad_font_id} 0 R >> >>").into_bytes());
        let res_dict_id = objs.len();
        objs.push(format!("{res_dict_id} 0 R").into_bytes());
        let hop1_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources {hop1_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("2-hop indirect /Resources hiding unembedded font MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }
    {
        // 2-hop indirect ref to non-dictionary (`42`) MUST fail closed!
        let (mut objs, pages_id, page_id, _, _, _) = make_base();
        objs.push(b"42".to_vec());
        let bad_target_id = objs.len();
        objs.push(format!("{bad_target_id} 0 R").into_bytes());
        let hop1_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources {hop1_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("2-hop indirect /Resources resolving to integer 42 MUST fail closed");
        assert!(err.contains("expected dictionary"), "unexpected error: {err}");
    }
    {
        // Cyclic indirect ref chain (`A -> B -> A`) MUST fail closed without infinite loop!
        let (mut objs, pages_id, page_id, _, _, _) = make_base();
        let a_id = objs.len() + 1;
        let b_id = objs.len() + 2;
        objs.push(format!("{b_id} 0 R").into_bytes());
        objs.push(format!("{a_id} 0 R").into_bytes());
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources {a_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("cyclic indirect /Resources chain MUST fail closed");
        assert!(err.contains("cyclic"), "unexpected error: {err}");
    }
    {
        // Valid 2-hop indirect /Resources -> valid embedded font MUST pass!
        let (mut objs, pages_id, page_id, good_font_id, _, _) = make_base();
        objs.push(format!("<< /Font << /F1 {good_font_id} 0 R >> >>").into_bytes());
        let res_dict_id = objs.len();
        objs.push(format!("{res_dict_id} 0 R").into_bytes());
        let hop1_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources {hop1_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let (_, extracted) = verify_pdfa3_facturx_container(&pdf)
            .expect("valid 2-hop indirect /Resources with embedded font must pass");
        assert_eq!(extracted, xml);
    }

    // 4. Indirect `null` `/Resources` on `/Page` MUST fall back to inherited `/Pages /Resources`
    //    (ISO 32000-1 §7.3.9), catching an unembedded inherited font!
    {
        let (mut objs, pages_id, page_id, _, _, _) = make_base();
        objs.push(bad_font.clone());
        let bad_font_id = objs.len();
        objs.push(b"null".to_vec());
        let null_obj_id = objs.len();
        objs.push(format!("{null_obj_id} 0 R").into_bytes());
        let hop_null_id = objs.len();
        objs[pages_id - 1] = format!(
            "<< /Type /Pages /Kids [ {page_id} 0 R ] /Count 1 /Resources << /Font << /FInh {bad_font_id} 0 R >> >> >>"
        )
        .into_bytes();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources {hop_null_id} 0 R >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("indirect null /Resources on Page MUST inherit parent /Pages /Resources");
        assert!(err.contains("not embedded"), "unexpected error: {err}");
    }

    // 5. `/ExtGState -> /SMask -> /G` recursive font audit (and `/SMask /None` passes).
    {
        let (mut objs, pages_id, page_id, good_font_id, _, _) = make_base();
        objs.push(bad_font.clone());
        let bad_font_id = objs.len();
        objs.push(
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 50 50] /Resources << /Font << /FSmask {bad_font_id} 0 R >> >> /Length 0 >>\nstream\n\nendstream"
            )
            .into_bytes(),
        );
        let g_id = objs.len();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {good_font_id} 0 R >> /ExtGState << /GS1 << /Type /ExtGState /SMask << /Type /Mask /S /Alpha /G {g_id} 0 R >> >> >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font inside /ExtGState /SMask /G MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");

        // Valid `/ExtGState << /GS1 << /SMask /None >> >>` MUST pass!
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {good_font_id} 0 R >> /ExtGState << /GS1 << /Type /ExtGState /SMask /None >> >> >> >>"
        )
        .into_bytes();
        let ok_pdf = assemble_pdf_from_objects(&objs, 1);
        verify_pdfa3_facturx_container(&ok_pdf)
            .expect("/ExtGState /SMask /None must pass");
    }

    // 6. Catalog `/AcroForm -> /DR` recursive font audit.
    {
        let (mut objs, pages_id, _page_id, good_font_id, oi_id, xmp_id) = make_base();
        objs.push(bad_font);
        let bad_font_id = objs.len();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R /AcroForm << /Fields [] /DR << /Font << /FAcro {bad_font_id} 0 R >> >> >> >>"
        )
        .into_bytes();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let err = verify_pdfa3_facturx_container(&pdf)
            .expect_err("unembedded font inside Catalog /AcroForm /DR MUST be rejected");
        assert!(err.contains("not embedded"), "unexpected error: {err}");

        // Valid `/AcroForm /DR` with embedded font MUST pass!
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R /AcroForm << /Fields [] /DR << /Font << /F1 {good_font_id} 0 R >> >> >> >>"
        )
        .into_bytes();
        let ok_pdf = assemble_pdf_from_objects(&objs, 1);
        verify_pdfa3_facturx_container(&ok_pdf)
            .expect("valid Catalog /AcroForm /DR with embedded font must pass");
    }
}

#[test]
fn rt3_p0_02_duplicate_dict_keys_and_ef_uf_f_differential_smuggling() {
    let xml_clean = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>clean</CrossIndustryInvoice>";
    let xml_evil = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>evil</CrossIndustryInvoice>";

    let make_base = || -> (Vec<Vec<u8>>, usize, usize, usize, usize, usize) {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml_clean.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml_clean);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let good_font_id = 6;
        let page_id = pages_id + 1;
        (objs, pages_id, page_id, good_font_id, oi_id, xmp_id)
    };

    // 1. Duplicate keys (literal and `#XX` hex-escaped) MUST be rejected across inspected dicts.
    // 1a. Duplicate key in Catalog (`/Type /Catalog /Ty#70e /Catalog`).
    {
        let (mut objs, pages_id, _, _, oi_id, xmp_id) = make_base();
        objs[0] = format!(
            "<< /Type /Catalog /Ty#70e /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("duplicate key in Catalog MUST be rejected");
        assert!(err.contains("duplicate PDF dictionary key"), "unexpected error: {err}");
    }

    // 1b. Duplicate key in Page (`/Resources ... /Res#6Furces ...`).
    {
        let (mut objs, pages_id, page_id, good_font_id, _, _) = make_base();
        objs[page_id - 1] = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 {good_font_id} 0 R >> >> /Res#6Furces << /Font << /F1 {good_font_id} 0 R >> >> >>"
        )
        .into_bytes();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("duplicate /Resources key in Page MUST be rejected");
        assert!(err.contains("duplicate PDF dictionary key"), "unexpected error: {err}");
    }

    // 1c. Duplicate key in Filespec (`/UF (factur-x.xml) /#55F (evil.xml)`).
    {
        let (mut objs, _, _, _, _, _) = make_base();
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /#55F (evil.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("duplicate /UF key in Filespec MUST be rejected");
        assert!(err.contains("duplicate PDF dictionary key"), "unexpected error: {err}");
    }

    // 1d. Duplicate key in `/EF` and in `/EmbeddedFile` stream dict.
    {
        let (mut objs, _, _, _, _, _) = make_base();
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /UF 3 0 R /UF 3 0 R >> >>".to_vec();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("duplicate /UF key in /EF MUST be rejected");
        assert!(err.contains("duplicate PDF dictionary key"), "unexpected error: {err}");
    }
    {
        let (mut objs, _, _, _, _, _) = make_base();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Subt#79pe /text#2Fplain /Length {} >>\nstream\n",
            xml_clean.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml_clean);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("duplicate /Subtype key in EmbeddedFile MUST be rejected");
        assert!(err.contains("duplicate PDF dictionary key"), "unexpected error: {err}");
    }

    // 1e. Duplicate key in trailer (`/Root 1 0 R /Ro#6Ft 1 0 R`).
    {
        let (objs, _, _, _, _, _) = make_base();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let tampered = replace_bytes_once(&pdf, b"/Root 1 0 R", b"/Root 1 0 R /Ro#6Ft 1 0 R");
        let err = verify_pdfa3_facturx_container(&tampered)
            .expect_err("duplicate /Root key in trailer MUST be rejected");
        assert!(err.contains("duplicate PDF dictionary key"), "unexpected error: {err}");
    }

    // 2. Differential XML smuggling: `/EF /UF` != `/EF /F` pointing to two different XML streams MUST be rejected!
    {
        let (mut objs, _, _, _, _, _) = make_base();
        let mut ef_evil = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml_evil.len()
        )
        .into_bytes();
        ef_evil.extend_from_slice(xml_evil);
        ef_evil.extend_from_slice(b"\nendstream");
        objs.push(ef_evil);
        let evil_stream_id = objs.len();
        objs[1] = format!(
            "<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /UF 3 0 R /F {evil_stream_id} 0 R >> >>"
        )
        .into_bytes();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("mismatched /EF /UF vs /EF /F streams MUST be rejected");
        assert!(err.contains("mismatched /UF"), "unexpected error: {err}");
    }

    // 3. Mismatched ASCII `/UF` vs `/F` filenames MUST be rejected!
    {
        let (mut objs, _, _, _, _, _) = make_base();
        objs[1] = b"<< /Type /Filespec /UF (factur-x.xml) /F (spoofed.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("mismatched ASCII /UF and /F filenames MUST be rejected");
        assert!(err.contains("mismatched ASCII /UF"), "unexpected error: {err}");
    }
}

#[test]
fn rt3_p1_01_signed_plus_and_malformed_predictor_params_size_prev() {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>rt3-p1-01</CrossIndustryInvoice>";
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(xml).unwrap();
    let flated = enc.finish().unwrap();

    let make_base = || -> Vec<Vec<u8>> {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter /FlateDecode /Length {} >>\nstream\n",
            flated.len()
        )
        .into_bytes();
        ef.extend_from_slice(&flated);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        objs
    };

    // 1. Signed `/Predictor +12` (direct and indirect) MUST be rejected; `/Predictor +1` MUST pass;
    //    malformed `/Predictor` (`-1`, `(12)`, `/Bad`, `12.5`) MUST fail closed!
    for (clause, expected_substr) in [
        ("/DecodeParms << /Predictor +12 >>", "Predictor 12"),
        ("/DecodeParms << /Predictor -1 >>", "malformed integer"),
        ("/DecodeParms << /Predictor (12) >>", "malformed integer"),
        ("/DecodeParms << /Predictor /Bad >>", "malformed integer"),
        ("/DecodeParms << /Predictor 12.5 >>", "malformed integer"),
    ] {
        let mut objs = make_base();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter /FlateDecode {clause} /Length {} >>\nstream\n",
            flated.len()
        )
        .into_bytes();
        ef.extend_from_slice(&flated);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err(&format!("clause {clause} MUST fail closed"));
        assert!(
            err.contains(expected_substr),
            "expected '{expected_substr}' for {clause}, got: {err}"
        );
    }

    // Valid signed `/Predictor +1` MUST pass!
    {
        let mut objs = make_base();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter /FlateDecode /DecodeParms << /Predictor +1 >> /Length {} >>\nstream\n",
            flated.len()
        )
        .into_bytes();
        ef.extend_from_slice(&flated);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (_, extracted) = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect("/Predictor +1 must pass");
        assert_eq!(extracted, xml);
    }

    // 2. `/Params /Size`: signed `+N`, indirect `+N`, and malformed (`-1`, `(bad)`, `1.5`) MUST all enforce strictly!
    for (params_clause, expected_substr) in [
        ("/Params << /Size +999999999 >>", "exceeds maximum allowed size"),
        ("/Params << /Size +5 >>", "does not match /Params /Size 5"),
        ("/Params << /Size -1 >>", "malformed integer"),
        ("/Params << /Size (bad) >>", "malformed integer"),
        ("/Params << /Size 1.5 >>", "malformed integer"),
    ] {
        let mut objs = make_base();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter /FlateDecode {params_clause} /Length {} >>\nstream\n",
            flated.len()
        )
        .into_bytes();
        ef.extend_from_slice(&flated);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err(&format!("params {params_clause} MUST fail"));
        assert!(
            err.contains(expected_substr),
            "expected '{expected_substr}' for {params_clause}, got: {err}"
        );
    }
    // Indirect `/Params /Size` ref resolving to `+5` MUST fail size cross-check!
    {
        let mut objs = make_base();
        objs.push(b"+5".to_vec());
        let size_obj = objs.len();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Filter /FlateDecode /Params << /Size {size_obj} 0 R >> /Length {} >>\nstream\n",
            flated.len()
        )
        .into_bytes();
        ef.extend_from_slice(&flated);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("indirect /Params /Size +5 MUST mismatch and fail");
        assert!(err.contains("does not match /Params /Size 5"), "unexpected error: {err}");
    }

    // 3. Trailer `/Prev`: malformed `/Prev -5` or `/Prev (bad)` MUST fail closed, while valid
    //    incremental update `/Prev +<offset>` MUST follow the `/Prev` chain and pass!
    {
        let objs = make_base();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        for bad_prev in ["/Prev -5", "/Prev (bad)", "/Prev 12.5"] {
            let replacement = format!("/Root 1 0 R {bad_prev}");
            let tampered = replace_bytes_once(&pdf, b"/Root 1 0 R", replacement.as_bytes());
            let err = verify_pdfa3_facturx_container(&tampered)
                .expect_err(&format!("malformed trailer {bad_prev} MUST fail closed"));
            assert!(err.contains("malformed integer"), "unexpected error for {bad_prev}: {err}");
        }
    }
    {
        let objs = make_base();
        let mut rev1 = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut offs = Vec::new();
        for (idx, body) in objs.iter().enumerate() {
            offs.push(rev1.len());
            rev1.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
            rev1.extend_from_slice(body);
            rev1.extend_from_slice(b"\nendobj\n");
        }
        let rev1_xref = rev1.len();
        rev1.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for off in &offs {
            rev1.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        rev1.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{rev1_xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        // Append rev2 overriding obj 3 with uncompressed v2 XML and `/Prev +<rev1_xref>`!
        let xml_v2 = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>prev-plus</CrossIndustryInvoice>";
        let rev2_obj3 = rev1.len();
        rev1.extend_from_slice(
            format!(
                "3 0 obj\n<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
                xml_v2.len()
            )
            .as_bytes(),
        );
        rev1.extend_from_slice(xml_v2);
        rev1.extend_from_slice(b"\nendstream\nendobj\n");
        let rev2_xref = rev1.len();
        rev1.extend_from_slice(
            format!(
                "xref\n3 1\n{rev2_obj3:010} 00000 n \ntrailer\n<< /Size {} /Root 1 0 R /Prev +{rev1_xref} >>\nstartxref\n+{rev2_xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        let (_, extracted) = verify_pdfa3_facturx_container(&rev1)
            .expect("incremental update with signed +Prev and +startxref must pass");
        assert_eq!(extracted, xml_v2);
    }
}

#[test]
fn rt3_p1_02_names_tree_strict_encrypt_ext_stream_no_early_return_array_name_hex_ctrl() {
    let xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>rt3-p1-02</CrossIndustryInvoice>";
    let xml2 = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>duplicate-xml</CrossIndustryInvoice>";

    let make_base = || -> (Vec<Vec<u8>>, usize, usize, usize, usize, usize) {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let good_font_id = 6;
        let page_id = pages_id + 1;
        (objs, pages_id, page_id, good_font_id, oi_id, xmp_id)
    };

    // 1. Strict `/Names /EmbeddedFiles` leaf array parsing: missing key, PDF Name key, odd element count.
    for bad_names in [
        "[ 2 0 R ]",
        "[ /factur-x.xml 2 0 R ]",
        "[ (factur-x.xml) 2 0 R (dangling.xml) ]",
        "[ 123 2 0 R ]",
    ] {
        let (mut objs, pages_id, _, _, oi_id, xmp_id) = make_base();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names {bad_names} >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err(&format!("malformed /Names array {bad_names} MUST fail closed"));
    }

    // Valid indirect string key in `/Names` leaf array MUST resolve and pass; mismatched indirect key MUST fail!
    {
        let (mut objs, pages_id, _, _, oi_id, xmp_id) = make_base();
        objs.push(b"(factur-x.xml)".to_vec());
        let key_obj = objs.len();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ {key_obj} 0 R 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let (_, extracted) = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect("valid indirect string key in /Names /EmbeddedFiles must pass");
        assert_eq!(extracted, xml);

        objs[key_obj - 1] = b"(other.xml)".to_vec();
        verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("mismatched indirect string key in /Names /EmbeddedFiles MUST fail");
    }

    // 2. Trailer `/Encrypt` ban.
    {
        let (objs, _, _, _, _, _) = make_base();
        let pdf = assemble_pdf_from_objects(&objs, 1);
        let tampered = replace_bytes_once(
            &pdf,
            b"/Root 1 0 R",
            b"/Root 1 0 R /Encrypt << /Filter /Standard /V 2 >>",
        );
        let err = verify_pdfa3_facturx_container(&tampered)
            .expect_err("non-null trailer /Encrypt MUST be rejected");
        assert!(err.contains("/Encrypt"), "unexpected error: {err}");
    }

    // 3. External stream keys `/F`, `/FFilter`, `/FDecodeParms` ban.
    for ext_clause in [
        "/F (external.xml)",
        "/FFilter /FlateDecode",
        "/FDecodeParms << >>",
    ] {
        let (mut objs, _, _, _, _, _) = make_base();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml {ext_clause} /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err(&format!("external stream key {ext_clause} MUST be rejected"));
        assert!(err.contains("external stream key"), "unexpected error: {err}");
    }

    // 4. No early-return on first matching XML:
    // 4a. Second XML filespec in BOTH /AF and /Names matching factur-x.xml -> MUST be rejected!
    {
        let (mut objs, pages_id, _, _, oi_id, xmp_id) = make_base();
        let mut ef2 = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml2.len()
        )
        .into_bytes();
        ef2.extend_from_slice(xml2);
        ef2.extend_from_slice(b"\nendstream");
        objs.push(ef2);
        let ef2_id = objs.len();
        objs.push(
            format!(
                "<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F {ef2_id} 0 R /UF {ef2_id} 0 R >> >>"
            )
            .into_bytes(),
        );
        let fs2_id = objs.len();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R {fs2_id} 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R (factur-x.xml) {fs2_id} 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("duplicate matching XML filespecs MUST be rejected");
    }

    // 4b. Valid first XML followed by second unlinked XML in `/AF` ONLY -> MUST be rejected!
    {
        let (mut objs, pages_id, _, _, oi_id, xmp_id) = make_base();
        objs.push(
            b"<< /Type /Filespec /F (smuggled.xml) /UF (smuggled.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>"
                .to_vec(),
        );
        let fs2_id = objs.len();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R {fs2_id} 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("second unlinked XML in /AF after valid first XML MUST be rejected");
        assert!(err.contains("not linked"), "unexpected error: {err}");
    }

    // 4c. Valid first XML followed by companion `readme.txt` with invalid `/AFRelationship /Bogus` -> MUST be rejected!
    {
        let (mut objs, pages_id, _, _, oi_id, xmp_id) = make_base();
        let txt = b"hello";
        let mut ef_txt = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fplain /Length {} >>\nstream\n",
            txt.len()
        )
        .into_bytes();
        ef_txt.extend_from_slice(txt);
        ef_txt.extend_from_slice(b"\nendstream");
        objs.push(ef_txt);
        let ef_txt_id = objs.len();
        objs.push(
            format!(
                "<< /Type /Filespec /F (readme.txt) /UF (readme.txt) /AFRelationship /Bogus /EF << /F {ef_txt_id} 0 R /UF {ef_txt_id} 0 R >> >>"
            )
            .into_bytes(),
        );
        let fs_txt_id = objs.len();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R {fs_txt_id} 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R (readme.txt) {fs_txt_id} 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("invalid /AFRelationship on second companion attachment MUST be rejected");
        assert!(err.contains("AFRelationship"), "unexpected error: {err}");
    }

    // 5. Array PDF Name token scanner: `/AF [ /Foo2 0 R ]` MUST NOT parse `2 0 R` from inside `/Foo2`!
    {
        let (mut objs, pages_id, _, _, oi_id, xmp_id) = make_base();
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ /Foo2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        let err = verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("PDF Name /Foo2 followed by `0 R` in /AF MUST NOT be misparsed as ref 2 0 R");
        assert!(err.contains("/AF"), "unexpected error: {err}");
    }

    // 6. `decode_pdf_name_bytes` rejects `#+5` (non-hex escape accepted by Rust's `from_str_radix`).
    {
        let (mut objs, _, _, _, _, _) = make_base();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#+5xml /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        verify_pdfa3_facturx_container(&assemble_pdf_from_objects(&objs, 1))
            .expect_err("invalid PDF Name hex escape `#+5` MUST be rejected");
    }

    // 7. `set_pdfa3_attachment` rejects ASCII control characters (`< 0x20` or `0x7F`) in filename.
    for bad_fname in ["factur\nx.xml", "factur\rx.xml", "factur\0x.xml", "factur\tx.xml", "factur\x7fx.xml"] {
        let mut doc = PdfDocument::new(PageSize::A4, DocumentMeta::new("Test", "Footer"));
        let res = doc.set_pdfa3_attachment(PdfA3Attachment::facturx_en16931(
            bad_fname,
            xml.to_vec(),
        ));
        assert!(
            matches!(res, Err(PdfError::InvalidInput(_))),
            "filename {bad_fname:?} with ASCII control char MUST return Err(PdfError::InvalidInput), got {res:?}"
        );
    }
}

#[test]
fn rt3_p1_03_xmp_strict_unescape_rdf_about_and_expanded_dup_attrs() {
    let xml = b"<?xml version=\"1.0\"?><CrossIndustryInvoice>rt3-p1-03</CrossIndustryInvoice>";

    let build_with_xmp = |xmp: &[u8]| -> Vec<u8> {
        let mut objs: Vec<Vec<u8>> = vec![Vec::new(); 3];
        objs[1] = b"<< /Type /Filespec /F (factur-x.xml) /UF (factur-x.xml) /AFRelationship /Alternative /EF << /F 3 0 R /UF 3 0 R >> >>".to_vec();
        let mut ef = format!(
            "<< /Type /EmbeddedFile /Subtype /text#2Fxml /Length {} >>\nstream\n",
            xml.len()
        )
        .into_bytes();
        ef.extend_from_slice(xml);
        ef.extend_from_slice(b"\nendstream");
        objs[2] = ef;
        let (pages_id, oi_id, xmp_id) = append_synthetic_pdfa3_scaffolding(&mut objs, "factur-x.xml");
        let mut xmp_obj = format!(
            "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
            xmp.len()
        )
        .into_bytes();
        xmp_obj.extend_from_slice(xmp);
        xmp_obj.extend_from_slice(b"\nendstream");
        objs[xmp_id - 1] = xmp_obj;
        objs[0] = format!(
            "<< /Type /Catalog /Pages {pages_id} 0 R /AF [ 2 0 R ] /Names << /EmbeddedFiles << /Names [ (factur-x.xml) 2 0 R ] >> >> /OutputIntents [ {oi_id} 0 R ] /Metadata {xmp_id} 0 R >>"
        )
        .into_bytes();
        assemble_pdf_from_objects(&objs, 1)
    };

    // 1. Strict `xml_unescape` rejections: bare &, unknown entity, uppercase #X, illegal XML 1.0 char refs.
    let bad_xmp_cases: &[(&str, &str)] = &[
        (
            "bare &",
            r#"<dc:title>A & B</dc:title>"#,
        ),
        (
            "unknown named entity",
            r#"<dc:title>&nbsp;</dc:title>"#,
        ),
        (
            "uppercase #X hex ref",
            r#"<dc:title>&#X41;</dc:title>"#,
        ),
        (
            "XML 1.0 NUL char ref",
            r#"<dc:title>&#x00;</dc:title>"#,
        ),
        (
            "XML 1.0 control char ref 0x0B",
            r#"<dc:title>&#x0B;</dc:title>"#,
        ),
        (
            "XML 1.0 surrogate char ref",
            r#"<dc:title>&#xD800;</dc:title>"#,
        ),
        (
            "XML 1.0 noncharacter FFFE",
            r#"<dc:title>&#xFFFE;</dc:title>"#,
        ),
        (
            "XML 1.0 noncharacter FFFF",
            r#"<dc:title>&#xFFFF;</dc:title>"#,
        ),
        (
            "signed + in decimal char ref",
            r#"<dc:title>&#+65;</dc:title>"#,
        ),
    ];

    for &(label, bad_snippet) in bad_xmp_cases {
        let xmp = format!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:dc="http://purl.org/dc/elements/1.1/"
        xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
        xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#"
        pdfaid:part="3" pdfaid:conformance="B" fx:DocumentFileName="factur-x.xml">
      {bad_snippet}
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#
        );
        verify_pdfa3_facturx_container(&build_with_xmp(xmp.as_bytes()))
            .expect_err(&format!("XMP with {label} MUST be rejected"));
    }

    // Valid lowercase hex & decimal XML 1.0 char refs (`&#x33;` == '3', `&#66;` == 'B') MUST pass!
    let valid_charref_xmp = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
        xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#">
      <pdfaid:part>&#x33;</pdfaid:part>
      <pdfaid:conformance>&#66;</pdfaid:conformance>
      <fx:DocumentFileName>factur-x.xml</fx:DocumentFileName>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let (_, extracted) = verify_pdfa3_facturx_container(&build_with_xmp(valid_charref_xmp))
        .expect("valid lowercase hex/decimal XML 1.0 char refs must pass");
    assert_eq!(extracted, xml);

    // 2. Document-level `<rdf:Description>` MUST explicitly carry `rdf:about=""` and reject `rdf:ID`/`rdf:nodeID`.
    let missing_about = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description
        xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
        xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#"
        pdfaid:part="3" pdfaid:conformance="B" fx:DocumentFileName="factur-x.xml"/>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    verify_pdfa3_facturx_container(&build_with_xmp(missing_about))
        .expect_err("document-level <rdf:Description> omitting rdf:about=\"\" MUST be rejected");

    for forbidden_attr in [r#"rdf:ID="doc1""#, r#"rdf:nodeID="blank1""#] {
        let xmp = format!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about="" {forbidden_attr}
        xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
        xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#"
        pdfaid:part="3" pdfaid:conformance="B" fx:DocumentFileName="factur-x.xml"/>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#
        );
        let err = verify_pdfa3_facturx_container(&build_with_xmp(xmp.as_bytes()))
            .expect_err(&format!("document-level <rdf:Description> with {forbidden_attr} MUST be rejected"));
        assert!(err.contains("rdf:ID"), "unexpected error: {err}");
    }

    // 3. Duplicate expanded XML attribute names via two prefixes bound to same URI (XML Namespaces 1.0 §6.3).
    let dup_expanded = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:a="http://www.aiim.org/pdfa/ns/id/"
        xmlns:b="http://www.aiim.org/pdfa/ns/id/"
        xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#"
        a:part="3" b:part="3" a:conformance="B" fx:DocumentFileName="factur-x.xml"/>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let err = verify_pdfa3_facturx_container(&build_with_xmp(dup_expanded))
        .expect_err("duplicate expanded XML attributes via distinct prefixes MUST be rejected");
    assert!(err.contains("duplicate expanded XML attribute"), "unexpected error: {err}");
}
