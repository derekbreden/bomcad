//! Check register, sequential check numbering, multi-line splits, and void check reversals.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, DimensionTags, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FiscalPeriod, JournalEntry, JournalLine,
};

use crate::accounts::{
    AccountRole, build_finance_engine, find_existing_journal, load_accounts_catalog,
    require_active_account, small_biz_accounts,
};
use crate::banking::active_matched_journals_map;
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, fmt_money_2, round_ccy,
};
use crate::vault::BooksWorkspace;

/// Lifecycle status of a written check in the Check Register.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Issued,
    Cleared,
    Voided,
}

/// Single allocation line on a written check (supports Expense, Asset, Liability, Equity, and
/// analytical [`DimensionTags`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSplitLine {
    pub account_code: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    #[serde(default)]
    pub memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DimensionTags>,
}

fn default_checking_account() -> String {
    small_biz_accounts::CHECKING.to_string()
}

/// Request to write a check with optional auto-sequenced check numbering and multi-line splits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteCheckRequest {
    /// Optional explicit check ID (defaults to `CHK-<bank_account_code>-<check_number>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    /// Optional printed check number; auto-sequenced per bank account starting at `"1001"`
    /// (or `max_numeric_check_number + 1`) when omitted or blank.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number: Option<String>,
    /// Paying bank account code (defaults to `"1100"` Checking).
    #[serde(default = "default_checking_account")]
    pub bank_account_code: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee_vendor_id: Option<String>,
    pub payee_name: String,
    #[serde(default)]
    pub memo: String,
    pub lines: Vec<CheckSplitLine>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Request to void an issued check via an append-only balanced reversal journal entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoidCheckRequest {
    pub check_id: String,
    pub void_date: NaiveDate,
    pub reason: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Full Check Register record with live `Issued | Cleared | Voided` status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRecord {
    pub check_id: String,
    pub check_number: String,
    pub bank_account_code: AccountCode,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee_vendor_id: Option<String>,
    pub payee_name: String,
    pub memo: String,
    pub lines: Vec<CheckSplitLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_amount: Decimal,
    pub status: CheckStatus,
    pub journal_entry_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_statement_line_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub void_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub void_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub void_journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CheckWrittenPayload {
    check_id: String,
    check_number: String,
    bank_account_code: AccountCode,
    date: NaiveDate,
    payee_vendor_id: Option<String>,
    payee_name: String,
    memo: String,
    lines: Vec<CheckSplitLine>,
    #[serde(with = "rust_decimal::serde::str")]
    total_amount: Decimal,
    journal_entry_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CheckVoidedPayload {
    check_id: String,
    void_date: NaiveDate,
    reason: String,
    void_journal_entry_id: String,
}

/// Computes the next auto-sequenced check number for `bank_account_code`
/// (`max_existing_numeric + 1`, or `"1001"` for a fresh account).
pub fn next_check_number(ws: &BooksWorkspace, bank_account_code: &str) -> ErpResult<String> {
    let bank = AccountCode::from(bank_account_code.trim());
    let checks = list_checks(ws)?;
    let max_num = checks
        .iter()
        .filter(|c| c.bank_account_code == bank)
        .filter_map(|c| c.check_number.trim().parse::<u64>().ok())
        .max();
    Ok(max_num.map(|n| n + 1).unwrap_or(1001).to_string())
}

/// Writes a check, posting a balanced `Cr Bank / Dr Split Lines` journal entry and recording a
/// `books.check_written` event in one atomic commit. Auto-sequences `check_number` when omitted.
pub fn write_check(ws: &BooksWorkspace, req: WriteCheckRequest) -> ErpResult<CheckRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.checks.write")?;
    let payee_name = req.payee_name.trim();
    if payee_name.is_empty() {
        return Err(ErpError::Validation("payee_name must not be empty".into()));
    }
    if req.lines.is_empty() {
        return Err(ErpError::Validation(
            "check requires at least one split line".into(),
        ));
    }

    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, &req.bank_account_code)?;
    if !matches!(bank_acct.role, AccountRole::Bank) && bank_acct.account_type != AccountType::Asset {
        return Err(ErpError::Validation(format!(
            "check bank account '{}' ({}) must be a Bank/Asset account",
            bank_acct.code.as_str(),
            bank_acct.name
        )));
    }

    let existing_checks = list_checks(ws)?;
    let check_number = match req
        .check_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(explicit) => explicit.to_string(),
        None => {
            let max_num = existing_checks
                .iter()
                .filter(|c| c.bank_account_code == bank_acct.code)
                .filter_map(|c| c.check_number.trim().parse::<u64>().ok())
                .max();
            max_num.map(|n| n + 1).unwrap_or(1001).to_string()
        }
    };

    let check_id = req
        .check_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("CHK-{}-{}", bank_acct.code.as_str(), check_number));

    let ccy = ws.currency();
    let payee_vendor_id = req
        .payee_vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let check_memo = req.memo.trim().to_string();

    let mut normalized_lines = Vec::with_capacity(req.lines.len());
    let mut total_amount = Decimal::ZERO;
    let mut je_lines = Vec::with_capacity(req.lines.len() + 1);

    for (idx, line) in req.lines.iter().enumerate() {
        let acct = require_active_account(&catalog, &line.account_code)?;
        if acct.code == bank_acct.code {
            return Err(ErpError::Validation(format!(
                "check line {} cannot debit the same paying bank account '{}'",
                idx + 1,
                bank_acct.code.as_str()
            )));
        }
        let amt = round_ccy(line.amount, ccy);
        if amt <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "check line {} amount must be positive",
                idx + 1
            )));
        }
        total_amount += amt;
        let line_memo = if line.memo.trim().is_empty() {
            if check_memo.is_empty() {
                format!("Check #{check_number} to {payee_name} — {}", acct.name)
            } else {
                format!("Check #{check_number} to {payee_name} — {check_memo}")
            }
        } else {
            line.memo.trim().to_string()
        };
        let dims = line.dimensions.clone().filter(|d| !d.is_empty());
        let mut jl = JournalLine::debit(acct.code.clone(), amt, ccy, line_memo.clone());
        if let Some(ref d) = dims {
            jl = jl.with_dimensions(d.clone());
        }
        je_lines.push(jl);
        normalized_lines.push(CheckSplitLine {
            account_code: acct.code.as_str().to_string(),
            amount: amt,
            memo: line_memo,
            dimensions: dims,
        });
    }

    // Idempotency / duplicate check-number guard.
    if let Some(prev) = existing_checks.iter().find(|c| {
        c.check_id == check_id
            || (c.bank_account_code == bank_acct.code
                && c.check_number.eq_ignore_ascii_case(&check_number))
    }) {
        if prev.check_id == check_id
            && prev.bank_account_code == bank_acct.code
            && prev.check_number == check_number
            && prev.date == req.date
            && prev.payee_name == payee_name
            && prev.total_amount == total_amount
            && prev.lines == normalized_lines
        {
            return Ok(prev.clone());
        }
        return Err(ErpError::Validation(format!(
            "check '{}' (#{} on account '{}') already exists with different details",
            prev.check_id,
            prev.check_number,
            prev.bank_account_code.as_str()
        )));
    }

    let credit_memo = if check_memo.is_empty() {
        format!(
            "Check #{check_number} to {payee_name} ({})",
            fmt_money_2(total_amount)
        )
    } else {
        format!("Check #{check_number} to {payee_name} — {check_memo}")
    };
    je_lines.push(JournalLine::credit(
        bank_acct.code.clone(),
        total_amount,
        ccy,
        credit_memo,
    ));

    let je_id = format!("CHK-JE-{check_id}");
    let entry = JournalEntry {
        id: je_id.clone(),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("CHK-{check_number}"),
        source_event_id: None,
        reverses_entry_id: None,
        lines: je_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let payload = CheckWrittenPayload {
        check_id: check_id.clone(),
        check_number: check_number.clone(),
        bank_account_code: bank_acct.code.clone(),
        date: req.date,
        payee_vendor_id: payee_vendor_id.clone(),
        payee_name: payee_name.to_string(),
        memo: check_memo.clone(),
        lines: normalized_lines.clone(),
        total_amount,
        journal_entry_id: posted.entry.id.clone(),
    };
    let check_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_check",
        &check_id,
        "books.check_written",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.date));

    ws.store().append_expected_all(
        &[("journal", &je_id, 0), ("books_check", &check_id, 0)],
        &[je_ev, check_ev],
    )?;

    Ok(CheckRecord {
        check_id,
        check_number,
        bank_account_code: bank_acct.code,
        date: req.date,
        payee_vendor_id,
        payee_name: payee_name.to_string(),
        memo: check_memo,
        lines: normalized_lines,
        total_amount,
        status: CheckStatus::Issued,
        journal_entry_id: posted.entry.id,
        cleared_statement_line_id: None,
        void_date: None,
        void_reason: None,
        void_journal_entry_id: None,
    })
}

