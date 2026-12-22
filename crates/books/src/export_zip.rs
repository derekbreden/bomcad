//! Downloadable CPA accountant package (`.zip`) and CPA adjusting-entry round-trip importer.
//!
//! Exports one self-contained, checksum-verified `.zip` artifact ready to stream over HTTP
//! (`GET /api/tenants/{tenant}/exports/accountant/download`) containing:
//! - `01_profit_and_loss_cash.csv` (Cash-Basis P&L grouped by `tax_line_hint`)
//! - `02_profit_and_loss_accrual.csv` (Accrual P&L grouped by `tax_line_hint`)
//! - `03_balance_sheet.csv` (Full Balance Sheet: Assets, Contra-Assets, Liabilities, Equity, Net Income)
//! - `04_trial_balance.csv` (Balanced Trial Balance: Total Debits == Total Credits)
//! - `05_general_ledger_detail.csv` (Full GL Detail with Payee, CheckNumber, Class_Enterprise)
//! - `06_schedule_f_form_1040.csv` (IRS Schedule F Form 1040 on `ag_farm` profiles) or
//!   `06_cogs_inventory_rollforward.csv` (Schedule C Part III / Form 1125-A COGS Rollforward on commercial/manufacturing profiles)
//! - `07_1099_summary.csv` (1099-NEC / 1099-MISC non-card vendor disbursements summary)
//! - `08_fixed_assets_depreciation.csv` (Fixed assets & depreciation schedule)
//! - `09_bank_reconciliation.pdf` (Printable white-label CPA reconciliation summary PDF)
//! - `10_cpa_adjustments_template.csv` (Round-trip adjusting-entry template)
//! - `manifest.json` (SHA-256 integrity manifest of every file inside the `.zip`)
//!
//! Also provides [`import_cpa_adjusting_entries_csv`] to round-trip CPA year-end
//! adjusting journal entries cleanly back into the canonical ledger.

mod iif_export;
mod inventory_costs;
mod ledger_csv;
mod schedules_csv;
pub use iif_export::*;
use ledger_csv::*;
pub use schedules_csv::*;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Write};

use bomcad_docs_pdf::{merge_pdf_bytes, render_bank_recon_pdf};
use bomcad_erp_core::{
    AccountCode, AccountType, DimensionTags, ErpError, ErpResult, EventFilter, EventStore,
    FiscalPeriod, JournalEntry, JournalLine, accounts,
};
use bomcad_finance::{ChartOfAccounts, IncomeStatement};
use bomcad_master::BusinessProfile;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, find_existing_journal, list_accounts,
    load_accounts_catalog, require_active_account, small_biz_accounts,
};
use crate::ag_domain::{
    GrainBinDepositRecord, GrainContractRecord, crop_share_statement,
    list_ccc_loan_settlements, list_ccc_loans, list_coop_equity_redemptions,
    list_crop_share_leases, list_crop_share_splits, list_grain_tickets, list_patronage_dividends,
};
use crate::assets_loans::{
    Form1099Type, Iris1099Row, LoanKind, build_1099_iris_export, collect_1099_summary_and_journals,
    form_1099_threshold, list_fixed_assets, list_loan_draws_as_of, list_loan_payments_as_of,
    loan_summaries_as_of,
};
use crate::banking::{
    PaperReconcileStatusRequest, bank_statement_document, list_statement_lines, statement_dates,
};
use crate::builds_sales::list_customer_invoices;
use crate::checks::{check_number_from_reference, list_checks};
use crate::pdf::company_branding_from_workspace;
use crate::purchasing::list_vendor_bills;
use crate::receipts::list_receipts;
use crate::reports::{
    build_schedule_f_report, build_schedule_f_report_from_is, classify_asset_class,
    classify_liability_class, collect_cash_basis_pnl_lines, compute_cash_basis_income_statement,
    financial_statements, is_ag_farm_workspace, is_form_4797_account,
};
use crate::tax_payroll::{
    FuelKind, PayrollImportSummary, fuel_activity,
};
use crate::types::{AccountingBasis, ActionSignOff, fmt_money_2, round_ccy};
use crate::workspace::{BooksWorkspace, sha256_hex};

/// Current CPA accountant `.zip` package format version.
pub const ACCOUNTANT_ZIP_FORMAT_VERSION: u32 = 1;

/// Downloadable CPA accountant package `.zip` artifact ready to stream over HTTP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountantZipArtifact {
    pub filename: String,
    pub sha256: String,
    pub size_bytes: usize,
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_exceptions: Vec<String>,
    #[serde(skip_serializing, default)]
    pub zip_bytes: Vec<u8>,
}

/// JSON integrity manifest written as `manifest.json` inside the accountant `.zip`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountantZipManifest {
    pub format_version: u32,
    pub company_code: String,
    pub legal_name: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub currency: String,
    pub generated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_digest_sha256: Option<String>,
    #[serde(default)]
    pub verified_latest_seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_exceptions: Vec<String>,
    pub files_sha256: BTreeMap<String, String>,
}

/// Result of importing CPA year-end adjusting journal entries from CSV.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpaAdjustmentsImportResult {
    pub posted_count: usize,
    pub skipped_existing_count: usize,
    pub entry_ids: Vec<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credits: Decimal,
}

/// Builds the canonical 11-file CPA Accountant Package `.zip` entirely in memory,
/// ready to stream directly over HTTP (`GET /api/tenants/{tenant}/exports/accountant/download`).
pub fn build_accountant_zip_bytes(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    profile: &str,
) -> ErpResult<AccountantZipArtifact> {
    build_accountant_zip_bytes_extended(ws, from, to, profile, false)
}

