use std::collections::BTreeMap;
use std::io::Read;

use base64::Engine as _;
use chrono::NaiveDate;
use flate2::read::ZlibDecoder;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore, FiscalPeriod,
    JournalEntry, JournalLine, WbsId,
};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, load_accounts_catalog, require_active_account,
    resolve_account_in_catalog, small_biz_accounts,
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

    let (bytes, text_for_ocr, extracted_from_pdf) = match (&req.content_base64, &req.raw_text) {
        (Some(b64), opt_txt) => {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|e| ErpError::Validation(format!("invalid receipt base64: {e}")))?;
            let is_pdf = req.mime_type.eq_ignore_ascii_case("application/pdf")
                || req.filename.to_ascii_lowercase().ends_with(".pdf")
                || decoded.starts_with(b"%PDF");
            if let Some(txt) = opt_txt {
                (decoded, txt.clone(), false)
            } else if req.mime_type.starts_with("text/") || req.mime_type == "application/json" {
                let s = std::str::from_utf8(&decoded).unwrap_or_default().to_owned();
                (decoded, s, false)
            } else if is_pdf {
                let pdf_txt = extract_text_from_pdf_bytes(&decoded);
                (decoded, pdf_txt, true)
            } else {
                (decoded, String::new(), false)
            }
        }
        (None, Some(txt)) => (txt.as_bytes().to_vec(), txt.clone(), false),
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

    let catalog = load_accounts_catalog(ws).ok();
    let mut extracted = extract_receipt_fields_for_catalog(&text_for_ocr, catalog.as_ref());
    if extracted_from_pdf && !text_for_ocr.trim().is_empty() {
        extracted.extractor_mode = "local_pdf_text".to_string();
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

/// Pure-Rust PDF text-stream extractor supporting uncompressed & `/FlateDecode` zlib content
/// streams (`BT ... ET`, `Tj`, `TJ`, `Td`, `TD`, `T*`, `'` operators) with zero external binaries.
pub fn extract_text_from_pdf_bytes(bytes: &[u8]) -> String {
    let mut chunks: Vec<String> = Vec::new();
    let needle_start = b"stream";
    let needle_end = b"endstream";
    let mut cursor = 0usize;

    while let Some(rel) = find_subslice(&bytes[cursor..], needle_start) {
        let pos = cursor + rel;
        // Skip "endstream" false match!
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
        let stream_bytes: &[u8] = if ZlibDecoder::new(raw_stream)
            .read_to_end(&mut decompressed)
            .is_ok()
            && !decompressed.is_empty()
        {
            &decompressed
        } else {
            raw_stream
        };

        let extracted = parse_pdf_content_stream_text(stream_bytes);
        if !extracted.trim().is_empty() {
            chunks.push(extracted);
        }
    }

    chunks.join("\n")
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_pdf_content_stream_text(stream: &[u8]) -> String {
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
        String::from_utf8_lossy(&decoded).into_owned()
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

/// Parses supplied text for vendor, ISO/US date, subtotal, tax, and total,
/// and suggests a category mapped against the active Chart of Accounts (zero external network calls).
pub fn extract_receipt_fields_locally(text: &str) -> ExtractedReceiptFields {
    extract_receipt_fields_for_catalog(text, None)
}

/// Catalog-aware receipt extraction resolving semantic roles (e.g. `Fuel` -> `6190` on `ag_farm`
/// or `6400` on `local_service`).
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
        .or_else(|| lines.first().map(|s| (*s).to_string()));

    let date = parse_receipt_date_from_text(text);

    let subtotal = extract_labeled_amount(text, &["subtotal", "sub-total", "sub total"]);
    let tax = extract_labeled_amount(text, &["sales tax", "tax", "vat"]);
    let total = extract_labeled_amount(
        text,
        &["grand total", "total due", "balance due", "amount due", "total", "amount"],
    );

    let pick_existing = |candidates: &[&str], fallback: &str| -> AccountCode {
        if let Some(cat) = catalog {
            for c in candidates {
                let ac = AccountCode::from(*c);
                if cat.get(&ac).is_some_and(|a| a.active) {
                    return ac;
                }
            }
        }
        AccountCode::from(fallback)
    };
    let pick_role = |role: AccountRole, fallback: &str| -> AccountCode {
        if let Some(cat) = catalog {
            resolve_account_in_catalog(cat, role, fallback)
        } else {
            AccountCode::from(fallback)
        }
    };

    let low = text.to_ascii_lowercase();
    let (suggested_category, suggested_category_reason) = if low.contains("aws")
        || low.contains("github")
        || low.contains("software")
        || low.contains("saas")
        || low.contains("subscription")
        || low.contains("jobber")
        || low.contains("gusto")
        || low.contains("adobe")
    {
        (
            pick_existing(&[small_biz_accounts::SOFTWARE_EXPENSE, "6310"], small_biz_accounts::SOFTWARE_EXPENSE),
            "Matched software/subscription keywords".to_string(),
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
    } else if low.contains("nutrien")
        || low.contains("pioneer")
        || low.contains("dekalb")
        || low.contains("syngenta")
        || low.contains("seed corn")
        || low.contains("soybean seed")
        || low.contains("anhydrous")
        || low.contains("fertilizer")
        || low.contains("herbicide")
        || low.contains("fungicide")
    {
        (
            pick_existing(&["6150", "6160", "6120", small_biz_accounts::OFFICE_SHOP_SUPPLIES], small_biz_accounts::OFFICE_SHOP_SUPPLIES),
            "Matched agricultural seed/fertilizer/chemical input keywords".to_string(),
        )
    } else if low.contains("scag")
        || low.contains("toro")
        || low.contains("exmark")
        || low.contains("john deere")
        || low.contains("stihl")
        || low.contains("mower")
        || low.contains("siteone")
        || low.contains("lesco")
        || low.contains("mulch")
        || low.contains("trimmer")
    {
        (
            pick_existing(&["6110", "6250", "6410", small_biz_accounts::OFFICE_SHOP_SUPPLIES], small_biz_accounts::OFFICE_SHOP_SUPPLIES),
            "Matched turf/lawn equipment & supplies keywords".to_string(),
        )
    } else if low.contains("ups")
        || low.contains("fedex")
        || low.contains("usps")
        || low.contains("dhl")
        || low.contains("freight")
        || low.contains("shipping")
        || low.contains("pirate ship")
    {
        (
            pick_existing(&[small_biz_accounts::SHIPPING_FREIGHT, "6180"], small_biz_accounts::SHIPPING_FREIGHT),
            "Matched carrier/shipping keywords".to_string(),
        )
    } else if low.contains("rent") || low.contains("lease") {
        (
            pick_existing(&["6245", small_biz_accounts::RENT_EXPENSE], small_biz_accounts::RENT_EXPENSE),
            "Matched rent/lease keywords".to_string(),
        )
    } else if low.contains("electric")
        || low.contains("oppd")
        || low.contains("evergy")
        || low.contains("insurance")
        || low.contains("farm bureau")
        || low.contains("verizon")
        || low.contains("utility")
    {
        (
            pick_existing(&[small_biz_accounts::UTILITIES_INSURANCE, "6200", "6290"], small_biz_accounts::UTILITIES_INSURANCE),
            "Matched utilities/insurance keywords".to_string(),
        )
    } else if low.contains("hotel")
        || low.contains("marriott")
        || low.contains("hilton")
        || low.contains("airlines")
        || low.contains("restaurant")
        || low.contains("travel")
    {
        (
            pick_existing(&[small_biz_accounts::MEALS_TRAVEL], small_biz_accounts::MEALS_TRAVEL),
            "Matched meals/travel keywords".to_string(),
        )
    } else if low.contains("bank fee") || low.contains("service charge") {
        (
            pick_existing(&[small_biz_accounts::BANK_FEES], small_biz_accounts::BANK_FEES),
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
    {
        (
            pick_existing(&[small_biz_accounts::OFFICE_SHOP_SUPPLIES, "5010"], small_biz_accounts::OFFICE_SHOP_SUPPLIES),
            "Check for an existing purchase order or stock receipt before expensing shop supplies".to_string(),
        )
    } else {
        (
            pick_existing(&[small_biz_accounts::OFFICE_SHOP_SUPPLIES], small_biz_accounts::OFFICE_SHOP_SUPPLIES),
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

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    #[test]
    fn parses_us_dates_and_extracts_flate_compressed_pdf_receipt_text() {
        // US date formats + Month name formats!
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

        // Build a real /FlateDecode PDF content stream with BT..ET Tj & TJ operators!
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
}
