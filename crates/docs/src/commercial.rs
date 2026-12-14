//! Quotes, B2B/commercial invoices, voucher checks, and bank reconciliation PDFs.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::finance_service::open_books_workspace;
use bomcad_books::{
    BooksWorkspace, InvoiceLineTraceMeta, InvoiceRenderOptions, PaperReconcileHistoryRequest,
    PaperReconcileStatusRequest, ReconcileStatusRequest, build_voucher_check_doc,
    company_branding_from_workspace, de_opt_decimal_flex, is_live_payment_url, list_accounts,
    list_checks, list_receipts, list_statement_lines, list_vendor_bills, paper_reconcile_history,
    paper_reconcile_status, reconciliation_status, render_domestic_invoice_pdf_with_options,
};
use bomcad_docs_pdf::{
    Align, BadgeStyle, BankReconPdfDoc, CellContent, CommercialInvoiceData, DocumentMeta, PageSize,
    PartyAddress, PdfDocument, QuotePdfDoc, ReconLineItem, TableColumn, TableRow, VoucherCheckDoc,
    VoucherCheckRenderOptions, render_bank_recon_pdf, render_commercial_invoice_pdf,
    render_quote_pdf, render_voucher_check_batch_pdf, render_voucher_check_pdf_with_options,
};
use bomcad_erp_core::{AccountType, CompanyBranding, Currency};
use bomcad_master::{CompanyRecord, MasterStore};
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

#[derive(Debug, Deserialize)]
pub struct BatchVoucherCheckPdfRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub check_ids: Vec<String>,
    #[serde(default)]
    pub checks: Vec<VoucherCheckDoc>,
    #[serde(default)]
    pub branding: Option<CompanyBranding>,
    #[serde(default)]
    pub preprinted_stock: Option<bool>,
    #[serde(default)]
    pub draw_form_guides: Option<bool>,
    #[serde(default)]
    pub offset_x_mm: f64,
    #[serde(default)]
    pub offset_y_mm: f64,
    #[serde(default)]
    pub bank_address_lines: Vec<String>,
    #[serde(default)]
    pub account_names: BTreeMap<String, String>,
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

#[derive(Debug, Deserialize)]
struct StandaloneInvoiceLine {
    #[serde(default)]
    part_id: String,
    description: String,
    quantity: Decimal,
    unit_price: Decimal,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    heat_lot: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StandaloneInvoiceDoc {
    invoice_number: String,
    invoice_date: NaiveDate,
    #[serde(default)]
    due_date: Option<NaiveDate>,
    #[serde(default)]
    currency: Option<Currency>,
    #[serde(default)]
    branding: Option<CompanyBranding>,
    #[serde(default)]
    bill_to: Option<PartyAddress>,
    #[serde(default)]
    ship_to: Option<PartyAddress>,
    #[serde(default)]
    customer_name: Option<String>,
    #[serde(default)]
    customer_po: Option<String>,
    #[serde(default)]
    payment_terms: Option<String>,
    #[serde(default)]
    remit_to_instructions: Option<String>,
    #[serde(default)]
    payment_url: Option<String>,
    #[serde(default)]
    tax_amount: Option<Decimal>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    page_size_a4: bool,
    lines: Vec<StandaloneInvoiceLine>,
}

#[derive(Debug, Deserialize)]
struct BooksInvoicePdfRequest {
    invoice_id: String,
    #[serde(default)]
    as_of: Option<NaiveDate>,
    #[serde(default)]
    branding: Option<CompanyBranding>,
    #[serde(default)]
    bill_to: Option<PartyAddress>,
    #[serde(default)]
    ship_to: Option<PartyAddress>,
    #[serde(default)]
    customer_po: Option<String>,
    #[serde(default)]
    payment_terms: Option<String>,
    #[serde(default)]
    remit_to_instructions: Option<String>,
    #[serde(default)]
    line_trace_overrides: BTreeMap<usize, InvoiceLineTraceMeta>,
    #[serde(default)]
    payment_url_override: Option<String>,
    #[serde(default)]
    page_size_a4: bool,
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
    if req.check_ids.is_empty() && req.checks.is_empty() {
        return Err(DocsError::Validation(
            "provide at least one check_id or inline check in batch check print request".into(),
        ));
    }

