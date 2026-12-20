use std::collections::BTreeMap;
use std::io::Read;

use base64::Engine as _;
use chrono::{Duration, NaiveDate};
use flate2::read::ZlibDecoder;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, DimensionTags, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, WbsId, accounts,
};
use bomcad_master::{ListQuery, MasterStore, VendorRecord};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, load_accounts_catalog, require_active_account,
    resolve_account_in_catalog, small_biz_accounts,
};
use crate::banking::{
    MatchLineRequest, StatementSignConvention, list_statement_lines, prepare_statement_match,
};
use crate::purchasing::{BillLineInput, RecordBillV2Request, record_vendor_bill};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, round_ccy,
};
use crate::workspace::BooksWorkspace;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn bomcad_macos_ocr_image_bytes(
        data: *const u8,
        len: usize,
    ) -> *mut std::ffi::c_char;
    fn bomcad_macos_extract_pdf_bytes(
        data: *const u8,
        len: usize,
    ) -> *mut std::ffi::c_char;
    fn bomcad_macos_ocr_free(ptr: *mut std::ffi::c_char);
}

#[cfg(target_os = "macos")]
static MACOS_OCR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs native offline Apple Vision OCR on image bytes (`PNG`, `JPEG`, `HEIC`, `WEBP`, `TIFF`, `BMP`)
/// on macOS, honoring EXIF orientation and skewed phone photos. Returns `None` on other platforms
/// or if the bytes are not a valid decodable image.
#[cfg(target_os = "macos")]
pub fn ocr_image_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let _guard = MACOS_OCR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ptr = unsafe { bomcad_macos_ocr_image_bytes(bytes.as_ptr(), bytes.len()) };
    if ptr.is_null() {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    unsafe { bomcad_macos_ocr_free(ptr) };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Returns `None` on non-macOS platforms where Apple Vision is unavailable.
#[cfg(not(target_os = "macos"))]
pub fn ocr_image_bytes(_bytes: &[u8]) -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
fn macos_extract_pdf_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let _guard = MACOS_OCR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ptr = unsafe { bomcad_macos_extract_pdf_bytes(bytes.as_ptr(), bytes.len()) };
    if ptr.is_null() {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    unsafe { bomcad_macos_ocr_free(ptr) };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(not(target_os = "macos"))]
fn macos_extract_pdf_bytes(_bytes: &[u8]) -> Option<String> {
    None
}

fn looks_like_image_upload(filename: &str, mime_type: &str, bytes: &[u8]) -> bool {
    let mime = mime_type.trim().to_ascii_lowercase();
    if mime.starts_with("image/") {
        return true;
    }
    let lower = filename.trim().to_ascii_lowercase();
    if [
        ".jpg", ".jpeg", ".png", ".heic", ".heif", ".webp", ".tif", ".tiff", ".bmp",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
    {
        return true;
    }
    bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"II*\0")
        || bytes.starts_with(b"MM\0*")
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"BM")
}

/// Local OCR/text extraction result produced alongside the stored original receipt file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedReceiptFields {
    pub extractor_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub subtotal: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub tax: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub total: Option<Decimal>,
    pub confidence: String,
    pub suggested_category: AccountCode,
    pub suggested_category_reason: String,
    pub candidate_statement_line_ids: Vec<String>,
}

/// Receipt inbox record kept separate from posted GL entries until explicitly approved by the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptRecord {
    pub receipt_id: String,
    pub attachment_id: String,
    pub sha256: String,
    pub filename: String,
    pub mime_type: String,
    pub duplicate_of_receipt_id: Option<String>,
    pub extracted: ExtractedReceiptFields,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_statement_line_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_vendor: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub approved_total: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_splits: Option<Vec<ReceiptSplitLine>>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "ocrRawText")]
    pub ocr_raw_text: Option<String>,
}

fn truncate_ocr_raw_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    const MAX_OCR_TEXT_BYTES: usize = 16_384;
    if trimmed.len() <= MAX_OCR_TEXT_BYTES {
        return Some(trimmed.to_string());
    }
    let mut end = MAX_OCR_TEXT_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    Some(trimmed[..end].to_string())
}

/// Request to capture a receipt photo, PDF, or text file into the receipts inbox.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestReceiptRequest {
    pub filename: String,
    #[serde(default = "default_mime")]
    pub mime_type: String,
    /// Base64-encoded raw bytes (or provide `raw_text` for text/OCR fixtures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_base64: Option<String>,
    /// Plain text representation (e.g. receipt email/text or local OCR transcript).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    /// Optional bank/card account to search for matching statement lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_statement_account: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_mime() -> String {
    "text/plain".to_string()
}

/// One allocation line when approving/splitting a receipt across multiple categories or jobs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptSplitLine {
    pub category_account: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_or_wbs: Option<String>,
    #[serde(default)]
    pub memo: String,
}

/// Owner-reviewed approval of an ingested receipt: either attaches evidence to an existing
/// posted journal/bill OR posts a single/split expense entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproveReceiptRequest {
    pub receipt_id: String,
    pub date: NaiveDate,
    #[serde(default)]
    pub vendor: String,
    /// Paying account (`1100` Checking, `2050` Credit Card, `2100` AP). Ignored when `attach_only_to_journal_id` is set.
    #[serde(default = "default_card_acct")]
    pub paid_from_account: String,
    /// When set, attaches this receipt as evidence to an existing journal without posting a second expense.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach_only_to_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_statement_line_id: Option<String>,
    #[serde(default)]
    pub splits: Vec<ReceiptSplitLine>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_card_acct() -> String {
    small_biz_accounts::CREDIT_CARD.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptApprovalResult {
    pub receipt_id: String,
    pub status: String,
    pub duplicate_expense_prevented: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    pub split_count: usize,
}

/// Stores a receipt in the workspace's attachments, deduplicates identical file bytes by SHA-256
/// (so uploading the same receipt twice never creates a duplicate expense), extracts vendor/date/tax/total
/// locally, and proposes category & candidate statement matches for manual review.
pub fn ingest_receipt(ws: &BooksWorkspace, req: IngestReceiptRequest) -> ErpResult<ReceiptRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.receipts.ingest")?;

    let (bytes, text_for_ocr, mode_override) = match (&req.content_base64, &req.raw_text) {
        (Some(b64), opt_txt) => {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|e| ErpError::Validation(format!("invalid receipt base64: {e}")))?;
            let is_pdf = req.mime_type.eq_ignore_ascii_case("application/pdf")
                || req.filename.to_ascii_lowercase().ends_with(".pdf")
                || decoded.starts_with(b"%PDF");
            let is_image = !is_pdf && looks_like_image_upload(&req.filename, &req.mime_type, &decoded);
            if let Some(txt) = opt_txt {
                (decoded, txt.clone(), None)
            } else if req.mime_type.starts_with("text/") || req.mime_type == "application/json" {
                let s = std::str::from_utf8(&decoded).unwrap_or_default().to_owned();
                (decoded, s, None)
            } else if is_pdf {
                let pdf_txt = macos_extract_pdf_bytes(&decoded)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| extract_text_from_pdf_bytes(&decoded));
                let mode = if pdf_txt.trim().is_empty() {
                    None
                } else {
                    Some("local_pdf_text")
                };
                (decoded, pdf_txt, mode)
            } else if is_image {
                if let Some(ocr_txt) = ocr_image_bytes(&decoded) {
                    (decoded, ocr_txt, Some("local_vision_ocr"))
                } else {
                    (decoded, String::new(), None)
                }
            } else {
                (decoded, String::new(), None)
            }
        }
        (None, Some(txt)) => (txt.as_bytes().to_vec(), txt.clone(), None),
        (None, None) => {
            return Err(ErpError::Validation(
                "receipt ingest requires `content_base64` or `raw_text`".into(),
            ));
        }
    };

    let att = ws.store_attachment(&req.filename, &req.mime_type, &bytes)?;
    let existing = list_receipts(ws)?;

    // SHA-256 duplicate detection: attach evidence reference without creating a second payable expense.
    if let Some(orig) = existing.iter().find(|r| r.sha256 == att.sha256) {
        let mut dup = orig.clone();
        dup.duplicate_of_receipt_id = Some(orig.receipt_id.clone());
        return Ok(dup);
    }

    let catalog = load_accounts_catalog(ws).ok();
    let mut extracted = extract_receipt_fields_for_catalog(&text_for_ocr, catalog.as_ref());
    if let Some(mode) = mode_override
        && !text_for_ocr.trim().is_empty()
    {
        extracted.extractor_mode = mode.to_string();
    }
    if let Some(total) = extracted.total {
        let search_accts: Vec<String> = match &req.search_statement_account {
            Some(a) if !a.trim().is_empty() => vec![a.trim().to_string()],
            _ => vec![
                small_biz_accounts::CREDIT_CARD.to_string(),
                small_biz_accounts::CHECKING.to_string(),
            ],
        };
        for ac in search_accts {
            if let Ok(lines) = list_statement_lines(ws, &ac) {
                for l in lines {
                    let charge = match l.sign_convention {
                        StatementSignConvention::BankChecking => -l.amount,
                        StatementSignConvention::CreditCard => l.amount,
                    };
                    if !l.removed && !l.pending && charge == total {
                        extracted.candidate_statement_line_ids.push(l.line_id);
                    }
                }
            }
        }
    }

    let receipt_id = format!("RCPT-{}", &att.sha256[..12]);
    let rec = ReceiptRecord {
        receipt_id: receipt_id.clone(),
        attachment_id: att.attachment_id,
        sha256: att.sha256,
        filename: att.filename,
        mime_type: att.mime_type,
        duplicate_of_receipt_id: None,
        extracted,
        status: "needs_review".to_string(),
        linked_journal_id: None,
        linked_statement_line_id: None,
        approved_vendor: None,
        approved_total: None,
        approved_splits: None,
        ocr_raw_text: truncate_ocr_raw_text(&text_for_ocr),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_receipt_doc",
        &receipt_id,
        "books.receipt_ingested",
        serde_json::to_value(&rec)?,
    );
    ws.store().append(&[ev])?;
    Ok(rec)
}

fn build_receipt_split_dimensions(
    job_or_wbs: Option<&str>,
    is_ag_farm: bool,
    vendor: &str,
) -> Option<DimensionTags> {
    let mut dims = DimensionTags::new();
    if let Some(tag) = job_or_wbs.map(str::trim).filter(|s| !s.is_empty()) {
        dims = dims.with_job_id(tag);
        if is_ag_farm {
            dims = dims.with_enterprise(tag);
        }
    }
    let trimmed_vendor = vendor.trim();
    if !trimmed_vendor.is_empty() {
        dims = dims
            .with_custom("vendor_name", trimmed_vendor)
            .with_custom("payee", trimmed_vendor);
    }
    if dims.is_empty() {
        None
    } else {
        Some(dims)
    }
}

