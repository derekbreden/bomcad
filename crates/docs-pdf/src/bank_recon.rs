//! Printable Bank Reconciliation Report PDF generator (`render_bank_recon_pdf`).
//!
//! Produces a CPA-ready reconciliation statement showing statement beginning/ending balances,
//! cleared deposits and payments, uncleared outstanding items, register balance, and an
//! explicit `Difference: $0.00` verification & sign-off block.

use bomcad_erp_core::{CompanyBranding, Currency};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use crate::pdf_writer::{
    Align, BadgeStyle, CellContent, Color, DocumentMeta, Font, PageSize, PdfDocument, TableColumn,
    TableRow,
};
use crate::{format_amount, PdfError, PdfResult};

/// Single cleared or uncleared bank/book transaction item on a reconciliation report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconLineItem {
    pub date: NaiveDate,
    pub reference: String,
    pub payee_or_description: String,
    /// Signed transaction amount: positive for deposits/credits, negative for payments/withdrawals.
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number: Option<String>,
}

/// Complete payload for rendering a CPA Bank Reconciliation Report PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankReconPdfDoc {
    pub report_id: String,
    pub branding: CompanyBranding,
    pub account_code: String,
    pub account_name: String,
    pub statement_period_start: NaiveDate,
    pub statement_period_end: NaiveDate,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_beginning_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_ending_balance: Decimal,
    #[serde(default)]
    pub cleared_deposits: Vec<ReconLineItem>,
    #[serde(default)]
    pub cleared_payments: Vec<ReconLineItem>,
    #[serde(default)]
    pub uncleared_items: Vec<ReconLineItem>,
    #[serde(with = "rust_decimal::serde::str")]
    pub register_balance: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciled_date: Option<NaiveDate>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

impl BankReconPdfDoc {
    fn round(&self, v: Decimal) -> Decimal {
        v.round_dp_with_strategy(
            self.currency.minor_units(),
            RoundingStrategy::MidpointNearestEven,
        )
    }

    pub fn cleared_deposits_total(&self) -> Decimal {
        self.round(self.cleared_deposits.iter().map(|i| i.amount.abs()).sum())
    }

    pub fn cleared_payments_total(&self) -> Decimal {
        self.round(self.cleared_payments.iter().map(|i| i.amount.abs()).sum())
    }

    pub fn cleared_balance(&self) -> Decimal {
        self.round(
            self.statement_beginning_balance + self.cleared_deposits_total()
                - self.cleared_payments_total(),
        )
    }

    pub fn reconciliation_difference(&self) -> Decimal {
        self.round(self.cleared_balance() - self.statement_ending_balance)
    }

    pub fn uncleared_net_total(&self) -> Decimal {
        self.round(self.uncleared_items.iter().map(|i| i.amount).sum())
    }

    pub fn deposits_in_transit(&self) -> Vec<&ReconLineItem> {
        self.uncleared_items
            .iter()
            .filter(|i| i.amount > Decimal::ZERO)
            .collect()
    }

    pub fn outstanding_checks_and_withdrawals(&self) -> Vec<&ReconLineItem> {
        self.uncleared_items
            .iter()
            .filter(|i| i.amount <= Decimal::ZERO)
            .collect()
    }

    pub fn deposits_in_transit_total(&self) -> Decimal {
        self.round(
            self.uncleared_items
                .iter()
                .filter(|i| i.amount > Decimal::ZERO)
                .map(|i| i.amount)
                .sum(),
        )
    }

    pub fn outstanding_checks_total(&self) -> Decimal {
        self.round(
            self.uncleared_items
                .iter()
                .filter(|i| i.amount <= Decimal::ZERO)
                .map(|i| i.amount.abs())
                .sum(),
        )
    }

    pub fn adjusted_register_balance(&self) -> Decimal {
        self.round(self.cleared_balance() + self.uncleared_net_total())
    }
}

