//! Statement and paper bank reconciliation workflows and clearance guards.

use super::*;

pub struct ClearedStatementItem {
    pub date: NaiveDate,
    pub journal_entry_id: String,
    pub description: String,
    pub amount: Decimal,
    pub check_number: Option<String>,
}

pub struct StatementReconciliation {
    pub report: ReconciliationReport,
    pub period_start: Option<NaiveDate>,
    pub cleared: Vec<ClearedStatementItem>,
}

impl ReconciliationReport {
    pub fn review_notes(&self) -> Vec<String> {
        let mut notes = self.modified_cleared_warnings.clone();
        match self.unmatched_statement_lines.len() {
            0 => {}
            1 => notes.push("1 bank transaction still needs a match.".into()),
            n => notes.push(format!("{n} bank transactions still need a match.")),
        }
        notes
    }
}

pub fn reconciliation_status(
    ws: &BooksWorkspace,
    req: ReconcileStatusRequest,
) -> ErpResult<ReconciliationReport> {
    Ok(reconcile_statement(ws, req)?.report)
}

pub fn reconcile_statement(
    ws: &BooksWorkspace,
    req: ReconcileStatusRequest,
) -> ErpResult<StatementReconciliation> {
    let code = AccountCode::from(req.account_code.trim());
    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog
        .get(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{}' not found", req.account_code)))?;
    if !is_account_reconcilable(acct) {
        return Err(ErpError::Validation(format!(
            "account '{}' ({}) is not a reconcilable Bank, Credit Card, Operating LOC, or Loan account",
            acct.code.as_str(),
            acct.name
        )));
    }
    let state = load_statement_state(ws, &code)?;

    // A statement's opening already includes all preceding periods. Select by cutoff,
    // even if the user imported statements out of order or is reviewing a prior close.
    let saved = state
        .active_reconciliations
        .values()
        .find(|r| r.cutoff_date == req.cutoff_date);
    let paper = load_paper_reconcile_state(ws, &code, req.cutoff_date)?;
    let signed = paper
        .completed
        .iter()
        .find(|p| p.statement_date == req.cutoff_date);
    let previous = state
        .active_reconciliations
        .values()
        .filter(|r| r.cutoff_date < req.cutoff_date)
        .max_by_key(|r| r.cutoff_date);
    let previous = previous
        .map(|r| (r.cutoff_date, r.statement_closing))
        .into_iter()
        .chain(
            paper
                .completed
                .iter()
                .filter(|p| p.statement_date < req.cutoff_date)
                .map(|p| (p.statement_date, p.ending_balance)),
        )
        .max_by_key(|(date, _)| *date);
    let statement = state
        .header(req.cutoff_date, previous.map(|p| p.0), saved.is_some())
        .filter(|_| signed.is_none());
    let period_start = signed
        .and_then(|p| p.period_start)
        .or_else(|| statement.and_then(|h| h.period_start))
        .or_else(|| previous.and_then(|(date, _)| date.succ_opt()));
    let start = period_start.unwrap_or(NaiveDate::MIN);
    let supplied = req.statement_opening.is_some() && req.statement_closing.is_some();
    let has_balances = supplied || statement.is_some() || saved.is_some() || signed.is_some();
    let stmt_opening = signed
        .map(|p| p.opening_cleared_balance)
        .or(req.statement_opening)
        .map(|v| round_ccy(v, ws.currency()))
        .or_else(|| saved.map(|r| r.statement_opening))
        .or_else(|| statement.map(|h| h.opening_balance))
        .unwrap_or(Decimal::ZERO);
    let stmt_closing = signed
        .map(|p| p.ending_balance)
        .or(req.statement_closing)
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

    // Detect if any previously matched/cleared GL item was reversed or modified.
    let (reversed_ids, reversal_entry_ids) =
        find_reversed_and_reversal_journal_ids(ws, req.cutoff_date)?;
    let mut modified_warnings = Vec::new();
    let header_mismatch = statement.is_some_and(|h| {
        if h.opening_balance_inferred {
            h.closing_balance != stmt_closing
        } else {
            h.opening_balance != stmt_opening || h.closing_balance != stmt_closing
        }
    });
    if header_mismatch
        || saved.is_some_and(|r| {
            r.statement_opening != stmt_opening || r.statement_closing != stmt_closing
        })
    {
        modified_warnings
            .push("Balances disagree with the recorded statement or reconciliation".into());
    }
    if has_balances
        && previous.is_some_and(|r| r.0.succ_opt() == Some(start) && r.1 != stmt_opening)
    {
        modified_warnings
            .push("Opening balance differs from the preceding reconciliation".into());
    }
    let mut cleared = Vec::new();
    let mut matched_je_ids: BTreeSet<_> = paper
        .completed
        .iter()
        .filter(|p| p.statement_date < req.cutoff_date)
        .flat_map(|p| p.cleared_entry_ids.iter().cloned())
        .chain(
            state
                .active_reconciliations
                .values()
                .filter(|r| r.cutoff_date < req.cutoff_date)
                .flat_map(|r| r.cleared_journal_ids.iter().cloned()),
        )
        .collect();

    if let Some(done) = signed {
        for id in &done.cleared_entry_ids {
            let Some(entry) = gl_by_id.get(id).filter(|_| !reversed_ids.contains(id)) else {
                modified_warnings.push("A cleared entry is no longer in the register.".into());
                continue;
            };
            matched_je_ids.insert(id.clone());
            cleared.push(ClearedStatementItem {
                date: entry.posting_date,
                journal_entry_id: id.clone(),
                description: entry.memo.clone(),
                amount: entry.signed_impact,
                check_number: crate::checks::check_number_from_reference(&entry.reference),
            });
        }
    } else {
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
                    let expected_line_impact =
                        expected_gl_impact(line.amount, line.sign_convention, acct.account_type);
                    if g.posting_date > req.cutoff_date
                        || expected_line_impact != m.matched_signed_impact
                    {
                        modified_warnings.push(format!(
                            "Match for '{}' has a different amount or was posted after cutoff",
                            line.line_id
                        ));
                    } else if line.date >= start {
                        cleared.push(ClearedStatementItem {
                            date: line.date,
                            journal_entry_id: g.journal_entry_id.clone(),
                            description: line.description.clone(),
                            amount: g.signed_impact,
                            check_number: line.check_number.clone().or_else(|| {
                                crate::checks::check_number_from_reference(&g.reference)
                            }),
                        });
                    }
                } else {
                    modified_warnings.push(format!(
                        "Missing journal for matched line '{}'",
                        line.line_id
                    ));
                }
            }
        }
    }

    cleared.sort_by_key(|item| item.date);
    let cleared_balance = stmt_opening + cleared.iter().map(|item| item.amount).sum::<Decimal>();
    let books_minus_statement = books_balance - stmt_closing;
    let reconciliation_difference = cleared_balance - stmt_closing;

    let all_lines = list_statement_lines(ws, code.as_str())?;
    let unmatched_statement_lines: Vec<_> = all_lines
        .into_iter()
        .filter(|l| l.date <= req.cutoff_date && !l.removed && l.status != "matched")
        .collect();

    // Outstanding book items: non-opening, non-reversed/non-reversal GL entries on or before cutoff
    // that are not matched to any statement line.
    let mut outstanding_book_items = Vec::new();
    for g in &gl_entries {
        if g.posting_date > req.cutoff_date {
            continue;
        }
        if is_opening_gl_movement(g) {
            continue;
        }
        if reversed_ids.contains(&g.journal_entry_id)
            || reversal_entry_ids.contains(&g.journal_entry_id)
        {
            continue;
        }
        if !matched_je_ids.contains(&g.journal_entry_id) {
            outstanding_book_items.push(OutstandingBookItem {
                journal_entry_id: g.journal_entry_id.clone(),
                posting_date: g.posting_date,
                reference: g.reference.clone(),
                memo: g.memo.clone(),
                signed_impact: g.signed_impact,
            });
        }
    }

    let closed_rec = signed
        .map(|p| p.reconciliation_id.clone())
        .or_else(|| saved.map(|r| r.reconciliation_id.clone()));
    let outstanding: Decimal = outstanding_book_items.iter().map(|i| i.signed_impact).sum();
    let explained = books_minus_statement == outstanding;
    let is_reconciled = has_balances
        && explained
        && reconciliation_difference.is_zero()
        && (signed.is_some() || unmatched_statement_lines.is_empty())
        && modified_warnings.is_empty();

    let status = if signed.is_some() {
        "paper_reconciled_locked".to_string()
    } else if !has_balances {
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

    let report = ReconciliationReport {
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
    };
    Ok(StatementReconciliation { report, period_start, cleared })
}