/// Approves a reviewed receipt: either attaches to an existing journal/bill (zero extra expense)
/// or posts a balanced single/split expense journal across one or more categories/jobs.
pub fn approve_receipt(
    ws: &BooksWorkspace,
    req: ApproveReceiptRequest,
) -> ErpResult<ReceiptApprovalResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.receipts.approve")?;
    let mut rec = list_receipts(ws)?
        .into_iter()
        .find(|r| r.receipt_id == req.receipt_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("receipt '{}' not found", req.receipt_id)))?;

    // Idempotent guard: never post a second expense for an already approved receipt.
    if rec.status == "approved" {
        return Ok(ReceiptApprovalResult {
            receipt_id: rec.receipt_id,
            status: rec.status,
            duplicate_expense_prevented: true,
            journal_entry_id: rec.linked_journal_id,
            split_count: rec
                .approved_splits
                .as_ref()
                .map(|s| s.len())
                .unwrap_or(req.splits.len()),
        });
    }

    let (
        journal_id,
        split_count,
        staged,
        approved_vendor,
        approved_total,
        approved_splits,
    ) = if let Some(ref existing_je) = req.attach_only_to_journal_id {
        let id = existing_je.trim();
        if crate::accounts::find_existing_journal(ws, id)?.is_none() {
            return Err(ErpError::NotFound(format!("journal '{id}' not found")));
        }
        let approved_vendor = if req.vendor.trim().is_empty() {
            None
        } else {
            Some(req.vendor.trim().to_string())
        };
        (id.to_owned(), 0, None, approved_vendor, None, None)
    } else {
        if req.splits.is_empty() {
            return Err(ErpError::Validation(
                "approve_receipt requires `attach_only_to_journal_id` or at least one split line"
                    .into(),
            ));
        }
        let catalog = load_accounts_catalog(ws)?;
        let pay_acct = resolve_receipt_payment_account(&catalog, &req.paid_from_account)?;
        if matches!(
            pay_acct.account_type,
            AccountType::Revenue | AccountType::Expense
        ) {
            return Err(ErpError::Validation(format!(
                "receipt payment account '{}' ({}) must be a Bank, Credit Card, Operating LOC, AP, or Owner Equity account",
                pay_acct.code.as_str(),
                pay_acct.name
            )));
        }
        let ccy = ws.currency();
        let vendor = if req.vendor.trim().is_empty() {
            rec.extracted
                .vendor
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Vendor".to_string())
        } else {
            req.vendor.trim().to_string()
        };

        let mut total = Decimal::ZERO;
        let mut validated_splits = Vec::with_capacity(req.splits.len());
        for sp in &req.splits {
            let cat = require_active_account(&catalog, &sp.category_account)?;
            let amt = round_ccy(sp.amount, ccy);
            if amt.is_zero() {
                return Err(ErpError::Validation(
                    "receipt split amount must be non-zero".into(),
                ));
            }
            total += amt;
            let memo = if sp.memo.trim().is_empty() {
                format!("Receipt {} — {}", rec.receipt_id, vendor)
            } else {
                sp.memo.trim().to_string()
            };
            validated_splits.push((cat, amt, sp.job_or_wbs.clone(), memo));
        }
        let total = round_ccy(total, ccy);
        if total <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "receipt net total across split lines must be positive".into(),
            ));
        }
        let normalized_splits: Vec<ReceiptSplitLine> = validated_splits
            .iter()
            .map(|(cat, amt, wbs_opt, memo)| ReceiptSplitLine {
                category_account: cat.code.as_str().to_string(),
                amount: *amt,
                job_or_wbs: wbs_opt.clone(),
                memo: memo.clone(),
            })
            .collect();

        let is_ag_farm = crate::reports::is_ag_farm_workspace(ws, &catalog);

        // Paying via 2100 Accounts Payable (`AccountRole::Payable`) creates a real AP subledger bill
        // (`books.bill_recorded` + `ap.invoice_posted`) so AP aging ties 1:1 with GL 2100.
        if pay_acct.role == AccountRole::Payable
            || pay_acct.code.as_str() == accounts::ACCOUNTS_PAYABLE
        {
            let vendor_id = resolve_receipt_vendor_id(ws, &vendor);
            let bill_lines: Vec<BillLineInput> = validated_splits
                .iter()
                .map(|(cat, amt, wbs_opt, memo)| {
                    let dimensions =
                        build_receipt_split_dimensions(wbs_opt.as_deref(), is_ag_farm, &vendor);
                    BillLineInput {
                        account_code: cat.code.as_str().to_string(),
                        amount: *amt,
                        memo: memo.clone(),
                        dimensions,
                    }
                })
                .collect();
            let bill = record_vendor_bill(
                ws,
                RecordBillV2Request {
                    bill_id: format!("RCPT-BILL-{}", rec.receipt_id),
                    date: req.date,
                    due_date: Some(req.date + Duration::days(30)),
                    vendor_id,
                    vendor_name: vendor.clone(),
                    printed_reference: rec.receipt_id.clone(),
                    receipt_id: None,
                    offset_account: None,
                    description: format!("Receipt {} — {}", rec.receipt_id, vendor),
                    amount: Some(total),
                    currency: None,
                    fx_rate_to_functional: None,
                    lines: bill_lines,
                    dimensions: None,
                    final_receipt_match: false,
                    attachment_id: Some(rec.attachment_id.clone()),
                    sign_off: req.sign_off.clone(),
                },
            )?;
            (
                bill.journal_entry_id,
                req.splits.len(),
                None,
                Some(vendor),
                Some(total),
                Some(normalized_splits),
            )
        } else {
            let mut lines = Vec::with_capacity(validated_splits.len() + 1);
            for (cat, amt, wbs_opt, memo) in validated_splits {
                let mut jl = if amt > Decimal::ZERO {
                    JournalLine::debit(cat.code, amt, ccy, memo)
                } else {
                    JournalLine::credit(cat.code, amt.abs(), ccy, memo)
                };
                if let Some(ref wbs) = wbs_opt
                    && !wbs.trim().is_empty()
                {
                    jl = jl.with_wbs(Some(WbsId::new(wbs.trim())));
                }
                if let Some(dims) =
                    build_receipt_split_dimensions(wbs_opt.as_deref(), is_ag_farm, &vendor)
                {
                    jl = jl.with_dimensions(dims);
                }
                lines.push(jl);
            }
            let credit_memo = match pay_acct.role {
                AccountRole::OperatingLoc => {
                    format!("Operating LOC draw for receipt {} ({})", rec.receipt_id, vendor)
                }
                AccountRole::Equity => {
                    format!("Owner contribution for receipt {} ({})", rec.receipt_id, vendor)
                }
                _ => format!("Paid receipt {} ({})", rec.receipt_id, vendor),
            };
            let mut credit_line = JournalLine::credit(pay_acct.code, total, ccy, credit_memo);
            if let Some(dims) = build_receipt_split_dimensions(None, false, &vendor) {
                credit_line = credit_line.with_dimensions(dims);
            }
            lines.push(credit_line);

            let je_id = format!("RCPT-JE-{}", rec.receipt_id);
            let entry = JournalEntry {
                id: je_id.clone(),
                company: ws.company().clone(),
                posting_date: req.date,
                document_date: req.date,
                period: FiscalPeriod::from_date(req.date),
                reference: rec.receipt_id.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines,
                posted_by: actor.id.clone(),
            };
            let engine = build_finance_engine(ws)?;
            let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;
            (
                je_id,
                req.splits.len(),
                Some((posted.entry, je_ev)),
                Some(vendor),
                Some(total),
                Some(normalized_splits),
            )
        }
    };

    rec.status = "approved".to_string();
    rec.linked_journal_id = Some(journal_id.clone());
    rec.linked_statement_line_id = req.link_statement_line_id.clone();
    rec.approved_vendor = approved_vendor;
    rec.approved_total = approved_total;
    rec.approved_splits = approved_splits;

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_receipt_doc",
        &rec.receipt_id,
        "books.receipt_approved",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    let mut versions = vec![("books_receipt_doc", rec.receipt_id.as_str(), 1)];
    let mut events = Vec::new();
    let pending = staged.map(|(entry, journal)| {
        versions.push(("journal", journal_id.as_str(), 0));
        events.push(journal);
        entry
    });
    if let Some(line_id) = &rec.linked_statement_line_id {
        let (_, event) = prepare_statement_match(
            ws,
            MatchLineRequest {
                line_id: line_id.clone(),
                journal_entry_id: journal_id.clone(),
                sign_off: req.sign_off,
            },
            pending,
        )?;
        if let Some(event) = event {
            versions.push(("books_statement_match", line_id.trim(), 0));
            events.push(event);
        }
    }
    events.push(ev);
    ws.store().append_expected_all(&versions, &events)?;

    Ok(ReceiptApprovalResult {
        receipt_id: rec.receipt_id,
        status: "approved".to_string(),
        duplicate_expense_prevented: req.attach_only_to_journal_id.is_some(),
        journal_entry_id: Some(journal_id),
        split_count,
    })
}

fn resolve_receipt_payment_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    raw_code: &str,
) -> ErpResult<BooksAccount> {
    let trimmed = raw_code.trim();
    if let Ok(exact) = require_active_account(catalog, trimmed) {
        return Ok(exact);
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "2510" | "2310" | "operating_loc" | "loc")
        && let Some(acct) = catalog
            .values()
            .find(|a| a.active && a.role == AccountRole::OperatingLoc)
    {
        return Ok(acct.clone());
    }
    if matches!(
        lower.as_str(),
        "3000" | "3100" | "owner_contribution" | "owner_equity"
    ) && let Some(acct) = catalog
        .values()
        .find(|a| {
            a.active
                && a.role == AccountRole::Equity
                && !a.name.to_ascii_lowercase().contains("draw")
                && !a.name.to_ascii_lowercase().contains("retained")
        })
        .or_else(|| {
            catalog
                .values()
                .find(|a| a.active && a.role == AccountRole::Equity)
        })
    {
        return Ok(acct.clone());
    }
    require_active_account(catalog, trimmed)
}

fn resolve_receipt_vendor_id(ws: &BooksWorkspace, vendor_name: &str) -> String {
    let trimmed = vendor_name.trim();
    if let Ok(page) = ws.store().with_reader(|conn| {
        MasterStore::list::<VendorRecord>(
            conn,
            &ListQuery {
                company: Some(ws.company().as_str().to_string()),
                include_archived: false,
                limit: Some(500),
                ..Default::default()
            },
        )
    })
        && let Some(matched) = page
            .items
            .into_iter()
            .map(|s| s.data)
            .find(|v| v.name.trim().eq_ignore_ascii_case(trimmed))
    {
        return matched.id.as_str().to_string();
    }
    let slug: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "V-RECEIPT".to_string()
    } else {
        let short = &slug[..slug.len().min(28)];
        format!("V-{short}")
    }
}

pub fn list_receipts(ws: &BooksWorkspace) -> ErpResult<Vec<ReceiptRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_receipt_doc".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut map: BTreeMap<String, ReceiptRecord> = BTreeMap::new();
    for ev in events {
        if let Ok(rec) = serde_json::from_value::<ReceiptRecord>(ev.payload) {
            map.insert(rec.receipt_id.clone(), rec);
        }
    }
    Ok(map.into_values().collect())
}

/// Parsed `/ToUnicode` CMap lookup table (`beginbfchar` / `beginbfrange`) for decoding
/// CIDFont / Identity-H hex strings inside PDF content streams without external binaries.
#[derive(Debug, Default)]
struct ToUnicodeCmap {
    map_1byte: BTreeMap<u8, String>,
    map_2byte: BTreeMap<u16, String>,
}

impl ToUnicodeCmap {
    fn is_empty(&self) -> bool {
        self.map_1byte.is_empty() && self.map_2byte.is_empty()
    }

    fn decode_hex_bytes(&self, raw: &[u8]) -> Option<String> {
        if self.is_empty() || raw.is_empty() {
            return None;
        }
        if !self.map_2byte.is_empty() && raw.len() >= 2 && raw.len().is_multiple_of(2) {
            let mut out = String::new();
            let mut hits = 0usize;
            for pair in raw.chunks_exact(2) {
                let code = u16::from_be_bytes([pair[0], pair[1]]);
                if let Some(mapped) = self.map_2byte.get(&code) {
                    out.push_str(mapped);
                    hits += 1;
                } else if (0x20..=0x7E).contains(&code) {
                    out.push((code as u8) as char);
                }
            }
            if hits > 0 {
                return Some(out);
            }
        }
        if !self.map_1byte.is_empty() {
            let mut out = String::new();
            let mut hits = 0usize;
            for &b in raw {
                if let Some(mapped) = self.map_1byte.get(&b) {
                    out.push_str(mapped);
                    hits += 1;
                } else if (0x20..=0x7E).contains(&b) {
                    out.push(b as char);
                }
            }
            if hits > 0 {
                return Some(out);
            }
        }
        None
    }
}

fn parse_hex_token_bytes(token: &str) -> Vec<u8> {
    let mut hex: Vec<u8> = token
        .bytes()
        .filter(|b| b.is_ascii_hexdigit())
        .collect();
    if hex.len() % 2 == 1 {
        hex.push(b'0');
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for pair in hex.chunks_exact(2) {
        if let Ok(s) = std::str::from_utf8(pair)
            && let Ok(v) = u8::from_str_radix(s, 16)
        {
            out.push(v);
        }
    }
    out
}

fn decode_utf16be_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let slice = if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        &bytes[2..]
    } else {
        bytes
    };
    if slice.len() == 1 {
        return (slice[0] as char).to_string();
    }
    let units: Vec<u16> = slice
        .chunks_exact(2)
        .map(|p| u16::from_be_bytes([p[0], p[1]]))
        .collect();
    char::decode_utf16(units)
        .filter_map(Result::ok)
        .collect()
}

fn increment_be_bytes(bytes: &[u8], delta: u32) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut carry = delta;
    for b in out.iter_mut().rev() {
        let sum = (*b as u32) + (carry & 0xFF);
        *b = (sum & 0xFF) as u8;
        carry = (carry >> 8) + (sum >> 8);
        if carry == 0 {
            break;
        }
    }
    out
}

