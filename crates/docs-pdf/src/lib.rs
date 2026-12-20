//! Pure-Rust printable PDF 1.7 and hybrid PDF/A-3b document engine for BOMCAD.
//!
//! Provides:
//! - [`pdf_writer`]: Pure-Rust multi-page PDF 1.7 writer with Flate-compressed streams,
//!   exact `xref` byte offsets, embedded SIL OFL 1.1 TrueType Liberation Sans / Mono typography
//!   with WinAnsi encoding and `/ToUnicode` CMaps, structured auto-paginating tables with
//!   right-aligned tabular numeric columns, `Page X of Y` footers, ISO/IEC 15417 Code128B
//!   barcodes of document numbers, EPC SEPA payment codes, PDF/A-3b hybrid XML embedding
//!   (`/AFRelationship /Alternative`, `/OutputIntents`, sRGB ICC, XMP `pdfaid` + `fx` metadata),
//!   and strict PDF/A-3b container verification ([`verify_pdfa3_facturx_container`],
//!   [`extract_embedded_xml`]).
//! - [`po_doc::render_purchase_order_pdf`]: Purchase Order PDF.
//! - [`packing_slip::render_packing_slip_pdf`]: Shipment Packing Slip PDF.
//! - [`commercial_invoice::render_commercial_invoice_pdf`]: International Customs Commercial Invoice PDF.
//! - [`coc::render_coc_pdf`]: Honest Serialized Certificate of Conformance with [`coc::validate_coc_doc`].
//! - [`hybrid_invoice::render_hybrid_facturx_pdf`]: Human-readable A4 invoice + embedded EN 16931 CII XML PDF/A-3b hybrid.
//! - [`traveler::render_shop_floor_traveler_pdf`]: Shop-floor production traveler PDF.
//! - [`quote::render_quote_pdf`]: White-label Service Estimate & Mutually Exclusive Qty-Break Matrix Quote PDF.
//! - [`voucher_check::render_voucher_check_pdf`]: 3-Part US Letter Laser Voucher Check PDF.
//! - [`bank_recon::render_bank_recon_pdf`]: CPA Bank Reconciliation Report PDF.
//! - [`as9102_fai::render_as9102_fai_pdf`]: AS9102 First Article Inspection (Forms 1, 2, 3) PDF.
//! - [`sales_order_ack::render_sales_order_ack_pdf`]: Sales Order Acknowledgement PDF.
//! - [`eco_packet::render_eco_release_packet_pdf`]: Formal ECO / ECN Release Package PDF.
//! - [`quality_reports::render_ncr_report_pdf`] & [`quality_reports::render_capa_8d_pdf`]:
//!   NCR / MRB Disposition Report & 8D CAPA Report PDFs.
//! - [`merger::merge_pdf_bytes`]: Pure-Rust multi-PDF packet merger.

pub mod as9102_fai;
pub mod bank_recon;
pub mod coc;
pub mod commercial_invoice;
pub mod eco_packet;
pub mod hybrid_invoice;
pub mod merger;
pub mod packing_slip;
#[cfg(test)]
mod page_text;
pub mod pdf_writer;
pub mod po_doc;
pub mod quality_reports;
pub mod quote;
pub mod sales_order_ack;
pub mod traveler;
mod ttf;
pub mod voucher_check;
#[cfg(test)]
mod print_tests;

use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use bomcad_erp_core::{Currency, Money};

