//! Pure-Rust 3-Part US Laser Voucher Check PDF generator (`render_voucher_check_pdf`).
//!
//! Implements standard US 8.5" x 11" Check-on-Top + 2 Remittance Stubs layout:
//! - Part 1 (Top 3.5", `y = 540..792 pt`): Negotiable Check Face (Payer branding, Check #,
//!   Date, Payee, Numeric Amount with check-protection asterisks, Spelled-out Words Amount,
//!   Payee Window Address, Memo, Authorized Signature Line, optional MICR line at 5/8" above perf).
//! - Part 2 (Middle 3.5", `y = 288..540 pt`): Vendor / Payee Remittance Advice Stub with multi-line splits.
//! - Part 3 (Bottom 4.0", `y = 0..288 pt`): Company File / Accounting Voucher Stub with GL accounts & classes.

use std::collections::BTreeMap;

use bomcad_erp_core::{CompanyBranding, Currency};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use crate::merger::merge_pdf_bytes;
use crate::pdf_writer::{
    measure_text_width, truncate_to_width, Align, Color, DocumentMeta, Font, PageSize, PdfDocument,
    BORDER_LIGHT, SLATE_DARK, SLATE_MUTED, TEAL_ACCENT, TEAL_LIGHT_BG, WHITE, ZEBRA_BG,
};
use crate::{format_decimal_grouped, PdfError, PdfResult};

const PT_PER_MM: f64 = 72.0 / 25.4;

/// Additional print-calibration and enrichment options for rendering laser voucher checks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VoucherCheckRenderOptions {
    /// Horizontal printer calibration offset in millimetres (positive shifts right).
    #[serde(default)]
    pub offset_x_mm: f64,
    /// Vertical printer calibration offset in millimetres (positive shifts up).
    #[serde(default)]
    pub offset_y_mm: f64,
    /// Optional bank mailing/branch address lines printed beneath `bank_name` in Blank Stock Mode.
    #[serde(default)]
    pub bank_address_lines: Vec<String>,
    /// Optional GL account code -> display name map printed on the Company File Copy stub
    /// (e.g. `"6170"` -> `"Fertilizers & Lime"` prints `"6170 Fertilizers & Lime"`).
    #[serde(default)]
    pub account_names: BTreeMap<String, String>,
}

/// Single expense/bill allocation row printed on both remittance voucher stubs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckStubLine {
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_code: Option<String>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_or_enterprise: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
}

/// Optional MICR encoding line fields printed along the bottom 5/8" band of the check face.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrLine {
    /// 9-digit US ABA routing transit number.
    pub routing_number: String,
    /// Checking account number.
    pub account_number: String,
    /// Check number encoded in the MICR auxiliary on-us field (defaults to check_number if blank).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number: Option<String>,
}

/// Complete payload for rendering a 3-Part US Letter Laser Voucher Check PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoucherCheckDoc {
    pub check_number: String,
    pub date: NaiveDate,
    pub branding: CompanyBranding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_account_label: Option<String>,
    #[serde(alias = "payee")]
    pub payee_name: String,
    #[serde(default)]
    pub payee_address_lines: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default = "default_usd")]
    pub currency: Currency,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub stub_lines: Vec<CheckStubLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub micr: Option<MicrLine>,
    /// Draw light dashed perforation lines & form frames (set `false` for pre-printed check stock).
    #[serde(default = "default_true")]
    pub draw_form_guides: bool,
    #[serde(default)]
    pub is_copy: bool,
    /// Stamp `VOID` across the check face when printing a voided check record.
    #[serde(default)]
    pub is_void: bool,
}

fn default_usd() -> Currency {
    Currency::USD
}

fn default_true() -> bool {
    true
}

/// Converts a non-negative monetary amount into legal US check-writing words, e.g.:
/// `2450.00` -> `"Two Thousand Four Hundred Fifty and 00/100 Dollars"`.
pub fn amount_to_check_words(amount: Decimal) -> PdfResult<String> {
    if amount.is_sign_negative() {
        return Err(PdfError::InvalidInput(
            "check amount cannot be negative".into(),
        ));
    }
    let rounded = amount.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
    let total_cents_dec = (rounded * Decimal::from(100)).trunc();
    let total_cents: u128 = total_cents_dec.to_string().parse().map_err(|_| {
        PdfError::InvalidInput(format!("check amount '{amount}' is out of supported range"))
    })?;
    let dollars = total_cents / 100;
    let cents = (total_cents % 100) as u32;
    if dollars >= 1_000_000_000_000 {
        return Err(PdfError::InvalidInput(format!(
            "check amount '{amount}' exceeds maximum supported value"
        )));
    }
    let words = if dollars == 0 {
        "Zero".to_string()
    } else {
        number_to_english_words(dollars)
    };
    Ok(format!("{words} and {cents:02}/100 Dollars"))
}

