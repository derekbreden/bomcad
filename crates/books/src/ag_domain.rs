//! Agricultural Farm Domain Engine (Callahan Farm / Schedule F / Form 4835 / 1099-PATR / CCC Loans).
//!
//! Provides event-sourced, double-entry-backed workflows for row-crop & livestock operations:
//! - On-farm grain bin harvest inventory & bushel tracking (zero premature revenue recognition)
//! - Grain elevator scale tickets with moisture/shrink/drying/storage/checkoff gross-up and
//!   IRC § 453 deferred-payment installment sale AR routing
//! - Grain marketing contracts (Cash Forward, Basis, Hedge-to-Arrive, Deferred Payment)
//! - Co-op Patronage Dividends (IRS Form 1099-PATR: cash + qualified retained equity `1820` +
//!   nonqualified memo + IRC § 199A(g) DPAD pass-through) and equity redemption
//! - USDA FSA / CCC Commodity Marketing Loans (Balance Sheet liability vs IRC § 77 income
//!   election, repayment with Marketing Loan Gain `MLG`, LDP, and commodity forfeiture)
//! - 50/50 Crop-Share Landlord Leases & Splits (Form 4835 — exempt from 1099-MISC Box 1)

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, AccountType, DimensionTags, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FiscalPeriod, JournalEntry, JournalLine, accounts,
};

use crate::accounts::{
    AccountRole, build_finance_engine, load_accounts_catalog, require_active_account,
    resolve_account_by_role, small_biz_accounts,
};
use crate::builds_sales::{CreateInvoiceV2Request, InvoiceLineV2, create_customer_invoice};
use crate::tax_payroll::ensure_system_books_account;
use crate::types::{
    ActionSignOff, BOOKS_WRITER_ID, date_to_utc, de_decimal_flex, de_opt_decimal_flex, round_ccy,
};
use crate::vault::BooksWorkspace;

/// Agricultural Program Payments (USDA MLG / LDP / ARC / PLC — Schedule F Line 4a/4b).
pub const AG_PROGRAM_PAYMENTS_ACCOUNT: &str = "4140";
/// CCC Commodity Loans Forfeited (Schedule F Line 5b / 5c).
pub const CCC_LOANS_FORFEITED_ACCOUNT: &str = "4151";
/// Informational Schedule F Line 5b account for forfeited CCC loans already reported under IRC § 77 (Line 5c = $0.00).
pub const CCC_SEC77_FORFEITED_MEMO_ACCOUNT: &str = "4153";
/// Equity memo offset paired with `4153` so IRC § 77 CCC forfeitures keep total equity and Schedule F Line 9 unchanged.
pub const CCC_SEC77_FORFEITED_OFFSET_ACCOUNT: &str = "3950";
/// Grain & Crop Inventory account carrying IRC § 77 redeemed commodity tax basis (IRS Pub. 225).
pub const GRAIN_COMMODITY_BASIS_ACCOUNT: &str = "1350";

fn default_checking() -> String {
    small_biz_accounts::CHECKING.to_string()
}

fn default_true() -> bool {
    true
}

fn resolve_or_ensure(
    ws: &BooksWorkspace,
    sign_off: &ActionSignOff,
    role: AccountRole,
    fallback_code: &str,
    fallback_name: &str,
    acct_type: AccountType,
    hint: Option<&str>,
) -> ErpResult<AccountCode> {
    let code = resolve_account_by_role(ws, role, fallback_code)?;
    let catalog = load_accounts_catalog(ws)?;
    if !catalog.contains_key(&code) {
        ensure_system_books_account(
            ws,
            sign_off,
            code.as_str(),
            fallback_name,
            acct_type,
            role,
            hint,
        )?;
    }
    Ok(code)
}

fn resolve_grain_revenue_account(
    ws: &BooksWorkspace,
    sign_off: &ActionSignOff,
    commodity: &str,
    explicit: Option<&str>,
) -> ErpResult<AccountCode> {
    let catalog = load_accounts_catalog(ws)?;
    if let Some(code_str) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(require_active_account(&catalog, code_str)?.code);
    }
    let low = commodity.trim().to_ascii_lowercase();
    let preferred: &[&str] = if low.contains("corn") {
        &["4010", "4120", "4000"]
    } else if low.contains("soy") || low.contains("bean") {
        &["4020", "4120", "4000"]
    } else if low.contains("wheat") {
        &["4030", "4120", "4000"]
    } else {
        &["4120", "4010", "4000"]
    };
    for code_str in preferred {
        let ac = AccountCode::from(*code_str);
        if let Some(acct) = catalog.get(&ac)
            && acct.active
            && acct.account_type == AccountType::Revenue
        {
            return Ok(ac);
        }
    }
    resolve_or_ensure(
        ws,
        sign_off,
        AccountRole::Revenue,
        accounts::PRODUCT_REVENUE,
        "Grain & Commodity Sales",
        AccountType::Revenue,
        Some("Schedule F Line 2"),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrainDeductionKind {
    Drying,
    Storage,
    Checkoff,
    Hauling,
    Other,
}

fn resolve_grain_deduction_account(
    ws: &BooksWorkspace,
    sign_off: &ActionSignOff,
    kind: GrainDeductionKind,
    explicit: Option<&str>,
) -> ErpResult<AccountCode> {
    let catalog = load_accounts_catalog(ws)?;
    if let Some(code_str) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(require_active_account(&catalog, code_str)?.code);
    }
    let preferred: &[&str] = match kind {
        GrainDeductionKind::Drying => &["6325", "6270", "6180", "6330", "6329"],
        GrainDeductionKind::Storage => &["6270", "6180", "6330", "6329"],
        GrainDeductionKind::Checkoff => &["6320", "6329", "6180", "6330"],
        GrainDeductionKind::Hauling => &["6180", "6330", "6270", "6329"],
        GrainDeductionKind::Other => &["6329", "6180", "6330", "6270", "6320"],
    };
    for code_str in preferred {
        let ac = AccountCode::from(*code_str);
        if let Some(acct) = catalog.get(&ac)
            && acct.active
            && acct.account_type == AccountType::Expense
        {
            return Ok(ac);
        }
    }
    ensure_system_books_account(
        ws,
        sign_off,
        small_biz_accounts::SHIPPING_FREIGHT,
        "Grain Drying, Storage & Freight",
        AccountType::Expense,
        AccountRole::Expense,
        Some("Schedule F Line 18 / 27"),
    )?;
    Ok(AccountCode::from(small_biz_accounts::SHIPPING_FREIGHT))
}