/// Lock only a statement whose cleared items and outstanding entries explain the books.
pub fn complete_reconciliation(
    ws: &BooksWorkspace,
    req: CompleteReconciliationRequest,
) -> ErpResult<ReconciliationReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.complete")?;
    let StatementReconciliation {
        report, cleared, ..
    } = reconcile_statement(
        ws,
        ReconcileStatusRequest {
            account_code: req.account_code.clone(),
            cutoff_date: req.cutoff_date,
            statement_opening: Some(req.statement_opening),
            statement_closing: Some(req.statement_closing),
        },
    )?;
    if !report.is_reconciled {
        let count = report.unmatched_statement_lines.len();
        let reason = if let Some(warning) = report.modified_cleared_warnings.first() {
            warning.clone()
        } else if count > 0 {
            let items = if count == 1 {
                "transaction"
            } else {
                "transactions"
            };
            format!("Match the remaining {count} bank {items} before finishing.")
        } else if !report.reconciliation_difference.is_zero() {
            format!(
                "The cleared balance differs from the statement by {} {}.",
                fmt_money_2(report.reconciliation_difference.abs()),
                ws.currency()
            )
        } else {
            "The outstanding entries do not explain the difference between the books and the statement.".into()
        };
        return Err(ErpError::Validation(format!(
            "Account {} is still open through {}. {reason}",
            report.account_code.as_str(),
            req.cutoff_date,
        )));
    }
    if req.reconciliation_id.trim().is_empty() {
        return Err(ErpError::Validation("reconciliation_id is required".into()));
    }
    if let Some(id) = &report.closed_reconciliation_id {
        if id == req.reconciliation_id.trim() {
            return Ok(report);
        }
        return Err(ErpError::Validation(format!(
            "Reconciliation '{id}' is already locked"
        )));
    }
    let payload = ReconciliationCompletedPayload {
        prepared_by: Some(actor.display_name),
        utc_offset_minutes: req.utc_offset_minutes,
        completed_on: None,
        reconciliation_id: req.reconciliation_id.trim().to_string(),
        account_code: report.account_code.clone(),
        cutoff_date: req.cutoff_date,
        statement_opening: report.statement_opening,
        statement_closing: report.statement_closing,
        cleared_balance: report.cleared_balance,
        cleared_journal_ids: cleared
            .into_iter()
            .map(|item| item.journal_entry_id)
            .collect(),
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

// ============================================================================
// Classic Paper-Statement Reconciliation (Check-Off Without CSV/OFX Upload)
// ============================================================================

/// Read-only request for classic paper-statement reconciliation (`books.reconcile.paper_status`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperReconcileStatusRequest {
    pub account_code: String,
    #[serde(alias = "cutoff_date")]
    pub statement_date: NaiveDate,
    #[serde(default, alias = "statement_closing", deserialize_with = "de_opt_decimal_flex")]
    pub ending_balance: Option<Decimal>,
    #[serde(
        default,
        alias = "statement_opening",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub opening_balance: Option<Decimal>,
}

/// Single GL entry touching a reconcilable account on or before the paper statement date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperReconcileEntry {
    pub journal_entry_id: String,
    pub date: NaiveDate,
    pub reference: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee_name: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub cleared: bool,
    #[serde(default)]
    pub bank_match: bool,
}

/// Live status report for classic paper-statement reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperReconcileStatusReport {
    pub period_start: Option<NaiveDate>,
    pub account_code: AccountCode,
    pub account_name: String,
    pub statement_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_cleared_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str_option")]
    pub ending_balance: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_entries_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_balance: Decimal,
    /// `cleared_balance - ending_balance` (must be `0.00` to complete reconciliation).
    #[serde(with = "rust_decimal::serde::str_option")]
    pub difference: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub books_balance: Decimal,
    pub cleared_entry_ids: Vec<String>,
    pub uncleared_entries: Vec<PaperReconcileEntry>,
    pub all_entries: Vec<PaperReconcileEntry>,
    pub is_balanced: bool,
    pub is_completed: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciliation_id: Option<String>,
}

