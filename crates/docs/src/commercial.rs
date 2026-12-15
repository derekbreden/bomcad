//! Quotes, voucher checks, and bank reconciliation PDFs.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::finance_service::open_books_workspace;
use bomcad_books::{
    BooksWorkspace, PaperReconcileHistoryRequest, PaperReconcileStatusRequest,
    ReconcileStatusRequest, build_voucher_check_doc, company_branding_from_workspace,
    de_opt_decimal_flex, list_accounts, list_checks, list_receipts, list_statement_lines,
    list_vendor_bills, paper_reconcile_history, paper_reconcile_status, reconciliation_status,
};
use bomcad_docs_pdf::{
    BankReconPdfDoc, CheckStubLine, QuotePdfDoc, ReconLineItem, VoucherCheckDoc,
    VoucherCheckRenderOptions, render_bank_recon_pdf, render_quote_pdf,
    render_voucher_check_batch_pdf, render_voucher_check_pdf_with_options,
};
use bomcad_erp_core::{AccountType, CompanyBranding, Currency};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    DocsCaller, DocsError, DocsResult, HydratedPdfQuery, PdfArtifact, company_branding_from_master,
    inject_default_branding, pdf_artifact, resolve_and_enforce_read,
    resolve_department_display_name,
};

/// A print run of written checks, by id, on one kind of stock.
#[derive(Debug, Deserialize)]
pub struct BatchVoucherCheckPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub check_ids: Vec<String>,
    #[serde(default)]
    pub preprinted_stock: Option<bool>,
    #[serde(default)]
    pub draw_form_guides: Option<bool>,
    #[serde(default)]
    pub offset_x_mm: f64,
    #[serde(default)]
    pub offset_y_mm: f64,
}

/// A VOID specimen check for lining up a printer with the check stock.
#[derive(Debug, Deserialize)]
pub struct CheckAlignmentTestRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub preprinted_stock: Option<bool>,
    #[serde(default)]
    pub offset_x_mm: f64,
    #[serde(default)]
    pub offset_y_mm: f64,
}

#[derive(Debug, Deserialize)]
pub struct BankReconciliationPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub account_code: String,
    #[serde(default, alias = "cutoff_date", alias = "statement_period_end")]
    pub statement_date: Option<NaiveDate>,
    #[serde(
        default,
        alias = "ending_balance",
        alias = "statement_closing",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub statement_ending_balance: Option<Decimal>,
    #[serde(
        default,
        alias = "opening_balance",
        alias = "statement_opening",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub statement_beginning_balance: Option<Decimal>,
    #[serde(default)]
    pub statement_period_start: Option<NaiveDate>,
    #[serde(default)]
    pub reconciliation_id: Option<String>,
    #[serde(default)]
    pub page_size_a4: bool,
}

fn enrich_voucher_check_account_names(
    ws: &BooksWorkspace,
    as_of: NaiveDate,
    account_names: &mut BTreeMap<String, String>,
) {
    if let Ok(accounts) = list_accounts(ws, as_of) {
        for acct in accounts {
            account_names
                .entry(acct.code.as_str().to_string())
                .or_insert(acct.name);
        }
    }
}

pub fn render_quote(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    mut payload: Value,
) -> DocsResult<PdfArtifact> {
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_and_enforce_read(db, caller, req_co.as_deref())?;
    inject_default_branding(&mut payload, db, &company)?;
    let doc: QuotePdfDoc = serde_json::from_value(payload)
        .map_err(|e| DocsError::Validation(format!("invalid QuotePdfDoc payload: {e}")))?;
    let bytes = render_quote_pdf(&doc)
        .map_err(|e| DocsError::Validation(format!("quote PDF rendering failed: {e}")))?;
    Ok(pdf_artifact(bytes, &format!("quote-{}", doc.quote_number)))
}