/// Builds the CPA Accountant Package `.zip`, producing the exact 11-file baseline when
/// `include_supplemental == false` and adding 4 extended CPA tax schedules (`11_cash_to_accrual_bridge.csv`,
/// `12_form_4136_fuel_credit.csv`, `13_form_943_payroll_summary.csv`, `14_loan_loc_interest_schedule.csv`)
/// when `include_supplemental == true`.
pub fn build_accountant_zip_bytes_extended(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    profile: &str,
    include_supplemental: bool,
) -> ErpResult<AccountantZipArtifact> {
    if to < from {
        return Err(ErpError::Validation(format!(
            "accountant export end date ({to}) cannot precede start date ({from})"
        )));
    }

    let snap = ws.snapshot()?;
    let ws = &snap.workspace;

    let verification = crate::verify::verify_workspace(ws)?;
    let mut blocking_failures: Vec<String> = verification
        .checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| {
            let first = c.issues.first().map(String::as_str).unwrap_or(&c.summary);
            format!("{}: {}", c.label, first)
        })
        .collect();
    blocking_failures.extend(crate::verify::check_period_cutoff_controls(ws, to)?);
    if !blocking_failures.is_empty() {
        return Err(ErpError::Validation(format!(
            "refusing CPA export because workspace verification failed ({})",
            blocking_failures.join("; ")
        )));
    }

    let profile_norm = normalize_profile_for_workspace(ws, profile);
    let engine = build_finance_engine(ws)?;
    let stmts = financial_statements(ws, from, to, AccountingBasis::Accrual)?;
    let all_entries = engine.load_journal_entries(ws.store(), ws.company())?;
    let catalog = export_accounts(ws, engine.coa(), &all_entries, to)?;

    // Build cross-referenced Payee / Check# metadata lookup tables from the books' events.
    let enrich = build_gl_enrichment(ws, &all_entries)?;

    let is_ag_farm = matches!(profile_norm.as_str(), "ag_farm" | "farm" | "schedule_f")
        || ws.business_profile() == Some(BusinessProfile::AgFarm);

    let mut ordered_files: Vec<(String, Vec<u8>)> = Vec::with_capacity(if include_supplemental {
        if is_ag_farm { 19 } else { 15 }
    } else {
        11
    });

    // 01. Cash-Basis P&L grouped by tax_line_hint (driven by canonical `reports.rs` cash engine).
    let pl_cash = build_cash_basis_pl_csv(ws, &catalog, &stmts.income_statement, &profile_norm)?;
    ordered_files.push(("01_profit_and_loss_cash.csv".into(), pl_cash.into_bytes()));

    // 02. Accrual P&L grouped by tax_line_hint (per-line parity with Cash P&L).
    let pl_accrual = build_accrual_pl_csv(
        &catalog,
        engine.coa(),
        &all_entries,
        &stmts.income_statement,
        &profile_norm,
    )?;
    ordered_files.push((
        "02_profit_and_loss_accrual.csv".into(),
        pl_accrual.into_bytes(),
    ));

    // 03. Full Balance Sheet (every non-zero Asset, Contra-Asset, Liability, Equity, Retained Earnings, Net Income).
    let bs_csv = build_balance_sheet_csv(&catalog, &stmts.balance_sheet, stmts.balance_sheet_basis)?;
    ordered_files.push(("03_balance_sheet.csv".into(), bs_csv.into_bytes()));

    // 04. Balanced Trial Balance.
    let tb_csv = build_trial_balance_csv(&stmts.trial_balance)?;
    ordered_files.push(("04_trial_balance.csv".into(), tb_csv.into_bytes()));

    // 05. Full General Ledger Detail.
    let gl_csv = build_gl_detail_csv(&catalog, &all_entries, &enrich, from, to)?;
    ordered_files.push(("05_general_ledger_detail.csv".into(), gl_csv.into_bytes()));

    // 06. Farm profiles export IRS Schedule F (Form 1040); commercial/manufacturing profiles export
    //     Schedule C Part III / Form 1125-A COGS & Inventory Rollforward.
    let mut cogs_rollforward_variance = Decimal::ZERO;
    if is_ag_farm {
        let sf_csv = build_schedule_f_csv(
            ws,
            &catalog,
            &engine,
            &stmts.income_statement,
            from,
            to,
        )?;
        ordered_files.push(("06_schedule_f_form_1040.csv".into(), sf_csv.into_bytes()));
    } else {
        let (cogs_csv, residual_variance) = build_cogs_rollforward_csv(
            ws, &catalog, engine.coa(), &stmts, &all_entries,
        )?;
        cogs_rollforward_variance = residual_variance;
        ordered_files.push((
            "06_cogs_inventory_rollforward.csv".into(),
            cogs_csv.into_bytes(),
        ));
    }

    // 07. 1099-NEC / 1099-MISC Summary.
    let f1099_csv = build_1099_summary_csv(ws, &catalog, &all_entries, &enrich, from, to)?;
    ordered_files.push(("07_1099_summary.csv".into(), f1099_csv.into_bytes()));

    // 08. Fixed Assets & Depreciation Schedule (with Form 4797 Part I/III columns).
    let fa_csv = build_fixed_assets_csv(
        ws, &catalog, &all_entries, &stmts.balance_sheet, &stmts.income_statement, from, to,
    )?;
    ordered_files.push((
        "08_fixed_assets_depreciation.csv".into(),
        fa_csv.into_bytes(),
    ));

    // 09. Printable CPA Bank Reconciliation PDF (includes Checking, Savings, Credit Card, Operating LOC).
    let recon_pdf = build_bank_reconciliation_pdf(ws, from, to)?;
    ordered_files.push(("09_bank_reconciliation.pdf".into(), recon_pdf));

    // 10. Round-trip CPA Adjusting Entries CSV Template.
    let template_csv = "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo,Period\n".to_string();
    ordered_files.push((
        "10_cpa_adjustments_template.csv".into(),
        template_csv.into_bytes(),
    ));

    if include_supplemental {
        // 11. Cash-to-Accrual P&L Bridge.
        let bridge_csv = build_cash_to_accrual_bridge_csv(
            ws,
            &catalog,
            &stmts.income_statement,
            from,
            to,
        )?;
        ordered_files.push((
            "11_cash_to_accrual_bridge.csv".into(),
            bridge_csv.into_bytes(),
        ));

        // 12. IRS Form 4136 Fuel Tax Credit Schedule (+ NE state off-road refund estimate).
        let fuel_csv = build_form_4136_fuel_csv(ws, from, to)?;
        ordered_files.push((
            "12_form_4136_fuel_credit.csv".into(),
            fuel_csv.into_bytes(),
        ));

        // 13. IRS Form 941 / Form 943 & H-2A Payroll Summary.
        let payroll_csv =
            build_form_943_payroll_csv(ws, &catalog, &stmts.income_statement, from, to)?;
        ordered_files.push((
            "13_form_943_payroll_summary.csv".into(),
            payroll_csv.into_bytes(),
        ));

        // 14. Term Loan & Operating LOC Interest & Principal Schedule.
        let loan_csv = build_loan_loc_interest_csv(
            ws,
            &catalog,
            &stmts.balance_sheet,
            &stmts.income_statement,
            from,
            to,
        )?;
        ordered_files.push((
            "14_loan_loc_interest_schedule.csv".into(),
            loan_csv.into_bytes(),
        ));

        if is_ag_farm {
            // 15. Grain Scale Tickets, Marketing Contracts & On-Farm Bin Balances.
            let grain_csv = build_grain_tickets_and_contracts_csv(ws, from, to)?;
            ordered_files.push((
                "15_grain_tickets_and_contracts.csv".into(),
                grain_csv.into_bytes(),
            ));

            // 16. Co-op Patronage Dividends (IRS Form 1099-PATR) & Retained Equity Redemptions.
            let patr_csv = build_patronage_1099_patr_csv(ws, from, to)?;
            ordered_files.push((
                "16_patronage_1099_patr.csv".into(),
                patr_csv.into_bytes(),
            ));

            // 17. USDA FSA / CCC Commodity Marketing Loans, MLG & LDP Schedule.
            let ccc_csv = build_ccc_loans_and_mlg_csv(ws, from, to)?;
            ordered_files.push((
                "17_ccc_loans_and_mlg.csv".into(),
                ccc_csv.into_bytes(),
            ));

            // 18. Crop-Share Landlord Leases & IRS Form 4835 Summary.
            let cs_csv = build_form_4835_crop_share_csv(ws, from, to)?;
            ordered_files.push((
                "18_form_4835_crop_share.csv".into(),
                cs_csv.into_bytes(),
            ));
        }
    }

    // Collect CPA review exceptions (GL balances lacking supporting subledger registers
    // and farm accounts classified onto Schedule F by heuristic rather than explicit tax_line_hint).
    let mut review_exceptions = collect_cpa_review_exceptions(
        ws,
        &catalog,
        &stmts.balance_sheet,
        &stmts.income_statement,
        from,
        to,
        is_ag_farm,
        include_supplemental,
    )?;
    if !is_ag_farm && cogs_rollforward_variance.abs() > Decimal::new(1, 2) {
        review_exceptions.push(format!(
            "COGS & Inventory Rollforward (06_cogs_inventory_rollforward.csv) has unexplained variance of {} vs GL COGS; review beginning inventory and manual inventory entries",
            fmt_money_2(cogs_rollforward_variance)
        ));
    }
    let period_cutoff_key = format!("{:04}-{:02}", to.year(), to.month());
    for waived in &verification.waived_bank_reconciliation_periods {
        let canonical = waived
            .period
            .rsplit(':')
            .next()
            .unwrap_or(waived.period.as_str());
        if canonical <= period_cutoff_key.as_str() {
            let accts = if waived.unreconciled_accounts.is_empty() {
                "bank account(s) unreconciled".to_string()
            } else {
                waived.unreconciled_accounts.join(", ")
            };
            let reason_suffix = waived
                .reason
                .as_deref()
                .map(|r| format!(" (reason: {r})"))
                .unwrap_or_else(|| " (no waiver reason recorded)".to_string());
            review_exceptions.push(format!(
                "Closed period {} waived bank reconciliation for {}{}; confirm bank statements before finalizing filings",
                waived.period, accts, reason_suffix
            ));
        }
    }

    // Final file: manifest.json — SHA-256 of every file inside the `.zip`.
    let mut files_sha256 = BTreeMap::new();
    for (name, bytes) in &ordered_files {
        files_sha256.insert(name.clone(), sha256_hex(bytes));
    }
    let manifest = AccountantZipManifest {
        format_version: ACCOUNTANT_ZIP_FORMAT_VERSION,
        company_code: ws.company().as_str().to_string(),
        legal_name: ws.company_details().legal_name.clone(),
        from,
        to,
        currency: ws.currency().to_string(),
        generated_at: Utc::now(),
        audit_digest_sha256: Some(verification.audit_digest_sha256),
        verified_latest_seq: verification.latest_seq,
        review_exceptions: review_exceptions.clone(),
        files_sha256,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    ordered_files.push(("manifest.json".into(), manifest_bytes));

    // Package all files into a deterministic Deflate-compressed `.zip` buffer.
    let mut zip_buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut zip_buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in &ordered_files {
            writer
                .start_file(name, opts)
                .map_err(|e| ErpError::Storage(format!("zip start_file '{name}' error: {e}")))?;
            writer.write_all(bytes)?;
        }
        writer
            .finish()
            .map_err(|e| ErpError::Storage(format!("zip finish error: {e}")))?;
    }
    let zip_bytes = zip_buf.into_inner();
    let sha256 = sha256_hex(&zip_bytes);
    let size_bytes = zip_bytes.len();
    let files: Vec<String> = ordered_files.into_iter().map(|(n, _)| n).collect();
    let slug = sanitize_slug(ws.company().as_str());
    let filename = format!("accountant-package-{slug}-{from}-to-{to}.zip");

    Ok(AccountantZipArtifact {
        filename,
        sha256,
        size_bytes,
        files,
        review_exceptions,
        zip_bytes,
    })
}