/// Request to check or uncheck a GL entry in the active paper-statement reconciliation session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperReconcileToggleRequest {
    pub account_code: String,
    #[serde(alias = "cutoff_date")]
    pub statement_date: NaiveDate,
    #[serde(alias = "entry_id")]
    pub journal_entry_id: String,
    /// Explicit target state (`true` = cleared, `false` = uncleared). Toggles when omitted.
    #[serde(default)]
    pub cleared: Option<bool>,
    #[serde(
        default,
        alias = "statement_closing",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub ending_balance: Option<Decimal>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Result returned after toggling a GL entry's cleared checkbox in paper reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperReconcileToggleResult {
    pub account_code: AccountCode,
    pub statement_date: NaiveDate,
    pub journal_entry_id: String,
    pub cleared: bool,
    pub cleared_entry_ids: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_cleared_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_balance: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub difference: Option<Decimal>,
}

/// Request to finalize and lock a classic paper-statement reconciliation (`books.reconcile.paper_complete`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperReconcileCompleteRequest {
    #[serde(default)]
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub reconciliation_id: Option<String>,
    pub account_code: String,
    #[serde(alias = "cutoff_date")]
    pub statement_date: NaiveDate,
    #[serde(alias = "statement_closing", deserialize_with = "de_decimal_flex")]
    pub ending_balance: Decimal,
    #[serde(
        default,
        alias = "statement_opening",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub opening_balance: Option<Decimal>,
    /// Optional explicit set of cleared GL entry IDs (when provided, overrides draft toggles).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_entry_ids: Option<Vec<String>>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Account filter for completed and reopened statements.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PaperReconcileHistoryRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_code: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationSource {
    Paper,
    BankFeed,
}

/// A completed or reopened statement and the entries cleared in that period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperReconcileHistoryItem {
    pub source: ReconciliationSource,
    pub reconciliation_id: String,
    pub account_code: AccountCode,
    pub account_name: String,
    pub statement_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_cleared_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cleared_balance: Decimal,
    pub cleared_count: usize,
    pub cleared_entry_ids: Vec<String>,
    /// `"completed"` or `"reopened"`.
    pub status: String,
    pub completed_by: String,
    pub completed_at: chrono::DateTime<chrono::Utc>,
    pub completed_on: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopen_reason: Option<String>,
}

