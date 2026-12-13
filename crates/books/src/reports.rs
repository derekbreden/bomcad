use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, Checkpoint, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
    FiscalPeriod, PeriodStatus, accounts,
};
use bomcad_finance::{BalanceSheet, IncomeStatement, TrialBalance};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, list_accounts, load_accounts_catalog,
    small_biz_accounts,
};
use crate::banking::{
    BankStatementLineView, ReconcileStatusRequest, ReconciliationReport, list_statement_lines,
    reconciliation_status,
};
use crate::builds_sales::{
    BooksBuildRecord, BooksInvoice, BooksShipment, BooksStockReport, CustomerInvoicesReport,
    list_builds, list_customer_invoices, list_shipments, list_stock,
};
use crate::purchasing::{
    BooksGoodsReceipt, BooksPurchaseOrder, VendorBillsReport, list_goods_receipts,
    list_purchase_orders, list_vendor_bills,
};
use crate::receipts::{ReceiptRecord, list_receipts};
use crate::types::{
    AccountingBasis, ActionSignOff, BOOKS_WRITER_ID, EvidenceRef, date_to_utc, de_decimal_flex,
    fmt_money_2, round_ccy,
};
use crate::vault::{BooksWorkspace, ExportVaultReport, VaultSummary, set_private_dir_perms, set_private_file_perms};

/// Multi-bank indirect cash flow reconciling across ALL `AccountRole::Bank` accounts (not just `1100`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiBankCashFlow {
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operating_adjustments: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub operating_cash_flow: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub investing_cash_flow: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub financing_cash_flow: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub beginning_bank_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_change_in_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_bank_cash: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_total_bank_cash: Decimal,
    pub bank_account_balances: BTreeMap<String, String>,
    pub reconciles_to_gl: bool,
}

/// Net bank activity. DTO field names remain stable for existing clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashBasisProfitAndLoss {
    pub from: NaiveDate,
    pub to: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub cash_receipts_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cash_disbursements_expense: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_cash_income: Decimal,
    pub note: String,
}

/// Complete financial statement bundle derived live from `bomcad-finance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BooksFinancialStatements {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub basis: AccountingBasis,
    pub trial_balance: TrialBalance,
    pub income_statement: IncomeStatement,
    pub balance_sheet: BalanceSheet,
    pub cash_flow: MultiBankCashFlow,
    pub cash_basis_summary: CashBasisProfitAndLoss,
    #[serde(with = "rust_decimal::serde::str")]
    pub ledger_imbalance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub processor_fees: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub bank_fees: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub checking_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub card_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub processor_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub receipt_clearing_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_payable_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_equity_balance: Decimal,
}

/// End-to-end hardware margin trace linking part, lot, work order, revision, serials, shipment & invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildSaleMarginTrace {
    pub work_order_id: String,
    pub revision: String,
    pub component_part: String,
    pub component_lot: String,
    pub finished_part: String,
    pub serials: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub units_built: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub units_shipped: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_cogs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_revenue: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_profit: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_margin_pct: Option<String>,
    pub invoice_ids: Vec<String>,
    pub shipment_ids: Vec<String>,
    pub evidence: Vec<EvidenceRef>,
}

