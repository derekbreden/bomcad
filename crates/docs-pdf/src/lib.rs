//! Pure-Rust printable PDF 1.7 and hybrid PDF/A-3b document engine for BOMCAD.
//!
//! Provides:
//! - [`pdf_writer`]: Pure-Rust multi-page PDF 1.7 writer with Flate-compressed streams,
//!   exact `xref` byte offsets, embedded SIL OFL 1.1 TrueType Liberation Sans / Mono typography
//!   with WinAnsi encoding and `/ToUnicode` CMaps, structured auto-paginating tables with
//!   right-aligned tabular numeric columns, `Page X of Y` footers, real vector QR codes,
//!   full ISO/IEC 15417 Code128B vector barcodes, PDF/A-3b hybrid XML embedding
//!   (`/AFRelationship /Alternative`, `/OutputIntents`, sRGB ICC, XMP `pdfaid` + `fx` metadata),
//!   and strict PDF/A-3b container verification ([`verify_pdfa3_facturx_container`],
//!   [`extract_embedded_xml`]).
//! - [`po_doc::render_purchase_order_pdf`]: Purchase Order PDF.
//! - [`packing_slip::render_packing_slip_pdf`]: Shipment Packing Slip PDF.
//! - [`commercial_invoice::render_commercial_invoice_pdf`]: International Customs Commercial Invoice PDF.
//! - [`coc::render_coc_pdf`]: Honest Serialized Certificate of Conformance with [`coc::validate_coc_doc`].
//! - [`hybrid_invoice::render_hybrid_facturx_pdf`]: Human-readable A4 invoice + embedded EN 16931 CII XML PDF/A-3b hybrid.
//! - [`traveler::render_shop_floor_traveler_pdf`]: QR Shop-Floor Production Traveler PDF.
//! - [`quote::render_quote_pdf`]: White-label Service Estimate & Mutually Exclusive Qty-Break Matrix Quote PDF.
//! - [`voucher_check::render_voucher_check_pdf`]: 3-Part US Letter Laser Voucher Check PDF.
//! - [`bank_recon::render_bank_recon_pdf`]: CPA Bank Reconciliation Report PDF.
//! - [`as9102_fai::render_as9102_fai_pdf`]: AS9102 First Article Inspection (Forms 1, 2, 3) PDF.
//! - [`merger::merge_pdf_bytes`]: Pure-Rust multi-PDF packet merger.

pub mod as9102_fai;
pub mod bank_recon;
pub mod coc;
pub mod commercial_invoice;
pub mod hybrid_invoice;
pub mod merger;
pub mod packing_slip;
pub mod pdf_writer;
pub mod po_doc;
pub mod quote;
pub mod traveler;
mod ttf;
pub mod voucher_check;
#[cfg(test)]
mod wave2_tests;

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
pub use hybrid_invoice::{
    render_hybrid_facturx_pdf, HybridInvoiceOptions, SellerBankDetails,
};
pub use merger::merge_pdf_bytes;
pub use packing_slip::{
    render_packing_slip_pdf, HandlingUnit, PackingSlipData, PackingSlipLine,
};
pub use pdf_writer::{
    encode_code128b, extract_embedded_xml, verify_pdfa3_facturx_container, Align, BadgeStyle,
    CellContent, Color, DocumentMeta, Font, PageSize, PdfA3Attachment, PdfDocument, TableColumn,
    TableRow, MAX_EMBEDDED_XML_BYTES, TEAL_ACCENT,
};
pub use po_doc::{render_purchase_order_pdf, PurchaseOrderDocContext};
pub use quote::{render_quote_pdf, QtyBreakTier, QuoteLineItem, QuotePdfDoc, QuotePricing};
pub use traveler::{render_shop_floor_traveler_pdf, PartDimensionsMm, TravelerContext};
pub use voucher_check::{
    amount_to_check_words, render_voucher_check_pdf, CheckStubLine, MicrLine, VoucherCheckDoc,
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
    pub fn display_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        out.push(self.name.clone());
        if let Some(attn) = &self.attention
            && !attn.trim().is_empty()
        {
            out.push(format!("Attn: {attn}"));
        }
        if !self.street.trim().is_empty() {
            out.push(self.street.clone());
        }
        let city_line = if self.state.trim().is_empty() {
            format!("{} {}, {}", self.postal_code, self.city, self.country_iso2)
                .trim()
                .to_string()
        } else {
            format!(
                "{}, {} {} ({})",
                self.city, self.state, self.postal_code, self.country_iso2
            )
        };
        out.push(city_line);
        if let Some(tax) = &self.tax_id
            && !tax.trim().is_empty()
        {
            out.push(format!("Tax ID: {tax}"));
        }
        if let Some(phone) = &self.phone
            && !phone.trim().is_empty()
        {
            out.push(format!("Tel: {phone}"));
        }
        if let Some(email) = &self.email
            && !email.trim().is_empty()
        {
            out.push(email.clone());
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
pub(crate) fn format_amount(amount: Decimal, currency: Currency) -> String {
    let dp = currency.minor_units();
    let rounded = amount.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    format_decimal_grouped(rounded, dp as usize)
}

/// Formats a unit price with adaptive precision: at least `currency.minor_units()` and up to 6
/// significant fractional digits when `amount` has sub-minor-unit precision, so sub-cent industrial
/// fastener/wire unit prices never print as `0.00` and `qty * displayed_unit_price` reconciles.
pub(crate) fn format_unit_price(amount: Decimal, currency: Currency) -> String {
    let min_dp = currency.minor_units();
    let max_dp = min_dp.max(6);
    let rounded = amount
        .round_dp_with_strategy(max_dp, RoundingStrategy::MidpointNearestEven)
        .normalize();
    let dp = rounded.scale().clamp(min_dp, max_dp);
    format_decimal_grouped(rounded, dp as usize)
}

/// Formats `Money` as `1,234.56 EUR`.
pub(crate) fn format_money(money: Money) -> String {
    format!("{} {}", format_amount(money.amount, money.currency), money.currency)
}

/// Formats a `Decimal` with fixed decimal places and comma thousands grouping.
pub(crate) fn format_decimal_grouped(val: Decimal, dp: usize) -> String {
    let neg = val.is_sign_negative() && !val.is_zero();
    let abs = val.abs();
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

/// Formats a fixed-precision engineering measurement (e.g. mm or kg).
pub(crate) fn format_fixed(val: Decimal, dp: u32) -> String {
    let rounded = val.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    format!("{rounded:.prec$}", prec = dp as usize)
}
