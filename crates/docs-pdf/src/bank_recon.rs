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
    Align, BadgeStyle, CellContent, DocumentMeta, PageSize, PdfDocument, TableColumn, TableRow,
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
    let uncleared_net = data.uncleared_net_total();
    let is_reconciled = diff.is_zero();

    let fmt_ccy = |val: Decimal| format_recon_money(val, data.currency);
    let diff_text = format!("Difference: {}", fmt_ccy(diff));

    let (status_badge, status_style) = if is_reconciled {
        ("RECONCILED", BadgeStyle::Pass)
    } else {
        ("UNRECONCILED", BadgeStyle::Fail)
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
            (
                diff_text.as_str(),
                if is_reconciled {
                    BadgeStyle::Pass
                } else {
                    BadgeStyle::Fail
                },
            ),
        ],
        None,
        Some(&data.report_id),
    )?;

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
        ("Ending Balance", fmt_ccy(data.statement_ending_balance)),
        ("Register Balance", fmt_ccy(data.register_balance)),
    ]);

    // 1. Summary Reconciliation Schedule.
    doc.draw_section_heading("Reconciliation Summary");
    let sum_cols = vec![
        TableColumn::new("Reconciliation Line", 340.0, Align::Left),
        TableColumn::new("Items", 70.0, Align::Right),
        TableColumn::new("Amount", 130.0, Align::Right),
    ];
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
            CellContent::Monospace(fmt_ccy(-cleared_pay)),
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
            CellContent::Bold(fmt_ccy(data.statement_ending_balance)),
        ]),
        TableRow::new(vec![
            CellContent::Bold("Reconciliation Difference (Cleared - Statement Ending)".into()),
            CellContent::Badge(
                if is_reconciled { "OK" } else { "DIFF" }.into(),
                if is_reconciled {
                    BadgeStyle::Pass
                } else {
                    BadgeStyle::Fail
                },
            ),
            CellContent::Bold(fmt_ccy(diff)),
        ]),
        TableRow::new(vec![
            CellContent::Text("Uncleared / Outstanding Book Items (Net)".into()),
            CellContent::Monospace(data.uncleared_items.len().to_string()),
            CellContent::Monospace(fmt_ccy(uncleared_net)),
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
    draw_recon_items_table(&mut doc, &data.cleared_deposits, data.currency, "No cleared deposits in period.");

    // 3. Cleared Checks & Payments.
    doc.draw_section_heading(&format!(
        "Cleared Checks & Payments ({} items · {})",
        data.cleared_payments.len(),
        fmt_ccy(-cleared_pay)
    ));
    draw_recon_items_table(&mut doc, &data.cleared_payments, data.currency, "No cleared payments in period.");

    // 4. Uncleared / Outstanding Items.
    doc.draw_section_heading(&format!(
        "Uncleared / Outstanding Items as of {} ({} items · {})",
        data.statement_period_end,
        data.uncleared_items.len(),
        fmt_ccy(uncleared_net)
    ));
    draw_recon_items_table(
        &mut doc,
        &data.uncleared_items,
        data.currency,
        "No uncleared / outstanding items as of statement cutoff.",
    );

    // 5. CPA Verification & Sign-Off Block.
    let mut callout_lines = vec![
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
        ),
        format!(
            "Adjusted Book Balance (Cleared + Uncleared): {} | GL Register Balance: {}",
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
) {
    let cols = vec![
        TableColumn::new("Date", 74.0, Align::Left),
        TableColumn::new("Ref / Entry", 94.0, Align::Left),
        TableColumn::new("Check #", 64.0, Align::Center),
        TableColumn::new("Payee / Description", 216.0, Align::Left),
        TableColumn::new("Amount", 92.0, Align::Right),
    ];
    let rows: Vec<TableRow> = if items.is_empty() {
        vec![TableRow::texts(["-", "-", "-", empty_label, "-"])]
    } else {
        items
            .iter()
            .map(|item| {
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
                    CellContent::Text(item.payee_or_description.clone()),
                    CellContent::Monospace(format_recon_money(item.amount, currency)),
                ])
            })
            .collect()
    };
    doc.draw_table(&cols, &rows);
}

fn format_recon_money(amount: Decimal, currency: Currency) -> String {
    let neg = amount.is_sign_negative() && !amount.is_zero();
    let abs_fmt = format_amount(amount.abs(), currency);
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
