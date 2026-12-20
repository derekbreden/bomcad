//! Live workspace integrity verification.
//!
//! Replays a company's event log and checkpoints through `bomcad-erp-kernel`, `bomcad-finance`,
//! `bomcad-ledger`, and Books subledgers, returning a deterministic SHA-256 audit digest and
//! per-check findings.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{NaiveDate, Utc};
use rusqlite::{OptionalExtension, params};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use bomcad_erp_core::{
    AccountCode, CompanyCode, ErpResult, EventEnvelope, EventFilter, EventId, EventStore,
    FiscalPeriod, JournalEntry, PartId, PeriodStatus, accounts, apply_period_event,
    is_period_event_aggregate, is_period_transition_event, period_closing_range,
};
use bomcad_ledger::{MovementType, StockEventPayload, StockLedger};
use bomcad_platform_db::TenantDb;

use crate::accounts::{AccountRole, BooksAccount, build_finance_engine};
use crate::builds_sales::{
    CustomerDepositRecognitionRecord, list_customer_deposits_as_of, list_customer_invoices,
};
use crate::purchasing::list_vendor_bills;
use crate::types::fmt_money_2;
use crate::workspace::{BooksWorkspace, sha256_hex};

fn fmt_money_grouped(amount: Decimal) -> String {
    let raw = fmt_money_2(amount);
    let (sign, rest) = match raw.strip_prefix('-') {
        Some(stripped) => ("-", stripped),
        None => ("", raw.as_str()),
    };
    let (whole, frac) = match rest.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (rest, None),
    };
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
    for (idx, ch) in whole.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let whole_grouped: String = grouped.chars().rev().collect();
    match frac {
        Some(f) => format!("{sign}{whole_grouped}.{f}"),
        None => format!("{sign}{whole_grouped}"),
    }
}

/// Result of one verification check against the live ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCheck {
    pub id: String,
    pub label: String,
    pub passed: bool,
    pub summary: String,
    pub count: usize,
    pub issues: Vec<String>,
}

/// Complete verification summary for one company in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceVerificationReport {
    pub passed: bool,
    pub company_code: String,
    pub company_name: String,
    pub currency: String,
    pub verified_at: String,
    pub bomcad_version: String,
    pub event_count: u64,
    pub latest_seq: u64,
    pub closed_periods: Vec<String>,
    pub audit_digest_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_chain_hash: Option<String>,
    pub checks: Vec<VerificationCheck>,
}

#[derive(Debug)]
struct StoredCheckpointRow {
    period_year: i32,
    period_num: u8,
    cutoff_event_id: String,
    state_hash: String,
    state_json: String,
}

/// Verifies every known company inside `db` in read-only mode (falling back to the default
/// resolved company when `db` has no recorded companies yet).
pub fn verify_all_companies_in_db(db: &Arc<TenantDb>) -> ErpResult<Vec<WorkspaceVerificationReport>> {
    let known = db.known_companies()?;
    if known.is_empty() {
        return Ok(vec![verify_tenant_db(db, None)?]);
    }
    let mut reports = Vec::with_capacity(known.len());
    for company in known {
        reports.push(verify_tenant_db(db, Some(&company))?);
    }
    Ok(reports)
}

/// Verifies a company inside `db` in read-only mode. When `company` is omitted, uses the
/// workspace's first known company (falling back to `"1000"` for an empty database).
pub fn verify_tenant_db(
    db: &Arc<TenantDb>,
    company: Option<&CompanyCode>,
) -> ErpResult<WorkspaceVerificationReport> {
    let resolved = resolve_verify_company(db, company)?;
    let ws = BooksWorkspace::open_read_only(Arc::clone(db), resolved)?;
    verify_workspace(&ws)
}

