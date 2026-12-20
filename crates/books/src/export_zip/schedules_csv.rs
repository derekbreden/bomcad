//! Extended CPA tax schedules: fixed assets, loans, Schedule F, cash-to-accrual bridge, Form 4136, Form 943, and 1099 IRIS.

use super::*;

// =============================================================================
// 08 — Fixed Assets & Depreciation CSV
// =============================================================================

fn is_depreciation_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    match catalog.get(code) {
        Some(a) => a.role == AccountRole::Depreciation,
        None => code.as_str() == accounts::DEPRECIATION_EXPENSE,
    }
}

fn is_fixed_asset_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    match catalog.get(code) {
        Some(a) => {
            a.role == AccountRole::FixedAsset
                || (a.role == AccountRole::Other
                    && code.as_str() == accounts::FIXED_ASSETS
                    && !a.name.to_ascii_lowercase().contains("prepaid")
                    && !a.name.to_ascii_lowercase().contains("insurance"))
        }
        None => code.as_str() == accounts::FIXED_ASSETS,
    }
}

fn is_accum_depr_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    match catalog.get(code) {
        Some(a) => a.role == AccountRole::ContraAsset,
        None => code.as_str() == accounts::ACCUMULATED_DEPRECIATION,
    }
}

pub(super) fn build_fixed_assets_csv(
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

    let mut depreciation: BTreeMap<&str, (Decimal, Decimal)> = BTreeMap::new();
    for entry in entries.iter().filter(|e| e.posting_date <= to) {
        for line in entry
            .lines
            .iter()
            .filter(|l| is_depreciation_account(catalog, &l.account))
        {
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

    let depr_code_label = catalog
        .values()
        .find(|a| a.active && a.role == AccountRole::Depreciation)
        .map(|a| a.code.as_str())
        .unwrap_or(accounts::DEPRECIATION_EXPENSE);
    let mut unallocated: Decimal = is
        .account_balances
        .iter()
        .filter(|(c, _)| is_depreciation_account(catalog, c))
        .map(|(_, v)| *v)
        .sum();
    let mut wrote_asset_rows = false;
    for asset in list_fixed_assets(ws)? {
        if asset.in_service_date > to || asset.disposal.as_ref().is_some_and(|d| d.disposal_date < from) {
            continue;
        }
        let (mut prior, period) = depreciation.remove(asset.asset_id.as_str()).unwrap_or_default();
        prior += asset
            .opening_accumulated_depreciation
            .unwrap_or(Decimal::ZERO);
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
            depr_code_label, "Depreciation without an asset assignment", "", "", "", "", "",
            &fmt_money_2(unallocated), "", "", "", "", "", "", "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    } else if !wrote_asset_rows {
        let cost: Decimal = bs
            .assets
            .iter()
            .filter(|(c, _)| is_fixed_asset_account(catalog, c))
            .map(|(_, v)| *v)
            .sum();
        let accum: Decimal = bs
            .assets
            .iter()
            .filter(|(c, _)| is_accum_depr_account(catalog, c))
            .map(|(_, v)| v.abs())
            .sum();
        let period_depr = unallocated;
        if !cost.is_zero() || !accum.is_zero() || !period_depr.is_zero() {
            let prior = (accum - period_depr).max(Decimal::ZERO);
            let nbv = cost - accum;
            wtr.write_record([
                "GL-1500",
                "Fixed Assets Control (GL Fixed Assets / Accum Depr — no asset register)",
                "",
                &fmt_money_2(cost),
                "GL Summary (unreconciled — no asset register)",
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

pub(super) fn build_cash_to_accrual_bridge_csv(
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
        let Some(sec) = classify_pl_section(acct, acct.tax_line_hint.as_deref(), is_ag_farm, accrual_is) else {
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
        let (accr_signed, cash_signed) = if acct.account_type == AccountType::Expense {
            (-accr_raw, -cash_raw)
        } else {
            (accr_raw, cash_raw)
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

pub(super) fn canonical_fuel_kind_label(kind: FuelKind) -> &'static str {
    match kind {
        FuelKind::DyedOffRoadDiesel => "Dyed Off-Highway Diesel",
        FuelKind::UndyedOffRoadDiesel => "Undyed Off-Highway Diesel",
        FuelKind::OffRoadGasoline => "Off-Highway Gasoline",
        FuelKind::HighwayDiesel => "Highway Diesel",
        FuelKind::HighwayGasoline => "Highway Gasoline",
    }
}

pub(super) fn build_form_4136_fuel_csv(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let (summary, purchases) = fuel_activity(ws, from..=to)?;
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
            &to.to_string(),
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
        &to.to_string(),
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

fn is_payroll_tax_account_name(lower: &str) -> bool {
    let has_word = |w: &str| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| tok == w)
    };
    lower.contains("payroll tax")
        || (lower.contains("payroll") && lower.contains("tax"))
        || has_word("fica")
        || has_word("futa")
        || has_word("suta")
}

/// Splits GL payroll expenses into `(gross_wages, employer_payroll_taxes)` so payroll tax
/// accounts (e.g. `6110 Payroll Taxes`) are never lumped into gross wages.
pub(super) fn gl_payroll_expense_breakdown(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    is: &bomcad_finance::IncomeStatement,
    from: NaiveDate,
    to: NaiveDate,
) -> (Decimal, Decimal) {
    let mut wages = Decimal::ZERO;
    let mut payroll_taxes = Decimal::ZERO;
    let mut wage_accts: BTreeSet<AccountCode> = BTreeSet::new();
    let mut tax_accts: BTreeSet<AccountCode> = BTreeSet::new();
    for (code, amt) in &is.account_balances {
        if amt.is_zero() { continue; }
        let Some(a) = catalog.get(code) else { continue; };
        if a.account_type != AccountType::Expense { continue; }
        let lower = a.name.to_ascii_lowercase();
        if is_payroll_tax_account_name(&lower) {
            payroll_taxes += *amt;
            tax_accts.insert(code.clone());
        } else if a.role == AccountRole::Payroll
            || lower.contains("wage") || lower.contains("payroll")
            || lower.contains("salar") || lower.contains("labor hired")
        {
            wages += *amt;
            wage_accts.insert(code.clone());
        }
    }
    if let Ok(by_acct) = crate::tax_payroll::payroll_journal_employer_taxes_by_account(ws, from, to) {
        for (acct, amt) in by_acct {
            if !tax_accts.contains(&acct) {
                payroll_taxes += amt;
                if wage_accts.contains(&acct) { wages -= amt; }
            }
        }
    }
    (wages, payroll_taxes)
}

pub(super) fn gl_debt_and_interest_totals(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    bs: &bomcad_finance::BalanceSheet,
    is: &bomcad_finance::IncomeStatement,
) -> (Decimal, Decimal) {
    let loan_bal: Decimal = bs
        .liabilities
        .iter()
        .filter(|(code, amt)| {
            !amt.is_zero()
                && catalog.get(*code).is_some_and(|a| {
                    matches!(a.role, AccountRole::LoanPayable | AccountRole::OperatingLoc)
                        || a.name.to_ascii_lowercase().contains("loan")
                        || a.name.to_ascii_lowercase().contains("note payable")
                })
        })
        .map(|(_, amt)| *amt)
        .sum();
    let interest_exp: Decimal = is
        .account_balances
        .iter()
        .filter(|(code, amt)| {
            !amt.is_zero()
                && catalog.get(*code).is_some_and(|a| {
                    a.account_type == AccountType::Expense
                        && (matches!(a.role, AccountRole::LoanInterest | AccountRole::MortgageInterest)
                            || a.name.to_ascii_lowercase().contains("interest"))
                })
        })
        .map(|(_, amt)| *amt)
        .sum();
    (loan_bal, interest_exp)
}

pub(super) fn collect_cpa_review_exceptions(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    bs: &bomcad_finance::BalanceSheet,
    is: &bomcad_finance::IncomeStatement,
    from: NaiveDate,
    to: NaiveDate,
    is_ag_farm: bool,
) -> ErpResult<Vec<String>> {
    let mut exceptions = Vec::new();

    let cent = Decimal::new(1, 2);

    // 1. Fixed assets & depreciation without an asset register (or with partial register mismatch).
    let assets = list_fixed_assets(ws)?;
    let has_assets_in_period = assets.iter().any(|a| a.in_service_date <= to);
    let fa_cost: Decimal = bs
        .assets
        .iter()
        .filter(|(c, _)| is_fixed_asset_account(catalog, c))
        .map(|(_, v)| *v)
        .sum();
    let depr_exp: Decimal = is
        .account_balances
        .iter()
        .filter(|(c, _)| is_depreciation_account(catalog, c))
        .map(|(_, v)| *v)
        .sum();
    if !has_assets_in_period {
        if !fa_cost.is_zero() || !depr_exp.is_zero() {
            exceptions.push(format!(
                "GL fixed assets ({}) / depreciation ({}) lack supporting fixed-asset register records; 08_fixed_assets_depreciation.csv leaves in_service_date blank for CPA review",
                fmt_money_2(fa_cost),
                fmt_money_2(depr_exp)
            ));
        }
    } else {
        let register_fa_cost: Decimal = assets
            .iter()
            .filter(|a| {
                a.in_service_date <= to
                    && !a.disposal.as_ref().is_some_and(|d| d.disposal_date <= to)
            })
            .map(|a| {
                let future_partial: Decimal = a
                    .partial_disposals
                    .iter()
                    .filter(|d| d.disposal_date > to)
                    .map(|d| d.cost_basis)
                    .sum();
                a.cost_basis + future_partial
            })
            .sum();
        if (fa_cost - register_fa_cost).abs() > cent {
            exceptions.push(format!(
                "GL fixed assets ({}) differ from fixed-asset register cost basis ({}) by {}; reconcile unregistered or partially registered assets in 08_fixed_assets_depreciation.csv",
                fmt_money_2(fa_cost),
                fmt_money_2(register_fa_cost),
                fmt_money_2(fa_cost - register_fa_cost)
            ));
        }
    }

    // 2. Payroll / wages / employer payroll taxes in GL vs payroll register batches.
    let (gl_wages, gl_payroll_taxes) = gl_payroll_expense_breakdown(ws, catalog, is, from, to);
    if !gl_wages.is_zero() || !gl_payroll_taxes.is_zero() {
        let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
        for ev in ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.reversed".to_string()),
            ..Default::default()
        })? {
            if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload)
                && je.posting_date <= to
                && let Some(orig) = je.reverses_entry_id
            {
                reversed_je_ids.insert(orig);
            }
        }
        let pr_events = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_payroll".to_string()),
            event_type: Some("books.payroll_imported".to_string()),
            ..Default::default()
        })?;
        let mut batch_count = 0usize;
        let mut reg_gross = Decimal::ZERO;
        let mut reg_emp_tax = Decimal::ZERO;
        for ev in pr_events {
            let d = ev.occurred_at.date_naive();
            if d < from || d > to {
                continue;
            }
            if let Ok(b) = serde_json::from_value::<PayrollImportSummary>(ev.payload) {
                if reversed_je_ids.contains(&b.payroll_journal_id) {
                    continue;
                }
                batch_count += 1;
                reg_gross += b.total_gross_wages;
                reg_emp_tax += b.total_employer_taxes;
            }
        }
        if batch_count == 0 {
            exceptions.push(format!(
                "GL payroll wages ({}) / employer payroll taxes ({}) have no supporting payroll register batches for {from}..{to}; reconcile 13_form_943_payroll_summary.csv against Form 941/943 filings",
                fmt_money_2(gl_wages),
                fmt_money_2(gl_payroll_taxes)
            ));
        } else if (gl_wages - reg_gross).abs() > cent
            || (gl_payroll_taxes - reg_emp_tax).abs() > cent
        {
            exceptions.push(format!(
                "GL payroll wages ({}) / employer payroll taxes ({}) differ from payroll register batches ({} / {}) for {from}..{to}; reconcile 13_form_943_payroll_summary.csv against Form 941/943 filings",
                fmt_money_2(gl_wages),
                fmt_money_2(gl_payroll_taxes),
                fmt_money_2(reg_gross),
                fmt_money_2(reg_emp_tax)
            ));
        }
    }

    // 3. Debt / loan payable or interest in GL vs registered loans.
    let (gl_loan_bal, gl_interest) = gl_debt_and_interest_totals(catalog, bs, is);
    if !gl_loan_bal.is_zero() || !gl_interest.is_zero() {
        let active_loans: Vec<_> = loan_summaries_as_of(ws, to)?
            .into_iter()
            .filter(|l| l.loan.origination_date <= to)
            .collect();
        if active_loans.is_empty() {
            exceptions.push(format!(
                "GL debt balance ({}) / interest expense ({}) have no supporting loan register records; attach lender statements to 14_loan_loc_interest_schedule.csv",
                fmt_money_2(gl_loan_bal),
                fmt_money_2(gl_interest)
            ));
        } else {
            let all_draws = list_loan_draws_as_of(ws, to)?;
            let all_payments = list_loan_payments_as_of(ws, to)?;
            let ccy = ws.currency();
            let reg_loan_bal: Decimal = active_loans
                .iter()
                .map(|summary| {
                    let loan = &summary.loan;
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
                    round_ccy(loan.original_principal + cum_draws_to - cum_principal_to, ccy)
                        .max(Decimal::ZERO)
                })
                .sum();
            if (gl_loan_bal - reg_loan_bal).abs() > cent {
                exceptions.push(format!(
                    "GL debt balance ({}) differs from registered loan principal ({}) by {}; reconcile unregistered loans in 14_loan_loc_interest_schedule.csv",
                    fmt_money_2(gl_loan_bal),
                    fmt_money_2(reg_loan_bal),
                    fmt_money_2(gl_loan_bal - reg_loan_bal)
                ));
            }
        }
    }

    // 4. Farm accounts mapped onto Schedule F without an explicit tax_line_hint (both accrual and cash).
    if is_ag_farm {
        let mut combined_balances: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
        for (code, amt) in &is.account_balances {
            if !amt.is_zero() {
                combined_balances.insert(code.clone(), *amt);
            }
        }
        if let Ok(cash_is) = crate::reports::compute_cash_basis_income_statement(ws, from, to) {
            for (code, amt) in &cash_is.account_balances {
                if !amt.is_zero() {
                    combined_balances.entry(code.clone()).or_insert(*amt);
                }
            }
        }
        for (code, amt) in &combined_balances {
            if let Some(acct) = catalog.get(code)
                && acct.tax_line_hint.as_deref().map(str::trim).unwrap_or("").is_empty()
                && !crate::reports::account_matches_farm_template(acct)
            {
                exceptions.push(format!(
                    "Account {} ({}) has balance {} and no explicit tax_line_hint; Schedule F placement was inferred by account name/role and requires CPA confirmation",
                    code.as_str(),
                    acct.name,
                    fmt_money_2(*amt)
                ));
            }
        }
    }

    // 5. Receipt-by-receipt unbilled GR/IR clearing balances as of `to`.
    let mut procure_grir_total = Decimal::ZERO;
    if let Ok(receipts) = bomcad_procure::received_goods(ws.store(), ws.company())
        && !receipts.is_empty()
        && let Ok(bills_report) = crate::purchasing::list_vendor_bills(ws, to)
    {
        for rec in receipts.iter().filter(|r| r.receipt.receipt_date <= to) {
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
            let remaining = (rec.clearing - billed_fn).round_dp(2);
            procure_grir_total += remaining.max(Decimal::ZERO);
            if remaining.abs() > cent {
                exceptions.push(format!(
                    "Unbilled goods receipt '{}' (PO {}, received {}) has remaining GR/IR clearing balance {} as of {to}",
                    rec.receipt.gr_id,
                    rec.receipt.po_id,
                    rec.receipt.receipt_date,
                    fmt_money_2(remaining)
                ));
            }
        }
    }
    let gl_grir_bal = bs.liabilities.get(&AccountCode::from(accounts::GR_IR_CLEARING)).copied().unwrap_or(Decimal::ZERO);
    if (gl_grir_bal - procure_grir_total).abs() > cent {
        exceptions.push(format!(
            "GR/IR clearing (2110) carries {} as of {to} without linked PO goods receipt records ({} backed by PO receipts); confirm opening or standalone receipt accruals",
            fmt_money_2(gl_grir_bal - procure_grir_total),
            fmt_money_2(procure_grir_total)
        ));
    }

    Ok(exceptions)
}

pub(super) fn build_form_943_payroll_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    is: &bomcad_finance::IncomeStatement,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut reversed_after_cutoff: BTreeMap<String, NaiveDate> = BTreeMap::new();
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
            if je.posting_date <= to {
                reversed_je_ids.insert(orig);
            } else {
                reversed_after_cutoff.insert(orig, je.posting_date);
            }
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

        let mut subsequent_reversals: Vec<(String, String, NaiveDate, Decimal, Decimal)> = Vec::new();
    for ev in pr_events {
        let pay_date = ev.occurred_at.date_naive();
        if pay_date < from || pay_date > to {
            continue;
        }
        let b: PayrollImportSummary = serde_json::from_value(ev.payload)?;
        if reversed_je_ids.contains(&b.payroll_journal_id) {
            continue;
        }
        if let Some(&rev_date) = reversed_after_cutoff.get(&b.payroll_journal_id) {
            subsequent_reversals.push((
                b.batch_id.clone(),
                b.payroll_form.clone(),
                rev_date,
                b.total_gross_wages,
                b.total_employer_taxes,
            ));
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

    let annual = (from..=to) == crate::types::calendar_year(to.year())?;
    let period = if annual { format!("TY{}", to.year()) } else { format!("{from} to {to}") };
    wtr.write_record([
        if annual { "annual_total" } else { "period_total" },
        &period,
        &format!("941:{form_941_count} / 943:{form_943_count}"),
        if annual { "Annual Filing Summary" } else { "Payroll for period" },
        &fmt_money_2(total_gross),
        &fmt_money_2(total_fica),
        &fmt_money_2(total_h2a),
        &fmt_money_2(total_emp_tax),
        &fmt_money_2(total_withholdings),
        &fmt_money_2(total_net),
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    for (batch_id, form, rev_date, gross, emp_tax) in subsequent_reversals {
        wtr.write_record([
            "subsequent_period_reversal",
            &batch_id,
            &form,
            &format!("Reversed on {rev_date} (after period cutoff {to}); retained in {period} totals"),
            &fmt_money_2(gross),
            "",
            "",
            &fmt_money_2(emp_tax),
            "",
            "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    let (gl_wages, gl_payroll_taxes) = gl_payroll_expense_breakdown(ws, catalog, is, from, to);
    let cent = Decimal::new(1, 2);
    if form_941_count == 0
        && form_943_count == 0
        && (!gl_wages.is_zero() || !gl_payroll_taxes.is_zero())
    {
        wtr.write_record([
            "unreconciled_gl_balance",
            "GL-PAYROLL",
            "UNRECONCILED",
            "GL wages/payroll taxes posted without payroll register — reconcile against 941/943 filings",
            &fmt_money_2(gl_wages),
            "",
            "",
            &fmt_money_2(gl_payroll_taxes),
            "",
            "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    } else if (form_941_count > 0 || form_943_count > 0)
        && ((gl_wages - total_gross).abs() > cent || (gl_payroll_taxes - total_emp_tax).abs() > cent)
    {
        wtr.write_record([
            "unreconciled_gl_variance",
            "GL-PAYROLL-DIFF",
            "UNRECONCILED",
            "GL payroll exceeds/differs from payroll register batches — reconcile against 941/943 filings",
            &fmt_money_2(gl_wages - total_gross),
            "",
            "",
            &fmt_money_2(gl_payroll_taxes - total_emp_tax),
            "",
            "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

pub(super) fn build_loan_loc_interest_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    bs: &bomcad_finance::BalanceSheet,
    is: &bomcad_finance::IncomeStatement,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<String> {
    let loans = loan_summaries_as_of(ws, to)?;
    let all_draws = list_loan_draws_as_of(ws, to)?;
    let all_payments = list_loan_payments_as_of(ws, to)?;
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
        "possible_checkbook_payments_excluded_from_schedule",
    ])
    .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let mut has_registered_loans = false;
    let mut total_registered_ending_principal = Decimal::ZERO;
    for summary in loans.into_iter().filter(|l| l.loan.origination_date <= to) {
        has_registered_loans = true;
        let loan = summary.loan;
        let pending = summary
            .available_payments
            .iter()
            .filter(|payment| payment.date <= to)
            .filter_map(|payment| {
                let check = payment.checkbook.as_ref()?;
                Some(format!(
                    "{} {} (principal {} + interest {})",
                    payment.date,
                    check.reference,
                    fmt_money_2(payment.principal_amount),
                    fmt_money_2(payment.interest_amount)
                ))
            })
            .collect::<Vec<_>>()
            .join(" | ");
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
        total_registered_ending_principal += ending_principal;
        let status_as_of = if !pending.is_empty() {
            "review_payment"
        } else if loan.loan_kind == LoanKind::TermLoan && ending_principal.is_zero() {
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
            &pending,
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    let (gl_loan_bal, gl_interest) = gl_debt_and_interest_totals(catalog, bs, is);
    let cent = Decimal::new(1, 2);
    if !has_registered_loans && (!gl_loan_bal.is_zero() || !gl_interest.is_zero()) {
        wtr.write_record([
            "GL-UNRECONCILED",
            "unreconciled_gl_balance",
            "GL debt/interest posted without loan register — attach lender statements",
            "",
            "",
            "",
            "",
            "",
            &fmt_money_2(gl_interest),
            &fmt_money_2(gl_loan_bal),
            "unreconciled_no_register",
            "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    } else if has_registered_loans && (gl_loan_bal - total_registered_ending_principal).abs() > cent {
        wtr.write_record([
            "GL-UNRECONCILED-DIFF",
            "unreconciled_gl_variance",
            "GL debt balance differs from registered loan principal — reconcile unregistered loans",
            "",
            "",
            "",
            "",
            "",
            "",
            &fmt_money_2(gl_loan_bal - total_registered_ending_principal),
            "unreconciled_partial_register",
            "",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    csv_into_string(wtr)
}

// =============================================================================
// 15..18 — Extended Farm CPA Tax Schedules (`ag_farm` + `include_supplemental`)
// =============================================================================

pub(super) fn build_grain_tickets_and_contracts_csv(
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

pub(super) fn build_patronage_1099_patr_csv(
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
        .filter(|d| (from..=to).contains(&d.date))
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
            "",
            &format!("Form 1099-PATR · {from} to {to}"),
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

pub(super) fn build_ccc_loans_and_mlg_csv(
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

pub(super) fn build_form_4835_crop_share_csv(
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
        let stmt = crop_share_statement(ws, &lease.lease_id, from..=to)?;
        if !stmt.splits.is_empty() {
            let summary_desc = format!(
                "{from} to {to} Form 4835 Summary — Gross Crop {}, Shared Inputs {}",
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

pub(super) fn build_bank_reconciliation_pdf(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<Vec<u8>> {
    let mut per_account_pdfs = Vec::new();
    for acct in list_accounts(ws, to)?
        .into_iter()
        .filter(|a| a.role.is_reconcilable())
    {
        let mut dates = statement_dates(ws, &acct.code, from, to)?;
        if acct.code.as_str() != small_biz_accounts::CHECKING
            && acct.balance.is_zero()
            && dates.is_empty()
            && list_statement_lines(ws, acct.code.as_str())?.is_empty()
        {
            continue;
        }
        dates.insert(to);
        for statement_date in dates.into_iter().rev() {
            let doc = bank_statement_document(
                ws,
                PaperReconcileStatusRequest {
                    account_code: acct.code.as_str().into(),
                    statement_date,
                    ending_balance: None,
                    opening_balance: None,
                },
            )?;
            per_account_pdfs.push(
                render_bank_recon_pdf(&doc).map_err(|e| {
                    ErpError::Storage(format!("bank reconciliation PDF error: {e}"))
                })?,
            );
        }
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

pub(super) fn xml_escape_iris(raw: &str) -> String {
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
// Utilities
// =============================================================================

pub(super) fn normalize_profile_for_workspace(ws: &BooksWorkspace, profile: &str) -> String {
    let trimmed = profile.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "auto" {
        ws.business_profile()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "smb_general".to_string())
    } else {
        trimmed
    }
}

pub(super) fn sanitize_slug(s: &str) -> String {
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

pub(super) fn csv_into_string(wtr: csv::Writer<Vec<u8>>) -> ErpResult<String> {
    let bytes = wtr
        .into_inner()
        .map_err(|e| ErpError::Storage(format!("csv flush error: {e}")))?;
    String::from_utf8(bytes)
        .map_err(|e| ErpError::Storage(format!("csv utf8 error: {e}")))
}

pub(super) fn parse_cpa_date(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(s, "%m/%d/%Y"))
        .or_else(|_| NaiveDate::parse_from_str(s, "%Y/%m/%d"))
        .ok()
}

pub(super) fn parse_cpa_amount(raw: &str, row_no: usize, field: &str) -> ErpResult<Decimal> {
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

