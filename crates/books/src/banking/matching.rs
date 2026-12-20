//! Statement line matching, split creation, undeposited batching, and payee rules.

use super::*;

/// Links a statement line to an existing posted journal entry without creating any duplicate posting.
pub fn match_statement_line(
    ws: &BooksWorkspace,
    req: MatchLineRequest,
) -> ErpResult<BankMatchRecord> {
    ws.post_events(|| {
        let (record, event) = prepare_statement_match(ws, req.clone(), None)?;
        Ok((record, event.into_iter().collect()))
    })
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
            return Ok((
                BankMatchRecord {
                    line_id: line.line_id,
                    account_code: line.account_code,
                    journal_entry_id: prev.journal_entry_id.clone(),
                    created_new_journal: prev.created_new_journal,
                    duplicate_posting_prevented: true,
                    matched_at: chrono::Utc::now(),
                },
                None,
            ));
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
            req.journal_entry_id,
            other_line,
            line.account_code.as_str()
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let acct = catalog.get(&line.account_code).ok_or_else(|| {
        ErpError::NotFound(format!("account '{}' not found", line.account_code.as_str()))
    })?;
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
            "The bank shows {}. Choose an entry for that amount instead of {}.",
            fmt_money_2(expected),
            fmt_money_2(je.signed_impact)
        )));
    }
    if !creating
        && (is_opening_gl_movement(&je)
            || je.reverses_entry_id.is_some()
            || find_reversed_journal_ids(ws, NaiveDate::MAX)?.contains(&je.journal_entry_id))
    {
        return Err(ErpError::Validation(
            "Choose a posted payment or deposit.".into(),
        ));
    }
    if !creating {
        require_open_item(ws, &line.account_code, &je.journal_entry_id)?;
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

    Ok((
        BankMatchRecord {
            line_id: line.line_id,
            account_code: line.account_code,
            journal_entry_id: je.journal_entry_id,
            created_new_journal: creating,
            duplicate_posting_prevented: !creating,
            matched_at: now,
        },
        Some(ev),
    ))
}

/// Cleanly unmatches a previously matched statement line so categorization or match typos can be
/// corrected without mutating historical events. Optionally posts a balanced append-only reversal
/// for journals auto-created from that statement line.
pub fn unmatch_statement_line(
    ws: &BooksWorkspace,
    req: UnmatchLineRequest,
) -> ErpResult<UnmatchLineResult> {
    ws.post_events(|| prepare_unmatch(ws, &req))
}

pub(super) fn prepare_unmatch(
    ws: &BooksWorkspace,
    req: &UnmatchLineRequest,
) -> ErpResult<(UnmatchLineResult, Vec<EventEnvelope>)> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.unmatch")?;
    let line_id = req.line_id.trim();
    let line = find_statement_line_any_account(ws, line_id)?;
    let state = load_statement_state(ws, &line.account_code)?;

    let prev_match = state.matches.get(&line.line_id).ok_or_else(|| {
        ErpError::Validation(format!(
            "statement line '{}' is not currently matched",
            line.line_id
        ))
    })?;

    require_open_item(ws, &line.account_code, &prev_match.journal_entry_id)?;
    if let Some(rec) = state
        .active_reconciliations
        .values()
        .filter(|r| r.cleared_journal_ids.contains(&prev_match.journal_entry_id))
        .min_by_key(|r| r.cutoff_date)
    {
        return Err(ErpError::Validation(format!(
            "Reopen the statement ending {} before unmatching {}.",
            rec.cutoff_date, line.description
        )));
    }

    let reason = if req.reason.trim().is_empty() {
        format!("Unmatched statement line {}", line.line_id)
    } else {
        req.reason.trim().to_string()
    };

    let mut events = Vec::new();
    let mut reversed_journal_id = None;
    if req.reverse_created_journal {
        if !prev_match.created_new_journal {
            return Err(ErpError::Validation(format!(
                "journal '{}' was not auto-created from statement line '{}'; unmatch without reversal or reverse it in its owning workflow",
                prev_match.journal_entry_id, line.line_id
            )));
        }
        let already_reversed = find_reversed_journal_ids(ws, NaiveDate::MAX)?;
        if !already_reversed.contains(&prev_match.journal_entry_id) {
            let orig = find_existing_journal(ws, &prev_match.journal_entry_id)?.ok_or_else(|| {
                ErpError::NotFound(format!(
                    "journal '{}' not found for reversal",
                    prev_match.journal_entry_id
                ))
            })?;
            let rev_date = req.reversal_date.unwrap_or(orig.entry.posting_date);
            let engine = build_finance_engine(ws)?;
            let (rev, event) = engine.prepare_journal_reversal(
                ws.store(),
                &actor,
                ws.company(),
                &prev_match.journal_entry_id,
                rev_date,
                Some(&reason),
            )?;
            events.push(event);
            reversed_journal_id = Some(rev.entry.id);
        } else {
            reversed_journal_id = Some(format!("REV-{}", prev_match.journal_entry_id));
        }
    }

    let unmatch_payload = StatementUnmatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        unmatched_journal_id: prev_match.journal_entry_id.clone(),
        reversed_journal_id: reversed_journal_id.clone(),
        reason: reason.clone(),
    };
    events.push(EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_statement_match",
        &line.line_id,
        "books.statement_line_unmatched",
        serde_json::to_value(&unmatch_payload)?,
    ));

    if let Some(batch) = deposits_in_use(ws, NaiveDate::MAX)?
        .into_iter()
        .find(|b| b.deposit_journal_id == prev_match.journal_entry_id)
    {
        events.push(EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_undeposited_batch",
            &batch.batch_id,
            "books.undeposited_batch_unmatched",
            serde_json::json!({
                "batch_id": batch.batch_id,
                "line_id": line.line_id,
                "reason": reason,
            }),
        ));
    }

    let result = UnmatchLineResult {
        line_id: line.line_id,
        account_code: line.account_code,
        unmatched_journal_id: prev_match.journal_entry_id.clone(),
        reversed_journal_id,
        status: "unmatched".to_string(),
    };
    Ok((result, events))
}