/// Parses Delbert CPA's year-end adjusting journal entries CSV
/// (`Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo[,Period]`) and posts all new balanced
/// adjusting entries in ONE atomic batch commit (`CPA-ADJ-<EntryRef>`).
pub fn import_cpa_adjusting_entries_csv(
    ws: &BooksWorkspace,
    csv_text: &str,
    sign_off: ActionSignOff,
) -> ErpResult<CpaAdjustmentsImportResult> {
    import_cpa_adjusting_entries_csv_with_options(ws, csv_text, false, sign_off)
}

/// Extended atomic CPA adjusting-entry importer supporting Period-13 year-end audit adjustments
/// (via `period_13 == true` OR an optional `Period`/`Period13` CSV column).
pub fn import_cpa_adjusting_entries_csv_with_options(
    ws: &BooksWorkspace,
    csv_text: &str,
    period_13: bool,
    sign_off: ActionSignOff,
) -> ErpResult<CpaAdjustmentsImportResult> {
    let actor = sign_off.require_confirmed(ws.company(), "books.cpa.import_adjustments")?;
    let catalog = load_accounts_catalog(ws)?;
    let ccy = ws.currency();

    // Strip comment lines (`#...`) and blank lines while preserving the CSV header row.
    let cleaned_lines: Vec<&str> = csv_text
        .lines()
        .filter(|line| {
            let t = line.trim();
            !t.is_empty() && !t.starts_with('#')
        })
        .collect();
    if cleaned_lines.is_empty() {
        return Err(ErpError::Validation(
            "CPA adjusting entries CSV is empty".into(),
        ));
    }
    let cleaned_csv = cleaned_lines.join("\n");

    let mut rdr = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(cleaned_csv.as_bytes());

    let headers = rdr
        .headers()
        .map_err(|e| ErpError::Validation(format!("invalid CPA adjustments CSV header: {e}")))?
        .clone();

    let col_idx = |names: &[&str]| -> Option<usize> {
        headers.iter().position(|h| {
            let norm = h.trim().to_ascii_lowercase().replace([' ', '-', '_'], "");
            names.iter().any(|n| norm == *n)
        })
    };

    let idx_date = col_idx(&["date", "postingdate"]).ok_or_else(|| {
        ErpError::Validation("CPA adjustments CSV missing required column 'Date'".into())
    })?;
    let idx_ref = col_idx(&["entryref", "reference", "ref", "entryid"]).ok_or_else(|| {
        ErpError::Validation("CPA adjustments CSV missing required column 'EntryRef'".into())
    })?;
    let idx_acct = col_idx(&["accountcode", "account", "acct"]).ok_or_else(|| {
        ErpError::Validation("CPA adjustments CSV missing required column 'AccountCode'".into())
    })?;
    let idx_debit = col_idx(&["debit", "dr"]).ok_or_else(|| {
        ErpError::Validation("CPA adjustments CSV missing required column 'Debit'".into())
    })?;
    let idx_credit = col_idx(&["credit", "cr"]).ok_or_else(|| {
        ErpError::Validation("CPA adjustments CSV missing required column 'Credit'".into())
    })?;
    let idx_ent = col_idx(&["enterprise", "classenterprise", "class"]);
    let idx_memo = col_idx(&["memo", "description", "notes"]);
    let idx_period = col_idx(&["period", "period13", "fiscalperiod"]);

    struct ParsedAdjLine {
        date: NaiveDate,
        account: AccountCode,
        debit: Decimal,
        credit: Decimal,
        enterprise: Option<String>,
        memo: String,
        use_period_13: bool,
    }

    // Group lines by EntryRef preserving deterministic order of first appearance.
    let mut entry_order: Vec<String> = Vec::new();
    let mut grouped: BTreeMap<String, Vec<ParsedAdjLine>> = BTreeMap::new();

    for (row_num, rec_res) in rdr.records().enumerate() {
        let row_no = row_num + 2; // 1-based including header
        let rec = rec_res.map_err(|e| {
            ErpError::Validation(format!("CPA adjustments CSV parse error on row {row_no}: {e}"))
        })?;
        if rec.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        let raw_date = rec.get(idx_date).unwrap_or("").trim();
        let date = parse_cpa_date(raw_date).ok_or_else(|| {
            ErpError::Validation(format!(
                "row {row_no}: invalid Date '{raw_date}' (expected YYYY-MM-DD or MM/DD/YYYY)"
            ))
        })?;
        let entry_ref = rec.get(idx_ref).unwrap_or("").trim();
        if entry_ref.is_empty() {
            return Err(ErpError::Validation(format!(
                "row {row_no}: EntryRef cannot be empty"
            )));
        }
        let acct_raw = rec.get(idx_acct).unwrap_or("").trim();
        let acct = require_active_account(&catalog, acct_raw)
            .map_err(|e| ErpError::Validation(format!("row {row_no}: {e}")))?;

        let debit = parse_cpa_amount(rec.get(idx_debit).unwrap_or(""), row_no, "Debit")?;
        let credit = parse_cpa_amount(rec.get(idx_credit).unwrap_or(""), row_no, "Credit")?;
        let debit = round_ccy(debit, ccy);
        let credit = round_ccy(credit, ccy);

        if debit < Decimal::ZERO || credit < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "row {row_no}: Debit and Credit must be non-negative"
            )));
        }
        if (debit > Decimal::ZERO && credit > Decimal::ZERO)
            || (debit.is_zero() && credit.is_zero())
        {
            return Err(ErpError::Validation(format!(
                "row {row_no}: exactly one of Debit or Credit must be positive (got Dr={debit}, Cr={credit})"
            )));
        }

        let enterprise = idx_ent
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let memo = idx_memo
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("CPA Adjusting Entry {entry_ref}"));
        let row_p13 = idx_period
            .and_then(|i| rec.get(i))
            .map(|v| {
                let low = v.trim().to_ascii_lowercase();
                low == "13" || low == "p13" || low == "true" || low == "yes" || low.ends_with("-13")
            })
            .unwrap_or(false);

        if !grouped.contains_key(entry_ref) {
            entry_order.push(entry_ref.to_string());
        }
        grouped
            .entry(entry_ref.to_string())
            .or_default()
            .push(ParsedAdjLine {
                date,
                account: acct.code,
                debit,
                credit,
                enterprise,
                memo,
                use_period_13: period_13 || row_p13,
            });
    }

    if entry_order.is_empty() {
        return Err(ErpError::Validation(
            "CPA adjustments CSV contains no adjusting entry rows".into(),
        ));
    }

    // Validate ALL grouped entries BEFORE staging ANY event (all-or-nothing integrity).
    let mut prepared: Vec<JournalEntry> = Vec::with_capacity(entry_order.len());
    for entry_ref in &entry_order {
        let lines = &grouped[entry_ref];
        if lines.len() < 2 {
            return Err(ErpError::Validation(format!(
                "CPA adjusting entry '{entry_ref}' must have at least 2 lines"
            )));
        }
        let posting_date = lines[0].date;
        if let Some(mismatch) = lines.iter().find(|l| l.date != posting_date) {
            return Err(ErpError::Validation(format!(
                "CPA adjusting entry '{entry_ref}' has conflicting dates ({posting_date} vs {})",
                mismatch.date
            )));
        }
        let sum_dr: Decimal = lines.iter().map(|l| l.debit).sum();
        let sum_cr: Decimal = lines.iter().map(|l| l.credit).sum();
        if sum_dr != sum_cr {
            return Err(ErpError::Validation(format!(
                "CPA adjusting entry '{entry_ref}' is out of balance: debits {} != credits {}",
                fmt_money_2(sum_dr),
                fmt_money_2(sum_cr)
            )));
        }

        let use_p13 = lines.iter().any(|l| l.use_period_13);
        let period = if use_p13 {
            FiscalPeriod::new(posting_date.year(), 13)?
        } else {
            FiscalPeriod::from_date(posting_date)
        };

        let catalog = load_accounts_catalog(ws)?;
        for l in lines {
            let code = l.account.as_str();
            let role = catalog.get(&l.account).map(|a| a.role);
            let is_subledger_control = matches!(
                code,
                accounts::INVENTORY_RAW
                    | accounts::INVENTORY_WIP
                    | accounts::INVENTORY_AT_SUBCONTRACTOR
                    | accounts::INVENTORY_FG
                    | accounts::INVENTORY_Q_STOCK
                    | accounts::INVENTORY_QUARANTINE
                    | accounts::DEFERRED_REVENUE
            ) || matches!(
                role,
                Some(
                    AccountRole::Inventory
                        | AccountRole::SubcontractorInventory
                        | AccountRole::DeferredRevenue
                )
            );
            if is_subledger_control {
                return Err(ErpError::Validation(format!(
                    "CPA adjusting entry '{entry_ref}' posts directly to subledger control account '{}' without supporting stock, WIP, or deposit subledger movement; record an inventory adjustment, work-order adjustment, or deposit entry instead",
                    code
                )));
            }
        }

        let journal_lines: Vec<JournalLine> = lines
            .iter()
            .map(|l| {
                let mut jl = if l.debit > Decimal::ZERO {
                    JournalLine::debit(l.account.clone(), l.debit, ccy, l.memo.clone())
                } else {
                    JournalLine::credit(l.account.clone(), l.credit, ccy, l.memo.clone())
                };
                if let Some(ref ent) = l.enterprise {
                    jl = jl.with_dimensions(DimensionTags::new().with_enterprise(ent.clone()));
                }
                jl
            })
            .collect();

        let je_id = format!("CPA-ADJ-{entry_ref}");
        let entry = JournalEntry {
            id: je_id,
            company: ws.company().clone(),
            posting_date,
            document_date: posting_date,
            period,
            reference: format!("CPA-ADJ:{entry_ref}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: journal_lines,
            posted_by: actor.id.clone(),
        };
        entry.validate_balanced()?;
        prepared.push(entry);
    }

    // Stage and commit under OCC (`expected_version = 0` per new journal ID) so overlapping
    // imports of the same EntryRef serialize cleanly, replay once, and never double-post.
    ws.store().commit_from_snapshot(
        || {
            let engine = build_finance_engine(ws)?;
            let mut posted_count = 0usize;
            let mut skipped_existing_count = 0usize;
            let mut entry_ids = Vec::with_capacity(prepared.len());
            let mut total_debits = Decimal::ZERO;
            let mut total_credits = Decimal::ZERO;
            let mut batch_events = Vec::with_capacity(prepared.len());
            let mut expected_ids = Vec::with_capacity(prepared.len());

            for entry in &prepared {
                let je_dr: Decimal = entry.lines.iter().map(|l| l.functional_debit).sum();
                let je_cr: Decimal = entry.lines.iter().map(|l| l.functional_credit).sum();
                if let Some(existing) = find_existing_journal(ws, &entry.id)? {
                    let canon = |je: &JournalEntry| {
                        let mut rows: Vec<(String, Decimal, Decimal, String, Option<String>)> = je
                            .lines
                            .iter()
                            .map(|l| {
                                (
                                    l.account.as_str().to_string(),
                                    l.functional_debit.round_dp(2),
                                    l.functional_credit.round_dp(2),
                                    l.memo.trim().to_string(),
                                    l.dimensions.as_ref().and_then(|d| d.enterprise.clone()),
                                )
                            })
                            .collect();
                        rows.sort();
                        (je.posting_date, je.period, rows)
                    };
                    if canon(&existing.entry) != canon(entry) {
                        return Err(ErpError::Validation(format!(
                            "CPA adjustment '{}' already exists with different date, period, accounts, or amounts; use a new EntryRef or reversing entry instead of overwriting",
                            entry.id
                        )));
                    }
                    skipped_existing_count += 1;
                    entry_ids.push(existing.entry.id);
                    continue;
                }
                let (posted, ev) = engine.prepare_journal(ws.store(), &actor, entry.clone())?;
                expected_ids.push(posted.entry.id.clone());
                batch_events.push(ev);
                posted_count += 1;
                total_debits += je_dr;
                total_credits += je_cr;
                entry_ids.push(posted.entry.id);
            }

            Ok((
                CpaAdjustmentsImportResult {
                    posted_count,
                    skipped_existing_count,
                    entry_ids,
                    total_debits,
                    total_credits,
                },
                expected_ids,
                batch_events,
            ))
        },
        |tx, (result, expected_ids, batch_events)| {
            if !batch_events.is_empty() {
                let expected: Vec<(&str, &str, u64)> = expected_ids
                    .iter()
                    .map(|id| ("journal", id.as_str(), 0u64))
                    .collect();
                bomcad_platform_db::TenantDb::append_expected_in_tx(tx, &expected, &batch_events)?;
            }
            Ok(result)
        },
    )
}

