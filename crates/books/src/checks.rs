//! Check register, sequential check numbering, multi-line splits, and void check reversals.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use bomcad_docs_pdf::{
    CheckStubLine, MicrLine, VoucherCheckDoc, amount_to_check_words, merge_pdf_bytes,
    render_voucher_check_pdf,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, DimensionTags, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, accounts,
};
use bomcad_master::{ListQuery, MasterStore, PostalAddress, VendorRecord};

use crate::accounts::{
    AccountRole, build_finance_engine, find_existing_journal, load_accounts_catalog,
    require_active_account, small_biz_accounts,
};
use crate::assets_loans::list_vendor_tax_profiles;
use crate::banking::active_matched_journals_map;
use crate::pdf::company_branding_from_workspace;
use crate::purchasing::{list_vendor_bills, resolve_bill_internal_id};
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, de_opt_decimal_flex, fmt_money_2,
    round_ccy,
};
use crate::vault::BooksWorkspace;

/// The check number on a register entry imported without a separate check record.
pub fn check_number_from_reference(reference: &str) -> Option<String> {
    let up = reference.trim().to_ascii_uppercase();
    for prefix in ["CHK-", "CHK#", "CHK #", "CHK ", "CHECK-", "CHECK #", "CHECK#"] {
        if let Some(rest) = up.strip_prefix(prefix) {
            let digits: String = rest
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if !digits.is_empty() {
                return Some(digits);
            }
        }
    }
    None
}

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

/// AP vendor bill application row on [`WriteCheckV2Request`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckBillApplication {
    pub bill_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<String>,
    /// Optional partial payment amount; defaults to the bill's full remaining open balance.
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub amount: Option<Decimal>,
}

/// Extended v2 check request supporting unified AP bill settlement (`apply_to_bills` /
/// `apply_to_bill_ids`), direct expense/asset split `lines` (`#[serde(default)]`), and optional
/// voucher check PDF metadata (`payee_address_lines`, `bank_name`, `micr`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteCheckV2Request {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number: Option<String>,
    #[serde(default = "default_checking_account")]
    pub bank_account_code: String,
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee_vendor_id: Option<String>,
    pub payee_name: String,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub lines: Vec<CheckSplitLine>,
    /// Optional structured AP bill applications (supports partial or full settlement).
    #[serde(default)]
    pub apply_to_bills: Vec<CheckBillApplication>,
    /// Shorthand list of open AP bill IDs to pay in full with this single check.
    #[serde(default)]
    pub apply_to_bill_ids: Vec<String>,
    #[serde(default)]
    pub payee_address_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub micr: Option<MicrLine>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

impl From<WriteCheckRequest> for WriteCheckV2Request {
    fn from(r: WriteCheckRequest) -> Self {
        Self {
            check_id: r.check_id,
            check_number: r.check_number,
            bank_account_code: r.bank_account_code,
            date: r.date,
            payee_vendor_id: r.payee_vendor_id,
            payee_name: r.payee_name,
            memo: r.memo,
            lines: r.lines,
            apply_to_bills: Vec::new(),
            apply_to_bill_ids: Vec::new(),
            payee_address_lines: Vec::new(),
            bank_name: None,
            micr: None,
            sign_off: r.sign_off,
        }
    }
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
    /// Legal US check amount in words (e.g. `"One Thousand Two Hundred Fifty and 50/100 Dollars"`),
    /// guaranteed never to repeat `"Dollars"` / `"DOLLARS"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_in_words: Option<String>,
    pub status: CheckStatus,
    pub journal_entry_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_bill_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payee_address_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub micr: Option<MicrLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voucher_doc: Option<VoucherCheckDoc>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    applied_bill_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    payee_address_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bank_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    micr: Option<MicrLine>,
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

/// Writes a check (either direct expense/asset split lines, AP bill settlements, or both),
/// posting ONE balanced `Cr Bank / Dr AP + Split Lines` journal entry, emitting `ap.payment_posted`
/// for each applied bill, and recording `books.check_written` in one atomic commit.
pub fn write_check(
    ws: &BooksWorkspace,
    req: impl Into<WriteCheckV2Request>,
) -> ErpResult<CheckRecord> {
    write_check_v2(ws, req.into())
}

/// Concrete-typed v2 entry point supporting unified AP bill payment + Check Register + Voucher PDF.
pub fn write_check_v2(ws: &BooksWorkspace, req: WriteCheckV2Request) -> ErpResult<CheckRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.checks.write")?;
    let payee_name = req.payee_name.trim();
    if payee_name.is_empty() {
        return Err(ErpError::Validation("payee_name must not be empty".into()));
    }