/// Posts a new GL entry from an unmatched bank/card/LOC line (e.g., `$5.00` Bank Service Fee ->
/// `Dr 6210 / Cr 1100`, or Chase Ink `$74.20` diesel purchase -> `Dr 6400 / Cr 2050`)
/// and immediately links the statement line as matched evidence. Idempotent by `line_id`.
pub fn create_and_match_from_statement(
    ws: &BooksWorkspace,
    req: CreateFromLineRequest,
) -> ErpResult<BankMatchRecord> {
    ws.post_events(|| prepare_statement_entry(ws, &req))
}

pub(super) fn prepare_statement_entry(
    ws: &BooksWorkspace,
    req: &CreateFromLineRequest,
) -> ErpResult<(BankMatchRecord, Vec<EventEnvelope>)> {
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
        return Ok((BankMatchRecord {
            line_id: line.line_id,
            account_code: line.account_code,
            journal_entry_id: prev.journal_entry_id.clone(),
            created_new_journal: prev.created_new_journal,
            duplicate_posting_prevented: true,
            matched_at: chrono::Utc::now(),
        }, Vec::new()));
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
    // For Liability (Card/LOC/Loan): positive impact (purchase/draw increases liability) = Credit liability / Debit category;
    // negative impact (payment/refund decreases liability) = Debit liability / Credit category.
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

    let je_id = next_available_statement_je_id(ws, &format!("STMT-POST-{}", line.line_id))?;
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
    let result = BankMatchRecord {
        line_id: line.line_id,
        account_code: line.account_code,
        journal_entry_id: posted.entry.id,
        created_new_journal: true,
        duplicate_posting_prevented: false,
        matched_at: now,
    };
    Ok((result, vec![je_ev, match_ev]))
}

/// Posts a multi-line split GL entry across ANY account types (Assets `1500`, Liabilities `2310`/`2500`,
/// Equity `3300`, Revenue `4xxx`, Expense `5xxx`/`6xxx`) directly from an unmatched statement line,
/// attaching analytical [`DimensionTags`] per split line, and marks the statement line matched atomically.
pub fn create_split_and_match_from_statement(
    ws: &BooksWorkspace,
    req: CreateSplitFromLineRequest,
) -> ErpResult<BankMatchRecord> {
    ws.post_events(|| prepare_statement_split(ws, &req))
}

