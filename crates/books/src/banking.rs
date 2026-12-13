use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
    FiscalPeriod, JournalEntry, JournalLine,
};

use crate::accounts::{
    AccountRole, build_finance_engine, load_accounts_catalog, require_active_account,
};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, de_opt_decimal_flex, fmt_money_2,
    round_ccy,
};
use crate::vault::BooksWorkspace;

/// Supported statement / feed input formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementFormat {
    Csv,
    Ofx,
    JsonLines,
    PlaidSandboxFixture,
}

/// Sign convention for statement amounts:
/// - `BankChecking`: deposits positive (`+630`), withdrawals/fees negative (`-300`, `-5`).
/// - `CreditCard`: purchases/charges positive (`+300`), payments/credits negative (`-300`),
///   matching `pump-shop.json` card statements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementSignConvention {
    BankChecking,
    CreditCard,
}

/// Single parsed transaction line from a bank/card statement or sandbox feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawStatementLine {
    pub date: NaiveDate,
    /// Optional bank/provider line ID (e.g. `"B1"`, `"C1"`, FITID, or Plaid `transaction_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default)]
    pub pending: bool,
    /// Optional ID of an earlier pending transaction that this posted line replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_pending_id: Option<String>,
    /// True if a previously pending item disappeared from the provider feed.
    #[serde(default)]
    pub removed: bool,
}

/// Request to import a bank or credit-card statement (CSV, OFX/QFX, JSON, or Plaid sandbox fixture).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportStatementRequest {
    pub account_code: String,
    pub format: StatementFormat,
    #[serde(default)]
    pub source_label: String,
    /// Optional explicit sign convention (auto-inferred from account role: Bank vs CreditCard).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_convention: Option<StatementSignConvention>,
    /// Independent statement period metadata (for reconciliation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_start: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_end: Option<NaiveDate>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub opening_balance: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub closing_balance: Option<Decimal>,
    /// Raw file text for CSV / OFX / JSON / PlaidSandboxFixture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_content: Option<String>,
    /// Structured lines alternative (for JSON callers / `pump-shop.json` statements).
    #[serde(default)]
    pub lines: Vec<RawStatementLine>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementImportResult {
    pub import_id: String,
    pub account_code: AccountCode,
    pub attachment_id: String,
    pub mode: String,
    pub imported_count: usize,
    pub duplicate_skipped_count: usize,
    pub updated_pending_count: usize,
    pub removed_pending_count: usize,
    pub line_ids: Vec<String>,
}

/// Suggested match between an unmatched bank/card statement line and an existing GL entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchCandidate {
    pub journal_entry_id: String,
    pub posting_date: NaiveDate,
    pub reference: String,
    pub memo: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub signed_account_impact: Decimal,
    pub confidence: String,
    pub reason: String,
}

/// Live view of a statement evidence line, its matching state, and candidate matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankStatementLineView {
    pub line_id: String,
    pub account_code: AccountCode,
    pub date: NaiveDate,
    pub external_id: Option<String>,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub sign_convention: StatementSignConvention,
    pub pending: bool,
    pub removed: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_attachment_id: Option<String>,
    pub suggested_matches: Vec<MatchCandidate>,
}

/// Request to link an imported statement line to an existing posted journal entry (no duplicate posting!).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchLineRequest {
    pub line_id: String,
    pub journal_entry_id: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request to post a missing entry (e.g., `$5.00` bank fee) directly from an unmatched statement line