    let mut bill_apps: Vec<CheckBillApplication> = req.apply_to_bills.clone();
    let mut seen_bill_ids: std::collections::BTreeSet<String> = bill_apps
        .iter()
        .map(|a| a.bill_id.trim().to_string())
        .collect();
    for bid in &req.apply_to_bill_ids {
        let trimmed = bid.trim();
        if !trimmed.is_empty() && seen_bill_ids.insert(trimmed.to_string()) {
            bill_apps.push(CheckBillApplication {
                bill_id: trimmed.to_string(),
                vendor_id: req.payee_vendor_id.clone(),
                amount: None,
            });
        }
    }
    if req.lines.is_empty() && bill_apps.is_empty() {
        return Err(ErpError::Validation(
            "check requires at least one split line or applied AP bill".into(),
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
    let mut payee_vendor_id = req
        .payee_vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let check_memo = req.memo.trim().to_string();

    let engine = build_finance_engine(ws)?;
    let mut normalized_lines = Vec::with_capacity(req.lines.len() + bill_apps.len());
    let mut total_amount = Decimal::ZERO;
    let mut je_lines = Vec::with_capacity(req.lines.len() + bill_apps.len() + 1);
    let mut applied_bill_ids: Vec<String> = Vec::new();

    struct PendingApSettlement {
        internal_bill_id: String,
        amount: Decimal,
        ap_stream_ver: u64,
    }
    let mut pending_ap: Vec<PendingApSettlement> = Vec::new();

    // 1. Resolve and validate any applied open AP vendor bills.
    if !bill_apps.is_empty() {
        let open_ap = engine.open_ap_items(ws.store(), ws.company(), NaiveDate::MAX)?;
        let open_by_id: BTreeMap<String, _> = open_ap
            .into_iter()
            .map(|i| (i.invoice_id.clone(), i))
            .collect();
        let bills_meta: BTreeMap<String, _> = list_vendor_bills(ws, NaiveDate::MAX)?
            .bills
            .into_iter()
            .map(|b| (b.internal_bill_id.clone(), b))
            .collect();
        let mut seen_bills: BTreeSet<String> = BTreeSet::new();

        for app in &bill_apps {
            let vendor_hint = app.vendor_id.as_deref().or(payee_vendor_id.as_deref());
            let internal_id = resolve_bill_internal_id(ws, &app.bill_id, vendor_hint)?;
            if !seen_bills.insert(internal_id.clone()) {
                return Err(ErpError::Validation(format!(
                    "duplicate AP bill '{internal_id}' on check '{check_id}'"
                )));
            }
            let open_item = open_by_id.get(&internal_id).ok_or_else(|| {
                ErpError::Validation(format!(
                    "AP bill '{}' is not open or has already been fully paid",
                    app.bill_id
                ))
            })?;
            if open_item.open_amount <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "AP bill '{}' has non-positive open balance ({})",
                    app.bill_id, open_item.open_amount
                )));
            }
            let pay_amt = round_ccy(app.amount.unwrap_or(open_item.open_amount), ccy);
            if pay_amt <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "applied amount for AP bill '{}' must be positive",
                    app.bill_id
                )));
            }
            if pay_amt > open_item.open_amount {
                return Err(ErpError::Validation(format!(
                    "applied amount ({pay_amt}) exceeds open balance ({}) on AP bill '{}'",
                    open_item.open_amount, app.bill_id
                )));
            }
            let ap_events = ws.store().query(&EventFilter {
                company: Some(ws.company().clone()),
                aggregate_type: Some("ap".to_string()),
                aggregate_id: Some(internal_id.clone()),
                ..Default::default()
            })?;
            let ap_stream_ver = ap_events.len() as u64;

            let bill = bills_meta.get(&internal_id).ok_or_else(|| {
                ErpError::Validation("Refresh the open bills before writing this check.".into())
            })?;
            let vendor = payee_vendor_id.get_or_insert_with(|| bill.vendor_id.clone());
            if !vendor.eq_ignore_ascii_case(&bill.vendor_id) {
                return Err(ErpError::Validation(format!(
                    "Write a separate check for {}.", bill.vendor_name
                )));
            }
            let bill_ref = if bill.printed_reference.trim().is_empty() {
                &bill.bill_id
            } else {
                &bill.printed_reference
            };
            let line_memo = format!("Pay AP Bill {bill_ref} (Check #{check_number})");
            let dims = DimensionTags::new()
                .with_custom("applied_bill_id", &internal_id)
                .with_custom("invoice_number", bill_ref);
            je_lines.push(
                JournalLine::debit(
                    open_item.control_account.clone(),
                    pay_amt,
                    ccy,
                    line_memo.clone(),
                )
                .with_dimensions(dims.clone()),
            );
            normalized_lines.push(CheckSplitLine {
                account_code: open_item.control_account.as_str().to_string(),
                amount: pay_amt,
                memo: line_memo,
                dimensions: Some(dims),
            });
            total_amount += pay_amt;
            applied_bill_ids.push(internal_id.clone());
            pending_ap.push(PendingApSettlement {
                internal_bill_id: internal_id,
                amount: pay_amt,
                ap_stream_ver,
            });
        }
    }

    // 2. Validate and add any direct expense/asset/liability split lines.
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
        if amt.is_zero() {
            return Err(ErpError::Validation(format!(
                "check line {} amount cannot be zero",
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
        let mut jl = if amt > Decimal::ZERO {
            JournalLine::debit(acct.code.clone(), amt, ccy, line_memo.clone())
        } else {
            JournalLine::credit(acct.code.clone(), amt.abs(), ccy, line_memo.clone())
        };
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
    total_amount = round_ccy(total_amount, ccy);
    if total_amount <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "check net total ({total_amount}) must be positive"
        )));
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
    let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;

    let mut events_to_commit: Vec<EventEnvelope> = Vec::with_capacity(2 + pending_ap.len());
    events_to_commit.push(je_ev);

    for (idx, ap) in pending_ap.iter().enumerate() {
        let settlement_id = format!("{check_id}-B{}", idx + 1);
        let ap_payload = serde_json::json!({
            "settlement_id": settlement_id,
            "invoice_id": ap.internal_bill_id,
            "journal_entry_id": posted.entry.id,
            "settlement_date": req.date,
            "currency": ccy,
            "functional_currency": ccy,
            "amount": ap.amount.to_string(),
            "settlement_fx_rate": "1",
            "booked_functional_amount": ap.amount.to_string(),
            "cash_functional_amount": ap.amount.to_string(),
            "realized_fx_gain_loss": "0",
            "revaluation_delta_cleared": "0",
        });
        let mut ap_ev = EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "ap",
            &ap.internal_bill_id,
            "ap.payment_posted",
            ap_payload,
        )
        .with_occurred_at(date_to_utc(req.date));
        ap_ev.causation_id = Some(posted.event_id);
        events_to_commit.push(ap_ev);
    }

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
        applied_bill_ids: applied_bill_ids.clone(),
        payee_address_lines: req.payee_address_lines.clone(),
        bank_name: req.bank_name.clone(),
        micr: req.micr.clone(),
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
    events_to_commit.push(check_ev);

    let mut expected_streams: Vec<(&str, &str, u64)> =
        Vec::with_capacity(2 + pending_ap.len());
    expected_streams.push(("journal", &je_id, 0));
    expected_streams.push(("books_check", &check_id, 0));
    for ap in &pending_ap {
        expected_streams.push(("ap", &ap.internal_bill_id, ap.ap_stream_ver));
    }
    ws.store()
        .append_expected_all(&expected_streams, &events_to_commit)?;

    let mut rec = CheckRecord {
        check_id,
        check_number,
        bank_account_code: bank_acct.code,
        date: req.date,
        payee_vendor_id,
        payee_name: payee_name.to_string(),
        memo: check_memo,
        lines: normalized_lines,
        total_amount,
        amount_in_words: format_check_amount_words(total_amount).ok(),
        status: CheckStatus::Issued,
        journal_entry_id: posted.entry.id,
        applied_bill_ids,
        payee_address_lines: req.payee_address_lines,
        bank_name: req.bank_name,
        micr: req.micr,
        voucher_doc: None,
        cleared_statement_line_id: None,
        void_date: None,
        void_reason: None,
        void_journal_entry_id: None,
    };
    rec.voucher_doc = Some(voucher_doc_from_record(ws, &rec, &bank_acct.name));
    Ok(rec)
}