    let default_branding = req
        .branding
        .clone()
        .unwrap_or(company_branding_from_master(db, &company)?);
    let mut opts = VoucherCheckRenderOptions {
        offset_x_mm: req.offset_x_mm,
        offset_y_mm: req.offset_y_mm,
        bank_address_lines: req.bank_address_lines,
        account_names: req.account_names,
    };

    let mut docs: Vec<VoucherCheckDoc> = Vec::with_capacity(req.check_ids.len() + req.checks.len());
    let ws_opt = if !req.check_ids.is_empty() {
        Some(open_books_workspace(db, tenant_dir, &company)?)
    } else {
        open_books_workspace(db, tenant_dir, &company).ok()
    };

    if let Some(ref ws) = ws_opt {
        for raw_id in &req.check_ids {
            let cid = raw_id.trim();
            if cid.is_empty() {
                continue;
            }
            let mut doc = build_voucher_check_doc(ws, cid)?;
            if req.branding.is_some() || doc.branding.legal_name.trim().is_empty() {
                doc.branding = default_branding.clone();
            }
            docs.push(doc);
        }
    }

    for mut inline_doc in req.checks {
        if req.branding.is_some() || inline_doc.branding.legal_name.trim().is_empty() {
            inline_doc.branding = default_branding.clone();
        }
        docs.push(inline_doc);
    }

    if docs.is_empty() {
        return Err(DocsError::Validation("no valid checks found to render".into()));
    }

    for doc in &mut docs {
        if let Some(preprinted) = req.preprinted_stock {
            doc.draw_form_guides = !preprinted;
        }
        if let Some(draw_guides) = req.draw_form_guides {
            doc.draw_form_guides = draw_guides;
        }
    }
    if let Some(ref ws) = ws_opt {
        let as_of = docs
            .iter()
            .map(|d| d.date)
            .max()
            .unwrap_or_else(|| Utc::now().date_naive());
        enrich_voucher_check_account_names(ws, as_of, &mut opts.account_names);
    }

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

fn render_standalone_b2b_invoice_pdf(
    doc_in: &StandaloneInvoiceDoc,
    default_branding: CompanyBranding,
    default_currency: Currency,
) -> DocsResult<Vec<u8>> {
    if doc_in.invoice_number.trim().is_empty() {
        return Err(DocsError::Validation("invoice_number must not be empty".into()));
    }
    if doc_in.lines.is_empty() {
        return Err(DocsError::Validation(
            "invoice must include at least one line item".into(),
        ));
    }

    let branding = doc_in.branding.clone().unwrap_or(default_branding);
    let ccy = doc_in.currency.unwrap_or(default_currency);
    let due_date = doc_in.due_date.unwrap_or(doc_in.invoice_date);
    let legal_name = if branding.legal_name.trim().is_empty() {
        "Invoice".to_string()
    } else {
        branding.legal_name.clone()
    };

    let page_size = if doc_in.page_size_a4 {
        PageSize::A4
    } else {
        PageSize::Letter
    };

    let mut meta = DocumentMeta::new(
        format!("Invoice {}", doc_in.invoice_number),
        format!("{legal_name} · Invoice {}", doc_in.invoice_number),
    );
    meta.author = legal_name.clone();
    meta.header_eyebrow = Some(legal_name.clone());
    meta.show_barcode = branding.show_barcode;

    let mut pdf = PdfDocument::new(page_size, meta);

    let terms_label = doc_in
        .payment_terms
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            let days = (due_date - doc_in.invoice_date).num_days();
            if days <= 0 {
                "Due on Receipt".to_string()
            } else {
                format!("Net {days}")
            }
        });
    let status_label = doc_in
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("OPEN")
        .to_ascii_uppercase();
    let badge_style = match status_label.as_str() {
        "PAID" => BadgeStyle::Pass,
        "OVERDUE" => BadgeStyle::Fail,
        "PARTIAL" => BadgeStyle::Warn,
        _ => BadgeStyle::Teal,
    };