// Stock movements can post to control accounts outside a company's manual-entry chart.
fn export_accounts(
    ws: &BooksWorkspace,
    coa: &ChartOfAccounts,
    entries: &[JournalEntry],
    to: NaiveDate,
) -> ErpResult<BTreeMap<AccountCode, BooksAccount>> {
    let mut catalog = load_accounts_catalog(ws)?;
    for entry in entries.iter().filter(|e| e.posting_date <= to) {
        for line in &entry.lines {
            let code = &line.account;
            if catalog.contains_key(code) {
                continue;
            }
            let account_type = coa.classify(code);
            let canonical = bomcad_finance::sap_alpha_strip(code.as_str());
            let account = BooksAccount {
                code: code.clone(),
                name: coa.name_or_code(code),
                account_type,
                role: AccountRole::from_master_role(None, canonical, account_type),
                active: true,
                is_system: true,
                parent_code: None,
                tax_line_hint: None,
                balance: Decimal::ZERO,
            };
            catalog.insert(code.clone(), account);
        }
    }
    Ok(catalog)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlSection {
    Revenue,
    Cogs,
    Variance,
    OperatingExpense,
    Form4797Dispositions,
}

impl PlSection {
    fn label(self) -> &'static str {
        match self {
            Self::Revenue => "Revenue",
            Self::Cogs => "Cost of Goods Sold",
            Self::Variance => "Inventory and Production Variances",
            Self::OperatingExpense => "Operating Expense",
            Self::Form4797Dispositions => {
                "Form 4797 Asset & Breeding Livestock Dispositions (Not Subject to Self-Employment Tax)"
            }
        }
    }
}

