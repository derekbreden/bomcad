//! Downloadable CPA accountant package (`.zip`) and CPA adjusting-entry round-trip importer.
//!
//! Exports one self-contained, checksum-verified `.zip` artifact ready to stream over HTTP
//! (`GET /api/v2/tenants/{tenant}/exports/accountant/download`) containing:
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
//! Also provides [`import_cpa_adjusting_entries_csv`] to round-trip Delbert CPA's year-end
//! adjusting journal entries cleanly back into the canonical ledger.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};

use base64::Engine as _;
use bomcad_docs_pdf::{BankReconPdfDoc, ReconLineItem, merge_pdf_bytes, render_bank_recon_pdf};
use bomcad_erp_core::{
    AccountCode, AccountType, DimensionTags, ErpError, ErpResult, EventFilter, EventStore,
    FiscalPeriod, JournalEntry, JournalLine, accounts,
};
use bomcad_master::BusinessProfile;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use flate2::read::GzDecoder;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::accounts::{
    AccountRole, BooksAccount, build_finance_engine, find_existing_journal, list_accounts,
    load_accounts_catalog, require_active_account, resolve_account_in_catalog, small_biz_accounts,
};
use crate::ag_domain::{
    GrainBinDepositRecord, GrainContractRecord, crop_share_landlord_statement,
    list_ccc_loan_settlements, list_ccc_loans, list_coop_equity_redemptions,
    list_crop_share_leases, list_crop_share_splits, list_grain_tickets, list_patronage_dividends,
};
use crate::assets_loans::{
    Form1099Type, Iris1099Row, LoanKind, build_1099_iris_export, collect_1099_summary_and_journals,
    form_1099_threshold, list_fixed_assets, list_loan_draws,
    list_loan_payments, list_loans,
};
use crate::banking::{
    ReconcileStatusRequest, active_paper_reconciliations_for_account, list_statement_lines,
    reconcile_statement,
};
use crate::builds_sales::list_customer_invoices;
use crate::checks::{check_number_from_reference, list_checks};
use crate::pdf::company_branding_from_workspace;
use crate::purchasing::list_vendor_bills;
use crate::receipts::list_receipts;
use crate::reports::{
    JournalHumanizer, build_schedule_f_report, build_schedule_f_report_from_is,
    classify_asset_class, classify_liability_class, collect_cash_basis_pnl_lines,
    compute_cash_basis_income_statement, financial_statements, is_ag_farm_workspace,
    is_form_4797_account,
};
use crate::tax_payroll::{
    FuelKind, PayrollImportSummary, fuel_tax_credit_summary, list_fuel_purchases,
};
use crate::types::{AccountingBasis, ActionSignOff, fmt_money_2, round_ccy};
use crate::vault::{BooksWorkspace, sha256_hex};

/// Current CPA accountant `.zip` package format version.
pub const ACCOUNTANT_ZIP_FORMAT_VERSION: u32 = 1;