pub(super) fn prepare_statement_split(
    ws: &BooksWorkspace,
    req: &CreateSplitFromLineRequest,
) -> ErpResult<(BankMatchRecord, Vec<EventEnvelope>)> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.create_split_and_match")?;
    if req.splits.is_empty() {
        return Err(ErpError::Validation(
            "split categorization requires at least one split line".into(),
        ));
    }
    let line = find_statement_line_any_account(ws, req.line_id.trim())?;
    if line.removed || line.pending {
        return Err(ErpError::Validation(format!(
            "cannot post split from pending or removed statement line '{}'",
            line.line_id
        )));
    }
    let state = load_statement_state(ws, &line.account_code)?;
    if let Some(prev) = state.matches.get(&line.line_id) {
        return Ok((BankMatchRecord {
            line_id: line.line_id,
            account_code: line.account_code,
            journal_entry_id: prev.journal_entry_id.clone(),
            created_new_journal: prev.created_new_journal,
            duplicate_posting_prevented: true,
            matched_at: chrono::Utc::now(),
        }, Vec::new()));
    }

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, line.account_code.as_str())?;
    let ccy = ws.currency();
    let abs_amt = line.amount.abs();
    if abs_amt <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "statement line amount must be non-zero".into(),
        ));
    }

    let gl_impact = expected_gl_impact(line.amount, line.sign_convention, bank_acct.account_type);
    let bank_is_debit = match bank_acct.account_type {
        AccountType::Asset => gl_impact > Decimal::ZERO,
        AccountType::Liability => gl_impact < Decimal::ZERO,
        _ => gl_impact > Decimal::ZERO,
    };

    let base_memo = if req.memo.trim().is_empty() {
        format!(
            "{} (split from statement {})",
            line.description,
            line.external_id.as_deref().unwrap_or(&line.line_id)
        )
    } else {
        req.memo.trim().to_string()
    };

    let mut split_sum = Decimal::ZERO;
    let mut je_lines = Vec::with_capacity(req.splits.len() + 1);

    // Bank / card / LOC leg
    je_lines.push(if bank_is_debit {
        JournalLine::debit(bank_acct.code.clone(), abs_amt, ccy, base_memo.clone())
    } else {
        JournalLine::credit(bank_acct.code.clone(), abs_amt, ccy, base_memo.clone())
    });

    for (idx, sp) in req.splits.iter().enumerate() {
        let acct = require_active_account(&catalog, &sp.account_code)?;
        if acct.code == bank_acct.code {
            return Err(ErpError::Validation(format!(
                "split line {} cannot reference the same bank/card account '{}'",
                idx + 1,
                bank_acct.code.as_str()
            )));
        }
        let amt = round_ccy(sp.amount, ccy);
        if amt.is_zero() {
            return Err(ErpError::Validation(format!(
                "split line {} amount must be non-zero",
                idx + 1
            )));
        }
        split_sum += amt;
        let line_memo = if sp.memo.trim().is_empty() {
            format!("{base_memo} — {}", acct.name)
        } else {
            sp.memo.trim().to_string()
        };
        // Normal positive split opposes the bank leg; negative contra-split (e.g. drying/fee deduction
        // inside a net deposit) sits on the same side as the bank leg so debits == credits exactly.
        let split_is_debit = if bank_is_debit {
            amt < Decimal::ZERO
        } else {
            amt > Decimal::ZERO
        };
        let mut jl = if split_is_debit {
            JournalLine::debit(acct.code, amt.abs(), ccy, line_memo)
        } else {
            JournalLine::credit(acct.code, amt.abs(), ccy, line_memo)
        };
        if let Some(ref dims) = sp.dimensions
            && !dims.is_empty()
        {
            jl = jl.with_dimensions(dims.clone());
        }
        je_lines.push(jl);
    }

    if split_sum != abs_amt {
        return Err(ErpError::Validation(format!(
            "split lines sum to {} which does not match statement line amount {}",
            fmt_money_2(split_sum),
            fmt_money_2(abs_amt)
        )));
    }

    let je_id = next_available_statement_je_id(ws, &format!("STMT-SPLIT-{}", line.line_id))?;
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
    let result = BankMatchRecord {
        line_id: line.line_id,
        account_code: line.account_code,
        journal_entry_id: posted.entry.id,
        created_new_journal: true,
        duplicate_posting_prevented: false,
        matched_at: now,
    };
    Ok((result, vec![je_ev, match_ev]))
}