pub use as9102_fai::{
    render_as9102_fai_pdf, As9102Characteristic, As9102FaiDoc, As9102Form1, As9102Form2,
    As9102FunctionalTestRecord, As9102MaterialRecord, As9102SpecialProcessRecord,
    As9102SubAssembly,
};
pub use bank_recon::{render_bank_recon_pdf, BankReconPdfDoc, ReconLineItem};
pub use coc::{
    render_coc_pdf, resolved_quality_standard_badge, validate_coc_doc, AsBuiltComponentLot,
    CertificateOfConformanceData, QaSignOff,
};
pub use commercial_invoice::{
    render_commercial_invoice_pdf, CommercialInvoiceData, CommercialInvoiceLine, CustomsParty,
    Incoterm,
};
pub use eco_packet::{
    EcoApprovalSignoff, EcoBomDeltaLine, EcoChecklistEntry, EcoCostImpact, EcoImpactSummary,
    EcoImpactedOrder, EcoReleasePacketDoc, EcoRoutingDeltaLine, EcoScheduleImpact,
    render_eco_release_packet_pdf,
};
pub use hybrid_invoice::{
    render_hybrid_facturx_pdf, HybridInvoiceOptions, SellerBankDetails,
};
pub use merger::merge_pdf_bytes;
pub use packing_slip::{
    render_packing_slip_pdf, HandlingUnit, PackingSlipData, PackingSlipLine,
};
pub use pdf_writer::{
    encode_code128b, extract_embedded_xml, verify_pdfa3_facturx_container, Align, BadgeStyle,
    CellContent, Color, DocumentMeta, Font, PageSize, PdfA3Attachment, PdfDocument,
    SepaTransferCode, TableColumn, TableRow, MAX_EMBEDDED_XML_BYTES, TEAL_ACCENT,
};
pub use po_doc::{
    render_purchase_order_pdf, render_purchase_order_pdf_with_meta, PoLineExtraMeta,
    PurchaseOrderDocContext,
};
pub use quality_reports::{
    render_capa_8d_pdf, render_ncr_report_pdf, Capa8dReportPdfDoc, NcrReportPdfDoc,
};
pub use quote::{
    render_quote_pdf, QtyBreakTier, QuoteKind, QuoteLineItem, QuotePdfDoc, QuotePricing,
};
pub use sales_order_ack::{
    render_sales_order_ack_pdf, AckStatus, SalesOrderAckDoc, SalesOrderAckLine, ShipmentHold,
};
pub use traveler::{render_shop_floor_traveler_pdf, PartDimensionsMm, TravelerContext};
pub use voucher_check::{
    amount_to_check_words, render_voucher_check_batch_pdf, render_voucher_check_pdf,
    render_voucher_check_pdf_with_options, CheckStubLine, MicrLine, VoucherCheckDoc,
    VoucherCheckRenderOptions,
};

/// Errors produced during PDF generation or embedded XML extraction.
#[derive(Debug, Error)]
pub enum PdfError {
    #[error("invalid document input: {0}")]
    InvalidInput(String),

    #[error("barcode encoding error: {0}")]
    Barcode(String),

    #[error("QR encoding error: {0}")]
    Qr(String),

    #[error("PDF compression/decompression error: {0}")]
    Compression(String),

    #[error("PDF parse error: {0}")]
    Parse(String),

    #[error("embedded XML not found in PDF: {0}")]
    EmbeddedXmlNotFound(String),
}

pub type PdfResult<T> = Result<T, PdfError>;

/// Reusable postal / business party block shared across POs, packing slips, CoCs, and travelers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyAddress {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
    pub street: String,
    pub city: String,
    #[serde(default)]
    pub state: String,
    pub postal_code: String,
    pub country_iso2: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
}

impl PartyAddress {
    /// Returns formatted display lines suitable for rendering in a two-column PDF address card.
    ///
    /// Omits empty street/locality components so partially populated records never print `", US"`
    /// or orphan commas.
    pub fn display_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        let name = self.name.trim();
        if !name.is_empty() {
            out.push(name.to_string());
        }
        if let Some(attn) = &self.attention
            && !attn.trim().is_empty()
        {
            out.push(format!("Attn: {}", attn.trim()));
        }
        let street = self.street.trim();
        if !street.is_empty() {
            out.push(street.to_string());
        }

        let city = self.city.trim();
        let state = self.state.trim();
        let postal = self.postal_code.trim();
        let country = self.country_iso2.trim();
        let has_location = !city.is_empty() || !state.is_empty() || !postal.is_empty();

        if has_location {
            let city_line = if !state.is_empty() {
                let mut line = String::new();
                if !city.is_empty() {
                    line.push_str(city);
                    line.push_str(", ");
                }
                line.push_str(state);
                if !postal.is_empty() {
                    line.push(' ');
                    line.push_str(postal);
                }
                if !country.is_empty() {
                    line.push_str(&format!(" ({country})"));
                }
                line
            } else {
                let mut locality = String::new();
                if !postal.is_empty() {
                    locality.push_str(postal);
                }
                if !city.is_empty() {
                    if !locality.is_empty() {
                        locality.push(' ');
                    }
                    locality.push_str(city);
                }
                if !country.is_empty() {
                    format!("{locality}, {country}")
                } else {
                    locality
                }
            };
            if !city_line.trim().is_empty() {
                out.push(city_line);
            }
        }

        if let Some(tax) = &self.tax_id
            && !tax.trim().is_empty()
        {
            out.push(format!("Tax ID: {}", tax.trim()));
        }
        if let Some(phone) = &self.phone
            && !phone.trim().is_empty()
        {
            out.push(format!("Tel: {}", phone.trim()));
        }
        if let Some(email) = &self.email
            && !email.trim().is_empty()
        {
            out.push(email.trim().to_string());
        }
        out
    }
}

/// Rounds a `Decimal` using half-away-from-zero (standard EN 16931 / tax rounding) to `dp` decimal places.
pub(crate) fn round_tax(value: Decimal, dp: u32) -> Decimal {
    let mut rounded = value.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero);
    rounded.rescale(dp);
    rounded
}