fn number_to_english_words(mut n: u128) -> String {
    const SCALES: &[&str] = &["", "Thousand", "Million", "Billion"];
    let mut groups: Vec<String> = Vec::new();
    let mut scale_idx = 0usize;
    while n > 0 {
        let chunk = (n % 1000) as u32;
        if chunk > 0 {
            let mut part = chunk_to_words(chunk);
            if !SCALES[scale_idx].is_empty() {
                part.push(' ');
                part.push_str(SCALES[scale_idx]);
            }
            groups.push(part);
        }
        n /= 1000;
        scale_idx += 1;
    }
    groups.reverse();
    groups.join(" ")
}

fn chunk_to_words(n: u32) -> String {
    const ONES: &[&str] = &[
        "",
        "One",
        "Two",
        "Three",
        "Four",
        "Five",
        "Six",
        "Seven",
        "Eight",
        "Nine",
        "Ten",
        "Eleven",
        "Twelve",
        "Thirteen",
        "Fourteen",
        "Fifteen",
        "Sixteen",
        "Seventeen",
        "Eighteen",
        "Nineteen",
    ];
    const TENS: &[&str] = &[
        "", "", "Twenty", "Thirty", "Forty", "Fifty", "Sixty", "Seventy", "Eighty", "Ninety",
    ];

    let mut out = Vec::new();
    let hundreds = n / 100;
    let rem = n % 100;
    if hundreds > 0 {
        out.push(format!("{} Hundred", ONES[hundreds as usize]));
    }
    if rem > 0 {
        if rem < 20 {
            out.push(ONES[rem as usize].to_string());
        } else {
            let t = rem / 10;
            let o = rem % 10;
            if o == 0 {
                out.push(TENS[t as usize].to_string());
            } else {
                out.push(format!("{}-{}", TENS[t as usize], ONES[o as usize]));
            }
        }
    }
    out.join(" ")
}

/// Renders a standard US 8.5" x 11" 3-part laser voucher check (Check-on-Top + 2 Remittance Stubs).
///
/// - Set `data.draw_form_guides = false` for **Pre-Printed Check Stock Mode** (prints ONLY variable
///   check data cleanly aligned onto pre-printed bank check stock).
/// - Set `data.draw_form_guides = true` for **Blank Stock Mode** (prints full layout, payer/bank
///   header, and leaves the ANSI X9.13 MICR clear band completely free of non-magnetic symbols).
pub fn render_voucher_check_pdf(data: &VoucherCheckDoc) -> PdfResult<Vec<u8>> {
    render_voucher_check_pdf_with_options(data, &VoucherCheckRenderOptions::default())
}