pub fn render_check(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    mut payload: Value,
) -> DocsResult<PdfArtifact> {
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_and_enforce_read(db, caller, req_co.as_deref())?;

    let preprinted_opt = payload.get("preprinted_stock").and_then(Value::as_bool);
    let draw_guides_opt = payload.get("draw_form_guides").and_then(Value::as_bool);
    let mut opts = VoucherCheckRenderOptions {
        offset_x_mm: payload
            .get("offset_x_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        offset_y_mm: payload
            .get("offset_y_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        bank_address_lines: payload
            .get("bank_address_lines")
            .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
            .unwrap_or_default(),
        account_names: payload
            .get("account_names")
            .and_then(|v| serde_json::from_value::<BTreeMap<String, String>>(v.clone()).ok())
            .unwrap_or_default(),
    };

    if let Some(check_id) = payload
        .get("check_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let ws = open_books_workspace(db, tenant_dir, &company)?;
        let mut doc = build_voucher_check_doc(&ws, check_id)?;
        if let Some(branding_val) = payload.get("branding") {
            let branding: CompanyBranding = serde_json::from_value(branding_val.clone())
                .map_err(|e| DocsError::Validation(format!("invalid branding override: {e}")))?;
            doc.branding = branding;
        } else if doc.branding.legal_name.trim().is_empty() {
            doc.branding = company_branding_from_master(db, &company)?;
        }
        if let Some(preprinted) = preprinted_opt {
            doc.draw_form_guides = !preprinted;
        }
        if let Some(draw_guides) = draw_guides_opt {
            doc.draw_form_guides = draw_guides;
        }
        enrich_voucher_check_account_names(&ws, doc.date, &mut opts.account_names);
        let bytes = render_voucher_check_pdf_with_options(&doc, &opts).map_err(|e| {
            DocsError::Validation(format!("voucher check PDF rendering failed: {e}"))
        })?;
        return Ok(pdf_artifact(bytes, &format!("check-{}", doc.check_number)));
    }

    inject_default_branding(&mut payload, db, &company)?;
    let mut doc: VoucherCheckDoc = serde_json::from_value(payload)
        .map_err(|e| DocsError::Validation(format!("invalid VoucherCheckDoc payload: {e}")))?;
    if let Some(preprinted) = preprinted_opt {
        doc.draw_form_guides = !preprinted;
    }
    if let Some(draw_guides) = draw_guides_opt {
        doc.draw_form_guides = draw_guides;
    }
    if let Ok(ws) = open_books_workspace(db, tenant_dir, &company) {
        enrich_voucher_check_account_names(&ws, doc.date, &mut opts.account_names);
    }
    let bytes = render_voucher_check_pdf_with_options(&doc, &opts)
        .map_err(|e| DocsError::Validation(format!("voucher check PDF rendering failed: {e}")))?;
    Ok(pdf_artifact(bytes, &format!("check-{}", doc.check_number)))
}

pub fn render_checks_batch(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    req: BatchVoucherCheckPdfRequest,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, req.company.as_deref())?;
    let ids: Vec<&str> = req
        .check_ids
        .iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
        .collect();
    if ids.is_empty() {
        return Err(DocsError::Validation(
            "provide at least one check_id to print".into(),
        ));
    }

    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let fallback_branding = company_branding_from_master(db, &company)?;
    let mut docs: Vec<VoucherCheckDoc> = Vec::with_capacity(ids.len());
    for cid in ids {
        let mut doc = build_voucher_check_doc(&ws, cid)?;
        if doc.branding.legal_name.trim().is_empty() {
            doc.branding = fallback_branding.clone();
        }
        if let Some(preprinted) = req.preprinted_stock {
            doc.draw_form_guides = !preprinted;
        }
        if let Some(draw_guides) = req.draw_form_guides {
            doc.draw_form_guides = draw_guides;
        }
        docs.push(doc);
    }

    let mut opts = VoucherCheckRenderOptions {
        offset_x_mm: req.offset_x_mm,
        offset_y_mm: req.offset_y_mm,
        bank_address_lines: Vec::new(),
        account_names: BTreeMap::new(),
    };
    let as_of = docs
        .iter()
        .map(|d| d.date)
        .max()
        .unwrap_or_else(|| Utc::now().date_naive());
    enrich_voucher_check_account_names(&ws, as_of, &mut opts.account_names);

    let batch_pairs: Vec<(VoucherCheckDoc, VoucherCheckRenderOptions)> = docs
        .into_iter()
        .map(|doc| (doc, opts.clone()))
        .collect();
    let count = batch_pairs.len();
    let bytes = render_voucher_check_batch_pdf(&batch_pairs).map_err(|e| {
        DocsError::Validation(format!("batch voucher check PDF rendering failed: {e}"))
    })?;
    Ok(pdf_artifact(bytes, &format!("checks-batch-{count}")))
}

/// Prints the company's VOID alignment specimen: a fixed check, on the requested stock and
/// offsets, that is never in the checkbook.
pub fn render_check_alignment_test(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    req: CheckAlignmentTestRequest,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, req.company.as_deref())?;
    let ws = open_books_workspace(db, tenant_dir, &company).ok();
    let branding = ws
        .as_ref()
        .map(company_branding_from_workspace)
        .filter(|b| !b.legal_name.trim().is_empty())
        .map_or_else(|| company_branding_from_master(db, &company), Ok)?;
    let today = Utc::now().date_naive();
    let amount = Decimal::new(123_456, 2);
    let doc = VoucherCheckDoc {
        check_number: "0000".to_string(),
        date: today,
        branding,
        bank_name: None,
        bank_account_label: None,
        payee_name: "ALIGNMENT TEST — VOID".to_string(),
        payee_address_lines: Vec::new(),
        amount,
        currency: ws.as_ref().map_or(Currency::USD, BooksWorkspace::currency),
        memo: "Printer alignment test".to_string(),
        stub_lines: vec![CheckStubLine {
            reference: "ALIGNMENT".to_string(),
            date: Some(today),
            account_code: None,
            description: "Hold over the check stock to see where each field prints".to_string(),
            class_or_enterprise: None,
            amount,
        }],
        micr: None,
        draw_form_guides: !req.preprinted_stock.unwrap_or(false),
        is_void: true,
    };
    let opts = VoucherCheckRenderOptions {
        offset_x_mm: req.offset_x_mm,
        offset_y_mm: req.offset_y_mm,
        bank_address_lines: Vec::new(),
        account_names: BTreeMap::new(),
    };
    let bytes = render_voucher_check_pdf_with_options(&doc, &opts)
        .map_err(|e| DocsError::Validation(format!("alignment test PDF rendering failed: {e}")))?;
    Ok(pdf_artifact(bytes, "check-alignment-test"))
}