/// Renders a white-label CPA Bank Reconciliation Report PDF with summary tie-out,
/// cleared deposit/payment schedules, uncleared outstanding items, and `Difference: $0.00` sign-off.
pub fn render_bank_recon_pdf(data: &BankReconPdfDoc) -> PdfResult<Vec<u8>> {
    if data.report_id.trim().is_empty() {
        return Err(PdfError::InvalidInput("report_id cannot be empty".into()));
    }
    if data.branding.legal_name.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "branding.legal_name cannot be empty".into(),
        ));
    }
    if data.account_code.trim().is_empty() {
        return Err(PdfError::InvalidInput(
            "account_code cannot be empty".into(),
        ));
    }
    if data.statement_period_end < data.statement_period_start {
        return Err(PdfError::InvalidInput(format!(
            "statement_period_end ({}) cannot precede statement_period_start ({})",
            data.statement_period_end, data.statement_period_start
        )));
    }

    let page_size = if data.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let mut meta = DocumentMeta::from_branding(
        format!(
            "Bank Reconciliation {} — {} ({})",
            data.statement_period_end, data.account_name, data.account_code
        ),
        format!(
            "{} · Bank Reconciliation {} · Period Ending {}",
            data.branding.legal_name, data.account_code, data.statement_period_end
        ),
        &data.branding,
    );
    meta.subject = format!(
        "Bank Reconciliation Report for {} ({}) through {}",
        data.account_name, data.account_code, data.statement_period_end
    );

    let mut doc = PdfDocument::new(page_size, meta);

    let cleared_dep = data.cleared_deposits_total();
    let cleared_pay = data.cleared_payments_total();
    let cleared_bal = data.cleared_balance();
    let diff = data.reconciliation_difference();
    let deposits_in_transit: Vec<ReconLineItem> = data
        .deposits_in_transit()
        .into_iter()
        .cloned()
        .collect();
    let outstanding_checks: Vec<ReconLineItem> = data
        .outstanding_checks_and_withdrawals()
        .into_iter()
        .cloned()
        .collect();
    let dit_total = data.deposits_in_transit_total();
    let oc_total = data.outstanding_checks_total();
    let uncleared_net = data.uncleared_net_total();
    let missing_statement = data.notes.iter().any(|n| {
        let low = n.to_ascii_lowercase();
        low.contains("no bank statement")
            || low.contains("missing statement")
            || low.contains("missing_statement")
            || low.contains("not imported")
    }) || (data.reconciled_date.is_none()
        && data.cleared_deposits.is_empty()
        && data.cleared_payments.is_empty()
        && data.statement_beginning_balance.is_zero()
        && data.statement_ending_balance.is_zero());
    let is_reconciled = data.reconciled_date.is_some() && !missing_statement && diff.is_zero();

    let fmt_ccy = |val: Decimal| format_recon_money(val, data.currency);
    let diff_text = if missing_statement {
        "N/A (No statement)".to_string()
    } else {
        format!("Difference: {}", fmt_ccy(diff))
    };

    let (status_badge, status_style) = if is_reconciled {
        ("RECONCILED", BadgeStyle::Pass)
    } else if missing_statement {
        ("UNRECONCILED", BadgeStyle::Neutral)
    } else if !diff.is_zero() {
        ("UNRECONCILED", BadgeStyle::Fail)
    } else {
        ("DRAFT — UNRECONCILED", BadgeStyle::Warn)
    };
    let diff_badge_style = if is_reconciled {
        BadgeStyle::Pass
    } else if missing_statement {
        BadgeStyle::Neutral
    } else if diff.is_zero() {
        BadgeStyle::Warn
    } else {
        BadgeStyle::Fail
    };
    let subtitle = format!(
        "Account {} ({}) · Statement Period {} to {}",
        data.account_name,
        data.account_code,
        data.statement_period_start,
        data.statement_period_end
    );

    doc.draw_header_banner(
        "BANK RECONCILIATION REPORT",
        &data.report_id,
        &subtitle,
        &[
            (status_badge, status_style),
            (diff_text.as_str(), diff_badge_style),
        ],
        None,
        Some(&data.report_id),
    )?;

    // Prominent Page 1 status alert banner whenever the reconciliation is not finalized to $0.00.
    if !is_reconciled {
        let banner_h = 32.0;
        let cw = doc.content_width();
        let x = doc.margin_left();
        let y_top = doc.cursor_y();
        let y_bottom = y_top - banner_h;
        let (bg, border, heading) = if missing_statement {
            (
                Color::from_rgb8(0xF1, 0xF5, 0xF9),
                Color::from_rgb8(0x47, 0x55, 0x69),
                "DRAFT — UNRECONCILED (NO BANK STATEMENT IMPORTED)",
            )
        } else if !diff.is_zero() {
            (
                Color::from_rgb8(0xFE, 0xE2, 0xE2),
                Color::from_rgb8(0x99, 0x1B, 0x1B),
                "UNRECONCILED — STATEMENT DIFFERENCE MUST BE RESOLVED BEFORE PERIOD CLOSE",
            )
        } else {
            (
                Color::from_rgb8(0xFE, 0xF3, 0xC7),
                Color::from_rgb8(0x92, 0x40, 0x0E),
                "DRAFT — UNRECONCILED (PENDING FINAL RECONCILIATION SIGN-OFF)",
            )
        };
        let detail = if missing_statement {
            "Import a bank statement or enter and finalize the statement ending balance to reconcile this period."
                .to_string()
        } else if !diff.is_zero() {
            format!(
                "Cleared balance {} differs from statement ending balance {} by {}.",
                fmt_ccy(cleared_bal),
                fmt_ccy(data.statement_ending_balance),
                fmt_ccy(diff)
            )
        } else {
            "Cleared balance equals the statement ending balance ($0.00 difference), but this reconciliation has not yet been finalized."
                .to_string()
        };
        doc.draw_rect(x, y_bottom, cw, banner_h, Some(bg), Some((border, 1.0)));
        doc.draw_rect(x, y_bottom, 4.0, banner_h, Some(border), None);
        doc.draw_text(x + 10.0, y_top - 12.5, heading, Font::HelveticaBold, 8.2, border);
        doc.draw_text(x + 10.0, y_top - 24.0, &detail, Font::Helvetica, 7.6, border);
        doc.set_cursor_y(y_bottom - 8.0);
    }

    let stmt_end_display = if missing_statement {
        "N/A (No statement)".to_string()
    } else {
        fmt_ccy(data.statement_ending_balance)
    };
    doc.draw_kv_strip(&[
        (
            "Account",
            format!("{} — {}", data.account_code, data.account_name),
        ),
        (
            "Statement Period",
            format!(
                "{} to {}",
                data.statement_period_start, data.statement_period_end
            ),
        ),
        ("Beginning Balance", fmt_ccy(data.statement_beginning_balance)),
        ("Ending Balance", stmt_end_display.clone()),
        ("Register Balance", fmt_ccy(data.register_balance)),
    ]);

    // 1. Summary Reconciliation Schedule.
    doc.draw_section_heading("Reconciliation Summary");
    let sum_cols = vec![
        TableColumn::new("Reconciliation Line", 340.0, Align::Left),
        TableColumn::new("Items", 70.0, Align::Right),
        TableColumn::new("Amount", 130.0, Align::Right),
    ];
    let diff_row_badge = if is_reconciled {
        CellContent::Badge("OK".into(), BadgeStyle::Pass)
    } else if missing_statement {
        CellContent::Badge("N/A".into(), BadgeStyle::Neutral)
    } else if diff.is_zero() {
        CellContent::Badge("DRAFT".into(), BadgeStyle::Warn)
    } else {
        CellContent::Badge("DIFF".into(), BadgeStyle::Fail)
    };
    let diff_row_amount = if missing_statement {
        CellContent::Text("N/A (No statement)".into())
    } else {
        CellContent::Bold(fmt_ccy(diff))
    };
    let sum_rows = vec![
        TableRow::new(vec![
            CellContent::Bold("Statement Beginning Balance".into()),
            CellContent::Monospace("-".into()),
            CellContent::Monospace(fmt_ccy(data.statement_beginning_balance)),
        ]),
        TableRow::new(vec![
            CellContent::Text("Plus: Cleared Deposits & Credits".into()),
            CellContent::Monospace(data.cleared_deposits.len().to_string()),
            CellContent::Monospace(fmt_ccy(cleared_dep)),
        ]),
        TableRow::new(vec![
            CellContent::Text("Less: Cleared Checks & Payments".into()),
            CellContent::Monospace(data.cleared_payments.len().to_string()),
            CellContent::Monospace(fmt_ccy(cleared_pay.abs())),
        ]),
        TableRow::new(vec![
            CellContent::Bold("Cleared Balance".into()),
            CellContent::Monospace(
                (data.cleared_deposits.len() + data.cleared_payments.len()).to_string(),
            ),
            CellContent::Bold(fmt_ccy(cleared_bal)),
        ]),
        TableRow::new(vec![
            CellContent::Bold("Statement Ending Balance".into()),
            CellContent::Monospace("-".into()),
            if missing_statement {
                CellContent::Text(stmt_end_display)
            } else {
                CellContent::Bold(stmt_end_display)
            },
        ]),
        TableRow::new(vec![
            CellContent::Bold("Reconciliation Difference (Cleared - Statement Ending)".into()),
            diff_row_badge,
            diff_row_amount,
        ]),
        TableRow::new(vec![
            CellContent::Text("Plus: Deposits in Transit (Uncleared Inflows)".into()),
            CellContent::Monospace(deposits_in_transit.len().to_string()),
            CellContent::Monospace(fmt_ccy(dit_total)),
        ]),
        TableRow::new(vec![
            CellContent::Text("Less: Outstanding Checks & Withdrawals (Uncleared Outflows)".into()),
            CellContent::Monospace(outstanding_checks.len().to_string()),
            CellContent::Monospace(fmt_ccy(oc_total.abs())),
        ]),
        TableRow::new(vec![
            CellContent::Text("Net Uncleared Book Items (Deposits in Transit - Outstanding Checks)".into()),
            CellContent::Monospace(data.uncleared_items.len().to_string()),
            CellContent::Monospace(fmt_ccy(uncleared_net)),
        ]),
        TableRow::new(vec![
            CellContent::Bold("Adjusted Book Balance (Cleared + Net Uncleared)".into()),
            CellContent::Monospace("-".into()),
            CellContent::Bold(fmt_ccy(data.adjusted_register_balance())),
        ]),
        TableRow::new(vec![
            CellContent::Bold("Register Balance (GL Book Balance as of Period End)".into()),
            CellContent::Monospace("-".into()),
            CellContent::Bold(fmt_ccy(data.register_balance)),
        ]),
    ];
    doc.draw_table(&sum_cols, &sum_rows);

    // 2. Cleared Deposits & Credits.
    doc.draw_section_heading(&format!(
        "Cleared Deposits & Credits ({} items · {})",
        data.cleared_deposits.len(),
        fmt_ccy(cleared_dep)
    ));
    draw_recon_items_table(
        &mut doc,
        &data.cleared_deposits,
        data.currency,
        "No cleared deposits in period.",
        None,
    );

    // 3. Cleared Checks & Payments.
    doc.draw_section_heading(&format!(
        "Cleared Checks & Payments ({} items · {})",
        data.cleared_payments.len(),
        fmt_ccy(-cleared_pay)
    ));
    draw_recon_items_table(
        &mut doc,
        &data.cleared_payments,
        data.currency,
        "No cleared payments in period.",
        None,
    );

    // 4. Deposits in Transit (positive uncleared inflows).
    doc.draw_section_heading(&format!(
        "Deposits in Transit as of {} ({} items · {})",
        data.statement_period_end,
        deposits_in_transit.len(),
        fmt_ccy(dit_total)
    ));
    draw_recon_items_table(
        &mut doc,
        &deposits_in_transit,
        data.currency,
        "No deposits in transit as of statement cutoff.",
        Some(("Subtotal — Deposits in Transit", dit_total)),
    );

    // 5. Outstanding Checks & Withdrawals (negative uncleared outflows).
    doc.draw_section_heading(&format!(
        "Outstanding Checks & Withdrawals as of {} ({} items · {})",
        data.statement_period_end,
        outstanding_checks.len(),
        fmt_ccy(-oc_total)
    ));
    draw_recon_items_table(
        &mut doc,
        &outstanding_checks,
        data.currency,
        "No outstanding checks or withdrawals as of statement cutoff.",
        Some(("Subtotal — Outstanding Checks & Withdrawals", -oc_total)),
    );

    // 6. CPA Verification & Sign-Off Block.
    let status_summary_line = if missing_statement {
        "Difference: N/A (No statement) — No bank statement imported for this period; book activity is listed above."
            .to_string()
    } else {
        format!(
            "{} — Cleared Balance {} vs. Statement Ending Balance {} ({}).",
            diff_text,
            fmt_ccy(cleared_bal),
            fmt_ccy(data.statement_ending_balance),
            if is_reconciled {
                "Verified balanced to $0.00"
            } else {
                "Investigation required before closing period"
            }
        )
    };
    let mut callout_lines = vec![
        status_summary_line,
        format!(
            "Net Reconciliation Math: Cleared {} + Deposits in Transit {} - Outstanding Checks {} = Adjusted Book {} | GL Register: {}",
            fmt_ccy(cleared_bal),
            fmt_ccy(dit_total),
            fmt_ccy(oc_total),
            fmt_ccy(data.adjusted_register_balance()),
            fmt_ccy(data.register_balance)
        ),
    ];
    callout_lines.extend(data.notes.iter().cloned());
    doc.draw_callout_box("CPA Verification Summary", &callout_lines);

    doc.draw_signature_block(&[
        ("Prepared By", data.prepared_by.clone()),
        ("CPA / Reviewer Sign-Off", data.reviewed_by.clone()),
        (
            "Date Reconciled",
            data.reconciled_date.map(|d| d.to_string()),
        ),
    ]);

    doc.finish()
}