/// Request to reopen a completed classic paper-statement reconciliation (`books.reconcile.paper_reopen`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperReconcileReopenRequest {
    pub reconciliation_id: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PaperReconcileTogglePayload {
    pub(super) account_code: AccountCode,
    pub(super) statement_date: NaiveDate,
    pub(super) journal_entry_id: String,
    pub(super) cleared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PaperReconciliationCompletedPayload {
    #[serde(default)]
    pub(super) utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub(super) prepared_by: Option<String>,
    #[serde(default)]
    pub(super) period_start: Option<NaiveDate>,
    pub(super) reconciliation_id: String,
    pub(super) account_code: AccountCode,
    #[serde(alias = "cutoff_date")]
    pub(super) statement_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str", alias = "statement_opening")]
    pub(super) opening_cleared_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str", alias = "statement_closing")]
    pub(super) ending_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub(super) cleared_balance: Decimal,
    #[serde(alias = "cleared_journal_ids")]
    pub(super) cleared_entry_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PaperReconciliationReopenedPayload {
    pub(super) reconciliation_id: String,
    pub(super) account_code: AccountCode,
    pub(super) statement_date: NaiveDate,
    pub(super) reason: String,
}

#[derive(Default)]
pub(super) struct PaperReconcileState {
    pub(super) session_cleared: BTreeSet<String>,
    pub(super) completed: Vec<PaperReconciliationCompletedPayload>,
}

pub(super) fn require_open_item(ws: &BooksWorkspace, code: &AccountCode, journal_id: &str) -> ErpResult<()> {
    for done in load_paper_reconcile_state(ws, code, NaiveDate::MAX)?.completed {
        if done.cleared_entry_ids.iter().any(|id| id == journal_id) {
            return Err(ErpError::Validation(format!(
                "Reopen the statement ending {} before changing this match.",
                done.statement_date
            )));
        }
    }
    Ok(())
}

pub(super) fn is_opening_gl_movement(g: &GlAccountMovement) -> bool {
    g.journal_entry_id.starts_with("OPEN-")
        || g.journal_entry_id.starts_with("JE-OPEN-")
        || g.reference.starts_with("OPEN:")
        || g.reference.starts_with("OPEN-")
}

pub(super) fn load_paper_reconcile_state(
    ws: &BooksWorkspace,
    account: &AccountCode,
    statement_date: NaiveDate,
) -> ErpResult<PaperReconcileState> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_paper_reconciliation".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let mut state = PaperReconcileState::default();
    let mut completed_by_id: BTreeMap<String, PaperReconciliationCompletedPayload> =
        BTreeMap::new();
    let mut completion_order: Vec<String> = Vec::new();

    for ev in events {
        match ev.event_type.as_str() {
            "books.paper_reconcile_toggled" => {
                if let Ok(t) = serde_json::from_value::<PaperReconcileTogglePayload>(ev.payload)
                    && &t.account_code == account
                    && t.statement_date == statement_date
                {
                    if t.cleared {
                        state.session_cleared.insert(t.journal_entry_id);
                    } else {
                        state.session_cleared.remove(&t.journal_entry_id);
                    }
                }
            }
            "books.paper_reconciliation_completed" => {
                if let Ok(c) =
                    serde_json::from_value::<PaperReconciliationCompletedPayload>(ev.payload)
                    && &c.account_code == account
                {
                    let rid = c.reconciliation_id.clone();
                    completion_order.retain(|id| id != &rid);
                    completion_order.push(rid.clone());
                    completed_by_id.insert(rid, c);
                }
            }
            "books.paper_reconciliation_reopened" => {
                if let Ok(r) =
                    serde_json::from_value::<PaperReconciliationReopenedPayload>(ev.payload)
                    && &r.account_code == account
                {
                    if let Some(prev) = completed_by_id.remove(&r.reconciliation_id)
                        && prev.statement_date == statement_date
                    {
                        // Preserve previously checked items when reopening so the user only adjusts the mistake.
                        state.session_cleared.extend(prev.cleared_entry_ids);
                    }
                    completion_order.retain(|id| id != &r.reconciliation_id);
                }
            }
            _ => {}
        }
    }
    for rid in completion_order {
        if let Some(c) = completed_by_id.remove(&rid) {
            state.completed.push(c);
        }
    }
    Ok(state)
}

/// The visible entries, draft toggles and final sign-off share this calculation.
pub fn paper_reconcile_status(
    ws: &BooksWorkspace,
    req: PaperReconcileStatusRequest,
) -> ErpResult<PaperReconcileStatusReport> {
    let code = AccountCode::from(req.account_code.trim());
    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog
        .get(&code)
        .ok_or_else(|| ErpError::NotFound(format!("account '{}' not found", req.account_code)))?;
    if !is_account_reconcilable(acct) {
        return Err(ErpError::Validation(format!(
            "account '{}' ({}) is not a reconcilable Bank, Credit Card, Operating LOC, or Loan account",
            acct.code.as_str(),
            acct.name
        )));
    }

    let ccy = ws.currency();
    let engine = build_finance_engine(ws)?;
    let tb = engine.trial_balance(ws.store(), ws.company(), req.statement_date)?;
    let books_balance = match acct.account_type {
        AccountType::Asset => round_ccy(tb.account_debit_minus_credit(code.as_str()), ccy),
        AccountType::Liability => round_ccy(-tb.account_debit_minus_credit(code.as_str()), ccy),
        _ => round_ccy(tb.account_debit_minus_credit(code.as_str()), ccy),
    };

    let raw_entries = register_entries(ws)?;
    let humanizer = crate::reports::JournalHumanizer::load(ws);
    let mut je_by_id: BTreeMap<String, JournalEntry> = BTreeMap::new();
    let mut gl_entries = Vec::new();
    for entry in raw_entries {
        if let Some(mv) = account_movement(entry.clone(), &code, acct.account_type) {
            je_by_id.insert(entry.id.clone(), entry);
            gl_entries.push(mv);
        }
    }

    let paper_state = load_paper_reconcile_state(ws, &code, req.statement_date)?;
    let bank = load_statement_state(ws, &code)?;
    let current = paper_state
        .completed
        .iter()
        .find(|c| c.statement_date == req.statement_date);
    let saved = bank
        .active_reconciliations
        .values()
        .find(|c| c.cutoff_date == req.statement_date);
    let mut prior_locked_ids = BTreeSet::new();
    let previous = paper_state
        .completed
        .iter()
        .map(|p| (p.statement_date, p.ending_balance, &p.cleared_entry_ids))
        .chain(
            bank.active_reconciliations
                .values()
                .map(|c| (c.cutoff_date, c.statement_closing, &c.cleared_journal_ids)),
        )
        .filter(|(date, _, _)| *date < req.statement_date)
        .map(|(date, closing, ids)| {
            prior_locked_ids.extend(ids.iter().cloned());
            (date, closing)
        })
        .max_by_key(|(date, _)| *date);
    let header = bank.header(req.statement_date, previous.map(|p| p.0), saved.is_some());
    let opening_cleared_balance = current
        .map(|done| done.opening_cleared_balance)
        .or_else(|| saved.map(|r| r.statement_opening))
        .or(req.opening_balance)
        .or_else(|| previous.map(|p| p.1))
        .or_else(|| header.map(|s| s.opening_balance))
        .unwrap_or_else(|| {
            gl_entries
                .iter()
                .filter(|g| g.posting_date <= req.statement_date && is_opening_gl_movement(g))
                .map(|g| g.signed_impact)
                .sum()
        });
    let opening_cleared_balance = round_ccy(opening_cleared_balance, ccy);
    let ending_balance = current
        .map(|done| done.ending_balance)
        .or_else(|| saved.map(|r| r.statement_closing))
        .or(req.ending_balance)
        .or_else(|| header.map(|s| s.closing_balance))
        .map(|balance| round_ccy(balance, ccy));
    let period_start = if let Some(done) = current {
        done.period_start
    } else {
        header
            .filter(|h| {
                h.opening_balance == opening_cleared_balance
                    && Some(h.closing_balance) == ending_balance
            })
            .and_then(|h| h.period_start)
            .filter(|start| previous.is_none_or(|(prev, _)| *start > prev))
            .or_else(|| previous.and_then(|(date, _)| date.succ_opt()))
    };
    let bank_matches = bank.matched_entries(req.statement_date);
    let active_cleared_set = if let Some(done) = current {
        done.cleared_entry_ids.iter().cloned().collect()
    } else if let Some(done) = saved {
        done.cleared_journal_ids.iter().cloned().collect()
    } else {
        paper_state
            .session_cleared
            .into_iter()
            .chain(bank_matches.keys().cloned())
            .collect::<BTreeSet<_>>()
    };
    let (reversed, reversals) = find_reversed_and_reversal_journal_ids(ws, req.statement_date)?;

    let mut all_entries = Vec::new();
    let mut uncleared_entries = Vec::new();
    let mut cleared_entry_ids = Vec::new();
    let mut cleared_entries_total = Decimal::ZERO;

    let mut eligible: Vec<&GlAccountMovement> = gl_entries
        .iter()
        .filter(|g| {
            g.posting_date <= req.statement_date
                && !is_opening_gl_movement(g)
                && !prior_locked_ids.contains(&g.journal_entry_id)
                && !reversed.contains(&g.journal_entry_id)
                && !reversals.contains(&g.journal_entry_id)
        })
        .collect();
    eligible.sort_by(|a, b| {
        a.posting_date
            .cmp(&b.posting_date)
            .then(a.journal_entry_id.cmp(&b.journal_entry_id))
    });

    for g in eligible {
        let is_cleared = active_cleared_set.contains(&g.journal_entry_id);
        let (clean_desc, payee_name) = if let Some(je) = je_by_id.get(&g.journal_entry_id) {
            let (_raw, clean, payee) = humanizer.humanize(je);
            (clean, payee)
        } else {
            let fallback = if g.memo.trim().is_empty() {
                g.reference.clone()
            } else {
                g.memo.clone()
            };
            (fallback, None)
        };
        let row = PaperReconcileEntry {
            journal_entry_id: g.journal_entry_id.clone(),
            date: g.posting_date,
            reference: g.reference.clone(),
            display_description: Some(clean_desc.clone()),
            description: clean_desc,
            payee_name,
            amount: round_ccy(g.signed_impact, ccy),
            cleared: is_cleared,
            bank_match: bank_matches.contains_key(&g.journal_entry_id),
        };
        if is_cleared {
            cleared_entries_total = round_ccy(cleared_entries_total + row.amount, ccy);
            cleared_entry_ids.push(row.journal_entry_id.clone());
        } else {
            uncleared_entries.push(row.clone());
        }
        all_entries.push(row);
    }

    let cleared_balance = round_ccy(opening_cleared_balance + cleared_entries_total, ccy);
    let difference =
        ending_balance.map(|balance| normalize_zero(round_ccy(cleared_balance - balance, ccy)));
    let is_balanced = difference == Some(Decimal::ZERO);
    let is_completed = current.is_some() || saved.is_some();
    let status = if is_completed {
        "completed".to_string()
    } else if ending_balance.is_none() {
        "missing_ending_balance".to_string()
    } else if is_balanced {
        "ready_to_complete".to_string()
    } else {
        "in_progress".to_string()
    };

    Ok(PaperReconcileStatusReport {
        period_start,
        account_code: code,
        account_name: acct.name.clone(),
        statement_date: req.statement_date,
        opening_cleared_balance,
        ending_balance,
        cleared_entries_total,
        cleared_balance,
        difference,
        books_balance,
        cleared_entry_ids,
        uncleared_entries,
        all_entries,
        is_balanced,
        is_completed,
        status,
        reconciliation_id: current
            .map(|c| c.reconciliation_id.clone())
            .or_else(|| saved.map(|s| s.reconciliation_id.clone())),
    })
}

/// Checks or unchecks a GL journal entry in an active Classic Paper-Statement Reconciliation session
/// (`books.reconcile.paper_toggle`).
pub fn paper_reconcile_toggle(
    ws: &BooksWorkspace,
    req: PaperReconcileToggleRequest,
) -> ErpResult<PaperReconcileToggleResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.paper_toggle")?;
    let code = AccountCode::from(req.account_code.trim());
    let je_id = req.journal_entry_id.trim();
    if je_id.is_empty() {
        return Err(ErpError::Validation(
            "journal_entry_id must not be empty".into(),
        ));
    }

    let report = paper_reconcile_status(
        ws,
        PaperReconcileStatusRequest {
            account_code: req.account_code,
            statement_date: req.statement_date,
            ending_balance: req.ending_balance,
            opening_balance: None,
        },
    )?;
    if report.is_completed {
        return Err(ErpError::Validation(
            "Reopen this statement before changing cleared items.".into(),
        ));
    }
    let entry = report
        .all_entries
        .iter()
        .find(|e| e.journal_entry_id == je_id)
        .ok_or_else(|| {
            ErpError::Validation("This entry is not available on this statement.".into())
        })?;
    let new_cleared = req.cleared.unwrap_or(!entry.cleared);
    if entry.bank_match && !new_cleared {
        return Err(ErpError::Validation(
            "Unmatch this entry in Bank feed first.".into(),
        ));
    }

    let payload = PaperReconcileTogglePayload {
        account_code: code.clone(),
        statement_date: req.statement_date,
        journal_entry_id: je_id.to_string(),
        cleared: new_cleared,
    };
    let session_agg_id = format!("{}::{}", code.as_str(), req.statement_date);
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_paper_reconciliation",
        &session_agg_id,
        "books.paper_reconcile_toggled",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.statement_date));
    ws.store().append(&[ev])?;

    let mut next_cleared = BTreeSet::from_iter(report.cleared_entry_ids);
    let mut cleared_balance = report.cleared_balance;
    if new_cleared && next_cleared.insert(je_id.to_string()) {
        cleared_balance += entry.amount;
    } else if !new_cleared && next_cleared.remove(je_id) {
        cleared_balance -= entry.amount;
    }
    let difference = report
        .ending_balance
        .map(|end| normalize_zero(cleared_balance - end));

    Ok(PaperReconcileToggleResult {
        account_code: code,
        statement_date: req.statement_date,
        journal_entry_id: je_id.to_string(),
        cleared: new_cleared,
        cleared_entry_ids: next_cleared.into_iter().collect(),
        opening_cleared_balance: report.opening_cleared_balance,
        cleared_balance,
        difference,
    })
}