/// and immediately mark the statement line matched.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateFromLineRequest {
    pub line_id: String,
    /// Counterpart GL category (e.g., `6210` Bank Service Fees, `6310` Software, `4000` Revenue).
    pub category_account: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankMatchRecord {
    pub line_id: String,
    pub account_code: AccountCode,
    pub journal_entry_id: String,
    pub created_new_journal: bool,
    pub duplicate_posting_prevented: bool,
    pub matched_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconcileStatusRequest {
    pub account_code: String,
    pub cutoff_date: NaiveDate,
    /// Optional explicit statement opening balance (defaults to latest imported statement header).
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub statement_opening: Option<Decimal>,
    /// Optional explicit statement closing balance (defaults to latest imported statement header).
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub statement_closing: Option<Decimal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteReconciliationRequest {
    pub reconciliation_id: String,
    pub account_code: String,
    pub cutoff_date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub statement_opening: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub statement_closing: Decimal,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReopenReconciliationRequest {
    pub reconciliation_id: String,
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Book-side entry that has NOT yet cleared the bank statement as of the cutoff date (e.g. outstanding check).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutstandingBookItem {
    pub journal_entry_id: String,
    pub posting_date: NaiveDate,
    pub reference: String,
    pub memo: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub signed_impact: Decimal,
}

/// Account-level reconciliation report comparing independent bank statement balances against Books GL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconciliationReport {
    pub account_code: AccountCode,
    pub account_name: String,
    pub cutoff_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_opening: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_closing: Decimal,
    /// Natural books balance on this account as of `cutoff_date`.
    #[serde(with = "rust_decimal::serde::str")]
    pub books_balance: Decimal,
    /// Statement opening + sum of matched/cleared book entries through `cutoff_date`.
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_balance: Decimal,
    /// `books_balance - statement_closing` (e.g., `+$5.00` before recording the `$5.00` bank fee).
    #[serde(with = "rust_decimal::serde::str")]
    pub books_minus_statement: Decimal,
    /// `cleared_balance - statement_closing` (must be `0.00` to lock reconciliation).
    #[serde(with = "rust_decimal::serde::str")]
    pub reconciliation_difference: Decimal,
    pub unmatched_statement_lines: Vec<BankStatementLineView>,
    pub outstanding_book_items: Vec<OutstandingBookItem>,
    pub modified_cleared_warnings: Vec<String>,
    pub is_reconciled: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_reconciliation_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatementHeaderPayload {
    statement_id: String,
    account_code: AccountCode,
    period_start: Option<NaiveDate>,
    period_end: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    opening_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    closing_balance: Decimal,
    attachment_id: String,
    source_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatementLinePayload {
    line_id: String,
    dedup_key: String,
    account_code: AccountCode,
    date: NaiveDate,
    external_id: Option<String>,
    description: String,
    #[serde(with = "rust_decimal::serde::str")]
    amount: Decimal,
    sign_convention: StatementSignConvention,
    pending: bool,
    removed: bool,
    replaces_pending_id: Option<String>,
    attachment_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatementMatchPayload {
    line_id: String,
    account_code: AccountCode,
    journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    matched_signed_impact: Decimal,
    created_new_journal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReconciliationCompletedPayload {
    reconciliation_id: String,
    account_code: AccountCode,
    cutoff_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    statement_opening: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    statement_closing: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    cleared_balance: Decimal,
    cleared_journal_ids: Vec<String>,
}

/// Imports a bank or credit-card statement (CSV, OFX/QFX, JSON, or Plaid sandbox fixture).
/// Stores original evidence separately from GL postings, skips exact duplicates cleanly,
/// preserves two distinct identical-value charges on separate statement lines, and handles
/// pending-to-posted updates & disappeared pending lines.
pub fn import_statement(
    ws: &BooksWorkspace,
    req: ImportStatementRequest,
) -> ErpResult<StatementImportResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.import")?;
    let catalog = load_accounts_catalog(ws)?;
    let acct = require_active_account(&catalog, &req.account_code)?;
    let sign_conv = req.sign_convention.unwrap_or(match acct.role {
        AccountRole::CreditCard => StatementSignConvention::CreditCard,
        _ => StatementSignConvention::BankChecking,
    });

    let mode = match req.format {
        StatementFormat::PlaidSandboxFixture => "sandbox_fixture (Plaid-shaped test feed)".to_string(),
        StatementFormat::Ofx => "live_local (OFX/QFX statement file)".to_string(),
        StatementFormat::Csv => "live_local (CSV statement file)".to_string(),
        StatementFormat::JsonLines => "live_local (JSON statement file)".to_string(),
    };

    let (parsed_lines, raw_bytes, file_ext, mime) = if !req.lines.is_empty() {
        let json_bytes = serde_json::to_vec_pretty(&req.lines)?;
        (req.lines.clone(), json_bytes, "json", "application/json")
    } else if let Some(ref raw) = req.raw_content {
        let lines = match req.format {
            StatementFormat::Csv => parse_csv_statement(raw)?,
            StatementFormat::Ofx => parse_ofx_statement(raw)?,
            StatementFormat::JsonLines => parse_json_statement(raw)?,
            StatementFormat::PlaidSandboxFixture => parse_plaid_sandbox_feed(raw)?,
        };
        let (ext, m) = match req.format {
            StatementFormat::Csv => ("csv", "text/csv"),
            StatementFormat::Ofx => ("ofx", "application/x-ofx"),
            StatementFormat::JsonLines | StatementFormat::PlaidSandboxFixture => {
                ("json", "application/json")
            }
        };
        (lines, raw.as_bytes().to_vec(), ext, m)
    } else {
        return Err(ErpError::Validation(
            "statement import requires either `raw_content` or non-empty `lines`".into(),
        ));
    };

    let label = if req.source_label.trim().is_empty() {
        format!("{}-statement.{file_ext}", acct.code.as_str())
    } else {
        req.source_label.trim().to_string()
    };
    let attachment = ws.store_attachment(&label, mime, &raw_bytes)?;

    // Replay existing imported statement lines for this account to deduplicate & handle pending updates.
    let existing = load_statement_state(ws, &acct.code)?;
    let mut existing_by_dedup: BTreeMap<String, StatementLinePayload> = BTreeMap::new();
    let mut existing_by_ext: BTreeMap<String, StatementLinePayload> = BTreeMap::new();
    for line in existing.lines.values() {
        existing_by_dedup.insert(line.dedup_key.clone(), line.clone());
        if let Some(ref ext) = line.external_id {
            existing_by_ext.insert(ext.clone(), line.clone());
        }
    }

    let import_id = format!("IMP-{}", &uuid::Uuid::now_v7().to_string()[..12]);
    let mut batch = Vec::new();

    // Persist statement header metadata when opening/closing balances are provided.
    if let (Some(open), Some(close)) = (req.opening_balance, req.closing_balance) {
        let stmt_id = req
            .statement_id
            .clone()
            .unwrap_or_else(|| format!("STMT-{}-{}", acct.code.as_str(), &attachment.sha256[..8]));
        let hdr = StatementHeaderPayload {
            statement_id: stmt_id.clone(),
            account_code: acct.code.clone(),
            period_start: req.period_start,
            period_end: req.period_end,
            opening_balance: round_ccy(open, ws.currency()),
            closing_balance: round_ccy(close, ws.currency()),
            attachment_id: attachment.attachment_id.clone(),
            source_label: label.clone(),
        };
        if let Some(old) = existing.headers.iter().find(|h| h.statement_id == stmt_id) {
            if old.period_start != hdr.period_start || old.period_end != hdr.period_end
                || old.opening_balance != hdr.opening_balance || old.closing_balance != hdr.closing_balance
                || old.attachment_id != hdr.attachment_id
            {
                return Err(ErpError::Validation(format!(
                    "Statement '{stmt_id}' already exists with different content or balances"
                )));
            }
        } else {
            batch.push(EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_statement_header",
                &stmt_id,
                "books.statement_header_recorded",
                serde_json::to_value(&hdr)?,
            ));
        }
    }

    // Track per-file occurrence index for identical (date, desc, amount) lines WITHOUT external IDs
    // so TWO genuine identical charges in one statement both import cleanly, while re-importing
    // the exact same file (or overlapping file with those same 2 charges) skips both cleanly!
    let mut per_file_occ: BTreeMap<(NaiveDate, String, String), usize> = BTreeMap::new();
    let mut imported_count = 0usize;
    let mut duplicate_skipped_count = 0usize;
    let mut updated_pending_count = 0usize;
    let mut removed_pending_count = 0usize;
    let mut line_ids = Vec::new();

    for raw_line in parsed_lines {
        let amt = round_ccy(raw_line.amount, ws.currency());
        let norm_desc = raw_line.description.trim().to_string();
        let ext_opt = raw_line
            .external_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        // Case 1: Disappeared pending item removal notice.
        if raw_line.removed {
            if let Some(ref ext) = ext_opt
                && let Some(prev) = existing_by_ext.get(ext)
                && prev.pending
                && !prev.removed
            {
                let mut updated = prev.clone();
                updated.removed = true;
                batch.push(EventEnvelope::new(
                    ws.company().clone(),
                    None,
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "books_statement_line",
                    &updated.line_id,
                    "books.statement_line_updated",
                    serde_json::to_value(&updated)?,
                ));
                removed_pending_count += 1;
                line_ids.push(updated.line_id);
            }
            continue;
        }

        // Case 2: Posted line replacing a prior pending authorization (e.g. restaurant tip or final capture).
        if let Some(ref pend_ext) = raw_line.replaces_pending_id
            && let Some(prev) = existing_by_ext.get(pend_ext.trim())
        {
            let mut updated = prev.clone();
            updated.date = raw_line.date;
            updated.amount = amt;
            updated.description = norm_desc.clone();
            updated.pending = raw_line.pending;
            if let Some(new_ext) = ext_opt.clone() {
                updated.external_id = Some(new_ext);
            }
            updated.attachment_id = attachment.attachment_id.clone();
            batch.push(EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_statement_line",
                &updated.line_id,
                "books.statement_line_updated",
                serde_json::to_value(&updated)?,
            ));
            updated_pending_count += 1;
            line_ids.push(updated.line_id);
            continue;
        }

        // Compute deterministic dedup key:
        // - If external_id is present, key strictly on (account, external_id)
        // - Otherwise, key on (account, date, description, amount, per-file occurrence #k)
        //   so 2 identical charges on the same day in one statement get occ #1 and occ #2 (BOTH kept!),
        //   and importing the same statement again computes the exact same #1 and #2 (BOTH skipped!).
        let dedup_key = if let Some(ref ext) = ext_opt {
            format!("ext|{}|{}", acct.code.as_str(), ext)
        } else {
            let occ_key = (raw_line.date, norm_desc.to_ascii_lowercase(), fmt_money_2(amt));
            let occ = per_file_occ.entry(occ_key).or_insert(0);
            *occ += 1;
            format!(
                "row|{}|{}|{}|{}|{}",
                acct.code.as_str(),
                raw_line.date,
                norm_desc.to_ascii_lowercase(),
                fmt_money_2(amt),
                *occ
            )
        };

        if let Some(prev) = existing_by_dedup.get(&dedup_key) {
            // Check if a pending transaction with the same external_id settled/changed amount or date.
            if prev.pending && (!raw_line.pending || prev.amount != amt || prev.date != raw_line.date) {
                let mut updated = prev.clone();
                updated.date = raw_line.date;
                updated.amount = amt;
                updated.description = norm_desc;
                updated.pending = raw_line.pending;
                updated.attachment_id = attachment.attachment_id.clone();
                batch.push(EventEnvelope::new(
                    ws.company().clone(),
                    None,
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "books_statement_line",
                    &updated.line_id,
                    "books.statement_line_updated",
                    serde_json::to_value(&updated)?,
                ));
                updated_pending_count += 1;
                line_ids.push(updated.line_id);
            } else {
                duplicate_skipped_count += 1;
                line_ids.push(prev.line_id.clone());
            }
            continue;
        }

        let line_id = format!(
            "STL-{}-{}",
            acct.code.as_str(),
            &crate::vault::sha256_hex(dedup_key.as_bytes())[..12]
        );
        let payload = StatementLinePayload {
            line_id: line_id.clone(),
            dedup_key: dedup_key.clone(),
            account_code: acct.code.clone(),
            date: raw_line.date,
            external_id: ext_opt.clone(),
            description: norm_desc,
            amount: amt,
            sign_convention: sign_conv,
            pending: raw_line.pending,
            removed: false,
            replaces_pending_id: raw_line.replaces_pending_id,
            attachment_id: attachment.attachment_id.clone(),
        };
        existing_by_dedup.insert(dedup_key, payload.clone());
        if let Some(ext) = ext_opt {
            existing_by_ext.insert(ext, payload.clone());
        }
        batch.push(
            EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_statement_line",
                &line_id,
                "books.statement_line_imported",
                serde_json::to_value(&payload)?,
            )
            .with_occurred_at(date_to_utc(raw_line.date)),
        );
        imported_count += 1;
        line_ids.push(line_id);
    }

    if !batch.is_empty() {
        ws.store().append(&batch)?;
    }

    Ok(StatementImportResult {
        import_id,
        account_code: acct.code,
        attachment_id: attachment.attachment_id,
        mode,
        imported_count,
        duplicate_skipped_count,
        updated_pending_count,
        removed_pending_count,
        line_ids,
    })
}

/// Lists all statement lines for an account with live match status and suggested GL match candidates.
pub fn list_statement_lines(
    ws: &BooksWorkspace,
    account_code: &str,
) -> ErpResult<Vec<BankStatementLineView>> {
    let code = AccountCode::from(account_code.trim());
    let state = load_statement_state(ws, &code)?;
    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog
        .get(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{account_code}' not found")))?;

    let gl_entries = load_account_gl_entries(ws, &code, acct.account_type)?;
    let matched_je_set: BTreeSet<String> = state
        .matches
        .values()
        .map(|m| m.journal_entry_id.clone())
        .collect();

    let mut out = Vec::new();
    for line in state.lines.values() {
        let matched = state.matches.get(&line.line_id);
        let status = if line.removed {
            "removed".to_string()
        } else if matched.is_some() {
            "matched".to_string()
        } else if line.pending {
            "pending".to_string()
        } else {
            "unmatched".to_string()
        };

        let mut candidates = Vec::new();
        if matched.is_none() && !line.removed && !line.pending {
            let expected_impact = expected_gl_impact(line.amount, line.sign_convention, acct.account_type);
            for g in &gl_entries {
                if matched_je_set.contains(&g.journal_entry_id) {
                    continue;
                }
                if g.signed_impact == expected_impact {
                    let day_diff = (line.date - g.posting_date).num_days().abs();
                    if day_diff <= 7 {
                        candidates.push(MatchCandidate {
                            journal_entry_id: g.journal_entry_id.clone(),
                            posting_date: g.posting_date,
                            reference: g.reference.clone(),
                            memo: g.memo.clone(),
                            signed_account_impact: g.signed_impact,
                            confidence: if day_diff == 0 {
                                "exact".to_string()
                            } else {
                                "high".to_string()
                            },
                            reason: format!(
                                "Exact amount {} ({} day{} apart)",
                                fmt_money_2(line.amount),
                                day_diff,
                                if day_diff == 1 { "" } else { "s" }
                            ),
                        });
                    }
                }
            }
        }

        out.push(BankStatementLineView {
            line_id: line.line_id.clone(),
            account_code: line.account_code.clone(),
            date: line.date,
            external_id: line.external_id.clone(),
            description: line.description.clone(),
            amount: line.amount,
            sign_convention: line.sign_convention,
            pending: line.pending,
            removed: line.removed,
            status,
            matched_journal_id: matched.map(|m| m.journal_entry_id.clone()),
            source_attachment_id: Some(line.attachment_id.clone()),
            suggested_matches: candidates,
        });
    }
    out.sort_by(|a, b| a.date.cmp(&b.date).then(a.line_id.cmp(&b.line_id)));
    Ok(out)
}

/// Links a statement line to an existing posted journal entry without creating any duplicate posting.
pub fn match_statement_line(
    ws: &BooksWorkspace,
    req: MatchLineRequest,
) -> ErpResult<BankMatchRecord> {
    let (record, event) = prepare_statement_match(ws, req, None)?;
    if let Some(event) = event {
        ws.store().append_expected("books_statement_match", &record.line_id, 0, &[event])?;
    }
    Ok(record)
}

pub(crate) fn prepare_statement_match(
    ws: &BooksWorkspace,
    req: MatchLineRequest,
    pending: Option<JournalEntry>,
) -> ErpResult<(BankMatchRecord, Option<EventEnvelope>)> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.match")?;
    let line = find_statement_line_any_account(ws, req.line_id.trim())?;
    if line.removed {
        return Err(ErpError::Validation(format!(
            "cannot match removed pending line '{}'",
            line.line_id
        )));
    }
    if line.pending {
        return Err(ErpError::Validation(format!(
            "cannot match pending authorization '{}'; wait for posted settlement",
            line.line_id
        )));
    }

    let state = load_statement_state(ws, &line.account_code)?;
    if let Some(prev) = state.matches.get(&line.line_id) {
        if prev.journal_entry_id == req.journal_entry_id.trim() {
            return Ok((BankMatchRecord {
                line_id: line.line_id,
                account_code: line.account_code,
                journal_entry_id: prev.journal_entry_id.clone(),
                created_new_journal: prev.created_new_journal,
                duplicate_posting_prevented: true,
                matched_at: chrono::Utc::now(),
            }, None));
        }
        return Err(ErpError::Validation(format!(
            "statement line '{}' is already matched to journal '{}'",
            line.line_id, prev.journal_entry_id
        )));
    }

    // Prevent matching two distinct statement lines to the exact same journal entry on this account.
    if let Some((other_line, _)) = state
        .matches
        .iter()
        .find(|(_, m)| m.journal_entry_id == req.journal_entry_id.trim())
    {
        return Err(ErpError::Validation(format!(
            "journal '{}' is already matched to statement line '{}' on account '{}'",
            req.journal_entry_id, other_line, line.account_code.as_str()
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog
        .get(&line.account_code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{}' not found", line.account_code.as_str())))?;
    let creating = pending.is_some();
    let je = match pending {
        Some(entry) => account_movement(entry, &line.account_code, acct.account_type),
        None => load_account_gl_entries(ws, &line.account_code, acct.account_type)?
            .into_iter()
            .find(|g| g.journal_entry_id == req.journal_entry_id.trim()),
    }
        .ok_or_else(|| {
            ErpError::NotFound(format!(
                "journal entry '{}' touching account '{}' not found",
                req.journal_entry_id,
                line.account_code.as_str()
            ))
        })?;

    let expected = expected_gl_impact(line.amount, line.sign_convention, acct.account_type);
    if je.signed_impact != expected {
        return Err(ErpError::Validation(format!(
            "amount mismatch matching statement line '{}' ({}, expected GL impact {}) to journal '{}' (actual impact {})",
            line.line_id, line.amount, expected, je.journal_entry_id, je.signed_impact
        )));
    }

    let payload = StatementMatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        journal_entry_id: je.journal_entry_id.clone(),
        matched_signed_impact: je.signed_impact,
        created_new_journal: creating,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_statement_match",
        &line.line_id,
        "books.statement_line_matched",
        serde_json::to_value(&payload)?,
    );
    let now = ev.recorded_at;

    Ok((BankMatchRecord {
        line_id: line.line_id,
        account_code: line.account_code,
        journal_entry_id: je.journal_entry_id,
        created_new_journal: creating,
        duplicate_posting_prevented: !creating,
        matched_at: now,
    }, Some(ev)))
}

/// Posts a new GL entry from an unmatched bank/card line (e.g., `$5.00` Bank Service Fee -> `Dr 6210 / Cr 1100`)
/// and immediately links the statement line as matched evidence. Idempotent by `line_id`.
pub fn create_and_match_from_statement(
    ws: &BooksWorkspace,
    req: CreateFromLineRequest,
) -> ErpResult<BankMatchRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.create_and_match")?;
    let line = find_statement_line_any_account(ws, req.line_id.trim())?;
    if line.removed || line.pending {
        return Err(ErpError::Validation(format!(
            "cannot post from pending or removed statement line '{}'",
            line.line_id
        )));
    }
    let state = load_statement_state(ws, &line.account_code)?;
    if let Some(prev) = state.matches.get(&line.line_id) {
        return Ok(BankMatchRecord {
            line_id: line.line_id,
            account_code: line.account_code,
            journal_entry_id: prev.journal_entry_id.clone(),
            created_new_journal: prev.created_new_journal,
            duplicate_posting_prevented: true,
            matched_at: chrono::Utc::now(),
        });
    }

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, line.account_code.as_str())?;
    let cat_acct = require_active_account(&catalog, &req.category_account)?;
    let ccy = ws.currency();
    let abs_amt = line.amount.abs();
    if abs_amt <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "statement line amount must be non-zero".into(),
        ));
    }

    let gl_impact = expected_gl_impact(line.amount, line.sign_convention, bank_acct.account_type);
    // For Asset (Bank): positive impact = Debit bank / Credit category; negative = Credit bank / Debit category.
    // For Liability (Card): positive impact (purchase increases liability) = Credit card / Debit category; negative = Debit card / Credit category.
    let bank_is_debit = match bank_acct.account_type {
        AccountType::Asset => gl_impact > Decimal::ZERO,
        AccountType::Liability => gl_impact < Decimal::ZERO,
        _ => gl_impact > Decimal::ZERO,
    };
    let memo = if req.memo.trim().is_empty() {
        format!(
            "{} (from statement {})",
            line.description,
            line.external_id.as_deref().unwrap_or(&line.line_id)
        )
    } else {
        req.memo.trim().to_string()
    };

    let je_id = format!("STMT-POST-{}", line.line_id);
    let je_lines = if bank_is_debit {
        vec![
            JournalLine::debit(bank_acct.code.clone(), abs_amt, ccy, memo.clone()),
            JournalLine::credit(cat_acct.code.clone(), abs_amt, ccy, memo),
        ]
    } else {
        vec![
            JournalLine::debit(cat_acct.code.clone(), abs_amt, ccy, memo.clone()),
            JournalLine::credit(bank_acct.code.clone(), abs_amt, ccy, memo),
        ]
    };

    let entry = JournalEntry {
        id: je_id.clone(),
        company: ws.company().clone(),
        posting_date: line.date,
        document_date: line.date,
        period: FiscalPeriod::from_date(line.date),
        reference: line
            .external_id
            .clone()
            .unwrap_or_else(|| line.line_id.clone()),
        source_event_id: None,
        reverses_entry_id: None,
        lines: je_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let match_payload = StatementMatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        journal_entry_id: posted.entry.id.clone(),
        matched_signed_impact: gl_impact,
        created_new_journal: true,
    };
    let match_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_statement_match",
        &line.line_id,
        "books.statement_line_matched",
        serde_json::to_value(&match_payload)?,
    );
    let now = match_ev.recorded_at;
    ws.store().append_expected_all(
        &[
            ("journal", &je_id, 0),
            ("books_statement_match", &line.line_id, 0),
        ],
        &[je_ev, match_ev],
    )?;

    Ok(BankMatchRecord {
        line_id: line.line_id,
        account_code: line.account_code,
        journal_entry_id: posted.entry.id,
        created_new_journal: true,
        duplicate_posting_prevented: false,
        matched_at: now,
    })
}

/// Computes independent bank/card reconciliation comparing statement opening/closing balances against Books GL.
pub fn reconciliation_status(
    ws: &BooksWorkspace,
    req: ReconcileStatusRequest,
) -> ErpResult<ReconciliationReport> {
    let code = AccountCode::from(req.account_code.trim());
    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog
        .get(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{}' not found", req.account_code)))?;
    let state = load_statement_state(ws, &code)?;

    // A statement's opening already includes all preceding periods. Select by cutoff,
    // even if the user imported statements out of order or is reviewing a prior close.
    let saved = state.active_reconciliations.values().find(|r| r.cutoff_date == req.cutoff_date);
    let previous = state.active_reconciliations.values()
        .filter(|r| r.cutoff_date < req.cutoff_date)
        .max_by_key(|r| r.cutoff_date);
    let statement = state.headers.iter().rev()
        .find(|h| h.period_end == Some(req.cutoff_date))
        .or_else(|| state.headers.iter().rev().find(|h| {
            h.period_end.is_none() && h.period_start.is_none_or(|s| s <= req.cutoff_date)
                && saved.is_none() && previous.is_none()
                && state.headers.iter().all(|other| other.period_end.is_none())
        }));
    let start = statement.and_then(|h| h.period_start)
        .or_else(|| previous.and_then(|r| r.cutoff_date.succ_opt()))
        .unwrap_or(NaiveDate::MIN);
    let supplied = req.statement_opening.is_some() && req.statement_closing.is_some();
    let has_balances = supplied || statement.is_some() || saved.is_some();
    let stmt_opening = req
        .statement_opening
        .map(|v| round_ccy(v, ws.currency()))
        .or_else(|| saved.map(|r| r.statement_opening))
        .or_else(|| statement.map(|h| h.opening_balance))
        .unwrap_or(Decimal::ZERO);
    let stmt_closing = req
        .statement_closing
        .map(|v| round_ccy(v, ws.currency()))
        .or_else(|| saved.map(|r| r.statement_closing))
        .or_else(|| statement.map(|h| h.closing_balance))
        .unwrap_or(Decimal::ZERO);

    let engine = build_finance_engine(ws)?;
    let tb = engine.trial_balance(ws.store(), ws.company(), req.cutoff_date)?;
    let books_balance = match acct.account_type {
        AccountType::Asset => tb.account_debit_minus_credit(code.as_str()),
        AccountType::Liability => -tb.account_debit_minus_credit(code.as_str()),
        _ => tb.account_debit_minus_credit(code.as_str()),
    };

    let gl_entries = load_account_gl_entries(ws, &code, acct.account_type)?;
    let gl_by_id: BTreeMap<String, _> = gl_entries
        .iter()
        .map(|g| (g.journal_entry_id.clone(), g))
        .collect();

    // Detect if any previously matched/cleared GL item was reversed or modified!
    let reversed_ids = find_reversed_journal_ids(ws, req.cutoff_date)?;
    let mut modified_warnings = Vec::new();
    if statement.is_some_and(|h| h.opening_balance != stmt_opening || h.closing_balance != stmt_closing)
        || saved.is_some_and(|r| r.statement_opening != stmt_opening || r.statement_closing != stmt_closing)
    {
        modified_warnings.push("Balances disagree with the recorded statement or reconciliation".into());
    }
    if has_balances && previous.is_some_and(|r| {
        r.cutoff_date.succ_opt() == Some(start) && r.statement_closing != stmt_opening
    }) {
        modified_warnings.push("Opening balance differs from the preceding reconciliation".into());
    }
    let mut cleared_net = Decimal::ZERO;
    let mut matched_je_ids = BTreeSet::new();

    for line in state.lines.values() {
        if line.date > req.cutoff_date || line.removed {
            continue;
        }
        if let Some(m) = state.matches.get(&line.line_id) {
            matched_je_ids.insert(m.journal_entry_id.clone());
            if reversed_ids.contains(&m.journal_entry_id) {
                modified_warnings.push(format!(
                    "Cleared journal '{}' (matched to statement line '{}') was reversed after clearing",
                    m.journal_entry_id, line.line_id
                ));
            } else if let Some(g) = gl_by_id.get(&m.journal_entry_id) {
                if g.signed_impact != m.matched_signed_impact {
                    modified_warnings.push(format!(
                        "Cleared journal '{}' impact changed from {} to {}",
                        m.journal_entry_id, m.matched_signed_impact, g.signed_impact
                    ));
                }
                if g.posting_date > req.cutoff_date || line.amount != m.matched_signed_impact {
                    modified_warnings.push(format!(
                        "Match for '{}' has a different amount or was posted after cutoff", line.line_id
                    ));
                } else if line.date >= start {
                    cleared_net += g.signed_impact;
                }
            } else {
                modified_warnings.push(format!("Missing journal for matched line '{}'", line.line_id));
            }
        }
    }

    let cleared_balance = stmt_opening + cleared_net;
    let books_minus_statement = books_balance - stmt_closing;
    let reconciliation_difference = cleared_balance - stmt_closing;

    let all_lines = list_statement_lines(ws, code.as_str())?;
    let unmatched_statement_lines: Vec<_> = all_lines
        .into_iter()
        .filter(|l| l.date <= req.cutoff_date && !l.removed && l.status != "matched")
        .collect();

    // Outstanding book items: non-opening GL entries on or before cutoff that are not matched to any statement line.
    let mut outstanding_book_items = Vec::new();
    for g in &gl_entries {
        if g.posting_date > req.cutoff_date {
            continue;
        }
        if g.journal_entry_id.starts_with("OPEN-") {
            continue;
        }
        if !matched_je_ids.contains(&g.journal_entry_id) && !reversed_ids.contains(&g.journal_entry_id) {
            outstanding_book_items.push(OutstandingBookItem {
                journal_entry_id: g.journal_entry_id.clone(),
                posting_date: g.posting_date,
                reference: g.reference.clone(),
                memo: g.memo.clone(),
                signed_impact: g.signed_impact,
            });
        }
    }

    let closed_rec = saved.map(|r| r.reconciliation_id.clone());
    let outstanding: Decimal = outstanding_book_items.iter().map(|i| i.signed_impact).sum();
    let explained = books_minus_statement == outstanding;
    let is_reconciled = has_balances && explained && reconciliation_difference.is_zero()
        && unmatched_statement_lines.is_empty()
        && modified_warnings.is_empty();

    let status = if !has_balances {
        "missing_statement".to_string()
    } else if !modified_warnings.is_empty() {
        "modified_cleared_item".to_string()
    } else if closed_rec.is_some() && is_reconciled {
        "reconciled_locked".to_string()
    } else if is_reconciled {
        "ready_to_lock".to_string()
    } else {
        "unreconciled".to_string()
    };

    Ok(ReconciliationReport {
        account_code: code,
        account_name: acct.name.clone(),
        cutoff_date: req.cutoff_date,
        statement_opening: stmt_opening,
        statement_closing: stmt_closing,
        books_balance,
        cleared_balance,
        books_minus_statement,
        reconciliation_difference,
        unmatched_statement_lines,
        outstanding_book_items,
        modified_cleared_warnings: modified_warnings,
        is_reconciled,
        status,
        closed_reconciliation_id: closed_rec,
    })
}

/// Completes and locks an account reconciliation only when `reconciliation_difference == 0.00`
/// and zero unmatched statement lines exist through `cutoff_date`.
pub fn complete_reconciliation(
    ws: &BooksWorkspace,
    req: CompleteReconciliationRequest,
) -> ErpResult<ReconciliationReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.complete")?;
    let report = reconciliation_status(
        ws,
        ReconcileStatusRequest {
            account_code: req.account_code.clone(),
            cutoff_date: req.cutoff_date,
            statement_opening: Some(req.statement_opening),
            statement_closing: Some(req.statement_closing),
        },
    )?;
    if !report.is_reconciled {
        return Err(ErpError::Validation(format!(
            "cannot complete reconciliation for account '{}' as of {}: reconciliation_difference={}, books_minus_statement={}, unmatched_lines={}",
            report.account_code.as_str(),
            req.cutoff_date,
            report.reconciliation_difference,
            report.books_minus_statement,
            report.unmatched_statement_lines.len()
        )));
    }
    if req.reconciliation_id.trim().is_empty() {
        return Err(ErpError::Validation("reconciliation_id is required".into()));
    }
    if let Some(id) = &report.closed_reconciliation_id {
        if id == req.reconciliation_id.trim() {
            return Ok(report);
        }
        return Err(ErpError::Validation(format!("Reconciliation '{id}' is already locked")));
    }
    let state = load_statement_state(ws, &report.account_code)?;
    let cleared_ids: Vec<String> = state
        .lines
        .values()
        .filter(|l| l.date <= req.cutoff_date && !l.removed)
        .filter_map(|l| state.matches.get(&l.line_id).map(|m| m.journal_entry_id.clone()))
        .collect();

    let payload = ReconciliationCompletedPayload {
        reconciliation_id: req.reconciliation_id.trim().to_string(),
        account_code: report.account_code.clone(),
        cutoff_date: req.cutoff_date,
        statement_opening: report.statement_opening,
        statement_closing: report.statement_closing,
        cleared_balance: report.cleared_balance,
        cleared_journal_ids: cleared_ids,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_reconciliation",
        &payload.reconciliation_id,
        "books.reconciliation_completed",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.cutoff_date));
    ws.store().append(&[ev])?;

    reconciliation_status(
        ws,
        ReconcileStatusRequest {
            account_code: req.account_code,
            cutoff_date: req.cutoff_date,
            statement_opening: Some(req.statement_opening),
            statement_closing: Some(req.statement_closing),
        },
    )
}

