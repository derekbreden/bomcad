//! The same statement goes to the printer and into the accountant's package.

use super::*;
use crate::checks::{check_number_from_reference, list_checks};
use crate::pdf::company_branding_from_workspace;
use bomcad_docs_pdf::{BankReconPdfDoc, ReconLineItem};

pub(crate) fn statement_dates(
    ws: &BooksWorkspace,
    account: &AccountCode,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<BTreeSet<NaiveDate>> {
    let bank = load_statement_state(ws, account)?;
    let paper = load_paper_reconcile_state(ws, account, to)?;
    Ok(paper
        .completed
        .iter()
        .map(|p| p.statement_date)
        .chain(bank.active_reconciliations.values().map(|r| r.cutoff_date))
        .filter(|date| (from..=to).contains(date))
        .collect())
}

pub fn bank_statement_document(
    ws: &BooksWorkspace,
    req: PaperReconcileStatusRequest,
) -> ErpResult<BankReconPdfDoc> {
    let report = paper_reconcile_status(ws, req)?;
    let code = &report.account_code;
    let date = report.statement_date;
    let paper = active_paper_reconciliations_for_account(ws, code)?
        .into_iter()
        .find(|p| p.statement_date == date);
    let bank = load_statement_state(ws, code)?;
    let signed = bank
        .active_reconciliations
        .values()
        .find(|r| r.cutoff_date == date);
    let (prepared_by, reconciled_date) = if let Some(done) = &paper {
        (
            Some(done.completed_by.clone()),
            Some(done.completed_on),
        )
    } else if let Some(done) = signed {
        (done.prepared_by.clone(), done.completed_on)
    } else {
        (None, None)
    };
    let mut notes = Vec::new();
    let mut has_open_exceptions = false;
    if paper.is_none() && bank.lines.values().any(|l| !l.removed && l.date <= date) {
        let feed = reconciliation_status(
            ws,
            ReconcileStatusRequest {
                account_code: code.as_str().into(),
                cutoff_date: date,
                statement_opening: Some(report.opening_cleared_balance),
                statement_closing: report.ending_balance,
            },
        )?;
        notes = feed.review_notes();
        if !feed.is_reconciled && !feed.unmatched_statement_lines.is_empty() {
            has_open_exceptions = true;
        }
    }
    let checks: BTreeMap<_, _> = list_checks(ws)?
        .into_iter()
        .map(|c| (c.journal_entry_id, c.check_number))
        .collect();
    let mut doc = BankReconPdfDoc {
        report_id: format!("RECON-{}-{date}", code.as_str()),
        branding: company_branding_from_workspace(ws),
        account_code: code.as_str().into(),
        account_name: report.account_name,
        statement_period_start: report.period_start,
        statement_period_end: date,
        currency: ws.currency(),
        statement_on_file: report.ending_balance.is_some(),
        statement_beginning_balance: report.opening_cleared_balance,
        statement_ending_balance: report.ending_balance.unwrap_or_default(),
        cleared_deposits: Vec::new(),
        cleared_payments: Vec::new(),
        uncleared_items: Vec::new(),
        register_balance: report.books_balance,
        prepared_by,
        reviewed_by: None,
        reconciled_date,
        notes,
        has_open_exceptions,
        page_size_a4: false,
    };
    for entry in report.all_entries {
        let payee_or_description = match entry.payee_name.as_deref().map(str::trim) {
            Some(payee)
                if !payee.is_empty()
                    && !entry
                        .description
                        .to_lowercase()
                        .contains(&payee.to_lowercase()) =>
            {
                format!("{payee} — {}", entry.description)
            }
            _ => entry.description,
        };
        let check_number = checks
            .get(&entry.journal_entry_id)
            .cloned()
            .or_else(|| check_number_from_reference(&entry.reference));
        let reference = if entry.reference.contains(':')
            || entry.reference == entry.journal_entry_id
            || ["STL-", "STMT-POST-", "JE-"]
                .iter()
                .any(|prefix| entry.reference.starts_with(prefix))
        {
            String::new()
        } else {
            entry.reference
        };
        let item = ReconLineItem {
            date: entry.date,
            reference,
            payee_or_description,
            amount: entry.amount,
            check_number,
        };
        if !entry.cleared {
            doc.uncleared_items.push(item);
        } else if entry.amount >= Decimal::ZERO {
            doc.cleared_deposits.push(item);
        } else {
            doc.cleared_payments.push(item);
        }
    }
    Ok(doc)
}
