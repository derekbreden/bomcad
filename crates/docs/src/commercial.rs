//! Voucher checks and bank reconciliation PDFs.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::finance_service::open_books_workspace;
use bomcad_books::{
    BooksWorkspace, PaperReconcileHistoryRequest, PaperReconcileStatusRequest,
    bank_statement_document, build_voucher_check_doc, company_branding_from_workspace,
    de_opt_decimal_flex, list_accounts, paper_reconcile_history, render_estimate_pdf,
};
use bomcad_docs_pdf::{
    CheckStubLine, VoucherCheckDoc, VoucherCheckRenderOptions, render_bank_recon_pdf,
    render_voucher_check_batch_pdf, render_voucher_check_pdf_with_options,
};
use bomcad_erp_core::Currency;
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::{
    DocsCaller, DocsError, DocsResult, HydratedPdfQuery, PdfArtifact, company_branding_from_master,
    pdf_artifact, resolve_and_enforce_read,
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

/// Prints a Books estimate from its record.
pub fn render_books_estimate_by_id(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    estimate_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;
    let ws = open_books_workspace(db, tenant_dir, &company)?;
    let bytes = render_estimate_pdf(&ws, estimate_id)?;
    Ok(pdf_artifact(bytes, &format!("estimate-{}", estimate_id.trim())))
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

    let requested_id = req
        .reconciliation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let statement_date = if let Some(date) = req.statement_date {
        date
    } else {
        paper_reconcile_history(
            &ws,
            PaperReconcileHistoryRequest {
                account_code: Some(acct_code.clone()),
            },
        )?
        .into_iter()
        .find(|h| requested_id.map_or(h.status == "completed", |id| id == h.reconciliation_id))
        .map(|h| h.statement_date)
        .unwrap_or_else(|| Utc::now().date_naive())
    };
    let mut doc = bank_statement_document(
        &ws,
        PaperReconcileStatusRequest {
            account_code: acct_code,
            statement_date,
            ending_balance: req.statement_ending_balance,
            opening_balance: req.statement_beginning_balance,
        },
    )?;
    doc.statement_period_start = doc.statement_period_start.or(req.statement_period_start);
    doc.page_size_a4 = req.page_size_a4;
    let bytes = render_bank_recon_pdf(&doc).map_err(|e| {
        DocsError::Validation(format!("bank reconciliation PDF rendering failed: {e}"))
    })?;
    Ok(pdf_artifact(
        bytes,
        &format!("bank-reconciliation-{}-{}", doc.account_code, statement_date),
    ))
}