fn draw_recon_items_table(
    doc: &mut PdfDocument,
    items: &[ReconLineItem],
    currency: Currency,
    empty_label: &str,
    subtotal_row: Option<(&str, Decimal)>,
) {
    let cols = vec![
        TableColumn::new("Date", 74.0, Align::Left),
        TableColumn::new("Ref / Entry", 94.0, Align::Left),
        TableColumn::new("Check #", 64.0, Align::Center),
        TableColumn::new("Payee / Description", 216.0, Align::Left),
        TableColumn::new("Amount", 92.0, Align::Right),
    ];
    let mut rows: Vec<TableRow> = if items.is_empty() {
        vec![TableRow::texts(["-", "-", "-", empty_label, "-"])]
    } else {
        items
            .iter()
            .map(|item| {
                let payee_label = if !item.payee_or_description.trim().is_empty() {
                    item.payee_or_description.trim().to_string()
                } else if !item.reference.trim().is_empty() {
                    item.reference.trim().to_string()
                } else {
                    "Unlabeled Transaction".to_string()
                };
                TableRow::new(vec![
                    CellContent::Monospace(item.date.to_string()),
                    CellContent::Monospace(item.reference.clone()),
                    CellContent::Monospace(
                        item.check_number
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("-")
                            .to_string(),
                    ),
                    CellContent::Text(payee_label),
                    CellContent::Monospace(format_recon_money(item.amount, currency)),
                ])
            })
            .collect()
    };
    if !items.is_empty()
        && let Some((label, subtotal)) = subtotal_row
    {
        rows.push(TableRow::new(vec![
            CellContent::Text(String::new()),
            CellContent::Text(String::new()),
            CellContent::Text(String::new()),
            CellContent::Bold(label.to_string()),
            CellContent::Bold(format_recon_money(subtotal, currency)),
        ]));
    }
    doc.draw_table(&cols, &rows);
}