/// Formats a fixed-point `Decimal` monetary value with thousands separators and exact ISO-4217 minor units.
pub fn format_amount(amount: Decimal, currency: Currency) -> String {
    let dp = currency.minor_units();
    let rounded = amount.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    format_decimal_grouped(rounded, dp as usize)
}

/// Formats a unit price with adaptive precision: at least `currency.minor_units()` and up to 6
/// significant fractional digits when `amount` has sub-minor-unit precision, so sub-cent industrial
/// fastener/wire unit prices never print as `0.00` and `qty * displayed_unit_price` reconciles.
pub fn format_unit_price(amount: Decimal, currency: Currency) -> String {
    let min_dp = currency.minor_units();
    let max_dp = min_dp.max(6);
    let rounded = amount
        .round_dp_with_strategy(max_dp, RoundingStrategy::MidpointNearestEven)
        .normalize();
    let dp = rounded.scale().clamp(min_dp, max_dp);
    format_decimal_grouped(rounded, dp as usize)
}

pub fn payment_terms_label(days: impl Into<i64>) -> String {
    let days = days.into();
    if days <= 0 {
        "Due on receipt".to_owned()
    } else {
        format!("Net {days}")
    }
}

/// Formats `Money` as `1,234.56 EUR`.
pub(crate) fn format_money(money: Money) -> String {
    format!("{} {}", format_amount(money.amount, money.currency), money.currency)
}

/// Formats a `Decimal` with fixed decimal places and comma thousands grouping.
pub(crate) fn format_decimal_grouped(val: Decimal, dp: usize) -> String {
    let rounded = val.round_dp_with_strategy(dp as u32, RoundingStrategy::MidpointNearestEven);
    let neg = rounded.is_sign_negative() && !rounded.is_zero();
    let abs = rounded.abs();
    let raw = format!("{abs:.dp$}");
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (raw.as_str(), None),
    };
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3 + 4);
    if neg {
        grouped.push('-');
    }
    let bytes = int_part.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(b as char);
    }
    if let Some(frac) = frac_part {
        grouped.push('.');
        grouped.push_str(frac);
    }
    grouped
}

/// Formats a clean engineering quantity (trimming unnecessary trailing zeros while keeping scale readable).
pub(crate) fn format_qty(val: Decimal) -> String {
    let norm = val.normalize();
    norm.to_string()
}

pub(crate) fn format_measurement(value: Decimal) -> String {
    format_fixed(value, value.normalize().scale().max(3))
}

/// Formats a fixed-precision engineering measurement (e.g. mm or kg).
pub(crate) fn format_fixed(val: Decimal, dp: u32) -> String {
    let rounded = val.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    format!("{rounded:.prec$}", prec = dp as usize)
}

#[cfg(test)]
mod w1_1d_tests {
    #[test]
    fn immediate_terms_are_explicit_on_the_customer_copy() {
        assert_eq!(super::payment_terms_label(0_u16), "Due on receipt");
        assert_eq!(super::payment_terms_label(15_u16), "Net 15");
    }

    use std::collections::BTreeMap;
    use std::io::Read;

    use bomcad_erp_core::{
        CompanyBranding, CompanyCode, Currency, LotId, Money, PartId, PlantId, Qty, Revision,
        SerialNo, Unit, VendorId,
    };
    use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
    use bomcad_quality::{
        Capa, Capa8dDisciplines, CapaId, CapaStatus, CorrectiveAction, Disposition,
        DispositionDecision, EffectivenessVerification, Ncr, NcrId, NcrSeverity, NcrStatus,
    };
    use chrono::{DateTime, NaiveDate, Utc};
    use flate2::read::ZlibDecoder;
    use rust_decimal::Decimal;

    use crate::{
        AckStatus, BankReconPdfDoc, Capa8dReportPdfDoc, CheckStubLine, EcoApprovalSignoff,
        EcoBomDeltaLine, EcoChecklistEntry, EcoCostImpact, EcoImpactSummary, EcoReleasePacketDoc,
        EcoRoutingDeltaLine, EcoScheduleImpact, MicrLine, NcrReportPdfDoc, PartyAddress,
        PoLineExtraMeta, PurchaseOrderDocContext, ReconLineItem, SalesOrderAckDoc,
        SalesOrderAckLine, VoucherCheckDoc, VoucherCheckRenderOptions, format_decimal_grouped,
        render_bank_recon_pdf, render_capa_8d_pdf, render_eco_release_packet_pdf,
        render_ncr_report_pdf, render_purchase_order_pdf_with_meta, render_sales_order_ack_pdf,
        render_voucher_check_batch_pdf, render_voucher_check_pdf_with_options,
    };