/// Reopens a previously completed reconciliation with a permanent audit event.
pub fn reopen_reconciliation(
    ws: &BooksWorkspace,
    req: ReopenReconciliationRequest,
) -> ErpResult<serde_json::Value> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.reopen")?;
    let rid = req.reconciliation_id.trim();
    if rid.is_empty() || req.reason.trim().is_empty() {
        return Err(ErpError::Validation(
            "reconciliation_id and audit reason are required".into(),
        ));
    }
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_reconciliation",
        rid,
        "books.reconciliation_reopened",
        serde_json::json!({
            "reconciliation_id": rid,
            "reason": req.reason.trim(),
            "reopened_by": actor.id,
        }),
    );
    ws.store().append(&[ev])?;
    Ok(serde_json::json!({
        "reconciliation_id": rid,
        "status": "reopened",
        "reason": req.reason.trim(),
    }))
}

fn expected_gl_impact(
    stmt_amount: Decimal,
    conv: StatementSignConvention,
    acct_type: AccountType,
) -> Decimal {
    match (conv, acct_type) {
        // Bank statement: +deposit increases Asset, -withdrawal decreases Asset.
        (StatementSignConvention::BankChecking, AccountType::Asset) => stmt_amount,
        // Card statement (pump-shop.json): +charge increases Credit Card liability, -payment decreases it.
        (StatementSignConvention::CreditCard, AccountType::Liability) => stmt_amount,
        _ => stmt_amount,
    }
}