/// Locks the checked entries and the bank balance on the selected statement.
pub fn paper_reconcile_complete(
    ws: &BooksWorkspace,
    req: PaperReconcileCompleteRequest,
) -> ErpResult<PaperReconcileStatusReport> {
    let opening = ws.post_events(|| prepare_paper_completion(ws, &req))?;
    paper_reconcile_status(
        ws,
        PaperReconcileStatusRequest {
            account_code: req.account_code,
            statement_date: req.statement_date,
            ending_balance: Some(round_ccy(req.ending_balance, ws.currency())),
            opening_balance: Some(opening),
        },
    )
}

pub(super) fn prepare_paper_completion(
    ws: &BooksWorkspace,
    req: &PaperReconcileCompleteRequest,
) -> ErpResult<(Decimal, Vec<EventEnvelope>)> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.paper_complete")?;
    let code = AccountCode::from(req.account_code.trim());
    let ending_balance = round_ccy(req.ending_balance, ws.currency());
    let report = paper_reconcile_status(
        ws,
        PaperReconcileStatusRequest {
            account_code: req.account_code.clone(),
            statement_date: req.statement_date,
            ending_balance: Some(ending_balance),
            opening_balance: req.opening_balance,
        },
    )?;
    if report.is_completed {
        if report.ending_balance == Some(ending_balance) {
            return Ok((report.opening_cleared_balance, vec![]));
        }
        return Err(ErpError::Validation(
            "Reopen this statement before changing its balance.".into(),
        ));
    }
    let recon_id = req
        .reconciliation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("PAPER-RECON-{}-{}", code.as_str(), req.statement_date));
    let cleared_set: BTreeSet<String> = req
        .cleared_entry_ids
        .clone()
        .unwrap_or(report.cleared_entry_ids)
        .into_iter()
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .collect();
    let mut count = 0;
    let opening_cleared_balance = report.opening_cleared_balance;
    let mut cleared_balance = opening_cleared_balance;
    for entry in report.all_entries {
        if cleared_set.contains(&entry.journal_entry_id) {
            count += 1;
            cleared_balance += entry.amount;
        } else if entry.bank_match {
            return Err(ErpError::Validation(
                "A bank match has changed. Review the cleared items before finishing.".into(),
            ));
        }
    }
    let reversed = find_reversed_journal_ids(ws, NaiveDate::MAX)?;
    if count != cleared_set.len() || cleared_set.iter().any(|id| reversed.contains(id)) {
        return Err(ErpError::Validation(
            "A checked entry is no longer available. Review this statement before finishing."
                .into(),
        ));
    }
    let difference = normalize_zero(cleared_balance - ending_balance);
    if !difference.is_zero() {
        return Err(ErpError::Validation(format!(
            "The difference is {} {}. Check the statement balance and cleared items.",
            fmt_money_2(difference),
            ws.currency()
        )));
    }

    let payload = PaperReconciliationCompletedPayload {
        prepared_by: Some(actor.display_name),
        utc_offset_minutes: req.utc_offset_minutes,
        period_start: report.period_start,
        reconciliation_id: recon_id.clone(),
        account_code: code.clone(),
        statement_date: req.statement_date,
        opening_cleared_balance,
        ending_balance,
        cleared_balance,
        cleared_entry_ids: cleared_set.into_iter().collect(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_paper_reconciliation",
        &recon_id,
        "books.paper_reconciliation_completed",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.statement_date));
    Ok((opening_cleared_balance, vec![ev]))
}