/// Records a linked `books.check_written` entry for an AP bill payment already posted by
/// `pay_vendor_bill_v2` (without double-posting the GL journal).
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_linked_bill_payment_check(
    ws: &BooksWorkspace,
    actor_id: &str,
    bank_account_code: AccountCode,
    date: NaiveDate,
    explicit_check_number: Option<&str>,
    payee_vendor_id: Option<String>,
    payee_name: String,
    invoice_number: String,
    internal_bill_id: String,
    amount: Decimal,
    journal_entry_id: String,
) -> ErpResult<CheckRecord> {
    let existing = list_checks(ws)?;
    if let Some(prev) = existing
        .iter()
        .find(|c| c.journal_entry_id == journal_entry_id)
    {
        return Ok(prev.clone());
    }
    let check_number = match explicit_check_number
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(n) => n.to_string(),
        None => next_check_number(ws, bank_account_code.as_str())?,
    };
    let check_id = format!("CHK-{}-{}", bank_account_code.as_str(), check_number);
    let memo = format!("Bill payment {invoice_number}");
    let lines = vec![CheckSplitLine {
        account_code: accounts::ACCOUNTS_PAYABLE.to_string(),
        amount,
        memo: memo.clone(),
        dimensions: Some(
            DimensionTags::new()
                .with_custom("applied_bill_id", &internal_bill_id)
                .with_custom("invoice_number", invoice_number),
        ),
    }];
    let payload = CheckWrittenPayload {
        check_id: check_id.clone(),
        check_number: check_number.clone(),
        bank_account_code: bank_account_code.clone(),
        date,
        payee_vendor_id: payee_vendor_id.clone(),
        payee_name: payee_name.clone(),
        memo: memo.clone(),
        lines: lines.clone(),
        total_amount: amount,
        journal_entry_id: journal_entry_id.clone(),
        applied_bill_ids: vec![internal_bill_id.clone()],
        payee_address_lines: Vec::new(),
        bank_name: None,
        micr: None,
    };
    let check_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        actor_id,
        BOOKS_WRITER_ID,
        "books_check",
        &check_id,
        "books.check_written",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(date));
    ws.store().append(&[check_ev])?;

    let mut rec = CheckRecord {
        check_id,
        check_number,
        bank_account_code,
        date,
        payee_vendor_id,
        payee_name,
        memo,
        lines,
        total_amount: amount,
        amount_in_words: format_check_amount_words(amount).ok(),
        status: CheckStatus::Issued,
        journal_entry_id,
        applied_bill_ids: vec![internal_bill_id],
        payee_address_lines: Vec::new(),
        bank_name: None,
        micr: None,
        voucher_doc: None,
        cleared_statement_line_id: None,
        void_date: None,
        void_reason: None,
        void_journal_entry_id: None,
    };
    rec.voucher_doc = Some(voucher_doc_from_record(ws, &rec, "Checking"));
    Ok(rec)
}