/// Isolated next-design / future quote cost comparison (NEVER mutates posted history or inventory).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FutureQuoteRequest {
    pub proposal_id: String,
    pub date: NaiveDate,
    pub baseline_work_order_id: String,
    pub proposed_revision: String,
    pub proposed_part_id: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub planned_units: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub proposed_unit_price: Decimal,
    /// Optional explicit fit-check status (`"verified"`, `"unverified"`, `"blocked"`).
    #[serde(default = "default_unverified")]
    pub physical_fit_status: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_unverified() -> String {
    "unverified".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FutureQuoteComparison {
    pub proposal_id: String,
    pub date: NaiveDate,
    pub baseline_work_order_id: String,
    pub baseline_revision: String,
    pub proposed_revision: String,
    pub proposed_part_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub baseline_actual_unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub proposed_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub baseline_cost_for_planned_units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub proposed_cost_for_planned_units: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub possible_savings: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub historical_closed_gross_profit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub historical_closed_net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub change_to_historical_profit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub existing_stock_value_unchanged: Decimal,
    pub physical_fit_status: String,
    pub uncertainties: Vec<String>,
    pub posted_to_ledger: bool,
}

/// Request to close an accounting month (verifies Trial Balance & reconciled statements first).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloseMonthRequest {
    pub year: i32,
    pub month: u8,
    /// Require all bank/card accounts with imported statements to be reconciled to `0.00`.
    #[serde(default = "default_true")]
    pub require_bank_reconciliation: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonthCloseReport {
    pub period: String,
    pub status: PeriodStatus,
    pub checkpoint: Checkpoint,
    pub ledger_balanced: bool,
    pub bank_reconciliations_verified: Vec<ReconciliationReport>,
    pub statements: BooksFinancialStatements,
}

/// Complete owner-facing dashboard covering the 5 Books areas (`Review`, `Money Out`, `Money In`,
/// `Builds & Margin`, `Close & Vault`) for both Web and native Mac clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerDashboard {
    pub as_of: NaiveDate,
    pub vault: VaultSummary,
    pub period_status: PeriodStatus,
    pub statements: BooksFinancialStatements,
    pub accounts: Vec<BooksAccount>,
    pub purchase_orders: Vec<BooksPurchaseOrder>,
    pub goods_receipts: Vec<BooksGoodsReceipt>,
    pub vendor_bills: VendorBillsReport,
    pub customer_invoices: CustomerInvoicesReport,
    pub builds: Vec<BooksBuildRecord>,
    pub shipments: Vec<BooksShipment>,
    pub stock: BooksStockReport,
    pub margin_traces: Vec<BuildSaleMarginTrace>,
    pub future_quotes: Vec<FutureQuoteComparison>,
    pub reconciliations: Vec<ReconciliationReport>,
    pub unmatched_statement_lines: Vec<BankStatementLineView>,
    pub receipts_inbox: Vec<ReceiptRecord>,
    pub review_alerts: Vec<String>,
}

/// Manifest returned when exporting a reproducible Accountant / CPA package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountantExportManifest {
    pub export_dir: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub files: Vec<String>,
    pub vault_backup: ExportVaultReport,
    pub trial_balance_balanced: bool,
}

/// Computes complete financial statements (Trial Balance, P&L, Balance Sheet, Multi-Bank Cash Flow,
/// and Cash-Basis summary) live from `bomcad-finance`.
pub fn financial_statements(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    basis: AccountingBasis,
) -> ErpResult<BooksFinancialStatements> {
    let engine = build_finance_engine(ws)?;
    let tb = engine.trial_balance(ws.store(), ws.company(), to)?;
    let is = engine.income_statement(ws.store(), ws.company(), from, to)?;
    let bs = engine.balance_sheet(ws.store(), ws.company(), to)?;
    let cf = compute_multi_bank_cash_flow(ws, from, to)?;
    let cash_basis_summary = compute_cash_basis_summary(ws, from, to)?;

    let ledger_imbalance = (tb.total_debits - tb.total_credits).abs();
    let processor_fees = is
        .account_balances
        .get(&AccountCode::from(small_biz_accounts::PROCESSOR_FEES))
        .copied()
        .unwrap_or(Decimal::ZERO);
    let bank_fees = is
        .account_balances
        .get(&AccountCode::from(small_biz_accounts::BANK_FEES))
        .copied()
        .unwrap_or(Decimal::ZERO);

    let checking_balance = tb.account_debit_minus_credit(small_biz_accounts::CHECKING);
    let card_balance = -tb.account_debit_minus_credit(small_biz_accounts::CREDIT_CARD);
    let processor_balance = tb.account_debit_minus_credit(small_biz_accounts::PROCESSOR_CLEARING);
    let receipt_clearing_balance = -tb.account_debit_minus_credit(accounts::GR_IR_CLEARING);
    let tax_payable_balance = -tb.account_debit_minus_credit(accounts::TAX_PAYABLE);
    let opening_equity_balance = -tb.account_debit_minus_credit(small_biz_accounts::OPENING_EQUITY);

    Ok(BooksFinancialStatements {
        from,
        to,
        basis,
        trial_balance: tb,
        income_statement: is,
        balance_sheet: bs,
        cash_flow: cf,
        cash_basis_summary,
        ledger_imbalance,
        processor_fees,
        bank_fees,
        checking_balance,
        card_balance,
        processor_balance,
        receipt_clearing_balance,
        tax_payable_balance,
        opening_equity_balance,
    })
}