/// Voids an issued (uncleared) check by posting an append-only balanced journal reversal and
/// recording a `books.check_voided` event. Refuses to void a check that has already cleared a
/// bank statement until the statement line is unmatched.
pub fn void_check(ws: &BooksWorkspace, req: VoidCheckRequest) -> ErpResult<CheckRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.checks.void")?;
    let check_id = req.check_id.trim();
    let reason = req.reason.trim();
    if check_id.is_empty() || reason.is_empty() {
        return Err(ErpError::Validation(
            "check_id and void reason are required".into(),
        ));
    }

    let mut rec = list_checks(ws)?
        .into_iter()
        .find(|c| c.check_id == check_id)
        .ok_or_else(|| ErpError::NotFound(format!("check '{check_id}' not found")))?;

    if rec.status == CheckStatus::Voided {
        if rec.void_date == Some(req.void_date) && rec.void_reason.as_deref() == Some(reason) {
            return Ok(rec);
        }
        return Err(ErpError::Validation(format!(
            "check '{}' (#{}) is already voided",
            rec.check_id, rec.check_number
        )));
    }
    if rec.status == CheckStatus::Cleared {
        return Err(ErpError::Validation(format!(
            "cannot void check '{}' (#{}) because it cleared statement line '{}'; unmatch statement line first",
            rec.check_id,
            rec.check_number,
            rec.cleared_statement_line_id.as_deref().unwrap_or("")
        )));
    }
    if req.void_date < rec.date {
        return Err(ErpError::Validation(format!(
            "void_date {} cannot precede check issue date {}",
            req.void_date, rec.date
        )));
    }

    let engine = build_finance_engine(ws)?;
    let rev_reason = format!("VOID CHECK #{}: {reason}", rec.check_number);
    let rev_je_id = format!("REV-{}", rec.journal_entry_id);
    let void_je_id = if find_existing_journal(ws, &rev_je_id)?.is_some() {
        rev_je_id
    } else {
        let rev = engine.reverse_journal_for_company_with_reason(
            ws.store(),
            &actor,
            ws.company(),
            &rec.journal_entry_id,
            req.void_date,
            Some(&rev_reason),
        )?;
        rev.entry.id
    };

    let payload = CheckVoidedPayload {
        check_id: rec.check_id.clone(),
        void_date: req.void_date,
        reason: reason.to_string(),
        void_journal_entry_id: void_je_id.clone(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_check",
        &rec.check_id,
        "books.check_voided",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.void_date));
    ws.store().append_expected("books_check", &rec.check_id, 1, &[ev])?;

    rec.status = CheckStatus::Voided;
    rec.void_date = Some(req.void_date);
    rec.void_reason = Some(reason.to_string());
    rec.void_journal_entry_id = Some(void_je_id);
    Ok(rec)
}