/// Statement history for the checkbook, newest first.
pub fn paper_reconcile_history(
    ws: &BooksWorkspace,
    req: PaperReconcileHistoryRequest,
) -> ErpResult<Vec<PaperReconcileHistoryItem>> {
    let account = req
        .account_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    reconciliation_history(ws, account, true)
}

pub(super) fn reconciliation_history(
    ws: &BooksWorkspace,
    account: Option<&str>,
    include_feed: bool,
) -> ErpResult<Vec<PaperReconcileHistoryItem>> {
    use ReconciliationSource::{BankFeed, Paper};

    let catalog = load_accounts_catalog(ws)?;
    let query = |aggregate: &str| {
        ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some(aggregate.to_owned()),
            ..Default::default()
        })
    };
    let mut events = query("books_paper_reconciliation")?;
    if include_feed {
        events.extend(query("books_reconciliation")?);
    }
    events.sort_by_key(|ev| ev.seq);
    let mut by_id: BTreeMap<_, PaperReconcileHistoryItem> = BTreeMap::new();
    for ev in events {
        let source = if ev.aggregate_type == "books_reconciliation" {
            BankFeed
        } else {
            Paper
        };
        match ev.event_type.as_str() {
            "books.paper_reconciliation_completed" | "books.reconciliation_completed" => {}
            "books.paper_reconciliation_reopened" | "books.reconciliation_reopened" => {
                if let Some(item) = by_id.get_mut(&(source, ev.aggregate_id)) {
                    item.status = "reopened".into();
                    item.reopened_at = Some(ev.recorded_at);
                    item.reopened_by = Some(ev.actor_id);
                    item.reopen_reason = ev.payload["reason"].as_str().map(str::to_owned);
                }
                continue;
            }
            _ => continue,
        };
        let mut done: PaperReconciliationCompletedPayload = serde_json::from_value(ev.payload)?;
        if account.is_some_and(|code| code != done.account_code.as_str()) {
            continue;
        }
        if source == BankFeed {
            // A cumulative bank snapshot includes matches already in the opening balance.
            let previous: BTreeSet<_> = by_id
                .values()
                .filter(|row| {
                    row.account_code == done.account_code
                        && row.status == "completed"
                        && row.statement_date < done.statement_date
                })
                .flat_map(|row| &row.cleared_entry_ids)
                .collect();
            done.cleared_entry_ids.retain(|id| !previous.contains(id));
        }
        let account_name = catalog
            .get(&done.account_code)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| done.account_code.as_str().to_owned());
        by_id.insert(
            (source, done.reconciliation_id.clone()),
            PaperReconcileHistoryItem {
                source,
                reconciliation_id: done.reconciliation_id,
                account_code: done.account_code,
                account_name,
                statement_date: done.statement_date,
                opening_cleared_balance: done.opening_cleared_balance,
                ending_balance: done.ending_balance,
                cleared_balance: done.cleared_balance,
                cleared_count: done.cleared_entry_ids.len(),
                cleared_entry_ids: done.cleared_entry_ids,
                status: "completed".into(),
                completed_by: done.prepared_by.unwrap_or_else(|| {
                    if ev.actor_id == "local-owner" {
                        "Owner".into()
                    } else {
                        ev.actor_id
                    }
                }),
                completed_at: ev.recorded_at,
                completed_on: business_date(ev.recorded_at, done.utc_offset_minutes),
                reopened_at: None,
                reopened_by: None,
                reopen_reason: None,
            },
        );
    }
    let mut out: Vec<PaperReconcileHistoryItem> = by_id.into_values().collect();
    out.sort_by(|a, b| {
        b.statement_date
            .cmp(&a.statement_date)
            .then(b.completed_at.cmp(&a.completed_at))
            .then(a.reconciliation_id.cmp(&b.reconciliation_id))
    });
    Ok(out)
}

/// Reopens a completed Classic Paper-Statement Reconciliation (`books.reconcile.paper_reopen`)
/// with a permanent audit event (`status = "reopened"`), preserving prior cleared checkboxes so
/// the owner can fix a mistake and re-lock.
pub fn paper_reconcile_reopen(
    ws: &BooksWorkspace,
    req: PaperReconcileReopenRequest,
) -> ErpResult<PaperReconcileHistoryItem> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.reconcile.paper_reopen")?;
    let rid = req.reconciliation_id.trim();
    if rid.is_empty() {
        return Err(ErpError::Validation(
            "reconciliation_id must not be empty".into(),
        ));
    }

    let history = reconciliation_history(ws, None, false)?;
    let mut item = history
        .into_iter()
        .find(|h| h.reconciliation_id == rid)
        .ok_or_else(|| {
            ErpError::NotFound(format!("paper reconciliation '{rid}' not found"))
        })?;

    if item.status == "reopened" {
        return Ok(item);
    }

    let reason = if req.reason.trim().is_empty() {
        "Reopened for correction".to_string()
    } else {
        req.reason.trim().to_string()
    };

    let payload = PaperReconciliationReopenedPayload {
        reconciliation_id: item.reconciliation_id.clone(),
        account_code: item.account_code.clone(),
        statement_date: item.statement_date,
        reason: reason.clone(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_paper_reconciliation",
        rid,
        "books.paper_reconciliation_reopened",
        serde_json::to_value(&payload)?,
    );
    let recorded_at = ev.recorded_at;
    ws.store().append(&[ev])?;

    item.status = "reopened".to_string();
    item.reopened_at = Some(recorded_at);
    item.reopened_by = Some(actor.id);
    item.reopen_reason = Some(reason);
    Ok(item)
}