pub fn render_books_check_by_id(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    check_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let mut doc = build_voucher_check_doc(&ws, check_id)?;
    if doc.branding.legal_name.trim().is_empty() {
        doc.branding = company_branding_from_master(db, &company)?;
    }
    if let Some(ref stock) = query.stock {
        match stock.trim().to_ascii_lowercase().as_str() {
            "preprinted" | "pre_printed" | "pre-printed" => doc.draw_form_guides = false,
            "blank" | "blank_stock" | "blank-stock" => doc.draw_form_guides = true,
            _ => {}
        }
    }
    if let Some(preprinted) = query.preprinted_stock {
        doc.draw_form_guides = !preprinted;
    }
    if let Some(draw_guides) = query.draw_form_guides {
        doc.draw_form_guides = draw_guides;
    }
    let mut opts = VoucherCheckRenderOptions {
        offset_x_mm: query.offset_x_mm.unwrap_or(0.0),
        offset_y_mm: query.offset_y_mm.unwrap_or(0.0),
        bank_address_lines: Vec::new(),
        account_names: BTreeMap::new(),
    };
    enrich_voucher_check_account_names(&ws, doc.date, &mut opts.account_names);
    let bytes = render_voucher_check_pdf_with_options(&doc, &opts)
        .map_err(|e| DocsError::Validation(format!("voucher check PDF rendering failed: {e}")))?;
    Ok(pdf_artifact(bytes, &format!("check-{}", doc.check_number)))
}