    fn d(s: &str) -> Decimal {
        s.parse().expect("valid decimal")
    }

    fn nd(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    fn extract_pdf_streams(pdf: &[u8]) -> (usize, String) {
        assert!(
            pdf.starts_with(b"%PDF-1.7") || pdf.starts_with(b"%PDF-1.4"),
            "valid PDF header"
        );
        let raw = String::from_utf8_lossy(pdf);
        assert!(raw.contains("%%EOF"), "valid PDF trailer");
        let mut page_count = 0usize;
        if let Some(pos) = raw.find("/Type /Pages") {
            let slice = &raw[pos..];
            if let Some(cpos) = slice.find("/Count ") {
                let digits: String = slice[cpos + 7..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                page_count = digits.parse().unwrap_or(0);
            }
        }
        let mut text = String::new();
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
            let mut dec = ZlibDecoder::new(chunk);
            let mut buf = Vec::new();
            if dec.read_to_end(&mut buf).is_ok() {
                text.push_str(&String::from_utf8_lossy(&buf));
            } else {
                text.push_str(&String::from_utf8_lossy(chunk));
            }
            text.push('\n');
            pos = data_start + end_rel + 9;
        }
        (page_count, text)
    }

    fn assert_clean_production_pdf(pdf: &[u8], label: &str) -> (usize, String) {
        let (pages, text) = extract_pdf_streams(pdf);
        assert!(pages >= 1, "{label}: expected >= 1 page");
        assert!(!text.contains("-$0.00"), "{label}: found -$0.00");
        assert!(!text.contains("\\($0.00\\)"), "{label}: found ($0.00)");
        assert!(!text.contains(", US"), "{label}: found orphan ', US'");
        assert!(!text.contains("local-owner"), "{label}: found 'local-owner'");
        assert!(
            !text.contains("Dollars 00/100 DOLLARS") && !text.contains("Dollars  DOLLARS"),
            "{label}: found double Dollars"
        );
        (pages, text)
    }

    #[test]
    fn party_address_omits_orphan_comma_us_and_formats_negative_zero_cleanly() {
        let bare = PartyAddress {
            name: "Prairie Grain Co-op".into(),
            attention: None,
            street: String::new(),
            city: String::new(),
            state: String::new(),
            postal_code: String::new(),
            country_iso2: "US".into(),
            tax_id: None,
            email: Some("billing@prairie.example".into()),
            phone: None,
        };
        let lines = bare.display_lines();
        assert_eq!(lines, vec!["Prairie Grain Co-op", "billing@prairie.example"]);
        assert!(!lines.iter().any(|l| l.contains(", US")));

        let full_us = PartyAddress {
            name: "Voss Family Farms".into(),
            attention: Some("AP Dept".into()),
            street: "412 County Rd 14".into(),
            city: "Boone".into(),
            state: "IA".into(),
            postal_code: "50036".into(),
            country_iso2: "US".into(),
            tax_id: None,
            email: None,
            phone: None,
        };
        assert!(full_us
            .display_lines()
            .iter()
            .any(|l| l == "Boone, IA 50036 (US)"));

        assert_eq!(format_decimal_grouped(d("-0.0001"), 2), "0.00");
    }

    #[test]
    fn bank_recon_pdf_unreconciled_banner_full_period_and_payee_names() {
        let doc = BankReconPdfDoc {
            report_id: "RECON-1100-2025".into(),
            branding: CompanyBranding::minimal("Voss Family Farms LLC"),
            account_code: "1100".into(),
            account_name: "Farm Operating Checking".into(),
            statement_period_start: Some(nd(2025, 1, 1)),
            statement_period_end: nd(2025, 12, 31),
            currency: Currency::USD,
            statement_on_file: true,
            statement_beginning_balance: d("45000.00"),
            statement_ending_balance: d("52000.00"),
            cleared_deposits: vec![ReconLineItem {
                date: nd(2025, 10, 14),
                reference: "DEP-104".into(),
                payee_or_description: "Boone County Grain Elevator".into(),
                amount: d("18500.00"),
                check_number: None,
            }],
            cleared_payments: vec![ReconLineItem {
                date: nd(2025, 4, 12),
                reference: "CHK-2011".into(),
                payee_or_description: "Heartland Farmers Co-op".into(),
                amount: d("-10500.00"),
                check_number: Some("2011".into()),
            }],
            uncleared_items: vec![ReconLineItem {
                date: nd(2025, 12, 29),
                reference: "CHK-2099".into(),
                payee_or_description: "Van Wall Equipment".into(),
                amount: d("-1250.00"),
                check_number: Some("2099".into()),
            }],
            register_balance: d("51750.00"),
            prepared_by: Some("Hannah Voss".into()),
            reviewed_by: None,
            reconciled_date: None,
            notes: vec!["No bank statement imported for this period.".into()],
            has_open_exceptions: false,
            page_size_a4: false,
        };
        let bytes = render_bank_recon_pdf(&doc).expect("render bank recon");
        let (_, text) = assert_clean_production_pdf(&bytes, "bank_recon_unreconciled");
        assert!(text.contains("UNRECONCILED"), "must stamp UNRECONCILED");
        assert!(
            text.contains("2025-01-01 to 2025-12-31"),
            "full period must not truncate"
        );
        assert!(text.contains("Heartland Farmers Co-op"));
        assert!(text.contains("Van Wall Equipment"));
    }

    #[test]
    fn voucher_check_preprinted_blank_and_batch_modes_are_clean() {
        let mut acct_names = BTreeMap::new();
        acct_names.insert("6170".to_string(), "Fertilizers & Lime".to_string());
        let opts = VoucherCheckRenderOptions {
            offset_x_mm: 1.5,
            offset_y_mm: -1.0,
            bank_address_lines: vec!["100 Main St, Boone, IA 50036".into()],
            account_names: acct_names,
        };
        let mut check1 = VoucherCheckDoc {
            check_number: "2045".into(),
            date: nd(2026, 4, 15),
            branding: CompanyBranding::minimal("Voss Family Farms LLC"),
            bank_name: Some("Heartland State Bank".into()),
            bank_account_label: Some("1100 Farm Checking".into()),
            payee_name: "Heartland Farmers Co-op".into(),
            payee_address_lines: vec![
                "800 Co-op Way".into(),
                "Boone, IA 50036".into(),
            ],
            amount: d("24274.00"),
            currency: Currency::USD,
            memo: "Spring Anhydrous Ammonia".into(),
            stub_lines: vec![CheckStubLine {
                reference: "BILL-440".into(),
                date: Some(nd(2026, 4, 10)),
                account_code: Some("6170".into()),
                description: "Anhydrous Ammonia & Starter Fertilizer".into(),
                class_or_enterprise: Some("Row Crops — Corn".into()),
                amount: d("24274.00"),
            }],
            micr: Some(MicrLine {
                routing_number: "073902145".into(),
                account_number: "884019283".into(),
                check_number: None,
            }),
            draw_form_guides: true,
            is_copy: false,
            is_void: false,
        };

        let blank_pdf =
            render_voucher_check_pdf_with_options(&check1, &opts).expect("blank stock check");
        let (_, blank_text) = assert_clean_production_pdf(&blank_pdf, "voucher_check_blank");
        assert!(blank_text.contains("04/15/2026"), "US date MM/DD/YYYY");
        assert!(blank_text.contains("100 Main St, Boone, IA 50036"));
        assert!(blank_text.contains("6170 Fertilizers"));
        assert!(blank_text.contains("Row Crops"));
        assert!(
            !blank_text.contains("C2045C   A073902145A"),
            "fake Courier MICR must be deleted"
        );
        assert_eq!(
            blank_text.matches("DOLLARS").count(),
            0,
            "no duplicate uppercase DOLLARS suffix"
        );

        // Pre-printed check stock mode
        check1.draw_form_guides = false;
        let preprinted_pdf =
            render_voucher_check_pdf_with_options(&check1, &opts).expect("preprinted check");
        let (_, pre_text) = assert_clean_production_pdf(&preprinted_pdf, "voucher_check_preprinted");
        assert!(pre_text.contains("Heartland Farmers Co-op"));
        assert!(pre_text.contains("04/15/2026"));

        // Batch check printing (2 checks -> 2 pages)
        let mut check2 = check1.clone();
        check2.check_number = "2046".into();
        check2.payee_name = "Van Wall Equipment".into();
        let batch_pdf = render_voucher_check_batch_pdf(&[(check1, opts.clone()), (check2, opts)])
            .expect("batch voucher checks");
        let (pages, batch_text) = assert_clean_production_pdf(&batch_pdf, "voucher_check_batch");
        assert_eq!(pages, 2);
        assert!(batch_text.contains("Heartland Farmers Co-op"));
        assert!(batch_text.contains("Van Wall Equipment"));
    }

    #[test]
    fn po_so_ack_eco_packet_ncr_and_capa_8d_pdfs_render_cleanly() {
        let branding = CompanyBranding::minimal("Midwest Hydraulic Components Inc.");
        let po = PurchaseOrder {
            id: "PO-2026-0412".into(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            vendor_id: VendorId::new("V-ACME"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            status: PoStatus::Approved,
            rfq_id: None,
            created_by: "Sarah Chen (Buyer)".into(),
            approved_by: Some("Marcus Patel".into()),
            created_at: DateTime::<Utc>::from_naive_utc_and_offset(
                nd(2026, 4, 1).and_hms_opt(12, 0, 0).unwrap(),
                Utc,
            ),
            approved_at: Some(DateTime::<Utc>::from_naive_utc_and_offset(
                nd(2026, 4, 1).and_hms_opt(13, 0, 0).unwrap(),
                Utc,
            )),
            lines: vec![PoLine {
                line_no: 1,
                part_id: PartId::new("MHC-VALVE-BODY-400"),
                description: "[Stock] 4140 Alloy Manifold Block".into(),
                ordered_qty: d("25"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: d("142.50"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(nd(2026, 4, 20)),
            }],
            receipts: Vec::new(),
            cancel_reason: None,
        };
        let po_ctx = PurchaseOrderDocContext {
            buyer: PartyAddress {
                name: "Midwest Hydraulic Components Inc.".into(),
                attention: Some("Sarah Chen · purchasing@mhc.example".into()),
                street: "500 Industrial Pkwy".into(),
                city: "Cedar Rapids".into(),
                state: "IA".into(),
                postal_code: "52404".into(),
                country_iso2: "US".into(),
                tax_id: None,
                email: Some("purchasing@mhc.example".into()),
                phone: Some("319-555-0140".into()),
            },
            vendor: PartyAddress {
                name: "Precision Forging Supply".into(),
                attention: None,
                street: String::new(),
                city: String::new(),
                state: String::new(),
                postal_code: String::new(),
                country_iso2: "US".into(),
                tax_id: None,
                email: Some("orders@pfs.example".into()),
                phone: None,
            },
            ship_to: PartyAddress {
                name: "Midwest Hydraulic — Plant US-01".into(),
                attention: Some("Receiving Dock B".into()),
                street: "500 Industrial Pkwy".into(),
                city: "Cedar Rapids".into(),
                state: "IA".into(),
                postal_code: "52404".into(),
                country_iso2: "US".into(),
                tax_id: None,
                email: None,
                phone: None,
            },
            wbs_id: None,
            payment_terms: Some("Net 30".into()),
            delivery_terms: Some("FOB Origin".into()),
            shipping_method: Some("UPS Freight".into()),
            freight_amount: d("95.00"),
            tax_amount: Decimal::ZERO,
            notes: vec!["Include 3.1 MTR certification.".into()],
            page_size_a4: false,
        };
        let mut meta = BTreeMap::new();
        meta.insert(
            1,
            PoLineExtraMeta {
                revision: Some("C".into()),
                vendor_part_number: Some("PFS-4140-BLK".into()),
            },
        );
        let po_pdf = render_purchase_order_pdf_with_meta(&po, &po_ctx, &meta).expect("PO PDF");
        let (_, po_text) = assert_clean_production_pdf(&po_pdf, "po_doc");
        assert!(po_text.contains("BILL TO"));
        assert!(po_text.contains("INCOTERMS 2020"));
        assert!(po_text.contains("PFS-4140-BLK"));
        assert!(!po_text.contains("[Stock]"));

        // Sales Order Acknowledgement PDF
        let so_doc = SalesOrderAckDoc {
            order_id: "SO-2026-0881".into(),
            branding: branding.clone(),
            order_date: nd(2026, 4, 2),
            customer_po: Some("CPO-7742".into()),
            requested_ship_date: Some(nd(2026, 4, 24)),
            currency: Currency::USD,
            status: AckStatus::Confirmed,
            holds: Vec::new(),
            payment_terms: Some("Net 30".into()),
            bill_to: PartyAddress {
                name: "Caterpillar Hydraulics Division".into(),
                attention: None,
                street: String::new(),
                city: String::new(),
                state: String::new(),
                postal_code: String::new(),
                country_iso2: "US".into(),
                tax_id: None,
                email: Some("ap@cat-hyd.example".into()),
                phone: None,
            },
            ship_to: PartyAddress {
                name: "Joliet Assembly Facility".into(),
                attention: Some("Gate 4 Receiving".into()),
                street: "2200 Channahon Rd".into(),
                city: "Joliet".into(),
                state: "IL".into(),
                postal_code: "60436".into(),
                country_iso2: "US".into(),
                tax_id: None,
                email: None,
                phone: None,
            },
            lines: vec![SalesOrderAckLine {
                line_no: 1,
                part_id: "MHC-VALVE-ASSY-400".into(),
                revision: Some("C".into()),
                description: "3000 PSI Proportional Valve Assembly".into(),
                qty: d("10"),
                qty_shipped: Decimal::ZERO,
                unit: "EA".into(),
                unit_price: d("890.00"),
                requested_date: Some(nd(2026, 4, 22)),
            }],
            contact: Some("Elena Rostova".into()),
            page_size_a4: false,
        };
        let so_pdf = render_sales_order_ack_pdf(&so_doc).expect("SO ack PDF");
        let (_, so_text) = assert_clean_production_pdf(&so_pdf, "sales_order_ack");
        assert!(so_text.contains("SO-2026-0881"));
        assert!(so_text.contains("CPO-7742"));
        assert!(so_text.contains("3000 PSI Proportional Valve Assembly"));

        // ECO / ECN Release Package PDF
        let eco_doc = EcoReleasePacketDoc {
            eco_id: "ECO-2026-009".into(),
            branding: branding.clone(),
            title: "Upgrade Seal Groove Chamfer & Viton O-Ring".into(),
            reason: "Eliminate high-pressure weeping observed on fatigue stand.".into(),
            priority: "high".into(),
            status: "released".into(),
            part_id: "MHC-VALVE-ASSY-400".into(),
            from_rev: "B".into(),
            to_rev: "C".into(),
            effective_date: Some(nd(2026, 4, 15)),
            affected_parts: vec!["MHC-VALVE-BODY-400".into(), "SEAL-VITON-214".into()],
            bom_deltas: vec![EcoBomDeltaLine {
                action: "replace_part".into(),
                part_id: "SEAL-BUNA-214".into(),
                replacement_part_id: Some("SEAL-VITON-214".into()),
                qty_per: Some(d("2")),
                unit: Some("EA".into()),
                note: Some("High-temp Viton fluoroelastomer".into()),
            }],
            routing_deltas: vec![EcoRoutingDeltaLine {
                action: "modify".into(),
                seq: 20,
                op_name: Some("Finish Groove & Chamfer".into()),
                work_center: Some("WC-CNC-5AX".into()),
                setup_min: Some(d("25")),
                run_min_per_unit: Some(d("8.5")),
                note: Some("Add 0.5mm x 30 deg lead-in chamfer".into()),
            }],
            impact: EcoImpactSummary {
                open_work_orders: vec!["WO-2026-410".into()],
                open_purchase_orders: vec!["PO-2026-0412".into()],
                stale_nc_programs: vec!["NC-VALVE-OP20-REVB.nc".into()],
                material_notes: Vec::new(),
                cost: Some(EcoCostImpact {
                    material_per_unit: Money::new(d("2.40"), Currency::USD),
                    labor_per_unit: Money::new(d("0"), Currency::USD),
                    setup_per_batch: Money::new(d("0"), Currency::USD),
                    cost_across_orders: Money::new(d("0"), Currency::USD),
                    margin_across_orders: Money::new(d("0"), Currency::USD),
                }),
                schedule: Some(EcoScheduleImpact::default()),
                impacted_orders: Vec::new(),
            },
            approvals: vec![EcoApprovalSignoff {
                stage_name: "CCB Engineering".into(),
                role: "Lead Mechanical Engineer".into(),
                reviewer: "Dr. Alan Brooks".into(),
                decision: "approved".into(),
                timestamp: "2026-04-12T16:20:00Z".into(),
                comment: Some("Verified FEA seal squeeze".into()),
            }],
            checklist: vec![EcoChecklistEntry {
                label: "Update 2D print and 3D STEP revision to Rev C".into(),
                required: true,
                completed: true,
                completed_by: Some("Dr. Alan Brooks".into()),
                completed_at: Some("2026-04-12".into()),
            }],
            drafted_by: Some("Dr. Alan Brooks".into()),
            source_ncr_id: Some("NCR-2026-0014".into()),
            source_capa_id: Some("CAPA-2026-0003".into()),
            notes: Vec::new(),
            page_size_a4: false,
        };
        let eco_pdf = render_eco_release_packet_pdf(&eco_doc).expect("ECO packet PDF");
        let (_, eco_text) = assert_clean_production_pdf(&eco_pdf, "eco_packet");
        assert!(eco_text.contains("ECO-2026-009"));
        assert!(eco_text.contains("SEAL-VITON-214"));
        assert!(eco_text.contains("Dr. Alan Brooks"));

        // NCR / MRB Report PDF
        let ncr = Ncr {
            id: NcrId::new("NCR-2026-0014"),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            inspection_record_id: Some("INSP-882".into()),
            part_id: PartId::new("MHC-VALVE-BODY-400"),
            revision: Revision::new("B"),
            lot_id: Some(LotId::new("LOT-4140-09")),
            serial_no: Some(SerialNo::new("SN-40019")),
            affected_qty: Qty::new(d("3"), Unit::Ea),
            unit_cost: d("142.50"),
            currency: Currency::USD,
            source_inventory_account: "1310".into(),
            severity: NcrSeverity::Major,
            description: "O-ring gland ID oversize by +0.08 mm on 3 valve bodies.".into(),
            defect_codes: vec!["DIM-OVERSIZE".into(), "SEAL-GROOVE".into()],
            status: NcrStatus::Dispositioned,
            opened_by: "Kelly Morales (QA)".into(),
            opened_at: nd(2026, 4, 8),
            disposition: Some(DispositionDecision {
                disposition: Disposition::Rework,
                decided_by: "MRB Chair — Marcus Patel".into(),
                decided_at: nd(2026, 4, 9),
                rationale: "Re-sleeve gland per ECO-2026-009 rework instruction.".into(),
                concession_approver: None,
                rework_routing_id: Some("RT-REWORK-400".into()),
                vendor_rma_ref: None,
                financial_impact: Some(Money::new(d("427.50"), Currency::USD)),
            }),
            capa_id: Some(CapaId::new("CAPA-2026-0003")),
            wbs_id: None,
            work_order_id: Some("WO-2026-410".into()),
        };
        let ncr_pdf = render_ncr_report_pdf(&NcrReportPdfDoc {
            branding: branding.clone(),
            plant_name: None,
            ncr,
            part_name: Some("4140 Alloy Manifold Block".into()),
            quarantine_gl_account: "1340 Quarantine Inventory".into(),
            notes: vec!["Physically tagged and moved to MRB Cage #2.".into()],
            page_size_a4: false,
        })
        .expect("NCR report PDF");
        let (_, ncr_text) = assert_clean_production_pdf(&ncr_pdf, "ncr_report");
        assert!(ncr_text.contains("NCR-2026-0014"));
        assert!(ncr_text.contains("1340"));
        assert!(ncr_text.contains("Quarantine"));
        assert!(ncr_text.contains("DIM-OVERSIZE"));

        // 8D CAPA Report PDF
        let capa = Capa {
            id: CapaId::new("CAPA-2026-0003"),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            ncr_ids: vec![NcrId::new("NCR-2026-0014")],
            root_cause: "Boring bar insert wear offset not probed after tool change.".into(),
            containment_action: Some("100% air-gauge check on all Lot 4140-09 bodies.".into()),
            corrective_actions: vec![CorrectiveAction {
                action_id: "CA-01".into(),
                description: "Add automated Renishaw bore probe cycle after Op 20 tool change.".into(),
                owner: "Dr. Alan Brooks".into(),
                due_date: nd(2026, 4, 18),
                completed_at: Some(nd(2026, 4, 14)),
                linked_eco_id: Some("ECO-2026-009".into()),
            }],
            preventive_actions: vec![
                "Roll out automated probe macro template across all 5-axis CNC cells.".into(),
            ],
            status: CapaStatus::Closed,
            opened_by: "Kelly Morales (QA)".into(),
            opened_at: nd(2026, 4, 9),
            verification: Some(EffectivenessVerification {
                verified_by: "Kelly Morales (QA)".into(),
                verified_at: nd(2026, 4, 25),
                method: "30-piece SPC capability study (Cpk = 1.82)".into(),
                effective: true,
                evidence_inspection_ids: vec!["INSP-910".into(), "INSP-911".into()],
                notes: "Zero out-of-tolerance bores across 30 consecutive parts.".into(),
            }),
            disciplines_8d: Some(Capa8dDisciplines {
                d1_team: Some("Kelly Morales (QA), Alan Brooks (ME), Dave Novak (CNC Lead)".into()),
                d2_problem_statement: Some("3 of 25 valve bodies exceeded gland ID tolerance.".into()),
                d3_containment: Some("Quarantined 3 units under NCR-2026-0014; 100% screened balance.".into()),
                d4_root_cause_method: Some("5-Why analysis traced drift to unprobed insert swap.".into()),
                d5_chosen_corrective_action: Some("Mandatory in-cycle bore probing + tool wear alarm.".into()),
                d6_implementation_notes: Some("Updated CNC macro via ECO-2026-009.".into()),
                d7_preventive_measures: Some("Standardized probe routine in setup sheet template.".into()),
                d8_team_recognition: Some("Recognized Cell 2 machining and QA team at monthly review.".into()),
            }),
        };
        let capa_pdf = render_capa_8d_pdf(&Capa8dReportPdfDoc {
            branding,
            plant_name: None,
            capa,
            notes: Vec::new(),
            page_size_a4: false,
        })
        .expect("8D CAPA PDF");
        let (_, capa_text) = assert_clean_production_pdf(&capa_pdf, "capa_8d");
        assert!(capa_text.contains("CAPA-2026-0003"));
        assert!(capa_text.contains("D1"));
        assert!(capa_text.contains("D8"));
        assert!(capa_text.contains("Cpk = 1.82"));
    }
}