/// Lists all open (undeposited, unreversed) receipts currently sitting in `1120 Undeposited Funds`
/// (or a custom undeposited funds account).
pub fn list_undeposited_receipts(
    ws: &BooksWorkspace,
    undeposited_account: Option<&str>,
) -> ErpResult<Vec<UndepositedReceiptView>> {
    let uf_code = AccountCode::from(
        undeposited_account
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(accounts::UNDEPOSITED_FUNDS),
    );
    let gl_entries = load_account_gl_entries(ws, &uf_code, AccountType::Asset)?;
    let reversed = find_reversed_journal_ids(ws, NaiveDate::MAX)?;
    let active_batches = deposits_in_use(ws, NaiveDate::MAX)?;
    let cleared_receipt_ids: BTreeSet<String> = active_batches
        .iter()
        .flat_map(|b| b.receipt_journal_ids.iter().cloned())
        .collect();

    let mut out = Vec::new();
    for g in gl_entries {
        if g.signed_impact <= Decimal::ZERO {
            continue;
        }
        if reversed.contains(&g.journal_entry_id) || g.reverses_entry_id.is_some() {
            continue;
        }
        if cleared_receipt_ids.contains(&g.journal_entry_id) {
            continue;
        }
        out.push(UndepositedReceiptView {
            journal_entry_id: g.journal_entry_id,
            posting_date: g.posting_date,
            reference: g.reference,
            memo: g.memo,
            undeposited_account: uf_code.clone(),
            amount: g.signed_impact,
        });
    }
    out.sort_by(|a, b| {
        a.posting_date
            .cmp(&b.posting_date)
            .then(a.journal_entry_id.cmp(&b.journal_entry_id))
    });
    Ok(out)
}

/// Matches ONE bank deposit statement line (e.g. `$195.00` mobile check deposit) against N receipts
/// sitting in `1120 Undeposited Funds` (e.g. 3 × `$65.00` checks), posting `Dr Bank / Cr 1120`
/// and marking the statement line & receipts cleared in one atomic commit.
pub fn match_undeposited_batch(
    ws: &BooksWorkspace,
    req: MatchUndepositedBatchRequest,
) -> ErpResult<UndepositedBatchMatchResult> {
    ws.post_events(|| prepare_deposit(ws, &req))
}