fn classify_pl_section(
    acct: &BooksAccount,
    line_hint: Option<&str>,
    is_ag_farm: bool,
    income: &IncomeStatement,
) -> Option<PlSection> {
    if is_form_4797_account(Some(acct), acct.code.as_str(), line_hint, is_ag_farm) {
        return Some(PlSection::Form4797Dispositions);
    }
    match acct.account_type {
        AccountType::Revenue => Some(PlSection::Revenue),
        AccountType::Expense => Some(match income.account_sections.get(&acct.code).map(String::as_str) {
            Some("cogs") => PlSection::Cogs,
            Some("variance") => PlSection::Variance,
            // Cash may settle a bill whose accrual falls outside the period.
            None => match acct.role {
                AccountRole::Cogs | AccountRole::WarrantyRma => PlSection::Cogs,
                AccountRole::Variance | AccountRole::CostAbsorption => PlSection::Variance,
                _ => PlSection::OperatingExpense,
            },
            _ => PlSection::OperatingExpense,
        }),
        _ => None,
    }
}

/// Builds `01_profit_and_loss_cash.csv` directly from the single canonical cash-basis engine in
/// `reports.rs::collect_cash_basis_pnl_lines` so CPA cash P&L totals match UI / live reports to `$0.00`.
fn build_cash_basis_pl_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    income: &IncomeStatement,
    profile: &str,
) -> ErpResult<String> {
    let is_ag_farm = matches!(profile, "ag_farm" | "farm" | "schedule_f");
    let cash_lines = collect_cash_basis_pnl_lines(ws, income.from, income.to)?;
    let mut buckets: BTreeMap<(PlSection, String, AccountCode), Decimal> = BTreeMap::new();

    for line in cash_lines {
        if line.signed_amount.is_zero() {
            continue;
        }
        let Some(acct) = catalog.get(&line.account) else {
            continue;
        };
        let line_hint = line
            .dimensions
            .as_ref()
            .and_then(|d| d.tax_line_hint.as_deref());
        let hint = resolve_tax_line_hint(acct, line_hint, profile);
        let Some(sec) = classify_pl_section(acct, Some(&hint), is_ag_farm, income) else {
            continue;
        };
        let signed = if acct.account_type == AccountType::Expense {
            -line.signed_amount
        } else {
            line.signed_amount
        };
        *buckets
            .entry((sec, hint, acct.code.clone()))
            .or_insert(Decimal::ZERO) += signed;
    }

    let net_label = if is_ag_farm {
        "Schedule F Net Farm Profit (Cash — Subject to SE Tax)"
    } else {
        "Net Cash Income"
    };
    render_pl_csv(catalog, &buckets, net_label)
}