struct GlAccountMovement {
    journal_entry_id: String,
    posting_date: NaiveDate,
    reference: String,
    memo: String,
    signed_impact: Decimal,
}

fn load_account_gl_entries(
    ws: &BooksWorkspace,
    account: &AccountCode,
    acct_type: AccountType,
) -> ErpResult<Vec<GlAccountMovement>> {
    let engine = build_finance_engine(ws)?;
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;
    Ok(entries.into_iter()
        .filter_map(|entry| account_movement(entry, account, acct_type))
        .collect())
}

fn account_movement(
    entry: JournalEntry,
    account: &AccountCode,
    acct_type: AccountType,
) -> Option<GlAccountMovement> {
    let mut matching = entry.lines.iter().filter(|l| &l.account == account).peekable();
    matching.peek()?;
    let mut memo = String::new();
    let mut net = Decimal::ZERO;
    for line in matching {
        if memo.is_empty() {
            memo = line.memo.clone();
        }
        net += line.functional_debit - line.functional_credit;
    }
    Some(GlAccountMovement {
        journal_entry_id: entry.id,
        posting_date: entry.posting_date,
        reference: entry.reference,
        memo,
        signed_impact: if acct_type == AccountType::Liability { -net } else { net },
    })
}

fn find_reversed_journal_ids(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<BTreeSet<String>> {
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.reversed".to_string()),
        ..Default::default()
    })?;
    let mut reversed = BTreeSet::new();
    for ev in events {
        if let Ok(entry) = serde_json::from_value::<JournalEntry>(ev.payload)
            && entry.posting_date <= as_of
            && let Some(orig) = entry.reverses_entry_id
        {
            reversed.insert(orig);
        }
    }
    Ok(reversed)
}