/// Internal helper returning currently active (`status == "completed"`) paper reconciliations for
/// `account` (used by CPA `09_bank_reconciliation.pdf` and `close_month`).
pub(crate) fn active_paper_reconciliations_for_account(
    ws: &BooksWorkspace,
    account: &AccountCode,
) -> ErpResult<Vec<PaperReconcileHistoryItem>> {
    let items = reconciliation_history(ws, Some(account.as_str()), false)?;
    Ok(items
        .into_iter()
        .filter(|i| i.status == "completed")
        .collect())
}

/// Shared helper returning a live map of `journal_entry_id -> cleared reference` for all currently
/// matched bank statement lines and all journal entries cleared inside active completed paper
/// reconciliations (used by `checks.rs` for `Cleared` status and void locking).
pub(crate) fn active_matched_journals_map(
    ws: &BooksWorkspace,
) -> ErpResult<BTreeMap<String, String>> {
    let mut match_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_match".to_string()),
        ..Default::default()
    })?;
    match_events.sort_by_key(|ev| ev.seq);
    let mut by_line: BTreeMap<String, String> = BTreeMap::new();
    for ev in match_events {
        match ev.event_type.as_str() {
            "books.statement_line_matched" => {
                if let Ok(m) = serde_json::from_value::<StatementMatchPayload>(ev.payload) {
                    by_line.insert(m.line_id, m.journal_entry_id);
                }
            }
            "books.statement_line_unmatched" => {
                if let Some(lid) = ev.payload.get("line_id").and_then(|v| v.as_str()) {
                    by_line.remove(lid);
                }
            }
            _ => {}
        }
    }

    let mut active_paper_recons: BTreeMap<String, PaperReconciliationCompletedPayload> =
        BTreeMap::new();
    let mut paper_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_paper_reconciliation".to_string()),
        ..Default::default()
    })?;
    paper_events.sort_by_key(|ev| ev.seq);
    for ev in paper_events {
        match ev.event_type.as_str() {
            "books.paper_reconciliation_completed" => {
                if let Ok(c) =
                    serde_json::from_value::<PaperReconciliationCompletedPayload>(ev.payload)
                {
                    active_paper_recons.insert(c.reconciliation_id.clone(), c);
                }
            }
            "books.paper_reconciliation_reopened" => {
                if let Ok(r) =
                    serde_json::from_value::<PaperReconciliationReopenedPayload>(ev.payload)
                {
                    active_paper_recons.remove(&r.reconciliation_id);
                }
            }
            _ => {}
        }
    }

    let mut matched: BTreeMap<String, String> = by_line
        .into_iter()
        .map(|(line_id, je_id)| (je_id, line_id))
        .collect();
    for rec in active_paper_recons.values() {
        let marker = format!("paper_reconciliation:{}", rec.reconciliation_id);
        for je_id in &rec.cleared_entry_ids {
            matched
                .entry(je_id.clone())
                .or_insert_with(|| marker.clone());
        }
    }
    Ok(matched)
}

pub(super) fn expected_gl_impact(
    stmt_amount: Decimal,
    conv: StatementSignConvention,
    acct_type: AccountType,
) -> Decimal {
    match (conv, acct_type) {
        // Bank statement: +deposit increases Asset, -withdrawal decreases Asset.
        (StatementSignConvention::BankChecking, AccountType::Asset) => stmt_amount,
        // Card/LOC/Loan natural statement: +charge/draw increases Liability, -payment decreases it.
        (StatementSignConvention::CreditCard, AccountType::Liability) => stmt_amount,
        // Cash-flow signed statement on a Liability (e.g. raw OFX `-74.20` charge, `+333.25` payment):
        // negative outflow INCREASES liability (+74.20), positive payment DECREASES liability (-333.25).
        (StatementSignConvention::BankChecking, AccountType::Liability) => -stmt_amount,
        (StatementSignConvention::CreditCard, AccountType::Asset) => -stmt_amount,
        _ => stmt_amount,
    }
}

pub(super) struct GlAccountMovement {
    pub(super) journal_entry_id: String,
    pub(super) posting_date: NaiveDate,
    pub(super) reference: String,
    pub(super) memo: String,
    pub(super) signed_impact: Decimal,
    pub(super) reverses_entry_id: Option<String>,
}

pub(super) fn load_account_gl_entries(
    ws: &BooksWorkspace,
    account: &AccountCode,
    acct_type: AccountType,
) -> ErpResult<Vec<GlAccountMovement>> {
    Ok(register_entries(ws)?
        .into_iter()
        .filter_map(|entry| account_movement(entry, account, acct_type))
        .collect())
}

pub(super) fn account_movement(
    entry: JournalEntry,
    account: &AccountCode,
    acct_type: AccountType,
) -> Option<GlAccountMovement> {
    let mut matching = entry
        .lines
        .iter()
        .filter(|l| &l.account == account)
        .peekable();
    matching.peek()?;
    let mut memo = String::new();
    let mut net = Decimal::ZERO;
    for line in matching {
        if memo.is_empty() {
            memo = line.memo.clone();
        }
        net += register_delta(acct_type, line);
    }
    Some(GlAccountMovement {
        journal_entry_id: entry.id,
        posting_date: entry.posting_date,
        reference: entry.reference,
        memo,
        signed_impact: net,
        reverses_entry_id: entry.reverses_entry_id,
    })
}

pub(super) fn find_reversed_journal_ids(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<BTreeSet<String>> {
    let (reversed, _) = find_reversed_and_reversal_journal_ids(ws, as_of)?;
    Ok(reversed)
}

pub(super) fn find_reversed_and_reversal_journal_ids(
    ws: &BooksWorkspace,
    as_of: NaiveDate,
) -> ErpResult<(BTreeSet<String>, BTreeSet<String>)> {
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.reversed".to_string()),
        ..Default::default()
    })?;
    let mut reversed = BTreeSet::new();
    let mut reversals = BTreeSet::new();
    for ev in events {
        if let Ok(entry) = serde_json::from_value::<JournalEntry>(ev.payload)
            && entry.posting_date <= as_of
            && let Some(orig) = entry.reverses_entry_id
        {
            reversed.insert(orig);
            reversals.insert(entry.id);
        }
    }
    Ok((reversed, reversals))
}

