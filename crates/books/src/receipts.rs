use std::collections::BTreeMap;

use base64::Engine as _;
use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore, FiscalPeriod,
    JournalEntry, JournalLine, WbsId,
};

use crate::accounts::{
    build_finance_engine, load_accounts_catalog, require_active_account, small_biz_accounts,
};
use crate::banking::{
    MatchLineRequest, StatementSignConvention, list_statement_lines, prepare_statement_match,
};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, round_ccy,
};
use crate::vault::BooksWorkspace;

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
}

/// Request to capture a receipt photo, PDF, or text file into the private vault inbox.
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
    /// When set, attaches this receipt as evidence to an existing journal without posting a second expense!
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

/// Stores a receipt into `<vault>/attachments/`, deduplicates identical file bytes by SHA-256
/// (so uploading the same receipt twice never creates a duplicate expense), extracts vendor/date/tax/total
/// locally, and proposes category & candidate statement matches for manual review.
pub fn ingest_receipt(ws: &BooksWorkspace, req: IngestReceiptRequest) -> ErpResult<ReceiptRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.receipts.ingest")?;

    let (bytes, text_for_ocr) = match (&req.content_base64, &req.raw_text) {
        (Some(b64), opt_txt) => {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|e| ErpError::Validation(format!("invalid receipt base64: {e}")))?;
            let txt = opt_txt.clone().unwrap_or_else(|| {
                if req.mime_type.starts_with("text/") || req.mime_type == "application/json" {
                    std::str::from_utf8(&decoded).unwrap_or_default().to_owned()
                } else {
                    String::new()
                }
            });
            (decoded, txt)
        }
        (None, Some(txt)) => (txt.as_bytes().to_vec(), txt.clone()),
        (None, None) => {
            return Err(ErpError::Validation(
                "receipt ingest requires `content_base64` or `raw_text`".into(),
            ));
        }
    };

    let att = ws.store_attachment(&req.filename, &req.mime_type, &bytes)?;
    let existing = list_receipts(ws)?;

    // SHA-256 duplicate detection: attach evidence reference without creating a second payable expense!
    if let Some(orig) = existing.iter().find(|r| r.sha256 == att.sha256) {
        let mut dup = orig.clone();
        dup.duplicate_of_receipt_id = Some(orig.receipt_id.clone());
        return Ok(dup);
    }

    let mut extracted = extract_receipt_fields_locally(&text_for_ocr);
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

    // Idempotent guard: never post a second expense for an already approved receipt!
    if rec.status == "approved" {
        return Ok(ReceiptApprovalResult {
            receipt_id: rec.receipt_id,
            status: rec.status,
            duplicate_expense_prevented: true,
            journal_entry_id: rec.linked_journal_id,
            split_count: req.splits.len(),
        });
    }

    let (journal_id, split_count, staged) = if let Some(ref existing_je) = req.attach_only_to_journal_id {
        let id = existing_je.trim();
        if crate::accounts::find_existing_journal(ws, id)?.is_none() {
            return Err(ErpError::NotFound(format!("journal '{id}' not found")));
        }
        (id.to_owned(), 0, None)
    } else {
        if req.splits.is_empty() {
            return Err(ErpError::Validation(
                "approve_receipt requires `attach_only_to_journal_id` or at least one split line"
                    .into(),
            ));
        }
        let catalog = load_accounts_catalog(ws)?;
        let pay_acct = require_active_account(&catalog, &req.paid_from_account)?;
        let ccy = ws.currency();
        let vendor = if req.vendor.trim().is_empty() {
            rec.extracted
                .vendor
                .clone()
                .unwrap_or_else(|| "Vendor".to_string())
        } else {
            req.vendor.trim().to_string()
        };

        let mut lines = Vec::with_capacity(req.splits.len() + 1);
        let mut total = Decimal::ZERO;
        for sp in &req.splits {
            let cat = require_active_account(&catalog, &sp.category_account)?;
            let amt = round_ccy(sp.amount, ccy);
            if amt <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "receipt split amount must be positive".into(),
                ));
            }
            total += amt;
            let memo = if sp.memo.trim().is_empty() {
                format!("Receipt {} — {}", rec.receipt_id, vendor)
            } else {
                sp.memo.trim().to_string()
            };
            let mut jl = JournalLine::debit(cat.code, amt, ccy, memo);
            if let Some(ref wbs) = sp.job_or_wbs
                && !wbs.trim().is_empty()
            {
                jl = jl.with_wbs(Some(WbsId::new(wbs.trim())));
            }
            lines.push(jl);
        }
        lines.push(JournalLine::credit(
            pay_acct.code,
            total,
            ccy,
            format!("Paid receipt {} ({})", rec.receipt_id, vendor),
        ));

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
        (je_id, req.splits.len(), Some((posted.entry, je_ev)))
    };

    rec.status = "approved".to_string();
    rec.linked_journal_id = Some(journal_id.clone());
    rec.linked_statement_line_id = req.link_statement_line_id.clone();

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