struct StatementState {
    headers: Vec<StatementHeaderPayload>,
    lines: BTreeMap<String, StatementLinePayload>,
    matches: BTreeMap<String, StatementMatchPayload>,
    active_reconciliations: BTreeMap<String, ReconciliationCompletedPayload>,
}

fn load_statement_state(ws: &BooksWorkspace, account: &AccountCode) -> ErpResult<StatementState> {
    let mut headers = Vec::new();
    for ev in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_header".to_string()),
        ..Default::default()
    })? {
        if let Ok(h) = serde_json::from_value::<StatementHeaderPayload>(ev.payload)
            && &h.account_code == account
        {
            headers.push(h);
        }
    }

    let mut line_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_line".to_string()),
        ..Default::default()
    })?;
    line_events.sort_by_key(|ev| ev.seq);
    let mut lines = BTreeMap::new();
    for ev in line_events {
        if let Ok(l) = serde_json::from_value::<StatementLinePayload>(ev.payload)
            && &l.account_code == account
        {
            lines.insert(l.line_id.clone(), l);
        }
    }

    let mut match_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_match".to_string()),
        ..Default::default()
    })?;
    match_events.sort_by_key(|ev| ev.seq);
    let mut matches = BTreeMap::new();
    for ev in match_events {
        if let Ok(m) = serde_json::from_value::<StatementMatchPayload>(ev.payload)
            && &m.account_code == account
        {
            matches.insert(m.line_id.clone(), m);
        }
    }

    let mut rec_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_reconciliation".to_string()),
        ..Default::default()
    })?;
    rec_events.sort_by_key(|ev| ev.seq);
    let mut active_reconciliations = BTreeMap::new();
    for ev in rec_events {
        match ev.event_type.as_str() {
            "books.reconciliation_completed" => {
                if let Ok(r) = serde_json::from_value::<ReconciliationCompletedPayload>(ev.payload)
                    && &r.account_code == account
                {
                    active_reconciliations.insert(r.reconciliation_id.clone(), r);
                }
            }
            "books.reconciliation_reopened" => {
                if let Some(rid) = ev.payload.get("reconciliation_id").and_then(|v| v.as_str()) {
                    active_reconciliations.remove(rid);
                }
            }
            _ => {}
        }
    }

    Ok(StatementState {
        headers,
        lines,
        matches,
        active_reconciliations,
    })
}