fn postal_address_to_lines(addr: &PostalAddress) -> Vec<String> {
    let mut out: Vec<String> = [Some(addr.street.as_str()), addr.street2.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let city_state = match (addr.city.trim(), addr.state.trim()) {
        ("", s) => s.to_string(),
        (c, "") => c.to_string(),
        (c, s) => format!("{c}, {s}"),
    };
    let csz = format!("{city_state} {}", addr.postal_code.trim()).trim().to_string();
    if !csz.is_empty() {
        out.push(csz);
    }
    let country = addr.country_iso2.trim();
    if !country.is_empty() && !country.eq_ignore_ascii_case("US") && !country.eq_ignore_ascii_case("USA") {
        out.push(country.to_string());
    }
    out
}

fn hydrate_payee_address_lines(
    ws: &BooksWorkspace,
    payee_vendor_id: Option<&str>,
    payee_name: &str,
) -> Vec<String> {
    let vid = payee_vendor_id.map(str::trim).filter(|s| !s.is_empty());
    let name_trimmed = payee_name.trim();

    if let Some(db) = ws.tenant_db()
        && let Ok(page) = db.with_reader(|conn| {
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
    {
        let vendors: Vec<VendorRecord> = page.items.into_iter().map(|s| s.data).collect();
        let matched = vid
            .and_then(|id| vendors.iter().find(|v| v.id.as_str().eq_ignore_ascii_case(id) || v.code.eq_ignore_ascii_case(id)))
            .or_else(|| vendors.iter().find(|v| v.name.trim().eq_ignore_ascii_case(name_trimmed)));
        if let Some(addr) = matched.and_then(|v| v.address.as_ref()) {
            let lines = postal_address_to_lines(addr);
            if !lines.is_empty() {
                return lines;
            }
        }
    }

    if let Ok(profiles) = list_vendor_tax_profiles(ws) {
        let matched = vid
            .and_then(|id| profiles.iter().find(|p| p.vendor_id.eq_ignore_ascii_case(id)))
            .or_else(|| profiles.iter().find(|p| p.legal_name.trim().eq_ignore_ascii_case(name_trimmed)));
        if let Some(raw) = matched.and_then(|p| p.address.as_deref()) {
            let mut lines: Vec<String> = raw.lines().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).collect();
            if lines.len() == 1
                && lines[0].matches(',').count() >= 2
                && let Some((s1, s2)) = lines[0].split_once(',')
                && !s1.trim().is_empty()
                && !s2.trim().is_empty()
            {
                lines = vec![s1.trim().to_string(), s2.trim().to_string()];
            }
            if !lines.is_empty() {
                return lines;
            }
        }
    }
    Vec::new()
}

fn voucher_doc_from_record(
    ws: &BooksWorkspace,
    rec: &CheckRecord,
    bank_label: &str,
) -> VoucherCheckDoc {
    let check_ref_fallback = if !rec.check_number.trim().is_empty() {
        Some(format!("CHK-{}", rec.check_number.trim()))
    } else {
        None
    };
    let stub_lines: Vec<CheckStubLine> = rec
        .lines
        .iter()
        .map(|l| CheckStubLine {
            reference: l
                .dimensions
                .as_ref()
                .and_then(|d| {
                    d.custom
                        .get("invoice_number")
                        .or_else(|| d.custom.get("reference"))
                        .cloned()
                })
                .filter(|s| !s.trim().is_empty())
                .or_else(|| check_ref_fallback.clone())
                .unwrap_or_else(|| l.account_code.clone()),
            date: Some(rec.date),
            account_code: Some(l.account_code.clone()),
            description: if l.memo.trim().is_empty() {
                format!("Account {}", l.account_code)
            } else {
                l.memo.clone()
            },
            class_or_enterprise: l
                .dimensions
                .as_ref()
                .and_then(|d| d.enterprise.clone().or_else(|| d.class.clone())),
            amount: l.amount,
        })
        .collect();
    let payee_address_lines = if rec
        .payee_address_lines
        .iter()
        .any(|l| !l.trim().is_empty())
    {
        rec.payee_address_lines.clone()
    } else {
        hydrate_payee_address_lines(ws, rec.payee_vendor_id.as_deref(), &rec.payee_name)
    };
    VoucherCheckDoc {
        check_number: rec.check_number.clone(),
        date: rec.date,
        branding: company_branding_from_workspace(ws),
        bank_name: rec.bank_name.clone(),
        bank_account_label: Some(format!("{} ({})", bank_label, rec.bank_account_code.as_str())),
        payee_name: rec.payee_name.clone(),
        payee_address_lines,
        amount: rec.total_amount,
        currency: ws.currency(),
        memo: rec.memo.clone(),
        stub_lines,
        micr: rec.micr.clone(),
        draw_form_guides: true,
        is_void: rec.status == CheckStatus::Voided,
    }
}

/// Normalizes a spelled-out check words string so `"Dollars"` / `"DOLLARS"` is never repeated
/// (e.g. `"One Thousand Two Hundred Fifty and 50/100 Dollars"`).
pub fn normalize_check_amount_words(raw: &str) -> String {
    let mut cleaned = raw.trim().to_string();
    // Strip any decorative asterisk padding and trailing repeated "DOLLARS" / "Dollars" tokens.
    loop {
        let trimmed = cleaned.trim_end_matches([' ', '*']);
        let lower = trimmed.to_ascii_lowercase();
        if let Some(prefix) = lower.strip_suffix("dollars") {
            let cut = prefix.len();
            cleaned = trimmed[..cut].trim_end_matches([' ', '*']).to_string();
        } else {
            cleaned = trimmed.to_string();
            break;
        }
    }
    if cleaned.is_empty() {
        "Zero and 00/100 Dollars".to_string()
    } else {
        format!("{cleaned} Dollars")
    }
}

/// Converts a non-negative monetary amount into clean legal US check words with a single
/// `"Dollars"` suffix (e.g. `1250.50` -> `"One Thousand Two Hundred Fifty and 50/100 Dollars"`),
/// never emitting duplicate `"Dollars ... DOLLARS"`.
pub fn format_check_amount_words(amount: Decimal) -> ErpResult<String> {
    let raw = amount_to_check_words(amount)
        .map_err(|e| ErpError::Validation(format!("invalid check amount: {e}")))?;
    Ok(normalize_check_amount_words(&raw))
}

/// Converts a non-negative monetary amount into check words omitting the trailing `"Dollars"` word
/// for pre-printed check stock that already carries `"DOLLARS"` on the right edge.
pub fn check_words_without_dollars_suffix(amount: Decimal) -> ErpResult<String> {
    let full = format_check_amount_words(amount)?;
    Ok(full
        .strip_suffix(" Dollars")
        .unwrap_or(full.as_str())
        .to_string())
}

fn default_true_batch() -> bool {
    true
}

/// Request for batch check lookup and multi-check PDF generation (`books.checks.batch`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChecksBatchRequest {
    /// List of `check_id` or `check_number` references. When empty, selects all non-voided checks
    /// matching optional `bank_account_code` / `status`.
    #[serde(default, alias = "check_numbers", alias = "checks")]
    pub check_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_account_code: Option<String>,
    #[serde(default = "default_true_batch")]
    pub include_pdf: bool,
}

/// Single check entry inside a [`ChecksBatchResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecksBatchItem {
    pub check: CheckRecord,
    pub voucher_doc: VoucherCheckDoc,
    pub amount_in_words: String,
}

/// Multi-check lookup & merged printable PDF response (`books.checks.batch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecksBatchResponse {
    pub checks: Vec<ChecksBatchItem>,
    pub count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_amount: Decimal,
    pub filename: String,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_base64: Option<String>,
}

/// Builds a printable 3-part laser [`VoucherCheckDoc`] for any check in the register.
pub fn build_voucher_check_doc(
    ws: &BooksWorkspace,
    check_id_or_number: &str,
) -> ErpResult<VoucherCheckDoc> {
    let target = check_id_or_number.trim();
    let checks = list_checks(ws)?;
    let rec = checks
        .iter()
        .find(|c| c.check_id == target)
        .or_else(|| checks.iter().find(|c| c.check_number == target))
        .ok_or_else(|| ErpError::NotFound(format!("check '{target}' not found")))?;
    let catalog = load_accounts_catalog(ws)?;
    let bank_label = catalog
        .get(&rec.bank_account_code)
        .map(|a| a.name.as_str())
        .unwrap_or("Checking");
    Ok(voucher_doc_from_record(ws, rec, bank_label))
}