/// Parses supplied text for vendor, ISO date, subtotal, tax, and total,
/// and suggests a small-business category with explicit reasoning (zero external network calls).
pub fn extract_receipt_fields_locally(text: &str) -> ExtractedReceiptFields {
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
        .or_else(|| lines.first().map(|s| (*s).to_string()));

    let date_re = Regex::new(r"(\d{4}-\d{2}-\d{2})").expect("valid date regex");
    let date = date_re
        .captures(text)
        .and_then(|c| NaiveDate::parse_from_str(&c[1], "%Y-%m-%d").ok());

    let subtotal = extract_labeled_amount(text, &["subtotal", "sub-total", "sub total"]);
    let tax = extract_labeled_amount(text, &["sales tax", "tax", "vat"]);
    let total = extract_labeled_amount(text, &["grand total", "total due", "total", "amount"]);

    let low = text.to_ascii_lowercase();
    let (suggested_category, suggested_category_reason) = if low.contains("aws")
        || low.contains("github")
        || low.contains("software")
        || low.contains("saas")
        || low.contains("subscription")
    {
        (
            AccountCode::from(small_biz_accounts::SOFTWARE_EXPENSE),
            "Matched software/subscription keywords".to_string(),
        )
    } else if low.contains("ups")
        || low.contains("fedex")
        || low.contains("usps")
        || low.contains("freight")
        || low.contains("shipping")
    {
        (
            AccountCode::from(small_biz_accounts::SHIPPING_FREIGHT),
            "Matched carrier/shipping keywords".to_string(),
        )
    } else if low.contains("rent") || low.contains("lease") {
        (
            AccountCode::from(small_biz_accounts::RENT_EXPENSE),
            "Matched rent/lease keywords".to_string(),
        )
    } else if low.contains("bank fee") || low.contains("service charge") {
        (
            AccountCode::from(small_biz_accounts::BANK_FEES),
            "Matched bank fee keywords".to_string(),
        )
    } else if low.contains("mcmaster") || low.contains("pump") || low.contains("valve") || low.contains("hardware") {
        (
            AccountCode::from(small_biz_accounts::OFFICE_SHOP_SUPPLIES),
            "Check for an existing purchase order or stock receipt before expensing shop supplies".to_string(),
        )
    } else {
        (
            AccountCode::from(small_biz_accounts::OFFICE_SHOP_SUPPLIES),
            "Default small-business shop/office supplies category (review before approving)".to_string(),
        )
    };

    let found_count = [vendor.is_some(), date.is_some(), total.is_some()]
        .into_iter()
        .filter(|b| *b)
        .count();
    let confidence = match found_count {
        3 => "high",
        2 => "medium",
        _ => "low",
    }
    .to_string();

    ExtractedReceiptFields {
        extractor_mode: if text.trim().is_empty() { "manual_review" } else { "local_text" }.into(),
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

fn extract_labeled_amount(text: &str, labels: &[&str]) -> Option<Decimal> {
    let amt_re = Regex::new(r"\$?\s*([0-9][0-9,]*\.[0-9]{2})").expect("valid amt regex");
    for line in text.lines() {
        let low = line.to_ascii_lowercase();
        for label in labels {
            if let Some(pos) = low.find(label) {
                if pos > 0 && low.as_bytes()[pos - 1].is_ascii_alphabetic() {
                    continue;
                }
                let tail = &line[pos + label.len()..];
                if let Some(caps) = amt_re.captures(tail)
                    && let Ok(d) = caps[1].replace(',', "").parse::<Decimal>()
                {
                    return Some(d);
                }
            }
        }
    }
    None
}