fn compute_multi_bank_cash_flow(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<MultiBankCashFlow> {
    let catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    let end_bs = engine.balance_sheet(ws.store(), ws.company(), to)?;
    let beg_bs = match from.pred_opt() {
        Some(prev) => engine.balance_sheet(ws.store(), ws.company(), prev)?,
        None => engine.balance_sheet(ws.store(), ws.company(), from)?,
    };
    let is = engine.income_statement(ws.store(), ws.company(), from, to)?;

    let bank_codes: Vec<AccountCode> = catalog
        .values()
        .filter(|a| a.role.is_cash_like())
        .map(|a| a.code.clone())
        .collect();
    let is_bank = |c: &AccountCode| bank_codes.iter().any(|b| b == c);

    let sum_banks = |bs: &BalanceSheet| -> Decimal {
        bs.assets
            .iter()
            .filter(|(k, _)| is_bank(k))
            .map(|(_, v)| *v)
            .sum()
    };

    let beginning_bank_cash = sum_banks(&beg_bs);
    let gl_total_bank_cash = sum_banks(&end_bs);

    let mut bank_account_balances = BTreeMap::new();
    for code in &bank_codes {
        let bal = end_bs.asset(code.as_str());
        if !bal.is_zero() || code.as_str() == small_biz_accounts::CHECKING {
            bank_account_balances.insert(code.as_str().to_string(), fmt_money_2(bal));
        }
    }

    let non_bank_assets = |bs: &BalanceSheet| -> Decimal {
        bs.assets
            .iter()
            .filter(|(k, _)| !is_bank(k))
            .map(|(_, v)| *v)
            .sum()
    };
    let all_liabs = |bs: &BalanceSheet| -> Decimal { bs.total_liabilities };
    let posted_equity = |bs: &BalanceSheet| -> Decimal {
        bs.equity_accounts.values().copied().sum()
    };

    let delta_non_bank_assets = -(non_bank_assets(&end_bs) - non_bank_assets(&beg_bs));
    let delta_liabs = all_liabs(&end_bs) - all_liabs(&beg_bs);
    let operating_adjustments = delta_non_bank_assets + delta_liabs;
    let operating_cash_flow = is.net_income + operating_adjustments;
    let investing_cash_flow = Decimal::ZERO;
    let financing_cash_flow = posted_equity(&end_bs) - posted_equity(&beg_bs);

    let net_change_in_cash = operating_cash_flow + investing_cash_flow + financing_cash_flow;
    let ending_bank_cash = beginning_bank_cash + net_change_in_cash;

    Ok(MultiBankCashFlow {
        from,
        to,
        net_income: is.net_income,
        operating_adjustments,
        operating_cash_flow,
        investing_cash_flow,
        financing_cash_flow,
        beginning_bank_cash,
        net_change_in_cash,
        ending_bank_cash,
        gl_total_bank_cash,
        bank_account_balances,
        reconciles_to_gl: ending_bank_cash == gl_total_bank_cash,
    })
}

fn compute_cash_basis_summary(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<CashBasisProfitAndLoss> {
    let catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;

    let is_cash_or_clearing = |code: &AccountCode| {
        catalog.get(code).is_some_and(|a| {
            matches!(a.role, AccountRole::Bank | AccountRole::ProcessorClearing)
        })
    };

    let mut receipts_rev = Decimal::ZERO;
    let mut disb_exp = Decimal::ZERO;

    for e in entries {
        if e.posting_date < from || e.posting_date > to || e.id.starts_with("OPEN-") {
            continue;
        }
        let touches_bank = e.lines.iter().any(|l| {
            catalog
                .get(&l.account)
                .is_some_and(|a| a.role == AccountRole::Bank)
        });
        if !touches_bank {
            continue;
        }
        // Ignore pure internal transfers between Balance Sheet bank/card/equity accounts.
        let mut net_bank_delta = Decimal::ZERO;
        let mut has_equity = false;
        let mut has_bank_only = true;
        for l in &e.lines {
            let role = catalog.get(&l.account).map(|a| a.role);
            if role == Some(AccountRole::Bank) {
                net_bank_delta += l.functional_debit - l.functional_credit;
            } else {
                if role == Some(AccountRole::Equity) {
                    has_equity = true;
                }
                if !is_cash_or_clearing(&l.account) && role != Some(AccountRole::CreditCard) {
                    has_bank_only = false;
                }
            }
        }
        if has_equity {
            continue;
        }
        // If bank paid credit card (Card liability -> Bank), include as cash disbursement; if bank->bank transfer, skip.
        let touches_card = e.lines.iter().any(|l| {
            catalog
                .get(&l.account)
                .is_some_and(|a| a.role == AccountRole::CreditCard)
        });
        if has_bank_only && !touches_card {
            // Pure Bank <-> Bank transfer (net_bank_delta == 0) or processor deposit:
            if net_bank_delta > Decimal::ZERO {
                receipts_rev += net_bank_delta;
            }
            continue;
        }
        if net_bank_delta > Decimal::ZERO {
            receipts_rev += net_bank_delta;
        } else if net_bank_delta < Decimal::ZERO {
            disb_exp += -net_bank_delta;
        }
    }

    Ok(CashBasisProfitAndLoss {
        from,
        to,
        cash_receipts_revenue: receipts_rev,
        cash_disbursements_expense: disb_exp,
        net_cash_income: receipts_rev - disb_exp,
        note: "Bank activity excludes opening funds and internal bank transfers. Use the income statement to see accrual profit.".to_string(),
    })
}

/// Evaluates an isolated future revision quote against an actual historical work order without
/// modifying posted inventory, journals, or closed-period profit.
pub fn evaluate_future_quote(
    ws: &BooksWorkspace,
    req: FutureQuoteRequest,
) -> ErpResult<FutureQuoteComparison> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.quote.compare")?;
    let prop_id = req.proposal_id.trim();
    if prop_id.is_empty() {
        return Err(ErpError::Validation("proposal_id must not be empty".into()));
    }
    if req.planned_units <= Decimal::ZERO || req.proposed_unit_price <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "planned_units and proposed_unit_price must be positive".into(),
        ));
    }

    let build = list_builds(ws)?
        .into_iter()
        .find(|b| b.work_order_id == req.baseline_work_order_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound(format!(
                "baseline work order '{}' not found",
                req.baseline_work_order_id
            ))
        })?;

    // Capture historical financials BEFORE & AFTER to prove zero mutation!
    let hist_period = FiscalPeriod::from_date(build.date);
    let hist_start = NaiveDate::from_ymd_opt(hist_period.year, hist_period.period as u32, 1)
        .unwrap_or(build.date);
    let hist_end = bomcad_finance::period_end_date(hist_period)?;
    let before_stmts = financial_statements(ws, hist_start, hist_end, AccountingBasis::Accrual)?;
    let before_stock = list_stock(ws, hist_end)?;

    let ccy = ws.currency();
    let prop_unit = round_ccy(req.proposed_unit_price, ccy);
    let baseline_cost = round_ccy(build.actual_unit_cost * req.planned_units, ccy);
    let proposed_cost = round_ccy(prop_unit * req.planned_units, ccy);
    let possible_savings = baseline_cost - proposed_cost;

    let mut uncertainties = vec![
        format!(
            "Physical fit status is '{}': verify clearance and mounting compatibility in Bomcad Fit before ordering.",
            req.physical_fit_status
        ),
        "Assumes comparable reliability, flow/performance specs, warranty rate, and zero added tooling, assembly labor, or scrap.".to_string(),
        format!(
            "Applies ONLY to the next {} planned units ({}); existing on-hand stock ({}) and historical {} profit ({}) remain untouched.",
            req.planned_units,
            req.proposed_revision,
            fmt_money_2(before_stock.total_stock_value),
            hist_period.key(),
            fmt_money_2(before_stmts.income_statement.net_income)
        ),
    ];
    if !req.notes.trim().is_empty() {
        uncertainties.push(format!("Owner note: {}", req.notes.trim()));
    }

    let comparison = FutureQuoteComparison {
        proposal_id: prop_id.to_string(),
        date: req.date,
        baseline_work_order_id: build.work_order_id.clone(),
        baseline_revision: build.revision.clone(),
        proposed_revision: req.proposed_revision.trim().to_string(),
        proposed_part_id: req.proposed_part_id.trim().to_string(),
        planned_units: req.planned_units,
        baseline_actual_unit_cost: build.actual_unit_cost,
        proposed_unit_price: prop_unit,
        baseline_cost_for_planned_units: baseline_cost,
        proposed_cost_for_planned_units: proposed_cost,
        possible_savings,
        historical_closed_gross_profit: before_stmts.income_statement.gross_margin,
        historical_closed_net_income: before_stmts.income_statement.net_income,
        change_to_historical_profit: Decimal::ZERO,
        existing_stock_value_unchanged: before_stock.total_stock_value,
        physical_fit_status: req.physical_fit_status.clone(),
        uncertainties,
        posted_to_ledger: false,
    };

    // Persist proposal as an isolated non-GL event (`books_quote_proposal`) so it never touches GL or stock!
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_quote_proposal",
        prop_id,
        "books.future_quote_recorded",
        serde_json::to_value(&comparison)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;

    Ok(comparison)
}