/// Renders a printable 3-part US letter laser voucher check PDF for any check in the register.
pub fn render_check_pdf(ws: &BooksWorkspace, check_id_or_number: &str) -> ErpResult<Vec<u8>> {
    let doc = build_voucher_check_doc(ws, check_id_or_number)?;
    render_voucher_check_pdf(&doc)
        .map_err(|e| ErpError::Storage(format!("voucher check PDF render error: {e}")))
}

/// Renders a single merged multi-page PDF containing all checks referenced by `check_refs`.
pub fn render_checks_batch_pdf(ws: &BooksWorkspace, check_refs: &[String]) -> ErpResult<Vec<u8>> {
    if check_refs.is_empty() {
        return Err(ErpError::Validation(
            "at least one check_id or check_number is required for batch check PDF rendering"
                .into(),
        ));
    }
    let mut pdfs: Vec<Vec<u8>> = Vec::with_capacity(check_refs.len());
    for check_ref in check_refs {
        pdfs.push(render_check_pdf(ws, check_ref)?);
    }
    let slices: Vec<&[u8]> = pdfs.iter().map(Vec::as_slice).collect();
    merge_pdf_bytes(&slices)
        .map_err(|e| ErpError::Storage(format!("batch voucher check PDF merge error: {e}")))
}

/// Looks up multiple checks in deterministic order and optionally renders one merged batch PDF.
pub fn checks_batch(
    ws: &BooksWorkspace,
    req: ChecksBatchRequest,
) -> ErpResult<ChecksBatchResponse> {
    let all_checks = list_checks(ws)?;
    let catalog = load_accounts_catalog(ws)?;

    let selected: Vec<CheckRecord> = if !req.check_ids.is_empty() {
        let mut out = Vec::with_capacity(req.check_ids.len());
        let mut seen = BTreeSet::new();
        for raw_ref in &req.check_ids {
            let target = raw_ref.trim();
            if target.is_empty() {
                continue;
            }
            let rec = all_checks
                .iter()
                .find(|c| c.check_id == target)
                .or_else(|| all_checks.iter().find(|c| c.check_number == target))
                .ok_or_else(|| ErpError::NotFound(format!("check '{target}' not found")))?;
            if seen.insert(rec.check_id.clone()) {
                out.push(rec.clone());
            }
        }
        out
    } else {
        let bank_filter = req
            .bank_account_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        all_checks
            .into_iter()
            .filter(|c| {
                c.status != CheckStatus::Voided
                    && bank_filter.is_none_or(|b| c.bank_account_code.as_str() == b)
            })
            .collect()
    };

    if selected.is_empty() {
        return Err(ErpError::Validation(
            "no matching checks found for batch check print".into(),
        ));
    }

    let ccy = ws.currency();
    let mut items = Vec::with_capacity(selected.len());
    let mut pdf_buffers: Vec<Vec<u8>> = Vec::new();
    let mut total_amount = Decimal::ZERO;

    for mut rec in selected {
        let bank_label = catalog
            .get(&rec.bank_account_code)
            .map(|a| a.name.as_str())
            .unwrap_or("Checking");
        let doc = voucher_doc_from_record(ws, &rec, bank_label);
        let words = format_check_amount_words(rec.total_amount)?;
        rec.amount_in_words = Some(words.clone());
        rec.voucher_doc = Some(doc.clone());
        total_amount = round_ccy(total_amount + rec.total_amount, ccy);
        if req.include_pdf {
            let pdf = render_voucher_check_pdf(&doc)
                .map_err(|e| ErpError::Storage(format!("voucher check PDF render error: {e}")))?;
            pdf_buffers.push(pdf);
        }
        items.push(ChecksBatchItem {
            check: rec,
            voucher_doc: doc,
            amount_in_words: words,
        });
    }

    let pdf_base64 = if req.include_pdf {
        let slices: Vec<&[u8]> = pdf_buffers.iter().map(Vec::as_slice).collect();
        let merged = merge_pdf_bytes(&slices)
            .map_err(|e| ErpError::Storage(format!("batch voucher check PDF merge error: {e}")))?;
        Some(base64::engine::general_purpose::STANDARD.encode(&merged))
    } else {
        None
    };

    let first_no = items
        .first()
        .map(|i| i.check.check_number.as_str())
        .unwrap_or("batch");
    let last_no = items
        .last()
        .map(|i| i.check.check_number.as_str())
        .unwrap_or("batch");
    let filename = if items.len() == 1 {
        format!("check-{first_no}.pdf")
    } else {
        format!("checks-{first_no}-to-{last_no}.pdf")
    };

    Ok(ChecksBatchResponse {
        count: items.len(),
        checks: items,
        total_amount,
        filename,
        mime_type: "application/pdf".to_string(),
        pdf_base64,
    })
}