pub fn render_bank_reconciliation(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    req: BankReconciliationPdfRequest,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, req.company.as_deref())?;
    let acct_code = req.account_code.trim().to_string();
    if acct_code.is_empty() {
        return Err(DocsError::Validation("account_code must not be empty".into()));
    }

    let ws = open_books_workspace(db, tenant_dir, &company)?;

    let mut matched_recon_id: Option<String> = None;
    let mut matched_date: Option<NaiveDate> = None;
    let mut matched_opening: Option<Decimal> = None;
    let mut matched_ending: Option<Decimal> = None;
    if let Ok(history) = paper_reconcile_history(
        &ws,
        PaperReconcileHistoryRequest {
            account_code: Some(acct_code.clone()),
        },
    ) {
        let req_rid = req
            .reconciliation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let found = match (req_rid, req.statement_date) {
            (Some(rid), _) => history.iter().find(|h| h.reconciliation_id == rid),
            (None, Some(dt)) => history
                .iter()
                .find(|h| h.status == "completed" && h.statement_date == dt),
            (None, None) => history.iter().find(|h| h.status == "completed"),
        };
        if let Some(h) = found {
            matched_recon_id = Some(h.reconciliation_id.clone());
            matched_date = Some(h.statement_date);
            matched_opening = Some(h.opening_cleared_balance);
            matched_ending = Some(h.ending_balance);
        }
    }

    let statement_date = req
        .statement_date
        .or(matched_date)
        .unwrap_or_else(|| Utc::now().date_naive());

    let mut check_no_by_je: BTreeMap<String, String> = BTreeMap::new();
    let mut payee_by_je: BTreeMap<String, String> = BTreeMap::new();
    for chk in list_checks(&ws).unwrap_or_default() {
        check_no_by_je.insert(chk.journal_entry_id.clone(), chk.check_number);
        if !chk.payee_name.trim().is_empty() {
            payee_by_je.insert(chk.journal_entry_id, chk.payee_name.trim().to_string());
        }
    }
    if let Ok(bills_report) = list_vendor_bills(&ws, statement_date) {
        for bill in bills_report.bills {
            if !bill.vendor_name.trim().is_empty() {
                payee_by_je
                    .entry(bill.journal_entry_id)
                    .or_insert_with(|| bill.vendor_name.trim().to_string());
            }
        }
    }
    if let Ok(receipts) = list_receipts(&ws) {
        for rec in receipts {
            if let (Some(je_id), Some(vendor)) = (rec.linked_journal_id, rec.extracted.vendor)
                && !vendor.trim().is_empty()
            {
                payee_by_je
                    .entry(je_id)
                    .or_insert_with(|| vendor.trim().to_string());
            }
        }
    }

    let resolve_recon_payee = |je_id: &str, primary_desc: &str, fallback_ref: &str| -> String {
        let desc = primary_desc.trim();
        if let Some(payee) = payee_by_je.get(je_id) {
            if desc.is_empty()
                || desc.eq_ignore_ascii_case(je_id)
                || desc.eq_ignore_ascii_case(fallback_ref.trim())
            {
                return payee.clone();
            }
            if !desc
                .to_ascii_lowercase()
                .contains(&payee.to_ascii_lowercase())
            {
                return format!("{payee} — {desc}");
            }
            return desc.to_string();
        }
        if !desc.is_empty() {
            desc.to_string()
        } else if !fallback_ref.trim().is_empty() {
            fallback_ref.trim().to_string()
        } else {
            je_id.to_string()
        }
    };

    let mut branding = company_branding_from_master(db, &company)?;
    if branding.legal_name.trim().is_empty() {
        branding = company_branding_from_workspace(&ws);
    }
    if branding.legal_name.trim().is_empty() {
        branding.legal_name = company.as_str().to_string();
    }

    let prepared_by = Some(resolve_department_display_name(
        caller,
        "Accounting & Finance",
    ));
    let explicit_ending = req.statement_ending_balance.or(matched_ending);
    let explicit_opening = req.statement_beginning_balance.or(matched_opening);

    let imported_lines = list_statement_lines(&ws, &acct_code).unwrap_or_default();
    let has_imported_matched = imported_lines.iter().any(|l| {
        !l.removed && !l.pending && l.date <= statement_date && l.matched_journal_id.is_some()
    });
    let use_imported_statement = explicit_ending.is_none()
        && req.reconciliation_id.is_none()
        && matched_recon_id.is_none()
        && has_imported_matched;

    let doc = if use_imported_statement {
        let accts = list_accounts(&ws, statement_date)?;
        let acct = accts
            .iter()
            .find(|a| a.code.as_str() == acct_code)
            .ok_or_else(|| DocsError::NotFound(format!("account '{acct_code}' not found")))?;
        let is_liability = acct.account_type == AccountType::Liability;
        let rec = reconciliation_status(
            &ws,
            ReconcileStatusRequest {
                account_code: acct_code.clone(),
                cutoff_date: statement_date,
                statement_opening: explicit_opening,
                statement_closing: None,
            },
        )?;

        let mut cleared_deposits = Vec::new();
        let mut cleared_payments = Vec::new();
        let mut earliest_date: Option<NaiveDate> = None;

        for line in &imported_lines {
            if line.removed
                || line.pending
                || line.date > statement_date
                || line.matched_journal_id.is_none()
            {
                continue;
            }
            earliest_date = Some(earliest_date.map_or(line.date, |d| d.min(line.date)));
            let je_id = line.matched_journal_id.as_deref().unwrap_or("");
            let signed_amt = if is_liability {
                -line.amount
            } else {
                line.amount
            };
            let item = ReconLineItem {
                date: line.date,
                reference: je_id.to_string(),
                payee_or_description: resolve_recon_payee(je_id, &line.description, je_id),
                amount: signed_amt,
                check_number: check_no_by_je.get(je_id).cloned(),
            };
            if signed_amt >= Decimal::ZERO {
                cleared_deposits.push(item);
            } else {
                cleared_payments.push(item);
            }
        }

        let uncleared_items: Vec<ReconLineItem> = rec
            .outstanding_book_items
            .iter()
            .map(|o| {
                earliest_date =
                    Some(earliest_date.map_or(o.posting_date, |d| d.min(o.posting_date)));
                ReconLineItem {
                    date: o.posting_date,
                    reference: o.journal_entry_id.clone(),
                    payee_or_description: resolve_recon_payee(
                        &o.journal_entry_id,
                        &o.memo,
                        &o.reference,
                    ),
                    amount: o.signed_impact,
                    check_number: check_no_by_je.get(&o.journal_entry_id).cloned(),
                }
            })
            .collect();

        let month_start = NaiveDate::from_ymd_opt(statement_date.year(), statement_date.month(), 1)
            .unwrap_or(statement_date);
        let period_start = req
            .statement_period_start
            .or(earliest_date)
            .unwrap_or(month_start)
            .min(statement_date);

        let mut notes = Vec::new();
        notes.extend(rec.modified_cleared_warnings.iter().cloned());

        BankReconPdfDoc {
            report_id: req
                .reconciliation_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("RECON-{acct_code}-{statement_date}")),
            branding,
            account_code: acct.code.as_str().to_string(),
            account_name: acct.name.clone(),
            statement_period_start: period_start,
            statement_period_end: statement_date,
            currency: ws.currency(),
            statement_on_file: rec.status != "missing_statement",
            statement_beginning_balance: rec.statement_opening,
            statement_ending_balance: rec.statement_closing,
            cleared_deposits,
            cleared_payments,
            uncleared_items,
            register_balance: rec.books_balance,
            prepared_by,
            reviewed_by: None,
            reconciled_date: rec.is_reconciled.then_some(statement_date),
            notes,
            page_size_a4: req.page_size_a4,
        }
    } else {
        let report = paper_reconcile_status(
            &ws,
            PaperReconcileStatusRequest {
                account_code: acct_code.clone(),
                statement_date,
                ending_balance: explicit_ending.unwrap_or(Decimal::ZERO),
                opening_balance: explicit_opening,
            },
        )?;

        let mut cleared_deposits = Vec::new();
        let mut cleared_payments = Vec::new();
        let mut uncleared_items = Vec::new();
        let mut earliest_date: Option<NaiveDate> = None;

        for entry in &report.all_entries {
            earliest_date = Some(earliest_date.map_or(entry.date, |d| d.min(entry.date)));
            let raw_desc = entry
                .display_description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(entry.description.trim());
            let ref_str = if entry.reference.trim().is_empty() {
                entry.journal_entry_id.clone()
            } else {
                entry.reference.clone()
            };
            let item = ReconLineItem {
                date: entry.date,
                reference: ref_str.clone(),
                payee_or_description: resolve_recon_payee(
                    &entry.journal_entry_id,
                    raw_desc,
                    &ref_str,
                ),
                amount: entry.amount,
                check_number: check_no_by_je.get(&entry.journal_entry_id).cloned(),
            };
            if entry.cleared {
                if entry.amount >= Decimal::ZERO {
                    cleared_deposits.push(item);
                } else {
                    cleared_payments.push(item);
                }
            } else {
                uncleared_items.push(item);
            }
        }

        let month_start = NaiveDate::from_ymd_opt(statement_date.year(), statement_date.month(), 1)
            .unwrap_or(statement_date);
        let period_start = req
            .statement_period_start
            .or(earliest_date)
            .unwrap_or(month_start)
            .min(statement_date);

        let report_id = req
            .reconciliation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(report.reconciliation_id.clone())
            .or(matched_recon_id.clone())
            .unwrap_or_else(|| format!("RECON-{}-{statement_date}", report.account_code.as_str()));

        let missing_statement =
            explicit_ending.is_none() && matched_recon_id.is_none() && !report.is_completed;

        let notes = if missing_statement {
            Vec::new()
        } else if report.is_completed {
            vec!["Paper-statement reconciliation completed and locked in Books ledger.".to_string()]
        } else if report.is_balanced {
            vec![
                "Paper-statement reconciliation is balanced ($0.00 difference) and ready to finalize."
                    .to_string(),
            ]
        } else {
            vec![format!(
                "In-progress paper-statement reconciliation (current difference: {} {}).",
                report.difference,
                ws.currency()
            )]
        };

        let reconciled_date = (!missing_statement
            && (report.is_completed || (explicit_ending.is_some() && report.is_balanced)))
            .then_some(statement_date);

        BankReconPdfDoc {
            report_id,
            branding,
            account_code: report.account_code.as_str().to_string(),
            account_name: report.account_name,
            statement_period_start: period_start,
            statement_period_end: statement_date,
            currency: ws.currency(),
            statement_on_file: !missing_statement,
            statement_beginning_balance: report.opening_cleared_balance,
            statement_ending_balance: report.ending_balance,
            cleared_deposits,
            cleared_payments,
            uncleared_items,
            register_balance: report.books_balance,
            prepared_by,
            reviewed_by: None,
            reconciled_date,
            notes,
            page_size_a4: req.page_size_a4,
        }
    };

    let bytes = render_bank_recon_pdf(&doc).map_err(|e| {
        DocsError::Validation(format!("bank reconciliation PDF rendering failed: {e}"))
    })?;
    Ok(pdf_artifact(
        bytes,
        &format!("bank-reconciliation-{}-{}", doc.account_code, statement_date),
    ))
}
