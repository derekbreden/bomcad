use bomcad_erp_kernel::checks::{VoidDecision, decide_void, void_batch};
use super::{CheckRecord, CheckStatus, CheckVoidedPayload, VoidCheckRequest, list_checks};
use crate::accounts::build_finance_engine;
use crate::types::{BOOKS_WRITER_ID, date_to_utc};
use crate::workspace::BooksWorkspace;
use bomcad_erp_core::{Actor, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore};
use bomcad_finance::PostedJournal;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use std::collections::BTreeSet;

/// Void the check, reverse its journal and reopen its payments in one posting.
pub fn void_check(ws: &BooksWorkspace, req: VoidCheckRequest) -> ErpResult<CheckRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.checks.void")?;
    let id = req.check_id.trim();
    let reason = req.reason.trim();
    if id.is_empty() || reason.is_empty() {
        return Err(ErpError::Validation(
            "Choose a check and give a reason for voiding it.".into(),
        ));
    }
    let check = ws.post_events(|| {
        let check = list_checks(ws)?
            .into_iter()
            .find(|c| c.check_id == id)
            .ok_or_else(|| ErpError::NotFound(format!("Check '{id}' not found.")))?;
        let (record, _, events) = prepare_void(ws, &actor, check, req.void_date, reason)?;
        Ok((record, events))
    })?;
    let _ = crate::assets_loans::resync_loan_by_journal_entry(ws, &check.journal_entry_id);
    Ok(check)
}

pub(crate) fn prepare_void(
    ws: &BooksWorkspace,
    actor: &Actor,
    mut check: CheckRecord,
    date: NaiveDate,
    reason: &str,
) -> ErpResult<(CheckRecord, PostedJournal, Vec<EventEnvelope>)> {
    let number = &check.check_number;
    let same = check.void_date == Some(date) && check.void_reason.as_deref() == Some(reason);
    match decide_void(check.status.to_kernel(), date >= check.date, same) {
        VoidDecision::Repeat => {
            let event = ws
                .store()
                .query(&EventFilter {
                    company: Some(ws.company().clone()),
                    aggregate_type: Some("journal".into()),
                    aggregate_id: check.void_journal_entry_id.clone(),
                    event_type: Some("journal.reversed".into()),
                    ..Default::default()
                })?
                .into_iter()
                .find(|e| e.payload["reverses_entry_id"].as_str() == Some(&check.journal_entry_id))
                .ok_or_else(|| {
                    ErpError::Validation(format!("Missing reversal for check #{number}."))
                })?;
            let journal = PostedJournal {
                event_id: event.id,
                entry: serde_json::from_value(event.payload)?,
            };
            return Ok((check, journal, Vec::new()));
        }
        VoidDecision::AlreadyVoided => {
            return Err(ErpError::Validation(format!(
                "Check #{number} is already voided."
            )));
        }
        VoidDecision::BeforeIssue => {
            return Err(ErpError::Validation(format!(
                "Choose a void date on or after {} for check #{number}.",
                check.date
            )));
        }
        VoidDecision::Cleared => {
            let reference = check.cleared_statement_line_id.as_deref().unwrap_or("");
            let message = if let Some(id) = reference.strip_prefix("paper_reconciliation:") {
                format!(
                    "Check #{number} is locked in completed paper reconciliation '{id}'. Reopen that reconciliation first."
                )
            } else {
                format!(
                    "Check #{number} cleared statement line '{reference}'. Unmatch that line first."
                )
            };
            return Err(ErpError::Validation(message));
        }
        VoidDecision::Post => {}
    }
    let (journal, reversal) = build_finance_engine(ws)?.prepare_journal_reversal(
        ws.store(),
        actor,
        ws.company(),
        &check.journal_entry_id,
        date,
        Some(&format!("VOID CHECK #{number}: {reason}")),
    )?;
    let payments = payment_reversals(ws, actor, &check, &journal, reason)?;
    let payload = CheckVoidedPayload {
        check_id: check.check_id.clone(),
        void_date: date,
        reason: reason.to_string(),
        void_journal_entry_id: journal.entry.id.clone(),
    };
    let mut register = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_check",
        &check.check_id,
        "books.check_voided",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(date));
    register.causation_id = Some(journal.event_id);
    check.status = CheckStatus::Voided;
    check.void_date = Some(date);
    check.void_reason = Some(payload.reason);
    check.void_journal_entry_id = Some(payload.void_journal_entry_id);
    Ok((check, journal, void_batch(reversal, payments, register).into_vec()))
}

fn payment_reversals(
    ws: &BooksWorkspace,
    actor: &Actor,
    check: &CheckRecord,
    journal: &PostedJournal,
    reason: &str,
) -> ErpResult<Vec<EventEnvelope>> {
    let date = journal.entry.posting_date;
    let mut bills = BTreeSet::new();
    let mut events = Vec::with_capacity(check.applied_bill_ids.len());
    for (index, id) in check.applied_bill_ids.iter().enumerate() {
        let invalid = || {
            ErpError::Validation(format!(
                "Check #{} does not match the payment on bill '{id}'. Review that bill before voiding the check.",
                check.check_number
            ))
        };
        let payments = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ap".into()),
            aggregate_id: Some(id.clone()),
            event_type: Some("ap.payment_posted".into()),
            ..Default::default()
        })?;
        let mut matches = payments
            .iter()
            .filter(|e| e.payload["journal_entry_id"].as_str() == Some(&check.journal_entry_id));
        let payment = matches.next().ok_or_else(invalid)?;
        let settlement = payment.payload["settlement_id"]
            .as_str()
            .ok_or_else(invalid)?;
        let amount = payment.payload["amount"].as_str().ok_or_else(invalid)?;
        let line = check.lines.get(index).ok_or_else(invalid)?;
        if matches.next().is_some()
            || !bills.insert(id)
            || payment.payload["invoice_id"].as_str() != Some(id)
            || line
                .dimensions
                .as_ref()
                .and_then(|d| d.custom.get("applied_bill_id"))
                != Some(id)
            || amount.parse::<Decimal>().ok() != Some(line.amount)
        {
            return Err(invalid());
        }
        let mut event = EventEnvelope::new(
            ws.company().clone(), None, &actor.id, BOOKS_WRITER_ID, "ap", id,
            "ap.payment_reversed",
            serde_json::json!({
                "settlement_id": settlement, "invoice_id": id,
                "reversed_journal_entry_id": check.journal_entry_id, "void_journal_entry_id": journal.entry.id,
                "void_check_id": check.check_id, "void_check_number": check.check_number,
                "reversal_date": date, "reason": reason, "currency": ws.currency(), "amount": amount,
            }),
        ).with_occurred_at(date_to_utc(date)).with_reverses(payment.id);
        event.causation_id = Some(journal.event_id);
        events.push(event);
    }
    Ok(events)
}