/// Verifies every ledger, period lock, checkpoint hash, stock layer, deposit, and subledger
/// invariant for `ws` without mutating the database.
pub fn verify_workspace(ws: &BooksWorkspace) -> ErpResult<WorkspaceVerificationReport> {
    let company = ws.company();
    let details = ws.company_details();
    let currency = details.currency.as_str().to_string();

    let mut events = ws.store().query(&EventFilter {
        company: Some(company.clone()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq.unwrap_or(0));

    let event_count = events.len() as u64;
    let latest_seq = events
        .last()
        .and_then(|e| e.seq)
        .unwrap_or_else(|| ws.store().latest_seq().unwrap_or(0));

    let checkpoints = load_company_checkpoints(ws.store(), company)?;

    let (chain_check, chain_head) = check_event_hash_chain(ws.store());
    let journal_check = check_journals(&events);
    let tb_as_of = events
        .iter()
        .filter(|ev| ev.event_type == "journal.posted")
        .filter_map(|ev| {
            ev.payload
                .get("posting_date")
                .and_then(|v| v.as_str())
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        })
        .max()
        .unwrap_or_else(|| Utc::now().date_naive());
    let accounts = crate::accounts::load_accounts_catalog(ws)?;
    let trial_balance_check = check_trial_balance(ws, &currency, tb_as_of);
    let (periods_check, closed_periods) = check_closed_periods(&events, &checkpoints, &accounts);
    let inventory_check = check_inventory(ws, company, &events, &accounts, &currency, NaiveDate::MAX);
    let deposits_check = check_deposits(ws, &events, &accounts, &currency, NaiveDate::MAX);
    let subledgers_check = check_subledgers(ws, &currency);
    let (attachments_check, verified_attachments) = check_attachments(ws, &events);

    let checks = vec![
        chain_check,
        journal_check,
        trial_balance_check,
        periods_check,
        inventory_check,
        deposits_check,
        subledgers_check,
        attachments_check,
    ];
    let passed = checks.iter().all(|c| c.passed);

    let audit_digest_sha256 = compute_audit_digest(&DigestInput {
        company_code: company.as_str(),
        currency: &currency,
        event_count,
        latest_seq,
        chain_head: &chain_head,
        closed_periods: &closed_periods,
        accounts: &accounts,
        events: &events,
        checkpoints: &checkpoints,
        checks: &checks,
        attachments: &verified_attachments,
    });

    Ok(WorkspaceVerificationReport {
        passed,
        company_code: company.as_str().to_string(),
        company_name: details.legal_name.clone(),
        currency,
        verified_at: Utc::now().to_rfc3339(),
        bomcad_version: env!("CARGO_PKG_VERSION").to_string(),
        event_count,
        latest_seq,
        closed_periods,
        audit_digest_sha256,
        head_chain_hash: if chain_head.is_empty() {
            None
        } else {
            Some(chain_head)
        },
        checks,
    })
}

fn resolve_verify_company(
    db: &TenantDb,
    requested: Option<&CompanyCode>,
) -> ErpResult<CompanyCode> {
    if let Some(code) = requested {
        let trimmed = code.as_str().trim();
        if !trimmed.is_empty() {
            return Ok(CompanyCode::new(trimmed));
        }
    }
    let known = db.known_companies()?;
    if let Some(first) = known.into_iter().next() {
        return Ok(first);
    }
    let from_events = db.with_reader(|conn| {
        conn.query_row(
            "SELECT company FROM events ORDER BY seq ASC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(Into::into)
    })?;
    if let Some(code) = from_events.filter(|s| !s.trim().is_empty()) {
        return Ok(CompanyCode::new(code));
    }
    Ok(CompanyCode::new("1000"))
}

fn load_company_checkpoints(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<Vec<StoredCheckpointRow>> {
    db.with_reader(|conn| {
        let mut stmt = conn.prepare(
            "SELECT period_year, period_num, cutoff_event_id, state_hash, state_json
             FROM checkpoints
             WHERE company = ?1
             ORDER BY period_year ASC, period_num ASC",
        )?;
        let rows = stmt.query_map(params![company.as_str()], |r| {
            Ok(StoredCheckpointRow {
                period_year: r.get(0)?,
                period_num: r.get(1)?,
                cutoff_event_id: r.get(2)?,
                state_hash: r.get(3)?,
                state_json: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    })
}

fn check_event_hash_chain(db: &TenantDb) -> (VerificationCheck, String) {
    match db.verify_event_hash_chain() {
        Ok(res) => {
            let passed = res.issues.is_empty();
            let count = res.verified_events;
            let summary = if !passed {
                format!("{} hash-chain mismatch(es) detected in event log", res.issues.len())
            } else if count == 0 {
                "No events recorded yet".to_string()
            } else {
                let short: String = res.head_hash.chars().take(12).collect();
                format!("All {count} event(s) linked cleanly (head {short}...)")
            };
            (
                VerificationCheck {
                    id: "event_chain".to_string(),
                    label: "Event hash chain".to_string(),
                    passed,
                    summary,
                    count,
                    issues: res.issues,
                },
                res.head_hash,
            )
        }
        Err(err) => (
            VerificationCheck {
                id: "event_chain".to_string(),
                label: "Event hash chain".to_string(),
                passed: false,
                summary: "Event hash chain check failed".to_string(),
                count: 0,
                issues: vec![err.to_string()],
            },
            String::new(),
        ),
    }
}

fn check_journals(events: &[EventEnvelope]) -> VerificationCheck {
    let mut count = 0usize;
    let mut issues = Vec::new();
    let mut seen_posted_ids: BTreeSet<String> = BTreeSet::new();

    for ev in events {
        if !matches!(ev.event_type.as_str(), "journal.posted" | "journal.reversed") {
            continue;
        }
        count += 1;
        let seq = ev.seq.unwrap_or(0);
        match serde_json::from_value::<JournalEntry>(ev.payload.clone()) {
            Ok(entry) => {
                if ev.event_type == "journal.posted" && !seen_posted_ids.insert(entry.id.clone()) {
                    issues.push(format!(
                        "Duplicate journal.posted entry '{}' (seq #{seq}) already posted earlier",
                        entry.id
                    ));
                }
                match entry.verify_balanced_posting() {
                Ok((tx, func)) => {
                    if tx.line_count() == 0
                        || tx.currency_count() == 0
                        || func.currency_count() == 0
                    {
                        issues.push(format!(
                            "Entry {} (seq #{seq}) has no balanced lines",
                            entry.id
                        ));
                    }
                }
                Err(err) => {
                    issues.push(format!("Entry {} (seq #{seq}): {err}", entry.id));
                }
            }
            }
            Err(err) => {
                issues.push(format!(
                    "Unreadable journal payload on {} (seq #{seq}): {err}",
                    ev.aggregate_id
                ));
            }
        }
    }

    let passed = issues.is_empty();
    let summary = if !passed {
        format!("{} of {count} journal entries failed balance check", issues.len())
    } else if count == 0 {
        "No journal entries posted yet".to_string()
    } else {
        format!("All {count} journal entries balance to 0.00 in every currency")
    };

    VerificationCheck {
        id: "journals".to_string(),
        label: "Journal entries".to_string(),
        passed,
        summary,
        count,
        issues,
    }
}

fn check_trial_balance(
    ws: &BooksWorkspace,
    currency: &str,
    as_of: NaiveDate,
) -> VerificationCheck {
    let engine = match build_finance_engine(ws) {
        Ok(engine) => engine,
        Err(err) => {
            return VerificationCheck {
                id: "trial_balance".to_string(),
                label: "Trial balance".to_string(),
                passed: false,
                summary: "Could not load chart of accounts".to_string(),
                count: 0,
                issues: vec![err.to_string()],
            };
        }
    };

    match engine.trial_balance(ws.store(), ws.company(), as_of) {
        Ok(tb) => {
            let mut issues = Vec::new();
            if !tb.is_balanced || tb.total_debits != tb.total_credits {
                issues.push(format!(
                    "Gross debits ({}) differ from gross credits ({}) by {}",
                    fmt_money_grouped(tb.total_debits),
                    fmt_money_grouped(tb.total_credits),
                    fmt_money_grouped(tb.total_debits - tb.total_credits)
                ));
            }
            if tb.total_net_debits != tb.total_net_credits {
                issues.push(format!(
                    "Net debits ({}) differ from net credits ({})",
                    fmt_money_grouped(tb.total_net_debits),
                    fmt_money_grouped(tb.total_net_credits)
                ));
            }
            let passed = issues.is_empty();
            let summary = if !passed {
                format!(
                    "Out of balance: debits {} vs credits {} {currency}",
                    fmt_money_grouped(tb.total_debits),
                    fmt_money_grouped(tb.total_credits)
                )
            } else if tb.total_debits.is_zero() && tb.total_credits.is_zero() {
                "Balanced at 0.00 (no ledger activity yet)".to_string()
            } else {
                format!(
                    "Debits and credits tie at {} {currency}",
                    fmt_money_grouped(tb.total_debits)
                )
            };
            VerificationCheck {
                id: "trial_balance".to_string(),
                label: "Trial balance".to_string(),
                passed,
                summary,
                count: tb.lines.len(),
                issues,
            }
        }
        Err(err) => VerificationCheck {
            id: "trial_balance".to_string(),
            label: "Trial balance".to_string(),
            passed: false,
            summary: "Trial balance replay failed".to_string(),
            count: 0,
            issues: vec![err.to_string()],
        },
    }
}

fn check_closed_periods(
    events: &[EventEnvelope],
    checkpoints: &[StoredCheckpointRow],
    accounts: &BTreeMap<AccountCode, crate::accounts::BooksAccount>,
) -> (VerificationCheck, Vec<String>) {
    let mut issues = Vec::new();
    let mut states: BTreeMap<String, PeriodStatus> = BTreeMap::new();
    let mut event_ids: BTreeSet<EventId> = BTreeSet::new();
    let mut closed_chart_by_period: BTreeMap<String, serde_json::Map<String, serde_json::Value>> =
        BTreeMap::new();

    let mut event_seq_by_id: BTreeMap<EventId, u64> = BTreeMap::new();

    for ev in events {
        event_ids.insert(ev.id);
        let seq = ev.seq.unwrap_or(0);
        event_seq_by_id.insert(ev.id, seq);
        if is_period_event_aggregate(&ev.aggregate_type)
            && is_period_transition_event(&ev.event_type)
        {
            let entry = states
                .entry(ev.aggregate_id.clone())
                .or_insert(PeriodStatus::Open);
            *entry = apply_period_event(*entry, &ev.event_type, &ev.payload);
            if *entry == PeriodStatus::Closed {
                if let Some(snap) = ev
                    .payload
                    .get("closed_account_classifications")
                    .and_then(|v| v.as_object())
                {
                    closed_chart_by_period.insert(ev.aggregate_id.clone(), snap.clone());
                }
            } else {
                closed_chart_by_period.remove(&ev.aggregate_id);
            }
            continue;
        }
        if matches!(ev.event_type.as_str(), "journal.posted" | "journal.reversed")
            && let Some(period) = ev
                .payload
                .get("period")
                .and_then(|v| serde_json::from_value::<FiscalPeriod>(v.clone()).ok())
        {
            let (first, last) = period_closing_range(period);
            for (agg_id, status) in &states {
                if agg_id.as_str() >= first.as_str()
                    && agg_id.as_str() <= last.as_str()
                    && !status.writable(true)
                {
                    issues.push(format!(
                        "Journal '{}' (seq #{seq}) was recorded into closed period {agg_id}",
                        ev.aggregate_id
                    ));
                }
            }
        }
    }

    for cp in checkpoints {
        let period_key = format!("{:04}-{:02}", cp.period_year, cp.period_num);
        let mut parsed_state: Option<serde_json::Value> = None;
        match serde_json::from_str::<serde_json::Value>(&cp.state_json) {
            Ok(parsed) => {
                match serde_json::to_vec(&parsed) {
                    Ok(canonical) => {
                        let recomputed = sha256_hex(&canonical);
                        if recomputed != cp.state_hash {
                            let stored_short: String = cp.state_hash.chars().take(12).collect();
                            let actual_short: String = recomputed.chars().take(12).collect();
                            issues.push(format!(
                                "Period {period_key} checkpoint hash mismatch (stored {stored_short}..., recomputed {actual_short}...)"
                            ));
                        }
                    }
                    Err(err) => {
                        issues.push(format!(
                            "Period {period_key} checkpoint could not be canonicalized: {err}"
                        ));
                    }
                }
                parsed_state = Some(parsed);
            }
            Err(err) => {
                issues.push(format!("Period {period_key} checkpoint JSON is invalid: {err}"));
            }
        }

        match uuid::Uuid::parse_str(&cp.cutoff_event_id) {
            Ok(uid) => {
                if let Some(&cutoff_seq) = event_seq_by_id.get(&EventId(uid)) {
                    // Replay journals through cutoff_seq and period end to detect balanced edits to closed history.
                    if let Some(state_val) = parsed_state
                        && let Ok(fp) = FiscalPeriod::new(cp.period_year, cp.period_num)
                        && let Ok(period_end) = bomcad_finance::period_end_date(fp)
                    {
                        let mut replayed_dr = Decimal::ZERO;
                        let mut replayed_cr = Decimal::ZERO;
                        let mut replayed_nets: BTreeMap<String, Decimal> = BTreeMap::new();
                        for ev in events {
                            if ev.seq.unwrap_or(0) > cutoff_seq {
                                break;
                            }
                            if ev.event_type == "journal.posted"
                                && let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload.clone())
                                && je.posting_date <= period_end
                            {
                                for line in &je.lines {
                                    replayed_dr += line.functional_debit;
                                    replayed_cr += line.functional_credit;
                                    *replayed_nets
                                        .entry(line.account.as_str().to_string())
                                        .or_insert(Decimal::ZERO) +=
                                        line.functional_debit - line.functional_credit;
                                }
                            }
                        }
                        if let Some(stored_dr) = state_val
                            .get("total_debits")
                            .and_then(|v| v.as_str())
                            .and_then(|s| s.parse::<Decimal>().ok())
                            && stored_dr != replayed_dr
                        {
                            issues.push(format!(
                                "Period {period_key} checkpoint debits ({stored_dr}) disagree with replayed journal history ({replayed_dr})"
                            ));
                        }
                        if let Some(stored_cr) = state_val
                            .get("total_credits")
                            .and_then(|v| v.as_str())
                            .and_then(|s| s.parse::<Decimal>().ok())
                            && stored_cr != replayed_cr
                        {
                            issues.push(format!(
                                "Period {period_key} checkpoint credits ({stored_cr}) disagree with replayed journal history ({replayed_cr})"
                            ));
                        }
                        if let Some(stored_accts) =
                            state_val.get("account_balances").and_then(|v| v.as_object())
                        {
                            for (code, raw_net) in stored_accts {
                                if let Some(stored_net) = raw_net
                                    .as_str()
                                    .and_then(|s| s.parse::<Decimal>().ok())
                                {
                                    let actual_net =
                                        replayed_nets.get(code).copied().unwrap_or(Decimal::ZERO);
                                    if stored_net != actual_net {
                                        issues.push(format!(
                                            "Period {period_key} checkpoint account '{code}' balance ({stored_net}) disagrees with replayed history ({actual_net})"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                } else {
                    issues.push(format!(
                        "Period {period_key} checkpoint references missing cutoff event {}",
                        cp.cutoff_event_id
                    ));
                }
            }
            Err(_) => {
                issues.push(format!(
                    "Period {period_key} checkpoint has invalid cutoff event id '{}'",
                    cp.cutoff_event_id
                ));
            }
        }
    }

    let checkpoint_periods: BTreeSet<String> = checkpoints
        .iter()
        .map(|cp| format!("{:04}-{:02}", cp.period_year, cp.period_num))
        .collect();

    let closed_periods: Vec<String> = states
        .into_iter()
        .filter_map(|(k, status)| (status == PeriodStatus::Closed).then_some(k))
        .collect();

    for period_key in &closed_periods {
        let canonical_period = period_key.rsplit(':').next().unwrap_or(period_key.as_str());
        if !checkpoint_periods.contains(canonical_period) {
            issues.push(format!(
                "Closed period {period_key} is missing its required close checkpoint row"
            ));
        }
        if let Some(snap_map) = closed_chart_by_period.get(period_key) {
            for (code, snap_val) in snap_map {
                let expected_type = snap_val
                    .get("account_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let expected_hint = snap_val
                    .get("tax_line_hint")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match accounts.get(&AccountCode::new(code)) {
                    None => {
                        issues.push(format!(
                            "Closed period {period_key} account '{code}' ({expected_type}) is missing from the chart of accounts"
                        ));
                    }
                    Some(cur) => {
                        let actual_type = format!("{:?}", cur.account_type);
                        let actual_hint = cur.tax_line_hint.as_deref().unwrap_or("");
                        if actual_type != expected_type || actual_hint != expected_hint {
                            issues.push(format!(
                                "Closed period {period_key} chart classification drift on account '{code}': closed as {expected_type} (tax_line='{expected_hint}'), currently {actual_type} (tax_line='{actual_hint}')"
                            ));
                        }
                    }
                }
            }
        }
    }

    let passed = issues.is_empty();
    let count = closed_periods.len();
    let summary = if !passed {
        format!("{} period lock or checkpoint issue(s) found", issues.len())
    } else if closed_periods.is_empty() && checkpoints.is_empty() {
        "No periods closed yet".to_string()
    } else {
        format!(
            "{} closed period(s) locked; {} checkpoint hash(es) verified",
            closed_periods.len(),
            checkpoints.len()
        )
    };

    (
        VerificationCheck {
            id: "closed_periods".to_string(),
            label: "Closed periods".to_string(),
            passed,
            summary,
            count,
            issues,
        },
        closed_periods,
    )
}

fn event_effective_date(ev: &EventEnvelope) -> NaiveDate {
    let parse_iso = |v: Option<&serde_json::Value>| -> Option<NaiveDate> {
        let s = v?.as_str()?.trim();
        NaiveDate::parse_from_str(s.get(..10).unwrap_or(s), "%Y-%m-%d").ok()
    };
    parse_iso(ev.payload.get("posting_date"))
        .or_else(|| parse_iso(ev.payload.get("completion_date")))
        .or_else(|| parse_iso(ev.payload.get("close_date")))
        .or_else(|| parse_iso(ev.payload.get("date")))
        .or_else(|| parse_iso(ev.payload.get("confirmation").and_then(|c| c.get("confirmed_at"))))
        .or_else(|| parse_iso(ev.payload.get("record").and_then(|r| r.get("date"))))
        .unwrap_or_else(|| ev.occurred_at.date_naive())
}

pub(crate) fn check_period_cutoff_controls(
    ws: &BooksWorkspace,
    cutoff: NaiveDate,
) -> ErpResult<Vec<String>> {
    let company = ws.company();
    let currency = ws.company_details().currency.as_str().to_string();
    let mut events = ws.store().query(&EventFilter {
        company: Some(company.clone()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq.unwrap_or(0));
    let accounts = crate::accounts::load_accounts_catalog(ws)?;
    let mut failures = Vec::new();

    let inv = check_inventory(ws, company, &events, &accounts, &currency, cutoff);
    if !inv.passed {
        let first = inv.issues.first().map(String::as_str).unwrap_or(&inv.summary);
        failures.push(format!("{} (as of {cutoff}): {first}", inv.label));
    }
    let dep = check_deposits(ws, &events, &accounts, &currency, cutoff);
    if !dep.passed {
        let first = dep.issues.first().map(String::as_str).unwrap_or(&dep.summary);
        failures.push(format!("{} (as of {cutoff}): {first}", dep.label));
    }
    if let Ok(ar) = list_customer_invoices(ws, cutoff)
        && !ar.reconciles_to_gl
    {
        failures.push(format!(
            "Receivables (as of {cutoff}): open AR ({}) differs from GL 1200 ({})",
            fmt_money_grouped(ar.total_open_invoices),
            fmt_money_grouped(ar.gl_ar_balance)
        ));
    }
    if let Ok(ap) = list_vendor_bills(ws, cutoff)
        && !ap.reconciles_to_gl
    {
        failures.push(format!(
            "Payables (as of {cutoff}): open AP ({}) differs from GL 2100 ({})",
            fmt_money_grouped(ap.total_open_bills),
            fmt_money_grouped(ap.gl_ap_balance)
        ));
    }
    Ok(failures)
}

pub(crate) fn check_inventory_for_close(
    ws: &BooksWorkspace,
    cutoff: NaiveDate,
) -> ErpResult<VerificationCheck> {
    let company = ws.company();
    let currency = ws.company_details().currency.as_str().to_string();
    let mut events = ws.store().query(&EventFilter {
        company: Some(company.clone()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq.unwrap_or(0));
    let accounts = crate::accounts::load_accounts_catalog(ws)?;
    Ok(check_inventory(ws, company, &events, &accounts, &currency, cutoff))
}

fn check_inventory(
    ws: &BooksWorkspace,
    company: &CompanyCode,
    events: &[EventEnvelope],
    accounts: &BTreeMap<AccountCode, BooksAccount>,
    currency: &str,
    cutoff: NaiveDate,
) -> VerificationCheck {
    let scoped_events_owned: Vec<EventEnvelope>;
    let scoped_events: &[EventEnvelope] = if cutoff < NaiveDate::MAX {
        scoped_events_owned = events
            .iter()
            .filter(|ev| event_effective_date(ev) <= cutoff)
            .cloned()
            .collect();
        &scoped_events_owned
    } else {
        events
    };
    let ledger = match StockLedger::project_events(company, scoped_events) {
        Ok(ledger) => ledger,
        Err(err) => {
            return VerificationCheck {
                id: "inventory".to_string(),
                label: "Inventory & stock".to_string(),
                passed: false,
                summary: "Stock ledger replay failed".to_string(),
                count: 0,
                issues: vec![err.to_string()],
            };
        }
    };

    let mut count = 0usize;
    let mut issues = Vec::new();
    for pos in ledger.positions() {
        count += 1;
        if pos.on_hand < Decimal::ZERO || pos.reserved < Decimal::ZERO {
            issues.push(format!(
                "Negative stock balance on '{}': on_hand={}, reserved={}",
                pos.key.part_id, pos.on_hand, pos.reserved
            ));
        } else if let Err(err) = pos.verified_available() {
            issues.push(err.to_string());
        }
        for layer in &pos.layers {
            if layer.remaining_qty < Decimal::ZERO || layer.remaining_value < Decimal::ZERO {
                issues.push(format!(
                    "Negative FIFO layer '{}' on '{}': qty={}, value={}",
                    layer.layer_id, pos.key.part_id, layer.remaining_qty, layer.remaining_value
                ));
            } else if layer.remaining_qty.is_zero() && !layer.remaining_value.is_zero() {
                issues.push(format!(
                    "Zero-quantity FIFO layer '{}' on '{}' still holds value {}",
                    layer.layer_id,
                    pos.key.part_id,
                    fmt_money_grouped(layer.remaining_value)
                ));
            }
        }
    }

    let recon = ledger.reconcile();
    let is_std_inv_code = |code: &str| {
        matches!(
            code,
            accounts::INVENTORY_RAW
                | accounts::INVENTORY_WIP
                | accounts::INVENTORY_AT_SUBCONTRACTOR
                | accounts::INVENTORY_FG
                | accounts::INVENTORY_Q_STOCK
                | accounts::INVENTORY_QUARANTINE
                | accounts::INTERCOMPANY_IN_TRANSIT
        )
    };
    let mut remapped_non_inv_std = false;
    let mut custom_inv_codes = Vec::new();
    for (code, acct) in accounts {
        if is_std_inv_code(code.as_str()) && !acct.role.is_inventory_like() {
            remapped_non_inv_std = true;
        } else if !is_std_inv_code(code.as_str()) && acct.role.is_inventory_like() {
            custom_inv_codes.push(code.as_str().to_string());
        }
    }

    if !remapped_non_inv_std && custom_inv_codes.is_empty() {
        if !recon.is_reconciled {
            issues.push(format!(
                "Inventory subledger ({}) differs from GL ({}) by {}",
                fmt_money_grouped(recon.subledger_total_value),
                fmt_money_grouped(recon.gl_inventory_total),
                fmt_money_grouped(recon.difference)
            ));
        }
    } else if let Ok(engine) = build_finance_engine(ws)
        && let Ok(tb) = engine.trial_balance(ws.store(), company, cutoff)
    {
        let mut gl_inv_total = Decimal::ZERO;
        let mut active_codes = Vec::new();
        for std_code in [
            accounts::INVENTORY_RAW,
            accounts::INVENTORY_WIP,
            accounts::INVENTORY_AT_SUBCONTRACTOR,
            accounts::INVENTORY_FG,
            accounts::INVENTORY_Q_STOCK,
            accounts::INVENTORY_QUARANTINE,
            accounts::INTERCOMPANY_IN_TRANSIT,
        ] {
            let treated_as_inv = match accounts.get(&AccountCode::new(std_code)) {
                Some(a) => a.role.is_inventory_like(),
                None => true,
            };
            if treated_as_inv {
                let bal = tb.account_debit_minus_credit(std_code);
                if !bal.is_zero() {
                    gl_inv_total += bal;
                    active_codes.push(std_code.to_string());
                }
            }
        }
        for code in &custom_inv_codes {
            let bal = tb.account_debit_minus_credit(code);
            if !bal.is_zero() {
                gl_inv_total += bal;
                active_codes.push(code.clone());
            }
        }
        let diff = recon.subledger_total_value - gl_inv_total;
        if !diff.is_zero() {
            let label = if active_codes.is_empty() {
                "GL inventory".to_string()
            } else {
                format!("mapped GL inventory accounts [{}]", active_codes.join(", "))
            };
            issues.push(format!(
                "Inventory subledger ({}) differs from {label} ({}) by {}",
                fmt_money_grouped(recon.subledger_total_value),
                fmt_money_grouped(gl_inv_total),
                fmt_money_grouped(diff)
            ));
        }
    } else if !recon.is_reconciled {
        issues.push(format!(
            "Inventory subledger ({}) differs from GL ({}) by {}",
            fmt_money_grouped(recon.subledger_total_value),
            fmt_money_grouped(recon.gl_inventory_total),
            fmt_money_grouped(recon.difference)
        ));
    }

    // Reconcile work-order job WIP (issued quantities, material cost, FG receipts, labor/overhead,
    // outside processing, scrap, and variance settlement) against stock movements and GL 1310.
    let mut ops = bomcad_ops::OpsEngine::new("verify");
    if let Err(err) = ops.replay_orders_from_store_as_of(ws.store(), Some(company), cutoff)
    {
        issues.push(format!("Work-order replay failed: {err}"));
    } else if cutoff == NaiveDate::MAX && !ops.work_orders().is_empty() {
        let reversed_ids: BTreeSet<EventId> = events.iter().filter_map(|e| e.reverses).collect();
        let mut stock_issue_qty: BTreeMap<(String, PartId), Decimal> = BTreeMap::new();
        let mut stock_issue_unit_match: BTreeMap<(String, PartId), bool> = BTreeMap::new();
        let mut stock_issue_reserved_val: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut stock_issue_adhoc_val = Decimal::ZERO;
        let mut stock_fg_val: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut has_wo_stock_movements = false;

        for ev in events {
            if !ev.event_type.starts_with("stock.")
                || ev.reverses.is_some()
                || reversed_ids.contains(&ev.id)
            {
                continue;
            }
            let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone())
            else {
                continue;
            };
            let Some(ref oid) = payload.order_id else {
                continue;
            };
            match payload.movement_type {
                MovementType::GoodsIssueToOrder => {
                    has_wo_stock_movements = true;
                    let wo_opt = ops.work_order(&bomcad_ops::WorkOrderId::new(oid));
                    if let Some(wo) = wo_opt {
                        if let Some(res) =
                            wo.reservations.iter().find(|r| r.part_id == payload.part_id)
                        {
                            *stock_issue_qty
                                .entry((oid.clone(), payload.part_id.clone()))
                                .or_insert(Decimal::ZERO) += payload.tx_qty.value;
                            let u_match = stock_issue_unit_match
                                .entry((oid.clone(), payload.part_id.clone()))
                                .or_insert(true);
                            if payload.tx_qty.unit != res.required_qty.unit {
                                *u_match = false;
                            }
                            *stock_issue_reserved_val
                                .entry(oid.clone())
                                .or_insert(Decimal::ZERO) += payload.wip_delta;
                        } else {
                            stock_issue_adhoc_val += payload.wip_delta;
                        }
                    } else {
                        stock_issue_adhoc_val += payload.wip_delta;
                    }
                }
                MovementType::GoodsReceiptFromOrder => {
                    has_wo_stock_movements = true;
                    *stock_fg_val.entry(oid.clone()).or_insert(Decimal::ZERO) +=
                        payload.total_value;
                }
                _ => {}
            }
        }

        let mut gl_wip_1310 = Decimal::ZERO;
        let mut has_gl_wip_postings = false;
        for ev in events {
            if ev.event_type != "journal.posted" {
                continue;
            }
            if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload.clone()) {
                for line in &je.lines {
                    if line.account.as_str() == accounts::INVENTORY_WIP {
                        has_gl_wip_postings = true;
                        gl_wip_1310 += line.functional_debit - line.functional_credit;
                    }
                }
            }
        }

        let cent = Decimal::new(1, 2);
        let mut total_wo_wip = Decimal::ZERO;
        for (wo_id, order) in ops.work_orders() {
            let oid = wo_id.as_str().to_string();
            let sub_wip = (ops.wip_at_subcontractor_balance(wo_id) * order.fx_rate).round_dp(2);
            let order_1310_wip = order.wip_functional_balance - sub_wip;
            total_wo_wip += order_1310_wip;
            if matches!(
                order.status,
                bomcad_ops::WorkOrderStatus::Completed | bomcad_ops::WorkOrderStatus::Closed
            ) && order.wip_functional_balance.abs() > cent
            {
                issues.push(format!(
                    "Completed work order '{oid}' still carries unsettled WIP ({})",
                    fmt_money_grouped(order.wip_functional_balance)
                ));
            }
            let ledger_wo_wip = ledger.wip_balance_for_order(&oid).round_dp(2);
            if (ledger_wo_wip - order_1310_wip.round_dp(2)).abs() > cent {
                issues.push(format!(
                    "Work order '{oid}' stock WIP ({}) differs from job WIP ({})",
                    fmt_money_grouped(ledger_wo_wip),
                    fmt_money_grouped(order_1310_wip)
                ));
            }

            if let Some(&stock_val) = stock_issue_reserved_val.get(&oid) {
                for res in &order.reservations {
                    let key = (oid.clone(), res.part_id.clone());
                    if let Some(&issued_stock_qty) = stock_issue_qty.get(&key)
                        && stock_issue_unit_match.get(&key).copied().unwrap_or(false)
                        && issued_stock_qty != res.issued_qty
                    {
                        issues.push(format!(
                            "Work order '{oid}' part '{}' stock issues ({issued_stock_qty}) differ from recorded job kitted qty ({})",
                            res.part_id, res.issued_qty
                        ));
                    }
                }
                let expected_mat_wip = (order.wip_material_cost * order.fx_rate).round_dp(2);
                if (stock_val.round_dp(2) - expected_mat_wip).abs() > cent {
                    issues.push(format!(
                        "Work order '{oid}' stock material WIP ({}) differs from recorded job material WIP ({})",
                        fmt_money_grouped(stock_val),
                        fmt_money_grouped(expected_mat_wip)
                    ));
                }
            }

            if let Some(&fg_val) = stock_fg_val.get(&oid) {
                let expected_fg = (order.wip_completed_fg_cost * order.fx_rate).round_dp(2);
                if (fg_val.round_dp(2) - expected_fg).abs() > cent {
                    issues.push(format!(
                        "Work order '{oid}' finished-goods stock receipts ({}) differ from recorded job completed cost ({})",
                        fmt_money_grouped(fg_val),
                        fmt_money_grouped(expected_fg)
                    ));
                }
            }
            let mut op_totals: BTreeMap<u32, Decimal> = BTreeMap::new();
            for c in &order.confirmations {
                *op_totals.entry(c.seq).or_insert(Decimal::ZERO) += c.good_qty + c.scrap_qty;
            }
            for (op_seq, total_qty) in op_totals {
                if total_qty > order.planned_qty.value {
                    issues.push(format!(
                        "Work order '{oid}' op {op_seq} confirmed quantity ({total_qty}) exceeds planned quantity ({})",
                        order.planned_qty.value
                    ));
                }
            }
        }

        if has_wo_stock_movements || has_gl_wip_postings {
            let expected_gl_wip = (total_wo_wip + stock_issue_adhoc_val).round_dp(2);
            let actual_gl_wip = gl_wip_1310.round_dp(2);
            if (actual_gl_wip - expected_gl_wip).abs() > cent {
                issues.push(format!(
                    "GL WIP (1310) balance ({}) differs from replayed work-order WIP total ({}) by {}",
                    fmt_money_grouped(actual_gl_wip),
                    fmt_money_grouped(expected_gl_wip),
                    fmt_money_grouped(actual_gl_wip - expected_gl_wip)
                ));
            }
        }
    }

    let passed = issues.is_empty();
    let summary = if !passed {
        format!("{} inventory valuation, WIP, or reservation issue(s) found", issues.len())
    } else if count == 0 && recon.subledger_total_value.is_zero() {
        "No inventory positions recorded".to_string()
    } else {
        format!(
            "{count} position(s) verified; subledger matches GL at {} {currency}",
            fmt_money_grouped(recon.subledger_total_value)
        )
    };

    VerificationCheck {
        id: "inventory".to_string(),
        label: "Inventory & stock".to_string(),
        passed,
        summary,
        count,
        issues,
    }
}

pub(crate) fn check_deposits_for_close(
    ws: &BooksWorkspace,
    cutoff: NaiveDate,
) -> VerificationCheck {
    let currency = ws.company_details().currency.as_str().to_string();
    let events = match ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_customer_deposit".to_string()),
        ..Default::default()
    }) {
        Ok(e) => e,
        Err(err) => {
            return VerificationCheck {
                id: "deposits".to_string(),
                label: "Customer deposits".to_string(),
                passed: false,
                summary: "Failed to load customer deposit events".to_string(),
                count: 0,
                issues: vec![err.to_string()],
            };
        }
    };
    let accounts = match crate::accounts::load_accounts_catalog(ws) {
        Ok(a) => a,
        Err(err) => {
            return VerificationCheck {
                id: "deposits".to_string(),
                label: "Customer deposits".to_string(),
                passed: false,
                summary: "Failed to load chart of accounts".to_string(),
                count: 0,
                issues: vec![err.to_string()],
            };
        }
    };
    check_deposits(ws, &events, &accounts, &currency, cutoff)
}

fn check_deposits(
    ws: &BooksWorkspace,
    events: &[EventEnvelope],
    accounts: &BTreeMap<AccountCode, BooksAccount>,
    currency: &str,
    as_of: NaiveDate,
) -> VerificationCheck {
    let mut issues = Vec::new();
    for ev in events {
        if ev.event_type == "books.customer_deposit_recognized"
            && let Err(err) =
                serde_json::from_value::<CustomerDepositRecognitionRecord>(ev.payload.clone())
        {
            issues.push(format!(
                "Unreadable deposit recognition on '{}' (seq #{}): {err}",
                ev.aggregate_id,
                ev.seq.unwrap_or(0)
            ));
        }
    }

    match list_customer_deposits_as_of(ws, as_of) {
        Ok(deposits) => {
            let mut remaining_total = Decimal::ZERO;
            let mut remaining_by_acct: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
            let mut accounts_to_check: BTreeSet<AccountCode> = BTreeSet::new();
            let default_dep_code = AccountCode::from(bomcad_erp_core::accounts::DEFERRED_REVENUE);
            let default_dep_repurposed = accounts.get(&default_dep_code).is_some_and(|acct| {
                let lower = acct.name.to_ascii_lowercase();
                (acct.role != AccountRole::DeferredRevenue && acct.role != AccountRole::Other)
                    || lower.contains("loan")
                    || lower.contains("note payable")
                    || lower.contains("mortgage")
                    || lower.contains("line of credit")
            });
            if !default_dep_repurposed {
                accounts_to_check.insert(default_dep_code);
            }
            for (code, acct) in accounts {
                let lower_name = acct.name.to_ascii_lowercase();
                let is_named_dep = acct.account_type == bomcad_erp_core::AccountType::Liability
                    && (lower_name.contains("customer deposit")
                        || lower_name.contains("deferred revenue")
                        || lower_name.contains("unearned revenue")
                        || lower_name.contains("customer advance"));
                if acct.role == AccountRole::DeferredRevenue || is_named_dep {
                    accounts_to_check.insert(code.clone());
                }
            }
            for dep in &deposits {
                if dep.original_amount < Decimal::ZERO
                    || dep.recognized_amount < Decimal::ZERO
                    || dep.remaining_amount < Decimal::ZERO
                {
                    issues.push(format!(
                        "Deposit '{}' has a negative balance (original {}, recognized {}, remaining {})",
                        dep.deposit_id,
                        fmt_money_grouped(dep.original_amount),
                        fmt_money_grouped(dep.recognized_amount),
                        fmt_money_grouped(dep.remaining_amount)
                    ));
                }
                if dep.recognized_amount + dep.remaining_amount != dep.original_amount {
                    issues.push(format!(
                        "Deposit '{}' recognized ({}) + remaining ({}) does not equal original ({})",
                        dep.deposit_id,
                        fmt_money_grouped(dep.recognized_amount),
                        fmt_money_grouped(dep.remaining_amount),
                        fmt_money_grouped(dep.original_amount)
                    ));
                }
                remaining_total += dep.remaining_amount;
                accounts_to_check.insert(dep.deferred_revenue_account.clone());
                *remaining_by_acct
                    .entry(dep.deferred_revenue_account.clone())
                    .or_insert(Decimal::ZERO) += dep.remaining_amount;
            }
            if let Ok(engine) = build_finance_engine(ws)
                && let Ok(tb) = engine.trial_balance(ws.store(), ws.company(), as_of)
            {
                for acct_code in accounts_to_check {
                    let sub_remaining = remaining_by_acct
                        .get(&acct_code)
                        .copied()
                        .unwrap_or(Decimal::ZERO);
                    let gl_deferred = -tb.account_debit_minus_credit(acct_code.as_str());
                    if gl_deferred != sub_remaining {
                        let acct_label = accounts
                            .get(&acct_code)
                            .map(|a| a.name.as_str())
                            .unwrap_or("Deferred Revenue");
                        issues.push(format!(
                            "Customer deposit subledger on {} ({} {currency}) differs from GL {} {} ({} {currency}) by {} {currency}",
                            acct_code.as_str(),
                            fmt_money_grouped(sub_remaining),
                            acct_code.as_str(),
                            acct_label,
                            fmt_money_grouped(gl_deferred),
                            fmt_money_grouped(sub_remaining - gl_deferred)
                        ));
                    }
                }
            }
            let passed = issues.is_empty();
            let count = deposits.len();
            let summary = if !passed {
                format!("{} customer deposit issue(s) found", issues.len())
            } else if count == 0 {
                "No customer deposits recorded".to_string()
            } else {
                format!(
                    "{count} deposit(s) verified; {} {currency} unearned remaining",
                    fmt_money_grouped(remaining_total)
                )
            };
            VerificationCheck {
                id: "deposits".to_string(),
                label: "Customer deposits".to_string(),
                passed,
                summary,
                count,
                issues,
            }
        }
        Err(err) => {
            issues.push(err.to_string());
            VerificationCheck {
                id: "deposits".to_string(),
                label: "Customer deposits".to_string(),
                passed: false,
                summary: "Customer deposit replay failed".to_string(),
                count: 0,
                issues,
            }
        }
    }
}

pub(crate) fn check_subledgers_for_close(ws: &BooksWorkspace) -> VerificationCheck {
    let currency = ws.company_details().currency.as_str().to_string();
    check_subledgers(ws, &currency)
}

fn check_subledgers(ws: &BooksWorkspace, currency: &str) -> VerificationCheck {
    let mut issues = Vec::new();
    let mut count = 0usize;
    let mut open_ap = Decimal::ZERO;
    let mut open_ar = Decimal::ZERO;

    match list_vendor_bills(ws, NaiveDate::MAX) {
        Ok(report) => {
            count += report.bills.len();
            open_ap = report.total_open_bills;
            if !report.reconciles_to_gl {
                issues.push(format!(
                    "Open payables ({}) differ from GL 2100 ({})",
                    fmt_money_grouped(report.total_open_bills),
                    fmt_money_grouped(report.gl_ap_balance)
                ));
            }
        }
        Err(err) => {
            issues.push(format!("Payables subledger replay failed: {err}"));
        }
    }

    match list_customer_invoices(ws, NaiveDate::MAX) {
        Ok(report) => {
            count += report.invoices.len();
            open_ar = report.total_open_invoices;
            if !report.reconciles_to_gl {
                issues.push(format!(
                    "Open receivables ({}) differ from GL 1200 ({})",
                    fmt_money_grouped(report.total_open_invoices),
                    fmt_money_grouped(report.gl_ar_balance)
                ));
            }
        }
        Err(err) => {
            issues.push(format!("Receivables subledger replay failed: {err}"));
        }
    }

    match bomcad_procure::received_goods(ws.store(), ws.company()) {
        Ok(receipts) if !receipts.is_empty() => {
            if let Ok(bills_report) = list_vendor_bills(ws, NaiveDate::MAX) {
                let cent = Decimal::new(1, 2);
                for rec in &receipts {
                    let mut billed_fn = Decimal::ZERO;
                    for bill in bills_report
                        .bills
                        .iter()
                        .filter(|b| b.receipt_id.as_deref() == Some(rec.receipt.gr_id.as_str()))
                    {
                        if let Ok(Some(posted)) =
                            crate::accounts::find_existing_journal(ws, &bill.journal_entry_id)
                        {
                            for line in &posted.entry.lines {
                                if line.account.as_str() == accounts::GR_IR_CLEARING {
                                    billed_fn += line.functional_debit - line.functional_credit;
                                }
                            }
                        }
                    }
                    if billed_fn > rec.clearing + cent {
                        issues.push(format!(
                            "Goods receipt '{}' is over-cleared in GR/IR (2110): billed clearing {} exceeds receipt accrual {} by {}",
                            rec.receipt.gr_id,
                            fmt_money_grouped(billed_fn),
                            fmt_money_grouped(rec.clearing),
                            fmt_money_grouped(billed_fn - rec.clearing)
                        ));
                    }
                }
            }
            if let Ok(engine) = build_finance_engine(ws)
                && let Ok(tb) = engine.trial_balance(ws.store(), ws.company(), NaiveDate::MAX)
            {
                let gl_grir_credit = -tb.account_debit_minus_credit(accounts::GR_IR_CLEARING);
                if gl_grir_credit < -Decimal::new(1, 2) {
                    issues.push(format!(
                        "GR/IR clearing (2110) has a negative liability balance ({} {currency}); check over-cleared or mismatched goods receipts",
                        fmt_money_grouped(gl_grir_credit)
                    ));
                }
            }
        }
        Ok(_) => {}
        Err(err) => {
            issues.push(format!("Goods receipt GR/IR replay failed: {err}"));
        }
    }
    if let Ok(fa_issues) = crate::assets_loans::verify_depreciation_register_parity(ws) {
        issues.extend(fa_issues);
    }

    match crate::checks::list_checks(ws) {
        Ok(checks) => {
            let mut checks_by_je: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for chk in checks {
                if chk.status == crate::checks::CheckStatus::Voided
                    || chk.journal_entry_id.trim().is_empty()
                {
                    continue;
                }
                checks_by_je
                    .entry(chk.journal_entry_id.clone())
                    .or_default()
                    .push(format!("{} (#{})", chk.check_id, chk.check_number));
            }
            for (je_id, dupes) in checks_by_je {
                if dupes.len() > 1 {
                    issues.push(format!(
                        "Duplicate active checks ({}) reference the same journal entry '{je_id}'",
                        dupes.join(", ")
                    ));
                }
            }
        }
        Err(err) => {
            issues.push(format!("Check register replay failed: {err}"));
        }
    }

    let passed = issues.is_empty();
    let summary = if !passed {
        format!("{} payables or receivables tie-out issue(s) found", issues.len())
    } else if count == 0 {
        "Payables and receivables match the general ledger (no open documents)".to_string()
    } else {
        format!(
            "AR {} and AP {} {currency} tie out to the general ledger",
            fmt_money_grouped(open_ar),
            fmt_money_grouped(open_ap)
        )
    };

    VerificationCheck {
        id: "subledgers".to_string(),
        label: "Payables & receivables".to_string(),
        passed,
        summary,
        count,
        issues,
    }
}

struct DigestInput<'a> {
    company_code: &'a str,
    currency: &'a str,
    event_count: u64,
    latest_seq: u64,
    chain_head: &'a str,
    closed_periods: &'a [String],
    accounts: &'a BTreeMap<AccountCode, crate::accounts::BooksAccount>,
    events: &'a [EventEnvelope],
    checkpoints: &'a [StoredCheckpointRow],
    checks: &'a [VerificationCheck],
    attachments: &'a [(String, String)],
}

fn collect_attachment_ids_from_json(value: &serde_json::Value, out: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                if (k == "attachment_id" || k == "source_attachment_id")
                    && let Some(id) = v.as_str().map(str::trim).filter(|s| !s.is_empty())
                {
                    out.insert(id.to_string());
                } else {
                    collect_attachment_ids_from_json(v, out);
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_attachment_ids_from_json(item, out);
            }
        }
        _ => {}
    }
}

fn check_attachments(
    ws: &BooksWorkspace,
    events: &[EventEnvelope],
) -> (VerificationCheck, Vec<(String, String)>) {
    let mut referenced = BTreeSet::new();
    for ev in events {
        collect_attachment_ids_from_json(&ev.payload, &mut referenced);
    }
    if referenced.is_empty() {
        return (
            VerificationCheck {
                id: "attachments".to_string(),
                label: "Source attachments".to_string(),
                passed: true,
                summary: "No source attachments referenced".to_string(),
                count: 0,
                issues: Vec::new(),
            },
            Vec::new(),
        );
    }
    let mut issues = Vec::new();
    let mut verified = Vec::new();
    for att_id in &referenced {
        match ws.read_attachment(att_id) {
            Ok((meta, _bytes)) => {
                verified.push((meta.attachment_id, meta.sha256));
            }
            Err(err) => {
                issues.push(format!(
                    "Attachment '{att_id}' referenced by ledger failed verification: {err}"
                ));
            }
        }
    }
    let passed = issues.is_empty();
    let count = referenced.len();
    let summary = if passed {
        format!("{count} source attachment(s) present and SHA-256 verified")
    } else {
        format!("{} of {count} source attachment(s) missing or tampered", issues.len())
    };
    (
        VerificationCheck {
            id: "attachments".to_string(),
            label: "Source attachments".to_string(),
            passed,
            summary,
            count,
            issues,
        },
        verified,
    )
}

fn compute_audit_digest(input: &DigestInput<'_>) -> String {
    let mut hasher = Sha256::new();
    let feed = |h: &mut Sha256, label: &str, bytes: &[u8]| {
        h.update(label.as_bytes());
        h.update(b":");
        h.update((bytes.len() as u64).to_be_bytes());
        h.update(bytes);
        h.update(b"\n");
    };

    feed(&mut hasher, "company", input.company_code.as_bytes());
    feed(&mut hasher, "currency", input.currency.as_bytes());
    feed(&mut hasher, "event_count", &input.event_count.to_be_bytes());
    feed(&mut hasher, "latest_seq", &input.latest_seq.to_be_bytes());
    feed(&mut hasher, "chain_head", input.chain_head.as_bytes());
    for period in input.closed_periods {
        feed(&mut hasher, "closed_period", period.as_bytes());
    }
    for (code, acct) in input.accounts {
        feed(&mut hasher, "acct_code", code.as_str().as_bytes());
        feed(&mut hasher, "acct_name", acct.name.as_bytes());
        feed(
            &mut hasher,
            "acct_type",
            format!("{:?}", acct.account_type).as_bytes(),
        );
        feed(&mut hasher, "acct_role", format!("{:?}", acct.role).as_bytes());
        feed(&mut hasher, "acct_active", &[u8::from(acct.active)]);
        feed(
            &mut hasher,
            "acct_parent",
            acct.parent_code.as_ref().map_or("", AccountCode::as_str).as_bytes(),
        );
        feed(
            &mut hasher,
            "acct_tax_line",
            acct.tax_line_hint.as_deref().unwrap_or("").as_bytes(),
        );
    }
    for ev in input.events {
        let seq = ev.seq.unwrap_or(0);
        feed(&mut hasher, "ev_seq", &seq.to_be_bytes());
        feed(&mut hasher, "ev_id", ev.id.to_string().as_bytes());
        feed(&mut hasher, "ev_actor", ev.actor_id.as_bytes());
        feed(&mut hasher, "ev_writer", ev.writer_id.as_bytes());
        feed(
            &mut hasher,
            "ev_occurred_at",
            ev.occurred_at.to_rfc3339().as_bytes(),
        );
        feed(&mut hasher, "ev_type", ev.event_type.as_bytes());
        feed(&mut hasher, "ev_agg", ev.aggregate_id.as_bytes());
        if let Ok(payload_bytes) = serde_json::to_vec(&ev.payload) {
            feed(&mut hasher, "ev_payload", &payload_bytes);
        }
    }
    for cp in input.checkpoints {
        let key = format!("{:04}-{:02}", cp.period_year, cp.period_num);
        feed(&mut hasher, "cp_period", key.as_bytes());
        feed(&mut hasher, "cp_hash", cp.state_hash.as_bytes());
    }
    for check in input.checks {
        feed(&mut hasher, "check_id", check.id.as_bytes());
        feed(&mut hasher, "check_ok", &[u8::from(check.passed)]);
        feed(&mut hasher, "check_count", &(check.count as u64).to_be_bytes());
        feed(&mut hasher, "check_summary", check.summary.as_bytes());
        for issue in &check.issues {
            feed(&mut hasher, "check_issue", issue.as_bytes());
        }
    }
    for (att_id, att_sha) in input.attachments {
        feed(&mut hasher, "att_id", att_id.as_bytes());
        feed(&mut hasher, "att_sha256", att_sha.as_bytes());
    }

    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Currency, FiscalPeriod, JournalEntry, JournalLine};
    use chrono::NaiveDate;

    use crate::accounts::{OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances};
    use crate::builds_sales::{
        RecordCustomerDepositRequest, RecognizeCustomerDepositRequest, record_customer_deposit,
        recognize_customer_deposit,
    };
    use crate::reports::{CloseMonthRequest, close_month};
    use crate::types::ActionSignOff;
    use crate::workspace::testing;

    fn owner() -> ActionSignOff {
        ActionSignOff {
            confirmed: true,
            actor_id: Some("owner".into()),
            display_name: Some("Shop Owner".into()),
            role: Some("Owner".into()),
        }
    }

    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn clean_workspace_passes_with_deterministic_audit_digest() {
        let dir = tempfile::tempdir().unwrap();
        let ws = testing::books(dir.path(), testing::company("SHOP", "Maple Bike Shop")).unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-1".into(),
                date: d(2026, 1, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: Decimal::new(250000, 2),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: Decimal::new(250000, 2),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        record_customer_deposit(
            &ws,
            RecordCustomerDepositRequest {
                deposit_id: "DEP-1".into(),
                date: d(2026, 1, 10),
                customer_id: "CUST-1".into(),
                customer_name: "Ada".into(),
                amount: Decimal::new(50000, 2),
                deposit_account: "1100".into(),
                deferred_revenue_account: Some("2400".into()),
                target_revenue_account: Some("4000".into()),
                reference_order_id: None,
                description: "Custom build deposit".into(),
                dimensions: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        recognize_customer_deposit(
            &ws,
            RecognizeCustomerDepositRequest {
                recognition_id: "REC-1".into(),
                deposit_id: "DEP-1".into(),
                date: d(2026, 1, 15),
                amount: Decimal::new(20000, 2),
                revenue_account: Some("4000".into()),
                apply_to_invoice_id: None,
                memo: "Milestone 1".into(),
                dimensions: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        close_month(
            &ws,
            CloseMonthRequest {
                year: 2026,
                month: 1,
                require_bank_reconciliation: false,
                sign_off: owner(),
            },
        )
        .unwrap();

        let first = verify_workspace(&ws).unwrap();
        let second = verify_workspace(&ws).unwrap();

        assert!(first.passed, "expected clean workspace to pass: {first:#?}");
        assert_eq!(first.company_code, "SHOP");
        assert_eq!(first.company_name, "Maple Bike Shop");
        assert_eq!(first.closed_periods, vec!["2026-01"]);
        assert_eq!(first.checks.len(), 8);
        assert!(first.checks.iter().all(|c| c.passed));
        assert_eq!(first.audit_digest_sha256.len(), 64);
        assert_eq!(first.audit_digest_sha256, second.audit_digest_sha256);
    }

    #[test]
    fn detects_tampered_checkpoint_hash_and_unbalanced_raw_journal() {
        let dir = tempfile::tempdir().unwrap();
        let ws = testing::books(dir.path(), testing::company("SHOP", "Maple Bike Shop")).unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-1".into(),
                date: d(2026, 1, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: Decimal::new(100000, 2),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: Decimal::new(100000, 2),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        close_month(
            &ws,
            CloseMonthRequest {
                year: 2026,
                month: 1,
                require_bank_reconciliation: false,
                sign_off: owner(),
            },
        )
        .unwrap();

        // Tamper directly with the SQLite database bypassing EventStore invariants.
        let bad_entry = JournalEntry {
            id: "JE-TAMPER".into(),
            company: CompanyCode::new("SHOP"),
            posting_date: d(2026, 1, 20),
            document_date: d(2026, 1, 20),
            period: FiscalPeriod::new(2026, 1).unwrap(),
            reference: "TAMPER".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: "attacker".into(),
            lines: vec![JournalLine::debit(
                "1100",
                Decimal::new(5000, 2),
                Currency::USD,
                "Raw SQLite tamper",
            )],
        };
        let bad_json = serde_json::to_string(&bad_entry).unwrap();

        ws.store()
            .with_writer_tx(|tx| {
                tx.execute(
                    "UPDATE checkpoints SET state_hash = 'deadbeef' WHERE company = 'SHOP'",
                    [],
                )?;
                tx.execute(
                    "INSERT INTO events (
                        event_id, schema_version, occurred_at, recorded_at, company, plant,
                        actor_id, writer_id, aggregate_type, aggregate_id, correlation_id,
                        causation_id, reverses, git_commit, event_type, payload_json
                    ) VALUES (
                        ?1, 1, '2026-01-20T00:00:00Z', '2026-01-20T00:00:00Z', 'SHOP', NULL,
                        'attacker', 'raw', 'journal', 'JE-TAMPER', NULL, NULL, NULL, NULL,
                        'journal.posted', ?2
                    )",
                    params![uuid::Uuid::now_v7().to_string(), bad_json],
                )?;
                Ok(())
            })
            .unwrap();

        let report = verify_workspace(&ws).unwrap();
        assert!(!report.passed);

        let journals = report.checks.iter().find(|c| c.id == "journals").unwrap();
        assert!(!journals.passed);
        assert!(journals.issues.iter().any(|m| m.contains("JE-TAMPER")));

        let tb = report.checks.iter().find(|c| c.id == "trial_balance").unwrap();
        assert!(!tb.passed);

        let periods = report
            .checks
            .iter()
            .find(|c| c.id == "closed_periods")
            .unwrap();
        assert!(!periods.passed);
        assert!(periods.issues.iter().any(|m| m.contains("checkpoint hash mismatch")));
        assert!(periods.issues.iter().any(|m| m.contains("recorded into closed period 2026-01")));
    }

    #[test]
    fn detects_raw_overspent_deposit_in_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let ws = testing::books(dir.path(), testing::company("SHOP", "Maple Bike Shop")).unwrap();

        record_customer_deposit(
            &ws,
            RecordCustomerDepositRequest {
                deposit_id: "DEP-OVER".into(),
                date: d(2026, 2, 1),
                customer_id: "CUST-1".into(),
                customer_name: "Ada".into(),
                amount: Decimal::new(10000, 2),
                deposit_account: "1100".into(),
                deferred_revenue_account: Some("2400".into()),
                target_revenue_account: Some("4000".into()),
                reference_order_id: None,
                description: "Deposit".into(),
                dimensions: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let bad_rec = CustomerDepositRecognitionRecord {
            recognition_id: "REC-BAD".into(),
            deposit_id: "DEP-OVER".into(),
            date: d(2026, 2, 2),
            amount: Decimal::new(15000, 2),
            offset_account: bomcad_erp_core::AccountCode::from("4000"),
            applied_invoice_id: None,
            memo: "Tampered overspend".into(),
            journal_entry_id: "JE-DEP-BAD".into(),
        };
        let bad_rec_json = serde_json::to_string(&bad_rec).unwrap();
        ws.store()
            .with_writer_tx(|tx| {
                tx.execute(
                    "INSERT INTO events (
                        event_id, schema_version, occurred_at, recorded_at, company, plant,
                        actor_id, writer_id, aggregate_type, aggregate_id, correlation_id,
                        causation_id, reverses, git_commit, event_type, payload_json
                    ) VALUES (
                        ?1, 1, '2026-02-02T00:00:00Z', '2026-02-02T00:00:00Z', 'SHOP', NULL,
                        'attacker', 'raw', 'books_customer_deposit', 'DEP-OVER', NULL, NULL,
                        NULL, NULL, 'books.customer_deposit_recognized', ?2
                    )",
                    params![uuid::Uuid::now_v7().to_string(), bad_rec_json],
                )?;
                Ok(())
            })
            .unwrap();

        let report = verify_workspace(&ws).unwrap();
        assert!(!report.passed);
        let dep = report.checks.iter().find(|c| c.id == "deposits").unwrap();
        assert!(!dep.passed);
        assert!(dep.issues.iter().any(|m| m.contains("exceed original deposit")));
    }

    #[test]
    fn detects_balanced_open_period_payload_tamper_via_event_hash_chain() {
        let dir = tempfile::tempdir().unwrap();
        let ws = testing::books(dir.path(), testing::company("SHOP", "Maple Bike Shop")).unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-1".into(),
                date: d(2026, 3, 1),
                memo: "Original opening memo".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: Decimal::new(50000, 2),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: Decimal::new(50000, 2),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        assert!(verify_workspace(&ws).unwrap().passed);

        // Alter only the memo text inside an open unclosed period so every balance still ties.
        ws.store()
            .with_writer_tx(|tx| {
                tx.execute(
                    "UPDATE events SET payload_json = REPLACE(payload_json, 'Original opening memo', 'Altered memo') WHERE event_type = 'journal.posted'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        let report = verify_workspace(&ws).unwrap();
        assert!(!report.passed);
        let chain = report.checks.iter().find(|c| c.id == "event_chain").unwrap();
        assert!(!chain.passed);
        assert!(chain.issues.iter().any(|m| m.contains("hash mismatch")));
    }

    #[test]
    fn detects_post_close_chart_reclassification_and_blocks_cpa_export() {
        let dir = tempfile::tempdir().unwrap();
        let ws = testing::books(dir.path(), testing::company("SHOP", "Maple Bike Shop")).unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-1".into(),
                date: d(2026, 1, 2),
                memo: "Seed cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: Decimal::new(500000, 2),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: Decimal::new(500000, 2),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        crate::reports::close_month(
            &ws,
            crate::reports::CloseMonthRequest {
                year: 2026,
                month: 1,
                require_bank_reconciliation: false,
                sign_off: owner(),
            },
        )
        .unwrap();

        let before = verify_workspace(&ws).unwrap();
        assert!(before.passed, "{before:?}");

        // Silently mutate account 6320 from Expense to Asset directly in SQLite after period close.
        ws.store()
            .with_writer_tx(|tx| {
                tx.execute(
                    "UPDATE master_accounts SET account_type = 'Asset' WHERE company = 'SHOP' AND code = '6320'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        let after = verify_workspace(&ws).unwrap();
        assert!(!after.passed, "post-close chart mutation must fail verify");
        assert_ne!(before.audit_digest_sha256, after.audit_digest_sha256);
        let periods = after.checks.iter().find(|c| c.id == "closed_periods").unwrap();
        assert!(!periods.passed);
        assert!(periods.issues.iter().any(|m| m.contains("chart classification drift")));

        let cpa_err = crate::export_zip::build_accountant_zip_bytes(
            &ws,
            d(2026, 1, 1),
            d(2026, 1, 31),
            "smb_general",
        );
        assert!(cpa_err.is_err(), "CPA export must refuse mutated closed chart");
    }
}