    let subtitle = format!("{legal_name} · {terms_label} · {ccy}");
    let mut badges = vec![(status_label.as_str(), badge_style)];
    let po_badge = doc_in
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| format!("PO# {p}"));
    if let Some(ref pb) = po_badge {
        badges.push((pb.as_str(), BadgeStyle::Neutral));
    }

    let barcode_opt = branding
        .show_barcode
        .then_some(doc_in.invoice_number.as_str());
    pdf.draw_header_banner(
        "INVOICE",
        &doc_in.invoice_number,
        &subtitle,
        &badges,
        None,
        barcode_opt,
    )
    .map_err(|e| DocsError::Validation(format!("invoice PDF header failed: {e}")))?;

    let mut subtotal = Decimal::ZERO;
    let rows: Vec<TableRow> = doc_in
        .lines
        .iter()
        .map(|l| {
            let ext = (l.quantity * l.unit_price).round_dp(ccy.minor_units());
            subtotal += ext;
            let mut desc = l.description.clone();
            let mut tags = Vec::new();
            if let Some(ref rev) = l.revision
                && !rev.trim().is_empty()
            {
                tags.push(format!("Rev {}", rev.trim()));
            }
            if let Some(ref lot) = l.heat_lot
                && !lot.trim().is_empty()
            {
                tags.push(format!("Heat/Lot: {}", lot.trim()));
            }
            if !tags.is_empty() {
                desc = format!("{desc} [{}]", tags.join(" · "));
            }
            let item_col = if l.part_id.trim().is_empty() {
                "ITEM".to_string()
            } else {
                l.part_id.clone()
            };
            TableRow {
                cells: vec![
                    CellContent::Text(item_col),
                    CellContent::Text(desc),
                    CellContent::Text(l.quantity.normalize().to_string()),
                    CellContent::Text(format!("{:.2}", l.unit_price)),
                    CellContent::Text(format!("{ext:.2}")),
                ],
                highlight: None,
            }
        })
        .collect();

    let tax = doc_in
        .tax_amount
        .unwrap_or(Decimal::ZERO)
        .round_dp(ccy.minor_units());
    let total = subtotal + tax;

    pdf.draw_kv_strip(&[
        ("Invoice Date", doc_in.invoice_date.to_string()),
        ("Due Date", due_date.to_string()),
        ("Payment Terms", terms_label.clone()),
        (
            "Customer PO#",
            doc_in
                .customer_po
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("-")
                .to_string(),
        ),
        ("Currency", ccy.to_string()),
        ("Total Due", format!("{total:.2} {ccy}")),
    ]);

    let mut from_lines = vec![legal_name.clone()];
    if !branding.street.trim().is_empty() {
        from_lines.push(branding.street.clone());
    }
    let city_state = format!(
        "{}, {} {} ({})",
        branding.city, branding.state, branding.postal_code, branding.country_iso2
    );
    if !branding.city.trim().is_empty() || !branding.postal_code.trim().is_empty() {
        from_lines.push(city_state);
    }
    if !branding.email.trim().is_empty() {
        from_lines.push(branding.email.clone());
    }
    if !branding.phone.trim().is_empty() {
        from_lines.push(format!("Tel: {}", branding.phone));
    }

    let bill_to_lines = match &doc_in.bill_to {
        Some(addr) => addr.display_lines(),
        None => vec![
            doc_in
                .customer_name
                .clone()
                .unwrap_or_else(|| "Customer".to_string()),
        ],
    };
    pdf.draw_two_column_cards("FROM", &from_lines, "BILL TO", &bill_to_lines);

    if let Some(ref ship_to) = doc_in.ship_to {
        pdf.draw_two_column_cards(
            "SHIP TO",
            &ship_to.display_lines(),
            "TERMS",
            &[format!("Payment Terms: {terms_label}")],
        );
    }

    pdf.draw_section_heading("Line Items");
    let columns = vec![
        TableColumn::new("Item", 96.0, Align::Left),
        TableColumn::new("Description / Rev / Lot", 224.0, Align::Left),
        TableColumn::new("Qty", 50.0, Align::Right),
        TableColumn::new("Unit Price", 80.0, Align::Right),
        TableColumn::new("Amount", 90.0, Align::Right),
    ];
    pdf.draw_table(&columns, &rows);

    pdf.draw_totals_box(&[
        ("Subtotal", format!("{subtotal:.2} {ccy}"), false),
        ("Tax", format!("{tax:.2} {ccy}"), false),
        ("TOTAL DUE", format!("{total:.2} {ccy}"), true),
    ]);

    let mut payment_notes = Vec::new();
    let remit = doc_in
        .remit_to_instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let r = branding.remit_to_note.trim();
            (!r.is_empty()).then_some(r)
        });
    if let Some(r) = remit {
        payment_notes.push(r.to_string());
    }
    if let Some(url) = doc_in.payment_url.as_deref()
        && is_live_payment_url(url)
    {
        payment_notes.push(format!("Pay Online: {}", url.trim()));
    }
    if !payment_notes.is_empty() {
        pdf.draw_callout_box("Remit-To & Payment Instructions", &payment_notes);
    }

    pdf.finish()
        .map_err(|e| DocsError::Validation(format!("invoice PDF finalize failed: {e}")))
}