pub fn list_future_quotes(ws: &BooksWorkspace) -> ErpResult<Vec<FutureQuoteComparison>> {
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_quote_proposal".to_string()),
        event_type: Some("books.future_quote_recorded".to_string()),
        ..Default::default()
    })?;
    let mut map: BTreeMap<String, FutureQuoteComparison> = BTreeMap::new();
    for ev in events {
        if let Ok(q) = serde_json::from_value::<FutureQuoteComparison>(ev.payload) {
            map.insert(q.proposal_id.clone(), q);
        }
    }
    Ok(map.into_values().collect())
}

/// Closes an accounting month after verifying balanced Trial Balance and zero bank reconciliation differences.
pub fn close_month(ws: &BooksWorkspace, req: CloseMonthRequest) -> ErpResult<MonthCloseReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.period.close")?;
    let period = FiscalPeriod::new(req.year, req.month)?;
    let from = NaiveDate::from_ymd_opt(req.year, req.month as u32, 1)
        .ok_or_else(|| ErpError::Validation("invalid period year/month".into()))?;
    let to = bomcad_finance::period_end_date(period)?;

    let accounts = list_accounts(ws, to)?;
    let mut verified_recs = Vec::new();
    for acct in accounts.iter().filter(|a| a.role.is_reconcilable()) {
        let lines = list_statement_lines(ws, acct.code.as_str())?;
        let rec = reconciliation_status(
            ws,
            ReconcileStatusRequest {
                account_code: acct.code.as_str().to_string(),
                cutoff_date: to,
                statement_opening: None,
                statement_closing: None,
            },
        )?;
        let has_activity = !acct.balance.is_zero()
            || lines.iter().any(|l| (from..=to).contains(&l.date) && !l.removed)
            || !rec.outstanding_book_items.is_empty();
        if !has_activity && rec.status == "missing_statement" {
            continue;
        }
        if req.require_bank_reconciliation && rec.status == "missing_statement" {
            return Err(ErpError::Validation(format!(
                "cannot close period {} without a statement for {} ({})",
                period.key(), acct.name, acct.code.as_str()
            )));
        }
        if req.require_bank_reconciliation && !rec.is_reconciled {
            return Err(ErpError::Validation(format!(
                "cannot close period {}: account '{}' ({}) has unreconciled bank difference {} ({} unmatched lines)",
                period.key(),
                acct.code.as_str(),
                acct.name,
                rec.reconciliation_difference,
                rec.unmatched_statement_lines.len()
            )));
        }
        verified_recs.push(rec);
    }

    let engine = build_finance_engine(ws)?;
    let checkpoint = engine.close_period(ws.store(), &actor, ws.company(), period)?;
    let stmts = financial_statements(ws, from, to, AccountingBasis::Accrual)?;

    Ok(MonthCloseReport {
        period: period.key(),
        status: PeriodStatus::Closed,
        checkpoint,
        ledger_balanced: stmts.ledger_imbalance.is_zero(),
        bank_reconciliations_verified: verified_recs,
        statements: stmts,
    })
}