fn format_recon_money(amount: Decimal, currency: Currency) -> String {
    let rounded = amount.round_dp_with_strategy(
        currency.minor_units(),
        RoundingStrategy::MidpointNearestEven,
    );
    let neg = rounded.is_sign_negative() && !rounded.is_zero();
    let abs_fmt = format_amount(rounded.abs(), currency);
    if currency == Currency::USD {
        if neg {
            format!("-${abs_fmt}")
        } else {
            format!("${abs_fmt}")
        }
    } else if neg {
        format!("-{abs_fmt} {currency}")
    } else {
        format!("{abs_fmt} {currency}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    fn decompress_pdf_text(pdf: &[u8]) -> String {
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
    fn missing_statement_draft_shows_neutral_na_and_splits_deposits_in_transit_from_outstanding_checks()
    {
        let doc = BankReconPdfDoc {
            report_id: "RECON-1100-2025-12".into(),
            branding: CompanyBranding::minimal("Callahan Creek Farms LLC"),
            account_code: "1100".into(),
            account_name: "Farm Checking".into(),
            statement_period_start: NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            statement_period_end: NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            currency: Currency::USD,
            statement_beginning_balance: Decimal::ZERO,
            statement_ending_balance: Decimal::ZERO,
            cleared_deposits: vec![],
            cleared_payments: vec![],
            uncleared_items: vec![
                ReconLineItem {
                    date: NaiveDate::from_ymd_opt(2025, 12, 30).unwrap(),
                    reference: "DEP-901".into(),
                    payee_or_description: "ADM Grain Deposit".into(),
                    amount: "18500.00".parse().unwrap(),
                    check_number: None,
                },
                ReconLineItem {
                    date: NaiveDate::from_ymd_opt(2025, 12, 29).unwrap(),
                    reference: "CHK-2099".into(),
                    payee_or_description: "Van Wall Equipment".into(),
                    amount: "-1250.00".parse().unwrap(),
                    check_number: Some("2099".into()),
                },
            ],
            register_balance: "17250.00".parse().unwrap(),
            prepared_by: Some("Jerry Callahan".into()),
            reviewed_by: None,
            reconciled_date: None,
            notes: vec!["No bank statement was imported for this account through the cutoff date.".into()],
            page_size_a4: false,
        };

        assert_eq!(doc.deposits_in_transit().len(), 1);
        assert_eq!(doc.outstanding_checks_and_withdrawals().len(), 1);
        assert_eq!(doc.deposits_in_transit_total(), "18500.00".parse::<Decimal>().unwrap());
        assert_eq!(doc.outstanding_checks_total(), "1250.00".parse::<Decimal>().unwrap());
        assert_eq!(doc.uncleared_net_total(), "17250.00".parse::<Decimal>().unwrap());

        let pdf = render_bank_recon_pdf(&doc).expect("render missing statement bank recon");
        let text = decompress_pdf_text(&pdf);
        assert!(text.contains("N/A \\(No statement\\)"), "{text}");
        assert!(!text.contains("(DIFF) Tj"), "{text}");
        assert!(text.contains("Deposits in Transit"));
        assert!(text.contains("Outstanding Checks & Withdrawals"));
        assert!(text.contains("Subtotal"));
        assert!(text.contains("ADM Grain Deposit"));
        assert!(text.contains("Van Wall Equipment"));
        assert!(text.contains("book activity is listed above."));
        assert!(!text.contains("listed below."));
        assert!(
            text.contains("(Less: Outstanding Checks & Withdrawals \\(Uncleared Outflows\\)) Tj"),
            "{text}"
        );
        let summary_row_start = text
            .find("Less: Outstanding Checks & Withdrawals")
            .expect("summary row for outstanding checks");
        let next_row_start = text[summary_row_start..]
            .find("Net Uncleared Book Items")
            .expect("summary row for net uncleared items");
        let summary_row_slice = &text[summary_row_start..summary_row_start + next_row_start];
        assert!(summary_row_slice.contains("($1,250.00)"), "{summary_row_slice}");
        assert!(!summary_row_slice.contains("(-$1,250.00)"), "{summary_row_slice}");
    }

    #[test]
    fn summary_less_rows_render_positive_magnitudes_without_double_negatives() {
        let doc = BankReconPdfDoc {
            report_id: "RECON-1100-2026-06".into(),
            branding: CompanyBranding::minimal("Callahan Creek Farms LLC"),
            account_code: "1100".into(),
            account_name: "Farm Checking".into(),
            statement_period_start: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            statement_period_end: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
            currency: Currency::USD,
            statement_beginning_balance: "10000.00".parse().unwrap(),
            statement_ending_balance: "12050.00".parse().unwrap(),
            cleared_deposits: vec![ReconLineItem {
                date: NaiveDate::from_ymd_opt(2026, 6, 8).unwrap(),
                reference: "DEP-100".into(),
                payee_or_description: "ADM Grain".into(),
                amount: "4500.00".parse().unwrap(),
                check_number: None,
            }],
            cleared_payments: vec![ReconLineItem {
                date: NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
                reference: "CHK-1042".into(),
                payee_or_description: "Cedar Valley Co-op".into(),
                amount: "-2450.00".parse().unwrap(),
                check_number: Some("1042".into()),
            }],
            uncleared_items: vec![ReconLineItem {
                date: NaiveDate::from_ymd_opt(2026, 6, 29).unwrap(),
                reference: "CHK-1043".into(),
                payee_or_description: "Midwest Implement Repair".into(),
                amount: "-500.00".parse().unwrap(),
                check_number: Some("1043".into()),
            }],
            register_balance: "11550.00".parse().unwrap(),
            prepared_by: Some("Kari B.".into()),
            reviewed_by: None,
            reconciled_date: Some(NaiveDate::from_ymd_opt(2026, 7, 1).unwrap()),
            notes: vec![],
            page_size_a4: false,
        };

        let pdf = render_bank_recon_pdf(&doc).expect("render reconciled bank recon");
        let text = decompress_pdf_text(&pdf);

        let cleared_pay_start = text
            .find("Less: Cleared Checks & Payments")
            .expect("cleared checks summary row");
        let cleared_bal_rel = text[cleared_pay_start..]
            .find("Cleared Balance")
            .expect("cleared balance row");
        let cleared_pay_slice = &text[cleared_pay_start..cleared_pay_start + cleared_bal_rel];
        assert!(cleared_pay_slice.contains("($2,450.00)"), "{cleared_pay_slice}");
        assert!(!cleared_pay_slice.contains("(-$2,450.00)"), "{cleared_pay_slice}");

        let oc_start = text
            .find("Less: Outstanding Checks & Withdrawals")
            .expect("outstanding checks summary row");
        let net_rel = text[oc_start..]
            .find("Net Uncleared Book Items")
            .expect("net uncleared row");
        let oc_slice = &text[oc_start..oc_start + net_rel];
        assert!(oc_slice.contains("($500.00)"), "{oc_slice}");
        assert!(!oc_slice.contains("(-$500.00)"), "{oc_slice}");
    }
}