/// Renders a 3-part US Letter laser voucher check with printer alignment offsets (`offset_x_mm`,
/// `offset_y_mm`), optional bank address lines, and GL account display names for the company stub.
pub fn render_voucher_check_pdf_with_options(
    data: &VoucherCheckDoc,
    opts: &VoucherCheckRenderOptions,
) -> PdfResult<Vec<u8>> {
    if data.check_number.trim().is_empty() {
        return Err(PdfError::InvalidInput("check_number cannot be empty".into()));
    }
    if data.branding.legal_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "branding.legal_name cannot be empty".into(),
        ));
    }
    if data.payee_name.trim().is_empty() {
        return Err(PdfError::InvalidInput("payee_name cannot be empty".into()));
    }
    let rounded_amt = data
        .amount
        .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
    if !data.is_void && rounded_amt <= Decimal::ZERO {
        return Err(PdfError::InvalidInput(
            "check amount must be positive for non-void checks".into(),
        ));
    }
    if rounded_amt.is_sign_negative() {
        return Err(PdfError::InvalidInput(
            "check amount cannot be negative".into(),
        ));
    }

    if !data.stub_lines.is_empty() {
        let stub_sum: Decimal = data
            .stub_lines
            .iter()
            .map(|l| {
                l.amount
                    .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
            })
            .sum();
        if stub_sum != rounded_amt {
            return Err(PdfError::InvalidInput(format!(
                "voucher check stub lines sum ({stub_sum:.2}) does not match check amount ({rounded_amt:.2})"
            )));
        }
    }

    if let Some(ref micr) = data.micr {
        let routing_digits: String = micr
            .routing_number
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        if routing_digits.len() != 9 {
            return Err(PdfError::InvalidInput(format!(
                "MICR routing_number '{}' must contain exactly 9 digits",
                micr.routing_number
            )));
        }
        let acct_digits: String = micr
            .account_number
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        if acct_digits.is_empty() {
            return Err(PdfError::InvalidInput(
                "MICR account_number cannot be empty".into(),
            ));
        }
    }

    let single_dollars =
        normalize_check_words_single_dollars(&amount_to_check_words(rounded_amt)?);
    let words_amount = if data.draw_form_guides {
        single_dollars
    } else {
        strip_trailing_dollars(&single_dollars)
    };
    let numeric_formatted = format_decimal_grouped(rounded_amt, 2);
    let us_date = data.date.format("%m/%d/%Y").to_string();

    let mut meta = DocumentMeta::from_branding(
        format!("Check #{} — {}", data.check_number, data.payee_name),
        format!("{} · Check #{}", data.branding.legal_name, data.check_number),
        &data.branding,
    );
    meta.subject = format!(
        "Voucher Check #{} payable to {}",
        data.check_number, data.payee_name
    );

    let mut doc = PdfDocument::new(PageSize::Letter, meta);
    doc.set_suppress_footer(true);

    let dx = opts.offset_x_mm * PT_PER_MM;
    let dy = opts.offset_y_mm * PT_PER_MM;

    // =========================================================================
    // PART 1: TOP CHECK FACE (3.5" = 252 pt: y = 540.0 .. 792.0)
    // =========================================================================
    const PERF_1_Y: f64 = 540.0;
    const PERF_2_Y: f64 = 288.0;
    let margin = 36.0;
    let right = PageSize::Letter.width() - margin; // 576.0
    let blank_stock = data.draw_form_guides;

    if blank_stock {
        doc.draw_rect(
            margin - 8.0 + dx,
            PERF_1_Y + 6.0 + dy,
            right - margin + 16.0,
            240.0,
            Some(WHITE),
            Some((BORDER_LIGHT, 0.6)),
        );
        doc.draw_dashed_line(
            18.0 + dx,
            PERF_1_Y + dy,
            594.0 + dx,
            PERF_1_Y + dy,
            BORDER_LIGHT,
            0.7,
            4.0,
            4.0,
        );
        doc.draw_dashed_line(
            18.0 + dx,
            PERF_2_Y + dy,
            594.0 + dx,
            PERF_2_Y + dy,
            BORDER_LIGHT,
            0.7,
            4.0,
            4.0,
        );

        // Top-left payer company branding block (blank stock only; pre-printed stock already has it).
        doc.draw_text(
            margin + dx,
            766.0 + dy,
            &truncate_to_width(&data.branding.legal_name, Font::HelveticaBold, 10.5, 225.0),
            Font::HelveticaBold,
            10.5,
            SLATE_DARK,
        );
        let mut payer_y = 754.0 + dy;
        if !data.branding.street.trim().is_empty() {
            doc.draw_text(
                margin + dx,
                payer_y,
                data.branding.street.trim(),
                Font::Helvetica,
                8.0,
                SLATE_MUTED,
            );
            payer_y -= 10.0;
        }
        let city_line = format_city_state_zip(&data.branding);
        if !city_line.is_empty() {
            doc.draw_text(margin + dx, payer_y, &city_line, Font::Helvetica, 8.0, SLATE_MUTED);
            payer_y -= 10.0;
        }
        if !data.branding.phone.trim().is_empty() {
            doc.draw_text(
                margin + dx,
                payer_y,
                data.branding.phone.trim(),
                Font::Helvetica,
                7.5,
                SLATE_MUTED,
            );
        }

        // Center-top real Bank Name & Bank Address (blank stock only).
        if let Some(ref bank) = data.bank_name
            && !bank.trim().is_empty()
        {
            doc.draw_text_aligned(
                262.0 + dx,
                766.0 + dy,
                180.0,
                &truncate_to_width(bank.trim(), Font::HelveticaBold, 8.5, 180.0),
                Font::HelveticaBold,
                8.5,
                SLATE_DARK,
                Align::Center,
            );
            let mut bank_y = 755.0 + dy;
            for line in opts.bank_address_lines.iter().take(2) {
                let t = line.trim();
                if !t.is_empty() {
                    doc.draw_text_aligned(
                        262.0 + dx,
                        bank_y,
                        180.0,
                        &truncate_to_width(t, Font::Helvetica, 7.4, 180.0),
                        Font::Helvetica,
                        7.4,
                        SLATE_MUTED,
                        Align::Center,
                    );
                    bank_y -= 9.5;
                }
            }
        }

        // Top-right Check Number & Date label/rule.
        doc.draw_text_aligned(
            456.0 + dx,
            766.0 + dy,
            120.0,
            &format!("CHECK NO. {}", data.check_number),
            Font::HelveticaBold,
            10.0,
            SLATE_DARK,
            Align::Right,
        );
        doc.draw_text(448.0 + dx, 738.0 + dy, "DATE", Font::HelveticaBold, 7.2, SLATE_MUTED);
        doc.draw_line(476.0 + dx, 735.0 + dy, right + dx, 735.0 + dy, SLATE_MUTED, 0.6);

        // Pay To The Order Of labels, rule, and Numeric Amount box frame.
        doc.draw_text(
            margin + dx,
            703.0 + dy,
            "PAY TO THE",
            Font::HelveticaBold,
            6.8,
            SLATE_MUTED,
        );
        doc.draw_text(
            margin + dx,
            694.5 + dy,
            "ORDER OF",
            Font::HelveticaBold,
            6.8,
            SLATE_MUTED,
        );
        doc.draw_line(94.0 + dx, 692.0 + dy, 446.0 + dx, 692.0 + dy, SLATE_DARK, 0.7);
        doc.draw_text(452.0 + dx, 696.0 + dy, "$", Font::HelveticaBold, 11.0, SLATE_DARK);
        doc.draw_rect(
            463.0 + dx,
            688.0 + dy,
            113.0,
            21.0,
            Some(ZEBRA_BG),
            Some((SLATE_DARK, 0.8)),
        );
        doc.draw_line(margin + dx, 659.0 + dy, right + dx, 659.0 + dy, SLATE_DARK, 0.7);

        // Memo & Authorized Signature static rules/labels.
        doc.draw_text(margin + dx, 584.0 + dy, "MEMO", Font::HelveticaBold, 7.0, SLATE_MUTED);
        doc.draw_line(margin + 28.0 + dx, 581.0 + dy, 326.0 + dx, 581.0 + dy, SLATE_MUTED, 0.6);
        doc.draw_line(356.0 + dx, 581.0 + dy, right + dx, 581.0 + dy, SLATE_DARK, 0.8);
        doc.draw_text_aligned(
            356.0 + dx,
            571.0 + dy,
            right - 356.0,
            "AUTHORIZED SIGNATURE",
            Font::HelveticaBold,
            6.8,
            SLATE_MUTED,
            Align::Center,
        );
    }

    // Variable Check Data (printed in BOTH Pre-Printed Check Stock Mode and Blank Stock Mode).
    // 1. Check Date in US MM/DD/YYYY format.
    doc.draw_text_aligned(
        476.0 + dx,
        738.0 + dy,
        100.0,
        &us_date,
        Font::Courier,
        9.5,
        SLATE_DARK,
        Align::Right,
    );

    // 2. Payee Name.
    doc.draw_text(
        98.0 + dx,
        696.0 + dy,
        &truncate_to_width(&data.payee_name, Font::HelveticaBold, 10.5, 342.0),
        Font::HelveticaBold,
        10.5,
        SLATE_DARK,
    );

    // 3. Numeric Amount (`**2,450.00`).
    doc.draw_text_aligned(
        466.0 + dx,
        694.5 + dy,
        106.0,
        &format!("**{numeric_formatted}"),
        Font::Courier,
        10.0,
        SLATE_DARK,
        Align::Right,
    );

    // 4. Spelled-out legal amount line. On pre-printed stock, stop asterisk padding ~85 pt
    //    before the right edge so it clears the pre-printed "DOLLARS" label.
    let words_max_w = if blank_stock {
        right - margin
    } else {
        right - margin - 85.0
    };
    let words_padded =
        pad_check_words_with_asterisks(&words_amount, Font::Helvetica, 9.2, words_max_w);
    doc.draw_text(
        margin + dx,
        663.0 + dy,
        &words_padded,
        Font::Helvetica,
        9.2,
        SLATE_DARK,
    );

    // 5. Full Payee Mailing Address positioned for standard #10 double-window envelope
    //    (lower window zone: x = 68..333 pt, y = 594..646 pt).
    let mut addr_y = 638.0 + dy;
    doc.draw_text(
        68.0 + dx,
        addr_y,
        &truncate_to_width(&data.payee_name, Font::Helvetica, 8.5, 265.0),
        Font::Helvetica,
        8.5,
        SLATE_DARK,
    );
    addr_y -= 9.8;
    for line in data.payee_address_lines.iter().take(4) {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            doc.draw_text(
                68.0 + dx,
                addr_y,
                &truncate_to_width(trimmed, Font::Helvetica, 8.2, 265.0),
                Font::Helvetica,
                8.2,
                SLATE_DARK,
            );
            addr_y -= 9.8;
        }
    }

    // 6. Memo value.
    if !data.memo.trim().is_empty() {
        doc.draw_text(
            margin + 30.0 + dx,
            584.0 + dy,
            &truncate_to_width(data.memo.trim(), Font::Helvetica, 8.2, 260.0),
            Font::Helvetica,
            8.2,
            SLATE_DARK,
        );
    }

    if data.is_void || data.is_copy {
        doc.draw_rect(
            236.0 + dx,
            618.0 + dy,
            140.0,
            30.0,
            Some(Color::from_rgb8(0xFE, 0xE2, 0xE2)),
            Some((Color::from_rgb8(0x99, 0x1B, 0x1B), 1.5)),
        );
        doc.draw_text_aligned(
            236.0 + dx,
            627.0 + dy,
            140.0,
            if data.is_void { "VOID — NON-NEGOTIABLE" } else { "COPY — NON-NEGOTIABLE" },
            Font::HelveticaBold,
            9.5,
            Color::from_rgb8(0x99, 0x1B, 0x1B),
            Align::Center,
        );
    }

    // ANSI X9.13 MICR clear band (bottom 5/8" of check face, y = 540..570) is intentionally kept
    // 100% clean — NEVER print fake Courier ASCII MICR symbols (`A`/`C`) that banks reject.

    // =========================================================================
    // PART 2: MIDDLE REMITTANCE STUB — VENDOR COPY (y = 288.0 .. 540.0)
    // =========================================================================
    draw_voucher_stub(
        &mut doc,
        data,
        opts,
        &numeric_formatted,
        &us_date,
        PERF_1_Y - 14.0 + dy,
        PERF_2_Y + 12.0 + dy,
        dx,
        "REMITTANCE ADVICE — VENDOR COPY",
        false,
    );

    // =========================================================================
    // PART 3: BOTTOM REMITTANCE STUB — COMPANY FILE COPY (y = 0.0 .. 288.0)
    // =========================================================================
    draw_voucher_stub(
        &mut doc,
        data,
        opts,
        &numeric_formatted,
        &us_date,
        PERF_2_Y - 14.0 + dy,
        24.0 + dy,
        dx,
        "CHECK VOUCHER — COMPANY FILE COPY",
        true,
    );

    doc.finish()
}