// ============================================================================
// 1. Grain Bins, Scale Tickets & Marketing / IRC § 453 Deferred Contracts
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrainBinDepositRequest {
    pub deposit_id: String,
    pub date: NaiveDate,
    pub bin_id: String,
    pub commodity: String,
    pub crop_year: i32,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub gross_bushels: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub moisture_pct: Option<Decimal>,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub shrink_bushels: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub net_bushels: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_tract: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrainBinDepositRecord {
    pub deposit_id: String,
    pub date: NaiveDate,
    pub bin_id: String,
    pub commodity: String,
    pub crop_year: i32,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_bushels: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub moisture_pct: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub shrink_bushels: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_bushels: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_tract: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrainBinSummary {
    pub bin_id: String,
    pub commodity: String,
    pub crop_year: i32,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_deposited_bushels: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_sold_bushels: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub on_hand_bushels: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub weighted_moisture_pct: Option<Decimal>,
}

/// Records harvested grain stored in an on-farm bin (physical bushel inventory, zero GL revenue).
pub fn record_grain_bin_deposit(
    ws: &BooksWorkspace,
    req: GrainBinDepositRequest,
) -> ErpResult<GrainBinDepositRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.grain.deposit")?;
    let did = req.deposit_id.trim();
    if did.is_empty() || req.bin_id.trim().is_empty() || req.commodity.trim().is_empty() {
        return Err(ErpError::Validation(
            "deposit_id, bin_id, and commodity must not be empty".into(),
        ));
    }
    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_grain_bin".to_string()),
        aggregate_id: Some(did.to_string()),
        event_type: Some("books.ag.grain_deposited".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior.into_iter().next() {
        return Ok(serde_json::from_value(ev.payload)?);
    }
    if req.gross_bushels <= Decimal::ZERO || req.shrink_bushels < Decimal::ZERO {
        return Err(ErpError::Validation(
            "gross_bushels must be positive and shrink_bushels non-negative".into(),
        ));
    }
    let net_bushels = req
        .net_bushels
        .unwrap_or_else(|| (req.gross_bushels - req.shrink_bushels).max(Decimal::ZERO))
        .round_dp(3);
    if net_bushels <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "net_bushels must be positive".into(),
        ));
    }

    let rec = GrainBinDepositRecord {
        deposit_id: did.to_string(),
        date: req.date,
        bin_id: req.bin_id.trim().to_string(),
        commodity: req.commodity.trim().to_ascii_lowercase(),
        crop_year: req.crop_year,
        gross_bushels: req.gross_bushels.round_dp(3),
        moisture_pct: req.moisture_pct.map(|m| m.round_dp(2)),
        shrink_bushels: req.shrink_bushels.round_dp(3),
        net_bushels,
        field_tract: req
            .field_tract
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        enterprise_tag: req
            .enterprise_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_grain_bin",
        did,
        "books.ag.grain_deposited",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrainContractKind {
    CashForward,
    Basis,
    HedgeToArrive,
    #[serde(alias = "deferred_payment_sec451d", alias = "deferred_payment")]
    DeferredPaymentSec453,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertGrainContractRequest {
    pub contract_id: String,
    pub buyer_name: String,
    pub commodity: String,
    pub crop_year: i32,
    pub contract_kind: GrainContractKind,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub contracted_bushels: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub futures_price: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub basis: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub cash_price: Option<Decimal>,
    pub delivery_start: NaiveDate,
    pub delivery_end: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_payment_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrainContractRecord {
    pub contract_id: String,
    pub buyer_name: String,
    pub commodity: String,
    pub crop_year: i32,
    pub contract_kind: GrainContractKind,
    #[serde(with = "rust_decimal::serde::str")]
    pub contracted_bushels: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub delivered_bushels: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_bushels: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub futures_price: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub basis: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub cash_price: Option<Decimal>,
    pub delivery_start: NaiveDate,
    pub delivery_end: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_payment_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    pub notes: String,
    pub status: String,
}

/// Persists or updates a grain marketing / basis / IRC § 453 deferred-payment contract.
pub fn upsert_grain_contract(
    ws: &BooksWorkspace,
    req: UpsertGrainContractRequest,
) -> ErpResult<GrainContractRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.grain.contract.upsert")?;
    let cid = req.contract_id.trim();
    if cid.is_empty() || req.buyer_name.trim().is_empty() || req.commodity.trim().is_empty() {
        return Err(ErpError::Validation(
            "contract_id, buyer_name, and commodity must not be empty".into(),
        ));
    }
    if req.contracted_bushels <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "contracted_bushels must be positive".into(),
        ));
    }
    if req.delivery_end < req.delivery_start {
        return Err(ErpError::Validation(
            "delivery_end cannot precede delivery_start".into(),
        ));
    }
    let cash_price = req.cash_price.or_else(|| match (req.futures_price, req.basis) {
        (Some(f), Some(b)) => Some((f + b).round_dp(4)),
        _ => None,
    });
    let rec = GrainContractRecord {
        contract_id: cid.to_string(),
        buyer_name: req.buyer_name.trim().to_string(),
        commodity: req.commodity.trim().to_ascii_lowercase(),
        crop_year: req.crop_year,
        contract_kind: req.contract_kind,
        contracted_bushels: req.contracted_bushels.round_dp(3),
        delivered_bushels: Decimal::ZERO,
        remaining_bushels: req.contracted_bushels.round_dp(3),
        futures_price: req.futures_price.map(|v| v.round_dp(4)),
        basis: req.basis.map(|v| v.round_dp(4)),
        cash_price: cash_price.map(|v| v.round_dp(4)),
        delivery_start: req.delivery_start,
        delivery_end: req.delivery_end,
        deferred_payment_date: req.deferred_payment_date,
        enterprise_tag: req
            .enterprise_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        notes: req.notes.trim().to_string(),
        status: "open".to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_grain_contract",
        cid,
        "books.ag.grain_contract_upserted",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.delivery_start));
    ws.store().append(&[ev])?;
    Ok(rec)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordGrainScaleTicketRequest {
    pub ticket_id: String,
    pub date: NaiveDate,
    #[serde(default = "default_elevator_id")]
    pub elevator_customer_id: String,
    pub elevator_name: String,
    pub commodity: String,
    pub crop_year: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_id: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub gross_bushels: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub moisture_pct: Option<Decimal>,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub shrink_bushels: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub net_bushels: Option<Decimal>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub price_per_bushel: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub drying_charge: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub storage_charge: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub checkoff_assessment: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub hauling_deduction: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub other_deductions: Decimal,
    /// When set, books an IRC § 453 deferred-payment installment AR settlement due on this date
    /// so cash-basis revenue waits until payment clears in the deferred year.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_payment_date: Option<NaiveDate>,
    #[serde(default = "default_checking")]
    pub deposit_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deduction_expense_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_tract: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_elevator_id() -> String {
    "C-ELEVATOR".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrainScaleTicketRecord {
    pub ticket_id: String,
    pub date: NaiveDate,
    pub elevator_customer_id: String,
    pub elevator_name: String,
    pub commodity: String,
    pub crop_year: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_bushels: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub moisture_pct: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub shrink_bushels: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_bushels: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_per_bushel: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_proceeds: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub drying_charge: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub storage_charge: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub checkoff_assessment: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub hauling_deduction: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub other_deductions: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_deductions: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_settlement_amount: Decimal,
    pub is_deferred_payment: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_payment_date: Option<NaiveDate>,
    pub revenue_account: AccountCode,
    pub deduction_expense_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_id: Option<String>,
    pub journal_entry_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_tract: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub section_77_basis_bushels_relieved: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub section_77_basis_relieved: Decimal,
    pub notes: String,
}

/// Returns `(remaining_bushels, remaining_basis_amount)` of redeemed IRC § 77 CCC commodity
/// tax basis currently carried in `1350` (`GRAIN_COMMODITY_BASIS_ACCOUNT`) for `commodity`.
pub fn remaining_section_77_grain_basis(
    ws: &BooksWorkspace,
    commodity: &str,
) -> ErpResult<(Decimal, Decimal)> {
    let target = commodity.trim().to_ascii_lowercase();
    if target.is_empty() {
        return Ok((Decimal::ZERO, Decimal::ZERO));
    }
    let ccy = ws.currency();
    let loans: BTreeMap<String, CccLoanRecord> = list_ccc_loans(ws)?
        .into_iter()
        .map(|l| (l.loan_id.clone(), l))
        .collect();
    let settlements = list_ccc_loan_settlements(ws, None)?;
    let engine = build_finance_engine(ws)?;
    let reversed_je_ids: BTreeSet<String> = engine
        .load_journal_entries(ws.store(), ws.company())?
        .into_iter()
        .filter_map(|e| e.reverses_entry_id)
        .collect();

    let mut basis_bushels = Decimal::ZERO;
    let mut basis_amount = Decimal::ZERO;
    for s in settlements {
        if s.settlement_kind != CccSettlementKind::CashRepayment {
            continue;
        }
        if !s.journal_entry_id.is_empty() && reversed_je_ids.contains(&s.journal_entry_id) {
            continue;
        }
        let Some(loan) = loans.get(&s.loan_id) else {
            continue;
        };
        if loan.tax_election != CccLoanTaxElection::Section77Income
            || !loan.commodity.eq_ignore_ascii_case(&target)
            || loan.principal_amount <= Decimal::ZERO
            || s.cash_amount <= Decimal::ZERO
        {
            continue;
        }
        let bu = if s.redeemed_basis_bushels > Decimal::ZERO {
            s.redeemed_basis_bushels
        } else {
            (loan.pledged_bushels * s.principal_retired / loan.principal_amount).round_dp(3)
        };
        basis_bushels += bu;
        basis_amount = round_ccy(basis_amount + s.cash_amount, ccy);
    }

    for ticket in list_grain_tickets(ws, None)? {
        if !ticket.commodity.eq_ignore_ascii_case(&target) {
            continue;
        }
        let basis_je_id = format!("GRAIN-BASIS-{}", ticket.ticket_id);
        if (!ticket.journal_entry_id.is_empty()
            && reversed_je_ids.contains(&ticket.journal_entry_id))
            || reversed_je_ids.contains(&basis_je_id)
        {
            continue;
        }
        if ticket.section_77_basis_bushels_relieved > Decimal::ZERO
            || ticket.section_77_basis_relieved > Decimal::ZERO
        {
            basis_bushels =
                (basis_bushels - ticket.section_77_basis_bushels_relieved).max(Decimal::ZERO);
            basis_amount = round_ccy(
                (basis_amount - ticket.section_77_basis_relieved).max(Decimal::ZERO),
                ccy,
            );
        }
    }

    Ok((basis_bushels.round_dp(3), round_ccy(basis_amount, ccy)))
}

/// Records an elevator grain scale-ticket settlement with full IRS Schedule F gross-up:
/// grosses up revenue (`net_bushels * price_per_bushel`) and deducts drying/storage/checkoff/hauling
/// separately; routes IRC § 453 deferred payments through AR (`1200`) so Cash-Basis P&L defers
/// tax recognition until actual receipt.
pub fn record_grain_scale_ticket(
    ws: &BooksWorkspace,
    req: RecordGrainScaleTicketRequest,
) -> ErpResult<GrainScaleTicketRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.grain.ticket.record")?;
    let tid = req.ticket_id.trim();
    if tid.is_empty() || req.elevator_name.trim().is_empty() || req.commodity.trim().is_empty() {
        return Err(ErpError::Validation(
            "ticket_id, elevator_name, and commodity must not be empty".into(),
        ));
    }
    if let Some(existing) = list_grain_tickets(ws, None)?
        .into_iter()
        .find(|t| t.ticket_id == tid)
    {
        return Ok(existing);
    }

    let ccy = ws.currency();
    if req.gross_bushels <= Decimal::ZERO || req.price_per_bushel <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "gross_bushels and price_per_bushel must be positive".into(),
        ));
    }
    if req.shrink_bushels < Decimal::ZERO
        || req.drying_charge < Decimal::ZERO
        || req.storage_charge < Decimal::ZERO
        || req.checkoff_assessment < Decimal::ZERO
        || req.hauling_deduction < Decimal::ZERO
        || req.other_deductions < Decimal::ZERO
    {
        return Err(ErpError::Validation(
            "shrink and dockage/deduction charges cannot be negative".into(),
        ));
    }

    let net_bushels = req
        .net_bushels
        .unwrap_or_else(|| (req.gross_bushels - req.shrink_bushels).max(Decimal::ZERO))
        .round_dp(3);
    if net_bushels <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "net_bushels must be positive".into(),
        ));
    }

    let gross_proceeds = round_ccy(net_bushels * req.price_per_bushel, ccy);
    let drying = round_ccy(req.drying_charge, ccy);
    let storage = round_ccy(req.storage_charge, ccy);
    let checkoff = round_ccy(req.checkoff_assessment, ccy);
    let hauling = round_ccy(req.hauling_deduction, ccy);
    let other_ded = round_ccy(req.other_deductions, ccy);
    let total_deductions = round_ccy(drying + storage + checkoff + hauling + other_ded, ccy);
    let net_settlement = round_ccy(gross_proceeds - total_deductions, ccy);
    if net_settlement <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "grain ticket '{tid}' net_settlement_amount ({net_settlement}) must be positive (gross {gross_proceeds} - deductions {total_deductions})"
        )));
    }

    let rev_acct = resolve_grain_revenue_account(
        ws,
        &req.sign_off,
        &req.commodity,
        req.revenue_account.as_deref(),
    )?;
    let mut primary_ded_acct: Option<AccountCode> = None;
    let mut resolved_deductions: Vec<(&'static str, Decimal, &'static str, AccountCode)> = Vec::new();
    for (label, amt, hint, kind) in [
        (
            "Grain drying dockage",
            drying,
            "Schedule F Line 32 (Grain Drying)",
            GrainDeductionKind::Drying,
        ),
        (
            "Elevator storage charges",
            storage,
            "Schedule F Line 27 (Storage & Warehousing)",
            GrainDeductionKind::Storage,
        ),
        (
            "Commodity checkoff assessment",
            checkoff,
            "Schedule F Line 32 (Checkoff Assessment)",
            GrainDeductionKind::Checkoff,
        ),
        (
            "Grain hauling / freight",
            hauling,
            "Schedule F Line 18 (Freight & Trucking)",
            GrainDeductionKind::Hauling,
        ),
        (
            "Other elevator deductions",
            other_ded,
            "Schedule F Line 32 (Elevator Deductions)",
            GrainDeductionKind::Other,
        ),
    ] {
        if amt > Decimal::ZERO {
            let acct = resolve_grain_deduction_account(
                ws,
                &req.sign_off,
                kind,
                req.deduction_expense_account.as_deref(),
            )?;
            if primary_ded_acct.is_none() {
                primary_ded_acct = Some(acct.clone());
            }
            resolved_deductions.push((label, amt, hint, acct));
        }
    }
    let ded_acct = match primary_ded_acct {
        Some(a) => a,
        None => resolve_grain_deduction_account(
            ws,
            &req.sign_off,
            GrainDeductionKind::Other,
            req.deduction_expense_account.as_deref(),
        )?,
    };

    let commodity_norm = req.commodity.trim().to_ascii_lowercase();
    let ent_tag = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| Some(commodity_norm.clone()));
    let field_tract = req
        .field_tract
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut base_dims = DimensionTags::new()
        .with_tax_line_hint("Schedule F Line 2 (Grain & Commodity Sales)")
        .with_custom("grain_ticket_id", tid)
        .with_custom("commodity", &commodity_norm)
        .with_custom("crop_year", req.crop_year.to_string())
        .with_custom("net_bushels", net_bushels.to_string())
        .with_custom("unit", "bu");
    if let Some(ref e) = ent_tag {
        base_dims = base_dims.with_enterprise(e.clone());
    }
    if let Some(ref ft) = field_tract {
        base_dims = base_dims.with_field_tract(ft.clone());
    }

    let (rem_basis_bu, rem_basis_amt) = remaining_section_77_grain_basis(ws, &commodity_norm)?;
    let (relieved_bushels, basis_relieved) =
        if rem_basis_bu > Decimal::ZERO && rem_basis_amt > Decimal::ZERO {
            let bu = net_bushels.min(rem_basis_bu).round_dp(3);
            let amt = if bu >= rem_basis_bu {
                rem_basis_amt
            } else {
                round_ccy(rem_basis_amt * bu / rem_basis_bu, ccy)
            };
            (bu, amt)
        } else {
            (Decimal::ZERO, Decimal::ZERO)
        };
    if basis_relieved > Decimal::ZERO {
        ensure_system_books_account(
            ws,
            &req.sign_off,
            GRAIN_COMMODITY_BASIS_ACCOUNT,
            "Grain & Crop Inventory",
            AccountType::Asset,
            AccountRole::Inventory,
            Some("IRC § 77 Redeemed Commodity Tax Basis (IRS Pub. 225)"),
        )?;
    }
    let mut basis_dims = base_dims.clone();
    basis_dims.custom.remove("net_bushels");
    if relieved_bushels > Decimal::ZERO {
        basis_dims.custom.insert(
            "section_77_basis_bushels".to_string(),
            relieved_bushels.to_string(),
        );
    }

    let (invoice_id, journal_entry_id) = if let Some(defer_date) = req.deferred_payment_date {
        let mut inv_lines = vec![InvoiceLineV2 {
            part_id: format!("GRAIN-{}", commodity_norm.to_ascii_uppercase()),
            description: format!(
                "{net_bushels} bu {commodity_norm} @ {} (Scale Ticket {tid})",
                req.price_per_bushel
            ),
            quantity: net_bushels,
            unit_price: req.price_per_bushel,
            is_service: false,
            revenue_account: Some(rev_acct.as_str().to_string()),
            deduction_expense_account: None,
            dimensions: Some(base_dims.clone()),
            option_label: None,
        }];
        for (label, amt, hint, line_ded_acct) in &resolved_deductions {
            let mut d_dims = base_dims.clone().with_tax_line_hint(*hint);
            d_dims
                .custom
                .insert("dockage_kind".to_string(), (*label).to_string());
            inv_lines.push(InvoiceLineV2 {
                part_id: String::new(),
                description: format!("{label} ({tid})"),
                quantity: Decimal::ONE,
                unit_price: -*amt,
                is_service: true,
                revenue_account: None,
                deduction_expense_account: Some(line_ded_acct.as_str().to_string()),
                dimensions: Some(d_dims),
                option_label: None,
            });
        }
        let inv = create_customer_invoice(
            ws,
            CreateInvoiceV2Request {
                invoice_id: format!("GRAIN-DEF-{tid}"),
                date: req.date,
                due_date: Some(defer_date),
                customer_id: req.elevator_customer_id.trim().to_string(),
                customer_name: req.elevator_name.trim().to_string(),
                shipment_id: None,
                estimate_id: None,
                selected_option_index: None,
                customer_po: Some(tid.to_string()),
                revenue_account: Some(rev_acct.as_str().to_string()),
                lines: inv_lines,
                dimensions: Some(base_dims),
                tax_amount: Some(Decimal::ZERO),
                tax_note: format!(
                    "IRC § 453 Deferred Payment Grain Settlement — payment due {defer_date}"
                ),
                sign_off: req.sign_off.clone(),
            },
        )?;
        if basis_relieved > Decimal::ZERO {
            let basis_entry = JournalEntry {
                id: format!("GRAIN-BASIS-{tid}"),
                company: ws.company().clone(),
                posting_date: req.date,
                document_date: req.date,
                period: FiscalPeriod::from_date(req.date),
                reference: format!("GRAIN-BASIS:{tid}:INV:{}", inv.invoice_id),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(
                        rev_acct.clone(),
                        basis_relieved,
                        ccy,
                        format!(
                            "IRC § 77 redeemed CCC grain basis relief — ticket {tid} ({relieved_bushels} bu {commodity_norm})"
                        ),
                    )
                    .with_dimensions(basis_dims.clone()),
                    JournalLine::credit(
                        GRAIN_COMMODITY_BASIS_ACCOUNT,
                        basis_relieved,
                        ccy,
                        format!(
                            "Relieve IRC § 77 CCC grain basis — ticket {tid} ({relieved_bushels} bu {commodity_norm})"
                        ),
                    )
                    .with_dimensions(basis_dims),
                ],
                posted_by: actor.id.clone(),
            };
            let engine = build_finance_engine(ws)?;
            engine.post_journal(ws.store(), &actor, basis_entry)?;
        }
        (Some(inv.invoice_id), inv.journal_entry_id)
    } else {
        let catalog = load_accounts_catalog(ws)?;
        let dep_acct = require_active_account(&catalog, &req.deposit_account)?;
        let mut je_lines = vec![
            JournalLine::debit(
                dep_acct.code,
                net_settlement,
                ccy,
                format!(
                    "Net elevator settlement {} ({}) — {} bu {}",
                    tid,
                    req.elevator_name.trim(),
                    net_bushels,
                    commodity_norm
                ),
            )
            .with_dimensions(base_dims.clone()),
            JournalLine::credit(
                rev_acct.clone(),
                gross_proceeds,
                ccy,
                format!(
                    "Gross grain sale {} — {} bu {} @ {}",
                    tid, net_bushels, commodity_norm, req.price_per_bushel
                ),
            )
            .with_dimensions(base_dims.clone()),
        ];
        for (label, amt, hint, line_ded_acct) in &resolved_deductions {
            je_lines.push(
                JournalLine::debit(
                    line_ded_acct.clone(),
                    *amt,
                    ccy,
                    format!("{label} — ticket {tid}"),
                )
                .with_dimensions(base_dims.clone().with_tax_line_hint(*hint)),
            );
        }
        if basis_relieved > Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    rev_acct.clone(),
                    basis_relieved,
                    ccy,
                    format!(
                        "IRC § 77 redeemed CCC grain basis relief — ticket {tid} ({relieved_bushels} bu {commodity_norm})"
                    ),
                )
                .with_dimensions(basis_dims.clone()),
            );
            je_lines.push(
                JournalLine::credit(
                    GRAIN_COMMODITY_BASIS_ACCOUNT,
                    basis_relieved,
                    ccy,
                    format!(
                        "Relieve IRC § 77 CCC grain basis — ticket {tid} ({relieved_bushels} bu {commodity_norm})"
                    ),
                )
                .with_dimensions(basis_dims),
            );
        }
        let entry = JournalEntry {
            id: format!("GRAIN-TKT-{tid}"),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("GRAIN-TKT:{tid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: je_lines,
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        (None, posted.entry.id)
    };

    let rec = GrainScaleTicketRecord {
        ticket_id: tid.to_string(),
        date: req.date,
        elevator_customer_id: req.elevator_customer_id.trim().to_string(),
        elevator_name: req.elevator_name.trim().to_string(),
        commodity: commodity_norm,
        crop_year: req.crop_year,
        bin_id: req
            .bin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        contract_id: req
            .contract_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        gross_bushels: req.gross_bushels.round_dp(3),
        moisture_pct: req.moisture_pct.map(|m| m.round_dp(2)),
        shrink_bushels: req.shrink_bushels.round_dp(3),
        net_bushels,
        price_per_bushel: req.price_per_bushel.round_dp(4),
        gross_proceeds,
        drying_charge: drying,
        storage_charge: storage,
        checkoff_assessment: checkoff,
        hauling_deduction: hauling,
        other_deductions: other_ded,
        total_deductions,
        net_settlement_amount: net_settlement,
        is_deferred_payment: req.deferred_payment_date.is_some(),
        deferred_payment_date: req.deferred_payment_date,
        revenue_account: rev_acct,
        deduction_expense_account: ded_acct,
        invoice_id,
        journal_entry_id,
        enterprise_tag: ent_tag,
        field_tract,
        section_77_basis_bushels_relieved: relieved_bushels,
        section_77_basis_relieved: basis_relieved,
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_grain_ticket",
        tid,
        "books.ag.grain_ticket_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

/// Lists all recorded grain scale tickets, optionally filtered by `tax_year`.
pub fn list_grain_tickets(
    ws: &BooksWorkspace,
    tax_year: Option<i32>,
) -> ErpResult<Vec<GrainScaleTicketRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_grain_ticket".to_string()),
        event_type: Some("books.ag.grain_ticket_recorded".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut out = Vec::new();
    for ev in events {
        let rec: GrainScaleTicketRecord = serde_json::from_value(ev.payload)?;
        if tax_year.is_none_or(|y| rec.date.year() == y) {
            out.push(rec);
        }
    }
    Ok(out)
}

/// Computes live on-farm grain bin inventory balances (deposits minus delivered scale tickets).
pub fn list_grain_bins(ws: &BooksWorkspace) -> ErpResult<Vec<GrainBinSummary>> {
    let dep_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_grain_bin".to_string()),
        event_type: Some("books.ag.grain_deposited".to_string()),
        ..Default::default()
    })?;
    let tickets = list_grain_tickets(ws, None)?;

    struct BinAcc {
        bin_id: String,
        commodity: String,
        crop_year: i32,
        deposited: Decimal,
        sold: Decimal,
        moist_num: Decimal,
        moist_den: Decimal,
    }
    let mut map: BTreeMap<(String, String, i32), BinAcc> = BTreeMap::new();
    for ev in dep_events {
        let d: GrainBinDepositRecord = serde_json::from_value(ev.payload)?;
        let key = (d.bin_id.clone(), d.commodity.clone(), d.crop_year);
        let acc = map.entry(key).or_insert(BinAcc {
            bin_id: d.bin_id,
            commodity: d.commodity,
            crop_year: d.crop_year,
            deposited: Decimal::ZERO,
            sold: Decimal::ZERO,
            moist_num: Decimal::ZERO,
            moist_den: Decimal::ZERO,
        });
        acc.deposited += d.net_bushels;
        if let Some(m) = d.moisture_pct {
            acc.moist_num += m * d.net_bushels;
            acc.moist_den += d.net_bushels;
        }
    }
    for t in tickets {
        if let Some(bin_id) = t.bin_id {
            let key = (bin_id.clone(), t.commodity.clone(), t.crop_year);
            let acc = map.entry(key).or_insert(BinAcc {
                bin_id,
                commodity: t.commodity,
                crop_year: t.crop_year,
                deposited: Decimal::ZERO,
                sold: Decimal::ZERO,
                moist_num: Decimal::ZERO,
                moist_den: Decimal::ZERO,
            });
            acc.sold += t.net_bushels;
        }
    }

    Ok(map
        .into_values()
        .map(|a| GrainBinSummary {
            bin_id: a.bin_id,
            commodity: a.commodity,
            crop_year: a.crop_year,
            total_deposited_bushels: a.deposited.round_dp(3),
            total_sold_bushels: a.sold.round_dp(3),
            on_hand_bushels: (a.deposited - a.sold).round_dp(3),
            weighted_moisture_pct: if a.moist_den > Decimal::ZERO {
                Some((a.moist_num / a.moist_den).round_dp(2))
            } else {
                None
            },
        })
        .collect())
}