/// Voids an issued (uncleared) check by posting an append-only balanced journal reversal and
/// recording a `books.check_voided` event. Refuses to void a check that has already cleared a
/// bank statement or completed paper reconciliation until unmatched or reopened.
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
        let cleared_ref = rec.cleared_statement_line_id.as_deref().unwrap_or("");
        if let Some(recon_id) = cleared_ref.strip_prefix("paper_reconciliation:") {
            return Err(ErpError::Validation(format!(
                "cannot void check '{}' (#{}) because it is locked in completed paper reconciliation '{}'; reopen that reconciliation first",
                rec.check_id, rec.check_number, recon_id
            )));
        }
        return Err(ErpError::Validation(format!(
            "cannot void check '{}' (#{}) because it cleared statement line '{}'; unmatch statement line first",
            rec.check_id, rec.check_number, cleared_ref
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
    let existing_rev_ev = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("journal".to_string()),
            aggregate_id: Some(rev_je_id.clone()),
            event_type: Some("journal.reversed".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .next();
    let (void_je_id, void_je_event_id) = if let Some(ev) = existing_rev_ev {
        (rev_je_id, Some(ev.id))
    } else if let Some(existing) = find_existing_journal(ws, &rev_je_id)? {
        (rev_je_id, Some(existing.event_id))
    } else {
        let rev = engine.reverse_journal_for_company_with_reason(
            ws.store(),
            &actor,
            ws.company(),
            &rec.journal_entry_id,
            req.void_date,
            Some(&rev_reason),
        )?;
        (rev.entry.id, Some(rev.event_id))
    };

    // Reopen every AP bill paid by this check on its `ap` stream atomically with `books.check_voided`.
    let mut bills_to_reopen: Vec<String> = Vec::new();
    let mut seen_bills: BTreeSet<String> = BTreeSet::new();
    let line_bill_ids = rec.lines.iter().filter_map(|l| {
        l.dimensions.as_ref().and_then(|d| d.custom.get("applied_bill_id")).map(String::as_str)
    });
    for bid in rec.applied_bill_ids.iter().map(String::as_str).chain(line_bill_ids) {
        let trimmed = bid.trim();
        if !trimmed.is_empty() && seen_bills.insert(trimmed.to_string()) {
            bills_to_reopen.push(trimmed.to_string());
        }
    }

    let ccy = ws.currency();
    let mut ap_stream_meta: Vec<(String, u64)> = Vec::with_capacity(bills_to_reopen.len());
    let mut ap_events_out: Vec<EventEnvelope> = Vec::with_capacity(bills_to_reopen.len());
    for bill_id in bills_to_reopen {
        let ap_events = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ap".to_string()),
            aggregate_id: Some(bill_id.clone()),
            ..Default::default()
        })?;
        let ap_stream_ver = ap_events.len() as u64;
        let already_reversed = ap_events.iter().any(|e| {
            e.event_type == "ap.payment_reversed"
                && (e.payload.get("void_journal_entry_id").and_then(|v| v.as_str()) == Some(void_je_id.as_str())
                    || e.payload.get("reversed_journal_entry_id").and_then(|v| v.as_str()) == Some(rec.journal_entry_id.as_str()))
        });
        if already_reversed {
            continue;
        }
        let matched_pay = ap_events.iter().find(|e| {
            e.event_type == "ap.payment_posted"
                && e.payload.get("journal_entry_id").and_then(|v| v.as_str()) == Some(rec.journal_entry_id.as_str())
        });
        let settlement_id = matched_pay
            .and_then(|e| e.payload.get("settlement_id").and_then(|v| v.as_str()))
            .unwrap_or(rec.check_id.as_str());
        let amount_str = matched_pay
            .and_then(|e| e.payload.get("amount").and_then(|v| v.as_str()))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| rec.total_amount.to_string());
        let mut ap_ev = EventEnvelope::new(
            ws.company().clone(), None, &actor.id, BOOKS_WRITER_ID, "ap", &bill_id,
            "ap.payment_reversed",
            serde_json::json!({
                "settlement_id": settlement_id, "invoice_id": bill_id,
                "reversed_journal_entry_id": rec.journal_entry_id, "void_journal_entry_id": void_je_id,
                "void_check_id": rec.check_id, "void_check_number": rec.check_number,
                "reversal_date": req.void_date, "reason": reason, "currency": ccy, "amount": amount_str,
            }),
        )
        .with_occurred_at(date_to_utc(req.void_date));
        ap_ev.reverses = matched_pay.map(|e| e.id);
        ap_ev.causation_id = void_je_event_id;
        ap_stream_meta.push((bill_id, ap_stream_ver));
        ap_events_out.push(ap_ev);
    }

    let payload = CheckVoidedPayload {
        check_id: rec.check_id.clone(),
        void_date: req.void_date,
        reason: reason.to_string(),
        void_journal_entry_id: void_je_id.clone(),
    };
    let mut ev = EventEnvelope::new(
        ws.company().clone(), None, &actor.id, BOOKS_WRITER_ID, "books_check", &rec.check_id,
        "books.check_voided", serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.void_date));
    ev.causation_id = void_je_event_id;

    if ap_events_out.is_empty() {
        ws.store().append_expected("books_check", &rec.check_id, 1, &[ev])?;
    } else {
        let mut expected_streams: Vec<(&str, &str, u64)> = Vec::with_capacity(1 + ap_stream_meta.len());
        expected_streams.push(("books_check", &rec.check_id, 1));
        for (bill_id, ver) in &ap_stream_meta {
            expected_streams.push(("ap", bill_id.as_str(), *ver));
        }
        let mut events_to_commit: Vec<EventEnvelope> = Vec::with_capacity(1 + ap_events_out.len());
        events_to_commit.push(ev);
        events_to_commit.extend(ap_events_out);
        ws.store().append_expected_all(&expected_streams, &events_to_commit)?;
    }

    rec.status = CheckStatus::Voided;
    rec.void_date = Some(req.void_date);
    rec.void_reason = Some(reason.to_string());
    rec.void_journal_entry_id = Some(void_je_id);
    let _ = crate::assets_loans::resync_loan_by_journal_entry(ws, &rec.journal_entry_id);
    Ok(rec)
}