/// Renders a batch of multiple voucher checks into one multi-page US Letter PDF (1 page per check).
pub fn render_voucher_check_batch_pdf(
    checks: &[(VoucherCheckDoc, VoucherCheckRenderOptions)],
) -> PdfResult<Vec<u8>> {
    if checks.is_empty() {
        return Err(PdfError::InvalidInput(
            "batch check print requires at least one check".into(),
        ));
    }
    let mut rendered: Vec<Vec<u8>> = Vec::with_capacity(checks.len());
    for (doc, opts) in checks {
        rendered.push(render_voucher_check_pdf_with_options(doc, opts)?);
    }
    if rendered.len() == 1 {
        return Ok(rendered.remove(0));
    }
    let slices: Vec<&[u8]> = rendered.iter().map(Vec::as_slice).collect();
    merge_pdf_bytes(&slices)
}

/// Ensures `"Dollars"` appears at most once in the spelled-out check amount string.
fn normalize_check_words_single_dollars(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut words: Vec<&str> = trimmed.split_whitespace().collect();
    while words.len() >= 2
        && words[words.len() - 1].eq_ignore_ascii_case("dollars")
        && words[words.len() - 2].eq_ignore_ascii_case("dollars")
    {
        words.pop();
    }
    words.join(" ")
}