/// Returns the full Check Register for the company with live `Issued | Cleared | Voided` status
/// derived from `books_check` events and active bank statement matches.
pub fn list_checks(ws: &BooksWorkspace) -> ErpResult<Vec<CheckRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_check".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let matched_journals = active_matched_journals_map(ws)?;
    let mut checks: BTreeMap<String, CheckRecord> = BTreeMap::new();

    for ev in events {
        match ev.event_type.as_str() {
            "books.check_written" => {
                let p: CheckWrittenPayload = serde_json::from_value(ev.payload)?;
                let cleared_line = matched_journals.get(&p.journal_entry_id).cloned();
                let status = if cleared_line.is_some() {
                    CheckStatus::Cleared
                } else {
                    CheckStatus::Issued
                };
                checks.insert(
                    p.check_id.clone(),
                    CheckRecord {
                        check_id: p.check_id,
                        check_number: p.check_number,
                        bank_account_code: p.bank_account_code,
                        date: p.date,
                        payee_vendor_id: p.payee_vendor_id,
                        payee_name: p.payee_name,
                        memo: p.memo,
                        lines: p.lines,
                        total_amount: p.total_amount,
                        status,
                        journal_entry_id: p.journal_entry_id,
                        cleared_statement_line_id: cleared_line,
                        void_date: None,
                        void_reason: None,
                        void_journal_entry_id: None,
                    },
                );
            }
            "books.check_voided" => {
                let p: CheckVoidedPayload = serde_json::from_value(ev.payload)?;
                if let Some(rec) = checks.get_mut(&p.check_id) {
                    rec.status = CheckStatus::Voided;
                    rec.cleared_statement_line_id = None;
                    rec.void_date = Some(p.void_date);
                    rec.void_reason = Some(p.reason);
                    rec.void_journal_entry_id = Some(p.void_journal_entry_id);
                }
            }
            _ => {}
        }
    }

    let mut out: Vec<CheckRecord> = checks.into_values().collect();
    out.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then_with(|| {
                let an = a.check_number.trim().parse::<u64>().ok();
                let bn = b.check_number.trim().parse::<u64>().ok();
                an.cmp(&bn).then_with(|| a.check_number.cmp(&b.check_number))
            })
            .then_with(|| a.check_id.cmp(&b.check_id))
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    use bomcad_erp_core::Currency;
    use tempfile::TempDir;

    use crate::accounts::{
        OpeningBalanceLine, OpeningBalanceRequest, list_accounts, record_opening_balances,
    };
    use crate::banking::{
        ImportStatementRequest, MatchLineRequest, ReconcileStatusRequest, StatementFormat,
        import_statement, list_statement_lines, match_statement_line, reconciliation_status,
    };
    use crate::vault::CreateCompanyRequest;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff::owner_confirmed("derek")
    }

    fn make_vault(tmp: &TempDir) -> BooksWorkspace {
        let ws = BooksWorkspace::create_blank(
            tmp.path().join("checks-vault"),
            CreateCompanyRequest {
                company_code: "CHK01".into(),
                legal_name: "Prairie Lawn & Farm LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: None,
                city: Some("Omaha".into()),
                state: Some("NE".into()),
                postal_code: Some("68102".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-CHK".into(),
                date: d(2026, 6, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine { account: "1100".into(), amount: dec("5000.00"), side: Some("debit".into()) },
                    OpeningBalanceLine { account: "3000".into(), amount: dec("5000.00"), side: Some("credit".into()) },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        ws
    }

    #[test]
    fn write_auto_sequenced_split_checks_clear_via_qbo_checknum_and_void_reverses_cleanly() {
        let tmp = TempDir::new().unwrap();
        let ws = make_vault(&tmp);

        // 1. Write Check #1001 (auto-sequenced!) with multi-line split + dimensions
        let chk1 = write_check(
            &ws,
            WriteCheckRequest {
                check_id: None,
                check_number: None,
                bank_account_code: "1100".into(),
                date: d(2026, 6, 10),
                payee_vendor_id: Some("V-COOP".into()),
                payee_name: "Midwest Ag Coop".into(),
                memo: "Supplies & shop rent".into(),
                lines: vec![
                    CheckSplitLine {
                        account_code: "6320".into(),
                        amount: dec("320.00"),
                        memo: "Mulch & trimmer line".into(),
                        dimensions: Some(
                            DimensionTags::new()
                                .with_job_id("JOB-OMAHA-1")
                                .with_crew_id("CREW-A"),
                        ),
                    },
                    CheckSplitLine {
                        account_code: "6300".into(),
                        amount: dec("180.00"),
                        memo: "Storage bay fee".into(),
                        dimensions: None,
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(chk1.check_number, "1001");
        assert_eq!(chk1.total_amount, dec("500.00"));
        assert_eq!(chk1.status, CheckStatus::Issued);

        // 2. Write Check #1002 (auto-sequenced next = "1002") that will later be VOIDED!
        assert_eq!(next_check_number(&ws, "1100").unwrap(), "1002");
        let chk2 = write_check(
            &ws,
            WriteCheckRequest {
                check_id: None,
                check_number: None,
                bank_account_code: "1100".into(),
                date: d(2026, 6, 12),
                payee_vendor_id: Some("V-WRONG".into()),
                payee_name: "Printer Jam Payee".into(),
                memo: "Misprinted check".into(),
                lines: vec![CheckSplitLine {
                    account_code: "6320".into(),
                    amount: dec("250.00"),
                    memo: "Misprinted".into(),
                    dimensions: None,
                }],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(chk2.check_number, "1002");
        assert_eq!(chk2.status, CheckStatus::Issued);

        // Checking balance after both checks: 5000 - 500 - 250 = 4250.
        let bal_mid = list_accounts(&ws, d(2026, 6, 30))
            .unwrap()
            .into_iter()
            .find(|a| a.code.as_str() == "1100")
            .unwrap()
            .balance;
        assert_eq!(bal_mid, dec("4250.00"));

        // 3. Void Check #1002 -> posts balanced append-only reversal, restores checking to $4,500!
        let voided = void_check(
            &ws,
            VoidCheckRequest {
                check_id: chk2.check_id.clone(),
                void_date: d(2026, 6, 12),
                reason: "Printer jammed on check stock".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(voided.status, CheckStatus::Voided);
        assert!(voided.void_journal_entry_id.is_some());

        let accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "1100").unwrap().balance, dec("4500.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "6320").unwrap().balance, dec("320.00"));
        assert_eq!(accts.iter().find(|a| a.code.as_str() == "6300").unwrap().balance, dec("180.00"));

        // 4. Import QBO bank statement where Check #1001 cleared (with <CHECKNUM>1001 & <LEDGERBAL>4500.00).
        let qbo = "<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>\
            <DTSTART>20260601<DTEND>20260630\
            <STMTTRN><TRNTYPE>CHECK<DTPOSTED>20260615<TRNAMT>-500.00<FITID>BANK-CHK-1001<CHECKNUM>1001<NAME>CHECK 1001</STMTTRN>\
            </BANKTRANLIST><LEDGERBAL><BALAMT>4500.00<DTASOF>20260630</LEDGERBAL>\
            </STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>";
        import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::Ofx,
                source_label: "june.qbo".into(),
                sign_convention: None,
                statement_id: Some("CHK-2026-06".into()),
                period_start: None,
                period_end: None,
                opening_balance: None,
                closing_balance: None,
                raw_content: Some(qbo.into()),
                lines: vec![],
                sign_off: owner(),
            },
        )
        .unwrap();

        let lines = list_statement_lines(&ws, "1100").unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].check_number.as_deref(), Some("1001"));
        assert!(
            lines[0]
                .suggested_matches
                .iter()
                .any(|m| m.journal_entry_id == chk1.journal_entry_id && m.confidence == "exact"),
            "QBO <CHECKNUM>1001 should suggest exact match to Check #1001"
        );

        match_statement_line(
            &ws,
            MatchLineRequest {
                line_id: lines[0].line_id.clone(),
                journal_entry_id: chk1.journal_entry_id.clone(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // 5. Check Register now shows #1001 Cleared and #1002 Voided!
        let reg = list_checks(&ws).unwrap();
        assert_eq!(reg.len(), 2);
        assert_eq!(reg[0].check_number, "1001");
        assert_eq!(reg[0].status, CheckStatus::Cleared);
        assert_eq!(reg[0].cleared_statement_line_id.as_deref(), Some(lines[0].line_id.as_str()));
        assert_eq!(reg[1].check_number, "1002");
        assert_eq!(reg[1].status, CheckStatus::Voided);

        // Guard: cleared check cannot be voided while matched!
        assert!(
            void_check(
                &ws,
                VoidCheckRequest {
                    check_id: chk1.check_id.clone(),
                    void_date: d(2026, 6, 20),
                    reason: "Attempt void cleared".into(),
                    sign_off: owner(),
                },
            )
            .is_err()
        );

        // Reconciliation MUST reconcile cleanly to 0.00 (voided check #1002 + its reversal net to 0)!
        let rec = reconciliation_status(
            &ws,
            ReconcileStatusRequest {
                account_code: "1100".into(),
                cutoff_date: d(2026, 6, 30),
                statement_opening: None,
                statement_closing: None,
            },
        )
        .unwrap();
        assert!(rec.is_reconciled, "reconciliation with cleared + voided check should be 0.00: {:?}", rec);
        assert_eq!(rec.reconciliation_difference, dec("0.00"));
    }
}