pub(super) fn next_available_statement_je_id(ws: &BooksWorkspace, base: &str) -> ErpResult<String> {
    if find_existing_journal(ws, base)?.is_none() {
        return Ok(base.to_string());
    }
    for rev in 2..=1000 {
        let candidate = format!("{base}-R{rev}");
        if find_existing_journal(ws, &candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    Ok(format!("{base}-{}", &uuid::Uuid::now_v7().to_string()[..8]))
}

/// Removing statement evidence leaves the transfer in the books. A receipt becomes
/// available again on the date the deposit journal is reversed.
pub(super) fn deposits_in_use(ws: &BooksWorkspace, day: NaiveDate) -> ErpResult<Vec<UndepositedBatchPayload>> {
    let reversed = find_reversed_journal_ids(ws, day)?;
    let mut active = Vec::new();
    for event in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_undeposited_batch".into()),
        event_type: Some("books.undeposited_batch_matched".into()),
        ..Default::default()
    })? {
        let batch: UndepositedBatchPayload = serde_json::from_value(event.payload)?;
        if !reversed.contains(&batch.deposit_journal_id) {
            active.push(batch);
        }
    }
    Ok(active)
}

pub(crate) fn require_receipt_reversible(
    ws: &BooksWorkspace,
    entry: &str,
    day: NaiveDate,
) -> ErpResult<()> {
    if let Some(batch) = deposits_in_use(ws, day)?.iter()
        .find(|b| b.receipt_journal_ids.iter().any(|id| id == entry))
    {
        return Err(ErpError::Validation(format!(
            "Reverse deposit '{}' on or before {day} before reversing this receipt.",
            batch.deposit_journal_id
        )));
    }
    Ok(())
}

pub(super) struct StatementState {
    pub(super) headers: Vec<StatementHeaderPayload>,
    pub(super) imported_balances: Vec<StatementBalanceImportedPayload>,
    pub(super) lines: BTreeMap<String, StatementLinePayload>,
    pub(super) matches: BTreeMap<String, StatementMatchPayload>,
    pub(super) active_reconciliations: BTreeMap<String, ReconciliationCompletedPayload>,
}

impl StatementState {
    fn header(
        &self,
        date: NaiveDate,
        previous: Option<NaiveDate>,
        saved: bool,
    ) -> Option<&StatementHeaderPayload> {
        self.headers
            .iter()
            .rev()
            .find(|h| h.period_end == Some(date) || h.balance_as_of == Some(date))
            .or_else(|| {
                // Match an imported OFX `<LEDGERBAL>` whose balance/end date falls in the same fiscal
                // month on or before `cutoff_date` (e.g. Friday month-end business day).
                self.headers.iter().rev().find(|h| {
                    h.opening_balance_inferred
                        && h.balance_as_of.or(h.period_end).is_some_and(|d| {
                            d <= date
                                && d.year() == date.year()
                                && d.month() == date.month()
                                && previous.is_none_or(|p| d > p)
                        })
                })
            })
            .or_else(|| {
                self.headers.iter().rev().find(|h| {
                    h.period_end.is_none()
                        && h.balance_as_of.is_none()
                        && h.period_start.is_none_or(|s| s <= date)
                        && !saved
                        && previous.is_none()
                        && self.headers.iter().all(|other| other.period_end.is_none())
                })
            })
    }

    fn matched_entries(&self, through: NaiveDate) -> BTreeMap<String, NaiveDate> {
        self.lines
            .values()
            .filter(|line| line.date <= through && !line.removed && !line.pending)
            .filter_map(|line| {
                self.matches
                    .get(&line.line_id)
                    .map(|m| (m.journal_entry_id.clone(), line.date))
            })
            .collect()
    }
}

pub(crate) fn account_clearances(
    ws: &BooksWorkspace,
    code: &AccountCode,
) -> ErpResult<BTreeMap<String, NaiveDate>> {
    let mut by_id = load_statement_state(ws, code)?.matched_entries(NaiveDate::MAX);
    for statement in load_paper_reconcile_state(ws, code, NaiveDate::MAX)?.completed {
        for id in statement.cleared_entry_ids {
            by_id.entry(id).or_insert(statement.statement_date);
        }
    }
    Ok(by_id)
}

pub(super) fn load_statement_state(ws: &BooksWorkspace, account: &AccountCode) -> ErpResult<StatementState> {
    let mut headers = Vec::new();
    let mut explicit_stmt_ids = BTreeSet::new();
    for ev in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_header".to_string()),
        ..Default::default()
    })? {
        if let Ok(h) = serde_json::from_value::<StatementHeaderPayload>(ev.payload)
            && &h.account_code == account
        {
            explicit_stmt_ids.insert(h.statement_id.clone());
            headers.push(h);
        }
    }

    let mut imported_balances = Vec::new();
    let mut bal_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_statement_balance".to_string()),
        ..Default::default()
    })?;
    bal_events.sort_by_key(|ev| ev.seq);
    for ev in bal_events {
        if ev.event_type == "books.statement_balance_imported"
            && let Ok(b) = serde_json::from_value::<StatementBalanceImportedPayload>(ev.payload)
            && &b.account_code == account
        {
            if !explicit_stmt_ids.contains(&b.statement_id) {
                headers.push(StatementHeaderPayload {
                    statement_id: b.statement_id.clone(),
                    account_code: b.account_code.clone(),
                    period_start: b.period_start,
                    period_end: b.period_end,
                    balance_as_of: b.balance_as_of,
                    opening_balance: b.inferred_opening_balance,
                    closing_balance: b.closing_balance,
                    opening_balance_inferred: true,
                    attachment_id: b.attachment_id.clone(),
                    source_label: b.source_label.clone(),
                });
            }
            imported_balances.push(b);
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
        match ev.event_type.as_str() {
            "books.statement_line_matched" => {
                if let Ok(m) = serde_json::from_value::<StatementMatchPayload>(ev.payload)
                    && &m.account_code == account
                {
                    matches.insert(m.line_id.clone(), m);
                }
            }
            "books.statement_line_unmatched" => {
                if let Some(lid) = ev.payload.get("line_id").and_then(|v| v.as_str()) {
                    matches.remove(lid);
                }
            }
            _ => {}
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
                if let Ok(mut r) =
                    serde_json::from_value::<ReconciliationCompletedPayload>(ev.payload)
                    && &r.account_code == account
                {
                    r.completed_on = Some(business_date(ev.recorded_at, r.utc_offset_minutes));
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
        imported_balances,
        lines,
        matches,
        active_reconciliations,
    })
}

pub(super) fn find_statement_line_any_account(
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

