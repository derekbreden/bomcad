//! Pure-Rust 3-Part US Laser Voucher Check PDF generator (`render_voucher_check_pdf`).
//!
//! Implements standard US 8.5" x 11" Check-on-Top + 2 Remittance Stubs layout:
//! - Part 1 (Top 3.5", `y = 540..792 pt`): Negotiable Check Face (Payer branding, Check #,
//!   Date, Payee, Numeric Amount with check-protection asterisks, Spelled-out Words Amount,
//!   Payee Window Address, Memo, Authorized Signature Line, optional MICR line at 5/8" above perf).
//! - Part 2 (Middle 3.5", `y = 288..540 pt`): Vendor / Payee Remittance Advice Stub with multi-line splits.
//! - Part 3 (Bottom 4.0", `y = 0..288 pt`): Company File / Accounting Voucher Stub with GL accounts & classes.

use bomcad_erp_core::{CompanyBranding, Currency};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    truncate_to_width, Align, Color, DocumentMeta, Font, PageSize, PdfDocument, BORDER_LIGHT,
    SLATE_DARK, SLATE_MUTED, TEAL_ACCENT, TEAL_LIGHT_BG, WHITE, ZEBRA_BG,
};
use crate::{format_decimal_grouped, PdfError, PdfResult};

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
pub fn render_voucher_check_pdf(data: &VoucherCheckDoc) -> PdfResult<Vec<u8>> {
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

    let words_amount = amount_to_check_words(rounded_amt)?;
    let numeric_formatted = format_decimal_grouped(rounded_amt, 2);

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

    // =========================================================================
    // PART 1: TOP CHECK FACE (3.5" = 252 pt: y = 540.0 .. 792.0)
    // =========================================================================
    const PERF_1_Y: f64 = 540.0;
    const PERF_2_Y: f64 = 288.0;
    let margin = 36.0;
    let right = PageSize::Letter.width() - margin; // 576.0

    if data.draw_form_guides {
        doc.draw_rect(
            margin - 8.0,
            PERF_1_Y + 6.0,
            right - margin + 16.0,
            240.0,
            Some(WHITE),
            Some((BORDER_LIGHT, 0.6)),
        );
        doc.draw_dashed_line(18.0, PERF_1_Y, 594.0, PERF_1_Y, BORDER_LIGHT, 0.7, 4.0, 4.0);
        doc.draw_dashed_line(18.0, PERF_2_Y, 594.0, PERF_2_Y, BORDER_LIGHT, 0.7, 4.0, 4.0);
    }

    // Top-left payer company branding block.
    doc.draw_text(
        margin,
        766.0,
        &truncate_to_width(&data.branding.legal_name, Font::HelveticaBold, 10.5, 250.0),
        Font::HelveticaBold,
        10.5,
        SLATE_DARK,
    );
    let mut payer_y = 754.0;
    if !data.branding.street.trim().is_empty() {
        doc.draw_text(
            margin,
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
        doc.draw_text(margin, payer_y, &city_line, Font::Helvetica, 8.0, SLATE_MUTED);
        payer_y -= 10.0;
    }
    if !data.branding.phone.trim().is_empty() {
        doc.draw_text(
            margin,
            payer_y,
            data.branding.phone.trim(),
            Font::Helvetica,
            7.5,
            SLATE_MUTED,
        );
    }

    // Center-top Bank Name (if provided).
    if let Some(ref bank) = data.bank_name
        && !bank.trim().is_empty()
    {
        doc.draw_text_aligned(
            265.0,
            766.0,
            175.0,
            bank.trim(),
            Font::HelveticaBold,
            8.5,
            SLATE_MUTED,
            Align::Center,
        );
    }

    // Top-right Check Number & Date.
    doc.draw_text_aligned(
        456.0,
        766.0,
        120.0,
        &format!("CHECK NO. {}", data.check_number),
        Font::HelveticaBold,
        10.0,
        SLATE_DARK,
        Align::Right,
    );
    doc.draw_text(448.0, 738.0, "DATE", Font::HelveticaBold, 7.2, SLATE_MUTED);
    doc.draw_text_aligned(
        476.0,
        738.0,
        100.0,
        &data.date.format("%Y-%m-%d").to_string(),
        Font::Courier,
        9.5,
        SLATE_DARK,
        Align::Right,
    );
    doc.draw_line(476.0, 735.0, right, 735.0, SLATE_MUTED, 0.6);

    // Pay To The Order Of line & Numeric Amount Box.
    doc.draw_text(
        margin,
        703.0,
        "PAY TO THE",
        Font::HelveticaBold,
        6.8,
        SLATE_MUTED,
    );
    doc.draw_text(
        margin,
        694.5,
        "ORDER OF",
        Font::HelveticaBold,
        6.8,
        SLATE_MUTED,
    );
    doc.draw_text(
        98.0,
        696.0,
        &truncate_to_width(&data.payee_name, Font::HelveticaBold, 10.5, 342.0),
        Font::HelveticaBold,
        10.5,
        SLATE_DARK,
    );
    doc.draw_line(94.0, 692.0, 446.0, 692.0, SLATE_DARK, 0.7);

    // Numeric amount box (`$ **2,450.00`).
    doc.draw_text(452.0, 696.0, "$", Font::HelveticaBold, 11.0, SLATE_DARK);
    doc.draw_rect(
        463.0,
        688.0,
        113.0,
        21.0,
        Some(ZEBRA_BG),
        Some((SLATE_DARK, 0.8)),
    );
    doc.draw_text_aligned(
        466.0,
        694.5,
        106.0,
        &format!("**{numeric_formatted}"),
        Font::Courier,
        10.0,
        SLATE_DARK,
        Align::Right,
    );

    // Spelled-out Words Amount line.
    let words_padded = format!("{words_amount} ********************************");
    doc.draw_text(
        margin,
        663.0,
        &truncate_to_width(&words_padded, Font::Helvetica, 9.2, 488.0),
        Font::Helvetica,
        9.2,
        SLATE_DARK,
    );
    doc.draw_line(margin, 659.0, 526.0, 659.0, SLATE_DARK, 0.7);
    doc.draw_text_aligned(
        528.0,
        663.0,
        48.0,
        "DOLLARS",
        Font::HelveticaBold,
        7.5,
        SLATE_MUTED,
        Align::Right,
    );

    // Payee mailing address (window-envelope position: x = 72, y = 640..606).
    let mut addr_y = 640.0;
    doc.draw_text(
        72.0,
        addr_y,
        &truncate_to_width(&data.payee_name, Font::Helvetica, 8.5, 250.0),
        Font::Helvetica,
        8.5,
        SLATE_DARK,
    );
    addr_y -= 10.5;
    for line in data.payee_address_lines.iter().take(3) {
        if !line.trim().is_empty() {
            doc.draw_text(
                72.0,
                addr_y,
                &truncate_to_width(line.trim(), Font::Helvetica, 8.2, 250.0),
                Font::Helvetica,
                8.2,
                SLATE_DARK,
            );
            addr_y -= 10.2;
        }
    }

    // Memo & Authorized Signature line.
    doc.draw_text(margin, 584.0, "MEMO", Font::HelveticaBold, 7.0, SLATE_MUTED);
    if !data.memo.trim().is_empty() {
        doc.draw_text(
            margin + 30.0,
            584.0,
            &truncate_to_width(data.memo.trim(), Font::Helvetica, 8.2, 260.0),
            Font::Helvetica,
            8.2,
            SLATE_DARK,
        );
    }
    doc.draw_line(margin + 28.0, 581.0, 326.0, 581.0, SLATE_MUTED, 0.6);

    doc.draw_line(356.0, 581.0, right, 581.0, SLATE_DARK, 0.8);
    doc.draw_text_aligned(
        356.0,
        571.0,
        right - 356.0,
        "AUTHORIZED SIGNATURE",
        Font::HelveticaBold,
        6.8,
        SLATE_MUTED,
        Align::Center,
    );

    // VOID stamp when `is_void == true`.
    if data.is_void {
        doc.draw_rect(
            236.0,
            618.0,
            140.0,
            30.0,
            Some(Color::from_rgb8(0xFE, 0xE2, 0xE2)),
            Some((Color::from_rgb8(0x99, 0x1B, 0x1B), 1.5)),
        );
        doc.draw_text_aligned(
            236.0,
            627.0,
            140.0,
            "VOID — NON-NEGOTIABLE",
            Font::HelveticaBold,
            9.5,
            Color::from_rgb8(0x99, 0x1B, 0x1B),
            Align::Center,
        );
    }

    // Optional MICR line in ANSI X9.13 clear band (~5/8" above perforation, y = 554).
    if let Some(ref micr) = data.micr {
        let chk_field = micr
            .check_number
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(data.check_number.trim());
        let routing = micr.routing_number.trim();
        let account = micr.account_number.trim();
        let micr_str = format!("C{chk_field}C   A{routing}A   {account}C");
        doc.draw_text(72.0, 554.0, &micr_str, Font::Courier, 11.0, SLATE_DARK);
    }

    // =========================================================================
    // PART 2: MIDDLE REMITTANCE STUB — VENDOR COPY (y = 288.0 .. 540.0)
    // =========================================================================
    draw_voucher_stub(
        &mut doc,
        data,
        &numeric_formatted,
        PERF_1_Y - 14.0,
        PERF_2_Y + 12.0,
        "REMITTANCE ADVICE — VENDOR COPY",
        false,
    );

    // =========================================================================
    // PART 3: BOTTOM REMITTANCE STUB — COMPANY FILE COPY (y = 0.0 .. 288.0)
    // =========================================================================
    draw_voucher_stub(
        &mut doc,
        data,
        &numeric_formatted,
        PERF_2_Y - 14.0,
        24.0,
        "CHECK VOUCHER — COMPANY FILE COPY",
        true,
    );

    doc.finish()
}

fn draw_voucher_stub(
    doc: &mut PdfDocument,
    data: &VoucherCheckDoc,
    numeric_formatted: &str,
    top_y: f64,
    bottom_y: f64,
    stub_title: &str,
    include_account_details: bool,
) {
    let margin = 36.0;
    let cw = PageSize::Letter.width() - 2.0 * margin; // 540.0
    let right = margin + cw;

    // Header bar.
    doc.draw_rect(margin, top_y - 18.0, cw, 18.0, Some(TEAL_LIGHT_BG), None);
    doc.draw_line(margin, top_y - 18.0, right, top_y - 18.0, TEAL_ACCENT, 1.0);
    doc.draw_text(
        margin + 6.0,
        top_y - 12.5,
        &truncate_to_width(&data.branding.legal_name, Font::HelveticaBold, 8.5, 220.0),
        Font::HelveticaBold,
        8.5,
        SLATE_DARK,
    );
    doc.draw_text_aligned(
        margin + 180.0,
        top_y - 12.5,
        220.0,
        stub_title,
        Font::HelveticaBold,
        7.5,
        TEAL_ACCENT,
        Align::Center,
    );
    doc.draw_text_aligned(
        right - 130.0,
        top_y - 12.5,
        124.0,
        &format!("Check #{} · {}", data.check_number, data.date),
        Font::Courier,
        7.8,
        SLATE_DARK,
        Align::Right,
    );

    // Payee + summary strip.
    let info_y = top_y - 32.0;
    doc.draw_text(
        margin + 4.0,
        info_y,
        &format!("Payee: {}", data.payee_name),
        Font::HelveticaBold,
        8.2,
        SLATE_DARK,
    );
    if include_account_details
        && let Some(ref acct_lbl) = data.bank_account_label
        && !acct_lbl.trim().is_empty()
    {
        doc.draw_text(
            margin + 230.0,
            info_y,
            &format!("Bank Account: {}", acct_lbl.trim()),
            Font::Helvetica,
            7.8,
            SLATE_MUTED,
        );
    }
    doc.draw_text_aligned(
        right - 140.0,
        info_y,
        136.0,
        &format!("Total: ${numeric_formatted} {}", data.currency),
        Font::HelveticaBold,
        8.5,
        SLATE_DARK,
        Align::Right,
    );

    // Table header inside stub.
    let tbl_top = info_y - 10.0;
    let hdr_h = 15.0;
    doc.draw_rect(margin, tbl_top - hdr_h, cw, hdr_h, Some(ZEBRA_BG), Some((BORDER_LIGHT, 0.5)));
    let col_ref_x = margin + 4.0;
    let col_date_x = margin + 84.0;
    let col_acct_x = margin + 144.0;
    let col_desc_x = if include_account_details {
        margin + 218.0
    } else {
        margin + 148.0
    };
    let col_class_x = margin + 392.0;
    let col_amt_x = margin + 458.0;

    doc.draw_text(col_ref_x, tbl_top - 10.5, "REF / BILL", Font::HelveticaBold, 6.8, TEAL_ACCENT);
    doc.draw_text(col_date_x, tbl_top - 10.5, "DATE", Font::HelveticaBold, 6.8, TEAL_ACCENT);
    if include_account_details {
        doc.draw_text(col_acct_x, tbl_top - 10.5, "ACCOUNT", Font::HelveticaBold, 6.8, TEAL_ACCENT);
    }
    doc.draw_text(col_desc_x, tbl_top - 10.5, "DESCRIPTION", Font::HelveticaBold, 6.8, TEAL_ACCENT);
    doc.draw_text(col_class_x, tbl_top - 10.5, "CLASS", Font::HelveticaBold, 6.8, TEAL_ACCENT);
    doc.draw_text_aligned(
        col_amt_x,
        tbl_top - 10.5,
        right - col_amt_x - 4.0,
        "AMOUNT",
        Font::HelveticaBold,
        6.8,
        TEAL_ACCENT,
        Align::Right,
    );

    let mut row_y = tbl_top - hdr_h - 12.0;
    let row_step = 13.5;
    let min_row_y = bottom_y + 24.0;
    let desc_max_w = (col_class_x - col_desc_x - 8.0).max(80.0);

    if data.stub_lines.is_empty() {
        let memo_txt = if data.memo.trim().is_empty() {
            "Direct Payment".to_string()
        } else {
            data.memo.trim().to_string()
        };
        doc.draw_text(col_ref_x, row_y, &data.check_number, Font::Courier, 7.5, SLATE_DARK);
        doc.draw_text(col_date_x, row_y, &data.date.to_string(), Font::Courier, 7.5, SLATE_DARK);
        doc.draw_text(
            col_desc_x,
            row_y,
            &truncate_to_width(&memo_txt, Font::Helvetica, 7.8, desc_max_w),
            Font::Helvetica,
            7.8,
            SLATE_DARK,
        );
        doc.draw_text_aligned(
            col_amt_x,
            row_y,
            right - col_amt_x - 4.0,
            &format!("${numeric_formatted}"),
            Font::Courier,
            7.8,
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
                &truncate_to_width(&line.reference, Font::Courier, 7.4, 76.0),
                Font::Courier,
                7.4,
                SLATE_DARK,
            );
            let dt = line
                .date
                .map(|d| d.to_string())
                .unwrap_or_else(|| data.date.to_string());
            doc.draw_text(col_date_x, row_y, &dt, Font::Courier, 7.4, SLATE_DARK);
            if include_account_details {
                let acct = line.account_code.as_deref().unwrap_or("-");
                doc.draw_text(
                    col_acct_x,
                    row_y,
                    &truncate_to_width(acct, Font::Courier, 7.4, 68.0),
                    Font::Courier,
                    7.4,
                    SLATE_DARK,
                );
            }
            doc.draw_text(
                col_desc_x,
                row_y,
                &truncate_to_width(&line.description, Font::Helvetica, 7.6, desc_max_w),
                Font::Helvetica,
                7.6,
                SLATE_DARK,
            );
            if let Some(ref cls) = line.class_or_enterprise {
                doc.draw_text(
                    col_class_x,
                    row_y,
                    &truncate_to_width(cls, Font::Helvetica, 7.2, 62.0),
                    Font::Helvetica,
                    7.2,
                    SLATE_MUTED,
                );
            }
            doc.draw_text_aligned(
                col_amt_x,
                row_y,
                right - col_amt_x - 4.0,
                &format!("${}", format_decimal_grouped(line.amount, 2)),
                Font::Courier,
                7.6,
                SLATE_DARK,
                Align::Right,
            );
            doc.draw_line(margin, row_y - 3.5, right, row_y - 3.5, BORDER_LIGHT, 0.3);
            row_y -= row_step;
            shown += 1;
        }
    }

    // Bottom memo & total line of stub.
    let footer_y = bottom_y + 6.0;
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
}