/// Computes the complete owner-facing dashboard snapshot (Review, Money Out, Money In, Builds & Margin, Close & Vault).
pub fn owner_dashboard(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<OwnerDashboard> {
    let period = FiscalPeriod::from_date(as_of);
    let month_start = NaiveDate::from_ymd_opt(period.year, period.period as u32, 1).unwrap_or(as_of);

    let vault = ws.summary()?;
    let engine = build_finance_engine(ws)?;
    let period_status = engine.period_status(ws.store(), ws.company(), period)?;
    let statements = financial_statements(ws, month_start, as_of, AccountingBasis::Accrual)?;
    let accounts = list_accounts(ws, as_of)?;
    let purchase_orders = list_purchase_orders(ws)?;
    let goods_receipts = list_goods_receipts(ws)?;
    let vendor_bills = list_vendor_bills(ws, as_of)?;
    let customer_invoices = list_customer_invoices(ws, as_of)?;
    let mut builds = list_builds(ws)?;
    builds.retain(|build| build.date <= as_of);
    let mut shipments = list_shipments(ws)?;
    shipments.retain(|shipment| shipment.date <= as_of);
    let stock = list_stock(ws, as_of)?;
    let future_quotes = list_future_quotes(ws)?;
    let receipts_inbox = list_receipts(ws)?;

    // Build end-to-end hardware margin traces (`Build -> Shipment -> Invoice -> Gross Margin`).
    let mut margin_traces = Vec::new();
    for b in &builds {
        let rel_ships: Vec<&BooksShipment> = shipments
            .iter()
            .filter(|s| s.work_order_id == b.work_order_id)
            .collect();
        let ship_ids: Vec<String> = rel_ships.iter().map(|s| s.shipment_id.clone()).collect();
        let units_shipped: Decimal = rel_ships.iter().map(|s| s.units_shipped).sum();
        let actual_cogs: Decimal = rel_ships.iter().map(|s| s.total_cogs).sum();

        let rel_invs: Vec<&BooksInvoice> = customer_invoices
            .invoices
            .iter()
            .filter(|inv| {
                inv.shipment_id
                    .as_ref()
                    .is_some_and(|sid| ship_ids.contains(sid))
            })
            .collect();
        let inv_ids: Vec<String> = rel_invs.iter().map(|i| i.invoice_id.clone()).collect();
        let invoiced_revenue: Decimal = rel_invs.iter().map(|i| i.subtotal).sum();
        let gross_profit = invoiced_revenue - actual_cogs;
        let gross_margin_pct = if invoiced_revenue.is_zero() {
            None
        } else {
            let pct = (gross_profit / invoiced_revenue * Decimal::from(100))
                .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
            Some(format!("{pct:.2}%"))
        };

        let mut evidence = vec![EvidenceRef {
            kind: "build".to_string(),
            id: b.work_order_id.clone(),
            label: format!(
                "Build {} · {} rev {} · lot {} @ ${}",
                b.work_order_id,
                b.component_part.as_str(),
                b.revision,
                b.component_lot.as_str(),
                fmt_money_2(b.actual_unit_cost)
            ),
            attachment_id: None,
            journal_entry_id: Some(b.issue_journal_id.clone()),
            part_id: Some(b.component_part.as_str().to_string()),
            lot_id: Some(b.component_lot.as_str().to_string()),
            serial_no: b.serials.first().cloned(),
            date: Some(b.date),
        }];
        for inv in &rel_invs {
            evidence.push(EvidenceRef {
                kind: "invoice".to_string(),
                id: inv.invoice_id.clone(),
                label: format!("Invoice {} ({})", inv.invoice_id, inv.customer_name),
                attachment_id: None,
                journal_entry_id: Some(inv.journal_entry_id.clone()),
                part_id: Some(b.finished_part.as_str().to_string()),
                lot_id: Some(b.component_lot.as_str().to_string()),
                serial_no: None,
                date: Some(inv.date),
            });
        }

        margin_traces.push(BuildSaleMarginTrace {
            work_order_id: b.work_order_id.clone(),
            revision: b.revision.clone(),
            component_part: b.component_part.as_str().to_string(),
            component_lot: b.component_lot.as_str().to_string(),
            finished_part: b.finished_part.as_str().to_string(),
            serials: b.serials.clone(),
            units_built: b.units_built,
            actual_unit_cost: b.actual_unit_cost,
            units_shipped,
            actual_cogs,
            invoiced_revenue,
            gross_profit,
            gross_margin_pct,
            invoice_ids: inv_ids,
            shipment_ids: ship_ids,
            evidence,
        });
    }

    // Reconciliations and unmatched statement lines across all Bank/Credit Card accounts.
    let mut reconciliations = Vec::new();
    let mut unmatched_statement_lines = Vec::new();
    let mut review_alerts = Vec::new();

    for acct in accounts.iter().filter(|a| a.role.is_reconcilable()) {
        let lines = list_statement_lines(ws, acct.code.as_str())?;
        let has_activity = !lines.is_empty() || !acct.balance.is_zero();
        if !has_activity && acct.code.as_str() != small_biz_accounts::CHECKING {
            continue;
        }
        let rec = reconciliation_status(
            ws,
            ReconcileStatusRequest {
                account_code: acct.code.as_str().to_string(),
                cutoff_date: as_of,
                statement_opening: None,
                statement_closing: None,
            },
        )?;
        for u in &rec.unmatched_statement_lines {
            unmatched_statement_lines.push(u.clone());
        }
        if !rec.reconciliation_difference.is_zero() || !rec.books_minus_statement.is_zero() {
            review_alerts.push(format!(
                "{} ({}) has bank difference {} (books {} vs statement {})",
                acct.name,
                acct.code.as_str(),
                fmt_money_2(rec.books_minus_statement),
                fmt_money_2(rec.books_balance),
                fmt_money_2(rec.statement_closing)
            ));
        }
        for w in &rec.modified_cleared_warnings {
            review_alerts.push(w.clone());
        }
        reconciliations.push(rec);
    }

    let pending_rcpts = receipts_inbox
        .iter()
        .filter(|r| r.status != "approved")
        .count();
    if pending_rcpts > 0 {
        review_alerts.push(format!(
            "{pending_rcpts} receipt{} waiting for owner review",
            if pending_rcpts == 1 { "" } else { "s" }
        ));
    }
    if !statements.receipt_clearing_balance.is_zero() {
        review_alerts.push(format!(
            "Receipt clearing (2110) has {} awaiting supplier bill match",
            fmt_money_2(statements.receipt_clearing_balance)
        ));
    }
    if vendor_bills.total_overdue_bills > Decimal::ZERO {
        review_alerts.push(format!(
            "Overdue vendor bills: {}",
            fmt_money_2(vendor_bills.total_overdue_bills)
        ));
    }
    if customer_invoices.total_overdue_invoices > Decimal::ZERO {
        review_alerts.push(format!(
            "Overdue customer invoices: {}",
            fmt_money_2(customer_invoices.total_overdue_invoices)
        ));
    }

    Ok(OwnerDashboard {
        as_of,
        vault,
        period_status,
        statements,
        accounts,
        purchase_orders,
        goods_receipts,
        vendor_bills,
        customer_invoices,
        builds,
        shipments,
        stock,
        margin_traces,
        future_quotes,
        reconciliations,
        unmatched_statement_lines,
        receipts_inbox,
        review_alerts,
    })
}

/// Exports a reproducible Accountant / Bookkeeper package (CSV reports, JSON reconciliations,
/// and a full portable `.tar.gz` SQLite vault backup).
pub fn export_accountant_package(
    ws: &BooksWorkspace,
    dest_dir: impl AsRef<Path>,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<AccountantExportManifest> {
    let dir = dest_dir.as_ref();
    fs::create_dir_all(dir)?;
    set_private_dir_perms(dir)?;

    let stmts = financial_statements(ws, from, to, AccountingBasis::Accrual)?;
    let dash = owner_dashboard(ws, to)?;
    let engine = build_finance_engine(ws)?;
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;

    let mut files = Vec::new();

    // 1. Trial Balance CSV
    let mut tb_csv = String::from("account,name,type,total_debit,total_credit,net_debit,net_credit\n");
    for l in &stmts.trial_balance.lines {
        tb_csv.push_str(&format!(
            "{},\"{}\",{:?},{},{},{},{}\n",
            l.account.as_str(),
            l.name.replace('"', "\"\""),
            l.account_type,
            fmt_money_2(l.total_debit),
            fmt_money_2(l.total_credit),
            fmt_money_2(l.net_debit),
            fmt_money_2(l.net_credit),
        ));
    }
    write_private_file(dir.join("trial_balance.csv"), tb_csv.as_bytes())?;
    files.push("trial_balance.csv".to_string());

    // 2. Profit & Loss CSV
    let mut pl_csv = String::from("account,name,balance\n");
    for (acct, bal) in &stmts.income_statement.account_balances {
        let name = engine.coa().name_or_code(acct);
        pl_csv.push_str(&format!(
            "{},\"{}\",{}\n",
            acct.as_str(),
            name.replace('"', "\"\""),
            fmt_money_2(*bal)
        ));
    }
    pl_csv.push_str(&format!(
        "NET_INCOME,\"Net Income\",{}\n",
        fmt_money_2(stmts.income_statement.net_income)
    ));
    write_private_file(dir.join("profit_and_loss.csv"), pl_csv.as_bytes())?;
    files.push("profit_and_loss.csv".to_string());

    // 3. Balance Sheet CSV
    let mut bs_csv = String::from("section,account,name,balance\n");
    for (acct, bal) in &stmts.balance_sheet.assets {
        bs_csv.push_str(&format!(
            "Asset,{},\"{}\",{}\n",
            acct.as_str(),
            engine.coa().name_or_code(acct).replace('"', "\"\""),
            fmt_money_2(*bal)
        ));
    }
    for (acct, bal) in &stmts.balance_sheet.liabilities {
        bs_csv.push_str(&format!(
            "Liability,{},\"{}\",{}\n",
            acct.as_str(),
            engine.coa().name_or_code(acct).replace('"', "\"\""),
            fmt_money_2(*bal)
        ));
    }
    for (acct, bal) in &stmts.balance_sheet.equity_accounts {
        bs_csv.push_str(&format!(
            "Equity,{},\"{}\",{}\n",
            acct.as_str(),
            engine.coa().name_or_code(acct).replace('"', "\"\""),
            fmt_money_2(*bal)
        ));
    }
    bs_csv.push_str(&format!(
        "Equity,NET_INCOME,\"Current Period Net Income\",{}\n",
        fmt_money_2(stmts.balance_sheet.current_period_net_income)
    ));
    write_private_file(dir.join("balance_sheet.csv"), bs_csv.as_bytes())?;
    files.push("balance_sheet.csv".to_string());

    // 4. General Ledger CSV
    let mut gl_csv = String::from("date,entry_id,reference,account,account_name,debit,credit,memo\n");
    for e in &entries {
        if e.posting_date > to {
            continue;
        }
        for l in &e.lines {
            gl_csv.push_str(&format!(
                "{},{},\"{}\",{},\"{}\",{},{},\"{}\"\n",
                e.posting_date,
                e.id,
                e.reference.replace('"', "\"\""),
                l.account.as_str(),
                engine.coa().name_or_code(&l.account).replace('"', "\"\""),
                fmt_money_2(l.functional_debit),
                fmt_money_2(l.functional_credit),
                l.memo.replace('"', "\"\""),
            ));
        }
    }
    write_private_file(dir.join("general_ledger.csv"), gl_csv.as_bytes())?;
    files.push("general_ledger.csv".to_string());

    // 5. Reconciliations & AP/AR Aging JSON
    write_private_file(
        dir.join("reconciliations.json"),
        &serde_json::to_vec_pretty(&dash.reconciliations)?,
    )?;
    files.push("reconciliations.json".to_string());

    write_private_file(
        dir.join("ap_ar_aging.json"),
        &serde_json::to_vec_pretty(&serde_json::json!({
            "vendor_bills": dash.vendor_bills,
            "customer_invoices": dash.customer_invoices,
        }))?,
    )?;
    files.push("ap_ar_aging.json".to_string());

    // 6. Full portable SQLite vault backup
    let backup = ws.export_vault_backup(dir.join("vault-backup.tar.gz"))?;
    files.push("vault-backup.tar.gz".to_string());

    let manifest = AccountantExportManifest {
        export_dir: dir.display().to_string(),
        from,
        to,
        files,
        vault_backup: backup,
        trial_balance_balanced: stmts.trial_balance.is_balanced,
    };
    write_private_file(
        dir.join("accountant_manifest.json"),
        &serde_json::to_vec_pretty(&manifest)?,
    )?;

    Ok(manifest)
}

fn write_private_file(path: impl AsRef<Path>, bytes: &[u8]) -> ErpResult<()> {
    fs::write(path.as_ref(), bytes)?;
    set_private_file_perms(path.as_ref())?;
    Ok(())
}