pub(super) fn prepare_deposit(
    ws: &BooksWorkspace,
    req: &MatchUndepositedBatchRequest,
) -> ErpResult<(UndepositedBatchMatchResult, Vec<EventEnvelope>)> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.statements.match_undeposited_batch")?;
    if req.receipt_journal_ids.is_empty() {
        return Err(ErpError::Validation(
            "match_undeposited_batch requires at least one receipt_journal_id".into(),
        ));
    }

    let line = find_statement_line_any_account(ws, req.line_id.trim())?;
    if line.removed || line.pending {
        return Err(ErpError::Validation(format!(
            "cannot batch-match pending or removed statement line '{}'",
            line.line_id
        )));
    }

    let state = load_statement_state(ws, &line.account_code)?;
    let active_batches = deposits_in_use(ws, line.date)?;
    if let Some(existing) = state.matches.get(&line.line_id)
        && let Some(prev_batch) = active_batches.iter()
            .find(|b| b.deposit_journal_id == existing.journal_entry_id)
    {
        return Ok((UndepositedBatchMatchResult {
            batch_id: prev_batch.batch_id.clone(),
            line_id: prev_batch.line_id.clone(),
            bank_account_code: prev_batch.bank_account_code.clone(),
            undeposited_funds_account: prev_batch.undeposited_funds_account.clone(),
            deposit_journal_id: prev_batch.deposit_journal_id.clone(),
            matched_receipt_journal_ids: prev_batch.receipt_journal_ids.clone(),
            total_amount: prev_batch.total_amount,
            duplicate_posting_prevented: true,
        }, Vec::new()));
    }

    if let Some(prev) = state.matches.get(&line.line_id) {
        return Err(ErpError::Validation(format!(
            "statement line '{}' is already matched to journal '{}'",
            line.line_id, prev.journal_entry_id
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, line.account_code.as_str())?;
    if bank_acct.account_type != AccountType::Asset {
        return Err(ErpError::Validation(format!(
            "undeposited funds batch deposit requires an Asset bank account, got '{}' ({:?})",
            bank_acct.code.as_str(),
            bank_acct.account_type
        )));
    }
    let uf_acct = require_active_account(&catalog, &req.undeposited_funds_account)?;
    if uf_acct.code == bank_acct.code {
        return Err(ErpError::Validation(
            "bank account and undeposited funds account must differ".into(),
        ));
    }

    let expected_deposit = expected_gl_impact(line.amount, line.sign_convention, bank_acct.account_type);
    if expected_deposit <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "statement line '{}' must be a positive bank deposit to match undeposited receipts (got {})",
            line.line_id, expected_deposit
        )));
    }

    let open_receipts = list_undeposited_receipts(ws, Some(uf_acct.code.as_str()))?;
    let mut resolved_ids = Vec::with_capacity(req.receipt_journal_ids.len());
    let mut seen_resolved = BTreeSet::new();
    let mut receipt_total = Decimal::ZERO;

    for raw_id in &req.receipt_journal_ids {
        let needle = raw_id.trim();
        if needle.is_empty() {
            return Err(ErpError::Validation(
                "receipt_journal_ids cannot contain empty entries".into(),
            ));
        }
        let ar_alias = format!("AR-REC-{needle}");
        let found = open_receipts
            .iter()
            .find(|r| {
                r.journal_entry_id == needle
                    || r.journal_entry_id == ar_alias
                    || r.reference == needle
            })
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "open undeposited receipt '{}' not found in account '{}'",
                    needle,
                    uf_acct.code.as_str()
                ))
            })?;
        if found.posting_date > line.date || active_batches.iter().any(|b| {
            b.receipt_journal_ids.contains(&found.journal_entry_id)
        }) {
            return Err(ErpError::Validation(format!(
                "Receipt '{}' was unavailable on {}.", found.journal_entry_id, line.date
            )));
        }
        if !seen_resolved.insert(found.journal_entry_id.clone()) {
            return Err(ErpError::Validation(format!(
                "duplicate receipt '{}' in undeposited batch match",
                found.journal_entry_id
            )));
        }
        receipt_total += found.amount;
        resolved_ids.push(found.journal_entry_id.clone());
    }

    let ccy = ws.currency();
    let receipt_total = round_ccy(receipt_total, ccy);
    if receipt_total != expected_deposit {
        return Err(ErpError::Validation(format!(
            "selected {} undeposited receipts total {} which does not equal bank deposit {}",
            resolved_ids.len(),
            fmt_money_2(receipt_total),
            fmt_money_2(expected_deposit)
        )));
    }

    let batch_id = format!(
        "UFB-{}-{}",
        line.line_id,
        &crate::workspace::sha256_hex(resolved_ids.join("|").as_bytes())[..8]
    );
    let je_id = next_available_statement_je_id(ws, &format!("DEP-BATCH-{}", line.line_id))?;
    let memo = if req.memo.trim().is_empty() {
        format!(
            "Batch deposit of {} receipts ({}) — {}",
            resolved_ids.len(),
            resolved_ids.join(", "),
            line.description
        )
    } else {
        req.memo.trim().to_string()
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
            .unwrap_or_else(|| batch_id.clone()),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(bank_acct.code.clone(), expected_deposit, ccy, memo.clone()),
            JournalLine::credit(uf_acct.code.clone(), expected_deposit, ccy, memo),
        ],
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let match_payload = StatementMatchPayload {
        line_id: line.line_id.clone(),
        account_code: line.account_code.clone(),
        journal_entry_id: posted.entry.id.clone(),
        matched_signed_impact: expected_deposit,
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

    let batch_payload = UndepositedBatchPayload {
        batch_id: batch_id.clone(),
        line_id: line.line_id.clone(),
        bank_account_code: bank_acct.code.clone(),
        undeposited_funds_account: uf_acct.code.clone(),
        deposit_journal_id: posted.entry.id.clone(),
        receipt_journal_ids: resolved_ids.clone(),
        total_amount: expected_deposit,
    };
    let batch_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_undeposited_batch",
        &batch_id,
        "books.undeposited_batch_matched",
        serde_json::to_value(&batch_payload)?,
    )
    .with_occurred_at(date_to_utc(line.date));

    let result = UndepositedBatchMatchResult {
        batch_id,
        line_id: line.line_id,
        bank_account_code: bank_acct.code,
        undeposited_funds_account: uf_acct.code,
        deposit_journal_id: posted.entry.id,
        matched_receipt_journal_ids: resolved_ids,
        total_amount: expected_deposit,
        duplicate_posting_prevented: false,
    };
    Ok((result, vec![je_ev, match_ev, batch_ev]))
}