fn extract_angle_hex_tokens(section: &str) -> Vec<String> {
    let bytes = section.as_bytes();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        if bytes[i] == b'<' && i + 1 < bytes.len() && bytes[i + 1] != b'<' {
            let start = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != b'>' {
                i += 1;
            }
            if i <= bytes.len() {
                tokens.push(section[start..i].to_string());
            }
            if i < bytes.len() {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    tokens
}

fn parse_tounicode_cmap_into(stream: &[u8], cmap: &mut ToUnicodeCmap) -> bool {
    let text = String::from_utf8_lossy(stream);
    if !text.contains("beginbfchar") && !text.contains("beginbfrange") {
        return false;
    }

    // Parse `beginbfchar ... endbfchar`
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find("beginbfchar") {
        let body_start = pos + rel + "beginbfchar".len();
        let Some(end_rel) = text[body_start..].find("endbfchar") else {
            break;
        };
        let body = &text[body_start..body_start + end_rel];
        let hexes = extract_angle_hex_tokens(body);
        for pair in hexes.chunks_exact(2) {
            let src = parse_hex_token_bytes(&pair[0]);
            let dst = parse_hex_token_bytes(&pair[1]);
            let decoded = decode_utf16be_bytes(&dst);
            if decoded.is_empty() {
                continue;
            }
            if src.len() == 2 {
                cmap.map_2byte
                    .insert(u16::from_be_bytes([src[0], src[1]]), decoded);
            } else if src.len() == 1 {
                cmap.map_1byte.insert(src[0], decoded);
            }
        }
        pos = body_start + end_rel + "endbfchar".len();
    }

    // Parse `beginbfrange ... endbfrange`
    pos = 0;
    while let Some(rel) = text[pos..].find("beginbfrange") {
        let body_start = pos + rel + "beginbfrange".len();
        let Some(end_rel) = text[body_start..].find("endbfrange") else {
            break;
        };
        let body = &text[body_start..body_start + end_rel];
        let bytes = body.as_bytes();
        let mut i = 0usize;
        let read_hex = |idx: &mut usize| -> Option<Vec<u8>> {
            while *idx < bytes.len() && bytes[*idx] != b'<' {
                *idx += 1;
            }
            if *idx >= bytes.len() || (*idx + 1 < bytes.len() && bytes[*idx + 1] == b'<') {
                return None;
            }
            let start = *idx + 1;
            *idx += 1;
            while *idx < bytes.len() && bytes[*idx] != b'>' {
                *idx += 1;
            }
            let tok = &body[start..(*idx).min(bytes.len())];
            if *idx < bytes.len() {
                *idx += 1;
            }
            Some(parse_hex_token_bytes(tok))
        };

        while i < bytes.len() {
            let Some(start_src) = read_hex(&mut i) else {
                break;
            };
            let Some(end_src) = read_hex(&mut i) else {
                break;
            };
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }

            let (start_code, end_code, is_two_byte) = if start_src.len() == 2 && end_src.len() == 2 {
                (
                    u16::from_be_bytes([start_src[0], start_src[1]]) as u32,
                    u16::from_be_bytes([end_src[0], end_src[1]]) as u32,
                    true,
                )
            } else if start_src.len() == 1 && end_src.len() == 1 {
                (start_src[0] as u32, end_src[0] as u32, false)
            } else {
                continue;
            };
            if end_code < start_code || (end_code - start_code) > 4096 {
                continue;
            }

            if bytes[i] == b'[' {
                let arr_start = i + 1;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                let arr_body = &body[arr_start..i.min(bytes.len())];
                if i < bytes.len() {
                    i += 1;
                }
                let dsts = extract_angle_hex_tokens(arr_body);
                for (offset, dst_tok) in dsts.iter().enumerate() {
                    let code = start_code + offset as u32;
                    if code > end_code {
                        break;
                    }
                    let decoded = decode_utf16be_bytes(&parse_hex_token_bytes(dst_tok));
                    if decoded.is_empty() {
                        continue;
                    }
                    if is_two_byte {
                        cmap.map_2byte.insert(code as u16, decoded);
                    } else {
                        cmap.map_1byte.insert(code as u8, decoded);
                    }
                }
            } else if let Some(dst_base) = read_hex(&mut i) {
                for code in start_code..=end_code {
                    let delta = code - start_code;
                    let dst_bytes = increment_be_bytes(&dst_base, delta);
                    let decoded = decode_utf16be_bytes(&dst_bytes);
                    if decoded.is_empty() {
                        continue;
                    }
                    if is_two_byte {
                        cmap.map_2byte.insert(code as u16, decoded);
                    } else {
                        cmap.map_1byte.insert(code as u8, decoded);
                    }
                }
            }
        }
        pos = body_start + end_rel + "endbfrange".len();
    }

    true
}

/// Pure-Rust PDF text-stream extractor supporting uncompressed & `/FlateDecode` zlib content
/// streams, `/ToUnicode` CMap `beginbfchar`/`beginbfrange` tables, UTF-16BE / Identity-H hex
/// strings, and `BT ... ET` (`Tj`, `TJ`, `Td`, `TD`, `T*`, `'`) operators. On macOS, falls back
/// to Apple PDFKit + Vision OCR when a PDF is scanned or yields fewer than 20 non-whitespace chars.
pub fn extract_text_from_pdf_bytes(bytes: &[u8]) -> String {
    let needle_start = b"stream";
    let needle_end = b"endstream";
    let mut cursor = 0usize;
    let mut streams: Vec<Vec<u8>> = Vec::new();
    let mut cmap = ToUnicodeCmap::default();

    while let Some(rel) = find_subslice(&bytes[cursor..], needle_start) {
        let pos = cursor + rel;
        // Skip "endstream" false match.
        if pos >= 3 && &bytes[pos - 3..pos] == b"end" {
            cursor = pos + needle_start.len();
            continue;
        }
        let mut data_start = pos + needle_start.len();
        if data_start < bytes.len() && bytes[data_start] == b'\r' {
            data_start += 1;
        }
        if data_start < bytes.len() && bytes[data_start] == b'\n' {
            data_start += 1;
        } else {
            cursor = pos + needle_start.len();
            continue;
        }
        let Some(end_rel) = find_subslice(&bytes[data_start..], needle_end) else {
            break;
        };
        let mut data_end = data_start + end_rel;
        while data_end > data_start
            && (bytes[data_end - 1] == b'\n' || bytes[data_end - 1] == b'\r')
        {
            data_end -= 1;
        }
        let raw_stream = &bytes[data_start..data_end];
        cursor = data_start + end_rel + needle_end.len();

        // Try zlib decompression first (standard `/FlateDecode`), fall back to raw stream bytes.
        let mut decompressed = Vec::new();
        let stream_vec: Vec<u8> = if ZlibDecoder::new(raw_stream)
            .read_to_end(&mut decompressed)
            .is_ok()
            && !decompressed.is_empty()
        {
            decompressed
        } else {
            raw_stream.to_vec()
        };

        if !parse_tounicode_cmap_into(&stream_vec, &mut cmap) {
            streams.push(stream_vec);
        }
    }

    let mut chunks: Vec<String> = Vec::new();
    for stream_bytes in &streams {
        let extracted = parse_pdf_content_stream_text(stream_bytes, &cmap);
        if !extracted.trim().is_empty() {
            chunks.push(extracted);
        }
    }

    let pure_rust = chunks.join("\n");
    let non_ws = pure_rust.chars().filter(|c| !c.is_whitespace()).count();
    if non_ws < 20
        && let Some(macos_txt) = macos_extract_pdf_bytes(bytes)
        && !macos_txt.trim().is_empty()
    {
        return macos_txt;
    }
    pure_rust
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_pdf_hex_bytes(raw: &[u8], cmap: &ToUnicodeCmap) -> String {
    if let Some(mapped) = cmap.decode_hex_bytes(raw) {
        return mapped;
    }
    if raw.len() >= 2 && raw.len().is_multiple_of(2) {
        if raw[0] == 0xFE && raw[1] == 0xFF {
            return decode_utf16be_bytes(raw);
        }
        // Identity-H / UTF-16BE ASCII pairs like <00480065006C006C006F> ("Hello").
        if raw
            .chunks_exact(2)
            .all(|p| p[0] == 0x00 && (p[1] >= 0x20 || matches!(p[1], b'\t' | b'\n' | b'\r')))
        {
            return decode_utf16be_bytes(raw);
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

fn parse_pdf_content_stream_text(stream: &[u8], cmap: &ToUnicodeCmap) -> String {
    let text = String::from_utf8_lossy(stream);
    let mut out = String::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut in_bt = false;

    let read_literal_string = |idx: &mut usize| -> String {
        // Assumes bytes[*idx] == b'('
        *idx += 1;
        let mut depth = 1usize;
        let mut s = String::new();
        while *idx < bytes.len() && depth > 0 {
            let b = bytes[*idx];
            *idx += 1;
            if b == b'\\' && *idx < bytes.len() {
                let esc = bytes[*idx];
                *idx += 1;
                match esc {
                    b'n' => s.push('\n'),
                    b'r' => s.push('\r'),
                    b't' => s.push('\t'),
                    b'(' => s.push('('),
                    b')' => s.push(')'),
                    b'\\' => s.push('\\'),
                    b'0'..=b'7' => {
                        let mut oct = (esc - b'0') as u32;
                        for _ in 0..2 {
                            if *idx < bytes.len() && (b'0'..=b'7').contains(&bytes[*idx]) {
                                oct = oct * 8 + (bytes[*idx] - b'0') as u32;
                                *idx += 1;
                            } else {
                                break;
                            }
                        }
                        if let Some(ch) = char::from_u32(oct) {
                            s.push(ch);
                        }
                    }
                    other => s.push(other as char),
                }
            } else if b == b'(' {
                depth += 1;
                s.push('(');
            } else if b == b')' {
                depth -= 1;
                if depth > 0 {
                    s.push(')');
                }
            } else {
                s.push(b as char);
            }
        }
        s
    };

    let read_hex_string = |idx: &mut usize| -> String {
        // Assumes bytes[*idx] == b'<'
        *idx += 1;
        let mut hex = Vec::new();
        while *idx < bytes.len() && bytes[*idx] != b'>' {
            let b = bytes[*idx];
            *idx += 1;
            if b.is_ascii_hexdigit() {
                hex.push(b);
            }
        }
        if *idx < bytes.len() && bytes[*idx] == b'>' {
            *idx += 1;
        }
        if hex.len() % 2 == 1 {
            hex.push(b'0');
        }
        let mut decoded = Vec::with_capacity(hex.len() / 2);
        for pair in hex.chunks_exact(2) {
            if let Ok(hex_str) = std::str::from_utf8(pair)
                && let Ok(val) = u8::from_str_radix(hex_str, 16)
            {
                decoded.push(val);
            }
        }
        decode_pdf_hex_bytes(&decoded, cmap)
    };

    let mut pending_strings: Vec<String> = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            let lit = read_literal_string(&mut i);
            if in_bt {
                pending_strings.push(lit);
            }
            continue;
        }
        if b == b'<' && i + 1 < bytes.len() && bytes[i + 1] != b'<' {
            let hex = read_hex_string(&mut i);
            if in_bt {
                pending_strings.push(hex);
            }
            continue;
        }
        if b == b'[' && in_bt {
            i += 1;
            let mut arr_str = String::new();
            while i < bytes.len() && bytes[i] != b']' {
                if bytes[i] == b'(' {
                    arr_str.push_str(&read_literal_string(&mut i));
                } else if bytes[i] == b'<' && i + 1 < bytes.len() && bytes[i + 1] != b'<' {
                    arr_str.push_str(&read_hex_string(&mut i));
                } else if bytes[i] == b'-' || bytes[i].is_ascii_digit() {
                    let start = i;
                    i += 1;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_digit() || bytes[i] == b'.')
                    {
                        i += 1;
                    }
                    if let Ok(num) = std::str::from_utf8(&bytes[start..i])
                        .unwrap_or("")
                        .parse::<f64>()
                    {
                        // Large negative kerning adjustment represents a word space in TJ arrays.
                        if num < -120.0 && !arr_str.ends_with(' ') {
                            arr_str.push(' ');
                        }
                    }
                } else {
                    i += 1;
                }
            }
            if i < bytes.len() && bytes[i] == b']' {
                i += 1;
            }
            if !arr_str.is_empty() {
                pending_strings.push(arr_str);
            }
            continue;
        }
        // Read token/operator.
        let tok_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'(' | b')' | b'[' | b']' | b'<' | b'>' | b'/' | b'%')
        {
            i += 1;
        }
        if i == tok_start {
            i += 1;
            continue;
        }
        let tok = &text[tok_start..i];
        match tok {
            "BT" => {
                in_bt = true;
                pending_strings.clear();
            }
            "ET" => {
                in_bt = false;
                pending_strings.clear();
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
            }
            "Tj" | "TJ" => {
                if in_bt && !pending_strings.is_empty() {
                    for s in pending_strings.drain(..) {
                        out.push_str(&s);
                    }
                    out.push('\n');
                }
            }
            "'" | "\"" => {
                if in_bt && !pending_strings.is_empty() {
                    if !out.ends_with('\n') && !out.is_empty() {
                        out.push('\n');
                    }
                    for s in pending_strings.drain(..) {
                        out.push_str(&s);
                    }
                    out.push('\n');
                }
            }
            "Td" | "TD" | "T*" => {
                pending_strings.clear();
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    out
}

/// Parses ISO (`YYYY-MM-DD`), US numeric (`MM/DD/YYYY`, `M/D/YY`, `MM-DD-YYYY`), and US
/// month-name dates (`Jun 14, 2026`, `October 3, 2026`, `14 Jun 2026`) from receipt text.
pub fn parse_receipt_date_from_text(text: &str) -> Option<NaiveDate> {
    // 1. ISO YYYY-MM-DD
    let iso_re = Regex::new(r"\b(\d{4})-(\d{2})-(\d{2})\b").expect("valid iso regex");
    if let Some(c) = iso_re.captures(text)
        && let Ok(d) = NaiveDate::parse_from_str(&c[0], "%Y-%m-%d")
    {
        return Some(d);
    }

    // 2. US numeric M/D/YYYY, MM/DD/YYYY, M/D/YY, MM-DD-YYYY
    let us_re =
        Regex::new(r"\b(\d{1,2})[/-](\d{1,2})[/-](\d{2,4})\b").expect("valid us date regex");
    for c in us_re.captures_iter(text) {
        let m: u32 = c[1].parse().ok()?;
        let day: u32 = c[2].parse().ok()?;
        let mut yr: i32 = c[3].parse().ok()?;
        if yr < 100 {
            yr += 2000;
        }
        if (1990..=2100).contains(&yr)
            && let Some(d) = NaiveDate::from_ymd_opt(yr, m, day)
        {
            return Some(d);
        }
    }

    // 3. US month name: "Jun 14, 2026", "June 14, 2026", "Oct. 3, 2026"
    let mon_re = Regex::new(
        r"(?i)\b(jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t(?:ember)?)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)\.?\s+(\d{1,2})(?:st|nd|rd|th)?,?\s+(\d{4})\b",
    )
    .expect("valid month regex");
    if let Some(c) = mon_re.captures(text)
        && let (Some(m), Ok(day), Ok(yr)) = (
            month_name_to_num(&c[1]),
            c[2].parse::<u32>(),
            c[3].parse::<i32>(),
        )
        && let Some(d) = NaiveDate::from_ymd_opt(yr, m, day)
    {
        return Some(d);
    }

    // 4. Day-first month name: "14 Jun 2026"
    let dmy_re = Regex::new(
        r"(?i)\b(\d{1,2})\s+(jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t(?:ember)?)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)\.?\s+(\d{4})\b",
    )
    .expect("valid dmy regex");
    if let Some(c) = dmy_re.captures(text)
        && let (Ok(day), Some(m), Ok(yr)) = (
            c[1].parse::<u32>(),
            month_name_to_num(&c[2]),
            c[3].parse::<i32>(),
        )
        && let Some(d) = NaiveDate::from_ymd_opt(yr, m, day)
    {
        return Some(d);
    }

    None
}

fn month_name_to_num(raw: &str) -> Option<u32> {
    match raw.trim().to_ascii_lowercase().get(..3)? {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

/// Finds an active non-header expense account in `catalog` whose name or tax hint matches any
/// needle in `any_needles` while excluding `exclude_needles`.
fn find_expense_account_by_name(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    any_needles: &[&str],
    exclude_needles: &[&str],
) -> Option<AccountCode> {
    catalog
        .values()
        .filter(|a| a.active && a.account_type == AccountType::Expense && a.code.as_str() != "6000")
        .find(|a| {
            let hay = format!(
                "{} {}",
                a.name.to_ascii_lowercase(),
                a.tax_line_hint
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase()
            );
            any_needles.iter().any(|n| hay.contains(n))
                && !exclude_needles.iter().any(|ex| hay.contains(ex))
        })
        .map(|a| a.code.clone())
}

/// Resolves the best generic supplies / operating fallback account in `catalog` without ever
/// selecting `6320 Commodity Checkoff Fees` on an `ag_farm` CoA.
fn resolve_generic_supplies_fallback(
    catalog: Option<&BTreeMap<AccountCode, BooksAccount>>,
) -> AccountCode {
    if let Some(cat) = catalog {
        if let Some(ac) = find_expense_account_by_name(
            cat,
            &[
                "farm supplies",
                "office & shop supplies",
                "small tools & supplies",
                "shop supplies",
                "supplies",
            ],
            &["checkoff", "prepaid"],
        ) {
            return ac;
        }
        if let Some(ac) = find_expense_account_by_name(
            cat,
            &["other farm expenses", "other operating", "miscellaneous"],
            &["checkoff"],
        ) {
            return ac;
        }
        if let Some(a) = cat.values().find(|a| {
            a.active
                && a.account_type == AccountType::Expense
                && a.code.as_str() != "6000"
                && !a.name.to_ascii_lowercase().contains("checkoff")
        }) {
            return a.code.clone();
        }
    }
    AccountCode::from(small_biz_accounts::OFFICE_SHOP_SUPPLIES)
}

/// Parses supplied text for vendor, ISO/US date, subtotal, tax, and total,
/// and suggests a category mapped semantically against the active Chart of Accounts
/// (zero external network calls, zero cross-industry GL code collisions).
pub fn extract_receipt_fields_locally(text: &str) -> ExtractedReceiptFields {
    extract_receipt_fields_for_catalog(text, None)
}

/// Catalog-aware receipt extraction resolving semantic roles & active CoA account names
/// (e.g., on `ag_farm`: seed -> `6260`, fertilizer -> `6170`, chemical -> `6110`, fuel -> `6190`,
/// equipment repairs -> `6250`, utilities -> `6300`, insurance -> `6200`, fallback -> `6280`).
pub fn extract_receipt_fields_for_catalog(
    text: &str,
    catalog: Option<&BTreeMap<AccountCode, BooksAccount>>,
) -> ExtractedReceiptFields {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let vendor = lines
        .iter()
        .find_map(|l| {
            let low = l.to_ascii_lowercase();
            if let Some(rest) = low.strip_prefix("vendor:") {
                let offset = l.len() - rest.len();
                return Some(l[offset..].trim().to_string());
            }
            if let Some(rest) = low.strip_prefix("merchant:") {
                let offset = l.len() - rest.len();
                return Some(l[offset..].trim().to_string());
            }
            None
        })
        .or_else(|| {
            lines
                .iter()
                .find(|l| l.chars().filter(|c| c.is_alphanumeric()).count() >= 2)
                .or_else(|| lines.first())
                .map(|s| (*s).to_string())
        });

    let date = parse_receipt_date_from_text(text);

    let subtotal = extract_labeled_amount(text, &["subtotal", "sub-total", "sub total"]);
    let tax = extract_labeled_amount(text, &["sales tax", "tax", "vat"]);
    let total_match = extract_receipt_total_with_source(text);
    let total = total_match.map(|(amt, _)| amt);
    let total_source = total_match.map(|(_, src)| src);

    let pick_semantic = |needles: &[&str], excludes: &[&str], no_catalog_fallback: &str| -> AccountCode {
        if let Some(cat) = catalog {
            if let Some(found) = find_expense_account_by_name(cat, needles, excludes) {
                return found;
            }
            return resolve_generic_supplies_fallback(Some(cat));
        }
        AccountCode::from(no_catalog_fallback)
    };
    let pick_role = |role: AccountRole, fallback: &str| -> AccountCode {
        if let Some(cat) = catalog {
            resolve_account_in_catalog(cat, role, fallback)
        } else {
            AccountCode::from(fallback)
        }
    };

    let low = text.to_ascii_lowercase();
    let has_word = |needle: &str| -> bool {
        low.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| tok == needle)
    };
    let (suggested_category, suggested_category_reason) = if low.contains("anhydrous")
        || low.contains("fertilizer")
        || has_word("urea")
        || low.contains("potash")
        || low.contains("phosphate")
        || low.contains("ag lime")
        || has_word("lime")
        || low.contains("liquid nitrogen")
        || low.contains("co-op fertilizer")
    {
        (
            pick_semantic(
                &["fertilizer", "lime"],
                &["checkoff"],
                small_biz_accounts::OFFICE_SHOP_SUPPLIES,
            ),
            "Matched fertilizer & lime keywords".to_string(),
        )
    } else if low.contains("herbicide")
        || low.contains("pesticide")
        || low.contains("fungicide")
        || low.contains("insecticide")
        || low.contains("roundup")
        || low.contains("glyphosate")
        || low.contains("atrazine")
        || low.contains("dicamba")
        || low.contains("syngenta")
        || low.contains("crop protection")
        || low.contains("chemical")
    {
        (
            pick_semantic(
                &["chemical", "crop protection", "herbicide", "pesticide"],
                &["checkoff"],
                small_biz_accounts::OFFICE_SHOP_SUPPLIES,
            ),
            "Matched chemical & crop protection keywords".to_string(),
        )
    } else if low.contains("seed corn")
        || low.contains("soybean seed")
        || low.contains("wheat seed")
        || low.contains("pioneer")
        || low.contains("dekalb")
        || low.contains("asgrow")
        || low.contains("brevant")
        || low.contains("nutrien")
        || low.contains("seeds")
        || low.contains("seed ")
        || low.contains("plants")
    {
        (
            pick_semantic(
                &["seeds & plants", "seed", "plants"],
                &["checkoff", "prepaid"],
                small_biz_accounts::OFFICE_SHOP_SUPPLIES,
            ),
            "Matched seed & plant input keywords".to_string(),
        )
    } else if low.contains("diesel")
        || low.contains("gasoline")
        || low.contains("fuel")
        || low.contains("cenex")
        || low.contains("casey")
        || low.contains("phillips 66")
        || low.contains("quiktrip")
        || low.contains("shell oil")
        || low.contains("pilot travel")
        || low.contains("love's")
    {
        (
            pick_role(AccountRole::Fuel, small_biz_accounts::FUEL_OIL_EXPENSE),
            "Matched fuel/diesel/gasoline keywords".to_string(),
        )
    } else if low.contains("veterinary")
        || low.contains("vet clinic")
        || low.contains("animal health")
        || low.contains("livestock medicine")
        || low.contains("vaccine")
        || low.contains("breeding")
        || low.contains(" vet ")
        || low.starts_with("vet ")
    {
        (
            pick_semantic(
                &["veterinary", "breeding", "medicine", "vet"],
                &["software"],
                small_biz_accounts::OFFICE_SHOP_SUPPLIES,
            ),
            "Matched veterinary & animal health keywords".to_string(),
        )
    } else if low.contains("cattle feed")
        || low.contains("livestock feed")
        || low.contains("feed ")
        || low.contains("purina")
        || low.contains("mineral block")
        || low.contains("alfalfa")
        || low.contains("silage")
        || low.contains("hay bale")
    {
        (
            pick_semantic(
                &["feed purchased", "feed"],
                &["checkoff"],
                small_biz_accounts::OFFICE_SHOP_SUPPLIES,
            ),
            "Matched livestock feed keywords".to_string(),
        )
    } else if low.contains("custom hire")
        || low.contains("custom harvest")
        || low.contains("custom combine")
        || low.contains("custom spray")
        || low.contains("custom baling")
        || low.contains("machine work")
        || low.contains("aerial application")
    {
        (
            pick_semantic(
                &["custom hire", "machine work"],
                &["checkoff"],
                small_biz_accounts::CONTRACTORS_EXPENSE,
            ),
            "Matched custom hire & machine work keywords".to_string(),
        )
    } else if low.contains("john deere")
        || low.contains("case ih")
        || low.contains("new holland")
        || low.contains("kubota")
        || low.contains("implement")
        || low.contains("equipment repair")
        || low.contains("tractor repair")
        || low.contains("combine repair")
        || low.contains("repair")
        || low.contains("hydraulic hose")
        || low.contains("scag")
        || low.contains("toro")
        || low.contains("exmark")
        || low.contains("stihl")
        || low.contains("mower")
        || low.contains("trimmer")
    {
        (
            pick_semantic(
                &["repairs & maintenance", "repairs", "repair", "maintenance"],
                &["chemical"],
                small_biz_accounts::OFFICE_SHOP_SUPPLIES,
            ),
            "Matched equipment repair & maintenance keywords".to_string(),
        )
    } else if low.contains("insurance")
        || low.contains("farm bureau")
        || low.contains("crop hail")
        || low.contains("multi-peril")
        || low.contains("liability policy")
    {
        (
            pick_semantic(
                &["insurance"],
                &["checkoff"],
                small_biz_accounts::UTILITIES_INSURANCE,
            ),
            "Matched insurance keywords".to_string(),
        )
    } else if low.contains("electric")
        || low.contains("oppd")
        || low.contains("nppd")
        || low.contains("evergy")
        || low.contains("propane")
        || low.contains("natural gas")
        || low.contains("utility")
        || low.contains("utilities")
        || low.contains("power district")
        || low.contains("verizon")
    {
        let acct = if let Some(cat) = catalog {
            find_expense_account_by_name(cat, &["utilit"], &["insurance", "checkoff"])
                .or_else(|| find_expense_account_by_name(cat, &["utilit"], &["checkoff"]))
                .unwrap_or_else(|| resolve_generic_supplies_fallback(Some(cat)))
        } else {
            AccountCode::from(small_biz_accounts::UTILITIES_INSURANCE)
        };
        (acct, "Matched electric/propane/utilities keywords".to_string())
    } else if low.contains("ups")
        || low.contains("fedex")
        || low.contains("usps")
        || low.contains("dhl")
        || low.contains("freight")
        || low.contains("trucking")
        || low.contains("hauling")
        || low.contains("shipping")
        || low.contains("pirate ship")
    {
        (
            pick_semantic(
                &["freight", "trucking", "shipping"],
                &["checkoff"],
                small_biz_accounts::SHIPPING_FREIGHT,
            ),
            "Matched freight/trucking/shipping keywords".to_string(),
        )
    } else if low.contains("aws")
        || low.contains("github")
        || low.contains("software")
        || low.contains("saas")
        || low.contains("subscription")
        || low.contains("jobber")
        || low.contains("gusto")
        || low.contains("adobe")
    {
        (
            pick_semantic(
                &["software", "subscription", "dispatch"],
                &["veterinary", "breeding"],
                small_biz_accounts::SOFTWARE_EXPENSE,
            ),
            "Matched software/subscription keywords".to_string(),
        )
    } else if low.contains("cash rent")
        || low.contains("farmland")
        || low.contains("pasture rent")
    {
        (
            pick_semantic(
                &["farmland", "cash rent", "pasture", "rent"],
                &["checkoff"],
                small_biz_accounts::RENT_EXPENSE,
            ),
            "Matched farmland/pasture rent keywords".to_string(),
        )
    } else if low.contains("rent") || low.contains("lease") {
        (
            pick_semantic(
                &["rent", "lease", "facilities"],
                &["checkoff"],
                small_biz_accounts::RENT_EXPENSE,
            ),
            "Matched rent/lease keywords".to_string(),
        )
    } else if low.contains("hotel")
        || low.contains("marriott")
        || low.contains("hilton")
        || low.contains("airlines")
        || low.contains("restaurant")
        || low.contains("travel")
    {
        (
            pick_semantic(
                &["meals", "travel"],
                &["checkoff"],
                small_biz_accounts::MEALS_TRAVEL,
            ),
            "Matched meals/travel keywords".to_string(),
        )
    } else if low.contains("bank fee") || low.contains("service charge") {
        (
            pick_semantic(
                &["bank service", "bank fee"],
                &["interest", "mortgage"],
                small_biz_accounts::BANK_FEES,
            ),
            "Matched bank fee keywords".to_string(),
        )
    } else if low.contains("mcmaster")
        || low.contains("harvey tool")
        || low.contains("kennametal")
        || low.contains("grainger")
        || low.contains("digikey")
        || low.contains("mouser")
        || low.contains("pump")
        || low.contains("valve")
        || low.contains("hardware")
        || low.contains("carbide")
        || low.contains("siteone")
        || low.contains("lesco")
        || low.contains("mulch")
    {
        (
            resolve_generic_supplies_fallback(catalog),
            "Check for an existing purchase order or stock receipt before expensing shop/farm supplies"
                .to_string(),
        )
    } else {
        (
            resolve_generic_supplies_fallback(catalog),
            "Default supplies/operating category from active Chart of Accounts (review before approving)"
                .to_string(),
        )
    };

    let confidence = match total_source {
        Some(TotalMatchSource::LabeledTier1Or2) if vendor.is_some() && date.is_some() => "high",
        Some(TotalMatchSource::LabeledTier1Or2) | Some(TotalMatchSource::LabeledTier3) => {
            if vendor.is_some() || date.is_some() {
                "medium"
            } else {
                "low"
            }
        }
        Some(TotalMatchSource::LargestCurrencyFallback) => {
            if vendor.is_some() && date.is_some() {
                "medium"
            } else {
                "low"
            }
        }
        None => "low",
    }
    .to_string();

    ExtractedReceiptFields {
        extractor_mode: if text.trim().is_empty() {
            "manual_review"
        } else {
            "local_text"
        }
        .into(),
        vendor,
        date,
        subtotal,
        tax,
        total,
        confidence,
        suggested_category,
        suggested_category_reason,
        candidate_statement_line_ids: Vec::new(),
    }
}

// Matches explicit `$`-prefixed signed currency figures, including OCR-smudged or dropped
// decimal dots such as `$24,27400`, `$24.27400`, `$24.274.00`, `$24,274 00`, and `$41400`.
const SIGNED_DOLLAR_PATTERN: &str = concat!(
    r"(?:\(\s*\$\s*|\$\s*\(\s*|[-−–]\s*\$\s*|\$\s*[-−–]\s*|\$\s*)",
    r"(?:",
    r"(?:[0-9]{1,3}(?:[,.]\s*[0-9]{3})+|[0-9]+)\.[0-9]{2}\b",
    r"|[0-9]{1,3}(?:[,.]\s*[0-9]{3})*[,.]\s*[0-9]{5}\b",
    r"|(?:[0-9]{1,3}(?:[,.]\s*[0-9]{3})+|[0-9]+),[0-9]{2}\b",
    r"|[0-9]{5,}\b",
    r"|(?:[0-9]{1,3}(?:[,.]\s*[0-9]{3})+|[0-9]+)[ \t]+[0-9]{2}\b",
    r")",
    r"(?:\s*\)|[-−–]|\s*(?i:cr)\b)?",
);

// Matches signed currency or decimal figures with optional `$`, accounting parentheses,
// trailing minus/CR, and OCR-smudged decimal separators on labeled amount lines.
const SIGNED_AMT_PATTERN: &str = concat!(
    r"(?:",
    r"(?:\(\s*\$\s*|\$\s*\(\s*|[-−–]\s*\$\s*|\$\s*[-−–]\s*|\$\s*)",
    r"(?:",
    r"(?:[0-9]{1,3}(?:[,.]\s*[0-9]{3})+|[0-9]+)\.[0-9]{2}\b",
    r"|[0-9]{1,3}(?:[,.]\s*[0-9]{3})*[,.]\s*[0-9]{5}\b",
    r"|(?:[0-9]{1,3}(?:[,.]\s*[0-9]{3})+|[0-9]+),[0-9]{2}\b",
    r"|[0-9]{5,}\b",
    r"|(?:[0-9]{1,3}(?:[,.]\s*[0-9]{3})+|[0-9]+)[ \t]+[0-9]{2}\b",
    r")",
    r"|(?:(?:\(\s*|[-−–]\s*)?",
    r"(?:",
    r"(?:[0-9]{1,3}(?:[,.]\s*[0-9]{3})+|[0-9]+)\.[0-9]{2}\b",
    r"|[0-9]{1,3}(?:[,.]\s*[0-9]{3})*[,.]\s*[0-9]{5}\b",
    r"|[0-9]{1,3}(?:[,.]\s*[0-9]{3})+[ \t]+[0-9]{2}\b",
    r"))",
    r")",
    r"(?:\s*\)|[-−–]|\s*(?i:cr)\b)?",
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TotalMatchSource {
    LabeledTier1Or2,
    LabeledTier3,
    LargestCurrencyFallback,
}

fn is_unit_rate_amount_prefix(line: &str, match_start: usize) -> bool {
    let before = line[..match_start].trim_end();
    if before.ends_with('@') {
        return true;
    }
    let low = before.to_ascii_lowercase();
    let trimmed = low.trim_end_matches(|c: char| matches!(c, ':' | '-' | ' ' | '\t'));
    if trimmed.ends_with('@') {
        return true;
    }
    for slash_unit in [
        "/gal", "/bu", "/ton", "/bag", "/lb", "/hr", "/acre", "/unit", "/ea",
    ] {
        if trimmed.ends_with(slash_unit) {
            return true;
        }
    }
    for word in ["ea", "each", "per"] {
        if let Some(prefix) = trimmed.strip_suffix(word)
            && (prefix.is_empty()
                || !prefix
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric))
        {
            return true;
        }
    }
    false
}

fn uses_space_separated_cents(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(first) = trimmed.find(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let Some(last) = trimmed.rfind(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let core = &trimmed[first..=last];
    if core.len() < 4 {
        return false;
    }
    let bytes = core.as_bytes();
    let n = bytes.len();
    bytes[n - 1].is_ascii_digit()
        && bytes[n - 2].is_ascii_digit()
        && matches!(bytes[n - 3], b' ' | b'\t')
}

fn is_valid_amount_token(line: &str, m: regex::Match<'_>) -> bool {
    if is_unit_rate_amount_prefix(line, m.start()) {
        return false;
    }
    if uses_space_separated_cents(m.as_str()) {
        let after = line[m.end()..].trim();
        return after.is_empty() || after.eq_ignore_ascii_case("usd");
    }
    true
}

/// Parses a matched OCR money token into a signed [`Decimal`], preserving leading/trailing minus
/// signs, `CR` credit suffixes, balanced accounting parentheses such as `($320.00)`, and
/// dropped or smudged decimal separators such as `$24,27400`, `$24.27400`, `$24,274 00`, and `$41400`.
fn parse_ocr_amount_match(raw: &str) -> Option<Decimal> {
    let trimmed = raw.trim();
    let is_parens = trimmed.contains('(') && trimmed.contains(')');
    let has_minus =
        trimmed.contains('-') || trimmed.contains('\u{2212}') || trimmed.contains('\u{2013}');
    let has_cr = trimmed.to_ascii_lowercase().ends_with("cr");
    let is_negative = is_parens || has_minus || has_cr;

    let first = trimmed.find(|c: char| c.is_ascii_digit())?;
    let last = trimmed.rfind(|c: char| c.is_ascii_digit())?;
    let core = &trimmed[first..=last];
    let bytes = core.as_bytes();
    let n = bytes.len();

    let trailing_two_cents = n >= 4
        && bytes[n - 1].is_ascii_digit()
        && bytes[n - 2].is_ascii_digit()
        && matches!(bytes[n - 3], b'.' | b',' | b' ' | b'\t');

    let dropped_dot_after_sep = core.rfind(['.', ',']).is_some_and(|sep_idx| {
        let tail = core[sep_idx + 1..].trim_start();
        tail.len() == 5 && tail.bytes().all(|b| b.is_ascii_digit())
    });

    let ungrouped_dollar_cents = trimmed.contains('$')
        && core.len() >= 5
        && core.bytes().all(|b| b.is_ascii_digit());

    let digits: String = core.chars().filter(|c| c.is_ascii_digit()).collect();
    let normalized = if (trailing_two_cents || dropped_dot_after_sep || ungrouped_dollar_cents)
        && digits.len() >= 3
    {
        let split_at = digits.len() - 2;
        format!("{}.{}", &digits[..split_at], &digits[split_at..])
    } else {
        core.chars()
            .filter(|c| c.is_ascii_digit() || *c == '.')
            .collect()
    };

    let val = normalized.parse::<Decimal>().ok()?;
    if is_negative && !val.is_zero() {
        Some(-val)
    } else {
        Some(val)
    }
}

fn is_credit_or_adjustment_line(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    let has_credit_word = low.contains("credit") && !low.contains("credit card");
    has_credit_word
        || low.contains("discount")
        || low.contains("patronage")
        || low.contains("rebate")
        || low.contains("payment applied")
        || low.contains("payments applied")
        || low.contains("less payment")
        || low.contains("refund")
        || low.contains("allowance")
        || low.contains("coupon")
        || low.contains("savings")
        || low.contains("deduction")
}

fn is_excluded_tier2_total_line(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    low.contains("subtotal")
        || low.contains("sub-total")
        || low.contains("sub total")
        || low.contains("tax total")
        || low.contains("total tax")
        || low.contains("credit total")
        || low.contains("total credit")
        || low.contains("discount total")
        || low.contains("total discount")
        || low.contains("total weight")
        || low.contains("total gallons")
        || low.contains("total bushels")
        || low.contains("total qty")
        || low.contains("total units")
}

fn find_label_offset(low: &str, label: &str) -> Option<usize> {
    let mut start = 0usize;
    while let Some(rel) = low[start..].find(label) {
        let pos = start + rel;
        let end = pos + label.len();
        let prev_ok = pos == 0 || !low.as_bytes()[pos - 1].is_ascii_alphabetic();
        let next_ok = end == low.len() || !low.as_bytes()[end].is_ascii_alphabetic();
        if prev_ok && next_ok {
            return Some(pos);
        }
        start = pos + 1;
    }
    None
}

fn trim_label_separator(tail: &str) -> &str {
    let s = tail.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, ':' | '=' | '\u{2014}')
    });
    if let Some(rest) = s.strip_prefix("- ") {
        rest.trim_start()
    } else if let Some(rest) = s.strip_prefix("\u{2013} ") {
        rest.trim_start()
    } else {
        s
    }
}

fn parse_standalone_positive_amount(line: &str, amt_re: &Regex) -> Option<Decimal> {
    if is_credit_or_adjustment_line(line) {
        return None;
    }
    let m = amt_re.find(line)?;
    if !is_valid_amount_token(line, m) {
        return None;
    }
    let val = parse_ocr_amount_match(m.as_str())?;
    if val <= Decimal::ZERO {
        return None;
    }
    // Confirm the adjacent line carries only the standalone currency figure (plus optional USD/punctuation).
    let mut remainder = String::with_capacity(line.len());
    remainder.push_str(&line[..m.start()]);
    remainder.push_str(&line[m.end()..]);
    let alpha_only: String = remainder
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .collect();
    if alpha_only.is_empty() || alpha_only.eq_ignore_ascii_case("usd") {
        Some(val)
    } else {
        None
    }
}

fn is_separator_line(line: &str) -> bool {
    !line.chars().any(|c| c.is_ascii_alphanumeric())
}

fn extract_positive_by_labels(
    lines: &[&str],
    labels: &[&str],
    exclude_credit_lines: bool,
    exclude_tier2_subtotals: bool,
) -> Option<Decimal> {
    let amt_re = Regex::new(SIGNED_AMT_PATTERN).expect("valid amt regex");
    let dollar_re = Regex::new(SIGNED_DOLLAR_PATTERN).expect("valid dollar regex");

    // Pass 1: same-line positive amounts after a matching label (prefer the bottom-most match).
    let mut same_line_match: Option<Decimal> = None;
    for line in lines {
        if exclude_tier2_subtotals && is_excluded_tier2_total_line(line) {
            continue;
        }
        let low = line.to_ascii_lowercase();
        for label in labels {
            if let Some(pos) = find_label_offset(&low, label) {
                if exclude_credit_lines && is_credit_or_adjustment_line(&line[..pos]) {
                    continue;
                }
                if exclude_tier2_subtotals && is_credit_or_adjustment_line(line) {
                    continue;
                }
                let tail = trim_label_separator(&line[pos + label.len()..]);
                let candidate = amt_re
                    .find_iter(tail)
                    .filter(|m| is_valid_amount_token(tail, *m))
                    .filter_map(|m| parse_ocr_amount_match(m.as_str()))
                    .filter(|d| *d > Decimal::ZERO)
                    .last();
                if let Some(val) = candidate {
                    same_line_match = Some(val);
                    break;
                }
            }
        }
    }
    if same_line_match.is_some() {
        return same_line_match;
    }

    // Pass 2: multi-line split rows where the label sits on line `i` and a standalone positive
    // currency figure sits on `i+1` (or `i+2` past a dashed rule) or `i-1`.
    let mut adjacent_match: Option<Decimal> = None;
    for (idx, line) in lines.iter().enumerate() {
        if exclude_credit_lines && is_credit_or_adjustment_line(line) {
            continue;
        }
        if exclude_tier2_subtotals && is_excluded_tier2_total_line(line) {
            continue;
        }
        let low = line.to_ascii_lowercase();
        let matched_label = labels.iter().any(|l| find_label_offset(&low, l).is_some());
        if !matched_label {
            continue;
        }
        // Skip rows that already carry an amount on the same line (such as a negative credit).
        if amt_re.is_match(line) {
            continue;
        }

        if let Some(next1) = lines.get(idx + 1) {
            if let Some(val) = parse_standalone_positive_amount(next1, &dollar_re)
                .or_else(|| parse_standalone_positive_amount(next1, &amt_re))
            {
                adjacent_match = Some(val);
                continue;
            }
            if is_separator_line(next1)
                && let Some(next2) = lines.get(idx + 2)
                && let Some(val) = parse_standalone_positive_amount(next2, &dollar_re)
                    .or_else(|| parse_standalone_positive_amount(next2, &amt_re))
            {
                adjacent_match = Some(val);
                continue;
            }
        }

        if idx > 0
            && let Some(prev) = lines.get(idx - 1)
            && let Some(val) = parse_standalone_positive_amount(prev, &dollar_re)
        {
            adjacent_match = Some(val);
        }
    }
    adjacent_match
}

fn extract_labeled_amount(text: &str, labels: &[&str]) -> Option<Decimal> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    extract_positive_by_labels(&lines, labels, true, false)
}

/// Selects the invoice total by strict label priority, excluding negative credit lines,
/// unit-rate prices, and subtotal rows when higher-priority total labels exist.
fn extract_receipt_total_with_source(text: &str) -> Option<(Decimal, TotalMatchSource)> {
    const TIER_1_LABELS: &[&str] = &[
        "grand total",
        "total due",
        "balance due",
        "amount due",
        "net amount due",
        "net total",
        "invoice total",
        "please pay",
        "pay this amount",
    ];
    const TIER_2_LABELS: &[&str] = &["total"];
    const TIER_3_LABELS: &[&str] = &["amount"];

    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();

    if let Some(amt) = extract_positive_by_labels(&lines, TIER_1_LABELS, true, false) {
        return Some((amt, TotalMatchSource::LabeledTier1Or2));
    }
    if let Some(amt) = extract_positive_by_labels(&lines, TIER_2_LABELS, true, true) {
        return Some((amt, TotalMatchSource::LabeledTier1Or2));
    }
    if let Some(amt) = extract_positive_by_labels(&lines, TIER_3_LABELS, true, true) {
        return Some((amt, TotalMatchSource::LabeledTier3));
    }
    extract_largest_currency_amount(text).map(|amt| (amt, TotalMatchSource::LargestCurrencyFallback))
}

/// Fallback for receipts where a total label is separated from its currency figure: returns the
/// largest positive explicit `$`-prefixed amount outside credit, adjustment, or unit-rate tokens.
fn extract_largest_currency_amount(text: &str) -> Option<Decimal> {
    let dollar_re = Regex::new(SIGNED_DOLLAR_PATTERN).expect("valid dollar regex");
    let mut best: Option<Decimal> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || is_credit_or_adjustment_line(line) {
            continue;
        }
        for m in dollar_re.find_iter(line) {
            if !is_valid_amount_token(line, m) {
                continue;
            }
            if let Some(val) = parse_ocr_amount_match(m.as_str())
                && val > Decimal::ZERO
                && best.is_none_or(|b| val > b)
            {
                best = Some(val);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::purchasing::list_vendor_bills;
    use bomcad_erp_core::CompanyCode;
    use bomcad_master::BusinessProfile;
    use bomcad_platform_db::TenantDb;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    use std::sync::Arc;

    #[test]
    fn parses_us_dates_and_extracts_flate_compressed_pdf_receipt_text() {
        // US date formats + Month name formats.
        assert_eq!(
            parse_receipt_date_from_text("Date: 06/14/2026\nTotal: $84.50"),
            NaiveDate::from_ymd_opt(2026, 6, 14)
        );
        assert_eq!(
            parse_receipt_date_from_text("Invoice Date 6/4/26"),
            NaiveDate::from_ymd_opt(2026, 6, 4)
        );
        assert_eq!(
            parse_receipt_date_from_text("Issued Jun 19, 2026"),
            NaiveDate::from_ymd_opt(2026, 6, 19)
        );

        // Build a real /FlateDecode PDF content stream with BT..ET Tj & TJ operators.
        let content_stream = b"BT\n/F1 12 Tf\n(Central Valley Co-op Fuel) Tj\n0 -14 Td\n(Date: 07/04/2026) Tj\n0 -14 Td\n[(Subtotal: ) -10 ($120.00)] TJ\n0 -14 Td\n(Total: $128.40) Tj\nET\n";
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(content_stream).unwrap();
        let compressed = enc.finish().unwrap();

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Length ");
        pdf.extend_from_slice(compressed.len().to_string().as_bytes());
        pdf.extend_from_slice(b" /Filter /FlateDecode >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");

        let extracted_text = extract_text_from_pdf_bytes(&pdf);
        assert!(
            extracted_text.contains("Central Valley Co-op Fuel"),
            "PDF extractor must decompress /FlateDecode text streams: '{extracted_text}'"
        );
        let fields = extract_receipt_fields_locally(&extracted_text);
        assert_eq!(fields.vendor.as_deref(), Some("Central Valley Co-op Fuel"));
        assert_eq!(fields.date, NaiveDate::from_ymd_opt(2026, 7, 4));
        assert_eq!(fields.total, Some("128.40".parse::<Decimal>().unwrap()));
        assert_eq!(fields.suggested_category.as_str(), "6400");
    }

    #[test]
    fn decodes_cidfont_tounicode_cmap_and_hex_string_pdf_receipts() {
        // Real /ToUnicode CMap with both beginbfchar and beginbfrange mapping arbitrary CIDs
        // to Unicode text, simulating Quartz / Chrome / QuickBooks CIDFont PDF exports.
        let cmap_stream = concat!(
            "/CIDInit /ProcSet findresource begin\n",
            "12 dict begin\n",
            "begincmap\n",
            "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
            "4 beginbfchar\n",
            "<0001> <0020>\n", // space
            "<0002> <0024>\n", // $
            "<0003> <002D>\n", // -
            "<0004> <002E>\n", // .
            "endbfchar\n",
            "3 beginbfrange\n",
            "<0010> <0029> <0041>\n", // 0x0010..=0x0029 -> 'A'..'Z'
            "<0030> <0039> <0030>\n", // 0x0030..=0x0039 -> '0'..'9'
            "<0040> <0041> [<003A> <002C>]\n", // 0x0040 -> ':', 0x0041 -> ','
            "endbfrange\n",
            "endcmap\n",
            "end\n",
        );

        let encode_cid = |s: &str| -> String {
            let mut hex = String::new();
            for ch in s.chars() {
                let code: u16 = match ch {
                    ' ' => 0x0001,
                    '$' => 0x0002,
                    '-' => 0x0003,
                    '.' => 0x0004,
                    ':' => 0x0040,
                    ',' => 0x0041,
                    'A'..='Z' => 0x0010 + (ch as u16 - 'A' as u16),
                    '0'..='9' => 0x0030 + (ch as u16 - '0' as u16),
                    _ => 0x0001,
                };
                hex.push_str(&format!("{code:04X}"));
            }
            hex
        };

        let line1 = encode_cid("HEARTLAND COOP");
        let line2 = encode_cid("DATE: 2025-04-12");
        let line3 = encode_cid("FERTILIZER");
        let line4 = encode_cid("TOTAL $24,274.00");

        let content_stream = format!(
            "BT\n/F1 12 Tf\n<{line1}> Tj\n0 -14 Td\n<{line2}> Tj\n0 -14 Td\n[<{line3}>] TJ\n0 -14 Td\n<{line4}> Tj\nET\n"
        );

        let mut enc_cmap = ZlibEncoder::new(Vec::new(), Compression::default());
        enc_cmap.write_all(cmap_stream.as_bytes()).unwrap();
        let comp_cmap = enc_cmap.finish().unwrap();

        let mut enc_content = ZlibEncoder::new(Vec::new(), Compression::default());
        enc_content.write_all(content_stream.as_bytes()).unwrap();
        let comp_content = enc_content.finish().unwrap();

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Filter /FlateDecode /Length ");
        pdf.extend_from_slice(comp_cmap.len().to_string().as_bytes());
        pdf.extend_from_slice(b" >>\nstream\n");
        pdf.extend_from_slice(&comp_cmap);
        pdf.extend_from_slice(b"\nendstream\nendobj\n2 0 obj\n<< /Filter /FlateDecode /Length ");
        pdf.extend_from_slice(comp_content.len().to_string().as_bytes());
        pdf.extend_from_slice(b" >>\nstream\n");
        pdf.extend_from_slice(&comp_content);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");

        let extracted = extract_text_from_pdf_bytes(&pdf);
        assert!(
            extracted.contains("HEARTLAND COOP"),
            "ToUnicode CMap must decode CIDFont vendor: '{extracted}'"
        );
        assert!(
            extracted.contains("2025-04-12") && extracted.contains("$24,274.00"),
            "ToUnicode CMap must decode date & total: '{extracted}'"
        );
        let fields = extract_receipt_fields_locally(&extracted);
        assert_eq!(fields.vendor.as_deref(), Some("HEARTLAND COOP"));
        assert_eq!(fields.date, NaiveDate::from_ymd_opt(2025, 4, 12));
        assert_eq!(fields.total, Some("24274.00".parse::<Decimal>().unwrap()));
    }

    fn open_ag_farm_workspace() -> (tempfile::TempDir, BooksWorkspace) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            db,
            CompanyCode::new("FARM1"),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        (dir, ws)
    }

    #[test]
    fn semantic_coa_resolution_maps_ag_farm_categories_without_smb_collisions() {
        let (_dir, ws) = open_ag_farm_workspace();
        let catalog = load_accounts_catalog(&ws).unwrap();

        let cases: &[(&str, &str)] = &[
            ("Pioneer Seed Corn P1197\nDate: 2025-04-02\nTotal: $18,400.00", "6260"),
            ("Heartland Farmers Co-op\nAnhydrous Ammonia & Fertilizer\nTotal: $24,274.00", "6170"),
            ("Syngenta Herbicide & Crop Protection\nTotal: $9,150.00", "6110"),
            ("Cenex Off-Road Diesel Fuel\nTotal: $4,320.00", "6190"),
            ("John Deere Implement Parts & Combine Repair\nTotal: $3,810.00", "6250"),
            ("Purina Cattle Feed & Mineral Blocks\nTotal: $2,640.00", "6160"),
            ("Platte Valley Veterinary Clinic Animal Health\nTotal: $780.00", "6310"),
            ("OPPD Rural Electric & Barn Propane Utility\nTotal: $615.00", "6300"),
            ("Farm Bureau Multi-Peril Crop Insurance\nTotal: $5,400.00", "6200"),
            ("Prairie Grain Hauling & Freight Trucking\nTotal: $1,950.00", "6180"),
            ("Midwest Custom Combine Harvest Machine Work\nTotal: $6,200.00", "6130"),
            ("Country Store Miscellaneous Barn Items\nTotal: $142.50", "6280"),
        ];

        for &(receipt_text, expected_code) in cases {
            let fields = extract_receipt_fields_for_catalog(receipt_text, Some(&catalog));
            assert_eq!(
                fields.suggested_category.as_str(),
                expected_code,
                "Expected {expected_code} for receipt:\n{receipt_text}\nGot {} ({})",
                fields.suggested_category.as_str(),
                fields.suggested_category_reason
            );
            assert_ne!(
                fields.suggested_category.as_str(),
                "6320",
                "NEVER suggest 6320 Commodity Checkoff Fees for generic/farm input receipts"
            );
            assert_ne!(
                fields.suggested_category.as_str(),
                "6150",
                "NEVER suggest 6150 Employee Benefit Programs for seed/fertilizer receipts"
            );
        }
    }

    #[test]
    fn approve_receipt_creates_real_ap_bill_and_supports_loc_and_owner_contribution() {
        let (_dir, ws) = open_ag_farm_workspace();
        let owner = ActionSignOff::owner_confirmed("harlan");

        // 1. 2100 AP approval creates a real AP subledger bill tying 1:1 with GL 2100.
        let r_ap = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "coop-fert.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "Heartland Farmers Co-op\nDate: 2025-04-12\nAnhydrous Ammonia & Fertilizer\nTOTAL $24,274.00"
                        .into(),
                ),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        assert_eq!(r_ap.extracted.suggested_category.as_str(), "6170");

        let ap_res = approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: r_ap.receipt_id.clone(),
                date: NaiveDate::from_ymd_opt(2025, 4, 12).unwrap(),
                vendor: "Heartland Farmers Co-op".into(),
                paid_from_account: "2100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6170".into(),
                    amount: "24274.00".parse().unwrap(),
                    job_or_wbs: Some("CORN-2025".into()),
                    memo: "Spring anhydrous".into(),
                }],
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        assert_eq!(ap_res.status, "approved");

        let ap_report =
            list_vendor_bills(&ws, NaiveDate::from_ymd_opt(2025, 4, 30).unwrap()).unwrap();
        assert_eq!(
            ap_report.bills.len(),
            1,
            "Approving receipt to 2100 AP must record a real AP subledger bill"
        );
        assert_eq!(
            ap_report.bills[0].open_amount,
            "24274.00".parse::<Decimal>().unwrap()
        );
        assert_eq!(
            ap_res.journal_entry_id.as_deref(),
            Some(ap_report.bills[0].journal_entry_id.as_str())
        );

        // 2. 2510 Operating LOC payment source posts cleanly.
        let r_loc = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "seed-loc.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "Pioneer Seed\nDate: 2025-04-15\nSeed Corn P1197\nTOTAL $12,000.00".into(),
                ),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let loc_res = approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: r_loc.receipt_id,
                date: NaiveDate::from_ymd_opt(2025, 4, 15).unwrap(),
                vendor: "Pioneer Seed".into(),
                paid_from_account: "2510".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6260".into(),
                    amount: "12000.00".parse().unwrap(),
                    job_or_wbs: None,
                    memo: "Seed corn on operating LOC".into(),
                }],
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        assert_eq!(loc_res.status, "approved");

        // 3. 3000 Owner Contribution payment source posts cleanly.
        let r_own = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "parts-owner.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "John Deere Parts\nDate: 2025-04-18\nHydraulic Hose Repair\nTOTAL $485.00".into(),
                ),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let own_res = approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: r_own.receipt_id,
                date: NaiveDate::from_ymd_opt(2025, 4, 18).unwrap(),
                vendor: "John Deere Parts".into(),
                paid_from_account: "3000".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6250".into(),
                    amount: "485.00".parse().unwrap(),
                    job_or_wbs: None,
                    memo: "Paid personally by owner".into(),
                }],
                sign_off: owner,
            },
        )
        .unwrap();
        assert_eq!(own_res.status, "approved");

        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(
                ws.store(),
                ws.company(),
                NaiveDate::from_ymd_opt(2025, 4, 30).unwrap(),
            )
            .unwrap();
        assert_eq!(
            tb.account_debit_minus_credit("2100"),
            "-24274.00".parse::<Decimal>().unwrap()
        );
        assert_eq!(
            tb.account_debit_minus_credit("2510"),
            "-12000.00".parse::<Decimal>().unwrap()
        );
        assert_eq!(
            tb.account_debit_minus_credit("3000"),
            "-485.00".parse::<Decimal>().unwrap()
        );
    }

    #[cfg(target_os = "macos")]
    fn glyph_5x7(ch: char) -> [u8; 7] {
        match ch.to_ascii_uppercase() {
            'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
            'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
            'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
            'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
            'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
            'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
            'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
            'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
            'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
            'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
            'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
            'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
            'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
            'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
            'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
            'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
            'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
            'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
            'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
            'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
            'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
            '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
            '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
            '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
            '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
            '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
            '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
            '6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
            '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
            '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
            '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
            '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
            '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
            '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
            ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
            '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
            ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
            _ => [0x00; 7],
        }
    }

    #[cfg(target_os = "macos")]
    fn encode_grayscale_png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc: u32 = 0xFFFF_FFFF;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend_from_slice(tag);
            out.extend_from_slice(body);
            let crc = crc32(&out[start..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }

        let mut raw = Vec::with_capacity((width as usize + 1) * height as usize);
        for y in 0..height as usize {
            raw.push(0u8); // filter type None
            raw.extend_from_slice(&pixels[y * width as usize..(y + 1) * width as usize]);
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&raw).unwrap();
        let compressed = enc.finish().unwrap();

        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(0); // color type 0 = grayscale
        ihdr.push(0);
        ihdr.push(0);
        ihdr.push(0);

        let mut png = Vec::new();
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        push_chunk(&mut png, b"IHDR", &ihdr);
        push_chunk(&mut png, b"IDAT", &compressed);
        push_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[cfg(target_os = "macos")]
    fn render_synthetic_skewed_receipt_png(lines: &[&str]) -> Vec<u8> {
        let width: usize = 1040;
        let height: usize = 340;
        let scale: usize = 4;
        let mut canvas = vec![255u8; width * height];

        for (line_idx, line) in lines.iter().enumerate() {
            let y0 = 48 + line_idx * 64;
            let mut x0 = 56usize;
            for ch in line.chars() {
                let rows = glyph_5x7(ch);
                for (gy, bits) in rows.iter().enumerate() {
                    for gx in 0..5usize {
                        if (bits >> (4 - gx)) & 1 == 1 {
                            for dy in 0..scale {
                                for dx in 0..scale {
                                    let px = x0 + gx * scale + dx;
                                    let py = y0 + gy * scale + dy;
                                    if px < width && py < height {
                                        canvas[py * width + px] = 16;
                                    }
                                }
                            }
                        }
                    }
                }
                x0 += 6 * scale + 2;
            }
        }

        // Apply slight ~1.6 degree rotation to simulate a real phone receipt photo.
        let angle = 0.028_f64;
        let cos_a = angle.cos();
        let sin_a = angle.sin();
        let cx = width as f64 * 0.5;
        let cy = height as f64 * 0.5;
        let mut rotated = vec![255u8; width * height];
        for y in 0..height {
            for x in 0..width {
                let dx = x as f64 - cx;
                let dy = y as f64 - cy;
                let sx = (dx * cos_a + dy * sin_a + cx).round() as isize;
                let sy = (-dx * sin_a + dy * cos_a + cy).round() as isize;
                if sx >= 0 && sx < width as isize && sy >= 0 && sy < height as isize {
                    rotated[y * width + x] = canvas[sy as usize * width + sx as usize];
                }
            }
        }

        encode_grayscale_png(width as u32, height as u32, &rotated)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_vision_ocr_reads_skewed_png_receipt_and_suggests_ag_farm_6170() {
        let (_dir, ws) = open_ag_farm_workspace();
        let png_bytes = render_synthetic_skewed_receipt_png(&[
            "HEARTLAND FARMERS CO-OP",
            "DATE: 2025-04-12",
            "ANHYDROUS AMMONIA & FERTILIZER",
            "TOTAL $24,274.00",
        ]);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);

        let rec = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "coop-receipt-photo.png".into(),
                mime_type: "image/png".into(),
                content_base64: Some(b64),
                raw_text: None,
                search_statement_account: None,
                sign_off: ActionSignOff::owner_confirmed("harlan"),
            },
        )
        .expect("ingest receipt PNG via native Apple Vision OCR");

        assert_eq!(rec.extracted.extractor_mode, "local_vision_ocr");
        let vendor = rec.extracted.vendor.as_deref().unwrap_or("");
        assert!(
            vendor.to_ascii_lowercase().contains("heartland"),
            "Apple Vision OCR must extract vendor 'Heartland Farmers Co-op', got: '{vendor}'"
        );
        assert_eq!(
            rec.extracted.date,
            NaiveDate::from_ymd_opt(2025, 4, 12),
            "Apple Vision OCR must extract receipt date 2025-04-12"
        );
        assert_eq!(
            rec.extracted.total,
            Some("24274.00".parse::<Decimal>().unwrap()),
            "Apple Vision OCR must extract receipt total $24,274.00"
        );
        assert_eq!(
            rec.extracted.suggested_category.as_str(),
            "6170",
            "ag_farm CoA must suggest 6170 Fertilizers & Lime (never 6150 or 6320)"
        );
    }

    #[test]
    fn ocr_total_extraction_rejects_negative_patronage_credit_and_picks_total_due() {
        assert_eq!(
            parse_ocr_amount_match("-$320.00"),
            Some("-320.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(
            parse_ocr_amount_match("($320.00)"),
            Some("-320.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(
            parse_ocr_amount_match("$320.00-"),
            Some("-320.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(
            parse_ocr_amount_match("$320.00 CR"),
            Some("-320.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(
            parse_ocr_amount_match("$24,274.00"),
            Some("24274.00".parse::<Decimal>().unwrap())
        );

        let same_line_invoice = concat!(
            "HEARTLAND FARMERS CO-OP\n",
            "Date: 04/12/2025\n",
            "Anhydrous Ammonia & Fertilizer    $24,594.00\n",
            "Patronage Credit Amount           -$320.00\n",
            "Subtotal                          $24,594.00\n",
            "TOTAL DUE:                        $24,274.00\n",
        );
        let f1 = extract_receipt_fields_locally(same_line_invoice);
        assert_eq!(f1.total, Some("24274.00".parse::<Decimal>().unwrap()));
        assert_eq!(f1.subtotal, Some("24594.00".parse::<Decimal>().unwrap()));

        // Split-column OCR output where label and right-column amount land on adjacent lines.
        let split_col_invoice = concat!(
            "HEARTLAND FARMERS CO-OP\n",
            "Date: 04/12/2025\n",
            "Anhydrous Ammonia\n",
            "$24,594.00\n",
            "Co-op Patronage Credit\n",
            "($320.00)\n",
            "TOTAL DUE:\n",
            "$24,274.00\n",
        );
        let f2 = extract_receipt_fields_locally(split_col_invoice);
        assert_eq!(f2.total, Some("24274.00".parse::<Decimal>().unwrap()));

        // Right-column total emitted one line ahead of TOTAL DUE on a tilted photo.
        let tilted_before_label = concat!(
            "HEARTLAND FARMERS CO-OP\n",
            "Date: 04/12/2025\n",
            "Patronage Credit Amount -$320.00\n",
            "$24,274.00\n",
            "TOTAL DUE:\n",
        );
        let f3 = extract_receipt_fields_locally(tilted_before_label);
        assert_eq!(f3.total, Some("24274.00".parse::<Decimal>().unwrap()));
    }

    #[test]
    fn approve_receipt_posts_negative_patronage_credit_split_as_balanced_credit_line() {
        let (_dir, ws) = open_ag_farm_workspace();
        let owner = ActionSignOff::owner_confirmed("jerry");

        let rcpt = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "coop-fertilizer-credit.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "Heartland Farmers Co-op\nDate: 2025-04-12\nAnhydrous Ammonia $24,594.00\nPatronage Credit -$320.00\nTOTAL DUE: $24,274.00"
                        .into(),
                ),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            rcpt.extracted.total,
            Some("24274.00".parse::<Decimal>().unwrap())
        );

        // Zero split line is rejected.
        assert!(
            approve_receipt(
                &ws,
                ApproveReceiptRequest {
                    receipt_id: rcpt.receipt_id.clone(),
                    date: NaiveDate::from_ymd_opt(2025, 4, 12).unwrap(),
                    vendor: "Heartland Farmers Co-op".into(),
                    paid_from_account: "1100".into(),
                    attach_only_to_journal_id: None,
                    link_statement_line_id: None,
                    splits: vec![ReceiptSplitLine {
                        category_account: "6170".into(),
                        amount: Decimal::ZERO,
                        job_or_wbs: None,
                        memo: "Zero line".into(),
                    }],
                    sign_off: owner.clone(),
                },
            )
            .is_err()
        );

        // Non-positive net total across splits is rejected.
        assert!(
            approve_receipt(
                &ws,
                ApproveReceiptRequest {
                    receipt_id: rcpt.receipt_id.clone(),
                    date: NaiveDate::from_ymd_opt(2025, 4, 12).unwrap(),
                    vendor: "Heartland Farmers Co-op".into(),
                    paid_from_account: "1100".into(),
                    attach_only_to_journal_id: None,
                    link_statement_line_id: None,
                    splits: vec![
                        ReceiptSplitLine {
                            category_account: "6170".into(),
                            amount: "100.00".parse().unwrap(),
                            job_or_wbs: None,
                            memo: "Fertilizer".into(),
                        },
                        ReceiptSplitLine {
                            category_account: "4130".into(),
                            amount: "-320.00".parse().unwrap(),
                            job_or_wbs: None,
                            memo: "Patronage credit".into(),
                        },
                    ],
                    sign_off: owner.clone(),
                },
            )
            .is_err()
        );

        let approved = approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: rcpt.receipt_id.clone(),
                date: NaiveDate::from_ymd_opt(2025, 4, 12).unwrap(),
                vendor: "Heartland Farmers Co-op".into(),
                paid_from_account: "1100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![
                    ReceiptSplitLine {
                        category_account: "6170".into(),
                        amount: "24594.00".parse().unwrap(),
                        job_or_wbs: Some("CORN-2025".into()),
                        memo: "Anhydrous ammonia".into(),
                    },
                    ReceiptSplitLine {
                        category_account: "4130".into(),
                        amount: "-320.00".parse().unwrap(),
                        job_or_wbs: None,
                        memo: "Co-op patronage credit".into(),
                    },
                ],
                sign_off: owner,
            },
        )
        .unwrap();
        assert_eq!(approved.status, "approved");
        assert_eq!(approved.split_count, 2);

        let je_id = approved.journal_entry_id.as_deref().unwrap();
        let posted = crate::accounts::find_existing_journal(&ws, je_id)
            .unwrap()
            .expect("posted journal entry");
        // Every GL line has non-negative debit and credit columns and balances to the cent.
        for line in &posted.entry.lines {
            assert!(line.debit >= Decimal::ZERO);
            assert!(line.credit >= Decimal::ZERO);
        }
        let sum_dr: Decimal = posted.entry.lines.iter().map(|l| l.debit).sum();
        let sum_cr: Decimal = posted.entry.lines.iter().map(|l| l.credit).sum();
        assert_eq!(sum_dr, "24594.00".parse::<Decimal>().unwrap());
        assert_eq!(sum_cr, "24594.00".parse::<Decimal>().unwrap());

        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine
            .trial_balance(
                ws.store(),
                ws.company(),
                NaiveDate::from_ymd_opt(2025, 4, 30).unwrap(),
            )
            .unwrap();
        assert!(tb.is_balanced);
        assert_eq!(
            tb.account_debit_minus_credit("6170"),
            "24594.00".parse::<Decimal>().unwrap()
        );
        assert_eq!(
            tb.account_debit_minus_credit("4130"),
            "-320.00".parse::<Decimal>().unwrap()
        );
        assert_eq!(
            tb.account_debit_minus_credit("1100"),
            "-24274.00".parse::<Decimal>().unwrap()
        );
    }

    #[test]
    fn ocr_smudged_decimal_parser_and_phone_photo_total_extraction() {
        assert_eq!(
            parse_ocr_amount_match("$24,27400"),
            Some("24274.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(
            parse_ocr_amount_match("$24.27400"),
            Some("24274.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(
            parse_ocr_amount_match("$24.274.00"),
            Some("24274.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(
            parse_ocr_amount_match("$24,274 00"),
            Some("24274.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(
            parse_ocr_amount_match("$41400"),
            Some("414.00".parse::<Decimal>().unwrap())
        );

        let smudged_vision = concat!(
            "HEARTLAND FARMERS CO-OP\n",
            "Invoice #HC-88412 Date: 04/14/2026\n",
            "40 bags Pioneer P1185Q Seed Corn\n",
            "@ $285.00 $11,40000\n",
            "120 gal Undyed Off-Road Diesel\n",
            "@ $3.45 $41400\n",
            "18 tons 11-52-0 MAP Starter\n",
            "@ $710.00 $12,78000\n",
            "SUBTOTAL $24,59400\n",
            "CO-OP PATRONAGE CREDIT -$320.00\n",
            "TOTAL DUE $24,27400\n",
        );
        let parsed = extract_receipt_fields_locally(smudged_vision);
        assert_eq!(parsed.subtotal, Some("24594.00".parse::<Decimal>().unwrap()));
        assert_eq!(parsed.total, Some("24274.00".parse::<Decimal>().unwrap()));
        assert_eq!(parsed.confidence, "high");

        // Unit-rate prices preceded by `@` or `/gal` are excluded from total fallback.
        let unit_rate_only = concat!(
            "HEARTLAND FARMERS CO-OP\n",
            "Date: 04/14/2026\n",
            "120 gal Undyed Off-Road Diesel @ $3.45\n",
            "Delivery rate /gal $3.45\n",
        );
        let no_total = extract_receipt_fields_locally(unit_rate_only);
        assert_eq!(no_total.total, None);
        assert_eq!(no_total.confidence, "low");

        // Unlabeled largest-currency fallback downgrades confidence from high to medium.
        let unlabeled_fallback = concat!(
            "HEARTLAND FARMERS CO-OP\n",
            "Date: 04/14/2026\n",
            "@ $3.45 $41400\n",
        );
        let fallback_fields = extract_receipt_fields_locally(unlabeled_fallback);
        assert_eq!(
            fallback_fields.total,
            Some("414.00".parse::<Decimal>().unwrap())
        );
        assert_eq!(fallback_fields.confidence, "medium");

        let (_dir, ws) = open_ag_farm_workspace();
        let owner = ActionSignOff::owner_confirmed("jerry");
        let text_rec = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "smudged-coop.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(smudged_vision.to_string()),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        assert!(text_rec.ocr_raw_text.as_deref().is_some_and(|s| s.contains("TOTAL DUE")));
        assert_eq!(
            text_rec.extracted.total,
            Some("24274.00".parse::<Decimal>().unwrap())
        );

        #[cfg(target_os = "macos")]
        {
            let photo_path = std::path::Path::new(
                "/Users/derekbredensteiner/.gemini/antigravity/brain/edb69a29-e851-4068-b0e1-531f6fed1b1b/scratch/reset_audit/inputs/coop_receipt_phone.jpg",
            );
            if photo_path.exists() {
                let jpg_bytes = std::fs::read(photo_path).expect("read phone photo fixture");
                let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg_bytes);
                let rec = ingest_receipt(
                    &ws,
                    IngestReceiptRequest {
                        filename: "coop_receipt_phone.jpg".into(),
                        mime_type: "image/jpeg".into(),
                        content_base64: Some(b64),
                        raw_text: None,
                        search_statement_account: None,
                        sign_off: owner,
                    },
                )
                .unwrap();
                assert!(
                    rec.ocr_raw_text.as_deref().is_some_and(|s| !s.trim().is_empty()),
                    "Vision OCR should persist non-empty ocr_raw_text"
                );
                assert_ne!(
                    rec.extracted.total,
                    Some("3.45".parse::<Decimal>().unwrap()),
                    "unit price $3.45 should not be chosen as invoice total; raw OCR: {:?}",
                    rec.ocr_raw_text
                );
                assert_eq!(
                    rec.extracted.total,
                    Some("24274.00".parse::<Decimal>().unwrap()),
                    "phone photo total should parse as 24274.00; raw OCR: {:?}",
                    rec.ocr_raw_text
                );
                assert_eq!(rec.extracted.confidence, "high");
            }
        }
    }

    #[test]
    fn ag_farm_receipt_job_or_wbs_populates_enterprise_dimension_and_enterprise_pnl() {
        use crate::reports::dimension_profit_and_loss;
        use crate::types::AccountingBasis;

        let (_dir, ws) = open_ag_farm_workspace();
        let owner = ActionSignOff::owner_confirmed("jerry");

        // 1. Direct bank-paid receipt tagged with crop enterprise in job_or_wbs.
        let cash_rcpt = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "seed-corn-direct.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "Pioneer Seed\nDate: 2026-04-08\nHybrid Seed Corn\nTOTAL $12,400.00".into(),
                ),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let cash_approved = approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: cash_rcpt.receipt_id,
                date: NaiveDate::from_ymd_opt(2026, 4, 8).unwrap(),
                vendor: "Pioneer Seed".into(),
                paid_from_account: "1100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6260".into(),
                    amount: "12400.00".parse().unwrap(),
                    job_or_wbs: Some("CORN-2026".into()),
                    memo: "North 80 seed corn".into(),
                }],
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        let cash_je = crate::accounts::find_existing_journal(
            &ws,
            cash_approved.journal_entry_id.as_deref().unwrap(),
        )
        .unwrap()
        .expect("direct receipt journal");
        let seed_line = cash_je
            .entry
            .lines
            .iter()
            .find(|l| l.account.as_str() == "6260")
            .expect("6260 seed line");
        assert_eq!(seed_line.wbs.as_ref().map(|w| w.as_str()), Some("CORN-2026"));
        let seed_dims = seed_line.dimensions.as_ref().expect("seed dimensions");
        assert_eq!(seed_dims.job_id.as_deref(), Some("CORN-2026"));
        assert_eq!(seed_dims.enterprise.as_deref(), Some("CORN-2026"));

        // 2. AP-bill receipt tagged with enterprise in job_or_wbs.
        let ap_rcpt = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "beans-chem-ap.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "Nutrien Ag\nDate: 2026-05-12\nSoybean Herbicide\nTOTAL $3,200.00".into(),
                ),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let ap_approved = approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: ap_rcpt.receipt_id,
                date: NaiveDate::from_ymd_opt(2026, 5, 12).unwrap(),
                vendor: "Nutrien Ag".into(),
                paid_from_account: "2100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6110".into(),
                    amount: "3200.00".parse().unwrap(),
                    job_or_wbs: Some("BEANS-2026".into()),
                    memo: "Soybean herbicide".into(),
                }],
                sign_off: owner,
            },
        )
        .unwrap();

        let ap_je = crate::accounts::find_existing_journal(
            &ws,
            ap_approved.journal_entry_id.as_deref().unwrap(),
        )
        .unwrap()
        .expect("AP bill receipt journal");
        let chem_line = ap_je
            .entry
            .lines
            .iter()
            .find(|l| l.account.as_str() == "6110")
            .expect("6110 chemical line");
        let chem_dims = chem_line.dimensions.as_ref().expect("chemical dimensions");
        assert_eq!(chem_dims.job_id.as_deref(), Some("BEANS-2026"));
        assert_eq!(chem_dims.enterprise.as_deref(), Some("BEANS-2026"));

        // 3. Enterprise P&L surfaces the tagged farm receipt under CORN-2026 on cash basis
        //    and both CORN-2026 and BEANS-2026 on accrual basis.
        let cash_ent = dimension_profit_and_loss(
            &ws,
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            AccountingBasis::Cash,
            "enterprise",
        )
        .unwrap();
        let corn_cash = cash_ent
            .columns
            .iter()
            .find(|c| c.dimension_value == "CORN-2026")
            .expect("CORN-2026 column in cash enterprise P&L");
        assert_eq!(
            corn_cash.total_operating_expenses,
            "12400.00".parse::<Decimal>().unwrap()
        );

        let accrual_ent = dimension_profit_and_loss(
            &ws,
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            AccountingBasis::Accrual,
            "enterprise",
        )
        .unwrap();
        let beans_accrual = accrual_ent
            .columns
            .iter()
            .find(|c| c.dimension_value == "BEANS-2026")
            .expect("BEANS-2026 column in accrual enterprise P&L");
        assert_eq!(
            beans_accrual.total_operating_expenses,
            "3200.00".parse::<Decimal>().unwrap()
        );
    }

    #[test]
    fn approve_receipt_persists_edited_vendor_total_splits_and_je_dimensions() {
        let (_dir, ws) = open_ag_farm_workspace();
        let owner = ActionSignOff::owner_confirmed("jerry");

        let ingested = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "welding-ocr.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "B0B WELD1NG\nDate: 2026-05-14\nShop Repair\nTOTAL $100.00".into(),
                ),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        assert_eq!(ingested.approved_vendor, None);
        assert_eq!(ingested.approved_total, None);
        assert_eq!(ingested.approved_splits, None);

        let approved = approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: ingested.receipt_id.clone(),
                date: NaiveDate::from_ymd_opt(2026, 5, 14).unwrap(),
                vendor: "Bob's Custom Welding LLC".into(),
                paid_from_account: "1100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![
                    ReceiptSplitLine {
                        category_account: "6250".into(),
                        amount: "1800.00".parse().unwrap(),
                        job_or_wbs: Some("CORN-2026".into()),
                        memo: "Planter frame weld".into(),
                    },
                    ReceiptSplitLine {
                        category_account: "6280".into(),
                        amount: "650.00".parse().unwrap(),
                        job_or_wbs: None,
                        memo: "Welding rod and steel".into(),
                    },
                ],
                sign_off: owner,
            },
        )
        .unwrap();
        let je_id = approved.journal_entry_id.expect("receipt journal entry");

        let replayed = list_receipts(&ws)
            .unwrap()
            .into_iter()
            .find(|r| r.receipt_id == ingested.receipt_id)
            .expect("replayed receipt");
        assert_eq!(
            replayed.approved_vendor.as_deref(),
            Some("Bob's Custom Welding LLC")
        );
        assert_eq!(
            replayed.approved_total,
            Some("2450.00".parse::<Decimal>().unwrap())
        );
        let splits = replayed.approved_splits.as_ref().expect("approved splits");
        assert_eq!(splits.len(), 2);
        assert_eq!(splits[0].category_account, "6250");
        assert_eq!(splits[0].amount, "1800.00".parse::<Decimal>().unwrap());
        assert_eq!(splits[0].job_or_wbs.as_deref(), Some("CORN-2026"));
        assert_eq!(splits[1].category_account, "6280");
        assert_eq!(splits[1].amount, "650.00".parse::<Decimal>().unwrap());

        let json_val = serde_json::to_value(&replayed).unwrap();
        assert_eq!(json_val["approved_vendor"], "Bob's Custom Welding LLC");
        assert_eq!(json_val["approved_total"], "2450.00");
        assert_eq!(json_val["approved_splits"].as_array().unwrap().len(), 2);

        let posted = crate::accounts::find_existing_journal(&ws, &je_id)
            .unwrap()
            .expect("posted receipt JE");
        for line in &posted.entry.lines {
            let dims = line.dimensions.as_ref().expect("line dimensions");
            assert_eq!(
                dims.custom.get("vendor_name").map(String::as_str),
                Some("Bob's Custom Welding LLC")
            );
            assert_eq!(
                dims.custom.get("payee").map(String::as_str),
                Some("Bob's Custom Welding LLC")
            );
        }
        let tagged = posted
            .entry
            .lines
            .iter()
            .find(|l| l.account.as_str() == "6250")
            .expect("6250 split line");
        let tagged_dims = tagged.dimensions.as_ref().unwrap();
        assert_eq!(tagged_dims.job_id.as_deref(), Some("CORN-2026"));
        assert_eq!(tagged_dims.enterprise.as_deref(), Some("CORN-2026"));
    }
}