/// Builds `02_profit_and_loss_accrual.csv` with per-line `tax_line_hint` bucketing matching
/// `build_cash_basis_pl_csv` 1:1 (including Form 4797 SE-tax separation).
fn build_accrual_pl_csv(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    coa: &ChartOfAccounts,
    entries: &[JournalEntry],
    income: &IncomeStatement,
    profile: &str,
) -> ErpResult<String> {
    let is_ag_farm = matches!(profile, "ag_farm" | "farm" | "schedule_f");
    let mut buckets: BTreeMap<(PlSection, String, AccountCode), Decimal> = BTreeMap::new();

    for e in entries {
        if e.posting_date < income.from
            || e.posting_date > income.to
            || bomcad_finance::effective_ledger(e) != "0L"
            || bomcad_finance::is_year_end_closing_entry(e, coa)
        {
            continue;
        }
        for l in &e.lines {
            let Some(acct) = catalog.get(&l.account) else {
                continue;
            };
            let signed = l.functional_credit - l.functional_debit;
            if signed.is_zero() || !matches!(acct.account_type, AccountType::Revenue | AccountType::Expense) {
                continue;
            }
            let line_hint = l
                .dimensions
                .as_ref()
                .and_then(|d| d.tax_line_hint.as_deref());
            let hint = resolve_tax_line_hint(acct, line_hint, profile);
            let Some(sec) = classify_pl_section(acct, Some(&hint), is_ag_farm, income) else {
                continue;
            };
            *buckets
                .entry((sec, hint, acct.code.clone()))
                .or_insert(Decimal::ZERO) += signed;
        }
    }

    let net_label = if is_ag_farm {
        "Schedule F Net Farm Profit (Accrual — Subject to SE Tax)"
    } else {
        "Net Accrual Income"
    };
    render_pl_csv(catalog, &buckets, net_label)
}