fn find_statement_line_any_account(
    ws: &BooksWorkspace,
    line_id: &str,
) -> ErpResult<StatementLinePayload> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_line".to_string()),
        aggregate_id: Some(line_id.to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut latest = None;
    for ev in events {
        if let Ok(p) = serde_json::from_value::<StatementLinePayload>(ev.payload) {
            latest = Some(p);
        }
    }
    latest.ok_or_else(|| ErpError::NotFound(format!("statement line '{line_id}' not found")))
}

/// Parses standard bank/card CSV statements (`date,id,description,amount` or `date,description,amount`).
pub fn parse_csv_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    let mut rdr = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(raw.as_bytes());
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| ErpError::Validation(format!("invalid CSV header: {e}")))?
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();

    let date_idx = headers
        .iter()
        .position(|h| matches!(h.as_str(), "date" | "posting_date" | "posted_date" | "txn_date"))
        .ok_or_else(|| ErpError::Validation("CSV statement missing 'date' column".into()))?;
    let desc_idx = headers
        .iter()
        .position(|h| matches!(h.as_str(), "description" | "memo" | "name" | "merchant"))
        .ok_or_else(|| ErpError::Validation("CSV statement missing 'description' column".into()))?;
    let amt_idx = headers
        .iter()
        .position(|h| matches!(h.as_str(), "amount" | "amt" | "value"))
        .ok_or_else(|| ErpError::Validation("CSV statement missing 'amount' column".into()))?;
    let id_idx = headers
        .iter()
        .position(|h| matches!(h.as_str(), "id" | "ref" | "reference" | "external_id" | "fitid"));
    let pending_idx = headers.iter().position(|h| h == "pending" || h == "status");

    let mut out = Vec::new();
    for (row_num, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| {
            ErpError::Validation(format!("invalid CSV row {}: {e}", row_num + 2))
        })?;
        let raw_date = rec.get(date_idx).unwrap_or("").trim();
        if raw_date.is_empty() {
            continue;
        }
        let date = NaiveDate::parse_from_str(raw_date, "%Y-%m-%d").map_err(|e| {
            ErpError::Validation(format!("invalid date '{raw_date}' on row {}: {e}", row_num + 2))
        })?;
        let desc = rec.get(desc_idx).unwrap_or("").trim().to_string();
        let raw_amt = rec
            .get(amt_idx)
            .unwrap_or("")
            .trim()
            .replace(['$', ','], "");
        let amount = raw_amt.parse::<Decimal>().map_err(|e| {
            ErpError::Validation(format!("invalid amount '{raw_amt}' on row {}: {e}", row_num + 2))
        })?;
        let external_id = id_idx
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let pending = pending_idx
            .and_then(|i| rec.get(i))
            .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "pending"))
            .unwrap_or(false);
        out.push(RawStatementLine {
            date,
            external_id,
            description: desc,
            amount,
            pending,
            replaces_pending_id: None,
            removed: false,
        });
    }
    Ok(out)
}