/// Removes trailing `"Dollars"` token(s) for pre-printed check stock that already prints `"DOLLARS"`.
fn strip_trailing_dollars(words: &str) -> String {
    let mut parts: Vec<&str> = words.trim().split_whitespace().collect();
    while parts
        .last()
        .is_some_and(|w| w.eq_ignore_ascii_case("dollars"))
    {
        parts.pop();
    }
    parts.join(" ")
}

/// Pads spelled-out check words with trailing asterisks up to `max_width` points without ellipsis.
fn pad_check_words_with_asterisks(words: &str, font: Font, size: f64, max_width: f64) -> String {
    if measure_text_width(words, font, size) >= max_width {
        return truncate_to_width(words, font, size, max_width);
    }
    let mut out = String::from(words);
    let mut with_space = out.clone();
    with_space.push(' ');
    if measure_text_width(&with_space, font, size) >= max_width {
        return out;
    }
    out.push(' ');
    while {
        let mut next = out.clone();
        next.push('*');
        measure_text_width(&next, font, size) <= max_width
    } {
        out.push('*');
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_voucher_stub(
    doc: &mut PdfDocument,
    data: &VoucherCheckDoc,
    opts: &VoucherCheckRenderOptions,
    numeric_formatted: &str,
    us_date: &str,
    top_y: f64,
    bottom_y: f64,
    dx: f64,
    stub_title: &str,
    include_account_details: bool,
) {
    let margin = 36.0 + dx;
    let cw = PageSize::Letter.width() - 72.0; // 540.0
    let right = margin + cw;

    // Header bar.
    doc.draw_rect(margin, top_y - 18.0, cw, 18.0, Some(TEAL_LIGHT_BG), None);
    doc.draw_line(margin, top_y - 18.0, right, top_y - 18.0, TEAL_ACCENT, 1.0);
    doc.draw_text(
        margin + 6.0,
        top_y - 12.5,
        &truncate_to_width(&data.branding.legal_name, Font::HelveticaBold, 8.5, 195.0),
        Font::HelveticaBold,
        8.5,
        SLATE_DARK,
    );
    doc.draw_text_aligned(
        margin + 175.0,
        top_y - 12.5,
        220.0,
        stub_title,
        Font::HelveticaBold,
        7.4,
        TEAL_ACCENT,
        Align::Center,
    );
    doc.draw_text_aligned(
        right - 140.0,
        top_y - 12.5,
        134.0,
        &format!("Check #{} · {us_date}", data.check_number),
        Font::Courier,
        7.6,
        SLATE_DARK,
        Align::Right,
    );

    // Payee + summary strip.
    let info_y = top_y - 32.0;
    doc.draw_text(
        margin + 4.0,
        info_y,
        &truncate_to_width(&format!("Payee: {}", data.payee_name), Font::HelveticaBold, 8.2, 220.0),
        Font::HelveticaBold,
        8.2,
        SLATE_DARK,
    );
    if include_account_details
        && let Some(ref acct_lbl) = data.bank_account_label
        && !acct_lbl.trim().is_empty()
    {
        doc.draw_text(
            margin + 228.0,
            info_y,
            &truncate_to_width(&format!("Account: {}", acct_lbl.trim()), Font::Helvetica, 7.6, 172.0),
            Font::Helvetica,
            7.6,
            SLATE_MUTED,
        );
    }
    doc.draw_text_aligned(
        right - 140.0,
        info_y,
        136.0,
        &format!("Total: ${numeric_formatted} {}", data.currency),
        Font::HelveticaBold,
        8.4,
        SLATE_DARK,
        Align::Right,
    );

    // Table header inside stub (widened Account & Class / Enterprise columns so full names never clip).
    let tbl_top = info_y - 10.0;
    let hdr_h = 15.0;
    doc.draw_rect(margin, tbl_top - hdr_h, cw, hdr_h, Some(ZEBRA_BG), Some((BORDER_LIGHT, 0.5)));

    let (
        col_ref_x,
        ref_max_w,
        col_date_x,
        col_acct_x,
        acct_max_w,
        col_desc_x,
        col_class_x,
        class_max_w,
        col_amt_x,
    ) = if include_account_details {
        (
            margin + 4.0,
            54.0,
            margin + 62.0,
            margin + 118.0,
            126.0,
            margin + 248.0,
            margin + 366.0,
            96.0,
            margin + 466.0,
        )
    } else {
        (
            margin + 4.0,
            78.0,
            margin + 86.0,
            margin + 86.0,
            0.0,
            margin + 148.0,
            margin + 462.0,
            0.0,
            margin + 462.0,
        )
    };

    doc.draw_text(col_ref_x, tbl_top - 10.5, "REF / BILL", Font::HelveticaBold, 6.6, TEAL_ACCENT);
    doc.draw_text(col_date_x, tbl_top - 10.5, "DATE", Font::HelveticaBold, 6.6, TEAL_ACCENT);
    if include_account_details {
        doc.draw_text(col_acct_x, tbl_top - 10.5, "GL ACCOUNT", Font::HelveticaBold, 6.6, TEAL_ACCENT);
    }
    doc.draw_text(col_desc_x, tbl_top - 10.5, "DESCRIPTION", Font::HelveticaBold, 6.6, TEAL_ACCENT);
    if include_account_details {
        doc.draw_text(
            col_class_x,
            tbl_top - 10.5,
            "CLASS / ENTERPRISE",
            Font::HelveticaBold,
            6.4,
            TEAL_ACCENT,
        );
    }
    doc.draw_text_aligned(
        col_amt_x,
        tbl_top - 10.5,
        right - col_amt_x - 4.0,
        "AMOUNT",
        Font::HelveticaBold,
        6.6,
        TEAL_ACCENT,
        Align::Right,
    );

    let mut row_y = tbl_top - hdr_h - 12.0;
    let row_step = 13.5;
    let min_row_y = bottom_y + if include_account_details && data.draw_form_guides { 32.0 } else { 24.0 };
    let desc_max_w = if include_account_details {
        (col_class_x - col_desc_x - 6.0).max(76.0)
    } else {
        (col_amt_x - col_desc_x - 8.0).max(120.0)
    };

    if data.stub_lines.is_empty() {
        let memo_txt = if data.memo.trim().is_empty() {
            "Direct Payment".to_string()
        } else {
            data.memo.trim().to_string()
        };
        doc.draw_text(
            col_ref_x,
            row_y,
            &truncate_to_width(&data.check_number, Font::Courier, 7.2, ref_max_w),
            Font::Courier,
            7.2,
            SLATE_DARK,
        );
        doc.draw_text(col_date_x, row_y, us_date, Font::Courier, 7.2, SLATE_DARK);
        doc.draw_text(
            col_desc_x,
            row_y,
            &truncate_to_width(&memo_txt, Font::Helvetica, 7.5, desc_max_w),
            Font::Helvetica,
            7.5,
            SLATE_DARK,
        );
        doc.draw_text_aligned(
            col_amt_x,
            row_y,
            right - col_amt_x - 4.0,
            &format!("${numeric_formatted}"),
            Font::Courier,
            7.5,
            SLATE_DARK,
            Align::Right,
        );
    } else {
        let mut shown = 0usize;
        for line in &data.stub_lines {
            if row_y < min_row_y {
                let remaining = data.stub_lines.len() - shown;
                doc.draw_text(
                    col_desc_x,
                    row_y,
                    &format!("... +{remaining} additional remittance line(s)"),
                    Font::Helvetica,
                    7.2,
                    SLATE_MUTED,
                );
                break;
            }
            doc.draw_text(
                col_ref_x,
                row_y,
                &truncate_to_width(&line.reference, Font::Courier, 7.0, ref_max_w),
                Font::Courier,
                7.0,
                SLATE_DARK,
            );
            let dt = line
                .date
                .map(|d| d.format("%m/%d/%Y").to_string())
                .unwrap_or_else(|| us_date.to_string());
            doc.draw_text(col_date_x, row_y, &dt, Font::Courier, 7.0, SLATE_DARK);
            if include_account_details {
                let acct_display = match line.account_code.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(code) => match opts.account_names.get(code) {
                        Some(name) if !name.trim().is_empty() && !code.contains(name.trim()) => {
                            format!("{code} {}", name.trim())
                        }
                        _ => code.to_string(),
                    },
                    None => "-".to_string(),
                };
                doc.draw_text(
                    col_acct_x,
                    row_y,
                    &truncate_to_width(&acct_display, Font::Helvetica, 7.0, acct_max_w),
                    Font::Helvetica,
                    7.0,
                    SLATE_DARK,
                );
            }
            doc.draw_text(
                col_desc_x,
                row_y,
                &truncate_to_width(&line.description, Font::Helvetica, 7.3, desc_max_w),
                Font::Helvetica,
                7.3,
                SLATE_DARK,
            );
            if include_account_details
                && let Some(ref cls) = line.class_or_enterprise
            {
                doc.draw_text(
                    col_class_x,
                    row_y,
                    &truncate_to_width(cls, Font::Helvetica, 7.0, class_max_w),
                    Font::Helvetica,
                    7.0,
                    SLATE_MUTED,
                );
            }
            doc.draw_text_aligned(
                col_amt_x,
                row_y,
                right - col_amt_x - 4.0,
                &format_usd_signed(line.amount),
                Font::Courier,
                7.4,
                SLATE_DARK,
                Align::Right,
            );
            doc.draw_line(margin, row_y - 3.5, right, row_y - 3.5, BORDER_LIGHT, 0.3);
            row_y -= row_step;
            shown += 1;
        }
    }

    // Bottom memo & total line of stub.
    let footer_y = bottom_y + if include_account_details && data.draw_form_guides { 12.0 } else { 6.0 };
    doc.draw_line(margin, footer_y + 11.0, right, footer_y + 11.0, TEAL_ACCENT, 0.7);
    if !data.memo.trim().is_empty() {
        doc.draw_text(
            margin + 4.0,
            footer_y,
            &truncate_to_width(&format!("Memo: {}", data.memo.trim()), Font::Helvetica, 7.4, 340.0),
            Font::Helvetica,
            7.4,
            SLATE_MUTED,
        );
    }
    doc.draw_text_aligned(
        right - 180.0,
        footer_y,
        176.0,
        &format!("CHECK TOTAL: ${numeric_formatted}"),
        Font::HelveticaBold,
        8.2,
        SLATE_DARK,
        Align::Right,
    );
}

fn format_usd_signed(val: Decimal) -> String {
    let rounded = val.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
    if rounded.is_sign_negative() && !rounded.is_zero() {
        format!("-${}", format_decimal_grouped(rounded.abs(), 2))
    } else {
        format!("${}", format_decimal_grouped(rounded.abs(), 2))
    }
}

fn format_city_state_zip(b: &CompanyBranding) -> String {
    let mut s = String::new();
    if !b.city.trim().is_empty() {
        s.push_str(b.city.trim());
    }
    if !b.state.trim().is_empty() {
        if !s.is_empty() {
            s.push_str(", ");
        }
        s.push_str(b.state.trim());
    }
    if !b.postal_code.trim().is_empty() {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(b.postal_code.trim());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voucher_check_doc_accepts_payee_alias() {
        let json = serde_json::json!({
            "check_number": "1042",
            "date": "2026-05-15",
            "branding": {
                "legal_name": "Callahan Creek Farms LLC",
                "street": "100 Farm Rd",
                "city": "Wahoo",
                "state": "NE",
                "postal_code": "68066",
                "country_iso2": "US"
            },
            "payee": "Frontier Cooperative",
            "amount": "2450.00",
            "memo": "Seed & Fertilizer"
        });
        let doc: VoucherCheckDoc = serde_json::from_value(json).expect("deserialize payee alias");
        assert_eq!(doc.payee_name, "Frontier Cooperative");
        let pdf = render_voucher_check_pdf(&doc).expect("render check pdf");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    fn decompress_pdf_text(pdf: &[u8]) -> String {
        use flate2::read::ZlibDecoder;
        use std::io::Read;

        let mut text = String::new();
        let mut pos = 0usize;
        while let Some(rel) = pdf[pos..].windows(6).position(|w| w == b"stream") {
            let st = pos + rel + 6;
            let data_start = if pdf.get(st) == Some(&b'\r') && pdf.get(st + 1) == Some(&b'\n') {
                st + 2
            } else if matches!(pdf.get(st), Some(b'\n' | b'\r')) {
                st + 1
            } else {
                pos = st;
                continue;
            };
            let Some(end_rel) = pdf[data_start..]
                .windows(9)
                .position(|w| w == b"endstream")
            else {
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
            }
            pos = data_start + end_rel + 9;
        }
        text
    }

    #[test]
    fn preprinted_check_omits_dollars_stops_asterisks_early_and_hides_class_on_vendor_stub() {
        let mut doc = VoucherCheckDoc {
            check_number: "2051".into(),
            date: NaiveDate::from_ymd_opt(2026, 4, 15).unwrap(),
            branding: CompanyBranding::minimal("Callahan Creek Farms LLC"),
            bank_name: Some("Heartland State Bank".into()),
            bank_account_label: Some("1100 Farm Checking".into()),
            payee_name: "Heartland Farmers Co-op".into(),
            payee_address_lines: vec!["800 Co-op Way".into(), "Boone, IA 50036".into()],
            amount: "1250.50".parse().unwrap(),
            currency: Currency::USD,
            memo: "Spring fertilizer".into(),
            stub_lines: vec![CheckStubLine {
                reference: "INV-440".into(),
                date: Some(NaiveDate::from_ymd_opt(2026, 4, 10).unwrap()),
                account_code: Some("6170".into()),
                description: "Anhydrous Ammonia".into(),
                class_or_enterprise: Some("Corn-North80".into()),
                amount: "1250.50".parse().unwrap(),
            }],
            micr: None,
            draw_form_guides: false,
            is_copy: false,
            is_void: false,
        };

        let pre_pdf = render_voucher_check_pdf(&doc).expect("render preprinted check");
        let pre_text = decompress_pdf_text(&pre_pdf);
        assert!(pre_text.contains("One Thousand Two Hundred Fifty and 50/100 ***"));
        assert!(!pre_text.contains("50/100 Dollars"));
        assert!(!pre_text.contains("***..."));

        assert!(!pre_text.contains("NON-NEGOTIABLE"));
        let mut copy = doc.clone();
        copy.is_copy = true;
        let text = decompress_pdf_text(&render_voucher_check_pdf(&copy).unwrap());
        assert!(text.contains("COPY") && text.contains("NON-NEGOTIABLE"));
        copy.is_copy = false;
        copy.is_void = true;
        let text = decompress_pdf_text(&render_voucher_check_pdf(&copy).unwrap());
        assert!(text.contains("VOID") && text.contains("NON-NEGOTIABLE"));

        let pre_padded = pad_check_words_with_asterisks(
            "One Thousand Two Hundred Fifty and 50/100",
            Font::Helvetica,
            9.2,
            455.0,
        );
        let blank_padded = pad_check_words_with_asterisks(
            "One Thousand Two Hundred Fifty and 50/100 Dollars",
            Font::Helvetica,
            9.2,
            540.0,
        );
        assert!(measure_text_width(&pre_padded, Font::Helvetica, 9.2) <= 455.0);
        assert!(
            measure_text_width(&pre_padded, Font::Helvetica, 9.2)
                < measure_text_width(&blank_padded, Font::Helvetica, 9.2) - 70.0
        );

        // Internal class/enterprise appears on Company File Copy only, omitted from Vendor Copy.
        assert_eq!(pre_text.matches("Corn-North80").count(), 1);
        assert_eq!(pre_text.matches("CLASS / ENTERPRISE").count(), 1);

        // Blank check stock mode prints a single "Dollars" suffix and accurate MICR footer copy.
        doc.draw_form_guides = true;
        let blank_pdf = render_voucher_check_pdf(&doc).expect("render blank check");
        let blank_text = decompress_pdf_text(&blank_pdf);
        assert!(blank_text.contains("One Thousand Two Hundred Fifty and 50/100 Dollars ***"));
        assert_eq!(blank_text.matches("Corn-North80").count(), 1);
        assert!(!blank_text.contains("Blank-stock layout"));
        assert!(!blank_text.contains("certified magnetic MICR"));
    }

    #[test]
    fn negative_stub_split_places_minus_before_currency_symbol() {
        assert_eq!(format_usd_signed("2500.00".parse().unwrap()), "$2,500.00");
        assert_eq!(format_usd_signed("-320.00".parse().unwrap()), "-$320.00");
        assert_eq!(format_usd_signed("-1250.50".parse().unwrap()), "-$1,250.50");
        assert_eq!(format_usd_signed("-0.00".parse().unwrap()), "$0.00");

        let doc = VoucherCheckDoc {
            check_number: "2052".into(),
            date: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            branding: CompanyBranding::minimal("Callahan Creek Farms LLC"),
            bank_name: Some("Heartland State Bank".into()),
            bank_account_label: Some("1100 Farm Checking".into()),
            payee_name: "Heartland Farmers Co-op".into(),
            payee_address_lines: vec!["800 Co-op Way".into(), "Boone, IA 50036".into()],
            amount: "2180.00".parse().unwrap(),
            currency: Currency::USD,
            memo: "Custom spraying net of patronage credit".into(),
            stub_lines: vec![
                CheckStubLine {
                    reference: "INV-501".into(),
                    date: Some(NaiveDate::from_ymd_opt(2026, 5, 28).unwrap()),
                    account_code: Some("6130".into()),
                    description: "Custom spraying".into(),
                    class_or_enterprise: Some("Corn-North80".into()),
                    amount: "2500.00".parse().unwrap(),
                },
                CheckStubLine {
                    reference: "CR-501".into(),
                    date: Some(NaiveDate::from_ymd_opt(2026, 5, 28).unwrap()),
                    account_code: Some("4130".into()),
                    description: "Patronage credit".into(),
                    class_or_enterprise: None,
                    amount: "-320.00".parse().unwrap(),
                },
            ],
            micr: None,
            draw_form_guides: true,
            is_copy: false,
            is_void: false,
        };

        let pdf = render_voucher_check_pdf(&doc).expect("render negative split check");
        let text = decompress_pdf_text(&pdf);
        assert_eq!(text.matches("-$320.00").count(), 2);
        assert!(!text.contains("$-320.00"));
        assert_eq!(text.matches("$2,500.00").count(), 2);
    }
}