fn render_pl_csv(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    buckets: &BTreeMap<(PlSection, String, AccountCode), Decimal>,
    net_income_label: &str,
) -> ErpResult<String> {
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "section",
        "account_code",
        "account_name",
        "tax_line_hint",
        "signed_amount",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let mut total_rev = Decimal::ZERO;
    let mut total_cogs = Decimal::ZERO;
    let mut total_variances = Decimal::ZERO;
    let mut total_opex = Decimal::ZERO;

    for section in [
        PlSection::Revenue,
        PlSection::Cogs,
        PlSection::Variance,
        PlSection::OperatingExpense,
    ] {
        // Group rows within this section by `tax_line_hint`.
        let mut by_hint: BTreeMap<&str, Vec<(&AccountCode, Decimal)>> = BTreeMap::new();
        for ((sec, hint, code), &amt) in buckets {
            if *sec == section && !amt.is_zero() {
                by_hint.entry(hint.as_str()).or_default().push((code, amt));
            }
        }
        if section == PlSection::Variance && by_hint.is_empty() {
            continue;
        }

        let mut sec_total = Decimal::ZERO;
        for (hint, items) in by_hint {
            let mut hint_sub = Decimal::ZERO;
            for (code, amt) in &items {
                let name = catalog
                    .get(*code)
                    .map(|a| a.name.as_str())
                    .unwrap_or(code.as_str());
                wtr.write_record([
                    section.label(),
                    code.as_str(),
                    name,
                    hint,
                    &fmt_money_2(*amt),
                ])
                .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
                hint_sub += *amt;
            }
            wtr.write_record([
                "Subtotal",
                "",
                &format!("Subtotal: {hint}"),
                hint,
                &fmt_money_2(hint_sub),
            ])
            .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
            sec_total += hint_sub;
        }

        match section {
            PlSection::Revenue => {
                total_rev = sec_total;
                wtr.write_record(["Total", "", "Total Revenue", "", &fmt_money_2(total_rev)])
                    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
            }
            PlSection::Cogs => {
                total_cogs = sec_total;
                wtr.write_record([
                    "Total",
                    "",
                    "Total Cost of Goods Sold",
                    "",
                    &fmt_money_2(total_cogs),
                ])
                .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
                wtr.write_record([
                    "Summary",
                    "",
                    "Gross Profit",
                    "",
                    &fmt_money_2(total_rev + total_cogs),
                ])
                .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
            }
            PlSection::Variance => {
                total_variances = sec_total;
                wtr.write_record([
                    "Total",
                    "",
                    "Total Inventory and Production Variances",
                    "",
                    &fmt_money_2(total_variances),
                ])
                .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
            }
            PlSection::OperatingExpense => {
                total_opex = sec_total;
                wtr.write_record([
                    "Total",
                    "",
                    "Total Operating Expenses",
                    "",
                    &fmt_money_2(total_opex),
                ])
                .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
            }
            PlSection::Form4797Dispositions => {}
        }
    }

    let net_income = total_rev + total_cogs + total_variances + total_opex;
    wtr.write_record([
        "Net Income",
        "",
        net_income_label,
        "",
        &fmt_money_2(net_income),
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    // Below-the-line Form 4797 Asset & Breeding Livestock Dispositions (excluded from SE-taxable farm profit).
    let mut by_4797_hint: BTreeMap<&str, Vec<(&AccountCode, Decimal)>> = BTreeMap::new();
    for ((sec, hint, code), &amt) in buckets {
        if *sec == PlSection::Form4797Dispositions && !amt.is_zero() {
            by_4797_hint
                .entry(hint.as_str())
                .or_default()
                .push((code, amt));
        }
    }
    if !by_4797_hint.is_empty() {
        let mut total_4797 = Decimal::ZERO;
        for (hint, items) in by_4797_hint {
            let mut hint_sub = Decimal::ZERO;
            for (code, amt) in &items {
                let name = catalog
                    .get(*code)
                    .map(|a| a.name.as_str())
                    .unwrap_or(code.as_str());
                wtr.write_record([
                    PlSection::Form4797Dispositions.label(),
                    code.as_str(),
                    name,
                    hint,
                    &fmt_money_2(*amt),
                ])
                .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
                hint_sub += *amt;
            }
            wtr.write_record([
                "Subtotal",
                "",
                &format!("Subtotal: {hint}"),
                hint,
                &fmt_money_2(hint_sub),
            ])
            .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
            total_4797 += hint_sub;
        }
        wtr.write_record([
            "Total",
            "",
            "Total Form 4797 Dispositions (Not Subject to Self-Employment Tax)",
            "Form 4797",
            &fmt_money_2(total_4797),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
        wtr.write_record([
            "Summary",
            "",
            "Total Comprehensive Net Income",
            "",
            &fmt_money_2(net_income + total_4797),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

fn resolve_tax_line_hint(acct: &BooksAccount, line_hint: Option<&str>, profile: &str) -> String {
    if let Some(h) = line_hint.map(str::trim).filter(|s| !s.is_empty()) {
        return h.to_string();
    }
    if let Some(h) = acct
        .tax_line_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return h.to_string();
    }

    let code = acct.code.as_str();
    match profile {
        "ag_farm" | "farm" | "schedule_f" => crate::reports::canonical_schedule_f_hint(acct),
        "cnc_job_shop" | "enterprise_mfg" | "1120s" | "1120-s" => match code {
            "4000" | "4100" | "4200" | "4300" => "Form 1120-S Line 1a (Gross Receipts)".into(),
            "5000" | "5020" | "5050" | "5100" | "5110" | "5120" | "5200" | "5210" => {
                "Form 1120-S Line 2 / Form 1125-A (COGS)".into()
            }
            "5300" => "Form 1120-S Line 8 (Salaries & Wages)".into(),
            "6300" => "Form 1120-S Line 11 (Rents)".into(),
            "6370" => "Form 1120-S Line 9 (Repairs & Maintenance)".into(),
            "6520" => "Form 1120-S Line 14 (Depreciation / Form 4562)".into(),
            "6550" => "Form 1120-S Line 13 (Interest)".into(),
            _ => match acct.account_type {
                AccountType::Revenue => "Form 1120-S Line 5 (Other Income)".into(),
                _ => "Form 1120-S Line 19 (Other Deductions)".into(),
            },
        },
        _ => {
            if let Some(hint) = infer_schedule_c_hint_from_name(acct) {
                return hint.to_string();
            }
            match code {
                "4000" | "4100" | "4200" | "4300" => "Schedule C Line 1 (Gross Receipts)".into(),
                "5000" | "5020" | "5050" | "5100" | "5110" | "5120" | "5200" | "5210" => {
                    "Schedule C Line 4 / Part III (COGS)".into()
                }
                "5300" => "Schedule C Line 26 (Wages)".into(),
                "6200" => "Schedule C Line 10 (Commissions & Fees)".into(),
                "6210" => "Schedule C Line 27a (Bank Fees)".into(),
                "6300" => "Schedule C Line 20b (Rent — Business Property)".into(),
                "6310" => "Schedule C Line 18 (Office / Software)".into(),
                "6320" => "Schedule C Line 22 (Supplies)".into(),
                "6330" => "Schedule C Line 27a (Shipping & Freight)".into(),
                "6340" => "Schedule C Line 15 (Insurance)".into(),
                "6350" => "Schedule C Line 25 (Utilities)".into(),
                "6360" => "Schedule C Line 11 (Contract Labor)".into(),
                "6370" => "Schedule C Line 21 (Repairs & Maintenance)".into(),
                "6400" => "Schedule C Line 9 (Car & Truck / Fuel)".into(),
                "6520" => "Schedule C Line 13 (Depreciation & Sec 179)".into(),
                "6550" => "Schedule C Line 16b (Interest — Other)".into(),
                _ => match acct.account_type {
                    AccountType::Revenue => "Schedule C Line 6 (Other Income)".into(),
                    _ => "Schedule C Line 27a (Other Expenses)".into(),
                },
            }
        }
    }
}

fn infer_schedule_c_hint_from_name(acct: &BooksAccount) -> Option<&'static str> {
    let lower = acct.name.to_ascii_lowercase();
    if acct.account_type == AccountType::Revenue {
        if lower.contains("sales")
            || lower.contains("revenue")
            || lower.contains("service")
            || lower.contains("repair")
            || lower.contains("labor")
            || lower.contains("income")
        {
            return Some("Schedule C Line 1 (Gross Receipts)");
        }
        return None;
    }
    if lower.contains("cogs") || lower.contains("cost of goods") {
        return Some("Schedule C Line 4 / Part III (COGS)");
    }
    if lower.contains("rent") || lower.contains("lease") {
        return Some("Schedule C Line 20b (Rent — Business Property)");
    }
    if lower.contains("commission") {
        return Some("Schedule C Line 10 (Commissions & Fees)");
    }
    if lower.contains("bank fee") || lower.contains("merchant fee") || lower.contains("processing fee")
    {
        return Some("Schedule C Line 27a (Bank Fees)");
    }
    if lower.contains("wage") || lower.contains("salary") || lower.contains("salaries") || lower.contains("payroll") {
        return Some("Schedule C Line 26 (Wages)");
    }
    if lower.contains("contract") || lower.contains("1099") || lower.contains("subcontract") {
        return Some("Schedule C Line 11 (Contract Labor)");
    }
    if lower.contains("insurance") {
        return Some("Schedule C Line 15 (Insurance)");
    }
    if lower.contains("utilit") || lower.contains("electric") || lower.contains("water") || lower.contains("internet") {
        return Some("Schedule C Line 25 (Utilities)");
    }
    if lower.contains("repair") || lower.contains("maintenance") {
        return Some("Schedule C Line 21 (Repairs & Maintenance)");
    }
    if lower.contains("suppl") || lower.contains("parts") || lower.contains("material") {
        return Some("Schedule C Line 22 (Supplies)");
    }
    if lower.contains("office") || lower.contains("software") || lower.contains("subscription") {
        return Some("Schedule C Line 18 (Office / Software)");
    }
    if lower.contains("shipping") || lower.contains("freight") || lower.contains("postage") {
        return Some("Schedule C Line 27a (Shipping & Freight)");
    }
    if lower.contains("fuel") || lower.contains("gas") || lower.contains("auto") || lower.contains("vehicle") {
        return Some("Schedule C Line 9 (Car & Truck / Fuel)");
    }
    if lower.contains("depreciation") || lower.contains("amortization") {
        return Some("Schedule C Line 13 (Depreciation & Sec 179)");
    }
    if lower.contains("interest") {
        return Some("Schedule C Line 16b (Interest — Other)");
    }
    if lower.contains("advertis") || lower.contains("marketing") {
        return Some("Schedule C Line 8 (Advertising)");
    }
    None
}

pub(crate) fn normalize_profile_for_workspace(ws: &BooksWorkspace, profile: &str) -> String {
    let trimmed = profile.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "auto" {
        ws.business_profile()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "smb_general".to_string())
    } else {
        trimmed
    }
}

pub(crate) fn sanitize_slug(s: &str) -> String {
    let cleaned: String = s
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "company".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn csv_into_string(wtr: csv::Writer<Vec<u8>>) -> ErpResult<String> {
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("csv flush error: {e}")))?;
    String::from_utf8(bytes)
        .map_err(|e| ErpError::Storage(format!("csv utf8 error: {e}")))
}

pub(crate) fn parse_cpa_date(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(s, "%m/%d/%Y"))
        .or_else(|_| NaiveDate::parse_from_str(s, "%Y/%m/%d"))
        .ok()
}

pub(crate) fn parse_cpa_amount(raw: &str, row_no: usize, field: &str) -> ErpResult<Decimal> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|&c| c != '$' && c != ',')
        .collect();
    if cleaned.is_empty() {
        return Ok(Decimal::ZERO);
    }
    cleaned.parse::<Decimal>().map_err(|e| {
        ErpError::Validation(format!(
            "row {row_no}: invalid {field} amount '{raw}': {e}"
        ))
    })
}


#[cfg(test)]
mod tests {
    mod core_tests;
    mod schedule_tests;
    mod rollforward;

    use std::io::Read;

    use bomcad_erp_core::{Currency, JournalEntry, JournalLine, accounts};
    use tempfile::TempDir;
    use zip::ZipArchive;

    use super::*;
    use crate::accounts::{OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances};
    use crate::banking::{
        ImportStatementRequest, MatchLineRequest, RawStatementLine, StatementFormat,
        import_statement, match_statement_line,
    };
    use crate::builds_sales::{
        CreateInvoiceRequest, InvoiceLineInput, RecordCustomerPaymentRequest,
        create_customer_invoice, record_customer_payment,
    };
    use crate::purchasing::{
        PayBillRequest, RecordBillRequest, pay_vendor_bill, record_vendor_bill,
    };
    use crate::workspace::{CompanyDetails, testing};

    fn nd(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    /// The balance sheet balances: its Total Assets row equals its Total Liabilities & Equity row.
    fn assert_assets_equal_liabilities_and_equity(bs_csv: &str) {
        let amount = |prefix: &str| {
            bs_csv
                .lines()
                .find(|l| l.starts_with(prefix))
                .and_then(|l| l.split(',').nth(4))
                .map(str::to_string)
        };
        let assets = amount("Total,,Total Assets,");
        assert!(assets.is_some(), "{bs_csv}");
        assert_eq!(
            assets,
            amount("Summary,,Total Liabilities & Equity,"),
            "{bs_csv}"
        );
    }

    fn read_zip_entry(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> Vec<u8> {
        let mut f = archive
            .by_name(name)
            .unwrap_or_else(|e| panic!("missing zip file '{name}': {e}"));
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).unwrap();
        buf
    }

}