/// Creates or updates a deterministic payee auto-categorization rule (substring or regex) mapping
/// statement payee descriptions to a GL account and optional [`DimensionTags`].
pub fn upsert_payee_rule(
    ws: &BooksWorkspace,
    req: UpsertPayeeRuleRequest,
) -> ErpResult<BooksPayeeRule> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.payee_rules.upsert")?;
    let rule_id = req.rule_id.trim();
    let pattern = req.pattern.trim();
    if rule_id.is_empty() || pattern.is_empty() {
        return Err(ErpError::Validation(
            "rule_id and pattern must not be empty".into(),
        ));
    }
    let catalog = load_accounts_catalog(ws)?;
    let target_acct = require_active_account(&catalog, &req.target_account)?;
    let account_filter = match req
        .account_code_filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => Some(require_active_account(&catalog, c)?.code),
        None => None,
    };

    if req.match_kind == PayeeMatchKind::Regex {
        RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .map_err(|e| ErpError::Validation(format!("invalid payee rule regex '{pattern}': {e}")))?;
    }

    let dims = req.dimensions.filter(|d| !d.is_empty());
    let rule = BooksPayeeRule {
        rule_id: rule_id.to_string(),
        pattern: pattern.to_string(),
        match_kind: req.match_kind,
        target_account: target_acct.code,
        account_code_filter: account_filter,
        memo_template: req
            .memo_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        dimensions: dims,
        priority: req.priority,
        active: req.active,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_payee_rule",
        rule_id,
        "books.payee_rule_upserted",
        serde_json::to_value(&rule)?,
    );
    ws.store().append(&[ev])?;
    Ok(rule)
}

/// Lists all persisted payee auto-categorization rules ordered deterministically by
/// `(priority DESC, rule_id ASC)`.
pub fn list_payee_rules(ws: &BooksWorkspace) -> ErpResult<Vec<BooksPayeeRule>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payee_rule".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut latest: BTreeMap<String, BooksPayeeRule> = BTreeMap::new();
    for ev in events {
        if let Ok(rule) = serde_json::from_value::<BooksPayeeRule>(ev.payload) {
            latest.insert(rule.rule_id.clone(), rule);
        }
    }
    let mut out: Vec<BooksPayeeRule> = latest.into_values().collect();
    out.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.rule_id.cmp(&b.rule_id)));
    Ok(out)
}

/// Evaluates active payee auto-categorization rules against all unmatched posted statement lines
/// on `account_code` and returns deterministic account + dimension suggestions.
pub fn suggest_statement_categorizations(
    ws: &BooksWorkspace,
    account_code: &str,
) -> ErpResult<Vec<StatementCategorizationSuggestion>> {
    let code = AccountCode::from(account_code.trim());
    let catalog = load_accounts_catalog(ws)?;
    let lines = list_statement_lines(ws, code.as_str())?;
    let rules = list_payee_rules(ws)?;

    struct CompiledRule {
        rule: BooksPayeeRule,
        needle_lower: String,
        regex: Option<regex::Regex>,
    }

    let mut compiled = Vec::new();
    for rule in rules {
        if !rule.active {
            continue;
        }
        if let Some(ref f) = rule.account_code_filter
            && f != &code
        {
            continue;
        }
        let regex = if rule.match_kind == PayeeMatchKind::Regex {
            RegexBuilder::new(&rule.pattern)
                .case_insensitive(true)
                .build()
                .ok()
        } else {
            None
        };
        let needle_lower = rule.pattern.to_ascii_lowercase();
        compiled.push(CompiledRule {
            rule,
            needle_lower,
            regex,
        });
    }

    let mut suggestions = Vec::new();
    for line in lines {
        if line.status != "unmatched" || line.pending || line.removed {
            continue;
        }
        let desc_lower = line.description.to_ascii_lowercase();
        for cr in &compiled {
            let matched = match cr.rule.match_kind {
                PayeeMatchKind::Contains => desc_lower.contains(&cr.needle_lower),
                PayeeMatchKind::Regex => cr
                    .regex
                    .as_ref()
                    .is_some_and(|re| re.is_match(&line.description)),
            };
            if matched {
                let acct_name = catalog
                    .get(&cr.rule.target_account)
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| cr.rule.target_account.as_str().to_string());
                suggestions.push(StatementCategorizationSuggestion {
                    line_id: line.line_id.clone(),
                    account_code: line.account_code.clone(),
                    date: line.date,
                    description: line.description.clone(),
                    amount: line.amount,
                    rule_id: cr.rule.rule_id.clone(),
                    suggested_account: cr.rule.target_account.clone(),
                    suggested_account_name: acct_name,
                    suggested_memo: cr.rule.memo_template.clone(),
                    suggested_dimensions: cr.rule.dimensions.clone(),
                    matched_pattern: cr.rule.pattern.clone(),
                    match_kind: cr.rule.match_kind,
                });
                break;
            }
        }
    }
    Ok(suggestions)
}