/// Lists all grain marketing contracts with live delivered/remaining bushels from scale tickets.
pub fn list_grain_contracts(ws: &BooksWorkspace) -> ErpResult<Vec<GrainContractRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_grain_contract".to_string()),
        event_type: Some("books.ag.grain_contract_upserted".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut map: BTreeMap<String, GrainContractRecord> = BTreeMap::new();
    for ev in events {
        let rec: GrainContractRecord = serde_json::from_value(ev.payload)?;
        map.insert(rec.contract_id.clone(), rec);
    }
    for t in list_grain_tickets(ws, None)? {
        if let Some(ref cid) = t.contract_id
            && let Some(c) = map.get_mut(cid)
        {
            c.delivered_bushels = (c.delivered_bushels + t.net_bushels).round_dp(3);
            c.remaining_bushels = (c.contracted_bushels - c.delivered_bushels)
                .max(Decimal::ZERO)
                .round_dp(3);
            if c.remaining_bushels.is_zero() {
                c.status = "fulfilled".to_string();
            } else if c.delivered_bushels > Decimal::ZERO {
                c.status = "partially_delivered".to_string();
            }
        }
    }
    Ok(map.into_values().collect())
}

// ============================================================================
// 2. Co-op Patronage Dividends (Form 1099-PATR) & Retained Equity Redemption
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordPatronageDividendRequest {
    pub dividend_id: String,
    pub date: NaiveDate,
    pub tax_year: i32,
    pub coop_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coop_tin: Option<String>,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub cash_amount: Decimal,
    /// Qualified written notice of allocation (taxable on 1099-PATR Box 1, capitalized to `1820`).
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub qualified_retained_equity: Decimal,
    /// Nonqualified allocation (Box 5 — NOT taxable until cash redemption).
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub nonqualified_retained_equity: Decimal,
    /// IRC § 199A(g) Domestic Production Activities Deduction pass-through (1099-PATR Box 6).
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub section_199a_g_dpad: Decimal,
    #[serde(default = "default_checking")]
    pub deposit_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatronageDividendRecord {
    pub dividend_id: String,
    pub date: NaiveDate,
    pub tax_year: i32,
    pub coop_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coop_tin: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub cash_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub qualified_retained_equity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub nonqualified_retained_equity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub taxable_patronage_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub section_199a_g_dpad: Decimal,
    pub patronage_income_account: AccountCode,
    pub retained_equity_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    pub notes: String,
}

/// Records an agricultural cooperative patronage dividend (IRS Form 1099-PATR):
/// `Dr 1100 Cash + Dr 1820 Co-op Retained Equity / Cr 4130 Cooperative Distributions`,
/// while memo-tracking nonqualified equity and IRC § 199A(g) DPAD pass-through.
pub fn record_patronage_dividend(
    ws: &BooksWorkspace,
    req: RecordPatronageDividendRequest,
) -> ErpResult<PatronageDividendRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.patronage.record")?;
    let did = req.dividend_id.trim();
    if did.is_empty() || req.coop_name.trim().is_empty() {
        return Err(ErpError::Validation(
            "dividend_id and coop_name must not be empty".into(),
        ));
    }
    if let Some(existing) = list_patronage_dividends(ws, None)?
        .into_iter()
        .find(|p| p.dividend_id == did)
    {
        return Ok(existing);
    }

    let ccy = ws.currency();
    let cash = round_ccy(req.cash_amount, ccy);
    let qual_eq = round_ccy(req.qualified_retained_equity, ccy);
    let nonqual_eq = round_ccy(req.nonqualified_retained_equity, ccy);
    let dpad = round_ccy(req.section_199a_g_dpad, ccy);
    if cash < Decimal::ZERO
        || qual_eq < Decimal::ZERO
        || nonqual_eq < Decimal::ZERO
        || dpad < Decimal::ZERO
    {
        return Err(ErpError::Validation(
            "patronage dividend amounts cannot be negative".into(),
        ));
    }
    let taxable_income = round_ccy(cash + qual_eq, ccy);
    if taxable_income.is_zero() && nonqual_eq.is_zero() && dpad.is_zero() {
        return Err(ErpError::Validation(
            "patronage dividend requires at least one positive amount".into(),
        ));
    }

    let patr_acct = resolve_or_ensure(
        ws,
        &req.sign_off,
        AccountRole::PatronageIncome,
        small_biz_accounts::COOP_PATRONAGE_DIVIDENDS,
        "Cooperative Distributions",
        AccountType::Revenue,
        Some("Schedule F Line 3a / Form 1099-PATR"),
    )?;
    ensure_system_books_account(
        ws,
        &req.sign_off,
        small_biz_accounts::COOP_RETAINED_EQUITY,
        "Co-op Retained Equity Investment",
        AccountType::Asset,
        AccountRole::Other,
        Some("Form 1099-PATR Retained Equity"),
    )?;
    let eq_acct = AccountCode::from(small_biz_accounts::COOP_RETAINED_EQUITY);

    let mut journal_entry_id = None;
    if taxable_income > Decimal::ZERO {
        let catalog = load_accounts_catalog(ws)?;
        let dep_acct = require_active_account(&catalog, &req.deposit_account)?;
        let mut dims = DimensionTags::new()
            .with_tax_line_hint("Schedule F Line 3a (Cooperative Distributions — 1099-PATR)")
            .with_custom("patronage_dividend_id", did)
            .with_custom("coop_name", req.coop_name.trim())
            .with_custom("section_199a_g_dpad", dpad.to_string());
        if let Some(ref ent) = req
            .enterprise_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            dims = dims.with_enterprise(*ent);
        }
        let mut lines = Vec::new();
        if cash > Decimal::ZERO {
            lines.push(
                JournalLine::debit(
                    dep_acct.code,
                    cash,
                    ccy,
                    format!("1099-PATR cash patronage — {} ({})", req.coop_name.trim(), did),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if qual_eq > Decimal::ZERO {
            lines.push(
                JournalLine::debit(
                    eq_acct.clone(),
                    qual_eq,
                    ccy,
                    format!(
                        "1099-PATR qualified retained equity — {} ({})",
                        req.coop_name.trim(),
                        did
                    ),
                )
                .with_dimensions(dims.clone()),
            );
        }
        lines.push(
            JournalLine::credit(
                patr_acct.clone(),
                taxable_income,
                ccy,
                format!("1099-PATR taxable patronage income — {}", req.coop_name.trim()),
            )
            .with_dimensions(dims),
        );
        let entry = JournalEntry {
            id: format!("PATR-{did}"),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("PATR:{did}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        journal_entry_id = Some(posted.entry.id);
    }

    let rec = PatronageDividendRecord {
        dividend_id: did.to_string(),
        date: req.date,
        tax_year: req.tax_year,
        coop_name: req.coop_name.trim().to_string(),
        coop_tin: req
            .coop_tin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        cash_amount: cash,
        qualified_retained_equity: qual_eq,
        nonqualified_retained_equity: nonqual_eq,
        taxable_patronage_income: taxable_income,
        section_199a_g_dpad: dpad,
        patronage_income_account: patr_acct,
        retained_equity_account: eq_acct,
        journal_entry_id,
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_patronage",
        did,
        "books.ag.patronage_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedeemCoopEquityRequest {
    pub redemption_id: String,
    pub date: NaiveDate,
    pub coop_name: String,
    /// Tax-free return of previously taxed qualified equity (`Dr Bank / Cr 1820`).
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub qualified_redemption_amount: Decimal,
    /// Taxable redemption of prior nonqualified allocation (`Dr Bank / Cr 4130`).
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub nonqualified_redemption_amount: Decimal,
    #[serde(default = "default_checking")]
    pub deposit_account: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoopEquityRedemptionRecord {
    pub redemption_id: String,
    pub date: NaiveDate,
    pub coop_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qualified_redemption_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub nonqualified_redemption_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cash_received: Decimal,
    pub journal_entry_id: String,
    pub notes: String,
}

/// Redeems co-op retained equity revolvement checks: qualified redemptions reduce `1820` tax-free
/// while nonqualified redemptions recognize `4130` patronage income.
pub fn redeem_coop_equity(
    ws: &BooksWorkspace,
    req: RedeemCoopEquityRequest,
) -> ErpResult<CoopEquityRedemptionRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.patronage.redeem")?;
    let rid = req.redemption_id.trim();
    if rid.is_empty() || req.coop_name.trim().is_empty() {
        return Err(ErpError::Validation(
            "redemption_id and coop_name must not be empty".into(),
        ));
    }
    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_patronage".to_string()),
        aggregate_id: Some(rid.to_string()),
        event_type: Some("books.ag.coop_equity_redeemed".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior.into_iter().next() {
        return Ok(serde_json::from_value(ev.payload)?);
    }

    let ccy = ws.currency();
    let qual = round_ccy(req.qualified_redemption_amount, ccy);
    let nonqual = round_ccy(req.nonqualified_redemption_amount, ccy);
    let total = round_ccy(qual + nonqual, ccy);
    if qual < Decimal::ZERO || nonqual < Decimal::ZERO || total <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "redemption amounts must be non-negative with positive total".into(),
        ));
    }

    ensure_system_books_account(
        ws,
        &req.sign_off,
        small_biz_accounts::COOP_RETAINED_EQUITY,
        "Co-op Retained Equity Investment",
        AccountType::Asset,
        AccountRole::Other,
        Some("Form 1099-PATR Retained Equity"),
    )?;
    let patr_acct = resolve_or_ensure(
        ws,
        &req.sign_off,
        AccountRole::PatronageIncome,
        small_biz_accounts::COOP_PATRONAGE_DIVIDENDS,
        "Cooperative Distributions",
        AccountType::Revenue,
        Some("Schedule F Line 3a / Form 1099-PATR"),
    )?;
    let catalog = load_accounts_catalog(ws)?;
    let dep_acct = require_active_account(&catalog, &req.deposit_account)?;

    let mut lines = vec![JournalLine::debit(
        dep_acct.code,
        total,
        ccy,
        format!("Co-op equity revolvement — {} ({})", req.coop_name.trim(), rid),
    )];
    if qual > Decimal::ZERO {
        lines.push(
            JournalLine::credit(
                small_biz_accounts::COOP_RETAINED_EQUITY,
                qual,
                ccy,
                format!("Tax-free qualified equity redemption — {}", req.coop_name.trim()),
            )
            .with_dimensions(
                DimensionTags::new()
                    .with_tax_line_hint("Non-taxable return of qualified co-op equity basis"),
            ),
        );
    }
    if nonqual > Decimal::ZERO {
        lines.push(
            JournalLine::credit(
                patr_acct,
                nonqual,
                ccy,
                format!("Taxable nonqualified equity redemption — {}", req.coop_name.trim()),
            )
            .with_dimensions(
                DimensionTags::new()
                    .with_tax_line_hint("Schedule F Line 3a (Nonqualified Co-op Equity Redemption)"),
            ),
        );
    }
    let entry = JournalEntry {
        id: format!("PATR-RED-{rid}"),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("PATR-RED:{rid}"),
        source_event_id: None,
        reverses_entry_id: None,
        lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let posted = engine.post_journal(ws.store(), &actor, entry)?;

    let rec = CoopEquityRedemptionRecord {
        redemption_id: rid.to_string(),
        date: req.date,
        coop_name: req.coop_name.trim().to_string(),
        qualified_redemption_amount: qual,
        nonqualified_redemption_amount: nonqual,
        total_cash_received: total,
        journal_entry_id: posted.entry.id,
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_patronage",
        rid,
        "books.ag.coop_equity_redeemed",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

pub fn list_patronage_dividends(
    ws: &BooksWorkspace,
    tax_year: Option<i32>,
) -> ErpResult<Vec<PatronageDividendRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_patronage".to_string()),
        event_type: Some("books.ag.patronage_recorded".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut out = Vec::new();
    for ev in events {
        let rec: PatronageDividendRecord = serde_json::from_value(ev.payload)?;
        if tax_year.is_none_or(|y| rec.tax_year == y) {
            out.push(rec);
        }
    }
    Ok(out)
}

/// Lists all recorded cooperative retained-equity redemptions, optionally filtered by `tax_year`.
pub fn list_coop_equity_redemptions(
    ws: &BooksWorkspace,
    tax_year: Option<i32>,
) -> ErpResult<Vec<CoopEquityRedemptionRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_patronage".to_string()),
        event_type: Some("books.ag.coop_equity_redeemed".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut out = Vec::new();
    for ev in events {
        let rec: CoopEquityRedemptionRecord = serde_json::from_value(ev.payload)?;
        if tax_year.is_none_or(|y| rec.date.year() == y) {
            out.push(rec);
        }
    }
    Ok(out)
}

// ============================================================================
// 3. USDA FSA / CCC Commodity Marketing Loans (Balance Sheet vs IRC § 77)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CccLoanTaxElection {
    /// Default non-election: treated as Balance Sheet loan (`2500` / `LoanPayable`); zero Schedule F income on origination.
    #[default]
    LoanLiability,
    /// IRC § 77 election: treated as Schedule F Line 5a taxable income (`4150`) upon receipt.
    #[serde(alias = "section_77_income")]
    Section77Income,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordCccLoanRequest {
    pub loan_id: String,
    pub date: NaiveDate,
    pub maturity_date: NaiveDate,
    pub commodity: String,
    pub crop_year: i32,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub pledged_bushels: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub loan_rate_per_bushel: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub principal_amount: Option<Decimal>,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub apr_percent: Decimal,
    #[serde(default)]
    pub tax_election: CccLoanTaxElection,
    #[serde(default = "default_checking")]
    pub deposit_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liability_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CccLoanRecord {
    pub loan_id: String,
    pub date: NaiveDate,
    pub maturity_date: NaiveDate,
    pub commodity: String,
    pub crop_year: i32,
    #[serde(with = "rust_decimal::serde::str")]
    pub pledged_bushels: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub loan_rate_per_bushel: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_principal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub apr_percent: Decimal,
    pub tax_election: CccLoanTaxElection,
    pub credit_account: AccountCode,
    pub origination_journal_id: String,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_marketing_loan_gain: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    pub notes: String,
    pub status: String,
}

/// Records a USDA FSA / CCC commodity marketing loan under either Balance Sheet Loan treatment
/// (non-taxable financing) OR IRC § 77 Income Election (`4150`, Schedule F Line 5a).
pub fn record_ccc_loan(
    ws: &BooksWorkspace,
    req: RecordCccLoanRequest,
) -> ErpResult<CccLoanRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.ccc_loan.record")?;
    let lid = req.loan_id.trim();
    if lid.is_empty() || req.commodity.trim().is_empty() {
        return Err(ErpError::Validation(
            "loan_id and commodity must not be empty".into(),
        ));
    }
    if let Some(existing) = list_ccc_loans(ws)?
        .into_iter()
        .find(|l| l.loan_id == lid)
    {
        return Ok(existing);
    }

    let ccy = ws.currency();
    if req.pledged_bushels <= Decimal::ZERO || req.loan_rate_per_bushel <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "pledged_bushels and loan_rate_per_bushel must be positive".into(),
        ));
    }
    let principal = round_ccy(
        req.principal_amount
            .unwrap_or(req.pledged_bushels * req.loan_rate_per_bushel),
        ccy,
    );
    if principal <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "CCC loan principal_amount must be positive".into(),
        ));
    }

    let credit_acct = match req.tax_election {
        CccLoanTaxElection::LoanLiability => {
            if let Some(explicit) = req
                .liability_account
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let catalog = load_accounts_catalog(ws)?;
                require_active_account(&catalog, explicit)?.code
            } else {
                resolve_or_ensure(
                    ws,
                    &req.sign_off,
                    AccountRole::LoanPayable,
                    accounts::LOANS_PAYABLE,
                    "Notes & Loans Payable",
                    AccountType::Liability,
                    Some("CCC Commodity Loan Liability"),
                )?
            }
        }
        CccLoanTaxElection::Section77Income => {
            ensure_system_books_account(
                ws,
                &req.sign_off,
                small_biz_accounts::CCC_COMMODITY_LOANS,
                "CCC Commodity Loans (IRC Sec. 77)",
                AccountType::Revenue,
                AccountRole::Revenue,
                Some("Schedule F Line 5a (CCC Loans Reported Under Election)"),
            )?;
            AccountCode::from(small_biz_accounts::CCC_COMMODITY_LOANS)
        }
    };

    let catalog = load_accounts_catalog(ws)?;
    let dep_acct = require_active_account(&catalog, &req.deposit_account)?;

    let commodity_norm = req.commodity.trim().to_ascii_lowercase();
    let ent_tag = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| Some(commodity_norm.clone()));
    let mut dims = DimensionTags::new()
        .with_tax_line_hint(match req.tax_election {
            CccLoanTaxElection::LoanLiability => "USDA CCC Loan Proceeds (Non-Taxable Balance Sheet Loan)",
            CccLoanTaxElection::Section77Income => "Schedule F Line 5a (CCC Loans Under IRC § 77 Election)",
        })
        .with_custom("ccc_loan_id", lid)
        .with_custom("commodity", &commodity_norm);
    if req.tax_election == CccLoanTaxElection::LoanLiability {
        dims = dims
            .with_class("financing")
            .with_custom("cash_flow_activity", "financing")
            .with_custom("financing_non_income", "true");
    }
    if let Some(ref e) = ent_tag {
        dims = dims.with_enterprise(e.clone());
    }

    let memo = format!(
        "USDA CCC Loan {} ({} bu {} @ {})",
        lid, req.pledged_bushels, commodity_norm, req.loan_rate_per_bushel
    );
    let entry = JournalEntry {
        id: format!("CCC-ORIG-{lid}"),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period: FiscalPeriod::from_date(req.date),
        reference: format!("CCC:{lid}"),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(dep_acct.code, principal, ccy, memo.clone())
                .with_dimensions(dims.clone()),
            JournalLine::credit(credit_acct.clone(), principal, ccy, memo).with_dimensions(dims),
        ],
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    let posted = engine.post_journal(ws.store(), &actor, entry)?;

    let rec = CccLoanRecord {
        loan_id: lid.to_string(),
        date: req.date,
        maturity_date: req.maturity_date,
        commodity: commodity_norm,
        crop_year: req.crop_year,
        pledged_bushels: req.pledged_bushels.round_dp(3),
        loan_rate_per_bushel: req.loan_rate_per_bushel.round_dp(4),
        principal_amount: principal,
        remaining_principal: if req.tax_election == CccLoanTaxElection::LoanLiability {
            principal
        } else {
            Decimal::ZERO
        },
        apr_percent: req.apr_percent,
        tax_election: req.tax_election,
        credit_account: credit_acct,
        origination_journal_id: posted.entry.id,
        total_marketing_loan_gain: Decimal::ZERO,
        enterprise_tag: ent_tag,
        notes: req.notes.trim().to_string(),
        status: "active".to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_ccc_loan",
        lid,
        "books.ag.ccc_loan_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CccSettlementKind {
    CashRepayment,
    LdpPayment,
    CommodityForfeiture,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettleCccLoanRequest {
    pub settlement_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    pub settlement_kind: CccSettlementKind,
    /// Principal settled (for `CashRepayment` / `CommodityForfeiture`).
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub principal_retired: Decimal,
    /// Cash paid to CCC (when `< principal_retired`, difference is taxable Marketing Loan Gain `MLG`).
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub cash_paid_or_received: Decimal,
    #[serde(default, deserialize_with = "de_decimal_flex")]
    pub interest_paid: Decimal,
    #[serde(default = "default_checking")]
    pub bank_account: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CccLoanSettlementRecord {
    pub settlement_id: String,
    pub loan_id: String,
    pub date: NaiveDate,
    pub settlement_kind: CccSettlementKind,
    #[serde(with = "rust_decimal::serde::str")]
    pub principal_retired: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cash_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub interest_paid: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub marketing_loan_gain: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub redeemed_basis_bushels: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub gross_forfeited_line_5b: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub taxable_forfeited_line_5c: Decimal,
    pub journal_entry_id: String,
    pub notes: String,
}

/// Settles a USDA CCC commodity loan via cash repayment (including Marketing Loan Gain when PCP < loan rate),
/// Loan Deficiency Payment (LDP), or commodity forfeiture.
pub fn settle_ccc_loan(
    ws: &BooksWorkspace,
    req: SettleCccLoanRequest,
) -> ErpResult<CccLoanSettlementRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.ccc_loan.settle")?;
    let sid = req.settlement_id.trim();
    if sid.is_empty() {
        return Err(ErpError::Validation("settlement_id must not be empty".into()));
    }
    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_ccc_loan".to_string()),
        event_type: Some("books.ag.ccc_loan_settled".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let prev: CccLoanSettlementRecord = serde_json::from_value(ev.payload)?;
        if prev.settlement_id == sid {
            return Ok(prev);
        }
    }

    let loan = list_ccc_loans(ws)?
        .into_iter()
        .find(|l| l.loan_id == req.loan_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("CCC loan '{}' not found", req.loan_id)))?;

    let ccy = ws.currency();
    let princ_ret = round_ccy(req.principal_retired, ccy);
    let cash = round_ccy(req.cash_paid_or_received, ccy);
    let interest = round_ccy(req.interest_paid, ccy);
    if princ_ret < Decimal::ZERO || cash < Decimal::ZERO || interest < Decimal::ZERO {
        return Err(ErpError::Validation(
            "CCC settlement amounts cannot be negative".into(),
        ));
    }

    ensure_system_books_account(
        ws,
        &req.sign_off,
        AG_PROGRAM_PAYMENTS_ACCOUNT,
        "Agricultural Program Payments (USDA / MLG / LDP)",
        AccountType::Revenue,
        AccountRole::Revenue,
        Some("Schedule F Line 4a/4b (Agricultural Program Payments)"),
    )?;
    let int_acct = resolve_or_ensure(
        ws,
        &req.sign_off,
        AccountRole::LoanInterest,
        accounts::INTEREST_EXPENSE,
        "Interest Expense",
        AccountType::Expense,
        Some("Schedule F Line 21b Operating Interest"),
    )?;
    let catalog = load_accounts_catalog(ws)?;
    let bank_acct = require_active_account(&catalog, &req.bank_account)?;

    let mut dims = DimensionTags::new().with_custom("ccc_loan_id", &loan.loan_id);
    if let Some(ref e) = loan.enterprise_tag {
        dims = dims.with_enterprise(e.clone());
    }

    let mut lines = Vec::new();
    let mut mlg = Decimal::ZERO;
    let mut redeemed_basis_bushels = Decimal::ZERO;
    let mut gross_forfeited_line_5b = Decimal::ZERO;
    let mut taxable_forfeited_line_5c = Decimal::ZERO;
    let mut je_id_prefix = "CCC-SET";

    match req.settlement_kind {
        CccSettlementKind::CashRepayment => {
            if princ_ret <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "principal_retired must be positive for CashRepayment".into(),
                ));
            }
            if loan.tax_election == CccLoanTaxElection::Section77Income {
                if princ_ret > loan.principal_amount {
                    return Err(ErpError::Validation(format!(
                        "principal_retired ({princ_ret}) exceeds original CCC loan principal ({})",
                        loan.principal_amount
                    )));
                }
                if cash <= Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "cash_paid_or_received must be positive when repaying an IRC § 77 CCC loan"
                            .into(),
                    ));
                }
                // Under IRC § 77 and IRS Pub. 225, loan proceeds were already reported on Schedule F
                // Line 5a when received. Cash repayment establishes commodity tax basis in `1350`
                // equal to the cash paid to redeem the grain without debiting revenue `4150`.
                ensure_system_books_account(
                    ws,
                    &req.sign_off,
                    GRAIN_COMMODITY_BASIS_ACCOUNT,
                    "Grain & Crop Inventory",
                    AccountType::Asset,
                    AccountRole::Inventory,
                    Some("IRC § 77 Redeemed Commodity Tax Basis (IRS Pub. 225)"),
                )?;
                redeemed_basis_bushels =
                    (loan.pledged_bushels * princ_ret / loan.principal_amount).round_dp(3);
                let total_cash_out = round_ccy(cash + interest, ccy);
                lines.push(
                    JournalLine::debit(
                        GRAIN_COMMODITY_BASIS_ACCOUNT,
                        cash,
                        ccy,
                        format!(
                            "IRC § 77 redeemed commodity tax basis — CCC loan {}",
                            loan.loan_id
                        ),
                    )
                    .with_dimensions(dims.clone()),
                );
                if interest > Decimal::ZERO {
                    lines.push(
                        JournalLine::debit(
                            int_acct,
                            interest,
                            ccy,
                            format!("CCC loan {} interest paid", loan.loan_id),
                        )
                        .with_dimensions(
                            dims.clone().with_tax_line_hint("Schedule F Line 21b Interest"),
                        ),
                    );
                }
                lines.push(JournalLine::credit(
                    bank_acct.code,
                    total_cash_out,
                    ccy,
                    format!("CCC loan {} repayment outflow", loan.loan_id),
                ));
            } else {
                if princ_ret > loan.remaining_principal {
                    return Err(ErpError::Validation(format!(
                        "principal_retired ({princ_ret}) exceeds remaining CCC loan principal ({})",
                        loan.remaining_principal
                    )));
                }
                mlg = (princ_ret - cash).max(Decimal::ZERO);
                let total_cash_out = round_ccy(cash + interest, ccy);
                lines.push(
                    JournalLine::debit(
                        loan.credit_account.clone(),
                        princ_ret,
                        ccy,
                        format!("Retire CCC loan {} principal", loan.loan_id),
                    )
                    .with_dimensions(dims.clone()),
                );
                if interest > Decimal::ZERO {
                    lines.push(
                        JournalLine::debit(
                            int_acct,
                            interest,
                            ccy,
                            format!("CCC loan {} interest paid", loan.loan_id),
                        )
                        .with_dimensions(
                            dims.clone().with_tax_line_hint("Schedule F Line 21b Interest"),
                        ),
                    );
                }
                if total_cash_out > Decimal::ZERO {
                    lines.push(JournalLine::credit(
                        bank_acct.code,
                        total_cash_out,
                        ccy,
                        format!("CCC loan {} repayment outflow", loan.loan_id),
                    ));
                }
                if mlg > Decimal::ZERO {
                    lines.push(
                        JournalLine::credit(
                            AG_PROGRAM_PAYMENTS_ACCOUNT,
                            mlg,
                            ccy,
                            format!("CCC Marketing Loan Gain (1099-G) — {}", loan.loan_id),
                        )
                        .with_dimensions(
                            dims.clone()
                                .with_tax_line_hint("Schedule F Line 4b (Marketing Loan Gain — 1099-G)"),
                        ),
                    );
                }
            }
        }
        CccSettlementKind::LdpPayment => {
            if cash <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "cash_paid_or_received must be positive for LdpPayment".into(),
                ));
            }
            mlg = cash;
            lines.push(JournalLine::debit(
                bank_acct.code,
                cash,
                ccy,
                format!("USDA Loan Deficiency Payment (LDP) — {}", loan.loan_id),
            ));
            lines.push(
                JournalLine::credit(
                    AG_PROGRAM_PAYMENTS_ACCOUNT,
                    cash,
                    ccy,
                    format!("USDA LDP taxable program payment — {}", loan.loan_id),
                )
                .with_dimensions(
                    dims.clone()
                        .with_tax_line_hint("Schedule F Line 4b (USDA Loan Deficiency Payment)"),
                ),
            );
        }
        CccSettlementKind::CommodityForfeiture => {
            if princ_ret <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "principal_retired must be positive for CommodityForfeiture".into(),
                ));
            }
            if loan.tax_election == CccLoanTaxElection::LoanLiability {
                if princ_ret > loan.remaining_principal {
                    return Err(ErpError::Validation(format!(
                        "principal_retired ({princ_ret}) exceeds remaining CCC loan principal ({})",
                        loan.remaining_principal
                    )));
                }
                ensure_system_books_account(
                    ws,
                    &req.sign_off,
                    CCC_LOANS_FORFEITED_ACCOUNT,
                    "CCC Loans Forfeited",
                    AccountType::Revenue,
                    AccountRole::Revenue,
                    Some("Schedule F Line 5b (CCC Loans Forfeited)"),
                )?;
                lines.push(
                    JournalLine::debit(
                        loan.credit_account.clone(),
                        princ_ret,
                        ccy,
                        format!("Clear forfeited CCC loan {}", loan.loan_id),
                    )
                    .with_dimensions(dims.clone()),
                );
                lines.push(
                    JournalLine::credit(
                        CCC_LOANS_FORFEITED_ACCOUNT,
                        princ_ret,
                        ccy,
                        format!("CCC loan forfeited (Schedule F Line 5b) — {}", loan.loan_id),
                    )
                    .with_dimensions(
                        dims.clone()
                            .with_tax_line_hint("Schedule F Line 5b (CCC Loans Forfeited)"),
                    ),
                );
                gross_forfeited_line_5b = princ_ret;
                taxable_forfeited_line_5c = princ_ret;
            } else {
                if princ_ret > loan.principal_amount {
                    return Err(ErpError::Validation(format!(
                        "principal_retired ({princ_ret}) exceeds original CCC loan principal ({})",
                        loan.principal_amount
                    )));
                }
                // IRC § 77 loan proceeds were taxed on Line 5a at origination. Forfeiture reports
                // the gross forfeited loan on Schedule F Line 5b while keeping Line 5c at $0.00.
                ensure_system_books_account(
                    ws,
                    &req.sign_off,
                    CCC_SEC77_FORFEITED_MEMO_ACCOUNT,
                    "CCC Loans Forfeited (Already Reported Under IRC § 77)",
                    AccountType::Equity,
                    AccountRole::Equity,
                    Some("Schedule F Line 5b (CCC Loans Forfeited — Already Reported Under IRC § 77)"),
                )?;
                ensure_system_books_account(
                    ws,
                    &req.sign_off,
                    CCC_SEC77_FORFEITED_OFFSET_ACCOUNT,
                    "IRC § 77 CCC Forfeiture Informational Offset",
                    AccountType::Equity,
                    AccountRole::Equity,
                    Some("Informational offset for IRC § 77 CCC loan forfeited (already reported on Schedule F Line 5a)"),
                )?;
                lines.push(
                    JournalLine::debit(
                        CCC_SEC77_FORFEITED_OFFSET_ACCOUNT,
                        princ_ret,
                        ccy,
                        format!(
                            "IRC § 77 CCC forfeiture informational offset (already reported on Line 5a) — {}",
                            loan.loan_id
                        ),
                    )
                    .with_dimensions(dims.clone()),
                );
                lines.push(
                    JournalLine::credit(
                        CCC_SEC77_FORFEITED_MEMO_ACCOUNT,
                        princ_ret,
                        ccy,
                        format!(
                            "CCC loan forfeited — already reported under IRC § 77 (Schedule F Line 5b; Line 5c = $0.00) — {}",
                            loan.loan_id
                        ),
                    )
                    .with_dimensions(dims.clone().with_tax_line_hint(
                        "Schedule F Line 5b (CCC Loans Forfeited — Already Reported Under IRC § 77)",
                    )),
                );
                gross_forfeited_line_5b = princ_ret;
                taxable_forfeited_line_5c = Decimal::ZERO;
                je_id_prefix = "JE-CCC-FORF";
            }
        }
    }

    let journal_entry_id = if lines.is_empty() {
        String::new()
    } else {
        let entry = JournalEntry {
            id: format!("{je_id_prefix}-{sid}"),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("CCC-SET:{}:{}", loan.loan_id, sid),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        engine.post_journal(ws.store(), &actor, entry)?.entry.id
    };

    let rec = CccLoanSettlementRecord {
        settlement_id: sid.to_string(),
        loan_id: loan.loan_id.clone(),
        date: req.date,
        settlement_kind: req.settlement_kind,
        principal_retired: princ_ret,
        cash_amount: cash,
        interest_paid: interest,
        marketing_loan_gain: mlg,
        redeemed_basis_bushels,
        gross_forfeited_line_5b,
        taxable_forfeited_line_5c,
        journal_entry_id,
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_ccc_loan",
        &loan.loan_id,
        "books.ag.ccc_loan_settled",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

pub fn list_ccc_loans(ws: &BooksWorkspace) -> ErpResult<Vec<CccLoanRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_ccc_loan".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let ccy = ws.currency();
    let mut map: BTreeMap<String, CccLoanRecord> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "books.ag.ccc_loan_recorded" => {
                let rec: CccLoanRecord = serde_json::from_value(ev.payload)?;
                map.insert(rec.loan_id.clone(), rec);
            }
            "books.ag.ccc_loan_settled" => {
                let s: CccLoanSettlementRecord = serde_json::from_value(ev.payload)?;
                if let Some(loan) = map.get_mut(&s.loan_id) {
                    loan.total_marketing_loan_gain =
                        round_ccy(loan.total_marketing_loan_gain + s.marketing_loan_gain, ccy);
                    if s.settlement_kind != CccSettlementKind::LdpPayment {
                        loan.remaining_principal =
                            round_ccy((loan.remaining_principal - s.principal_retired).max(Decimal::ZERO), ccy);
                        if loan.remaining_principal.is_zero() {
                            loan.status = match s.settlement_kind {
                                CccSettlementKind::CommodityForfeiture => "forfeited".to_string(),
                                _ => "settled".to_string(),
                            };
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(map.into_values().collect())
}

/// Lists all recorded USDA CCC commodity loan settlements (Cash Repayment/MLG, LDP, Forfeiture),
/// optionally filtered by `loan_id`.
pub fn list_ccc_loan_settlements(
    ws: &BooksWorkspace,
    loan_id: Option<&str>,
) -> ErpResult<Vec<CccLoanSettlementRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_ccc_loan".to_string()),
        event_type: Some("books.ag.ccc_loan_settled".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let filter_id = loan_id.map(str::trim).filter(|s| !s.is_empty());
    let mut out = Vec::new();
    for ev in events {
        let rec: CccLoanSettlementRecord = serde_json::from_value(ev.payload)?;
        if filter_id.is_none_or(|id| rec.loan_id == id) {
            out.push(rec);
        }
    }
    Ok(out)
}

// ============================================================================
// 4. 50/50 Crop-Share Landlord Leases & Splits (IRS Form 4835 — Exempt 1099-MISC)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertCropShareLeaseRequest {
    pub lease_id: String,
    pub landlord_id: String,
    pub landlord_name: String,
    pub field_tract: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub acres: Decimal,
    /// Operator's percentage share (e.g. `50` for 50/50 or `66.67` for 2/3-1/3).
    #[serde(deserialize_with = "de_decimal_flex")]
    pub operator_share_pct: Decimal,
    /// Landlord's percentage share (must sum with `operator_share_pct` to `100`).
    #[serde(deserialize_with = "de_decimal_flex")]
    pub landlord_share_pct: Decimal,
    #[serde(default = "default_true")]
    pub share_input_expenses: bool,
    pub start_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<NaiveDate>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CropShareLeaseRecord {
    pub lease_id: String,
    pub landlord_id: String,
    pub landlord_name: String,
    pub field_tract: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub acres: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operator_share_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub landlord_share_pct: Decimal,
    pub share_input_expenses: bool,
    pub start_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<NaiveDate>,
    pub form_1099_misc_exempt: bool,
    pub tax_reporting_form: String,
    pub notes: String,
}

pub fn upsert_crop_share_lease(
    ws: &BooksWorkspace,
    req: UpsertCropShareLeaseRequest,
) -> ErpResult<CropShareLeaseRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.crop_share.lease.upsert")?;
    let lid = req.lease_id.trim();
    if lid.is_empty() || req.landlord_name.trim().is_empty() || req.field_tract.trim().is_empty() {
        return Err(ErpError::Validation(
            "lease_id, landlord_name, and field_tract must not be empty".into(),
        ));
    }
    if req.acres <= Decimal::ZERO {
        return Err(ErpError::Validation("acres must be positive".into()));
    }
    if req.operator_share_pct <= Decimal::ZERO
        || req.landlord_share_pct <= Decimal::ZERO
        || (req.operator_share_pct + req.landlord_share_pct).round_dp(2) != Decimal::from(100)
    {
        return Err(ErpError::Validation(
            "operator_share_pct and landlord_share_pct must be positive and sum to 100".into(),
        ));
    }

    let rec = CropShareLeaseRecord {
        lease_id: lid.to_string(),
        landlord_id: req.landlord_id.trim().to_string(),
        landlord_name: req.landlord_name.trim().to_string(),
        field_tract: req.field_tract.trim().to_string(),
        acres: req.acres.round_dp(2),
        operator_share_pct: req.operator_share_pct.round_dp(2),
        landlord_share_pct: req.landlord_share_pct.round_dp(2),
        share_input_expenses: req.share_input_expenses,
        start_date: req.start_date,
        end_date: req.end_date,
        form_1099_misc_exempt: true,
        tax_reporting_form:
            "IRS Form 4835 (Farm Rental Income and Expenses — Crop Share; Exempt from 1099-MISC Box 1)"
                .to_string(),
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_crop_share",
        lid,
        "books.ag.crop_share_lease_upserted",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.start_date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

pub fn list_crop_share_leases(ws: &BooksWorkspace) -> ErpResult<Vec<CropShareLeaseRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_crop_share".to_string()),
        event_type: Some("books.ag.crop_share_lease_upserted".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut map: BTreeMap<String, CropShareLeaseRecord> = BTreeMap::new();
    for ev in events {
        let rec: CropShareLeaseRecord = serde_json::from_value(ev.payload)?;
        map.insert(rec.lease_id.clone(), rec);
    }
    Ok(map.into_values().collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CropShareEntryKind {
    GrainSale,
    SharedInputExpense,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordCropShareSplitRequest {
    pub split_id: String,
    pub lease_id: String,
    pub date: NaiveDate,
    pub entry_kind: CropShareEntryKind,
    pub item_description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub total_amount: Decimal,
    /// Operator's P&L account (e.g. `4010` Corn Sales or `6150` Seed / `6160` Fertilizer).
    pub operator_account: String,
    #[serde(default = "default_checking")]
    pub settlement_account: String,
    #[serde(default = "default_true")]
    pub post_operator_share_to_ledger: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CropShareSplitRecord {
    pub split_id: String,
    pub lease_id: String,
    pub landlord_id: String,
    pub landlord_name: String,
    pub field_tract: String,
    pub date: NaiveDate,
    pub entry_kind: CropShareEntryKind,
    pub item_description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operator_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub landlord_amount: Decimal,
    pub operator_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<String>,
    pub form_1099_misc_exempt: bool,
    pub notes: String,
}

/// Records a 50/50 (or custom-ratio) crop-share revenue or shared-input split, posting ONLY the
/// operator's share to the farm's GL while recording the landlord's Form 4835 share separately.
pub fn record_crop_share_split(
    ws: &BooksWorkspace,
    req: RecordCropShareSplitRequest,
) -> ErpResult<CropShareSplitRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.crop_share.split.record")?;
    let sid = req.split_id.trim();
    if sid.is_empty() || req.item_description.trim().is_empty() {
        return Err(ErpError::Validation(
            "split_id and item_description must not be empty".into(),
        ));
    }
    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_crop_share".to_string()),
        event_type: Some("books.ag.crop_share_split_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let prev: CropShareSplitRecord = serde_json::from_value(ev.payload)?;
        if prev.split_id == sid {
            return Ok(prev);
        }
    }

    let lease = list_crop_share_leases(ws)?
        .into_iter()
        .find(|l| l.lease_id == req.lease_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("crop-share lease '{}' not found", req.lease_id)))?;

    let ccy = ws.currency();
    let total = round_ccy(req.total_amount, ccy);
    if total <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "crop-share total_amount must be positive".into(),
        ));
    }
    let operator_amount = round_ccy(total * lease.operator_share_pct / Decimal::from(100), ccy);
    let landlord_amount = round_ccy(total - operator_amount, ccy);

    let catalog = load_accounts_catalog(ws)?;
    let op_acct = require_active_account(&catalog, &req.operator_account)?;

    let mut journal_entry_id = None;
    if req.post_operator_share_to_ledger && operator_amount > Decimal::ZERO {
        let settle_acct = require_active_account(&catalog, &req.settlement_account)?;
        let mut dims = DimensionTags::new()
            .with_field_tract(lease.field_tract.clone())
            .with_custom("crop_share_lease_id", &lease.lease_id)
            .with_custom("crop_share_landlord", &lease.landlord_name)
            .with_custom("form_1099_misc_exempt", "true");
        if let Some(ref ent) = req
            .enterprise_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            dims = dims.with_enterprise(*ent);
        }
        let memo = format!(
            "Crop-share ({}% operator) {} — {} [{}]",
            lease.operator_share_pct,
            req.item_description.trim(),
            lease.field_tract,
            sid
        );
        let lines = match req.entry_kind {
            CropShareEntryKind::GrainSale => vec![
                JournalLine::debit(settle_acct.code, operator_amount, ccy, memo.clone())
                    .with_dimensions(dims.clone()),
                JournalLine::credit(op_acct.code.clone(), operator_amount, ccy, memo)
                    .with_dimensions(
                        dims.with_tax_line_hint("Schedule F Line 2 (Operator Crop-Share Proceeds)"),
                    ),
            ],
            CropShareEntryKind::SharedInputExpense => vec![
                JournalLine::debit(op_acct.code.clone(), operator_amount, ccy, memo.clone())
                    .with_dimensions(
                        dims.clone()
                            .with_tax_line_hint("Schedule F Shared Input (Operator Share)"),
                    ),
                JournalLine::credit(settle_acct.code, operator_amount, ccy, memo)
                    .with_dimensions(dims),
            ],
        };
        let entry = JournalEntry {
            id: format!("CSHARE-{sid}"),
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("CSHARE:{}:{}", lease.lease_id, sid),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let posted = engine.post_journal(ws.store(), &actor, entry)?;
        journal_entry_id = Some(posted.entry.id);
    }

    let rec = CropShareSplitRecord {
        split_id: sid.to_string(),
        lease_id: lease.lease_id.clone(),
        landlord_id: lease.landlord_id,
        landlord_name: lease.landlord_name,
        field_tract: lease.field_tract,
        date: req.date,
        entry_kind: req.entry_kind,
        item_description: req.item_description.trim().to_string(),
        total_amount: total,
        operator_amount,
        landlord_amount,
        operator_account: op_acct.code,
        journal_entry_id,
        form_1099_misc_exempt: true,
        notes: req.notes.trim().to_string(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_ag_crop_share",
        &lease.lease_id,
        "books.ag.crop_share_split_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CropShareLandlordStatement {
    pub lease: CropShareLeaseRecord,
    pub tax_year: i32,
    #[serde(with = "rust_decimal::serde::str")]
    pub landlord_gross_crop_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub landlord_shared_input_expenses: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub landlord_net_form_4835_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operator_gross_crop_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operator_shared_input_expenses: Decimal,
    pub splits: Vec<CropShareSplitRecord>,
    pub irs_compliance_note: String,
}

/// Generates an annual Form 4835 landlord statement summarizing crop-share revenue & shared inputs.
pub fn crop_share_landlord_statement(
    ws: &BooksWorkspace,
    lease_id: &str,
    tax_year: i32,
) -> ErpResult<CropShareLandlordStatement> {
    crop_share_statement(ws, lease_id, crate::types::calendar_year(tax_year)?)
}

pub(crate) fn crop_share_statement(
    ws: &BooksWorkspace,
    lease_id: &str,
    dates: std::ops::RangeInclusive<NaiveDate>,
) -> ErpResult<CropShareLandlordStatement> {
    let lease = list_crop_share_leases(ws)?
        .into_iter()
        .find(|l| l.lease_id == lease_id.trim())
        .ok_or_else(|| ErpError::NotFound(format!("crop-share lease '{lease_id}' not found")))?;

    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_crop_share".to_string()),
        aggregate_id: Some(lease.lease_id.clone()),
        event_type: Some("books.ag.crop_share_split_recorded".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let ccy = ws.currency();
    let mut splits = Vec::new();
    let mut ll_rev = Decimal::ZERO;
    let mut ll_exp = Decimal::ZERO;
    let mut op_rev = Decimal::ZERO;
    let mut op_exp = Decimal::ZERO;

    for ev in events {
        let s: CropShareSplitRecord = serde_json::from_value(ev.payload)?;
        if !dates.contains(&s.date) {
            continue;
        }
        match s.entry_kind {
            CropShareEntryKind::GrainSale => {
                ll_rev += s.landlord_amount;
                op_rev += s.operator_amount;
            }
            CropShareEntryKind::SharedInputExpense => {
                ll_exp += s.landlord_amount;
                op_exp += s.operator_amount;
            }
        }
        splits.push(s);
    }

    Ok(CropShareLandlordStatement {
        lease,
        tax_year: dates.end().year(),
        landlord_gross_crop_income: round_ccy(ll_rev, ccy),
        landlord_shared_input_expenses: round_ccy(ll_exp, ccy),
        landlord_net_form_4835_income: round_ccy(ll_rev - ll_exp, ccy),
        operator_gross_crop_income: round_ccy(op_rev, ccy),
        operator_shared_input_expenses: round_ccy(op_exp, ccy),
        splits,
        irs_compliance_note: "Crop-Share Arrangement (IRS Form 4835) — Landlord's share of crop sales and shared expenses is reported on Form 4835 and is EXEMPT from Form 1099-MISC Box 1 rent reporting per Treas. Reg. § 1.6041-3.".to_string(),
    })
}

/// Lists all recorded crop-share splits, optionally filtered by `lease_id` and/or `tax_year`.
pub fn list_crop_share_splits(
    ws: &BooksWorkspace,
    lease_id: Option<&str>,
    tax_year: Option<i32>,
) -> ErpResult<Vec<CropShareSplitRecord>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_crop_share".to_string()),
        event_type: Some("books.ag.crop_share_split_recorded".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let filter_lease = lease_id.map(str::trim).filter(|s| !s.is_empty());
    let mut out = Vec::new();
    for ev in events {
        let rec: CropShareSplitRecord = serde_json::from_value(ev.payload)?;
        if filter_lease.is_some_and(|id| rec.lease_id != id) {
            continue;
        }
        if tax_year.is_some_and(|y| rec.date.year() != y) {
            continue;
        }
        out.push(rec);
    }
    Ok(out)
}

/// Generates Form 4835 landlord statements for ALL active crop-share leases in `tax_year`.
pub fn list_crop_share_statements(
    ws: &BooksWorkspace,
    tax_year: i32,
) -> ErpResult<Vec<CropShareLandlordStatement>> {
    let leases = list_crop_share_leases(ws)?;
    let mut out = Vec::with_capacity(leases.len());
    for lease in leases {
        out.push(crop_share_landlord_statement(ws, &lease.lease_id, tax_year)?);
    }
    Ok(out)
}

// ============================================================================
// 5. Enterprise Acreage Registry (`$/Acre` Economics on Enterprise P&L)
// ============================================================================

const ENTERPRISE_ACRES_DDL: &str = "
    CREATE TABLE IF NOT EXISTS books_enterprise_acres (
        enterprise TEXT PRIMARY KEY,
        acres TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
";

/// Stored acreage allocation for a farm enterprise (e.g. `"Honeycrisp Orchard" -> "42"` acres)
/// used to compute `$/Acre` economics on Enterprise P&L reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseAcresRecord {
    pub enterprise: String,
    pub acres: String,
    pub updated_at: String,
}

/// Request to set (or clear when `acres == 0`) the acreage for a farm enterprise.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetEnterpriseAcresRequest {
    pub enterprise: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub acres: Decimal,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn read_enterprise_acres_from_conn(
    conn: &rusqlite::Connection,
) -> ErpResult<Vec<EnterpriseAcresRecord>> {
    let exists: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'books_enterprise_acres')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| ErpError::Storage(format!("failed checking books_enterprise_acres: {e}")))?;
    if exists == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT enterprise, acres, updated_at FROM books_enterprise_acres ORDER BY enterprise COLLATE NOCASE ASC",
        )
        .map_err(|e| ErpError::Storage(format!("failed querying books_enterprise_acres: {e}")))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(EnterpriseAcresRecord {
                enterprise: r.get(0)?,
                acres: r.get(1)?,
                updated_at: r.get(2)?,
            })
        })
        .map_err(|e| ErpError::Storage(format!("failed mapping books_enterprise_acres: {e}")))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(
            row.map_err(|e| ErpError::Storage(format!("failed reading books_enterprise_acres: {e}")))?,
        );
    }
    Ok(out)
}

fn write_enterprise_acres_to_conn(
    conn: &rusqlite::Connection,
    enterprise: &str,
    acres: Decimal,
    acres_str: &str,
    updated_at: &str,
) -> ErpResult<()> {
    conn.execute_batch(ENTERPRISE_ACRES_DDL)
        .map_err(|e| ErpError::Storage(format!("failed creating books_enterprise_acres: {e}")))?;
    if acres.is_zero() {
        conn.execute(
            "DELETE FROM books_enterprise_acres WHERE enterprise = ?1",
            rusqlite::params![enterprise],
        )
        .map_err(|e| ErpError::Storage(format!("failed deleting enterprise acres: {e}")))?;
    } else {
        conn.execute(
            "INSERT INTO books_enterprise_acres (enterprise, acres, updated_at) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(enterprise) DO UPDATE SET acres = excluded.acres, updated_at = excluded.updated_at",
            rusqlite::params![enterprise, acres_str, updated_at],
        )
        .map_err(|e| ErpError::Storage(format!("failed upserting enterprise acres: {e}")))?;
    }
    Ok(())
}

/// Lists all persisted enterprise acreage entries (`books.ag.enterprise_acres.list`).
pub fn list_enterprise_acres(ws: &BooksWorkspace) -> ErpResult<Vec<EnterpriseAcresRecord>> {
    if let Some(db) = ws.tenant_db() {
        db.with_reader(read_enterprise_acres_from_conn)
    } else {
        let conn = rusqlite::Connection::open(ws.sqlite_path())
            .map_err(|e| ErpError::Storage(format!("failed opening vault sqlite: {e}")))?;
        read_enterprise_acres_from_conn(&conn)
    }
}

/// Sets or clears acreage for a farm enterprise (`books.ag.enterprise_acres.set`).
pub fn set_enterprise_acres(
    ws: &BooksWorkspace,
    req: SetEnterpriseAcresRequest,
) -> ErpResult<EnterpriseAcresRecord> {
    let _actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.ag.enterprise_acres.set")?;
    let enterprise = req.enterprise.trim().to_string();
    if enterprise.is_empty() {
        return Err(ErpError::Validation(
            "enterprise name must not be empty".into(),
        ));
    }
    if req.acres < Decimal::ZERO {
        return Err(ErpError::Validation("acres cannot be negative".into()));
    }
    let acres_norm = req.acres.normalize();
    let acres_str = acres_norm.to_string();
    let updated_at = Utc::now().to_rfc3339();

    if let Some(db) = ws.tenant_db() {
        db.with_writer_tx(|tx| {
            write_enterprise_acres_to_conn(tx, &enterprise, acres_norm, &acres_str, &updated_at)
        })?;
    } else {
        let conn = rusqlite::Connection::open(ws.sqlite_path())
            .map_err(|e| ErpError::Storage(format!("failed opening vault sqlite: {e}")))?;
        write_enterprise_acres_to_conn(&conn, &enterprise, acres_norm, &acres_str, &updated_at)?;
    }

    Ok(EnterpriseAcresRecord {
        enterprise,
        acres: acres_str,
        updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances};
    use crate::reports::compute_cash_basis_income_statement;
    use crate::vault::CreateCompanyRequest;
    use bomcad_erp_core::Currency;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse::<Decimal>().unwrap()
    }

    fn owner() -> ActionSignOff {
        ActionSignOff {
            confirmed: true,
            actor_id: Some("callahan".into()),
            display_name: Some("Tom Callahan".into()),
            role: Some("Owner".into()),
        }
    }

    #[test]
    fn callahan_farm_grain_deferred_patronage_ccc_mlg_and_crop_share_form_4835() {
        let dir = tempfile::tempdir().unwrap();
        let ws = BooksWorkspace::create_blank(
            dir.path().join("callahan"),
            CreateCompanyRequest {
                legal_name: "Callahan Family Farms LLC".into(),
                company_code: "CALLAHAN".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: Some("47-9876543".into()),
                street: None,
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
                entry_id: "OPEN-AG".into(),
                date: d(2026, 1, 1),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("100000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("100000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();

        // 1. Grain Bin deposit (10,000 net bu corn), basis contract, and scale ticket with dockage gross-up and IRC § 453 deferred payment.
        record_grain_bin_deposit(
            &ws,
            GrainBinDepositRequest {
                deposit_id: "BIN-DEP-1".into(),
                date: d(2026, 10, 15),
                bin_id: "BIN-N1".into(),
                commodity: "corn".into(),
                crop_year: 2026,
                gross_bushels: dec("10200"),
                moisture_pct: Some(dec("17.5")),
                shrink_bushels: dec("200"),
                net_bushels: None,
                field_tract: Some("North 160".into()),
                enterprise_tag: Some("CORN-2026".into()),
                notes: "Harvest 2026".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        upsert_grain_contract(
            &ws,
            UpsertGrainContractRequest {
                contract_id: "CTR-CORN-453".into(),
                buyer_name: "Central Valley Ag Elevator".into(),
                commodity: "corn".into(),
                crop_year: 2026,
                contract_kind: GrainContractKind::DeferredPaymentSec453,
                contracted_bushels: dec("5000"),
                futures_price: Some(dec("4.80")),
                basis: Some(dec("-0.30")),
                cash_price: None,
                delivery_start: d(2026, 10, 1),
                delivery_end: d(2026, 12, 31),
                deferred_payment_date: Some(d(2027, 1, 5)),
                enterprise_tag: Some("CORN-2026".into()),
                notes: "IRC § 453 deferred payment to Jan 2027".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Deliver 4,000 net bu @ $4.50 = $18,000 gross, less $600 drying + $120 checkoff = $17,280 net (deferred to 2027-01-05).
        let ticket = record_grain_scale_ticket(
            &ws,
            RecordGrainScaleTicketRequest {
                ticket_id: "ST-2026-001".into(),
                date: d(2026, 11, 20),
                elevator_customer_id: "C-CVA".into(),
                elevator_name: "Central Valley Ag Elevator".into(),
                commodity: "corn".into(),
                crop_year: 2026,
                bin_id: Some("BIN-N1".into()),
                contract_id: Some("CTR-CORN-453".into()),
                gross_bushels: dec("4100"),
                moisture_pct: Some(dec("17.2")),
                shrink_bushels: dec("100"),
                net_bushels: None,
                price_per_bushel: dec("4.50"),
                drying_charge: dec("600.00"),
                storage_charge: Decimal::ZERO,
                checkoff_assessment: dec("120.00"),
                hauling_deduction: Decimal::ZERO,
                other_deductions: Decimal::ZERO,
                deferred_payment_date: Some(d(2027, 1, 5)),
                deposit_account: "1100".into(),
                revenue_account: None,
                deduction_expense_account: None,
                enterprise_tag: Some("CORN-2026".into()),
                field_tract: Some("North 160".into()),
                notes: "Deferred scale ticket".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(ticket.net_bushels, dec("4000.000"));
        assert_eq!(ticket.gross_proceeds, dec("18000.00"));
        assert_eq!(ticket.total_deductions, dec("720.00"));
        assert_eq!(ticket.net_settlement_amount, dec("17280.00"));
        assert!(ticket.is_deferred_payment);
        assert!(ticket.invoice_id.is_some());

        // Bin inventory decreased from 10,000 -> 6,000 bu; contract remaining 5,000 -> 1,000 bu.
        let bins = list_grain_bins(&ws).unwrap();
        assert_eq!(bins[0].on_hand_bushels, dec("6000.000"));
        let contracts = list_grain_contracts(&ws).unwrap();
        assert_eq!(contracts[0].remaining_bushels, dec("1000.000"));

        // Under IRC § 453 installment sale rules, 2026 Cash-Basis P&L shows $0.00 revenue for the deferred scale ticket.
        let cash_2026_before_patr =
            compute_cash_basis_income_statement(&ws, d(2026, 1, 1), d(2026, 12, 31)).unwrap();
        assert_eq!(cash_2026_before_patr.total_revenue, Decimal::ZERO);

        // 2. Co-op Patronage Dividend (1099-PATR): $3,200 cash + $1,800 qualified retained equity + $500 nonqualified + $950 §199A(g)!
        let patr = record_patronage_dividend(
            &ws,
            RecordPatronageDividendRequest {
                dividend_id: "PATR-2026-CVA".into(),
                date: d(2026, 12, 10),
                tax_year: 2026,
                coop_name: "Central Valley Ag Co-op".into(),
                coop_tin: Some("47-0011223".into()),
                cash_amount: dec("3200.00"),
                qualified_retained_equity: dec("1800.00"),
                nonqualified_retained_equity: dec("500.00"),
                section_199a_g_dpad: dec("950.00"),
                deposit_account: "1100".into(),
                enterprise_tag: Some("CORN-2026".into()),
                notes: "2026 patronage".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(patr.taxable_patronage_income, dec("5000.00"));
        assert_eq!(patr.retained_equity_account.as_str(), "1820");
        assert_eq!(patr.patronage_income_account.as_str(), "4130");

        // Redeem $1,000 qualified (tax-free Cr 1820) + $500 nonqualified (taxable Cr 4130)!
        let red = redeem_coop_equity(
            &ws,
            RedeemCoopEquityRequest {
                redemption_id: "REVOLVE-2026".into(),
                date: d(2026, 12, 15),
                coop_name: "Central Valley Ag Co-op".into(),
                qualified_redemption_amount: dec("1000.00"),
                nonqualified_redemption_amount: dec("500.00"),
                deposit_account: "1100".into(),
                notes: "Equity revolvement".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(red.total_cash_received, dec("1500.00"));

        // 3. USDA CCC Commodity Loan (LoanLiability -> zero Schedule F income on origination) + Repayment w/ Marketing Loan Gain!
        let ccc = record_ccc_loan(
            &ws,
            RecordCccLoanRequest {
                loan_id: "CCC-2026-01".into(),
                date: d(2026, 11, 1),
                maturity_date: d(2027, 8, 1),
                commodity: "corn".into(),
                crop_year: 2026,
                pledged_bushels: dec("5000"),
                loan_rate_per_bushel: dec("2.20"),
                principal_amount: None,
                apr_percent: dec("5.25"),
                tax_election: CccLoanTaxElection::LoanLiability,
                deposit_account: "1100".into(),
                liability_account: None,
                enterprise_tag: Some("CORN-2026".into()),
                notes: "USDA FSA 9-month MAL".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(ccc.principal_amount, dec("11000.00"));
        let settle = settle_ccc_loan(
            &ws,
            SettleCccLoanRequest {
                settlement_id: "CCC-PAY-01".into(),
                loan_id: "CCC-2026-01".into(),
                date: d(2026, 12, 20),
                settlement_kind: CccSettlementKind::CashRepayment,
                principal_retired: dec("11000.00"),
                cash_paid_or_received: dec("10200.00"), // PCP < loan rate => $800 Marketing Loan Gain!
                interest_paid: dec("75.00"),
                bank_account: "1100".into(),
                notes: "Repaid at Posted County Price".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(settle.marketing_loan_gain, dec("800.00"));
        assert_eq!(list_ccc_loans(&ws).unwrap()[0].status, "settled");

        // 4. 50/50 Crop-Share Landlord Lease (Form 4835, exempt from 1099-MISC Box 1)!
        upsert_crop_share_lease(
            &ws,
            UpsertCropShareLeaseRequest {
                lease_id: "CS-MILLER-50".into(),
                landlord_id: "LL-MILLER".into(),
                landlord_name: "Helen Miller Estate".into(),
                field_tract: "South 160".into(),
                acres: dec("160"),
                operator_share_pct: dec("50"),
                landlord_share_pct: dec("50"),
                share_input_expenses: true,
                start_date: d(2026, 3, 1),
                end_date: Some(d(2027, 2, 28)),
                notes: "50/50 corn-soybean crop share".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_crop_share_split(
            &ws,
            RecordCropShareSplitRequest {
                split_id: "CS-SALE-1".into(),
                lease_id: "CS-MILLER-50".into(),
                date: d(2026, 11, 25),
                entry_kind: CropShareEntryKind::GrainSale,
                item_description: "South 160 corn settlement".into(),
                total_amount: dec("40000.00"),
                operator_account: "4000".into(),
                settlement_account: "1100".into(),
                post_operator_share_to_ledger: true,
                enterprise_tag: Some("CORN-2026".into()),
                notes: "50/50 split".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        record_crop_share_split(
            &ws,
            RecordCropShareSplitRequest {
                split_id: "CS-FERT-1".into(),
                lease_id: "CS-MILLER-50".into(),
                date: d(2026, 4, 15),
                entry_kind: CropShareEntryKind::SharedInputExpense,
                item_description: "Anhydrous ammonia & seed".into(),
                total_amount: dec("12000.00"),
                operator_account: "6320".into(),
                settlement_account: "1100".into(),
                post_operator_share_to_ledger: true,
                enterprise_tag: Some("CORN-2026".into()),
                notes: "50/50 shared inputs".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        let stmt = crop_share_landlord_statement(&ws, "CS-MILLER-50", 2026).unwrap();
        assert!(stmt.lease.form_1099_misc_exempt);
        assert_eq!(stmt.landlord_gross_crop_income, dec("20000.00"));
        assert_eq!(stmt.landlord_shared_input_expenses, dec("6000.00"));
        assert_eq!(stmt.landlord_net_form_4835_income, dec("14000.00"));
        assert_eq!(stmt.operator_gross_crop_income, dec("20000.00"));

        let april = d(2026, 4, 15);
        let inputs = crop_share_statement(&ws, "CS-MILLER-50", april..=april).unwrap();
        assert_eq!(inputs.landlord_net_form_4835_income, dec("-6000.00"));
        assert_eq!(inputs.landlord_gross_crop_income, Decimal::ZERO);
        assert_eq!(inputs.splits.len(), 1);
    }

    #[test]
    fn grain_scale_ticket_routes_ag_farm_schedule_f_accounts_and_enterprise_acres_crud() {
        let dir = tempfile::tempdir().unwrap();
        let tenant_db = std::sync::Arc::new(
            bomcad_platform_db::TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap(),
        );
        let ws = BooksWorkspace::open_on_tenant_db(
            tenant_db,
            bomcad_erp_core::CompanyCode::new("FARM1"),
            dir.path().join("attachments"),
            Some(bomcad_master::BusinessProfile::AgFarm),
        )
        .unwrap();

        let ticket = record_grain_scale_ticket(
            &ws,
            RecordGrainScaleTicketRequest {
                ticket_id: "ST-AG-4120".into(),
                date: d(2026, 10, 20),
                elevator_customer_id: "C-COOP".into(),
                elevator_name: "Prairie Grain Co-op".into(),
                commodity: "corn".into(),
                crop_year: 2026,
                bin_id: None,
                contract_id: None,
                gross_bushels: dec("2000"),
                moisture_pct: Some(dec("16.5")),
                shrink_bushels: dec("0"),
                net_bushels: Some(dec("2000")),
                price_per_bushel: dec("4.50"),
                drying_charge: dec("300.00"),
                storage_charge: dec("150.00"),
                checkoff_assessment: dec("40.00"),
                hauling_deduction: dec("210.00"),
                other_deductions: Decimal::ZERO,
                deferred_payment_date: None,
                deposit_account: "1100".into(),
                revenue_account: None,
                deduction_expense_account: None,
                enterprise_tag: Some("Row Crops — Corn".into()),
                field_tract: None,
                notes: "Cash elevator settlement".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        assert_eq!(ticket.revenue_account.as_str(), "4120");
        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine.trial_balance(ws.store(), ws.company(), d(2026, 12, 31)).unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit("4120"), dec("-9000.00"));
        assert_eq!(tb.account_debit_minus_credit("6325"), dec("300.00"));
        assert_eq!(tb.account_debit_minus_credit("6270"), dec("150.00"));
        assert_eq!(tb.account_debit_minus_credit("6320"), dec("40.00"));
        assert_eq!(tb.account_debit_minus_credit("6180"), dec("210.00"));

        // Enterprise acreage CRUD + Dimension P&L $/Acre verification
        let saved = set_enterprise_acres(
            &ws,
            SetEnterpriseAcresRequest {
                enterprise: "Row Crops — Corn".into(),
                acres: dec("100"),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(saved.acres, "100");
        assert_eq!(list_enterprise_acres(&ws).unwrap().len(), 1);

        let pnl = crate::reports::dimension_profit_and_loss(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            crate::types::AccountingBasis::Accrual,
            "enterprise",
        )
        .unwrap();
        let corn_col = pnl
            .columns
            .iter()
            .find(|c| c.dimension_value == "Row Crops — Corn")
            .unwrap();
        assert_eq!(corn_col.acres.as_deref(), Some("100"));
        assert_eq!(corn_col.revenue_per_acre.as_deref(), Some("90.00"));
        assert_eq!(corn_col.expense_per_acre.as_deref(), Some("7.00"));
        assert_eq!(corn_col.net_per_acre.as_deref(), Some("83.00"));
    }

    #[test]
    fn ccc_section_77_repayment_preserves_line_5a_revenue_and_deferred_grain_uses_irc_453() {
        let dir = tempfile::tempdir().unwrap();
        let tenant_db = std::sync::Arc::new(
            bomcad_platform_db::TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap(),
        );
        let company = bomcad_erp_core::CompanyCode::new("SEC77");
        tenant_db
            .with_writer_tx(|tx| {
                bomcad_master::MasterStore::init_schema(tx)?;
                bomcad_master::MasterStore::seed_coa_for_profile(
                    tx,
                    company.as_str(),
                    bomcad_master::BusinessProfile::AgFarm,
                )?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            std::sync::Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(bomcad_master::BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-SEC77".into(),
                date: d(2025, 1, 1),
                memo: "Opening cash".into(),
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

        let loan = record_ccc_loan(
            &ws,
            RecordCccLoanRequest {
                loan_id: "CCC-SEC77-2025".into(),
                date: d(2025, 11, 10),
                maturity_date: d(2026, 8, 10),
                commodity: "corn".into(),
                crop_year: 2025,
                pledged_bushels: dec("5000"),
                loan_rate_per_bushel: dec("2.20"),
                principal_amount: None,
                apr_percent: dec("5.00"),
                tax_election: CccLoanTaxElection::Section77Income,
                deposit_account: "1100".into(),
                liability_account: None,
                enterprise_tag: Some("CORN-2025".into()),
                notes: "IRC § 77 election".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(loan.principal_amount, dec("11000.00"));
        assert_eq!(loan.credit_account.as_str(), "4150");

        let repaid = settle_ccc_loan(
            &ws,
            SettleCccLoanRequest {
                settlement_id: "CCC-SEC77-REPAY-2026".into(),
                loan_id: "CCC-SEC77-2025".into(),
                date: d(2026, 3, 15),
                settlement_kind: CccSettlementKind::CashRepayment,
                principal_retired: dec("11000.00"),
                cash_paid_or_received: dec("10200.00"),
                interest_paid: dec("75.00"),
                bank_account: "1100".into(),
                notes: "Redeem grain at posted county price".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(repaid.marketing_loan_gain, Decimal::ZERO);
        assert_eq!(list_ccc_loans(&ws).unwrap()[0].status, "settled");

        let sf_2025 = crate::reports::build_schedule_f_report(
            &ws,
            d(2025, 1, 1),
            d(2025, 12, 31),
            crate::types::AccountingBasis::Cash,
        )
        .unwrap();
        let line_2025_5a = sf_2025
            .part_i_income
            .iter()
            .find(|l| l.line == "5a")
            .unwrap()
            .amount;
        assert_eq!(line_2025_5a, dec("11000.00"));

        let sf_2026 = crate::reports::build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            crate::types::AccountingBasis::Cash,
        )
        .unwrap();
        let line_2026_5a = sf_2026
            .part_i_income
            .iter()
            .find(|l| l.line == "5a")
            .unwrap()
            .amount;
        let line_2026_4b = sf_2026
            .part_i_income
            .iter()
            .find(|l| l.line == "4b")
            .unwrap()
            .amount;
        let line_2026_21b = sf_2026
            .part_ii_expenses
            .iter()
            .find(|l| l.line == "21b")
            .unwrap()
            .amount;
        assert_eq!(line_2026_5a, Decimal::ZERO);
        assert_eq!(line_2026_4b, Decimal::ZERO);
        assert_eq!(line_2026_21b, dec("75.00"));

        let engine = build_finance_engine(&ws).unwrap();
        let tb_2025 = engine
            .trial_balance(ws.store(), ws.company(), d(2025, 12, 31))
            .unwrap();
        assert!(tb_2025.is_balanced);
        assert_eq!(tb_2025.account_debit_minus_credit("4150"), dec("-11000.00"));
        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit("1350"), dec("10200.00"));
        assert_eq!(tb.account_debit_minus_credit("4150"), Decimal::ZERO);
        assert_eq!(tb.account_debit_minus_credit("3100"), dec("-11000.00"));

        // Verify GrainContractKind accepts both canonical IRC § 453 and prior alias spellings.
        assert_eq!(
            serde_json::from_str::<GrainContractKind>("\"deferred_payment_sec453\"").unwrap(),
            GrainContractKind::DeferredPaymentSec453
        );
        assert_eq!(
            serde_json::from_str::<GrainContractKind>("\"deferred_payment_sec451d\"").unwrap(),
            GrainContractKind::DeferredPaymentSec453
        );
    }

    #[test]
    fn ccc_section_77_grain_sale_relieves_1350_basis_and_forfeiture_reports_line_5b_only() {
        let dir = tempfile::tempdir().unwrap();
        let tenant_db = std::sync::Arc::new(
            bomcad_platform_db::TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap(),
        );
        let company = bomcad_erp_core::CompanyCode::new("SEC77REL");
        tenant_db
            .with_writer_tx(|tx| {
                bomcad_master::MasterStore::init_schema(tx)?;
                bomcad_master::MasterStore::seed_coa_for_profile(
                    tx,
                    company.as_str(),
                    bomcad_master::BusinessProfile::AgFarm,
                )?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            std::sync::Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(bomcad_master::BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-SEC77REL".into(),
                date: d(2025, 1, 1),
                memo: "Opening cash".into(),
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

        // 1. 2025 IRC § 77 corn loan (5,000 bu @ $2.20 = $11,000) redeemed in 2026 for $10,200 cash.
        record_ccc_loan(
            &ws,
            RecordCccLoanRequest {
                loan_id: "CCC-CORN-77".into(),
                date: d(2025, 11, 10),
                maturity_date: d(2026, 8, 10),
                commodity: "corn".into(),
                crop_year: 2025,
                pledged_bushels: dec("5000"),
                loan_rate_per_bushel: dec("2.20"),
                principal_amount: None,
                apr_percent: dec("5.00"),
                tax_election: CccLoanTaxElection::Section77Income,
                deposit_account: "1100".into(),
                liability_account: None,
                enterprise_tag: Some("CORN-2025".into()),
                notes: "IRC § 77 corn loan".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let repay = settle_ccc_loan(
            &ws,
            SettleCccLoanRequest {
                settlement_id: "CCC-CORN-REPAY".into(),
                loan_id: "CCC-CORN-77".into(),
                date: d(2026, 3, 15),
                settlement_kind: CccSettlementKind::CashRepayment,
                principal_retired: dec("11000.00"),
                cash_paid_or_received: dec("10200.00"),
                interest_paid: dec("75.00"),
                bank_account: "1100".into(),
                notes: "Redeem 5,000 bu corn".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(repay.redeemed_basis_bushels, dec("5000.000"));
        assert_eq!(
            remaining_section_77_grain_basis(&ws, "corn").unwrap(),
            (dec("5000.000"), dec("10200.00"))
        );

        // 2. First sale of 2,000 bu @ $4.50 = $9,000 gross relieves 40% of basis ($4,080.00).
        let tkt1 = record_grain_scale_ticket(
            &ws,
            RecordGrainScaleTicketRequest {
                ticket_id: "TKT-77-1".into(),
                date: d(2026, 4, 1),
                elevator_customer_id: "C-CARGILL".into(),
                elevator_name: "Cargill Grain".into(),
                commodity: "corn".into(),
                crop_year: 2025,
                bin_id: None,
                contract_id: None,
                gross_bushels: dec("2000"),
                moisture_pct: None,
                shrink_bushels: Decimal::ZERO,
                net_bushels: None,
                price_per_bushel: dec("4.50"),
                drying_charge: Decimal::ZERO,
                storage_charge: Decimal::ZERO,
                checkoff_assessment: Decimal::ZERO,
                hauling_deduction: Decimal::ZERO,
                other_deductions: Decimal::ZERO,
                deferred_payment_date: None,
                deposit_account: "1100".into(),
                revenue_account: None,
                deduction_expense_account: None,
                enterprise_tag: Some("CORN-2025".into()),
                field_tract: None,
                notes: "First redeemed corn delivery".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(tkt1.section_77_basis_bushels_relieved, dec("2000.000"));
        assert_eq!(tkt1.section_77_basis_relieved, dec("4080.00"));
        assert_eq!(
            remaining_section_77_grain_basis(&ws, "corn").unwrap(),
            (dec("3000.000"), dec("6120.00"))
        );

        // 3. Second sale of 4,000 bu @ $4.60 = $18,400 gross relieves remaining 3,000 bu ($6,120.00).
        let tkt2 = record_grain_scale_ticket(
            &ws,
            RecordGrainScaleTicketRequest {
                ticket_id: "TKT-77-2".into(),
                date: d(2026, 5, 1),
                elevator_customer_id: "C-CARGILL".into(),
                elevator_name: "Cargill Grain".into(),
                commodity: "corn".into(),
                crop_year: 2025,
                bin_id: None,
                contract_id: None,
                gross_bushels: dec("4000"),
                moisture_pct: None,
                shrink_bushels: Decimal::ZERO,
                net_bushels: None,
                price_per_bushel: dec("4.60"),
                drying_charge: Decimal::ZERO,
                storage_charge: Decimal::ZERO,
                checkoff_assessment: Decimal::ZERO,
                hauling_deduction: Decimal::ZERO,
                other_deductions: Decimal::ZERO,
                deferred_payment_date: None,
                deposit_account: "1100".into(),
                revenue_account: None,
                deduction_expense_account: None,
                enterprise_tag: Some("CORN-2025".into()),
                field_tract: None,
                notes: "Remaining redeemed corn plus 1,000 raised bu".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(tkt2.section_77_basis_bushels_relieved, dec("3000.000"));
        assert_eq!(tkt2.section_77_basis_relieved, dec("6120.00"));
        assert_eq!(
            remaining_section_77_grain_basis(&ws, "corn").unwrap(),
            (dec("0.000"), dec("0.00"))
        );

        // 4. Separate 2025 IRC § 77 soybean loan forfeited in 2026 reports Line 5b = $10,000, Line 5c = $0.
        record_ccc_loan(
            &ws,
            RecordCccLoanRequest {
                loan_id: "CCC-SOY-77".into(),
                date: d(2025, 11, 20),
                maturity_date: d(2026, 8, 20),
                commodity: "soybeans".into(),
                crop_year: 2025,
                pledged_bushels: dec("2000"),
                loan_rate_per_bushel: dec("5.00"),
                principal_amount: None,
                apr_percent: dec("5.00"),
                tax_election: CccLoanTaxElection::Section77Income,
                deposit_account: "1100".into(),
                liability_account: None,
                enterprise_tag: Some("BEANS-2025".into()),
                notes: "IRC § 77 soybean loan".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let forf = settle_ccc_loan(
            &ws,
            SettleCccLoanRequest {
                settlement_id: "CCC-SOY-FORF".into(),
                loan_id: "CCC-SOY-77".into(),
                date: d(2026, 8, 20),
                settlement_kind: CccSettlementKind::CommodityForfeiture,
                principal_retired: dec("10000.00"),
                cash_paid_or_received: Decimal::ZERO,
                interest_paid: Decimal::ZERO,
                bank_account: "1100".into(),
                notes: "Forfeited IRC § 77 soybeans".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(forf.gross_forfeited_line_5b, dec("10000.00"));
        assert_eq!(forf.taxable_forfeited_line_5c, Decimal::ZERO);

        let engine = build_finance_engine(&ws).unwrap();
        let cash_pl_2026 =
            compute_cash_basis_income_statement(&ws, d(2026, 1, 1), d(2026, 12, 31)).unwrap();
        let accrual_pl_2026 = engine
            .income_statement(ws.store(), ws.company(), d(2026, 1, 1), d(2026, 12, 31))
            .unwrap();

        for basis in [
            crate::types::AccountingBasis::Cash,
            crate::types::AccountingBasis::Accrual,
        ] {
            let sf_2026 = crate::reports::build_schedule_f_report(
                &ws,
                d(2026, 1, 1),
                d(2026, 12, 31),
                basis,
            )
            .unwrap();
            let line = |code: &str| {
                sf_2026
                    .part_i_income
                    .iter()
                    .find(|l| l.line == code)
                    .unwrap()
                    .amount
            };
            // Net Line 2 = ($9,000 + $18,400) - $10,200 relieved § 77 basis = $17,200.00.
            assert_eq!(line("2"), dec("17200.00"));
            assert_eq!(line("5b"), dec("10000.00"));
            assert_eq!(line("5c"), Decimal::ZERO);
            assert_eq!(sf_2026.gross_farm_income_line_9, dec("17200.00"));
            assert_eq!(cash_pl_2026.net_income, sf_2026.net_farm_profit_line_34);
            assert_eq!(accrual_pl_2026.net_income, sf_2026.net_farm_profit_line_34);

            let fs = crate::reports::financial_statements(
                &ws,
                d(2026, 1, 1),
                d(2026, 12, 31),
                basis,
            )
            .unwrap();
            let fs_sf = fs.schedule_f.expect("ag_farm schedule_f");
            let fs_5b = fs_sf
                .part_i_income
                .iter()
                .find(|l| l.line == "5b")
                .unwrap()
                .amount;
            assert_eq!(fs_5b, dec("10000.00"));
            assert_eq!(fs.income_statement.net_income, fs_sf.net_farm_profit_line_34);
        }

        let tb = engine
            .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit("1350"), Decimal::ZERO);
        let bs = engine
            .balance_sheet(ws.store(), ws.company(), d(2026, 12, 31))
            .unwrap();
        assert_eq!(bs.total_assets, bs.total_liabilities + bs.total_equity);
    }

    #[test]
    fn sec77_basis_relief_aligns_with_sec453_deferred_grain_cash_collection_and_reversal() {
        use crate::builds_sales::{RecordCustomerPaymentRequest, record_customer_payment};
        use crate::reports::{ReverseJournalRequest, reverse_journal};

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = std::sync::Arc::new(
            bomcad_platform_db::TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap(),
        );
        let company = bomcad_erp_core::CompanyCode::new("SEC77DEF");
        tenant_db
            .with_writer_tx(|tx| {
                bomcad_master::MasterStore::init_schema(tx)?;
                bomcad_master::MasterStore::seed_coa_for_profile(
                    tx,
                    company.as_str(),
                    bomcad_master::BusinessProfile::AgFarm,
                )?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            std::sync::Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(bomcad_master::BusinessProfile::AgFarm),
        )
        .unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-SEC77DEF".into(),
                date: d(2025, 1, 1),
                memo: "Opening cash".into(),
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

        // 2025 IRC § 77 loan (4,000 bu @ $2.00 = $8,000) redeemed in 2025 for $8,000 basis on 1350.
        record_ccc_loan(
            &ws,
            RecordCccLoanRequest {
                loan_id: "CCC-DEF-77".into(),
                date: d(2025, 10, 1),
                maturity_date: d(2026, 7, 1),
                commodity: "corn".into(),
                crop_year: 2025,
                pledged_bushels: dec("4000"),
                loan_rate_per_bushel: dec("2.00"),
                principal_amount: None,
                apr_percent: dec("5.00"),
                tax_election: CccLoanTaxElection::Section77Income,
                deposit_account: "1100".into(),
                liability_account: None,
                enterprise_tag: Some("CORN-2025".into()),
                notes: "IRC § 77 corn loan".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        settle_ccc_loan(
            &ws,
            SettleCccLoanRequest {
                settlement_id: "CCC-DEF-REPAY".into(),
                loan_id: "CCC-DEF-77".into(),
                date: d(2025, 11, 1),
                settlement_kind: CccSettlementKind::CashRepayment,
                principal_retired: dec("8000.00"),
                cash_paid_or_received: dec("8000.00"),
                interest_paid: Decimal::ZERO,
                bank_account: "1100".into(),
                notes: "Redeem 4,000 bu corn before deferred delivery".into(),
                sign_off: owner(),
            },
        )
        .unwrap();

        // Deliver 4,000 bu @ $4.50 = $18,000 gross, $400 drying -> $17,600 deferred AR invoice.
        let tkt = record_grain_scale_ticket(
            &ws,
            RecordGrainScaleTicketRequest {
                ticket_id: "TKT-DEF-77".into(),
                date: d(2025, 11, 15),
                elevator_customer_id: "C-ADM".into(),
                elevator_name: "ADM Grain Co.".into(),
                commodity: "corn".into(),
                crop_year: 2025,
                bin_id: None,
                contract_id: None,
                gross_bushels: dec("4000"),
                moisture_pct: None,
                shrink_bushels: Decimal::ZERO,
                net_bushels: None,
                price_per_bushel: dec("4.50"),
                drying_charge: dec("400.00"),
                storage_charge: Decimal::ZERO,
                checkoff_assessment: Decimal::ZERO,
                hauling_deduction: Decimal::ZERO,
                other_deductions: Decimal::ZERO,
                deferred_payment_date: Some(d(2026, 1, 15)),
                deposit_account: "1100".into(),
                revenue_account: None,
                deduction_expense_account: None,
                enterprise_tag: Some("CORN-2025".into()),
                field_tract: None,
                notes: "IRC § 453 deferred payment delivery of § 77 redeemed corn".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let inv_id = tkt.invoice_id.expect("deferred invoice id");
        assert_eq!(inv_id, "GRAIN-DEF-TKT-DEF-77");

        let line_amt = |sf: &crate::reports::ScheduleFReport, code: &str| {
            sf.part_i_income
                .iter()
                .chain(sf.part_ii_expenses.iter())
                .find(|l| l.line == code)
                .unwrap()
                .amount
        };

        // 2025 Cash Basis defers both grain proceeds and § 77 basis relief until 2026 collection.
        let sf_2025_cash = crate::reports::build_schedule_f_report(
            &ws,
            d(2025, 1, 1),
            d(2025, 12, 31),
            crate::types::AccountingBasis::Cash,
        )
        .unwrap();
        assert_eq!(line_amt(&sf_2025_cash, "5a"), dec("8000.00"));
        assert_eq!(line_amt(&sf_2025_cash, "2"), Decimal::ZERO);
        assert_eq!(line_amt(&sf_2025_cash, "32"), Decimal::ZERO);

        // 2025 Accrual Basis recognizes $18,000 gross - $8,000 basis relief = $10,000 on Line 2.
        let sf_2025_accrual = crate::reports::build_schedule_f_report(
            &ws,
            d(2025, 1, 1),
            d(2025, 12, 31),
            crate::types::AccountingBasis::Accrual,
        )
        .unwrap();
        assert_eq!(line_amt(&sf_2025_accrual, "5a"), dec("8000.00"));
        assert_eq!(line_amt(&sf_2025_accrual, "2"), dec("10000.00"));
        assert_eq!(line_amt(&sf_2025_accrual, "32"), dec("400.00"));

        // Collect 50% ($8,800) in Jan 2026: Cash Basis recognizes 50% of gross ($9,000), basis (-$4,000), and drying ($200).
        let p1 = record_customer_payment(
            &ws,
            RecordCustomerPaymentRequest {
                payment_id: "PAY-DEF-77-1".into(),
                invoice_id: inv_id.clone(),
                date: d(2026, 1, 15),
                amount: dec("8800.00"),
                deposit_account: "1100".into(),
                reference: "ACH-ADM-1".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let sf_2026_half = crate::reports::build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            crate::types::AccountingBasis::Cash,
        )
        .unwrap();
        assert_eq!(line_amt(&sf_2026_half, "2"), dec("5000.00"));
        assert_eq!(line_amt(&sf_2026_half, "32"), dec("200.00"));
        assert_eq!(sf_2026_half.net_farm_profit_line_34, dec("4800.00"));

        // Collect remaining 50% ($8,800) in Feb 2026: Cash Basis recognizes exact $10,000 Line 2 and $9,600 net profit.
        let p2 = record_customer_payment(
            &ws,
            RecordCustomerPaymentRequest {
                payment_id: "PAY-DEF-77-2".into(),
                invoice_id: inv_id,
                date: d(2026, 2, 15),
                amount: dec("8800.00"),
                deposit_account: "1100".into(),
                reference: "ACH-ADM-2".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let sf_2026_full = crate::reports::build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            crate::types::AccountingBasis::Cash,
        )
        .unwrap();
        assert_eq!(line_amt(&sf_2026_full, "2"), dec("10000.00"));
        assert_eq!(line_amt(&sf_2026_full, "32"), dec("400.00"));
        assert_eq!(sf_2026_full.net_farm_profit_line_34, dec("9600.00"));

        // 2026 Accrual Basis recognizes $0 on collection (already booked in 2025).
        let sf_2026_accrual = crate::reports::build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            crate::types::AccountingBasis::Accrual,
        )
        .unwrap();
        assert_eq!(line_amt(&sf_2026_accrual, "2"), Decimal::ZERO);
        assert_eq!(sf_2026_accrual.net_farm_profit_line_34, Decimal::ZERO);

        // Reversing payment #2 restores 2026 Cash Basis to the 50% collection amounts.
        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: p2.journal.entry.id,
                date: d(2026, 2, 20),
                reason: "Reverse second installment check".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let sf_2026_after_rev = crate::reports::build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            crate::types::AccountingBasis::Cash,
        )
        .unwrap();
        assert_eq!(line_amt(&sf_2026_after_rev, "2"), dec("5000.00"));
        assert_eq!(line_amt(&sf_2026_after_rev, "32"), dec("200.00"));
        assert_eq!(sf_2026_after_rev.net_farm_profit_line_34, dec("4800.00"));
        assert!(!p1.journal.entry.id.is_empty());
    }
}