/// Parses SGML/XML OFX / QFX `<STMTTRN>` transaction blocks cleanly offline.
pub fn parse_ofx_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    let mut out = Vec::new();
    let lower = raw.to_ascii_uppercase();
    let mut cursor = 0usize;
    while let Some(rel_start) = lower[cursor..].find("<STMTTRN>") {
        let start = cursor + rel_start + "<STMTTRN>".len();
        let end = lower[start..]
            .find("</STMTTRN>")
            .map(|e| start + e)
            .unwrap_or(raw.len());
        let block = &raw[start..end];
        cursor = end;

        let dt_raw = extract_ofx_tag(block, "DTPOSTED").unwrap_or_default();
        let dt_digits: String = dt_raw.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
        if dt_digits.len() != 8 {
            return Err(ErpError::Validation(format!(
                "invalid OFX DTPOSTED value '{dt_raw}'"
            )));
        }
        let date = NaiveDate::parse_from_str(&dt_digits, "%Y%m%d")
            .map_err(|e| ErpError::Validation(format!("invalid OFX date '{dt_digits}': {e}")))?;

        let amt_raw = extract_ofx_tag(block, "TRNAMT").ok_or_else(|| {
            ErpError::Validation("OFX STMTTRN missing <TRNAMT>".into())
        })?;
        let amount = amt_raw
            .trim()
            .parse::<Decimal>()
            .map_err(|e| ErpError::Validation(format!("invalid OFX TRNAMT '{amt_raw}': {e}")))?;

        let fitid = extract_ofx_tag(block, "FITID").filter(|s| !s.is_empty());
        let name = extract_ofx_tag(block, "NAME").unwrap_or_default();
        let memo = extract_ofx_tag(block, "MEMO").unwrap_or_default();
        let description = match (name.is_empty(), memo.is_empty()) {
            (false, false) => format!("{name} — {memo}"),
            (false, true) => name,
            (true, false) => memo,
            (true, true) => "OFX Transaction".to_string(),
        };
        out.push(RawStatementLine {
            date,
            external_id: fitid,
            description,
            amount,
            pending: false,
            replaces_pending_id: None,
            removed: false,
        });
    }
    Ok(out)
}