/// Downloadable CPA accountant package `.zip` artifact ready to stream over HTTP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountantZipArtifact {
    pub filename: String,
    pub sha256: String,
    pub size_bytes: usize,
    pub files: Vec<String>,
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
/// ready to stream directly over HTTP (`GET /api/v2/tenants/{tenant}/exports/accountant/download`).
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

    let profile_norm = normalize_profile_for_workspace(ws, profile);
    let catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    let stmts = financial_statements(ws, from, to, AccountingBasis::Accrual)?;
    let all_entries = engine.load_journal_entries(ws.store(), ws.company())?;

    // Build cross-referenced Payee / Check# metadata lookup tables from vault events.
    let enrich = build_gl_enrichment(ws, &all_entries)?;

    let is_ag_farm = matches!(profile_norm.as_str(), "ag_farm" | "farm" | "schedule_f")
        || ws.business_profile() == Some(BusinessProfile::AgFarm);

    let mut ordered_files: Vec<(String, Vec<u8>)> = Vec::with_capacity(if include_supplemental {
        if is_ag_farm { 19 } else { 15 }
    } else {
        11
    });

    // 01. Cash-Basis P&L grouped by tax_line_hint (driven by canonical `reports.rs` cash engine).
    let pl_cash = build_cash_basis_pl_csv(ws, &catalog, from, to, &profile_norm)?;
    ordered_files.push(("01_profit_and_loss_cash.csv".into(), pl_cash.into_bytes()));

    // 02. Accrual P&L grouped by tax_line_hint (per-line parity with Cash P&L).
    let pl_accrual = build_accrual_pl_csv(
        &catalog,
        engine.coa(),
        &all_entries,
        from,
        to,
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
        let cogs_csv = build_cogs_rollforward_csv(
            ws,
            &catalog,
            &engine,
            &stmts.income_statement,
            &all_entries,
            from,
            to,
        )?;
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
    let recon_pdf = build_bank_reconciliation_pdf(ws, &all_entries, &enrich, from, to)?;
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
        let fuel_csv = build_form_4136_fuel_csv(ws, to.year())?;
        ordered_files.push((
            "12_form_4136_fuel_credit.csv".into(),
            fuel_csv.into_bytes(),
        ));

        // 13. IRS Form 941 / Form 943 & H-2A Payroll Summary.
        let payroll_csv = build_form_943_payroll_csv(ws, from, to)?;
        ordered_files.push((
            "13_form_943_payroll_summary.csv".into(),
            payroll_csv.into_bytes(),
        ));

        // 14. Term Loan & Operating LOC Interest & Principal Schedule.
        let loan_csv = build_loan_loc_interest_csv(ws, from, to)?;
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

    // Final file: manifest.json — SHA-256 of every file inside the `.zip`.
    let mut files_sha256 = BTreeMap::new();
    for (name, bytes) in &ordered_files {
        files_sha256.insert(name.clone(), sha256_hex(bytes));
    }
    let manifest = AccountantZipManifest {
        format_version: ACCOUNTANT_ZIP_FORMAT_VERSION,
        company_code: ws.company().as_str().to_string(),
        legal_name: ws.meta().legal_name.clone(),
        from,
        to,
        currency: ws.currency().to_string(),
        generated_at: Utc::now(),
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

    // Stage ALL new journals first so any period lock / validation error fails with ZERO partial commits!
    let engine = build_finance_engine(ws)?;
    let mut posted_count = 0usize;
    let mut skipped_existing_count = 0usize;
    let mut entry_ids = Vec::with_capacity(prepared.len());
    let mut total_debits = Decimal::ZERO;
    let mut total_credits = Decimal::ZERO;
    let mut batch_events = Vec::with_capacity(prepared.len());

    for entry in prepared {
        let je_dr: Decimal = entry.lines.iter().map(|l| l.functional_debit).sum();
        let je_cr: Decimal = entry.lines.iter().map(|l| l.functional_credit).sum();
        if let Some(existing) = find_existing_journal(ws, &entry.id)? {
            skipped_existing_count += 1;
            entry_ids.push(existing.entry.id);
            continue;
        }
        let (posted, ev) = engine.prepare_journal(ws.store(), &actor, entry)?;
        batch_events.push(ev);
        posted_count += 1;
        total_debits += je_dr;
        total_credits += je_cr;
        entry_ids.push(posted.entry.id);
    }

    if !batch_events.is_empty() {
        ws.store().append(&batch_events)?;
    }

    Ok(CpaAdjustmentsImportResult {
        posted_count,
        skipped_existing_count,
        entry_ids,
        total_debits,
        total_credits,
    })
}

// =============================================================================
// 01 & 02 — Cash-Basis & Accrual P&L Grouped by tax_line_hint
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlSection {
    Revenue,
    Cogs,
    OperatingExpense,
    Form4797Dispositions,
}

impl PlSection {
    fn label(self) -> &'static str {
        match self {
            Self::Revenue => "Revenue",
            Self::Cogs => "Cost of Goods Sold",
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
) -> Option<PlSection> {
    if is_form_4797_account(Some(acct), acct.code.as_str(), line_hint, is_ag_farm) {
        return Some(PlSection::Form4797Dispositions);
    }
    match acct.account_type {
        AccountType::Revenue => Some(PlSection::Revenue),
        AccountType::Expense => {
            if matches!(acct.role, AccountRole::Cogs | AccountRole::WarrantyRma)
                || acct.code.as_str().starts_with('5')
            {
                Some(PlSection::Cogs)
            } else {
                Some(PlSection::OperatingExpense)
            }
        }
        _ => None,
    }
}

/// Builds `01_profit_and_loss_cash.csv` directly from the single canonical cash-basis engine in
/// `reports.rs::collect_cash_basis_pnl_lines` so CPA cash P&L totals match UI / live reports to `$0.00`.
fn build_cash_basis_pl_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    from: NaiveDate,
    to: NaiveDate,
    profile: &str,
) -> ErpResult<String> {
    let is_ag_farm = matches!(profile, "ag_farm" | "farm" | "schedule_f");
    let cash_lines = collect_cash_basis_pnl_lines(ws, from, to)?;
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
        let Some(sec) = classify_pl_section(acct, Some(hint.as_str()), is_ag_farm) else {
            continue;
        };
        let signed = match sec {
            PlSection::Revenue => line.signed_amount,
            PlSection::Cogs | PlSection::OperatingExpense => -line.signed_amount,
            PlSection::Form4797Dispositions => match acct.account_type {
                AccountType::Revenue => line.signed_amount,
                AccountType::Expense => -line.signed_amount,
                _ => line.signed_amount,
            },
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
    coa: &bomcad_finance::ChartOfAccounts,
    entries: &[JournalEntry],
    from: NaiveDate,
    to: NaiveDate,
    profile: &str,
) -> ErpResult<String> {
    let is_ag_farm = matches!(profile, "ag_farm" | "farm" | "schedule_f");
    let mut buckets: BTreeMap<(PlSection, String, AccountCode), Decimal> = BTreeMap::new();

    for e in entries {
        if e.posting_date < from
            || e.posting_date > to
            || bomcad_finance::is_year_end_closing_entry(e, coa)
        {
            continue;
        }
        for l in &e.lines {
            let Some(acct) = catalog.get(&l.account) else {
                continue;
            };
            let raw_signed = match acct.account_type {
                AccountType::Revenue => l.functional_credit - l.functional_debit,
                AccountType::Expense => l.functional_debit - l.functional_credit,
                _ => continue,
            };
            if raw_signed.is_zero() {
                continue;
            }
            let line_hint = l
                .dimensions
                .as_ref()
                .and_then(|d| d.tax_line_hint.as_deref());
            let hint = resolve_tax_line_hint(acct, line_hint, profile);
            let Some(sec) = classify_pl_section(acct, Some(hint.as_str()), is_ag_farm) else {
                continue;
            };
            let signed = match sec {
                PlSection::Revenue => raw_signed,
                PlSection::Cogs | PlSection::OperatingExpense => -raw_signed,
                PlSection::Form4797Dispositions => match acct.account_type {
                    AccountType::Revenue => raw_signed,
                    AccountType::Expense => -raw_signed,
                    _ => raw_signed,
                },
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
    let mut total_opex = Decimal::ZERO;

    for section in [
        PlSection::Revenue,
        PlSection::Cogs,
        PlSection::OperatingExpense,
    ] {
        // Group rows within this section by `tax_line_hint`.
        let mut by_hint: BTreeMap<&str, Vec<(&AccountCode, Decimal)>> = BTreeMap::new();
        for ((sec, hint, code), &amt) in buckets {
            if *sec == section && !amt.is_zero() {
                by_hint.entry(hint.as_str()).or_default().push((code, amt));
            }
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

    let net_income = total_rev + total_cogs + total_opex;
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
        "ag_farm" | "farm" | "schedule_f" => {
            // Delegate strictly to the SSOT in `bomcad_master::ag_farm_schedule_f_line_hint`.
            if let Some(ssot_hint) = bomcad_master::ag_farm_schedule_f_line_hint(code) {
                return ssot_hint.to_string();
            }
            match acct.role {
                AccountRole::Form4797Sec1231 => "Form 4797 Part I".into(),
                AccountRole::Form4797Sec1245 => "Form 4797 Part III".into(),
                AccountRole::PatronageIncome => "Schedule F Line 3a".into(),
                AccountRole::Cogs => "Schedule F Line 1b".into(),
                AccountRole::Depreciation => "Schedule F Line 14".into(),
                AccountRole::Fuel => "Schedule F Line 19".into(),
                AccountRole::MortgageInterest => "Schedule F Line 21a".into(),
                AccountRole::LoanInterest => "Schedule F Line 21b".into(),
                AccountRole::Payroll => "Schedule F Line 22".into(),
                AccountRole::Contractors1099 => "Schedule F Line 13".into(),
                _ => match code {
                    "4000" | "4100" | "4200" => "Schedule F Line 2".into(),
                    "4300" => "Schedule F Line 7".into(),
                    "6590" => "Form 4797 Part I / Part II".into(),
                    _ => match acct.account_type {
                        AccountType::Revenue => "Schedule F Line 8".into(),
                        _ => "Schedule F Line 32".into(),
                    },
                },
            }
        }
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
        _ => match code {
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
        },
    }
}

// =============================================================================
// 03 — Balance Sheet CSV
// =============================================================================

fn build_balance_sheet_csv(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    bs: &bomcad_finance::BalanceSheet,
    basis: AccountingBasis,
) -> ErpResult<String> {
    let basis_label = match basis {
        AccountingBasis::Cash => "Cash Basis",
        AccountingBasis::Accrual => "Accrual Basis",
    };
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "section",
        "account_code",
        "account_name",
        "account_type",
        "balance",
        "classification",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for (code, &bal) in &bs.assets {
        if bal.is_zero() {
            continue;
        }
        let acct = catalog.get(code);
        let name = acct.map(|a| a.name.as_str()).unwrap_or(code.as_str());
        let (section, acct_type) = match acct.map(|a| a.account_type) {
            Some(AccountType::ContraAsset) => ("Contra-Asset", "ContraAsset"),
            _ => ("Asset", "Asset"),
        };
        let cls = classify_asset_class(acct, code.as_str());
        wtr.write_record([
            section,
            code.as_str(),
            name,
            acct_type,
            &fmt_money_2(bal),
            cls,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }
    wtr.write_record([
        "Total",
        "",
        "Total Assets",
        "Asset",
        &fmt_money_2(bs.total_assets),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for (code, &bal) in &bs.liabilities {
        if bal.is_zero() {
            continue;
        }
        let acct = catalog.get(code);
        let name = acct.map(|a| a.name.as_str()).unwrap_or(code.as_str());
        let acct_type = match acct.map(|a| a.account_type) {
            Some(AccountType::Clearing) => "Clearing",
            _ => "Liability",
        };
        let cls = classify_liability_class(acct, code.as_str());
        wtr.write_record([
            "Liability",
            code.as_str(),
            name,
            acct_type,
            &fmt_money_2(bal),
            cls,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }
    wtr.write_record([
        "Total",
        "",
        "Total Liabilities",
        "Liability",
        &fmt_money_2(bs.total_liabilities),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for (code, &bal) in &bs.equity_accounts {
        if bal.is_zero() {
            continue;
        }
        let name = catalog
            .get(code)
            .map(|a| a.name.as_str())
            .unwrap_or_else(|| {
                if bomcad_finance::sap_alpha_strip(code.as_str()) == accounts::RETAINED_EARNINGS {
                    "Retained Earnings"
                } else {
                    code.as_str()
                }
            });
        wtr.write_record([
            "Equity",
            code.as_str(),
            name,
            "Equity",
            &fmt_money_2(bal),
            "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }
    wtr.write_record([
        "Equity",
        "",
        &format!("Current Period Net Income ({basis_label})"),
        "Equity",
        &fmt_money_2(bs.current_period_net_income),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    wtr.write_record([
        "Total",
        "",
        "Total Equity",
        "Equity",
        &fmt_money_2(bs.total_equity),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let total_l_e = bs.total_liabilities + bs.total_equity;
    wtr.write_record([
        "Summary",
        "",
        "Total Liabilities & Equity",
        "Summary",
        &fmt_money_2(total_l_e),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    wtr.write_record(["Summary", "", basis_label, "Summary", "", ""])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    csv_into_string(wtr)
}

// =============================================================================
// 04 — Trial Balance CSV
// =============================================================================

fn build_trial_balance_csv(tb: &bomcad_finance::TrialBalance) -> ErpResult<String> {
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "account_code",
        "account_name",
        "account_type",
        "total_debit",
        "total_credit",
        "net_debit",
        "net_credit",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for l in &tb.lines {
        wtr.write_record([
            l.account.as_str(),
            &l.name,
            &format!("{:?}", l.account_type),
            &fmt_money_2(l.total_debit),
            &fmt_money_2(l.total_credit),
            &fmt_money_2(l.net_debit),
            &fmt_money_2(l.net_credit),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }
    wtr.write_record([
        "",
        "Trial Balance Totals",
        "Summary",
        &fmt_money_2(tb.total_debits),
        &fmt_money_2(tb.total_credits),
        &fmt_money_2(tb.total_net_debits),
        &fmt_money_2(tb.total_net_credits),
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    csv_into_string(wtr)
}

// =============================================================================
// 05 — General Ledger Detail CSV (with Payee, CheckNumber, Class_Enterprise)
// =============================================================================

#[derive(Default)]
struct GlEnrichment {
    payee_by_je: BTreeMap<String, String>,
    check_no_by_je: BTreeMap<String, String>,
}

fn build_gl_enrichment(
    ws: &BooksWorkspace,
    entries: &[JournalEntry],
) -> ErpResult<GlEnrichment> {
    let mut enrich = GlEnrichment::default();

    // 1. Vendor bills & AP bill payments.
    if let Ok(bills) = list_vendor_bills(ws, NaiveDate::MAX) {
        let mut vendor_by_bill: BTreeMap<String, String> = BTreeMap::new();
        for b in &bills.bills {
            enrich
                .payee_by_je
                .entry(b.journal_entry_id.clone())
                .or_insert_with(|| b.vendor_name.clone());
            vendor_by_bill.insert(b.internal_bill_id.clone(), b.vendor_name.clone());
            vendor_by_bill.entry(b.bill_id.clone()).or_insert_with(|| b.vendor_name.clone());
        }
        if let Ok(ap_evs) = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ap".to_string()),
            ..Default::default()
        }) {
            for ev in ap_evs {
                if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
                    let bill_ref = ev
                        .payload
                        .get("bill_id")
                        .or_else(|| ev.payload.get("document_id"))
                        .and_then(|v| v.as_str());
                    if let Some(br) = bill_ref
                        && let Some(vname) = vendor_by_bill.get(br)
                    {
                        enrich
                            .payee_by_je
                            .entry(je_id.to_string())
                            .or_insert_with(|| vname.clone());
                    }
                }
            }
        }
    }

    // 2. Customer invoices & AR receipts.
    if let Ok(invs) = list_customer_invoices(ws, NaiveDate::MAX) {
        let mut cust_by_inv: BTreeMap<String, String> = BTreeMap::new();
        for inv in &invs.invoices {
            enrich
                .payee_by_je
                .entry(inv.journal_entry_id.clone())
                .or_insert_with(|| inv.customer_name.clone());
            cust_by_inv.insert(inv.invoice_id.clone(), inv.customer_name.clone());
        }
        if let Ok(ar_evs) = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ar".to_string()),
            ..Default::default()
        }) {
            for ev in ar_evs {
                if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
                    let inv_ref = ev
                        .payload
                        .get("invoice_id")
                        .or_else(|| ev.payload.get("document_id"))
                        .and_then(|v| v.as_str());
                    if let Some(ir) = inv_ref
                        && let Some(cname) = cust_by_inv.get(ir)
                    {
                        enrich
                            .payee_by_je
                            .entry(je_id.to_string())
                            .or_insert_with(|| cname.clone());
                    }
                }
            }
        }
    }

    // 3. Receipts inbox (approved receipts prefer approved_vendor over extracted.vendor).
    if let Ok(rcpts) = list_receipts(ws) {
        for r in rcpts {
            if let Some(je_id) = r.linked_journal_id
                && let Some(vendor) = r
                    .approved_vendor
                    .filter(|v| !v.trim().is_empty())
                    .or(r.extracted.vendor)
                && !vendor.trim().is_empty()
            {
                enrich.payee_by_je.entry(je_id).or_insert(vendor);
            }
        }
    }

    // 4. Native check register records (`books.check_written` / `books.check_voided`).
    if let Ok(checks) = list_checks(ws) {
        for chk in checks {
            if !chk.payee_name.trim().is_empty() {
                enrich
                    .payee_by_je
                    .insert(chk.journal_entry_id.clone(), chk.payee_name.clone());
            }
            if !chk.check_number.trim().is_empty() {
                enrich
                    .check_no_by_je
                    .insert(chk.journal_entry_id.clone(), chk.check_number.clone());
            }
            if let Some(void_je) = chk.void_journal_entry_id {
                if !chk.payee_name.trim().is_empty() {
                    enrich.payee_by_je.insert(void_je.clone(), chk.payee_name);
                }
                if !chk.check_number.trim().is_empty() {
                    enrich.check_no_by_je.insert(void_je, chk.check_number);
                }
            }
        }
    }

    // 5. Fallback extraction of CheckNumber from `entry.reference` (e.g., `CHK-1042`, `CHECK #1042`).
    for e in entries {
        if !enrich.check_no_by_je.contains_key(&e.id)
            && let Some(chk) = check_number_from_reference(&e.reference)
        {
            enrich.check_no_by_je.insert(e.id.clone(), chk);
        }
    }

    Ok(enrich)
}

fn format_class_enterprise(line: &JournalLine) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ref dims) = line.dimensions {
        if let Some(ref ent) = dims.enterprise
            && !ent.trim().is_empty()
        {
            parts.push(ent.trim().to_string());
        }
        if let Some(ref cls) = dims.class
            && !cls.trim().is_empty()
            && !parts.iter().any(|p| p == cls.trim())
        {
            parts.push(cls.trim().to_string());
        }
        if let Some(ref tract) = dims.field_tract
            && !tract.trim().is_empty()
        {
            parts.push(format!("tract:{}", tract.trim()));
        }
        if let Some(ref job) = dims.job_id
            && !job.trim().is_empty()
        {
            parts.push(format!("job:{}", job.trim()));
        }
        if let Some(ref prop) = dims.property_id
            && !prop.trim().is_empty()
        {
            parts.push(format!("prop:{}", prop.trim()));
        }
        if let Some(ref crew) = dims.crew_id
            && !crew.trim().is_empty()
        {
            parts.push(format!("crew:{}", crew.trim()));
        }
    }
    if parts.is_empty() {
        if let Some(ref wbs) = line.wbs {
            parts.push(wbs.as_str().to_string());
        } else if let Some(ref cc) = line.cost_center {
            parts.push(cc.0.clone());
        }
    }
    parts.join(" / ")
}

fn build_gl_detail_csv(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    entries: &[JournalEntry],
    enrich: &GlEnrichment,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let mut sorted: Vec<&JournalEntry> = entries
        .iter()
        .filter(|e| e.posting_date >= from && e.posting_date <= to)
        .collect();
    sorted.sort_by(|a, b| a.posting_date.cmp(&b.posting_date).then_with(|| a.id.cmp(&b.id)));

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "Date",
        "EntryID",
        "Account",
        "AccountName",
        "Payee",
        "CheckNumber",
        "Class_Enterprise",
        "Debit",
        "Credit",
        "Memo",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for e in sorted {
        let default_payee = enrich
            .payee_by_je
            .get(&e.id)
            .map(String::as_str)
            .unwrap_or("");
        let default_chk = enrich
            .check_no_by_je
            .get(&e.id)
            .map(String::as_str)
            .unwrap_or("");

        for l in &e.lines {
            let acct_name = catalog
                .get(&l.account)
                .map(|a| a.name.as_str())
                .unwrap_or(l.account.as_str());
            let payee = l
                .dimensions
                .as_ref()
                .and_then(|d| d.custom.get("payee").map(String::as_str))
                .unwrap_or(default_payee);
            let chk_no = l
                .dimensions
                .as_ref()
                .and_then(|d| d.custom.get("check_number").map(String::as_str))
                .unwrap_or(default_chk);
            let cls_ent = format_class_enterprise(l);

            wtr.write_record([
                &e.posting_date.to_string(),
                &e.id,
                l.account.as_str(),
                acct_name,
                payee,
                chk_no,
                &cls_ent,
                &fmt_money_2(l.functional_debit),
                &fmt_money_2(l.functional_credit),
                &l.memo,
            ])
            .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
        }
    }

    csv_into_string(wtr)
}

// =============================================================================
// 06 — COGS & Inventory Rollforward CSV (Schedule C Part III / Form 1125-A)
// =============================================================================

fn build_cogs_rollforward_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    engine: &bomcad_finance::FinanceEngine,
    is: &bomcad_finance::IncomeStatement,
    entries: &[JournalEntry],
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let inv_codes: BTreeSet<AccountCode> = catalog
        .values()
        .filter(|a| a.role.is_inventory_like())
        .map(|a| a.code.clone())
        .collect();

    let sum_inventory = |bs: &bomcad_finance::BalanceSheet| -> Decimal {
        bs.assets
            .iter()
            .filter(|(k, _)| inv_codes.contains(*k))
            .map(|(_, v)| *v)
            .sum()
    };

    let beg_bs = match from.pred_opt() {
        Some(prev) => engine.balance_sheet(ws.store(), ws.company(), prev)?,
        None => engine.balance_sheet(ws.store(), ws.company(), from)?,
    };
    let end_bs = engine.balance_sheet(ws.store(), ws.company(), to)?;

    let beginning_inventory = sum_inventory(&beg_bs);
    let ending_inventory = sum_inventory(&end_bs);

    // Purchases = net external additions to inventory accounts during `[from, to]`
    // (entries that debit inventory against non-inventory accounts such as GR/IR, AP, Cash;
    // excludes internal Raw->WIP->FG inventory reclassifications where net inventory delta is 0).
    let mut purchases = Decimal::ZERO;
    for e in entries {
        if e.posting_date < from || e.posting_date > to || e.id.starts_with("OPEN-") {
            continue;
        }
        let net_inv_delta: Decimal = e
            .lines
            .iter()
            .filter(|l| inv_codes.contains(&l.account))
            .map(|l| l.functional_debit - l.functional_credit)
            .sum();
        // Exclude pure COGS relief entries (which credit inventory, net_inv_delta < 0).
        if net_inv_delta > Decimal::ZERO {
            purchases += net_inv_delta;
        }
    }

    let direct_labor = is
        .account_balances
        .get(&AccountCode::from(accounts::DIRECT_LABOR_APPLIED))
        .copied()
        .unwrap_or(Decimal::ZERO);
    let other_direct = [
        accounts::SUBCONTRACT_COGS,
        accounts::MACHINE_OVERHEAD_APPLIED,
        accounts::PURCHASE_PRICE_VARIANCE,
        accounts::MFG_USAGE_VARIANCE,
        accounts::SCRAP_CYCLE_VARIANCE,
    ]
    .iter()
    .map(|c| {
        is.account_balances
            .get(&AccountCode::from(*c))
            .copied()
            .unwrap_or(Decimal::ZERO)
    })
    .sum::<Decimal>();

    let goods_available = beginning_inventory + purchases + direct_labor + other_direct;
    let calculated_cogs = goods_available - ending_inventory;
    let gl_cogs = is.total_cogs;
    let variance = calculated_cogs - gl_cogs;

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record(["line_item", "form_reference", "amount", "notes"])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let rows: &[(&str, &str, Decimal, &str)] = &[
        (
            "Beginning Inventory",
            "Form 1125-A Line 1 / Schedule C Line 35",
            beginning_inventory,
            "Inventory asset accounts (1300-1340) as of day prior to period start",
        ),
        (
            "Purchases (Materials & Merchandise)",
            "Form 1125-A Line 2 / Schedule C Line 36",
            purchases,
            "Net external inventory receipts & purchases during period",
        ),
        (
            "Cost of Direct Labor",
            "Form 1125-A Line 3 / Schedule C Line 37",
            direct_labor,
            "GL 5200 Direct Labor Applied",
        ),
        (
            "Subcontract, Overhead & Production Variances",
            "Form 1125-A Line 5 / Schedule C Line 38-39",
            other_direct,
            "GL 5020, 5210, 5100-5120",
        ),
        (
            "Goods Available for Sale",
            "Form 1125-A Line 6 / Schedule C Line 40",
            goods_available,
            "Beginning Inventory + Purchases + Direct Labor + Other Direct Costs",
        ),
        (
            "Less: Ending Inventory",
            "Form 1125-A Line 7 / Schedule C Line 41",
            ending_inventory,
            "Inventory asset accounts (1300-1340) as of period end",
        ),
        (
            "Calculated Cost of Goods Sold (Rollforward)",
            "Form 1125-A Line 8 / Schedule C Line 42",
            calculated_cogs,
            "Goods Available for Sale minus Ending Inventory",
        ),
        (
            "GL Recorded Cost of Goods Sold",
            "Income Statement (5000/5020/5050)",
            gl_cogs,
            "Total COGS posted in GL income statement for period",
        ),
        (
            "Rollforward vs GL Variance",
            "Reconciliation Check",
            variance,
            "Zero when all inventory reductions flowed through COGS (non-zero indicates direct write-offs/variances)",
        ),
    ];

    for &(item, form_ref, amt, note) in rows {
        wtr.write_record([item, form_ref, &fmt_money_2(amt), note])
            .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

fn build_schedule_f_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    engine: &bomcad_finance::FinanceEngine,
    accrual_is: &bomcad_finance::IncomeStatement,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let sf_cash = build_schedule_f_report(ws, from, to, AccountingBasis::Cash)?;
    let mut sf_accrual = build_schedule_f_report_from_is(
        accrual_is,
        AccountingBasis::Accrual,
        catalog,
        engine.coa(),
    );
    crate::reports::apply_sec77_ccc_forfeited_memo(
        ws,
        engine,
        accrual_is,
        catalog,
        &mut sf_accrual,
    )?;

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "part",
        "line",
        "irs_reference",
        "description",
        "cash_basis_amount",
        "accrual_basis_amount",
        "accounts",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let join_accounts = |cash_accts: &[crate::reports::ScheduleFAccountDetail],
                         accr_accts: &[crate::reports::ScheduleFAccountDetail]|
     -> String {
        let mut codes: BTreeSet<&str> = BTreeSet::new();
        for a in cash_accts.iter().chain(accr_accts.iter()) {
            codes.insert(a.account_code.as_str());
        }
        codes.into_iter().collect::<Vec<_>>().join(";")
    };

    for (cash_line, accr_line) in sf_cash
        .part_i_income
        .iter()
        .zip(sf_accrual.part_i_income.iter())
    {
        wtr.write_record([
            "Part I",
            cash_line.line.as_str(),
            cash_line.irs_reference.as_str(),
            cash_line.label.as_str(),
            &fmt_money_2(cash_line.amount),
            &fmt_money_2(accr_line.amount),
            &join_accounts(&cash_line.accounts, &accr_line.accounts),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }
    wtr.write_record([
        "Part I Summary",
        "9",
        "Schedule F Line 9",
        "Gross farm income",
        &fmt_money_2(sf_cash.gross_farm_income_line_9),
        &fmt_money_2(sf_accrual.gross_farm_income_line_9),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for (cash_line, accr_line) in sf_cash
        .part_ii_expenses
        .iter()
        .zip(sf_accrual.part_ii_expenses.iter())
    {
        wtr.write_record([
            "Part II",
            cash_line.line.as_str(),
            cash_line.irs_reference.as_str(),
            cash_line.label.as_str(),
            &fmt_money_2(cash_line.amount),
            &fmt_money_2(accr_line.amount),
            &join_accounts(&cash_line.accounts, &accr_line.accounts),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }
    wtr.write_record([
        "Part II Summary",
        "33",
        "Schedule F Line 33",
        "Total farm expenses",
        &fmt_money_2(sf_cash.total_farm_expenses_line_33),
        &fmt_money_2(sf_accrual.total_farm_expenses_line_33),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    wtr.write_record([
        "Part II Summary",
        "34",
        "Schedule F Line 34",
        "Net farm profit or (loss)",
        &fmt_money_2(sf_cash.net_farm_profit_line_34),
        &fmt_money_2(sf_accrual.net_farm_profit_line_34),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let mut f4797_codes: BTreeMap<AccountCode, (String, String, Decimal, Decimal)> =
        BTreeMap::new();
    for row in &sf_cash.form_4797_part_i_iii {
        f4797_codes.insert(
            row.account_code.clone(),
            (
                row.form_part.clone(),
                row.account_name.clone(),
                row.net_amount,
                Decimal::ZERO,
            ),
        );
    }
    for row in &sf_accrual.form_4797_part_i_iii {
        let entry = f4797_codes.entry(row.account_code.clone()).or_insert((
            row.form_part.clone(),
            row.account_name.clone(),
            Decimal::ZERO,
            Decimal::ZERO,
        ));
        entry.3 = row.net_amount;
    }
    for (code, (part, name, cash_amt, accr_amt)) in f4797_codes {
        wtr.write_record([
            "Form 4797",
            code.as_str(),
            part.as_str(),
            name.as_str(),
            &fmt_money_2(cash_amt),
            &fmt_money_2(accr_amt),
            code.as_str(),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }
    wtr.write_record([
        "Form 4797 Summary",
        "4797",
        "Form 4797",
        "Net Form 4797 dispositions (not subject to self-employment tax)",
        &fmt_money_2(sf_cash.form_4797_net_total),
        &fmt_money_2(sf_accrual.form_4797_net_total),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    wtr.write_record([
        "Summary",
        "COMPREHENSIVE",
        "Schedule F + Form 4797",
        "Total comprehensive net income",
        &fmt_money_2(sf_cash.total_comprehensive_net_income),
        &fmt_money_2(sf_accrual.total_comprehensive_net_income),
        "",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    csv_into_string(wtr)
}

// =============================================================================
// 07 — 1099-NEC / 1099-MISC Summary CSV
// =============================================================================

fn build_1099_summary_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    entries: &[JournalEntry],
    enrich: &GlEnrichment,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    struct Vendor1099Agg {
        vendor_id: String,
        vendor_name: String,
        tin_masked: String,
        form_type: String,
        total_paid: Decimal,
        payment_count: usize,
        filing_required_override: Option<bool>,
        notes: Vec<String>,
    }

    let is_ag_farm = is_ag_farm_workspace(ws, catalog);
    let is_1099_account = |code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(code) {
            if acct.role == AccountRole::Contractors1099 {
                return true;
            }
            let name_lc = acct.name.to_ascii_lowercase();
            let hint_lc = acct
                .tax_line_hint
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(code.as_str(), "6240" | "6250")
                && (is_ag_farm
                    || name_lc.contains("repair")
                    || name_lc.contains("maintenance")
                    || name_lc.contains("rent")
                    || hint_lc.contains("24a")
                    || hint_lc.contains("line 25"))
            {
                return true;
            }
        } else if matches!(code.as_str(), "6240" | "6250") {
            return true;
        }
        if is_ag_farm
            && bomcad_master::ag_farm_template_account(code.as_str())
                .and_then(|t| t.role)
                == Some("contractors_1099")
        {
            return true;
        }
        catalog.get(code).is_none() && code.as_str() == small_biz_accounts::CONTRACTORS_EXPENSE
    };
    let form_type_for_account = |code: &AccountCode| -> &'static str {
        let is_medical = catalog.get(code).is_some_and(|a| {
            let name_lc = a.name.to_ascii_lowercase();
            let hint_lc = a
                .tax_line_hint
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if name_lc.contains("software") || name_lc.contains("subscription") {
                return false;
            }
            name_lc.contains("veterinary")
                || name_lc.contains("breeding & medicine")
                || name_lc.contains("medical")
                || name_lc.contains("health care")
                || hint_lc.contains("line 31")
                || hint_lc.contains("medical")
        }) || (is_ag_farm && code.as_str() == "6310");
        if is_medical {
            return "1099-MISC Box 6";
        }
        let is_rent = matches!(code.as_str(), "6240" | "6245")
            || catalog.get(code).is_some_and(|a| {
                let name_lc = a.name.to_ascii_lowercase();
                a.tax_line_hint
                    .as_deref()
                    .is_some_and(|h| h.contains("24a") || h.contains("24b") || h.contains("Rent"))
                    || name_lc.contains("cash rent")
                    || name_lc.contains("equipment rent")
                    || (name_lc.contains("machinery") && name_lc.contains("rent"))
            });
        if is_rent {
            "1099-MISC (Box 1 Rent)"
        } else {
            "1099-NEC"
        }
    };

    let threshold = form_1099_threshold(to.year());
    let mut aggs: BTreeMap<String, Vendor1099Agg> = BTreeMap::new();
    let mut tracked_vendor_ids: BTreeSet<String> = BTreeSet::new();
    let mut tracked_vendor_names: BTreeSet<String> = BTreeSet::new();
    let mut tracked_vendor_slugs: BTreeSet<String> = BTreeSet::new();
    let mut counted_je_ids: BTreeSet<String> = BTreeSet::new();

    // 1. Pull canonical IRS 1099-NEC / 1099-MISC Box 1 & Box 6 summary from `assets_loans`.
    if let Ok((summary_1099, summary_jes)) = collect_1099_summary_and_journals(ws, to.year()) {
        counted_je_ids.extend(summary_jes);
        let all_lines = summary_1099
            .nec_vendors
            .into_iter()
            .chain(summary_1099.misc_rent_vendors)
            .chain(summary_1099.misc_medical_vendors)
            .chain(summary_1099.below_threshold_vendors)
            .chain(summary_1099.excluded_corporate_vendors);
        for line in all_lines {
            tracked_vendor_ids.insert(line.vendor_id.trim().to_ascii_uppercase());
            let name_lc = line.legal_name.trim().to_ascii_lowercase();
            if !name_lc.is_empty() {
                tracked_vendor_slugs.insert(sanitize_slug(&name_lc));
                tracked_vendor_names.insert(name_lc);
            }
            let ftype = match line.form_1099_type {
                Form1099Type::Nec => "1099-NEC".to_string(),
                Form1099Type::MiscRent => "1099-MISC (Box 1 Rent)".to_string(),
                Form1099Type::MiscMedical => "1099-MISC Box 6".to_string(),
            };
            let mut notes = Vec::new();
            if let Some(ref reason) = line.exclusion_reason {
                notes.push(format!("Excluded: {reason}"));
            }
            if !line.excluded_card_or_pse_amount.is_zero() {
                notes.push(format!(
                    "Excluded 1099-K card/PSE payments: {}",
                    fmt_money_2(line.excluded_card_or_pse_amount)
                ));
            }
            if line.missing_w9 || !line.w9_on_file {
                notes.push("W-9 missing".to_string());
            }
            let agg_key = format!("{}::{}", line.vendor_id, ftype);
            aggs.insert(
                agg_key,
                Vendor1099Agg {
                    vendor_id: line.vendor_id,
                    vendor_name: line.legal_name,
                    tin_masked: mask_tin(&line.tin_or_ein),
                    form_type: ftype,
                    total_paid: line.reportable_amount,
                    payment_count: line.payment_count,
                    filing_required_override: Some(line.reportable),
                    notes,
                },
            );
        }
    }

    // 2. Also include non-credit-card AP bill payments for contractor bills not yet tracked in 1099 profiles.
    let bills = list_vendor_bills(ws, NaiveDate::MAX)?;
    let mut bill_by_id: BTreeMap<String, &crate::purchasing::BooksBill> = BTreeMap::new();
    for b in &bills.bills {
        bill_by_id.insert(b.internal_bill_id.clone(), b);
        bill_by_id.entry(b.bill_id.clone()).or_insert(b);
    }

    let je_by_id: BTreeMap<&str, &JournalEntry> =
        entries.iter().map(|e| (e.id.as_str(), e)).collect();
    let reversed_je_ids: BTreeSet<&str> = entries
        .iter()
        .filter_map(|e| e.reverses_entry_id.as_deref())
        .collect();

    if let Ok(ap_evs) = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        event_type: Some("ap.payment_posted".to_string()),
        ..Default::default()
    }) {
        let mut counted_ap_bill_payments: BTreeSet<(String, String)> = BTreeSet::new();
        let mut ap_paid_je_ids: BTreeSet<String> = BTreeSet::new();
        for ev in ap_evs {
            let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) else {
                continue;
            };
            if reversed_je_ids.contains(je_id) || counted_je_ids.contains(je_id) {
                continue;
            }
            let Some(je) = je_by_id.get(je_id) else {
                continue;
            };
            if je.posting_date < from || je.posting_date > to {
                continue;
            }
            // Exclude credit-card and processor payments (IRS Form 1099-K handles card settlements).
            let paid_by_card = je.lines.iter().any(|l| {
                catalog.get(&l.account).is_some_and(|a| {
                    matches!(
                        a.role,
                        AccountRole::CreditCard | AccountRole::ProcessorClearing
                    )
                }) && l.functional_credit > Decimal::ZERO
            });
            if paid_by_card {
                continue;
            }
            let bill_ref = ev
                .payload
                .get("invoice_id")
                .or_else(|| ev.payload.get("bill_id"))
                .or_else(|| ev.payload.get("document_id"))
                .and_then(|v| v.as_str());
            let Some(bill) = bill_ref.and_then(|r| bill_by_id.get(r)) else {
                continue;
            };
            if !counted_ap_bill_payments.insert((je_id.to_string(), bill.internal_bill_id.clone()))
            {
                continue;
            }
            if tracked_vendor_ids.contains(&bill.vendor_id.trim().to_ascii_uppercase())
                || tracked_vendor_names.contains(&bill.vendor_name.trim().to_ascii_lowercase())
            {
                continue;
            }

            // Determine 1099-eligible accounts from live CoA `AccountRole::Contractors1099`
            // (on `ag_farm`: 6130 Custom Hire, 6245 Cash Rent, and 6310 Veterinary).
            let matched_1099_acct = if !bill.lines.is_empty() {
                bill.lines
                    .iter()
                    .map(|l| AccountCode::from(l.account_code.as_str()))
                    .find(|c| form_type_for_account(c) == "1099-MISC Box 6")
                    .or_else(|| {
                        bill.lines
                            .iter()
                            .map(|l| AccountCode::from(l.account_code.as_str()))
                            .find(|c| is_1099_account(c))
                    })
            } else if form_type_for_account(&bill.offset_account) == "1099-MISC Box 6"
                || is_1099_account(&bill.offset_account)
            {
                Some(bill.offset_account.clone())
            } else {
                None
            };
            let Some(matched_acct) = matched_1099_acct else {
                continue;
            };

            let je_bank_or_loc_total: Decimal = je
                .lines
                .iter()
                .filter(|l| {
                    catalog.get(&l.account).is_some_and(|a| {
                        matches!(a.role, AccountRole::Bank | AccountRole::OperatingLoc)
                    })
                })
                .map(|l| l.functional_credit - l.functional_debit)
                .sum();
            if je_bank_or_loc_total <= Decimal::ZERO {
                continue;
            }
            let paid_amt = ev
                .payload
                .get("cash_functional_amount")
                .or_else(|| ev.payload.get("amount"))
                .or_else(|| ev.payload.get("booked_functional_amount"))
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<Decimal>().ok())
                .filter(|a| *a > Decimal::ZERO)
                .unwrap_or_else(|| bill.amount.min(je_bank_or_loc_total));
            if paid_amt <= Decimal::ZERO {
                continue;
            }

            ap_paid_je_ids.insert(je_id.to_string());
            let ftype = form_type_for_account(&matched_acct).to_string();
            let agg_key = format!("{}::{}", bill.vendor_id, ftype);
            let entry = aggs.entry(agg_key).or_insert_with(|| Vendor1099Agg {
                vendor_id: bill.vendor_id.clone(),
                vendor_name: bill.vendor_name.clone(),
                tin_masked: "W-9 REQUIRED".into(),
                form_type: ftype,
                total_paid: Decimal::ZERO,
                payment_count: 0,
                filing_required_override: None,
                notes: vec!["W-9 missing".into()],
            });
            entry.total_paid += paid_amt;
            entry.payment_count += 1;
        }
        counted_je_ids.extend(ap_paid_je_ids);
    }

    // 3. Detect remaining direct check/bank/LOC postings to any live `AccountRole::Contractors1099`
    // account whose journal entry and vendor are not already represented in `aggs`.
    for e in entries {
        if e.posting_date < from
            || e.posting_date > to
            || e.id.starts_with("AP-PAY-")
            || e.reverses_entry_id.is_some()
            || reversed_je_ids.contains(e.id.as_str())
            || counted_je_ids.contains(&e.id)
        {
            continue;
        }
        let paid_non_card = e.lines.iter().any(|l| {
            catalog.get(&l.account).is_some_and(|a| {
                matches!(a.role, AccountRole::Bank | AccountRole::OperatingLoc)
            }) && l.functional_credit > Decimal::ZERO
        });
        if !paid_non_card {
            continue;
        }
        for l in &e.lines {
            if is_1099_account(&l.account) && l.functional_debit > Decimal::ZERO {
                let dim_vid = l
                    .dimensions
                    .as_ref()
                    .and_then(|d| {
                        d.custom
                            .get("vendor_id")
                            .or_else(|| d.custom.get("payee_vendor_id"))
                            .map(String::as_str)
                    })
                    .unwrap_or("");
                if !dim_vid.trim().is_empty()
                    && tracked_vendor_ids.contains(&dim_vid.trim().to_ascii_uppercase())
                {
                    continue;
                }
                let payee = l
                    .dimensions
                    .as_ref()
                    .and_then(|d| {
                        d.custom
                            .get("payee")
                            .or_else(|| d.custom.get("vendor_name"))
                            .cloned()
                    })
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        enrich
                            .payee_by_je
                            .get(&e.id)
                            .filter(|s| !s.trim().is_empty())
                            .cloned()
                    })
                    .unwrap_or_else(|| {
                        if e.reference.trim().is_empty() {
                            l.memo.clone()
                        } else {
                            e.reference.clone()
                        }
                    });
                let payee_lc = payee.trim().to_ascii_lowercase();
                let payee_slug = sanitize_slug(&payee);
                if tracked_vendor_names.contains(&payee_lc)
                    || tracked_vendor_slugs.contains(&payee_slug)
                {
                    continue;
                }
                let key = format!("DIRECT-{payee_slug}");
                let ftype = form_type_for_account(&l.account).to_string();
                let entry = aggs.entry(key).or_insert_with(|| Vendor1099Agg {
                    vendor_id: String::new(),
                    vendor_name: payee,
                    tin_masked: "W-9 REQUIRED".into(),
                    form_type: ftype,
                    total_paid: Decimal::ZERO,
                    payment_count: 0,
                    filing_required_override: None,
                    notes: vec![
                        "W-9 missing".into(),
                        "Direct contractor / 1099 disbursement (non-card)".into(),
                    ],
                });
                entry.total_paid += l.functional_debit;
                entry.payment_count += 1;
            }
        }
    }

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "vendor_id",
        "vendor_name",
        "tin_masked",
        "form_type",
        "total_paid",
        "threshold",
        "filing_required",
        "payment_count",
        "notes",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for agg in aggs.values() {
        let required = agg
            .filing_required_override
            .unwrap_or_else(|| agg.total_paid >= threshold);
        let note = if agg.notes.is_empty() {
            "Non-card cash/check/ACH payments only (excludes 1099-K card payments)".to_string()
        } else {
            agg.notes.join("; ")
        };
        let total_str = fmt_money_2(agg.total_paid);
        let thresh_str = fmt_money_2(threshold);
        let count_str = agg.payment_count.to_string();
        wtr.write_record([
            agg.vendor_id.as_str(),
            agg.vendor_name.as_str(),
            agg.tin_masked.as_str(),
            agg.form_type.as_str(),
            total_str.as_str(),
            thresh_str.as_str(),
            if required { "true" } else { "false" },
            count_str.as_str(),
            note.as_str(),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

fn mask_tin(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 {
        format!("***-**-{}", &digits[digits.len() - 4..])
    } else if raw.trim().is_empty() {
        "W-9 REQUIRED".into()
    } else {
        "***-**-****".into()
    }
}

// =============================================================================
// 08 — Fixed Assets & Depreciation CSV
// =============================================================================

fn build_fixed_assets_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    entries: &[JournalEntry],
    bs: &bomcad_finance::BalanceSheet,
    is: &bomcad_finance::IncomeStatement,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "asset_id",
        "description",
        "in_service_date",
        "cost_basis",
        "method",
        "sec_179_election",
        "prior_depreciation",
        "posted_depreciation_in_period",
        "accumulated_depreciation",
        "net_book_value",
        "disposal_date",
        "form_4797_gain_loss",
        "form_4797_part",
        "section_1231_gain_loss",
        "section_1245_recapture",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let depr_code =
        resolve_account_in_catalog(catalog, AccountRole::Depreciation, accounts::DEPRECIATION_EXPENSE);
    let mut depreciation: BTreeMap<&str, (Decimal, Decimal)> = BTreeMap::new();
    for entry in entries.iter().filter(|e| e.posting_date <= to) {
        for line in entry.lines.iter().filter(|l| l.account == depr_code) {
            let Some(asset_id) = line.dimensions.as_ref().and_then(|d| d.custom.get("asset_id")) else {
                continue;
            };
            let (prior, period) = depreciation.entry(asset_id).or_default();
            let amount = line.functional_debit - line.functional_credit;
            if entry.posting_date < from {
                *prior += amount;
            } else {
                *period += amount;
            }
        }
    }

    let mut unallocated = is.account_balances.get(&depr_code).copied().unwrap_or_default();
    let mut wrote_asset_rows = false;
    for asset in list_fixed_assets(ws)? {
        if asset.in_service_date > to || asset.disposal.as_ref().is_some_and(|d| d.disposal_date < from) {
            continue;
        }
        let (mut prior, period) = depreciation.remove(asset.asset_id.as_str()).unwrap_or_default();
        unallocated -= period;
        let mut cost = asset.cost_basis;
        let mut retired = Decimal::ZERO;
        for disposal in &asset.partial_disposals {
            if disposal.disposal_date > to {
                cost += disposal.cost_basis;
            } else if disposal.disposal_date < from {
                prior -= disposal.accumulated_depreciation;
            } else {
                retired += disposal.accumulated_depreciation;
            }
        }
        let accumulated = prior + period - retired;
        let book_value = if asset.disposal.as_ref().is_some_and(|d| d.disposal_date <= to) {
            Decimal::ZERO
        } else {
            cost - accumulated
        };
        let mut disposals: Vec<_> = asset.partial_disposals.iter()
            .chain(&asset.disposal)
            .filter(|d| (from..=to).contains(&d.disposal_date))
            .collect();
        disposals.sort_by(|a, b| {
            a.disposal_date
                .cmp(&b.disposal_date)
                .then_with(|| a.disposal_id.cmp(&b.disposal_id))
        });
        let disp_date = disposals
            .iter()
            .map(|d| d.disposal_date.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        let gain_loss: Decimal = disposals.iter().map(|d| d.total_gain_loss).sum();
        let mut seen_parts: Vec<&str> = Vec::new();
        for d in &disposals {
            let p = d.form_4797_part.trim();
            if !p.is_empty() && !seen_parts.contains(&p) {
                seen_parts.push(p);
            }
        }
        let form_part = seen_parts.join("; ");
        let sec1231: Decimal = disposals
            .iter()
            .map(|d| d.section_1231_gain_loss)
            .sum();
        let sec1245: Decimal = disposals
            .iter()
            .map(|d| d.section_1245_recapture)
            .sum();

        wtr.write_record([
            &asset.asset_id,
            &asset.name,
            &asset.in_service_date.to_string(),
            &fmt_money_2(cost),
            asset.method.label(),
            &fmt_money_2(asset.section_179_election),
            &fmt_money_2(prior),
            &fmt_money_2(period),
            &fmt_money_2(accumulated),
            &fmt_money_2(book_value),
            &disp_date,
            &fmt_money_2(gain_loss),
            form_part.as_str(),
            &fmt_money_2(sec1231),
            &fmt_money_2(sec1245),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
        wrote_asset_rows = true;
    }

    if wrote_asset_rows && !unallocated.is_zero() {
        wtr.write_record([
            depr_code.as_str(), "Depreciation without an asset assignment", "", "", "", "", "",
            &fmt_money_2(unallocated), "", "", "", "", "", "", "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    } else if !wrote_asset_rows {
        let cost: Decimal = bs
            .assets
            .iter()
            .filter(|(c, _)| {
                c.as_str() == accounts::FIXED_ASSETS
                    || catalog.get(*c).is_some_and(|a| a.role == AccountRole::FixedAsset)
            })
            .map(|(_, v)| *v)
            .sum();
        let accum: Decimal = bs
            .assets
            .iter()
            .filter(|(c, _)| {
                c.as_str() == accounts::ACCUMULATED_DEPRECIATION
                    || catalog.get(*c).is_some_and(|a| a.role == AccountRole::ContraAsset)
            })
            .map(|(_, v)| v.abs())
            .sum();
        let period_depr = unallocated;
        if !cost.is_zero() || !accum.is_zero() || !period_depr.is_zero() {
            let prior = (accum - period_depr).max(Decimal::ZERO);
            let nbv = cost - accum;
            wtr.write_record([
                "GL-1500",
                "Fixed Assets Control (GL Fixed Assets / Accum Depr)",
                &from.to_string(),
                &fmt_money_2(cost),
                "GL Summary",
                "0.00",
                &fmt_money_2(prior),
                &fmt_money_2(period_depr),
                &fmt_money_2(accum),
                &fmt_money_2(nbv),
                "",
                "0.00",
                "",
                "0.00",
                "0.00",
            ])
            .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
        }
    }

    csv_into_string(wtr)
}

// =============================================================================
// 11..14 — Extended CPA Tax Schedules (opt-in via `include_supplemental = true`)
// =============================================================================

fn build_cash_to_accrual_bridge_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    accrual_is: &bomcad_finance::IncomeStatement,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let cash_is = compute_cash_basis_income_statement(ws, from, to)?;
    let mut all_codes: BTreeSet<AccountCode> = BTreeSet::new();
    all_codes.extend(accrual_is.account_balances.keys().cloned());
    all_codes.extend(cash_is.account_balances.keys().cloned());

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "section",
        "account_code",
        "account_name",
        "accrual_amount",
        "cash_amount",
        "timing_difference_cash_minus_accrual",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let is_ag_farm = is_ag_farm_workspace(ws, catalog);
    for code in all_codes {
        let Some(acct) = catalog.get(&code) else {
            continue;
        };
        let Some(sec) = classify_pl_section(acct, acct.tax_line_hint.as_deref(), is_ag_farm) else {
            continue;
        };
        let accr_raw = accrual_is
            .account_balances
            .get(&code)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let cash_raw = cash_is
            .account_balances
            .get(&code)
            .copied()
            .unwrap_or(Decimal::ZERO);
        if accr_raw.is_zero() && cash_raw.is_zero() {
            continue;
        }
        let (accr_signed, cash_signed) = match sec {
            PlSection::Revenue => (accr_raw, cash_raw),
            PlSection::Cogs | PlSection::OperatingExpense => (-accr_raw, -cash_raw),
            PlSection::Form4797Dispositions => {
                if acct.account_type == AccountType::Expense {
                    (-accr_raw, -cash_raw)
                } else {
                    (accr_raw, cash_raw)
                }
            }
        };
        let diff = cash_signed - accr_signed;
        wtr.write_record([
            sec.label(),
            code.as_str(),
            acct.name.as_str(),
            &fmt_money_2(accr_signed),
            &fmt_money_2(cash_signed),
            &fmt_money_2(diff),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    wtr.write_record([
        "Summary",
        "",
        "Net Income (Cash vs Accrual Bridge)",
        &fmt_money_2(accrual_is.net_income),
        &fmt_money_2(cash_is.net_income),
        &fmt_money_2(cash_is.net_income - accrual_is.net_income),
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    csv_into_string(wtr)
}

fn canonical_fuel_kind_label(kind: FuelKind) -> &'static str {
    match kind {
        FuelKind::DyedOffRoadDiesel => "Dyed Off-Highway Diesel",
        FuelKind::UndyedOffRoadDiesel => "Undyed Off-Highway Diesel",
        FuelKind::OffRoadGasoline => "Off-Highway Gasoline",
        FuelKind::HighwayDiesel => "Highway Diesel",
        FuelKind::HighwayGasoline => "Highway Gasoline",
    }
}

fn build_form_4136_fuel_csv(ws: &BooksWorkspace, tax_year: i32) -> ErpResult<String> {
    let summary = fuel_tax_credit_summary(ws, tax_year)?;
    let purchases = list_fuel_purchases(ws, Some(tax_year))?;
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "record_type",
        "date",
        "reference_or_bucket",
        "vendor_or_description",
        "fuel_kind",
        "gallons",
        "total_cost",
        "federal_rate_per_gal",
        "estimated_form_4136_credit",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for p in purchases {
        wtr.write_record([
            "purchase",
            &p.date.to_string(),
            &p.purchase_id,
            &p.vendor_name,
            canonical_fuel_kind_label(p.fuel_kind),
            &p.gallons.to_string(),
            &fmt_money_2(p.total_cost),
            "",
            "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    let undyed_credit = round_ccy(
        summary.undyed_off_road_diesel_gallons * summary.undyed_diesel_credit_rate,
        ws.currency(),
    );
    let gas_credit = round_ccy(
        summary.off_road_gasoline_gallons * summary.gasoline_credit_rate,
        ws.currency(),
    );
    let summary_rows = [
        (
            "Dyed Off-Highway Diesel (Tax-Free at Rack)",
            FuelKind::DyedOffRoadDiesel,
            summary.dyed_off_road_diesel_gallons,
            Decimal::ZERO,
            Decimal::ZERO,
        ),
        (
            "Undyed Off-Highway Diesel (Form 4136 Creditable)",
            FuelKind::UndyedOffRoadDiesel,
            summary.undyed_off_road_diesel_gallons,
            summary.undyed_diesel_credit_rate,
            undyed_credit,
        ),
        (
            "Off-Highway Gasoline (Form 4136 Creditable)",
            FuelKind::OffRoadGasoline,
            summary.off_road_gasoline_gallons,
            summary.gasoline_credit_rate,
            gas_credit,
        ),
        (
            "Highway Diesel (Ineligible)",
            FuelKind::HighwayDiesel,
            summary.highway_diesel_gallons,
            Decimal::ZERO,
            Decimal::ZERO,
        ),
        (
            "Highway Gasoline (Ineligible)",
            FuelKind::HighwayGasoline,
            summary.highway_gasoline_gallons,
            Decimal::ZERO,
            Decimal::ZERO,
        ),
    ];
    for (label, kind, gal, rate, cred) in summary_rows {
        wtr.write_record([
            "summary",
            &format!("{tax_year}-12-31"),
            "",
            label,
            canonical_fuel_kind_label(kind),
            &gal.to_string(),
            "",
            &rate.to_string(),
            &fmt_money_2(cred),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }
    wtr.write_record([
        "total",
        &format!("{tax_year}-12-31"),
        "",
        &summary.compliance_note,
        "",
        &summary.total_gallons.to_string(),
        &fmt_money_2(summary.total_fuel_spend),
        "",
        &fmt_money_2(summary.estimated_form_4136_credit),
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    csv_into_string(wtr)
}

fn build_form_943_payroll_csv(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
    let rev_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        event_type: Some("journal.reversed".to_string()),
        ..Default::default()
    })?;
    for ev in rev_events {
        if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload)
            && let Some(orig) = je.reverses_entry_id
        {
            reversed_je_ids.insert(orig);
        }
    }

    let mut pr_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_payroll".to_string()),
        event_type: Some("books.payroll_imported".to_string()),
        ..Default::default()
    })?;
    pr_events.sort_by_key(|ev| ev.seq);

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "row_type",
        "batch_id",
        "payroll_form",
        "provider",
        "gross_wages",
        "fica_subject_wages",
        "h2a_exempt_wages",
        "employer_taxes_2230",
        "employee_withholdings_2220",
        "net_pay",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let mut form_941_count: usize = 0;
    let mut form_943_count: usize = 0;
    let mut total_gross = Decimal::ZERO;
    let mut total_fica = Decimal::ZERO;
    let mut total_h2a = Decimal::ZERO;
    let mut total_emp_tax = Decimal::ZERO;
    let mut total_withholdings = Decimal::ZERO;
    let mut total_net = Decimal::ZERO;

    for ev in pr_events {
        let pay_date = ev.occurred_at.date_naive();
        if pay_date < from || pay_date > to {
            continue;
        }
        let b: PayrollImportSummary = serde_json::from_value(ev.payload)?;
        if reversed_je_ids.contains(&b.payroll_journal_id) {
            continue;
        }
        if b.is_agricultural_form_943 || b.payroll_form == "943" {
            form_943_count += 1;
        } else {
            form_941_count += 1;
        }
        let fica = if b.total_fica_subject_wages.is_zero()
            && b.total_h2a_exempt_wages.is_zero()
            && b.total_gross_wages > Decimal::ZERO
        {
            b.total_gross_wages
        } else {
            b.total_fica_subject_wages
        };
        total_gross += b.total_gross_wages;
        total_fica += fica;
        total_h2a += b.total_h2a_exempt_wages;
        total_emp_tax += b.total_employer_taxes;
        total_withholdings += b.total_employee_withholdings;
        total_net += b.total_net_pay;

        wtr.write_record([
            "batch",
            &b.batch_id,
            &b.payroll_form,
            &b.provider_name,
            &fmt_money_2(b.total_gross_wages),
            &fmt_money_2(fica),
            &fmt_money_2(b.total_h2a_exempt_wages),
            &fmt_money_2(b.total_employer_taxes),
            &fmt_money_2(b.total_employee_withholdings),
            &fmt_money_2(b.total_net_pay),
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    wtr.write_record([
        "annual_total",
        &format!("TY{}", to.year()),
        &format!("941:{form_941_count} / 943:{form_943_count}"),
        "Annual Filing Summary",
        &fmt_money_2(total_gross),
        &fmt_money_2(total_fica),
        &fmt_money_2(total_h2a),
        &fmt_money_2(total_emp_tax),
        &fmt_money_2(total_withholdings),
        &fmt_money_2(total_net),
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    csv_into_string(wtr)
}

fn build_loan_loc_interest_csv(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let loans = list_loans(ws)?;
    let all_draws = list_loan_draws(ws, None, None)?;
    let all_payments = list_loan_payments(ws, None, None)?;
    let ccy = ws.currency();

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "loan_id",
        "loan_kind",
        "lender_name",
        "liability_account",
        "apr_percent",
        "credit_limit",
        "period_draws",
        "period_principal_paid",
        "period_interest_paid",
        "ending_principal_balance",
        "status",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for loan in loans.into_iter().filter(|l| l.origination_date <= to) {
        let period_draws: Decimal = all_draws
            .iter()
            .filter(|d| d.loan_id == loan.loan_id && d.date >= from && d.date <= to)
            .map(|d| d.amount)
            .sum();
        let period_principal: Decimal = all_payments
            .iter()
            .filter(|p| p.loan_id == loan.loan_id && p.date >= from && p.date <= to)
            .map(|p| p.principal_amount)
            .sum();
        let period_interest: Decimal = all_payments
            .iter()
            .filter(|p| p.loan_id == loan.loan_id && p.date >= from && p.date <= to)
            .map(|p| p.interest_amount)
            .sum();
        let cum_draws_to: Decimal = all_draws
            .iter()
            .filter(|d| d.loan_id == loan.loan_id && d.date <= to)
            .map(|d| d.amount)
            .sum();
        let cum_principal_to: Decimal = all_payments
            .iter()
            .filter(|p| p.loan_id == loan.loan_id && p.date <= to)
            .map(|p| p.principal_amount)
            .sum();
        let ending_principal =
            round_ccy(loan.original_principal + cum_draws_to - cum_principal_to, ccy)
                .max(Decimal::ZERO);
        let status_as_of = if loan.loan_kind == LoanKind::TermLoan && ending_principal.is_zero() {
            "paid_off"
        } else {
            "active"
        };

        wtr.write_record([
            &loan.loan_id,
            &format!("{:?}", loan.loan_kind),
            &loan.lender_name,
            loan.liability_account.as_str(),
            &loan.apr_percent.to_string(),
            &loan
                .credit_limit
                .map(fmt_money_2)
                .unwrap_or_default(),
            &fmt_money_2(period_draws),
            &fmt_money_2(period_principal),
            &fmt_money_2(period_interest),
            &fmt_money_2(ending_principal),
            status_as_of,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

// =============================================================================
// 15..18 — Extended Farm CPA Tax Schedules (`ag_farm` + `include_supplemental`)
// =============================================================================

fn build_grain_tickets_and_contracts_csv(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let all_tickets = list_grain_tickets(ws, None)?;
    let cutoff_year = to.year();

    let mut contract_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_grain_contract".to_string()),
        event_type: Some("books.ag.grain_contract_upserted".to_string()),
        ..Default::default()
    })?;
    contract_events.sort_by_key(|ev| ev.seq);
    let mut contracts_map: BTreeMap<String, GrainContractRecord> = BTreeMap::new();
    for ev in contract_events {
        let rec: GrainContractRecord = serde_json::from_value(ev.payload)?;
        if rec.crop_year <= cutoff_year && rec.delivery_start <= to {
            contracts_map.insert(rec.contract_id.clone(), rec);
        }
    }
    for t in all_tickets.iter().filter(|t| t.date <= to) {
        if let Some(ref cid) = t.contract_id
            && let Some(c) = contracts_map.get_mut(cid)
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

    let dep_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_ag_grain_bin".to_string()),
        event_type: Some("books.ag.grain_deposited".to_string()),
        ..Default::default()
    })?;
    struct BinAsOfAcc {
        bin_id: String,
        commodity: String,
        crop_year: i32,
        deposited: Decimal,
        sold: Decimal,
        moist_num: Decimal,
        moist_den: Decimal,
    }
    let mut bins_map: BTreeMap<(String, String, i32), BinAsOfAcc> = BTreeMap::new();
    for ev in dep_events {
        let d: GrainBinDepositRecord = serde_json::from_value(ev.payload)?;
        if d.date > to || d.crop_year > cutoff_year {
            continue;
        }
        let key = (d.bin_id.clone(), d.commodity.clone(), d.crop_year);
        let acc = bins_map.entry(key).or_insert(BinAsOfAcc {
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
    for t in all_tickets
        .iter()
        .filter(|t| t.date <= to && t.crop_year <= cutoff_year)
    {
        if let Some(ref bin_id) = t.bin_id {
            let key = (bin_id.clone(), t.commodity.clone(), t.crop_year);
            let acc = bins_map.entry(key).or_insert(BinAsOfAcc {
                bin_id: bin_id.clone(),
                commodity: t.commodity.clone(),
                crop_year: t.crop_year,
                deposited: Decimal::ZERO,
                sold: Decimal::ZERO,
                moist_num: Decimal::ZERO,
                moist_den: Decimal::ZERO,
            });
            acc.sold += t.net_bushels;
        }
    }

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "record_type",
        "id",
        "date",
        "counterparty_or_bin",
        "commodity",
        "crop_year",
        "contract_kind_or_ref",
        "gross_bushels",
        "shrink_bushels",
        "net_or_contracted_bushels",
        "delivered_or_sold_bushels",
        "remaining_or_on_hand_bushels",
        "price_per_bushel",
        "gross_proceeds",
        "total_deductions",
        "net_settlement_amount",
        "is_deferred_sec453",
        "deferred_payment_date",
        "enterprise_tag",
        "field_tract",
        "status",
        "notes",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for t in all_tickets
        .into_iter()
        .filter(|t| t.date >= from && t.date <= to && t.crop_year <= cutoff_year)
    {
        let def_date = t
            .deferred_payment_date
            .map(|d| d.to_string())
            .unwrap_or_default();
        wtr.write_record([
            "scale_ticket",
            &t.ticket_id,
            &t.date.to_string(),
            &t.elevator_name,
            &t.commodity,
            &t.crop_year.to_string(),
            t.contract_id.as_deref().unwrap_or(""),
            &t.gross_bushels.to_string(),
            &t.shrink_bushels.to_string(),
            &t.net_bushels.to_string(),
            &t.net_bushels.to_string(),
            "0",
            &t.price_per_bushel.to_string(),
            &fmt_money_2(t.gross_proceeds),
            &fmt_money_2(t.total_deductions),
            &fmt_money_2(t.net_settlement_amount),
            if t.is_deferred_payment { "true" } else { "false" },
            &def_date,
            t.enterprise_tag.as_deref().unwrap_or(""),
            t.field_tract.as_deref().unwrap_or(""),
            if t.is_deferred_payment {
                "deferred_sec453"
            } else {
                "settled"
            },
            &t.notes,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    for c in contracts_map.into_values() {
        let def_date = c
            .deferred_payment_date
            .map(|d| d.to_string())
            .unwrap_or_default();
        let price_str = c
            .cash_price
            .map(|p| p.to_string())
            .unwrap_or_default();
        let kind_str = format!("{:?}", c.contract_kind);
        wtr.write_record([
            "marketing_contract",
            &c.contract_id,
            &c.delivery_start.to_string(),
            &c.buyer_name,
            &c.commodity,
            &c.crop_year.to_string(),
            &kind_str,
            "",
            "",
            &c.contracted_bushels.to_string(),
            &c.delivered_bushels.to_string(),
            &c.remaining_bushels.to_string(),
            &price_str,
            "",
            "",
            "",
            if c.deferred_payment_date.is_some() {
                "true"
            } else {
                "false"
            },
            &def_date,
            c.enterprise_tag.as_deref().unwrap_or(""),
            "",
            &c.status,
            &c.notes,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    for b in bins_map.into_values() {
        let deposited = b.deposited.round_dp(3);
        let sold = b.sold.round_dp(3);
        let on_hand = (b.deposited - b.sold).round_dp(3);
        let moist_note = if b.moist_den > Decimal::ZERO {
            format!("Weighted moisture: {}%", (b.moist_num / b.moist_den).round_dp(2))
        } else {
            String::new()
        };
        wtr.write_record([
            "grain_bin",
            &b.bin_id,
            &to.to_string(),
            &b.bin_id,
            &b.commodity,
            &b.crop_year.to_string(),
            "on_farm_storage",
            "",
            "",
            &deposited.to_string(),
            &sold.to_string(),
            &on_hand.to_string(),
            "",
            "",
            "",
            "",
            "false",
            "",
            &b.commodity,
            "",
            "on_hand",
            &moist_note,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

fn build_patronage_1099_patr_csv(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let dividends = list_patronage_dividends(ws, None)?;
    let redemptions = list_coop_equity_redemptions(ws, None)?;

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "record_type",
        "id",
        "date",
        "tax_year",
        "coop_name",
        "coop_tin",
        "cash_amount",
        "qualified_retained_equity",
        "nonqualified_retained_equity",
        "taxable_patronage_income",
        "section_199a_g_dpad",
        "journal_entry_id",
        "notes",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let mut total_cash = Decimal::ZERO;
    let mut total_qual = Decimal::ZERO;
    let mut total_nonqual = Decimal::ZERO;
    let mut total_taxable = Decimal::ZERO;
    let mut total_dpad = Decimal::ZERO;
    let mut wrote_any = false;

    for d in dividends
        .into_iter()
        .filter(|d| (d.date >= from && d.date <= to) || (d.tax_year >= from.year() && d.tax_year <= to.year()))
    {
        total_cash += d.cash_amount;
        total_qual += d.qualified_retained_equity;
        total_nonqual += d.nonqualified_retained_equity;
        total_taxable += d.taxable_patronage_income;
        total_dpad += d.section_199a_g_dpad;
        wrote_any = true;
        wtr.write_record([
            "patronage_dividend",
            &d.dividend_id,
            &d.date.to_string(),
            &d.tax_year.to_string(),
            &d.coop_name,
            d.coop_tin.as_deref().unwrap_or(""),
            &fmt_money_2(d.cash_amount),
            &fmt_money_2(d.qualified_retained_equity),
            &fmt_money_2(d.nonqualified_retained_equity),
            &fmt_money_2(d.taxable_patronage_income),
            &fmt_money_2(d.section_199a_g_dpad),
            d.journal_entry_id.as_deref().unwrap_or(""),
            &d.notes,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    for r in redemptions
        .into_iter()
        .filter(|r| r.date >= from && r.date <= to)
    {
        total_cash += r.total_cash_received;
        total_taxable += r.nonqualified_redemption_amount;
        wrote_any = true;
        wtr.write_record([
            "equity_redemption",
            &r.redemption_id,
            &r.date.to_string(),
            &r.date.year().to_string(),
            &r.coop_name,
            "",
            &fmt_money_2(r.total_cash_received),
            &fmt_money_2(-r.qualified_redemption_amount),
            &fmt_money_2(-r.nonqualified_redemption_amount),
            &fmt_money_2(r.nonqualified_redemption_amount),
            "0.00",
            &r.journal_entry_id,
            &r.notes,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    if wrote_any {
        wtr.write_record([
            "total",
            "",
            &to.to_string(),
            &to.year().to_string(),
            "Form 1099-PATR Annual Summary",
            "",
            &fmt_money_2(total_cash),
            &fmt_money_2(total_qual),
            &fmt_money_2(total_nonqual),
            &fmt_money_2(total_taxable),
            &fmt_money_2(total_dpad),
            "",
            "Schedule F Line 3a/3b & IRC Sec. 199A(g) DPAD pass-through",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

fn build_ccc_loans_and_mlg_csv(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let loans = list_ccc_loans(ws)?;
    let settlements = list_ccc_loan_settlements(ws, None)?;

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "record_type",
        "id",
        "loan_id",
        "date",
        "maturity_date",
        "commodity",
        "crop_year",
        "tax_election_or_kind",
        "pledged_bushels",
        "loan_rate_per_bushel",
        "principal_amount",
        "remaining_principal",
        "cash_amount",
        "interest_paid",
        "marketing_loan_gain",
        "status",
        "journal_entry_id",
        "enterprise_tag",
        "notes",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for l in loans
        .into_iter()
        .filter(|l| l.date <= to && l.crop_year <= to.year())
    {
        let retired_to: Decimal = settlements
            .iter()
            .filter(|s| s.loan_id == l.loan_id && s.date <= to)
            .map(|s| s.principal_retired)
            .sum();
        let mlg_to: Decimal = settlements
            .iter()
            .filter(|s| s.loan_id == l.loan_id && s.date <= to)
            .map(|s| s.marketing_loan_gain)
            .sum();
        let rem_principal =
            round_ccy(l.principal_amount - retired_to, ws.currency()).max(Decimal::ZERO);
        let status_as_of = if rem_principal.is_zero() {
            "settled"
        } else {
            "open"
        };
        let elec_str = format!("{:?}", l.tax_election);
        wtr.write_record([
            "ccc_loan",
            &l.loan_id,
            &l.loan_id,
            &l.date.to_string(),
            &l.maturity_date.to_string(),
            &l.commodity,
            &l.crop_year.to_string(),
            &elec_str,
            &l.pledged_bushels.to_string(),
            &l.loan_rate_per_bushel.to_string(),
            &fmt_money_2(l.principal_amount),
            &fmt_money_2(rem_principal),
            "0.00",
            "0.00",
            &fmt_money_2(mlg_to),
            status_as_of,
            &l.origination_journal_id,
            l.enterprise_tag.as_deref().unwrap_or(""),
            &l.notes,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    for s in settlements
        .into_iter()
        .filter(|s| s.date >= from && s.date <= to)
    {
        let kind_str = format!("{:?}", s.settlement_kind);
        wtr.write_record([
            "ccc_settlement",
            &s.settlement_id,
            &s.loan_id,
            &s.date.to_string(),
            "",
            "",
            "",
            &kind_str,
            "",
            "",
            &fmt_money_2(s.principal_retired),
            "",
            &fmt_money_2(s.cash_amount),
            &fmt_money_2(s.interest_paid),
            &fmt_money_2(s.marketing_loan_gain),
            "settled",
            &s.journal_entry_id,
            "",
            &s.notes,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

fn build_form_4835_crop_share_csv(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let leases = list_crop_share_leases(ws)?;
    let splits = list_crop_share_splits(ws, None, None)?;

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "record_type",
        "lease_id",
        "split_id",
        "date",
        "landlord_id",
        "landlord_name",
        "field_tract",
        "acres",
        "operator_share_pct",
        "landlord_share_pct",
        "entry_kind",
        "item_description",
        "total_amount",
        "operator_amount",
        "landlord_amount",
        "landlord_net_form_4835",
        "form_1099_misc_exempt",
        "journal_entry_id",
        "notes",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let lease_by_id: BTreeMap<String, _> = leases
        .iter()
        .map(|l| (l.lease_id.clone(), l))
        .collect();

    for s in splits
        .into_iter()
        .filter(|s| s.date >= from && s.date <= to)
    {
        let lease_opt = lease_by_id.get(&s.lease_id);
        let acres = lease_opt.map(|l| l.acres.to_string()).unwrap_or_default();
        let op_pct = lease_opt
            .map(|l| l.operator_share_pct.to_string())
            .unwrap_or_default();
        let ll_pct = lease_opt
            .map(|l| l.landlord_share_pct.to_string())
            .unwrap_or_default();
        let kind_str = format!("{:?}", s.entry_kind);
        wtr.write_record([
            "crop_share_split",
            &s.lease_id,
            &s.split_id,
            &s.date.to_string(),
            &s.landlord_id,
            &s.landlord_name,
            &s.field_tract,
            &acres,
            &op_pct,
            &ll_pct,
            &kind_str,
            &s.item_description,
            &fmt_money_2(s.total_amount),
            &fmt_money_2(s.operator_amount),
            &fmt_money_2(s.landlord_amount),
            "",
            if s.form_1099_misc_exempt {
                "true"
            } else {
                "false"
            },
            s.journal_entry_id.as_deref().unwrap_or(""),
            &s.notes,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    for lease in &leases {
        if let Ok(stmt) = crop_share_landlord_statement(ws, &lease.lease_id, to.year()) {
            let summary_desc = format!(
                "TY{} Form 4835 Summary — Gross Crop {}, Shared Inputs {}",
                stmt.tax_year,
                fmt_money_2(stmt.landlord_gross_crop_income),
                fmt_money_2(stmt.landlord_shared_input_expenses)
            );
            wtr.write_record([
                "landlord_form_4835_summary",
                &lease.lease_id,
                "",
                &to.to_string(),
                &lease.landlord_id,
                &lease.landlord_name,
                &lease.field_tract,
                &lease.acres.to_string(),
                &lease.operator_share_pct.to_string(),
                &lease.landlord_share_pct.to_string(),
                "Form4835Summary",
                &summary_desc,
                &fmt_money_2(stmt.landlord_gross_crop_income + stmt.operator_gross_crop_income),
                &fmt_money_2(stmt.operator_gross_crop_income - stmt.operator_shared_input_expenses),
                &fmt_money_2(stmt.landlord_gross_crop_income),
                &fmt_money_2(stmt.landlord_net_form_4835_income),
                if lease.form_1099_misc_exempt {
                    "true"
                } else {
                    "false"
                },
                "",
                &stmt.irs_compliance_note,
            ])
            .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
        }
    }

    csv_into_string(wtr)
}

// =============================================================================
// 09 — Printable CPA Bank Reconciliation PDF
// =============================================================================

fn build_bank_reconciliation_pdf(
    ws: &BooksWorkspace,
    entries: &[JournalEntry],
    enrich: &GlEnrichment,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<Vec<u8>> {
    let branding = company_branding_from_workspace(ws);
    let accts = list_accounts(ws, to)?;
    let humanizer = JournalHumanizer::load(ws);
    let je_by_id: BTreeMap<&str, &JournalEntry> =
        entries.iter().map(|e| (e.id.as_str(), e)).collect();

    let mut per_account_pdfs: Vec<Vec<u8>> = Vec::new();

    for acct in accts.iter().filter(|a| a.role.is_reconcilable()) {
        let lines = list_statement_lines(ws, acct.code.as_str())?;
        let paper_recs: Vec<_> = active_paper_reconciliations_for_account(ws, &acct.code)?
            .into_iter()
            .filter(|p| p.statement_date <= to)
            .collect();
        let has_activity = !lines.is_empty() || !acct.balance.is_zero() || !paper_recs.is_empty();
        if !has_activity && acct.code.as_str() != small_biz_accounts::CHECKING {
            continue;
        }

        let statement = reconcile_statement(
            ws,
            ReconcileStatusRequest {
                account_code: acct.code.as_str().to_string(),
                cutoff_date: to,
                statement_opening: None,
                statement_closing: None,
            },
        )?;
        let rec = statement.report;

        let je_signed_impact = |je: &JournalEntry| -> Decimal {
            je.lines
                .iter()
                .filter(|l| l.account == acct.code)
                .map(|l| match acct.account_type {
                    AccountType::Liability => l.functional_credit - l.functional_debit,
                    _ => l.functional_debit - l.functional_credit,
                })
                .sum()
        };

        let is_open_je = |je: &JournalEntry| -> bool {
            je.id.starts_with("OPEN-")
                || je.id.starts_with("JE-OPEN-")
                || je.reference.starts_with("OPEN:")
                || je.reference.starts_with("OPEN-")
        };

        let doc = if let Some(latest_paper) = paper_recs.first()
            && latest_paper.statement_date == to
        {
            let mut cleared_deposits = Vec::new();
            let mut cleared_payments = Vec::new();
            let all_paper_cleared_ids: BTreeSet<&str> = paper_recs
                .iter()
                .flat_map(|p| p.cleared_entry_ids.iter().map(String::as_str))
                .collect();

            for je_id in &latest_paper.cleared_entry_ids {
                if let Some(je) = je_by_id.get(je_id.as_str()) {
                    let signed_amt = je_signed_impact(je);
                    let (_raw, clean_desc, _payee) = humanizer.humanize(je);
                    let item = ReconLineItem {
                        date: je.posting_date,
                        reference: je.id.clone(),
                        payee_or_description: clean_desc,
                        amount: signed_amt,
                        check_number: enrich.check_no_by_je.get(je.id.as_str()).cloned(),
                    };
                    if signed_amt >= Decimal::ZERO {
                        cleared_deposits.push(item);
                    } else {
                        cleared_payments.push(item);
                    }
                }
            }
            cleared_deposits.sort_by(|a, b| a.date.cmp(&b.date).then(a.reference.cmp(&b.reference)));
            cleared_payments.sort_by(|a, b| a.date.cmp(&b.date).then(a.reference.cmp(&b.reference)));

            let mut uncleared_items: Vec<ReconLineItem> = entries
                .iter()
                .filter(|je| {
                    je.posting_date <= to
                        && !is_open_je(je)
                        && !all_paper_cleared_ids.contains(je.id.as_str())
                        && je.lines.iter().any(|l| l.account == acct.code)
                })
                .map(|je| {
                    let signed_amt = je_signed_impact(je);
                    let (_raw, clean_desc, _payee) = humanizer.humanize(je);
                    ReconLineItem {
                        date: je.posting_date,
                        reference: je.id.clone(),
                        payee_or_description: clean_desc,
                        amount: signed_amt,
                        check_number: enrich.check_no_by_je.get(je.id.as_str()).cloned(),
                    }
                })
                .collect();
            uncleared_items.sort_by(|a, b| a.date.cmp(&b.date).then(a.reference.cmp(&b.reference)));

            let notes = vec![format!(
                "Paper-Statement Reconciliation {} completed as of {} ({} cleared items; $0.00 difference).",
                latest_paper.reconciliation_id,
                latest_paper.statement_date,
                latest_paper.cleared_count
            )];

            BankReconPdfDoc {
                report_id: format!("RECON-{}-{}", acct.code.as_str(), to),
                branding: branding.clone(),
                account_code: acct.code.as_str().to_string(),
                account_name: acct.name.clone(),
                statement_period_start: from,
                statement_period_end: latest_paper.statement_date,
                currency: ws.currency(),
                statement_on_file: true,
                statement_beginning_balance: latest_paper.opening_cleared_balance,
                statement_ending_balance: latest_paper.ending_balance,
                cleared_deposits,
                cleared_payments,
                uncleared_items,
                register_balance: rec.books_balance,
                prepared_by: Some(ws.meta().legal_name.clone()),
                reviewed_by: None,
                reconciled_date: Some(latest_paper.statement_date),
                notes,
                page_size_a4: false,
            }
        } else {
            let mut cleared_deposits = Vec::new();
            let mut cleared_payments = Vec::new();
            for line in statement.cleared {
                let item = ReconLineItem {
                    date: line.date,
                    check_number: enrich
                        .check_no_by_je
                        .get(&line.journal_entry_id)
                        .cloned()
                        .or(line.check_number),
                    reference: line.journal_entry_id,
                    payee_or_description: line.description,
                    amount: line.amount,
                };
                if line.amount >= Decimal::ZERO {
                    cleared_deposits.push(item);
                } else {
                    cleared_payments.push(item);
                }
            }

            let uncleared_items: Vec<ReconLineItem> = rec
                .outstanding_book_items
                .iter()
                .map(|o| {
                    let desc = je_by_id
                        .get(o.journal_entry_id.as_str())
                        .map(|je| humanizer.humanize(je).1)
                        .unwrap_or_else(|| {
                            if o.memo.trim().is_empty() {
                                o.reference.clone()
                            } else {
                                o.memo.clone()
                            }
                        });
                    ReconLineItem {
                        date: o.posting_date,
                        reference: o.journal_entry_id.clone(),
                        payee_or_description: desc,
                        amount: o.signed_impact,
                        check_number: enrich.check_no_by_je.get(&o.journal_entry_id).cloned(),
                    }
                })
                .collect();

            let notes = rec.review_notes();

            BankReconPdfDoc {
                report_id: format!("RECON-{}-{}", acct.code.as_str(), to),
                branding: branding.clone(),
                account_code: acct.code.as_str().to_string(),
                account_name: acct.name.clone(),
                statement_period_start: statement.period_start.unwrap_or(from),
                statement_period_end: to,
                currency: ws.currency(),
                statement_on_file: rec.status != "missing_statement",
                statement_beginning_balance: rec.statement_opening,
                statement_ending_balance: rec.statement_closing,
                cleared_deposits,
                cleared_payments,
                uncleared_items,
                register_balance: rec.books_balance,
                prepared_by: Some(ws.meta().legal_name.clone()),
                reviewed_by: None,
                reconciled_date: (rec.status == "reconciled_locked").then_some(to),
                notes,
                page_size_a4: false,
            }
        };

        let pdf = render_bank_recon_pdf(&doc)
            .map_err(|e| ErpError::Storage(format!("bank reconciliation PDF error: {e}")))?;
        per_account_pdfs.push(pdf);
    }

    if per_account_pdfs.len() == 1 {
        return Ok(per_account_pdfs.remove(0));
    }
    let refs: Vec<&[u8]> = per_account_pdfs.iter().map(Vec::as_slice).collect();
    merge_pdf_bytes(&refs)
        .map_err(|e| ErpError::Storage(format!("bank reconciliation PDF merge error: {e}")))
}

// =============================================================================
// IRS 1099-IRIS Export (Company Branding Address + Fail-Closed EIN)
// =============================================================================

/// IRS IRIS 1099-NEC / 1099-MISC export hydrated from [`company_branding_from_workspace`] with
/// Payer street/city/state/postal_code columns, XML output, and fail-closed EIN enforcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form1099IrisBrandingExport {
    pub tax_year: i32,
    pub payer_legal_name: String,
    pub payer_tin: String,
    pub payer_address_line1: String,
    pub payer_city: String,
    pub payer_state: String,
    pub payer_postal_code: String,
    pub nec_count: usize,
    pub misc_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_nec: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_misc_rent: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_1099_misc_medical: Decimal,
    pub missing_w9_vendor_ids: Vec<String>,
    pub rows: Vec<Iris1099Row>,
    pub csv_content: String,
    pub xml_content: String,
}

fn xml_escape_iris(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Builds an IRS 1099-IRIS CSV + XML export hydrated from `company_branding_from_workspace(ws)`
/// including Payer `address_line1`, `city`, `state`, and `postal_code`.
///
/// Fails closed with `PAYER_EIN_MISSING` when `branding.tax_id` is blank unless `preview_only` is `true`.
pub fn build_1099_iris_export_with_branding(
    ws: &BooksWorkspace,
    tax_year: i32,
    preview_only: bool,
) -> ErpResult<Form1099IrisBrandingExport> {
    let branding = company_branding_from_workspace(ws);
    let payer_legal_name = branding.legal_name.trim().to_string();
    let payer_tin = branding.tax_id.trim().to_string();
    let payer_address_line1 = branding.street.trim().to_string();
    let payer_city = branding.city.trim().to_string();
    let payer_state = branding.state.trim().to_ascii_uppercase();
    let payer_postal_code = branding.postal_code.trim().to_string();

    if !preview_only && payer_tin.is_empty() {
        return Err(ErpError::Validation(
            "PAYER_EIN_MISSING: Company EIN (Tax ID) is required before generating a 1099-IRIS filing file. Save your EIN in Company Tax Info first.".into(),
        ));
    }

    let base = build_1099_iris_export(ws, tax_year)?;
    let esc = |s: &str| -> String {
        if s.contains(',') || s.contains('"') || s.contains('\n') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };

    let mut csv_content = String::from(
        "TaxYear,FormType,PayerName,PayerTIN,PayerAddressLine1,PayerCity,PayerState,PayerPostalCode,RecipientVendorId,RecipientName,RecipientTIN,RecipientAddress,Box1Amount,Box6Amount,W9OnFile\n",
    );
    let mut xml_content = String::new();
    xml_content.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml_content.push_str("<IRSubmission xmlns=\"urn:us:gov:treasury:irs:ir\" version=\"1.0\">\n");
    xml_content.push_str(&format!("  <TaxYr>{tax_year}</TaxYr>\n"));
    xml_content.push_str("  <CorrectedInd>false</CorrectedInd>\n");
    xml_content.push_str("  <PayerGrp>\n");
    xml_content.push_str(&format!(
        "    <PayerTIN>{}</PayerTIN>\n",
        xml_escape_iris(&payer_tin)
    ));
    xml_content.push_str(&format!(
        "    <PayerName>{}</PayerName>\n",
        xml_escape_iris(&payer_legal_name)
    ));
    xml_content.push_str("    <USAddress>\n");
    xml_content.push_str(&format!(
        "      <AddressLine1Txt>{}</AddressLine1Txt>\n",
        xml_escape_iris(&payer_address_line1)
    ));
    xml_content.push_str(&format!(
        "      <CityNm>{}</CityNm>\n",
        xml_escape_iris(&payer_city)
    ));
    xml_content.push_str(&format!(
        "      <StateAbbreviationCd>{}</StateAbbreviationCd>\n",
        xml_escape_iris(&payer_state)
    ));
    xml_content.push_str(&format!(
        "      <ZIPCd>{}</ZIPCd>\n",
        xml_escape_iris(&payer_postal_code)
    ));
    xml_content.push_str("    </USAddress>\n");
    xml_content.push_str("  </PayerGrp>\n");
    xml_content.push_str("  <FormDetails>\n");

    for row in &base.rows {
        let form_upper = row.form_type.to_ascii_uppercase();
        let is_misc = form_upper.contains("MISC");
        let is_misc_medical =
            is_misc && (form_upper.contains("BOX 6") || form_upper.contains("MED"));
        let (csv_box1, csv_box6) = if is_misc_medical {
            let amt = if !row.box_6_amount.trim().is_empty() {
                row.box_6_amount.as_str()
            } else {
                row.box_1_amount.as_str()
            };
            ("", amt)
        } else {
            (row.box_1_amount.as_str(), row.box_6_amount.as_str())
        };
        csv_content.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            row.tax_year,
            esc(&row.form_type),
            esc(&payer_legal_name),
            esc(&payer_tin),
            esc(&payer_address_line1),
            esc(&payer_city),
            esc(&payer_state),
            esc(&payer_postal_code),
            esc(&row.recipient_vendor_id),
            esc(&row.recipient_legal_name),
            esc(&row.recipient_tin),
            esc(&row.recipient_address),
            esc(csv_box1),
            esc(csv_box6),
            row.w9_on_file
        ));
        let tag = if is_misc {
            "Form1099MISCDetail"
        } else {
            "Form1099NECDetail"
        };
        let amt_tag = if is_misc_medical {
            "MedicalHealthCarePymtAmt"
        } else if is_misc {
            "RentsAmt"
        } else {
            "NonemployeeCompAmt"
        };
        let xml_amt = if is_misc_medical { csv_box6 } else { csv_box1 };
        xml_content.push_str(&format!("    <{tag}>\n"));
        xml_content.push_str(&format!("      <TaxYr>{}</TaxYr>\n", row.tax_year));
        xml_content.push_str(&format!(
            "      <RecipientTIN>{}</RecipientTIN>\n",
            xml_escape_iris(row.recipient_tin.trim())
        ));
        xml_content.push_str(&format!(
            "      <RecipientName>{}</RecipientName>\n",
            xml_escape_iris(row.recipient_legal_name.trim())
        ));
        xml_content.push_str(&format!(
            "      <RecipientAddressTxt>{}</RecipientAddressTxt>\n",
            xml_escape_iris(row.recipient_address.trim())
        ));
        xml_content.push_str(&format!(
            "      <AccountNum>{}</AccountNum>\n",
            xml_escape_iris(row.recipient_vendor_id.trim())
        ));
        xml_content.push_str(&format!(
            "      <{amt_tag}>{}</{amt_tag}>\n",
            xml_escape_iris(xml_amt.trim())
        ));
        xml_content.push_str(&format!("    </{tag}>\n"));
    }

    xml_content.push_str("  </FormDetails>\n");
    xml_content.push_str("</IRSubmission>\n");

    Ok(Form1099IrisBrandingExport {
        tax_year,
        payer_legal_name,
        payer_tin,
        payer_address_line1,
        payer_city,
        payer_state,
        payer_postal_code,
        nec_count: base.nec_count,
        misc_count: base.misc_count,
        total_1099_nec: base.total_1099_nec,
        total_1099_misc_rent: base.total_1099_misc_rent,
        total_1099_misc_medical: base.total_1099_misc_medical,
        missing_w9_vendor_ids: base.missing_w9_vendor_ids,
        rows: base.rows,
        csv_content,
        xml_content,
    })
}

// =============================================================================
// Safe Tenant `.tar.gz` Backup Archive Decoder (Path-Traversal & Symlink Guard)
// =============================================================================

const MAX_BACKUP_COMPRESSED_BYTES: usize = 64 * 1024 * 1024;
const MAX_BACKUP_DECOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;

/// Decodes a standard base64 string (used by HTTP restore handlers accepting JSON base64 payloads).
pub fn decode_base64_payload(raw: &str) -> ErpResult<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(raw.trim())
        .map_err(|e| ErpError::Validation(format!("invalid base64 payload: {e}")))
}

fn validate_safe_tar_path(raw: &str) -> ErpResult<String> {
    let trimmed = raw.strip_prefix("./").unwrap_or(raw);
    let cleaned = trimmed.trim_end_matches('/');
    if cleaned.is_empty()
        || cleaned.len() > 255
        || cleaned.starts_with('/')
        || cleaned.contains('\\')
        || cleaned.contains('\0')
        || cleaned
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(ErpError::Validation(format!(
            "unsafe backup archive entry path '{raw}'"
        )));
    }
    Ok(cleaned.to_string())
}

/// Safely decompresses and validates a `.tar.gz` tenant backup archive (supporting both standard
/// DEFLATE gzip and stored-block gzip + POSIX ustar TAR):
/// - Rejects path traversal (`..`), leading `/`, backslashes, NUL bytes, duplicate entries
/// - Strictly rejects symlinks (`2`), hardlinks (`1`), and device/FIFO nodes
/// - Requires `workspace.sqlite` starting with `"SQLite format 3\0"`
/// - Verifies `manifest.json` `files_sha256` checksums whenever `manifest.json` is present
pub fn decode_safe_tar_gz_backup(gz_bytes: &[u8]) -> ErpResult<BTreeMap<String, Vec<u8>>> {
    if gz_bytes.is_empty() {
        return Err(ErpError::Validation("backup archive is empty".into()));
    }
    if gz_bytes.len() > MAX_BACKUP_COMPRESSED_BYTES {
        return Err(ErpError::Validation(format!(
            "backup archive exceeds maximum allowed size ({} bytes)",
            MAX_BACKUP_COMPRESSED_BYTES
        )));
    }

    let mut decoder = GzDecoder::new(gz_bytes).take(MAX_BACKUP_DECOMPRESSED_BYTES + 1);
    let mut tar = Vec::new();
    decoder
        .read_to_end(&mut tar)
        .map_err(|e| ErpError::Validation(format!("invalid gzip backup archive: {e}")))?;
    if tar.len() as u64 > MAX_BACKUP_DECOMPRESSED_BYTES {
        return Err(ErpError::Validation(
            "decompressed backup archive exceeds safety limit".into(),
        ));
    }

    let mut out = BTreeMap::new();
    let mut pos = 0usize;
    while pos + 512 <= tar.len() {
        let header = &tar[pos..pos + 512];
        pos += 512;
        if header.iter().all(|&b| b == 0) {
            break;
        }

        let stored_chk_str = std::str::from_utf8(&header[148..156])
            .map_err(|_| ErpError::Validation("invalid tar header checksum UTF-8".into()))?
            .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        let stored_chk = u32::from_str_radix(stored_chk_str, 8).map_err(|e| {
            ErpError::Validation(format!("invalid tar checksum '{stored_chk_str}': {e}"))
        })?;
        let computed_chk: u32 = header
            .iter()
            .enumerate()
            .map(|(i, &b)| if (148..156).contains(&i) { b' ' as u32 } else { b as u32 })
            .sum();
        if stored_chk != computed_chk {
            return Err(ErpError::Validation(format!(
                "corrupt tar header checksum: stored {stored_chk:o}, computed {computed_chk:o}"
            )));
        }

        let typeflag = header[156];
        let name_end = header[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let short_name = std::str::from_utf8(&header[..name_end])
            .map_err(|_| ErpError::Validation("invalid UTF-8 tar entry filename".into()))?;
        let prefix_end = header[345..500].iter().position(|&b| b == 0).unwrap_or(155);
        let prefix = std::str::from_utf8(&header[345..345 + prefix_end])
            .map_err(|_| ErpError::Validation("invalid UTF-8 tar entry prefix".into()))?;
        let raw_name = if prefix.is_empty() {
            short_name.to_string()
        } else {
            format!("{prefix}/{short_name}")
        };

        let size_raw = std::str::from_utf8(&header[124..136])
            .map_err(|_| ErpError::Validation("invalid tar size header".into()))?
            .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        let size = if size_raw.is_empty() {
            0usize
        } else {
            u64::from_str_radix(size_raw, 8).map_err(|e| {
                ErpError::Validation(format!("invalid octal tar size '{size_raw}': {e}"))
            })? as usize
        };

        if matches!(typeflag, b'1' | b'2') {
            return Err(ErpError::Validation(format!(
                "backup archive contains forbidden symlink or hardlink entry '{raw_name}'"
            )));
        }
        if !matches!(typeflag, b'0' | 0 | b'5') {
            return Err(ErpError::Validation(format!(
                "backup archive contains unsupported special entry '{raw_name}' (typeflag {typeflag})"
            )));
        }

        if pos.checked_add(size).is_none_or(|end| end > tar.len()) {
            return Err(ErpError::Validation(format!(
                "truncated tar entry '{raw_name}'"
            )));
        }
        let padded = size.div_ceil(512).saturating_mul(512);

        if typeflag == b'5' {
            // Directory entry — validate path safety (except bare "." / "./") and advance.
            if raw_name != "." && raw_name != "./" {
                let _ = validate_safe_tar_path(&raw_name)?;
            }
            pos = pos.saturating_add(padded);
            continue;
        }

        let clean_name = validate_safe_tar_path(&raw_name)?;
        if out.contains_key(&clean_name) {
            return Err(ErpError::Validation(format!(
                "duplicate tar entry '{clean_name}'"
            )));
        }
        let data = tar[pos..pos + size].to_vec();
        pos = pos.saturating_add(padded);
        out.insert(clean_name, data);
    }

    let sqlite_bytes = out.get("workspace.sqlite").ok_or_else(|| {
        ErpError::Validation(
            "backup archive is missing required 'workspace.sqlite' database file".into(),
        )
    })?;
    if sqlite_bytes.len() < 16 || &sqlite_bytes[..16] != b"SQLite format 3\0" {
        return Err(ErpError::Validation(
            "workspace.sqlite in backup archive is not a valid SQLite 3 database".into(),
        ));
    }

    // Verify SHA-256 checksums against `manifest.json` if present in the archive.
    if let Some(manifest_bytes) = out.get("manifest.json") {
        let manifest_val: serde_json::Value =
            serde_json::from_slice(manifest_bytes).map_err(|e| {
                ErpError::Validation(format!("corrupt manifest.json in backup archive: {e}"))
            })?;
        if let Some(files_map) = manifest_val
            .get("files_sha256")
            .and_then(|v| v.as_object())
        {
            for (rel, expected_val) in files_map {
                let expected = expected_val.as_str().ok_or_else(|| {
                    ErpError::Validation(format!("invalid SHA-256 entry for '{rel}' in manifest.json"))
                })?;
                let clean_rel = validate_safe_tar_path(rel)?;
                let data = out.get(&clean_rel).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "backup archive missing manifest entry '{clean_rel}'"
                    ))
                })?;
                let actual = sha256_hex(data);
                if actual != expected {
                    return Err(ErpError::Validation(format!(
                        "SHA-256 checksum mismatch for '{clean_rel}': expected {expected}, got {actual}"
                    )));
                }
            }
        }
    }

    Ok(out)
}

// =============================================================================
// Utilities
// =============================================================================

fn normalize_profile_for_workspace(ws: &BooksWorkspace, profile: &str) -> String {
    let trimmed = profile.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "auto" {
        ws.business_profile()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "smb_general".to_string())
    } else {
        trimmed
    }
}

fn sanitize_slug(s: &str) -> String {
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

fn csv_into_string(wtr: csv::Writer<Vec<u8>>) -> ErpResult<String> {
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("csv flush error: {e}")))?;
    String::from_utf8(bytes)
        .map_err(|e| ErpError::Storage(format!("csv utf8 error: {e}")))
}

fn parse_cpa_date(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(s, "%m/%d/%Y"))
        .or_else(|_| NaiveDate::parse_from_str(s, "%Y/%m/%d"))
        .ok()
}

fn parse_cpa_amount(raw: &str, row_no: usize, field: &str) -> ErpResult<Decimal> {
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
    use crate::vault::CreateCompanyRequest;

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

    #[test]
    fn accountant_zip_contains_all_11_verified_files_and_roundtrips_cpa_adjustments() {
        let tmp = TempDir::new().unwrap();
        let ws = BooksWorkspace::create_blank(
            tmp.path().join("farm-vault"),
            CreateCompanyRequest {
                company_code: "PCF".into(),
                legal_name: "Prairie Creek Farms LLC".into(),
                currency: Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: Some("42-5551234".into()),
                street: Some("412 County Rd 14".into()),
                city: Some("Ames".into()),
                state: Some("IA".into()),
                postal_code: Some("50010".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        let owner = ActionSignOff::owner_confirmed("derek");

        // 1. Opening balances: Checking $20,000 + Fixed Assets $50,000 = Opening Equity $70,000.
        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "2026-START".into(),
                date: nd(2026, 1, 1),
                memo: "2026 Opening Balances".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("20000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "1500".into(),
                        amount: dec("50000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("70000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 2. Customer invoice ($5,000 grain sale) + Cash payment collected in full.
        create_customer_invoice(
            &ws,
            CreateInvoiceRequest {
                invoice_id: "INV-GRAIN-1".into(),
                date: nd(2026, 3, 10),
                due_date: Some(nd(2026, 3, 25)),
                customer_id: "ADM".into(),
                customer_name: "ADM Grain Elevator".into(),
                shipment_id: None,
                estimate_id: None,
                revenue_account: Some("4000".into()),
                lines: vec![InvoiceLineInput {
                    part_id: "CORN-2026".into(),
                    description: "Yellow Dent Corn Load #1".into(),
                    quantity: dec("1000"),
                    unit_price: dec("5.00"),
                    is_service: false,
                }],
                tax_amount: Some(dec("0.00")),
                tax_note: "Ag commodity exempt".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        let pmt = record_customer_payment(
            &ws,
            RecordCustomerPaymentRequest {
                payment_id: "PMT-GRAIN-1".into(),
                invoice_id: "INV-GRAIN-1".into(),
                date: nd(2026, 3, 12),
                amount: dec("5000.00"),
                deposit_account: "1100".into(),
                reference: "ACH-ADM-01".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 3. Contractor vendor bill ($850 >= $600 1099 threshold!) paid by check from Checking 1100.
        record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "BILL-FENCE-1".into(),
                date: nd(2026, 3, 14),
                due_date: Some(nd(2026, 3, 28)),
                vendor_id: "V-BOB-FENCE".into(),
                vendor_name: "Bob's Fencing & Welding".into(),
                printed_reference: "BF-104".into(),
                receipt_id: None,
                offset_account: Some(small_biz_accounts::CONTRACTORS_EXPENSE.into()),
                description: "North pasture perimeter fence repair".into(),
                amount: dec("850.00"),
                attachment_id: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        let ap_pay = pay_vendor_bill(
            &ws,
            PayBillRequest {
                payment_id: "PAY-CHK-1042".into(),
                bill_id: "BILL-FENCE-1".into(),
                vendor_id: Some("V-BOB-FENCE".into()),
                date: nd(2026, 3, 15),
                amount: dec("850.00"),
                pay_from_account: "1100".into(),
                reference: "CHK-1042".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 4. Direct tagged fuel expense with enterprise DimensionTags (`corn_2026`).
        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner.require_confirmed(ws.company(), "test.fuel").unwrap();
        let fuel_je = engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-FUEL-1".into(),
                    company: ws.company().clone(),
                    posting_date: nd(2026, 3, 20),
                    document_date: nd(2026, 3, 20),
                    period: FiscalPeriod::from_date(nd(2026, 3, 20)),
                    reference: "CHK-1043".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(
                            accounts::FUEL_OIL_EXPENSE,
                            dec("400.00"),
                            Currency::USD,
                            "Dyed diesel fill",
                        )
                        .with_dimensions(
                            DimensionTags::new()
                                .with_enterprise("corn_2026")
                                .with_tax_line_hint("Schedule F Line 19 (Gasoline, Fuel & Oil)"),
                        ),
                        JournalLine::credit(
                            accounts::CASH,
                            dec("400.00"),
                            Currency::USD,
                            "Check 1043 fuel",
                        ),
                    ],
                    posted_by: "derek".into(),
                },
            )
            .unwrap();

        // 5. Import & match March bank statement so 09_bank_reconciliation.pdf reconciles to $0.00!
        let stmt = import_statement(
            &ws,
            ImportStatementRequest {
                account_code: "1100".into(),
                format: StatementFormat::JsonLines,
                source_label: "March 2026 Bank Statement".into(),
                sign_convention: None,
                statement_id: Some("STMT-2026-03".into()),
                period_start: Some(nd(2026, 3, 1)),
                period_end: Some(nd(2026, 3, 31)),
                opening_balance: Some(dec("20000.00")),
                closing_balance: Some(dec("23750.00")),
                raw_content: None,
                lines: vec![
                    RawStatementLine {
                        date: nd(2026, 3, 12),
                        external_id: Some("B1".into()),
                        description: "ADM Grain ACH Deposit".into(),
                        amount: dec("5000.00"),
                        pending: false,
                        replaces_pending_id: None,
                        removed: false,
                        check_number: None,
                    },
                    RawStatementLine {
                        date: nd(2026, 3, 15),
                        external_id: Some("B2".into()),
                        description: "Check 1042 Bob's Fencing".into(),
                        amount: dec("-850.00"),
                        pending: false,
                        replaces_pending_id: None,
                        removed: false,
                        check_number: Some("1042".into()),
                    },
                    RawStatementLine {
                        date: nd(2026, 3, 20),
                        external_id: Some("B3".into()),
                        description: "Check 1043 Co-op Fuel".into(),
                        amount: dec("-400.00"),
                        pending: false,
                        replaces_pending_id: None,
                        removed: false,
                        check_number: Some("1043".into()),
                    },
                ],
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        match_statement_line(
            &ws,
            MatchLineRequest {
                line_id: stmt.line_ids[0].clone(),
                journal_entry_id: pmt.journal.entry.id.clone(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        match_statement_line(
            &ws,
            MatchLineRequest {
                line_id: stmt.line_ids[1].clone(),
                journal_entry_id: ap_pay.journal.entry.id.clone(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        match_statement_line(
            &ws,
            MatchLineRequest {
                line_id: stmt.line_ids[2].clone(),
                journal_entry_id: fuel_je.entry.id.clone(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 6. Build the downloadable CPA `.zip` package!
        let artifact = build_accountant_zip_bytes(&ws, nd(2026, 1, 1), nd(2026, 3, 31), "ag_farm")
            .expect("build accountant zip");

        assert!(artifact.filename.ends_with(".zip"));
        assert_eq!(artifact.size_bytes, artifact.zip_bytes.len());
        assert_eq!(artifact.sha256, sha256_hex(&artifact.zip_bytes));
        assert_eq!(artifact.files.len(), 11);

        let mut archive = ZipArchive::new(Cursor::new(artifact.zip_bytes.as_slice())).unwrap();

        // Verify manifest.json SHA-256 matches EVERY file byte-for-byte!
        let manifest_bytes = read_zip_entry(&mut archive, "manifest.json");
        let manifest: AccountantZipManifest = serde_json::from_slice(&manifest_bytes).unwrap();
        assert_eq!(manifest.files_sha256.len(), 10);
        for (fname, expected_sha) in &manifest.files_sha256 {
            let content = read_zip_entry(&mut archive, fname);
            assert_eq!(
                &sha256_hex(&content),
                expected_sha,
                "manifest SHA-256 mismatch for {fname}"
            );
        }

        // Verify Cash-Basis P&L contains Schedule F tax_line_hints and Net Cash Income = 5000 - 850 - 400 = 3750.00!
        let cash_pl = String::from_utf8(read_zip_entry(&mut archive, "01_profit_and_loss_cash.csv")).unwrap();
        assert!(cash_pl.contains("section,account_code,account_name,tax_line_hint,signed_amount"));
        assert!(cash_pl.contains("Schedule F Line 19"));
        assert!(cash_pl.contains("3750.00"));

        // Verify Accrual P&L matches too!
        let accr_pl = String::from_utf8(read_zip_entry(&mut archive, "02_profit_and_loss_accrual.csv")).unwrap();
        assert!(accr_pl.contains("3750.00"));

        // Verify Balance Sheet includes Fixed Assets (50000), Checking (23750), Equity (70000), Net Income (3750), Balance Check 0.00!
        let bs = String::from_utf8(read_zip_entry(&mut archive, "03_balance_sheet.csv")).unwrap();
        assert!(bs.contains("50000.00"));
        assert!(bs.contains("23750.00"));
        assert_assets_equal_liabilities_and_equity(&bs);

        // Verify Trial Balance is balanced.
        let tb = String::from_utf8(read_zip_entry(&mut archive, "04_trial_balance.csv")).unwrap();
        assert!(tb.contains(",Trial Balance Totals,Summary,"), "{tb}");

        // Verify GL Detail includes Payee, CheckNumber (`1042`, `1043`), and Class_Enterprise (`corn_2026`)!
        let gl = String::from_utf8(read_zip_entry(&mut archive, "05_general_ledger_detail.csv")).unwrap();
        assert!(gl.contains("Date,EntryID,Account,AccountName,Payee,CheckNumber,Class_Enterprise,Debit,Credit,Memo"));
        assert!(gl.contains("Bob's Fencing & Welding"));
        assert!(gl.contains(",1042,"));
        assert!(gl.contains("corn_2026"));

        // On ag_farm, slot 06 carries IRS Schedule F (Form 1040) and omits Schedule C COGS rollforward.
        assert!(archive.by_name("06_cogs_inventory_rollforward.csv").is_err());
        let sf_csv = String::from_utf8(read_zip_entry(&mut archive, "06_schedule_f_form_1040.csv")).unwrap();
        assert!(sf_csv.contains("Schedule F Line 9"));
        assert!(sf_csv.contains("Schedule F Line 34"));

        // Verify 1099 Summary applies the $2,000 threshold for tax year 2026 ($850 -> filing_required=false).
        let f1099 = String::from_utf8(read_zip_entry(&mut archive, "07_1099_summary.csv")).unwrap();
        assert!(f1099.contains("Bob's Fencing & Welding"));
        assert!(f1099.contains("850.00,2000.00,false"));

        // Verify Fixed Assets CSV shows $50,000 cost basis.
        let fa = String::from_utf8(read_zip_entry(&mut archive, "08_fixed_assets_depreciation.csv")).unwrap();
        assert!(fa.contains("50000.00"));

        // Verify 09_bank_reconciliation.pdf is a valid PDF 1.7 document.
        let pdf_bytes = read_zip_entry(&mut archive, "09_bank_reconciliation.pdf");
        assert!(pdf_bytes.starts_with(b"%PDF-1.7"));

        // Verify 10_cpa_adjustments_template.csv header matches importer.
        let tmpl = String::from_utf8(read_zip_entry(&mut archive, "10_cpa_adjustments_template.csv")).unwrap();
        assert_eq!(tmpl.trim(), "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo,Period");

        // 7. Round-trip Delbert CPA's year-end adjusting depreciation entry!
        let delbert = ActionSignOff {
            confirmed: true,
            actor_id: Some("delbert.cpa".into()),
            display_name: Some("Delbert CPA".into()),
            role: Some("cpa".into()),
        };

        // Unbalanced CSV MUST be rejected atomically!
        let bad_csv = format!(
            "{tmpl}2026-03-31,AJE-BAD,6520,5000.00,0.00,corn_2026,MACRS Depreciation\n2026-03-31,AJE-BAD,1590,0.00,4000.00,corn_2026,Mismatch\n"
        );
        assert!(import_cpa_adjusting_entries_csv(&ws, &bad_csv, delbert.clone()).is_err());

        // Balanced CPA adjusting entry posts cleanly & is idempotent on re-import!
        let good_csv = format!(
            "{tmpl}2026-03-31,AJE-01,6520,5000.00,,corn_2026,Q1 MACRS Tractor Depreciation\n2026-03-31,AJE-01,1590,,5000.00,corn_2026,Accumulated Depreciation\n"
        );
        let imported =
            import_cpa_adjusting_entries_csv(&ws, &good_csv, delbert.clone()).expect("import CPA AJE");
        assert_eq!(imported.posted_count, 1);
        assert_eq!(imported.skipped_existing_count, 0);
        assert_eq!(imported.total_debits, dec("5000.00"));
        assert_eq!(imported.total_credits, dec("5000.00"));
        assert_eq!(imported.entry_ids, vec!["CPA-ADJ-AJE-01".to_string()]);

        // Re-importing the exact same CSV skips existing entry idempotently!
        let reimport = import_cpa_adjusting_entries_csv(&ws, &good_csv, delbert).unwrap();
        assert_eq!(reimport.posted_count, 0);
        assert_eq!(reimport.skipped_existing_count, 1);

        // Re-exporting the CPA package now reflects Contra-Asset 1590 (-5000.00) & NBV 45000.00!
        let artifact2 = build_accountant_zip_bytes(&ws, nd(2026, 1, 1), nd(2026, 3, 31), "ag_farm")
            .expect("rebuild accountant zip after CPA AJE");
        let mut archive2 = ZipArchive::new(Cursor::new(artifact2.zip_bytes.as_slice())).unwrap();
        let bs2 = String::from_utf8(read_zip_entry(&mut archive2, "03_balance_sheet.csv")).unwrap();
        assert!(bs2.contains("Contra-Asset,1590"));
        assert!(bs2.contains("-5000.00"));
        let fa2 = String::from_utf8(read_zip_entry(&mut archive2, "08_fixed_assets_depreciation.csv")).unwrap();
        assert!(fa2.contains("45000.00"));
        assert!(
            fa2.contains("form_4797_part"),
            "08_fixed_assets_depreciation.csv must include Form 4797 Part I/III columns"
        );

        // Baseline ZIP remains EXACTLY 11 files (T2!), while extended ZIP adds 4 standard schedules
        // (15 files for non-farm profiles) plus 4 farm schedules (19 files for `ag_farm`)!
        assert_eq!(artifact2.files.len(), 11);
        let ext_smb = build_accountant_zip_bytes_extended(
            &ws,
            nd(2026, 1, 1),
            nd(2026, 3, 31),
            "smb_general",
            true,
        )
        .expect("extended non-farm accountant zip");
        assert_eq!(ext_smb.files.len(), 15);
        let mut smb_archive = ZipArchive::new(Cursor::new(ext_smb.zip_bytes.as_slice())).unwrap();
        let smb_cogs = String::from_utf8(read_zip_entry(
            &mut smb_archive,
            "06_cogs_inventory_rollforward.csv",
        ))
        .unwrap();
        assert!(smb_cogs.contains("Form 1125-A Line 1"));
        let ext = build_accountant_zip_bytes_extended(
            &ws,
            nd(2026, 1, 1),
            nd(2026, 3, 31),
            "ag_farm",
            true,
        )
        .expect("extended ag_farm accountant zip");
        assert_eq!(ext.files.len(), 19);
        assert!(ext.files.iter().any(|f| f == "11_cash_to_accrual_bridge.csv"));
        assert!(ext.files.iter().any(|f| f == "12_form_4136_fuel_credit.csv"));
        assert!(ext.files.iter().any(|f| f == "13_form_943_payroll_summary.csv"));
        assert!(ext.files.iter().any(|f| f == "14_loan_loc_interest_schedule.csv"));
        assert!(ext.files.iter().any(|f| f == "15_grain_tickets_and_contracts.csv"));
        assert!(ext.files.iter().any(|f| f == "16_patronage_1099_patr.csv"));
        assert!(ext.files.iter().any(|f| f == "17_ccc_loans_and_mlg.csv"));
        assert!(ext.files.iter().any(|f| f == "18_form_4835_crop_share.csv"));

        // Cash-basis P&L CSV driven directly from reports::compute_cash_basis_income_statement!
        let cash_csv =
            String::from_utf8(read_zip_entry(&mut archive2, "01_profit_and_loss_cash.csv")).unwrap();
        let canonical_cash =
            crate::reports::compute_cash_basis_income_statement(&ws, nd(2026, 1, 1), nd(2026, 3, 31))
                .unwrap();
        assert!(
            cash_csv.contains(&fmt_money_2(canonical_cash.net_income)),
            "01_profit_and_loss_cash.csv must match canonical compute_cash_basis_income_statement net income"
        );

        // Atomic Period-13 CPA adjusting entry import: bad 2nd entry MUST roll back 1st entry (zero partial commit!).
        let partial_bad_csv = format!(
            "{tmpl}2026-12-31,P13-GOOD,6520,100.00,,corn_2026,Good entry\n\
             2026-12-31,P13-GOOD,1590,,100.00,corn_2026,Good credit\n\
             2026-12-31,P13-BAD,6520,250.00,,corn_2026,Unbalanced entry\n\
             2026-12-31,P13-BAD,1590,,200.00,corn_2026,Mismatch\n"
        );
        assert!(
            import_cpa_adjusting_entries_csv_with_options(
                &ws,
                &partial_bad_csv,
                true,
                ActionSignOff {
                    confirmed: true,
                    actor_id: Some("delbert".into()),
                    display_name: Some("Delbert CPA".into()),
                    role: Some("Accountant".into()),
                }
            )
            .is_err()
        );
        assert!(
            crate::accounts::find_existing_journal(&ws, "CPA-ADJ-P13-GOOD")
                .unwrap()
                .is_none(),
            "Atomic CPA import MUST leave zero partial journals when a later entry fails validation"
        );

        // Valid Period-13 import posts with period == 13!
        let p13_csv = format!(
            "{tmpl}2026-12-31,P13-YE,6520,125.00,,corn_2026,Year-end audit depr\n\
             2026-12-31,P13-YE,1590,,125.00,corn_2026,Accumulated depr\n"
        );
        let p13_res = import_cpa_adjusting_entries_csv_with_options(
            &ws,
            &p13_csv,
            true,
            ActionSignOff {
                confirmed: true,
                actor_id: Some("delbert".into()),
                display_name: Some("Delbert CPA".into()),
                role: Some("Accountant".into()),
            },
        )
        .unwrap();
        assert_eq!(p13_res.posted_count, 1);
        let p13_je = crate::accounts::find_existing_journal(&ws, "CPA-ADJ-P13-YE")
            .unwrap()
            .unwrap();
        assert_eq!(p13_je.entry.period.period, 13);
    }

    #[test]
    fn iris_1099_branding_fails_closed_without_ein_and_includes_payer_address() {
        let dir = tempfile::tempdir().unwrap();
        let ws = BooksWorkspace::create_blank(
            dir.path().join("iris-ein-check"),
            crate::vault::CreateCompanyRequest {
                legal_name: "Cedar Ridge Orchard LLC".into(),
                company_code: "CRO1".into(),
                currency: bomcad_erp_core::Currency::USD,
                fiscal_year_start_month: 1,
                linked_cad_project: None,
                tax_id: None,
                street: Some("1840 Peninsula Orchard Rd".into()),
                city: Some("Traverse City".into()),
                state: Some("MI".into()),
                postal_code: Some("49686".into()),
                country_iso2: "US".into(),
            },
        )
        .unwrap();

        // Fail closed when Payer EIN is blank!
        let err = build_1099_iris_export_with_branding(&ws, 2026, false).unwrap_err();
        assert!(
            err.to_string().contains("PAYER_EIN_MISSING"),
            "unexpected error: {err}"
        );

        // Preview mode succeeds even when EIN is blank.
        let preview = build_1099_iris_export_with_branding(&ws, 2026, true).unwrap();
        assert_eq!(preview.payer_address_line1, "1840 Peninsula Orchard Rd");
        assert_eq!(preview.payer_city, "Traverse City");
        assert_eq!(preview.payer_state, "MI");
        assert_eq!(preview.payer_postal_code, "49686");

        // Saving EIN via company branding unblocks full export with address columns!
        crate::accounts::update_company_branding(
            &ws,
            crate::accounts::UpdateCompanyBrandingRequest {
                legal_name: Some("Cedar Ridge Orchard LLC".into()),
                street: Some("1840 Peninsula Orchard Rd".into()),
                city: Some("Traverse City".into()),
                state: Some("MI".into()),
                postal_code: Some("49686".into()),
                country_iso2: Some("US".into()),
                phone: None,
                email: None,
                website: None,
                tax_id: Some("38-4455667".into()),
                remit_to_note: None,
                logo_png_base64: None,
                show_barcode: None,
                sign_off: ActionSignOff::owner_confirmed("jerry"),
            },
        )
        .unwrap();

        let exported = build_1099_iris_export_with_branding(&ws, 2026, false).unwrap();
        assert_eq!(exported.payer_tin, "38-4455667");
        assert!(exported.csv_content.contains("PayerAddressLine1,PayerCity,PayerState,PayerPostalCode"));
        assert!(exported.xml_content.contains("<PayerTIN>38-4455667</PayerTIN>"));
        assert!(exported.xml_content.contains("<AddressLine1Txt>1840 Peninsula Orchard Rd</AddressLine1Txt>"));
    }

    #[test]
    fn ag_farm_schedule_f_ssot_tie_out_1099_vet_form_4797_loc_and_zero_neg_zero() {
        use std::sync::Arc;
        use bomcad_erp_core::{CompanyCode, Currency};
        use bomcad_master::MasterStore;
        use bomcad_platform_db::TenantDb;
        use crate::tax_payroll::{RecordFuelPurchaseRequest, record_fuel_purchase};
        use zip::ZipArchive;

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("SSOT-FARM");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        let owner = ActionSignOff::owner_confirmed("farmer");
        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner.require_confirmed(&company, "test.ssot").unwrap();

        // Opening bank + term loans + equity
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "OPEN-SSOT".into(),
                    company: company.clone(),
                    posting_date: nd(2026, 1, 1),
                    document_date: nd(2026, 1, 1),
                    period: FiscalPeriod::from_date(nd(2026, 1, 1)),
                    reference: "OPEN:SSOT".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("100000.00"), Currency::USD, "Checking"),
                        JournalLine::debit("1500", dec("150000.00"), Currency::USD, "Equipment"),
                        JournalLine::credit("2520", dec("50000.00"), Currency::USD, "Machinery loan"),
                        JournalLine::credit("3000", dec("200000.00"), Currency::USD, "Owner capital"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // Grain sales (4120 = $50,000 -> Schedule F Line 2) + Form 4797 sales (4900=$8,000, 4910=$4,000, 4920=$2,000 -> EXCLUDED from Schedule F!)
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-FARM-REV".into(),
                    company: company.clone(),
                    posting_date: nd(2026, 4, 15),
                    document_date: nd(2026, 4, 15),
                    period: FiscalPeriod::from_date(nd(2026, 4, 15)),
                    reference: "DEP-01".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("64000.00"), Currency::USD, "Deposits"),
                        JournalLine::credit("4120", dec("50000.00"), Currency::USD, "Corn sale"),
                        JournalLine::credit("4900", dec("8000.00"), Currency::USD, "Breeding cows"),
                        JournalLine::credit("4910", dec("4000.00"), Currency::USD, "Sec 1231 gain"),
                        JournalLine::credit("4920", dec("2000.00"), Currency::USD, "Sec 1245 recapture"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // Schedule F SSOT lines: 6200 Insurance (Line 20), 6210 Mortgage Interest (Line 21a),
        // 6300 Utilities (Line 30), 6310 Vet (Line 31 + 1099-eligible!).
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-FARM-EXP".into(),
                    company: company.clone(),
                    posting_date: nd(2026, 5, 10),
                    document_date: nd(2026, 5, 10),
                    period: FiscalPeriod::from_date(nd(2026, 5, 10)),
                    reference: "CHK-2001".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6200", dec("2000.00"), Currency::USD, "Crop insurance"),
                        JournalLine::debit("6210", dec("3000.00"), Currency::USD, "Mortgage interest"),
                        JournalLine::debit("6300", dec("1000.00"), Currency::USD, "Barn electric"),
                        JournalLine::debit("6310", dec("1500.00"), Currency::USD, "Herd vaccinations")
                            .with_dimensions(
                                DimensionTags::new().with_custom("payee", "Prairie Vet Clinic"),
                            ),
                        JournalLine::credit("1100", dec("7500.00"), Currency::USD, "Checking"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // Expense paid via 2510 Operating LOC ($5,000) -> MUST count on Cash P&L and classify as current on BS!
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-LOC-EXP".into(),
                    company: company.clone(),
                    posting_date: nd(2026, 6, 1),
                    document_date: nd(2026, 6, 1),
                    period: FiscalPeriod::from_date(nd(2026, 6, 1)),
                    reference: "LOC-DRAW-1".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6260", dec("5000.00"), Currency::USD, "Soybean seed"),
                        JournalLine::credit("2510", dec("5000.00"), Currency::USD, "Operating LOC"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // Off-highway diesel fuel purchase for Form 4136 canonical label parity check.
        record_fuel_purchase(
            &ws,
            RecordFuelPurchaseRequest {
                purchase_id: "FUEL-SSOT-1".into(),
                date: nd(2026, 6, 15),
                vendor_name: "Heartland Co-op".into(),
                fuel_kind: FuelKind::UndyedOffRoadDiesel,
                gallons: dec("500.000"),
                total_cost: dec("1750.00"),
                farming_use: true,
                post_to_ledger: true,
                paid_from_account: "1100".into(),
                linked_journal_id: None,
                enterprise_tag: Some("CORN".into()),
                notes: "Clear off-road diesel".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        let ext = build_accountant_zip_bytes_extended(
            &ws,
            nd(2026, 1, 1),
            nd(2026, 12, 31),
            "ag_farm",
            true,
        )
        .expect("build extended ag_farm CPA zip");
        assert_eq!(ext.files.len(), 19);

        let mut archive = ZipArchive::new(Cursor::new(ext.zip_bytes.as_slice())).unwrap();

        // Verify ZERO "-0.00" / "-$0.00" across EVERY CSV file in the entire ZIP!
        for fname in &ext.files {
            if fname.ends_with(".csv") {
                let text = String::from_utf8(read_zip_entry(&mut archive, fname)).unwrap();
                assert!(
                    !text.contains("-0.00") && !text.contains("-$0.00"),
                    "CSV {fname} must never contain -0.00: {text}"
                );
            }
        }

        // Verify Cash & Accrual P&L SSOT Schedule F hints + Form 4797 SE-tax separation + Operating LOC inclusion!
        for pl_name in ["01_profit_and_loss_cash.csv", "02_profit_and_loss_accrual.csv"] {
            let pl = String::from_utf8(read_zip_entry(&mut archive, pl_name)).unwrap();
            assert!(pl.contains("6200,Farm & Crop Insurance,Schedule F Line 20,-2000.00"), "{pl_name}: {pl}");
            assert!(pl.contains("6210,Interest — Farm Mortgage,Schedule F Line 21a,-3000.00"), "{pl_name}: {pl}");
            assert!(pl.contains("6300,Farm Utilities,Schedule F Line 30,-1000.00"), "{pl_name}: {pl}");
            assert!(pl.contains("6310,\"Veterinary, Breeding & Medicine\",Schedule F Line 31,-1500.00"), "{pl_name}: {pl}");
            assert!(pl.contains("6260,Seeds & Plants,Schedule F Line 26,-5000.00"), "{pl_name}: {pl}");
            // Schedule F Net Farm Profit = 50,000 - (2,000 + 3,000 + 1,000 + 1,500 + 5,000 + 1,750) = 35,750.00 (excludes 4900/4910/4920!)
            assert!(
                pl.contains("Total,,Total Revenue,,50000.00"),
                "{pl_name}: {pl}"
            );
            assert!(pl.contains("Net Income,,"), "{pl_name}: {pl}");
            assert!(pl.contains(",35750.00"), "{pl_name}: {pl}");
            // Form 4797 below the line = 8,000 + 4,000 + 2,000 = 14,000.00; Total Comprehensive = 49,750.00!
            assert!(pl.contains("Form 4797 Asset & Breeding Livestock Dispositions (Not Subject to Self-Employment Tax)"), "{pl_name}: {pl}");
            assert!(pl.contains("Total,,Total Form 4797 Dispositions (Not Subject to Self-Employment Tax),Form 4797,14000.00"), "{pl_name}: {pl}");
            assert!(
                pl.contains("Summary,,Total Comprehensive Net Income,,49750.00"),
                "{pl_name}: {pl}"
            );
        }

        // Verify 03_balance_sheet.csv classifies 2510 Operating LOC as current and 2520 Term Loan as long_term!
        let bs_csv = String::from_utf8(read_zip_entry(&mut archive, "03_balance_sheet.csv")).unwrap();
        assert!(bs_csv.contains("Liability,2510,Farm Credit Operating LOC,Liability,5000.00,current"), "{bs_csv}");
        assert!(bs_csv.contains("Liability,2520,Combine & Machinery Term Loan,Liability,50000.00,long_term"), "{bs_csv}");

        // Verify 07_1099_summary.csv includes 6310 Vet ("Prairie Vet Clinic") with the 2026 $2,000 threshold.
        let f1099_csv = String::from_utf8(read_zip_entry(&mut archive, "07_1099_summary.csv")).unwrap();
        assert!(f1099_csv.contains("Prairie Vet Clinic"), "{f1099_csv}");
        assert!(f1099_csv.contains("1500.00,2000.00,false"), "{f1099_csv}");

        // Verify 12_form_4136_fuel_credit.csv emits identical canonical fuel_kind labels on purchase & summary rows!
        let fuel_csv =
            String::from_utf8(read_zip_entry(&mut archive, "12_form_4136_fuel_credit.csv"))
                .unwrap();
        assert!(
            fuel_csv.contains(
                "purchase,2026-06-15,FUEL-SSOT-1,Heartland Co-op,Undyed Off-Highway Diesel"
            ),
            "{fuel_csv}"
        );
        assert!(fuel_csv.contains("summary,2026-12-31,,Undyed Off-Highway Diesel (Form 4136 Creditable),Undyed Off-Highway Diesel"), "{fuel_csv}");
        assert!(!fuel_csv.contains("undyed_off_road_diesel"), "{fuel_csv}");
        assert!(!fuel_csv.contains("UndyedOffRoadDiesel"), "{fuel_csv}");
    }

    #[test]
    fn ag_farm_2025_cpa_zip_enforces_tax_year_cutoffs_includes_schedule_f_and_threshold_by_year() {
        use std::sync::Arc;
        use bomcad_erp_core::{CompanyCode, Currency};
        use bomcad_master::MasterStore;
        use bomcad_platform_db::TenantDb;
        use crate::ag_domain::{
            GrainBinDepositRequest, GrainContractKind, RecordGrainScaleTicketRequest,
            UpsertGrainContractRequest, record_grain_bin_deposit, record_grain_scale_ticket,
            upsert_grain_contract,
        };
        use crate::assets_loans::{
            PaymentFrequency, RecordLoanPaymentRequest, RegisterLoanRequest, record_loan_payment,
            register_loan,
        };
        use crate::tax_payroll::{
            PayrollLineV2Input, PayrollRegisterImportV2Request, import_payroll_register_v2,
        };

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("CUTOFF-FARM");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();

        let owner = ActionSignOff::owner_confirmed("jerry");
        let engine = build_finance_engine(&ws).unwrap();
        let actor = owner.require_confirmed(&company, "test.cutoff").unwrap();

        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "OPEN-2025".into(),
                    company: company.clone(),
                    posting_date: nd(2025, 1, 1),
                    document_date: nd(2025, 1, 1),
                    period: FiscalPeriod::from_date(nd(2025, 1, 1)),
                    reference: "OPEN:2025".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("200000.00"), Currency::USD, "Checking"),
                        JournalLine::credit("3000", dec("200000.00"), Currency::USD, "Equity"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        // 1. Loans: 2025 term loan with 2025 and 2026 payments, plus a 2026 loan ($67,031.75).
        register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOAN-2025".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "Heartland Ag Bank".into(),
                liability_account: Some("2520".into()),
                original_principal: dec("50000.00"),
                credit_limit: None,
                apr_percent: dec("6.00"),
                origination_date: nd(2025, 2, 1),
                maturity_date: nd(2030, 2, 1),
                payment_frequency: PaymentFrequency::Annual,
                term_periods: Some(5),
                proceeds_account: Some("1500".into()),
                enterprise_tag: None,
                is_mortgage: None,
                notes: "2025 planter loan".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        record_loan_payment(
            &ws,
            RecordLoanPaymentRequest {
                payment_id: "LP-2025-1".into(),
                loan_id: "LOAN-2025".into(),
                date: nd(2025, 12, 15),
                total_payment: Some(dec("12500.00")),
                principal_amount: Some(dec("10000.00")),
                interest_amount: Some(dec("2500.00")),
                use_actual_365_interest: false,
                pay_from_account: "1100".into(),
                memo: "2025 annual payment".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        record_loan_payment(
            &ws,
            RecordLoanPaymentRequest {
                payment_id: "LP-2026-1".into(),
                loan_id: "LOAN-2025".into(),
                date: nd(2026, 3, 10),
                total_payment: Some(dec("6200.00")),
                principal_amount: Some(dec("5000.00")),
                interest_amount: Some(dec("1200.00")),
                use_actual_365_interest: false,
                pay_from_account: "1100".into(),
                memo: "2026 payment".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        register_loan(
            &ws,
            RegisterLoanRequest {
                loan_id: "LOAN-2026-NEW".into(),
                loan_kind: LoanKind::TermLoan,
                lender_name: "Prairie Credit".into(),
                liability_account: Some("2520".into()),
                original_principal: dec("67031.75"),
                credit_limit: None,
                apr_percent: dec("6.50"),
                origination_date: nd(2026, 2, 15),
                maturity_date: nd(2031, 2, 15),
                payment_frequency: PaymentFrequency::Annual,
                term_periods: Some(5),
                proceeds_account: Some("1500".into()),
                enterprise_tag: None,
                is_mortgage: None,
                notes: "2026 tractor loan".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 2. Grain bins, contracts, and tickets spanning 2025 and 2026.
        record_grain_bin_deposit(
            &ws,
            GrainBinDepositRequest {
                deposit_id: "DEP-2025-B1".into(),
                date: nd(2025, 10, 20),
                bin_id: "BIN-1".into(),
                commodity: "corn".into(),
                crop_year: 2025,
                gross_bushels: dec("20000"),
                moisture_pct: Some(dec("15.5")),
                shrink_bushels: dec("0"),
                net_bushels: Some(dec("20000")),
                field_tract: None,
                enterprise_tag: Some("CORN-2025".into()),
                notes: "2025 harvest".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        record_grain_bin_deposit(
            &ws,
            GrainBinDepositRequest {
                deposit_id: "DEP-2026-B2".into(),
                date: nd(2026, 10, 25),
                bin_id: "BIN-2".into(),
                commodity: "corn".into(),
                crop_year: 2026,
                gross_bushels: dec("18000"),
                moisture_pct: Some(dec("16.0")),
                shrink_bushels: dec("0"),
                net_bushels: Some(dec("18000")),
                field_tract: None,
                enterprise_tag: Some("CORN-2026".into()),
                notes: "2026 harvest".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        upsert_grain_contract(
            &ws,
            UpsertGrainContractRequest {
                contract_id: "CTR-2025-01".into(),
                buyer_name: "Heartland Elevator".into(),
                commodity: "corn".into(),
                crop_year: 2025,
                contract_kind: GrainContractKind::CashForward,
                contracted_bushels: dec("10000"),
                futures_price: None,
                basis: None,
                cash_price: Some(dec("4.50")),
                delivery_start: nd(2025, 11, 1),
                delivery_end: nd(2026, 3, 31),
                deferred_payment_date: None,
                enterprise_tag: Some("CORN-2025".into()),
                notes: "2025 crop contract".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        upsert_grain_contract(
            &ws,
            UpsertGrainContractRequest {
                contract_id: "CTR-2026-01".into(),
                buyer_name: "Heartland Elevator".into(),
                commodity: "corn".into(),
                crop_year: 2026,
                contract_kind: GrainContractKind::CashForward,
                contracted_bushels: dec("12000"),
                futures_price: None,
                basis: None,
                cash_price: Some(dec("4.75")),
                delivery_start: nd(2026, 11, 1),
                delivery_end: nd(2026, 12, 31),
                deferred_payment_date: None,
                enterprise_tag: Some("CORN-2026".into()),
                notes: "2026 crop contract".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        record_grain_scale_ticket(
            &ws,
            RecordGrainScaleTicketRequest {
                ticket_id: "TKT-2025-01".into(),
                date: nd(2025, 11, 15),
                elevator_customer_id: "C-ELEV".into(),
                elevator_name: "Heartland Elevator".into(),
                commodity: "corn".into(),
                crop_year: 2025,
                bin_id: Some("BIN-1".into()),
                contract_id: Some("CTR-2025-01".into()),
                gross_bushels: dec("5000"),
                moisture_pct: Some(dec("15.0")),
                shrink_bushels: dec("0"),
                net_bushels: Some(dec("5000")),
                price_per_bushel: dec("4.50"),
                drying_charge: Decimal::ZERO,
                storage_charge: Decimal::ZERO,
                checkoff_assessment: Decimal::ZERO,
                hauling_deduction: Decimal::ZERO,
                other_deductions: Decimal::ZERO,
                deferred_payment_date: None,
                deposit_account: "1100".into(),
                revenue_account: Some("4120".into()),
                deduction_expense_account: None,
                enterprise_tag: Some("CORN-2025".into()),
                field_tract: None,
                notes: "2025 delivery".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        record_grain_scale_ticket(
            &ws,
            RecordGrainScaleTicketRequest {
                ticket_id: "TKT-2026-01".into(),
                date: nd(2026, 2, 10),
                elevator_customer_id: "C-ELEV".into(),
                elevator_name: "Heartland Elevator".into(),
                commodity: "corn".into(),
                crop_year: 2025,
                bin_id: Some("BIN-1".into()),
                contract_id: Some("CTR-2025-01".into()),
                gross_bushels: dec("5000"),
                moisture_pct: Some(dec("15.0")),
                shrink_bushels: dec("0"),
                net_bushels: Some(dec("5000")),
                price_per_bushel: dec("4.50"),
                drying_charge: Decimal::ZERO,
                storage_charge: Decimal::ZERO,
                checkoff_assessment: Decimal::ZERO,
                hauling_deduction: Decimal::ZERO,
                other_deductions: Decimal::ZERO,
                deferred_payment_date: None,
                deposit_account: "1100".into(),
                revenue_account: Some("4120".into()),
                deduction_expense_account: None,
                enterprise_tag: Some("CORN-2025".into()),
                field_tract: None,
                notes: "2026 delivery of 2025 stored corn".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 3. Payroll batches in 2025 and 2026.
        import_payroll_register_v2(
            &ws,
            PayrollRegisterImportV2Request {
                batch_id: "PR-2025-01".into(),
                provider_name: "Gusto".into(),
                pay_period_start: nd(2025, 10, 1),
                pay_period_end: nd(2025, 10, 15),
                posting_date: nd(2025, 10, 15),
                bank_account: "1100".into(),
                lines: vec![PayrollLineV2Input {
                    cost_center: "FARM".into(),
                    gross_wages: dec("4000.00"),
                    employer_taxes: dec("306.00"),
                    employee_withholdings: dec("600.00"),
                    net_pay: dec("3400.00"),
                    is_h2a_exempt: false,
                    h2a_exempt_wages: None,
                    enterprise_tag: Some("CORN-2025".into()),
                }],
                tax_remittance_date: None,
                payroll_form: "943".into(),
                is_agricultural_form_943: true,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        import_payroll_register_v2(
            &ws,
            PayrollRegisterImportV2Request {
                batch_id: "PR-2026-01".into(),
                provider_name: "Gusto".into(),
                pay_period_start: nd(2026, 3, 1),
                pay_period_end: nd(2026, 3, 15),
                posting_date: nd(2026, 3, 15),
                bank_account: "1100".into(),
                lines: vec![PayrollLineV2Input {
                    cost_center: "FARM".into(),
                    gross_wages: dec("4500.00"),
                    employer_taxes: dec("344.25"),
                    employee_withholdings: dec("700.00"),
                    net_pay: dec("3800.00"),
                    is_h2a_exempt: false,
                    h2a_exempt_wages: None,
                    enterprise_tag: Some("CORN-2026".into()),
                }],
                tax_remittance_date: None,
                payroll_form: "943".into(),
                is_agricultural_form_943: true,
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 4. Direct $1,200 vet payment in 2025 and $1,200 vet payment in 2026 to verify 1099 threshold switch.
        for (id, dt) in [("JE-VET-2025", nd(2025, 7, 1)), ("JE-VET-2026", nd(2026, 7, 1))] {
            engine
                .post_journal(
                    ws.store(),
                    &actor,
                    JournalEntry {
                        id: id.into(),
                        company: company.clone(),
                        posting_date: dt,
                        document_date: dt,
                        period: FiscalPeriod::from_date(dt),
                        reference: id.into(),
                        source_event_id: None,
                        reverses_entry_id: None,
                        lines: vec![
                            JournalLine::debit("6310", dec("1200.00"), Currency::USD, "Vet work")
                                .with_dimensions(
                                    DimensionTags::new().with_custom("payee", "Platte Vet Clinic"),
                                ),
                            JournalLine::credit("1100", dec("1200.00"), Currency::USD, "Checking"),
                        ],
                        posted_by: actor.id.clone(),
                    },
                )
                .unwrap();
        }

        // Export 2025 CPA ZIP on ag_farm.
        let zip_2025 = build_accountant_zip_bytes_extended(
            &ws,
            nd(2025, 1, 1),
            nd(2025, 12, 31),
            "ag_farm",
            true,
        )
        .expect("build 2025 ag_farm CPA zip");
        let mut arc_2025 = ZipArchive::new(Cursor::new(zip_2025.zip_bytes.as_slice())).unwrap();

        // Dedicated Schedule F file present; Schedule C COGS rollforward omitted.
        assert!(arc_2025.by_name("06_cogs_inventory_rollforward.csv").is_err());
        let sf_2025 = String::from_utf8(read_zip_entry(
            &mut arc_2025,
            "06_schedule_f_form_1040.csv",
        ))
        .unwrap();
        assert!(sf_2025.contains("Schedule F Line 9"));
        assert!(sf_2025.contains("22500.00"), "2025 corn sale in Schedule F: {sf_2025}");

        // 14_loan_loc_interest_schedule.csv excludes LOAN-2026-NEW and keeps LOAN-2025 ending balance at 40,000.00.
        let loan_2025 = String::from_utf8(read_zip_entry(
            &mut arc_2025,
            "14_loan_loc_interest_schedule.csv",
        ))
        .unwrap();
        assert!(loan_2025.contains("LOAN-2025"), "{loan_2025}");
        assert!(!loan_2025.contains("LOAN-2026-NEW"), "{loan_2025}");
        assert!(!loan_2025.contains("67031.75"), "{loan_2025}");
        assert!(
            loan_2025.contains("10000.00,2500.00,40000.00,active"),
            "2025 loan schedule must tie to 2025-12-31 principal $40,000.00: {loan_2025}"
        );

        // 15_grain_tickets_and_contracts.csv excludes 2026 ticket/contract/bin and keeps BIN-1 at 15,000 bu on hand.
        let grain_2025 = String::from_utf8(read_zip_entry(
            &mut arc_2025,
            "15_grain_tickets_and_contracts.csv",
        ))
        .unwrap();
        assert!(grain_2025.contains("TKT-2025-01"), "{grain_2025}");
        assert!(!grain_2025.contains("TKT-2026-01"), "{grain_2025}");
        assert!(grain_2025.contains("CTR-2025-01"), "{grain_2025}");
        assert!(!grain_2025.contains("CTR-2026-01"), "{grain_2025}");
        assert!(grain_2025.contains("BIN-1"), "{grain_2025}");
        assert!(!grain_2025.contains("BIN-2"), "{grain_2025}");
        assert!(grain_2025.contains(",20000,5000,15000,"), "{grain_2025}");

        // 13_form_943_payroll_summary.csv includes only PR-2025-01 and excludes PR-2026-01.
        let pr_2025 = String::from_utf8(read_zip_entry(
            &mut arc_2025,
            "13_form_943_payroll_summary.csv",
        ))
        .unwrap();
        assert!(pr_2025.contains("PR-2025-01"), "{pr_2025}");
        assert!(!pr_2025.contains("PR-2026-01"), "{pr_2025}");

        // 07_1099_summary.csv uses $600 threshold in 2025 ($1,200 -> true) and $2,000 in 2026 ($1,200 -> false).
        let f1099_2025 = String::from_utf8(read_zip_entry(&mut arc_2025, "07_1099_summary.csv")).unwrap();
        assert!(f1099_2025.contains("1200.00,600.00,true"), "{f1099_2025}");

        let zip_2026 = build_accountant_zip_bytes(
            &ws,
            nd(2026, 1, 1),
            nd(2026, 12, 31),
            "ag_farm",
        )
        .expect("build 2026 ag_farm CPA zip");
        let mut arc_2026 = ZipArchive::new(Cursor::new(zip_2026.zip_bytes.as_slice())).unwrap();
        let f1099_2026 = String::from_utf8(read_zip_entry(&mut arc_2026, "07_1099_summary.csv")).unwrap();
        assert!(f1099_2026.contains("1200.00,2000.00,false"), "{f1099_2026}");
        assert!(f1099_2026.contains("1099-MISC Box 6"), "{f1099_2026}");
    }

    #[test]
    fn cpa_1099_summary_csv_deduplicates_tracked_vendors_paid_by_check_and_receipt() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_master::{BusinessProfile, MasterStore};
        use bomcad_platform_db::TenantDb;
        use crate::assets_loans::{
            Form1099Type, UpsertVendorTaxProfileRequest, VendorEntityType,
            upsert_vendor_tax_profile,
        };
        use crate::checks::{CheckSplitLine, WriteCheckRequest, write_check};
        use crate::receipts::{
            ApproveReceiptRequest, IngestReceiptRequest, ReceiptSplitLine, approve_receipt,
            ingest_receipt,
        };

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("DEDUP1099");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        let owner = ActionSignOff::owner_confirmed("jerry");

        crate::accounts::record_opening_balances(
            &ws,
            crate::accounts::OpeningBalanceRequest {
                entry_id: "OPEN-DEDUP".into(),
                date: nd(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    crate::accounts::OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("80000.00"),
                        side: Some("debit".into()),
                    },
                    crate::accounts::OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("80000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-NOVAK".into(),
                legal_name: "Merle Novak".into(),
                tin_or_ein: "123-45-6789".into(),
                entity_type: VendorEntityType::Individual,
                track_1099: true,
                form_1099_type: Form1099Type::MiscRent,
                is_attorney_or_medical: false,
                address: Some("RR 2, Wahoo, NE 68066".into()),
                w9_on_file: true,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-VET-1".into(),
                legal_name: "Platte Veterinary Clinic".into(),
                tin_or_ein: "47-9876543".into(),
                entity_type: VendorEntityType::CCorp,
                track_1099: true,
                form_1099_type: Form1099Type::MiscMedical,
                is_attorney_or_medical: true,
                address: None,
                w9_on_file: true,
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        write_check(
            &ws,
            WriteCheckRequest {
                check_id: Some("CHK-NOVAK-1".into()),
                check_number: Some("2001".into()),
                bank_account_code: "1100".into(),
                date: nd(2026, 3, 15),
                payee_vendor_id: Some("V-NOVAK".into()),
                payee_name: "Merle Novak".into(),
                memo: "Spring farmland rent".into(),
                lines: vec![CheckSplitLine {
                    account_code: "6245".into(),
                    amount: dec("12000.00"),
                    memo: "Farmland cash rent".into(),
                    dimensions: None,
                }],
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        let vet_rcpt = ingest_receipt(
            &ws,
            IngestReceiptRequest {
                filename: "vet-visit.txt".into(),
                mime_type: "text/plain".into(),
                content_base64: None,
                raw_text: Some(
                    "Platte Veterinary Clinic\nDate: 2026-06-10\nHerd health\nTOTAL DUE: $2,350.00"
                        .into(),
                ),
                search_statement_account: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        approve_receipt(
            &ws,
            ApproveReceiptRequest {
                receipt_id: vet_rcpt.receipt_id,
                date: nd(2026, 6, 10),
                vendor: "Platte Veterinary Clinic".into(),
                paid_from_account: "1100".into(),
                attach_only_to_journal_id: None,
                link_statement_line_id: None,
                splits: vec![ReceiptSplitLine {
                    category_account: "6310".into(),
                    amount: dec("2350.00"),
                    job_or_wbs: None,
                    memo: "Herd vaccinations".into(),
                }],
                sign_off: owner,
            },
        )
        .unwrap();

        let zip =
            build_accountant_zip_bytes(&ws, nd(2026, 1, 1), nd(2026, 12, 31), "ag_farm").unwrap();
        let mut arc = ZipArchive::new(Cursor::new(zip.zip_bytes.as_slice())).unwrap();
        let csv = String::from_utf8(read_zip_entry(&mut arc, "07_1099_summary.csv")).unwrap();

        assert_eq!(csv.matches("Merle Novak").count(), 1, "{csv}");
        assert_eq!(csv.matches("Platte Veterinary Clinic").count(), 1, "{csv}");
        assert!(!csv.contains("DIRECT-merle-novak"), "{csv}");
        assert!(!csv.contains("DIRECT-platte-veterinary-clinic"), "{csv}");
        assert!(csv.contains("1099-MISC Box 6,2350.00,2000.00,true"), "{csv}");
        assert!(csv.contains("1099-MISC (Box 1 Rent),12000.00,2000.00,true"), "{csv}");
    }

    #[test]
    fn iris_1099_branding_routes_medical_to_box6_and_checks_accept_signed_negative_splits() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_master::{BusinessProfile, MasterStore};
        use bomcad_platform_db::TenantDb;
        use crate::assets_loans::{
            Form1099Type, PaymentChannel, RecordVendorPaymentRequest, UpsertVendorTaxProfileRequest,
            VendorEntityType, record_vendor_1099_payment, upsert_vendor_tax_profile,
        };
        use crate::checks::{CheckSplitLine, WriteCheckRequest, write_check};

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("IRISBOX6");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        let owner = ActionSignOff::owner_confirmed("jerry");

        crate::accounts::update_company_branding(
            &ws,
            crate::accounts::UpdateCompanyBrandingRequest {
                legal_name: Some("Prairie Creek Farm LLC".into()),
                street: Some("420 County Rd 12".into()),
                city: Some("Wahoo".into()),
                state: Some("NE".into()),
                postal_code: Some("68066".into()),
                country_iso2: Some("US".into()),
                phone: None,
                email: None,
                website: None,
                tax_id: Some("47-2233445".into()),
                remit_to_note: None,
                logo_png_base64: None,
                show_barcode: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        crate::accounts::record_opening_balances(
            &ws,
            crate::accounts::OpeningBalanceRequest {
                entry_id: "OPEN-BOX6".into(),
                date: nd(2026, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    crate::accounts::OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("100000.00"),
                        side: Some("debit".into()),
                    },
                    crate::accounts::OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("100000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-VET".into(),
                legal_name: "Saunders Vet Clinic PC".into(),
                tin_or_ein: "47-9988776".into(),
                entity_type: VendorEntityType::CCorp,
                track_1099: true,
                form_1099_type: Form1099Type::MiscMedical,
                is_attorney_or_medical: true,
                address: Some("100 Main St, Wahoo, NE 68066".into()),
                w9_on_file: true,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-RENT".into(),
                legal_name: "Merle Novak".into(),
                tin_or_ein: "505-00-4412".into(),
                entity_type: VendorEntityType::Individual,
                track_1099: true,
                form_1099_type: Form1099Type::MiscRent,
                is_attorney_or_medical: false,
                address: Some("RR 2, Wahoo, NE 68066".into()),
                w9_on_file: true,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-VET-1".into(),
                vendor_id: "V-VET".into(),
                date: nd(2026, 4, 15),
                amount: dec("2600.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6310".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "Herd veterinary care".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        record_vendor_1099_payment(
            &ws,
            RecordVendorPaymentRequest {
                payment_id: "VP-RENT-1".into(),
                vendor_id: "V-RENT".into(),
                date: nd(2026, 3, 15),
                amount: dec("18000.00"),
                payment_channel: PaymentChannel::Check,
                expense_account: "6245".into(),
                paid_from_account: "1100".into(),
                enterprise_tag: None,
                memo: "Farmland cash rent".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        let iris = build_1099_iris_export_with_branding(&ws, 2026, false).unwrap();
        assert!(
            iris.csv_content.starts_with(
                "TaxYear,FormType,PayerName,PayerTIN,PayerAddressLine1,PayerCity,PayerState,PayerPostalCode,RecipientVendorId,RecipientName,RecipientTIN,RecipientAddress,Box1Amount,Box6Amount,W9OnFile\n"
            ),
            "{}",
            iris.csv_content
        );
        let vet_csv_line = iris
            .csv_content
            .lines()
            .find(|l| l.contains("Saunders Vet Clinic PC"))
            .expect("vet CSV line");
        assert!(vet_csv_line.ends_with(",,2600.00,true"), "{vet_csv_line}");
        let rent_csv_line = iris
            .csv_content
            .lines()
            .find(|l| l.contains("Merle Novak"))
            .expect("rent CSV line");
        assert!(rent_csv_line.ends_with(",18000.00,,true"), "{rent_csv_line}");
        assert!(iris.xml_content.contains("<MedicalHealthCarePymtAmt>2600.00</MedicalHealthCarePymtAmt>"));
        assert!(iris.xml_content.contains("<RentsAmt>18000.00</RentsAmt>"));

        // Written check with signed negative offset split line balances to the exact penny.
        let chk = write_check(
            &ws,
            WriteCheckRequest {
                check_id: Some("CHK-COOP-OFFSET".into()),
                check_number: Some("3001".into()),
                bank_account_code: "1100".into(),
                date: nd(2026, 6, 1),
                payee_vendor_id: None,
                payee_name: "Heartland Farm Co-op".into(),
                memo: "Seed & fertilizer less patronage credit".into(),
                lines: vec![
                    CheckSplitLine {
                        account_code: "6260".into(),
                        amount: dec("24594.00"),
                        memo: "Seed corn order".into(),
                        dimensions: None,
                    },
                    CheckSplitLine {
                        account_code: "4130".into(),
                        amount: dec("-320.00"),
                        memo: "Co-op patronage credit offset".into(),
                        dimensions: None,
                    },
                ],
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        assert_eq!(chk.total_amount, dec("24274.00"));
        assert_eq!(chk.lines.len(), 2);

        let engine = build_finance_engine(&ws).unwrap();
        let tb = engine.trial_balance(ws.store(), &company, nd(2026, 12, 31)).unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit("6260"), dec("24594.00"));
        assert_eq!(tb.account_debit_minus_credit("4130"), dec("-320.00"));
        assert_eq!(
            tb.account_debit_minus_credit("1100"),
            dec("100000.00") - dec("2600.00") - dec("18000.00") - dec("24274.00")
        );

        // Zero-amount lines and non-positive net checks remain rejected.
        assert!(
            write_check(
                &ws,
                WriteCheckRequest {
                    check_id: Some("CHK-ZERO-LINE".into()),
                    check_number: Some("3002".into()),
                    bank_account_code: "1100".into(),
                    date: nd(2026, 6, 2),
                    payee_vendor_id: None,
                    payee_name: "Zero Line Payee".into(),
                    memo: String::new(),
                    lines: vec![
                        CheckSplitLine {
                            account_code: "6260".into(),
                            amount: dec("100.00"),
                            memo: "Valid".into(),
                            dimensions: None,
                        },
                        CheckSplitLine {
                            account_code: "4130".into(),
                            amount: Decimal::ZERO,
                            memo: "Zero".into(),
                            dimensions: None,
                        },
                    ],
                    sign_off: owner.clone(),
                },
            )
            .is_err()
        );
        assert!(
            write_check(
                &ws,
                WriteCheckRequest {
                    check_id: Some("CHK-NET-NEG".into()),
                    check_number: Some("3003".into()),
                    bank_account_code: "1100".into(),
                    date: nd(2026, 6, 3),
                    payee_vendor_id: None,
                    payee_name: "Net Negative Payee".into(),
                    memo: String::new(),
                    lines: vec![
                        CheckSplitLine {
                            account_code: "6260".into(),
                            amount: dec("100.00"),
                            memo: "Charge".into(),
                            dimensions: None,
                        },
                        CheckSplitLine {
                            account_code: "4130".into(),
                            amount: dec("-150.00"),
                            memo: "Oversized credit".into(),
                            dimensions: None,
                        },
                    ],
                    sign_off: owner,
                },
            )
            .is_err()
        );
    }

    #[test]
    fn cpa_zip_1099_and_schedule_f_match_multi_bill_checks_and_sec77_forfeiture_memo() {
        use std::sync::Arc;
        use bomcad_erp_core::CompanyCode;
        use bomcad_master::{BusinessProfile, MasterStore};
        use bomcad_platform_db::TenantDb;
        use crate::ag_domain::{
            CccLoanTaxElection, CccSettlementKind, RecordCccLoanRequest, SettleCccLoanRequest,
            record_ccc_loan, settle_ccc_loan,
        };
        use crate::assets_loans::{
            Form1099Type, UpsertVendorTaxProfileRequest, VendorEntityType, compute_1099_summary,
            upsert_vendor_tax_profile,
        };
        use crate::checks::{WriteCheckV2Request, write_check};
        use crate::purchasing::{RecordBillRequest, record_vendor_bill};

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("ZIPPAR");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        let owner = ActionSignOff::owner_confirmed("jerry");

        crate::accounts::update_company_branding(
            &ws,
            crate::accounts::UpdateCompanyBrandingRequest {
                legal_name: Some("Callahan Creek Farms LLC".into()),
                street: Some("420 County Rd 12".into()),
                city: Some("Wahoo".into()),
                state: Some("NE".into()),
                postal_code: Some("68066".into()),
                country_iso2: Some("US".into()),
                phone: None,
                email: None,
                website: None,
                tax_id: Some("47-2233445".into()),
                remit_to_note: None,
                logo_png_base64: None,
                show_barcode: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        crate::accounts::record_opening_balances(
            &ws,
            crate::accounts::OpeningBalanceRequest {
                entry_id: "OPEN-ZIPPAR".into(),
                date: nd(2025, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    crate::accounts::OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("100000.00"),
                        side: Some("debit".into()),
                    },
                    crate::accounts::OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("100000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 1. Multi-bill check to unprofiled vet clinic on 6310 ($1,200 + $1,400 = $2,600).
        let vet_b1 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "ZV-1".into(),
                date: nd(2026, 4, 1),
                due_date: Some(nd(2026, 5, 1)),
                vendor_id: "V-ZVET".into(),
                vendor_name: "Saunders Large Animal Vet".into(),
                printed_reference: "ZV-101".into(),
                receipt_id: None,
                offset_account: Some("6310".into()),
                description: "Calving visit".into(),
                amount: dec("1200.00"),
                attachment_id: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let vet_b2 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "ZV-2".into(),
                date: nd(2026, 4, 15),
                due_date: Some(nd(2026, 5, 15)),
                vendor_id: "V-ZVET".into(),
                vendor_name: "Saunders Large Animal Vet".into(),
                printed_reference: "ZV-102".into(),
                receipt_id: None,
                offset_account: Some("6310".into()),
                description: "Herd vaccinations".into(),
                amount: dec("1400.00"),
                attachment_id: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        write_check(
            &ws,
            WriteCheckV2Request {
                check_id: Some("CHK-ZVET".into()),
                check_number: Some("5001".into()),
                bank_account_code: "1100".into(),
                date: nd(2026, 4, 25),
                payee_vendor_id: Some("V-ZVET".into()),
                payee_name: "Saunders Large Animal Vet".into(),
                memo: "April vet bills".into(),
                lines: vec![],
                apply_to_bills: vec![],
                apply_to_bill_ids: vec![vet_b1.internal_bill_id, vet_b2.internal_bill_id],
                payee_address_lines: vec![],
                bank_name: None,
                micr: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 2. Multi-bill check to profiled custom hire vendor ($1,100 + $1,300 = $2,400).
        upsert_vendor_tax_profile(
            &ws,
            UpsertVendorTaxProfileRequest {
                vendor_id: "V-ZHIRE".into(),
                legal_name: "Prairie Custom Baling LLC".into(),
                tin_or_ein: "47-5551234".into(),
                entity_type: VendorEntityType::Llc,
                track_1099: true,
                form_1099_type: Form1099Type::Nec,
                is_attorney_or_medical: false,
                address: Some("10 Hay Rd, Wahoo, NE 68066".into()),
                w9_on_file: true,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let ch_b1 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "ZCH-1".into(),
                date: nd(2026, 7, 1),
                due_date: Some(nd(2026, 8, 1)),
                vendor_id: "V-ZHIRE".into(),
                vendor_name: "Prairie Custom Baling LLC".into(),
                printed_reference: "CH-1".into(),
                receipt_id: None,
                offset_account: Some("6130".into()),
                description: "First cutting baling".into(),
                amount: dec("1100.00"),
                attachment_id: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let ch_b2 = record_vendor_bill(
            &ws,
            RecordBillRequest {
                bill_id: "ZCH-2".into(),
                date: nd(2026, 7, 20),
                due_date: Some(nd(2026, 8, 20)),
                vendor_id: "V-ZHIRE".into(),
                vendor_name: "Prairie Custom Baling LLC".into(),
                printed_reference: "CH-2".into(),
                receipt_id: None,
                offset_account: Some("6130".into()),
                description: "Second cutting baling".into(),
                amount: dec("1300.00"),
                attachment_id: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        write_check(
            &ws,
            WriteCheckV2Request {
                check_id: Some("CHK-ZCH".into()),
                check_number: Some("5002".into()),
                bank_account_code: "1100".into(),
                date: nd(2026, 7, 28),
                payee_vendor_id: Some("V-ZHIRE".into()),
                payee_name: "Prairie Custom Baling LLC".into(),
                memo: "July baling bills".into(),
                lines: vec![],
                apply_to_bills: vec![],
                apply_to_bill_ids: vec![ch_b1.internal_bill_id, ch_b2.internal_bill_id],
                payee_address_lines: vec![],
                bank_name: None,
                micr: None,
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 3. IRC § 77 CCC loan (2025) forfeited in 2026 -> Schedule F Line 5b = $10,000, Line 5c = $0, P&L unaffected.
        record_ccc_loan(
            &ws,
            RecordCccLoanRequest {
                loan_id: "CCC-ZIP-77".into(),
                date: nd(2025, 11, 1),
                maturity_date: nd(2026, 8, 1),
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
                notes: "IRC § 77 loan".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        settle_ccc_loan(
            &ws,
            SettleCccLoanRequest {
                settlement_id: "CCC-ZIP-FORF".into(),
                loan_id: "CCC-ZIP-77".into(),
                date: nd(2026, 8, 15),
                settlement_kind: CccSettlementKind::CommodityForfeiture,
                principal_retired: dec("10000.00"),
                cash_paid_or_received: Decimal::ZERO,
                interest_paid: Decimal::ZERO,
                bank_account: "1100".into(),
                notes: "Forfeited IRC § 77 soybeans".into(),
                sign_off: owner,
            },
        )
        .unwrap();

        let summary = compute_1099_summary(&ws, 2026).unwrap();
        assert_eq!(summary.total_1099_misc_medical, dec("2600.00"));
        assert_eq!(summary.total_1099_nec, dec("2400.00"));

        let iris = build_1099_iris_export_with_branding(&ws, 2026, false).unwrap();
        assert!(iris.xml_content.contains("<MedicalHealthCarePymtAmt>2600.00</MedicalHealthCarePymtAmt>"));
        assert!(iris.xml_content.contains("<NonemployeeCompAmt>2400.00</NonemployeeCompAmt>"));

        let zip =
            build_accountant_zip_bytes(&ws, nd(2026, 1, 1), nd(2026, 12, 31), "ag_farm").unwrap();
        let mut arc = ZipArchive::new(Cursor::new(zip.zip_bytes.as_slice())).unwrap();

        let f1099 = String::from_utf8(read_zip_entry(&mut arc, "07_1099_summary.csv")).unwrap();
        assert_eq!(f1099.matches("Saunders Large Animal Vet").count(), 1, "{f1099}");
        assert_eq!(f1099.matches("Prairie Custom Baling LLC").count(), 1, "{f1099}");
        assert!(
            f1099.contains("V-ZVET,Saunders Large Animal Vet,W-9 REQUIRED,1099-MISC Box 6,2600.00,2000.00,true,2,W-9 missing"),
            "{f1099}"
        );
        assert!(
            f1099.contains("V-ZHIRE,Prairie Custom Baling LLC,***-**-1234,1099-NEC,2400.00,2000.00,true,2,"),
            "{f1099}"
        );

        // Both Cash and Accrual P&L exclude 4153 memo and show exact -$5,000.00 net income (-2600 - 2400).
        for pl_name in ["01_profit_and_loss_cash.csv", "02_profit_and_loss_accrual.csv"] {
            let pl = String::from_utf8(read_zip_entry(&mut arc, pl_name)).unwrap();
            assert!(!pl.contains("4153"), "{pl_name}: {pl}");
            assert!(pl.contains(",-5000.00"), "{pl_name}: {pl}");
        }

        // Schedule F CSV shows Line 5b = 10000.00 on both Cash and Accrual and Line 5c = 0.00.
        let sf_csv =
            String::from_utf8(read_zip_entry(&mut arc, "06_schedule_f_form_1040.csv")).unwrap();
        assert!(
            sf_csv.contains("Part I,5b,Schedule F Line 5b,CCC loans forfeited,10000.00,10000.00,4153"),
            "{sf_csv}"
        );
        assert!(
            sf_csv.contains("Part I,5c,Schedule F Line 5c,CCC loans forfeited — Taxable amount,0.00,0.00,"),
            "{sf_csv}"
        );
    }

    #[test]
    fn fixed_assets_export_counts_only_posted_depreciation_and_disposals_in_the_period() {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_master::{BusinessProfile, MasterStore};
        use bomcad_platform_db::TenantDb;

        use crate::assets_loans::{
            DepreciationMethod, DisposeFixedAssetV2Request, LivestockClass,
            PostDepreciationRunV2Request, RegisterFixedAssetV2Request, dispose_fixed_asset_v2,
            post_depreciation_run_v2, register_fixed_asset_v2,
        };

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("FAZIP");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company,
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        let owner = ActionSignOff::owner_confirmed("jerry");

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-FAZIP".into(),
                date: nd(2023, 1, 1),
                memo: "Opening cash".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: dec("150000.00"),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: dec("150000.00"),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "TRACTOR-2023".into(),
                name: "Row-Crop Tractor".into(),
                category: "machinery".into(),
                in_service_date: nd(2023, 1, 15),
                cost_basis: dec("40000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs7,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CORN".into()),
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "Tractor disposed in 2026".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        register_fixed_asset_v2(
            &ws,
            RegisterFixedAssetV2Request {
                asset_id: "HERD-2023".into(),
                name: "Angus Breeding Herd".into(),
                category: "livestock".into(),
                in_service_date: nd(2023, 1, 15),
                cost_basis: dec("25000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: Some(10),
                livestock_class: LivestockClass::PurchasedBreeding,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CATTLE".into()),
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                notes: "10-head herd".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        let exported_assets = |from, to| -> BTreeMap<String, csv::StringRecord> {
            let zip = build_accountant_zip_bytes(&ws, from, to, "ag_farm").unwrap();
            let mut archive = ZipArchive::new(Cursor::new(zip.zip_bytes.as_slice())).unwrap();
            let bytes = read_zip_entry(&mut archive, "08_fixed_assets_depreciation.csv");
            let mut reader = csv::Reader::from_reader(bytes.as_slice());
            assert_eq!(&reader.headers().unwrap()[7], "posted_depreciation_in_period");
            reader.records().map(|record| {
                let row = record.unwrap();
                (row[0].to_owned(), row)
            }).collect()
        };
        let event_count = ws.summary().unwrap().event_count;
        let mut request = serde_json::json!({
            "run_id": "DEP-2023", "tax_year": 2023, "posting_date": "2023-12-31",
        });
        let preview = |req| crate::dispatch_json_with_workspace(
            &ws, "books.assets.preview_depreciation", req,
        ).unwrap();
        let post = |req| crate::dispatch_json_with_workspace(&ws, "books.assets.depreciate", req);
        let review = preview(request.clone());
        assert_eq!(review["lines"].as_array().unwrap().len(), 2);
        assert_eq!(ws.summary().unwrap().event_count, event_count);
        let before = exported_assets(nd(2023, 1, 1), nd(2023, 12, 31));
        assert_eq!(&before["TRACTOR-2023"][4], "7-year MACRS (200% declining balance)");
        assert_eq!(&before["TRACTOR-2023"][7], "0.00");
        assert_eq!(&before["TRACTOR-2023"][8], "0.00");
        assert_eq!(&before["TRACTOR-2023"][9], "40000.00");

        request["confirmed"] = true.into();
        request["reviewed"] = review.clone();
        request["reviewed"]["lines"][0]["total_depreciation"] = "0.00".into();
        assert!(post(request.clone()).unwrap_err().to_string().contains("Review the updated amounts"));
        assert_eq!(ws.summary().unwrap().event_count, event_count);

        request["reviewed"] = review.clone();
        let posted = post(request.clone()).unwrap();
        assert_eq!(posted["lines"], review["lines"]);
        assert_eq!(preview(request)["idempotent_replay"], true);
        let before_posting_date = exported_assets(nd(2023, 1, 1), nd(2023, 12, 30));
        assert_eq!(before, before_posting_date);
        let after = exported_assets(nd(2023, 12, 31), nd(2023, 12, 31));
        let following = exported_assets(nd(2024, 1, 1), nd(2024, 12, 31));
        for line in posted["lines"].as_array().unwrap() {
            let id = line["asset_id"].as_str().unwrap();
            let posted_amount = dec(line["total_depreciation"].as_str().unwrap());
            assert!(posted_amount > Decimal::ZERO);
            assert_eq!(&after[id][7], fmt_money_2(posted_amount));
            assert_eq!(&after[id][8], fmt_money_2(posted_amount));
            assert_eq!(&after[id][9], fmt_money_2(dec(&before[id][3]) - posted_amount));
            assert_eq!(&following[id][6], fmt_money_2(posted_amount));
            assert_eq!(&following[id][7], "0.00");
        }

        let accounts = load_accounts_catalog(&ws).unwrap();
        let expense = resolve_account_in_catalog(
            &accounts, AccountRole::Depreciation, accounts::DEPRECIATION_EXPENSE,
        );
        let contra = resolve_account_in_catalog(
            &accounts, AccountRole::ContraAsset, accounts::ACCUMULATED_DEPRECIATION,
        );
        let adjustment = format!(
            "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo,Period\n\
             2024-03-31,ADJ,{expense},123.45,,,Quarterly depreciation,\n\
             2024-03-31,ADJ,{contra},,123.45,,Quarterly depreciation,\n",
            expense = expense.as_str(),
            contra = contra.as_str(),
        );
        import_cpa_adjusting_entries_csv(&ws, &adjustment, owner.clone()).unwrap();
        let adjusted = exported_assets(nd(2024, 1, 1), nd(2024, 3, 31));
        assert_eq!(&adjusted[expense.as_str()][7], "123.45");
        assert_eq!(&adjusted["TRACTOR-2023"][7], "0.00");
        assert_eq!(&adjusted["HERD-2023"][7], "0.00");

        for yr in [2024, 2025] {
            post_depreciation_run_v2(
                &ws,
                PostDepreciationRunV2Request {
                    run_id: format!("DEP-{yr}"),
                    tax_year: yr,
                    posting_date: nd(yr, 12, 31),
                    asset_ids: vec![],
                    business_income_limit: None,
                    tax_regime: None,
                    sign_off: owner.clone(),
                },
            )
            .unwrap();
        }

        // Two partial herd culls in 2025.
        let cull1 = dispose_fixed_asset_v2(
            &ws,
            DisposeFixedAssetV2Request {
                disposal_id: "CULL-2025-A".into(),
                asset_id: "HERD-2023".into(),
                disposal_date: nd(2025, 4, 10),
                sale_proceeds: dec("6000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                culled_head_count: Some(2),
                auto_post_disposal_year_depreciation: false,
                notes: "Spring cull".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let cull2 = dispose_fixed_asset_v2(
            &ws,
            DisposeFixedAssetV2Request {
                disposal_id: "CULL-2025-B".into(),
                asset_id: "HERD-2023".into(),
                disposal_date: nd(2025, 10, 15),
                sale_proceeds: dec("9500.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                culled_head_count: Some(3),
                auto_post_disposal_year_depreciation: false,
                notes: "Fall cull".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // Full disposals in 2026 stay out of the 2025 schedule.
        let tractor_disp_26 = dispose_fixed_asset_v2(
            &ws,
            DisposeFixedAssetV2Request {
                disposal_id: "DISP-TRAC-26".into(),
                asset_id: "TRACTOR-2023".into(),
                disposal_date: nd(2026, 6, 15),
                sale_proceeds: dec("35000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: false,
                culled_head_count: None,
                auto_post_disposal_year_depreciation: false,
                notes: "Sold tractor in 2026".into(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();
        let herd_disp_26 = dispose_fixed_asset_v2(
            &ws,
            DisposeFixedAssetV2Request {
                disposal_id: "DISP-HERD-26".into(),
                asset_id: "HERD-2023".into(),
                disposal_date: nd(2026, 8, 20),
                sale_proceeds: dec("14000.00"),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                culled_head_count: None,
                auto_post_disposal_year_depreciation: false,
                notes: "Dispersed remaining herd in 2026".into(),
                sign_off: owner,
            },
        )
        .unwrap();

        let rows25 = exported_assets(nd(2025, 1, 1), nd(2025, 12, 31));
        let trac25 = rows25.get("TRACTOR-2023").expect("2025 tractor row");
        assert_eq!(&trac25[10], "");
        assert_eq!(&trac25[11], "0.00");
        assert_eq!(&trac25[12], "");
        assert_eq!(&trac25[13], "0.00");
        assert_eq!(&trac25[14], "0.00");

        let herd25 = rows25.get("HERD-2023").expect("2025 herd row");
        assert_eq!(&herd25[10], "2025-04-10; 2025-10-15");
        assert_eq!(
            &herd25[11],
            fmt_money_2(cull1.total_gain_loss + cull2.total_gain_loss)
        );
        assert_eq!(
            &herd25[13],
            fmt_money_2(cull1.section_1231_gain_loss + cull2.section_1231_gain_loss)
        );
        assert_eq!(
            &herd25[14],
            fmt_money_2(cull1.section_1245_recapture + cull2.section_1245_recapture)
        );

        let sched25 = crate::assets_loans::fixed_asset_schedule(&ws, 2025).unwrap();
        assert_eq!(&herd25[13], fmt_money_2(sched25.total_section_1231_gain_loss));
        assert_eq!(&herd25[14], fmt_money_2(sched25.total_section_1245_recapture));

        // 2026 ZIP: both assets report only their 2026 disposals.
        let rows26 = exported_assets(nd(2026, 1, 1), nd(2026, 12, 31));
        let trac26 = rows26.get("TRACTOR-2023").expect("2026 tractor row");
        assert_eq!(&trac26[10], "2026-06-15");
        assert_eq!(&trac26[11], fmt_money_2(tractor_disp_26.total_gain_loss));
        assert_eq!(
            &trac26[14],
            fmt_money_2(tractor_disp_26.section_1245_recapture)
        );

        let herd26 = rows26.get("HERD-2023").expect("2026 herd row");
        assert_eq!(&herd26[10], "2026-08-20");
        assert_eq!(&herd26[11], fmt_money_2(herd_disp_26.total_gain_loss));
        assert_eq!(&herd26[13], fmt_money_2(herd_disp_26.section_1231_gain_loss));
        assert_eq!(&herd26[14], fmt_money_2(herd_disp_26.section_1245_recapture));
    }

    #[test]
    fn multi_year_zip_rolls_retained_earnings_discloses_basis_and_roundtrips_period_13_template() {
        use std::sync::Arc;

        use bomcad_erp_core::CompanyCode;
        use bomcad_master::{BusinessProfile, MasterStore};
        use bomcad_platform_db::TenantDb;

        let dir = tempfile::tempdir().unwrap();
        let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("ZIPMY");
        tenant_db
            .with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::seed_coa_for_profile(tx, company.as_str(), BusinessProfile::AgFarm)?;
                Ok(())
            })
            .unwrap();
        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(&tenant_db),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        let owner = ActionSignOff::owner_confirmed("jerry");
        let actor = owner.require_confirmed(&company, "test.post").unwrap();
        let engine = build_finance_engine(&ws).unwrap();

        record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-ZIPMY".into(),
                date: nd(2025, 1, 1),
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
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 2025 cash revenue $25,000, cash expense $5,000 (2025 Cash NI = $20,000)
        // plus unpaid 2025 AR invoice $10,000 (2025 Accrual NI = $30,000).
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-25-REV".into(),
                    company: company.clone(),
                    posting_date: nd(2025, 6, 1),
                    document_date: nd(2025, 6, 1),
                    period: FiscalPeriod::from_date(nd(2025, 6, 1)),
                    reference: "REV-25".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("25000.00"), Currency::USD, "deposit"),
                        JournalLine::credit("4120", dec("25000.00"), Currency::USD, "2025 corn"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-25-EXP".into(),
                    company: company.clone(),
                    posting_date: nd(2025, 7, 1),
                    document_date: nd(2025, 7, 1),
                    period: FiscalPeriod::from_date(nd(2025, 7, 1)),
                    reference: "EXP-25".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6260", dec("5000.00"), Currency::USD, "2025 seed"),
                        JournalLine::credit("1100", dec("5000.00"), Currency::USD, "cash"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();
        create_customer_invoice(
            &ws,
            CreateInvoiceRequest {
                invoice_id: "INV-25-OPEN".into(),
                date: nd(2025, 11, 15),
                due_date: Some(nd(2026, 2, 15)),
                customer_id: "C-COOP".into(),
                customer_name: "Prairie Elevator".into(),
                shipment_id: None,
                estimate_id: None,
                revenue_account: Some("4120".into()),
                lines: vec![InvoiceLineInput {
                    part_id: "CORN".into(),
                    description: "Deferred corn".into(),
                    quantity: dec("2000"),
                    unit_price: dec("5.00"),
                    is_service: false,
                }],
                tax_amount: None,
                tax_note: String::new(),
                sign_off: owner.clone(),
            },
        )
        .unwrap();

        // 2026 cash revenue $14,000, cash expense $2,000 -> 2026 NI = $12,000.
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-26-REV".into(),
                    company: company.clone(),
                    posting_date: nd(2026, 5, 1),
                    document_date: nd(2026, 5, 1),
                    period: FiscalPeriod::from_date(nd(2026, 5, 1)),
                    reference: "REV-26".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("1100", dec("14000.00"), Currency::USD, "deposit"),
                        JournalLine::credit("4120", dec("14000.00"), Currency::USD, "2026 corn"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: "JE-26-EXP".into(),
                    company: company.clone(),
                    posting_date: nd(2026, 8, 1),
                    document_date: nd(2026, 8, 1),
                    period: FiscalPeriod::from_date(nd(2026, 8, 1)),
                    reference: "EXP-26".into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit("6260", dec("2000.00"), Currency::USD, "2026 seed"),
                        JournalLine::credit("1100", dec("2000.00"), Currency::USD, "cash"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();

        let zip =
            build_accountant_zip_bytes(&ws, nd(2026, 1, 1), nd(2026, 12, 31), "ag_farm").unwrap();
        let mut arc = ZipArchive::new(Cursor::new(zip.zip_bytes.as_slice())).unwrap();

        let tb_csv = String::from_utf8(read_zip_entry(&mut arc, "04_trial_balance.csv")).unwrap();
        assert!(tb_csv.contains("3100,Retained Earnings,Equity,0.00,30000.00,0.00,30000.00"), "{tb_csv}");
        assert!(tb_csv.contains("4120,Grain & Crop Sales,Revenue,0.00,14000.00,0.00,14000.00"), "{tb_csv}");
        assert!(tb_csv.contains("6260,Seeds & Plants,Expense,2000.00,0.00,2000.00,0.00"), "{tb_csv}");

        let bs_csv = String::from_utf8(read_zip_entry(&mut arc, "03_balance_sheet.csv")).unwrap();
        assert!(bs_csv.contains("Equity,3100,Retained Earnings,Equity,30000.00,"), "{bs_csv}");
        assert!(
            bs_csv.contains("Equity,,Current Period Net Income (Accrual Basis),Equity,12000.00,"),
            "{bs_csv}"
        );
        assert!(bs_csv.contains("Summary,,Accrual Basis,Summary,,"), "{bs_csv}");
        assert_assets_equal_liabilities_and_equity(&bs_csv);

        // Cash-basis CSV serializer discloses Cash Basis, strips open AR, and rolls 2025 Cash NI ($20k).
        let catalog = load_accounts_catalog(&ws).unwrap();
        let cash_stmts =
            financial_statements(&ws, nd(2026, 1, 1), nd(2026, 12, 31), AccountingBasis::Cash)
                .unwrap();
        let cash_bs_csv =
            build_balance_sheet_csv(&catalog, &cash_stmts.balance_sheet, cash_stmts.balance_sheet_basis)
                .unwrap();
        assert!(!cash_bs_csv.contains("Asset,1200,"), "{cash_bs_csv}");
        assert!(cash_bs_csv.contains("Equity,3100,Retained Earnings,Equity,20000.00,"), "{cash_bs_csv}");
        assert!(
            cash_bs_csv.contains("Equity,,Current Period Net Income (Cash Basis),Equity,12000.00,"),
            "{cash_bs_csv}"
        );
        assert!(cash_bs_csv.contains("Summary,,Cash Basis,Summary,,"), "{cash_bs_csv}");

        // 10_cpa_adjustments_template.csv exposes the Period column and roundtrips Period 13 cleanly.
        let tmpl =
            String::from_utf8(read_zip_entry(&mut arc, "10_cpa_adjustments_template.csv")).unwrap();
        assert_eq!(
            tmpl.trim(),
            "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo,Period"
        );
        let p13_csv = format!(
            "{tmpl}2026-12-31,AJE-P13-COL,6140,1500.00,,CORN-2026,Year-end depreciation,13\n\
             2026-12-31,AJE-P13-COL,1590,,1500.00,CORN-2026,Accumulated depreciation,13\n"
        );
        let res = import_cpa_adjusting_entries_csv(&ws, &p13_csv, owner).unwrap();
        assert_eq!(res.posted_count, 1);
        assert_eq!(res.entry_ids, vec!["CPA-ADJ-AJE-P13-COL".to_string()]);
        let posted = find_existing_journal(&ws, "CPA-ADJ-AJE-P13-COL")
            .unwrap()
            .expect("posted Period-13 journal");
        assert_eq!(posted.entry.period.year, 2026);
        assert_eq!(posted.entry.period.period, 13);
    }
}