pub fn render_invoice(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: DocsCaller<'_>,
    payload: Value,
) -> DocsResult<PdfArtifact> {
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_and_enforce_read(db, caller, req_co.as_deref())?;

    if let Some(ci_val) = payload.get("commercial_invoice") {
        let doc: CommercialInvoiceData = serde_json::from_value(ci_val.clone()).map_err(|e| {
            DocsError::Validation(format!("invalid commercial_invoice payload: {e}"))
        })?;
        let bytes = render_commercial_invoice_pdf(&doc).map_err(|e| {
            DocsError::Validation(format!("commercial invoice PDF rendering failed: {e}"))
        })?;
        return Ok(pdf_artifact(bytes, &format!("invoice-{}", doc.invoice_number)));
    }
    if payload.get("exporter").is_some()
        && payload.get("importer").is_some()
        && payload.get("incoterm").is_some()
    {
        let doc: CommercialInvoiceData = serde_json::from_value(payload).map_err(|e| {
            DocsError::Validation(format!("invalid CommercialInvoiceData payload: {e}"))
        })?;
        let bytes = render_commercial_invoice_pdf(&doc).map_err(|e| {
            DocsError::Validation(format!("commercial invoice PDF rendering failed: {e}"))
        })?;
        return Ok(pdf_artifact(bytes, &format!("invoice-{}", doc.invoice_number)));
    }

    let default_branding = company_branding_from_master(db, &company)?;

    if payload
        .get("invoice_id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        let req: BooksInvoicePdfRequest = serde_json::from_value(payload)
            .map_err(|e| DocsError::Validation(format!("invalid Books invoice PDF request: {e}")))?;
        let ws = open_books_workspace(db, tenant_dir, &company)?;
        let opts = InvoiceRenderOptions {
            branding: Some(req.branding.unwrap_or(default_branding)),
            bill_to: req.bill_to,
            ship_to: req.ship_to,
            customer_po: req.customer_po,
            payment_terms: req.payment_terms,
            remit_to_instructions: req.remit_to_instructions,
            line_trace_overrides: req.line_trace_overrides,
            payment_url_override: req.payment_url_override,
            page_size_a4: req.page_size_a4,
        };
        let bytes =
            render_domestic_invoice_pdf_with_options(&ws, &req.invoice_id, req.as_of, &opts)?;
        return Ok(pdf_artifact(bytes, &format!("invoice-{}", req.invoice_id)));
    }

    let standalone: StandaloneInvoiceDoc = serde_json::from_value(payload).map_err(|e| {
        DocsError::Validation(format!(
            "invalid invoice PDF payload (expected invoice_id, commercial_invoice, or standalone invoice_number + lines): {e}"
        ))
    })?;
    let default_ccy = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.base_currency))
        })?
        .unwrap_or(Currency::USD);
    let bytes = render_standalone_b2b_invoice_pdf(&standalone, default_branding, default_ccy)?;
    Ok(pdf_artifact(
        bytes,
        &format!("invoice-{}", standalone.invoice_number),
    ))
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

        let mut notes = Vec::new();
        if missing_statement {
            notes.push(
                "No bank statement ending balance entered or imported for this period (missing statement)."
                    .to_string(),
            );
        } else if report.is_completed {
            notes.push(
                "Paper-statement reconciliation completed and locked in Books ledger.".to_string(),
            );
        } else if report.is_balanced {
            notes.push(
                "Paper-statement reconciliation is balanced ($0.00 difference) and ready to finalize."
                    .to_string(),
            );
        } else {
            notes.push(format!(
                "In-progress paper-statement reconciliation (current difference: {} {}).",
                report.difference,
                ws.currency()
            ));
        }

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