fn extract_ofx_tag(block: &str, tag: &str) -> Option<String> {
    let needle = format!("<{}>", tag.to_ascii_uppercase());
    let upper = block.to_ascii_uppercase();
    let idx = upper.find(&needle)?;
    let rest = &block[idx + needle.len()..];
    let val_end = rest
        .find(['<', '\n', '\r'])
        .unwrap_or(rest.len());
    Some(rest[..val_end].trim().to_string())
}

fn parse_json_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    serde_json::from_str(raw)
        .map_err(|e| ErpError::Validation(format!("invalid JSON statement lines: {e}")))
}

/// Parses a Plaid `/transactions/sync`-shaped sandbox fixture JSON (`added`, `modified`, `removed`)
/// into the exact same [`RawStatementLine`] pipeline as CSV/OFX files!
/// Note: Plaid uses positive for outflow and negative for inflow on depository accounts;
/// this adapter normalizes depository accounts to bank-checking sign (`+deposit / -withdrawal`)
/// unless `already_signed: true` is specified on the fixture.
pub fn parse_plaid_sandbox_feed(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| ErpError::Validation(format!("invalid Plaid sandbox fixture JSON: {e}")))?;
    let already_signed = val
        .get("already_signed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut out = Vec::new();

    for key in ["added", "modified"] {
        if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                let date_str = item
                    .get("date")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| ErpError::Validation("Plaid fixture txn missing 'date'".into()))?;
                let date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d").map_err(|e| {
                    ErpError::Validation(format!("invalid Plaid fixture date '{date_str}': {e}"))
                })?;
                let raw_amt_val = item
                    .get("amount")
                    .ok_or_else(|| ErpError::Validation("Plaid fixture txn missing 'amount'".into()))?;
                let raw_amt: Decimal = if let Some(s) = raw_amt_val.as_str() {
                    s.parse()
                        .map_err(|e| ErpError::Validation(format!("invalid amount '{s}': {e}")))?
                } else if let Some(f) = raw_amt_val.as_f64() {
                    Decimal::try_from(f)
                        .map_err(|e| ErpError::Validation(format!("invalid float amount: {e}")))?
                } else {
                    return Err(ErpError::Validation("invalid Plaid fixture amount".into()));
                };
                let amount = if already_signed { raw_amt } else { -raw_amt };
                let desc = item
                    .get("name")
                    .or_else(|| item.get("merchant_name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Feed transaction")
                    .to_string();
                let ext = item
                    .get("transaction_id")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let pending = item
                    .get("pending")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let replaces_pending_id = item
                    .get("pending_transaction_id")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                out.push(RawStatementLine {
                    date,
                    external_id: ext,
                    description: desc,
                    amount,
                    pending,
                    replaces_pending_id,
                    removed: false,
                });
            }
        }
    }

    if let Some(arr) = val.get("removed").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(tid) = item.get("transaction_id").and_then(|v| v.as_str()) {
                out.push(RawStatementLine {
                    date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                    external_id: Some(tid.to_string()),
                    description: "Removed pending authorization".to_string(),
                    amount: Decimal::ZERO,
                    pending: true,
                    replaces_pending_id: None,
                    removed: true,
                });
            }
        }
    }

    Ok(out)
}