/// Returns the full Check Register for the company with live `Issued | Cleared | Voided` status
/// derived from `books_check` events, active bank statement matches, and completed paper reconciliations.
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
                        amount_in_words: format_check_amount_words(p.total_amount).ok(),
                        status,
                        journal_entry_id: p.journal_entry_id,
                        applied_bill_ids: p.applied_bill_ids,
                        payee_address_lines: p.payee_address_lines,
                        bank_name: p.bank_name,
                        micr: p.micr,
                        voucher_doc: None,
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

    #[test]
    fn write_check_v2_settles_multiple_ap_bills_renders_pdf_and_traces_cash_basis_pnl() {
        let dir = tempfile::tempdir().unwrap();
        let ws = BooksWorkspace::create_blank(
            dir.path().join("ap-check-v2"),
            CreateCompanyRequest {
                legal_name: "Prairie Ag Supply".into(),
                company_code: "PRAIRIE".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: Some("100 Main St".into()),
                city: Some("York".into()),
                state: Some("NE".into()),
                postal_code: Some("68467".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-1".into(),
                date: d(2026, 1, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("50000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // Record two open AP vendor bills to the same co-op vendor.
        crate::purchasing::record_vendor_bill(
            &ws,
            crate::purchasing::RecordBillRequest {
                bill_id: "COOP-101".into(),
                date: d(2026, 4, 5),
                due_date: Some(d(2026, 5, 5)),
                vendor_id: "V-COOP".into(),
                vendor_name: "Central Valley Co-op".into(),
                printed_reference: String::new(),
                amount: dec("1200.00"),
                offset_account: Some("6400".into()),
                description: "Off-road diesel fuel".into(),
                receipt_id: None,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        crate::purchasing::record_vendor_bill(
            &ws,
            crate::purchasing::RecordBillRequest {
                bill_id: "COOP-102".into(),
                date: d(2026, 4, 10),
                due_date: Some(d(2026, 5, 10)),
                vendor_id: "V-COOP".into(),
                vendor_name: "Central Valley Co-op".into(),
                printed_reference: String::new(),
                amount: dec("800.00"),
                offset_account: Some("6320".into()),
                description: "Shop & planter parts".into(),
                receipt_id: None,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();

        let payment = WriteCheckV2Request {
            check_id: Some("CHK-COOP-BOTH".into()),
            check_number: None,
            bank_account_code: "1100".into(),
            date: d(2026, 5, 1),
            payee_vendor_id: Some("V-COOP".into()),
            payee_name: "Central Valley Co-op".into(),
            payee_address_lines: vec!["York, NE 68467".into()],
            bank_name: Some("Cornerstone Bank".into()),
            micr: None,
            memo: "April co-op bills".into(),
            lines: vec![],
            apply_to_bills: vec![
                CheckBillApplication {
                    bill_id: "COOP-101".into(),
                    vendor_id: Some("V-COOP".into()),
                    amount: Some(dec("1200.00")),
                },
                CheckBillApplication {
                    bill_id: "COOP-102".into(),
                    vendor_id: Some("V-COOP".into()),
                    amount: Some(dec("800.00")),
                },
            ],
            apply_to_bill_ids: vec![],
            sign_off: owner(),
        };
        let wrong_vendor = WriteCheckV2Request {
            payee_vendor_id: Some("V-FUEL".into()),
            ..payment.clone()
        };
        let error = write_check_v2(&ws, wrong_vendor).unwrap_err();
        assert!(error.to_string().contains("separate check"));
        let chk = write_check_v2(&ws, payment).unwrap();
        assert_eq!(chk.total_amount, dec("2000.00"));
        assert_eq!(
            chk.applied_bill_ids,
            vec!["V-COOP::COOP-101", "V-COOP::COOP-102"]
        );
        let doc = build_voucher_check_doc(&ws, &chk.check_id).unwrap();
        assert_eq!(doc.stub_lines[0].reference, "COOP-101");
        assert_eq!(doc.stub_lines[1].reference, "COOP-102");

        // Both AP bills MUST now be paid (open_amount == 0) and GL AP == 0!
        let bills = crate::purchasing::list_vendor_bills(&ws, d(2026, 12, 31)).unwrap();
        assert_eq!(bills.total_open_bills, Decimal::ZERO);
        assert!(bills.reconciles_to_gl);

        // Voucher check PDF renders valid %PDF- bytes!
        let pdf_bytes = render_check_pdf(&ws, &chk.check_id).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        // Cash-Basis P&L MUST trace BOTH bills ($1,200 fuel + $800 parts = $2,000 total expenses -> net_income = -2000)!
        let cash_pl = crate::reports::compute_cash_basis_income_statement(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
        )
        .unwrap();
        assert_eq!(
            cash_pl.account_balances.get(&AccountCode::from("6400")).copied(),
            Some(dec("1200.00"))
        );
        assert_eq!(
            cash_pl.account_balances.get(&AccountCode::from("6320")).copied(),
            Some(dec("800.00"))
        );
        assert_eq!(cash_pl.net_income, dec("-2000.00"));

        // Also test pay_vendor_bill_v2 with payment_method: "check" emits linked check register entry!
        crate::purchasing::record_vendor_bill(
            &ws,
            crate::purchasing::RecordBillRequest {
                bill_id: "COOP-103".into(),
                date: d(2026, 5, 2),
                due_date: Some(d(2026, 6, 1)),
                vendor_id: "V-COOP".into(),
                vendor_name: "Central Valley Co-op".into(),
                printed_reference: String::new(),
                amount: dec("350.00"),
                offset_account: Some("6320".into()),
                description: "Hydraulic hoses".into(),
                receipt_id: None,
                attachment_id: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        crate::purchasing::pay_vendor_bill_v2(
            &ws,
            crate::purchasing::PayBillV2Request {
                payment_id: "AP-CHK-103".into(),
                bill_id: "COOP-103".into(),
                vendor_id: Some("V-COOP".into()),
                date: d(2026, 5, 10),
                amount: dec("350.00"),
                pay_from_account: "1100".into(),
                reference: "CHK 1002".into(),
                payment_method: Some("check".into()),
                issue_check: true,
                check_number: None,
                sign_off: owner(),
            },
        )
        .unwrap();
        let all_checks = list_checks(&ws).unwrap();
        assert_eq!(all_checks.len(), 2);
        assert_eq!(all_checks[1].check_number, "1002");
        assert_eq!(all_checks[1].total_amount, dec("350.00"));
    }

    #[test]
    fn check_amount_in_words_has_zero_duplicate_dollars_and_supports_batch_print() {
        let words = format_check_amount_words(dec("1250.50")).unwrap();
        assert_eq!(words, "One Thousand Two Hundred Fifty and 50/100 Dollars");
        assert_eq!(
            words.to_ascii_lowercase().matches("dollars").count(),
            1,
            "must never repeat Dollars twice: {words}"
        );

        let no_suffix = check_words_without_dollars_suffix(dec("1250.50")).unwrap();
        assert_eq!(no_suffix, "One Thousand Two Hundred Fifty and 50/100");
        assert!(!no_suffix.to_ascii_lowercase().contains("dollars"));

        let deduped = normalize_check_amount_words(
            "One Thousand Two Hundred Fifty and 50/100 Dollars **** DOLLARS",
        );
        assert_eq!(deduped, "One Thousand Two Hundred Fifty and 50/100 Dollars");
        assert_eq!(deduped.to_ascii_lowercase().matches("dollars").count(), 1);

        let tmp = TempDir::new().unwrap();
        let ws = make_vault(&tmp);
        let c1 = write_check(
            &ws,
            WriteCheckRequest {
                check_id: None,
                check_number: None,
                bank_account_code: "1100".into(),
                date: d(2026, 6, 15),
                payee_vendor_id: None,
                payee_name: "Prairie Vet Clinic".into(),
                memo: "Spring herd work".into(),
                lines: vec![CheckSplitLine {
                    account_code: "6320".into(),
                    amount: dec("1250.50"),
                    memo: "Vaccinations".into(),
                    dimensions: None,
                }],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(
            c1.amount_in_words.as_deref(),
            Some("One Thousand Two Hundred Fifty and 50/100 Dollars")
        );

        let c2 = write_check(
            &ws,
            WriteCheckRequest {
                check_id: None,
                check_number: None,
                bank_account_code: "1100".into(),
                date: d(2026, 6, 16),
                payee_vendor_id: None,
                payee_name: "Central Valley Co-op".into(),
                memo: "Supplies".into(),
                lines: vec![CheckSplitLine {
                    account_code: "6300".into(),
                    amount: dec("400.00"),
                    memo: "Storage".into(),
                    dimensions: None,
                }],
                sign_off: owner(),
            },
        )
        .unwrap();

        let batch = checks_batch(
            &ws,
            ChecksBatchRequest {
                check_ids: vec![c1.check_id.clone(), c2.check_number.clone()],
                bank_account_code: None,
                include_pdf: true,
            },
        )
        .unwrap();
        assert_eq!(batch.count, 2);
        assert_eq!(batch.total_amount, dec("1650.50"));
        assert_eq!(batch.filename, "checks-1001-to-1002.pdf");
        assert_eq!(
            batch.checks[0].amount_in_words,
            "One Thousand Two Hundred Fifty and 50/100 Dollars"
        );
        let pdf_bytes = base64::engine::general_purpose::STANDARD
            .decode(batch.pdf_base64.as_deref().expect("batch pdf"))
            .unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-1.7"));
    }

    #[test]
    fn void_ap_check_reopens_applied_bills_and_hydrates_vendor_address_on_direct_checks() {
        let tmp = TempDir::new().unwrap();
        let ws = make_vault(&tmp);
        crate::assets_loans::upsert_vendor_tax_profile(
            &ws,
            crate::assets_loans::UpsertVendorTaxProfileRequest {
                vendor_id: "V-COOP".into(), legal_name: "Heartland Farmers Co-op".into(),
                tin_or_ein: "42-1234567".into(),
                entity_type: crate::assets_loans::VendorEntityType::Partnership,
                track_1099: false, form_1099_type: crate::assets_loans::Form1099Type::Nec,
                is_attorney_or_medical: false, address: Some("800 Co-op Way, Boone, IA 50036".into()),
                w9_on_file: true, sign_off: owner(),
            },
        )
        .unwrap();

        let direct = write_check(
            &ws,
            WriteCheckRequest {
                check_id: None, check_number: None, bank_account_code: "1100".into(),
                date: d(2026, 6, 5), payee_vendor_id: Some("V-COOP".into()),
                payee_name: "Heartland Farmers Co-op".into(), memo: "Shop supplies".into(),
                lines: vec![CheckSplitLine { account_code: "6320".into(), amount: dec("150.00"), memo: "Filter kit".into(), dimensions: None }],
                sign_off: owner(),
            },
        )
        .unwrap();
        let vdoc = build_voucher_check_doc(&ws, &direct.check_id).unwrap();
        assert_eq!(vdoc.payee_address_lines, vec!["800 Co-op Way", "Boone, IA 50036"]);
        assert_eq!(vdoc.stub_lines[0].reference, "CHK-1001");

        crate::purchasing::record_vendor_bill(
            &ws,
            crate::purchasing::RecordBillRequest {
                bill_id: "COOP-501".into(), date: d(2026, 6, 10), due_date: Some(d(2026, 7, 10)),
                vendor_id: "V-COOP".into(), vendor_name: "Heartland Farmers Co-op".into(),
                printed_reference: "INV-501".into(), amount: dec("900.00"),
                offset_account: Some("6320".into()), description: "Seed treatment".into(),
                receipt_id: None, attachment_id: None, sign_off: owner(),
            },
        )
        .unwrap();
        let ap_chk = write_check_v2(
            &ws,
            WriteCheckV2Request {
                check_id: None, check_number: None, bank_account_code: "1100".into(),
                date: d(2026, 6, 12), payee_vendor_id: Some("V-COOP".into()),
                payee_name: "Heartland Farmers Co-op".into(), memo: "Pay INV-501".into(),
                lines: vec![], apply_to_bills: vec![], apply_to_bill_ids: vec!["COOP-501".into()],
                payee_address_lines: vec![], bank_name: None, micr: None, sign_off: owner(),
            },
        )
        .unwrap();
        let voucher = build_voucher_check_doc(&ws, &ap_chk.check_id).unwrap();
        assert_eq!(voucher.stub_lines[0].reference, "INV-501");
        assert_eq!(list_vendor_bills(&ws, d(2026, 6, 30)).unwrap().total_open_bills, Decimal::ZERO);

        let voided = void_check(
            &ws,
            VoidCheckRequest {
                check_id: ap_chk.check_id.clone(), void_date: d(2026, 6, 14),
                reason: "Lost in mail".into(), sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(voided.status, CheckStatus::Voided);

        let after_void = list_vendor_bills(&ws, d(2026, 6, 30)).unwrap();
        assert_eq!(after_void.total_open_bills, dec("900.00"));
        assert!(after_void.reconciles_to_gl);
        let ap_stream = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()), aggregate_type: Some("ap".to_string()),
            aggregate_id: Some("V-COOP::COOP-501".to_string()),
            event_type: Some("ap.payment_reversed".to_string()), ..Default::default()
        }).unwrap();
        assert_eq!(ap_stream.len(), 1);
    }
}
