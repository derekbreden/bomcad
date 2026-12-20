//! Cash-basis and accrual financial statements and dimensional P&L reporting.

use super::*;
use super::cash_basis_gl::allocate_cumulative_lines;

/// Computes a Cash-Basis Balance Sheet as of `as_of` directly from ledger journals, removing only
/// the receivable, payable, and deferred-revenue balances attributable to unrecognized accrual P&L
/// while preserving non-P&L balance-sheet payables and receivables, tying `current_period_net_income`
/// to Cash-Basis Net Income for `[fy_start, as_of]`, and computing Retained Earnings (`3100`) from
/// cumulative prior-fiscal-year Cash-Basis Net Income plus direct non-closing equity postings.
pub fn compute_cash_basis_balance_sheet(
    ws: &BooksWorkspace,
    engine: &bomcad_finance::FinanceEngine,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    as_of: NaiveDate,
    fiscal_year_start_month: u32,
) -> ErpResult<BalanceSheet> {
    let ccy = ws.currency();
    let fy_start = bomcad_finance::fiscal_year_start(as_of, fiscal_year_start_month);
    let eval = evaluate_cash_basis_ledger(ws, engine, catalog, fy_start, as_of, true)?;

    let mut assets = eval.assets;
    for bal in assets.values_mut() {
        *bal = norm_zero(*bal, ccy);
    }
    assets.retain(|_, bal| !bal.is_zero());
    let total_assets = norm_zero(assets.values().copied().sum(), ccy);

    let mut liabilities = eval.liabilities;
    for bal in liabilities.values_mut() {
        *bal = norm_zero(*bal, ccy);
    }
    liabilities.retain(|_, bal| !bal.is_zero());
    let total_liabilities = norm_zero(liabilities.values().copied().sum(), ccy);

    let mut equity_accounts = eval.equity_accounts;
    let retained_earnings_code = equity_accounts
        .keys()
        .find(|k| bomcad_finance::sap_alpha_strip(k.as_str()) == accounts::RETAINED_EARNINGS)
        .cloned()
        .or_else(|| {
            engine
                .coa()
                .all()
                .find(|d| {
                    bomcad_finance::sap_alpha_strip(d.code.as_str()) == accounts::RETAINED_EARNINGS
                })
                .map(|d| d.code.clone())
        })
        .unwrap_or_else(|| AccountCode::from(accounts::RETAINED_EARNINGS));
    if !eval.prior_cash_net_income.is_zero() {
        *equity_accounts
            .entry(retained_earnings_code)
            .or_insert(Decimal::ZERO) += eval.prior_cash_net_income;
    }
    for bal in equity_accounts.values_mut() {
        *bal = norm_zero(*bal, ccy);
    }
    equity_accounts.retain(|_, bal| !bal.is_zero());

    let current_period_net_income = norm_zero(pnl_lines_net_income(&eval.pnl_lines), ccy);
    let posted_equity = norm_zero(equity_accounts.values().copied().sum(), ccy);
    let total_equity = norm_zero(posted_equity + current_period_net_income, ccy);

    if total_assets != total_liabilities + total_equity {
        return Err(ErpError::Validation(format!(
            "cash-basis balance sheet out of balance for '{}' on {as_of}: assets ({total_assets}) != liabilities ({total_liabilities}) + equity ({total_equity})",
            ws.company()
        )));
    }

    Ok(BalanceSheet {
        intercompany: BTreeMap::new(),
        company: ws.company().clone(),
        as_of,
        functional_currency: ccy,
        assets,
        total_assets,
        liabilities,
        total_liabilities,
        equity_accounts,
        current_period_net_income,
        total_equity,
        is_balanced: true,
    })
}

/// Computes complete financial statements (Trial Balance, Accrual or Cash-Basis P&L and Balance
/// Sheet, Multi-Bank Cash Flow, Cash-Basis summary, and Schedule F on `ag_farm`) live from
/// `bomcad-finance`.
pub fn financial_statements(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    basis: AccountingBasis,
) -> ErpResult<BooksFinancialStatements> {
    if to < from {
        return Err(ErpError::Validation(format!(
            "financial statements end date {to} precedes start date {from}"
        )));
    }
    let engine = build_finance_engine(ws)?;
    let catalog = load_accounts_catalog(ws)?;
    let is_ag_farm = is_ag_farm_workspace(ws, &catalog);
    let fy_start_month = workspace_fiscal_year_start_month(ws);
    let tb = engine.trial_balance_with_fy_start(ws.store(), ws.company(), to, fy_start_month)?;
    let accrual_is = engine.income_statement(ws.store(), ws.company(), from, to)?;
    let cash_is = compute_cash_basis_income_statement(ws, from, to)?;
    let mut bs = match basis {
        AccountingBasis::Accrual => {
            engine.balance_sheet_with_fy_start(ws.store(), ws.company(), to, fy_start_month)?
        }
        AccountingBasis::Cash => {
            compute_cash_basis_balance_sheet(ws, &engine, &catalog, to, fy_start_month)?
        }
    };
    if is_ag_farm {
        let tips_code = AccountCode::from(accounts::CREW_TIPS_PAYABLE);
        if bs.liabilities.get(&tips_code).is_some_and(Decimal::is_zero) {
            bs.liabilities.remove(&tips_code);
        }
    }
    let cf = compute_multi_bank_cash_flow(ws, from, to)?;

    let cash_expenses = cash_is.total_cogs
        + cash_is.total_variances
        + cash_is.total_opex
        - cash_is.total_fx_gain_loss;
    let cash_basis_summary = CashBasisProfitAndLoss {
        from,
        to,
        cash_receipts_revenue: cash_is.total_revenue,
        cash_disbursements_expense: cash_expenses,
        net_cash_income: cash_is.net_income,
        note: "IRS Cash-Basis P&L: revenue on cash/bank/card/processor/Undeposited Funds settlement (with grain settlement gross-up), expenses on payment, credit-card, or operating LOC draw date (Rev. Rul. 78-38), non-cash depreciation preserved, and financing/investing/tax/equity transfers excluded.".to_string(),
    };

    let is = match basis {
        AccountingBasis::Accrual => accrual_is,
        AccountingBasis::Cash => cash_is,
    };

    let ccy = ws.currency();
    let ledger_imbalance = norm_zero((tb.total_debits - tb.total_credits).abs(), ccy);

    // Account numbers vary by chart. On a farm, 6200 is crop insurance and
    // 6210 is mortgage interest. Aggregate by role across all bank accounts.
    let mut processor_fees = Decimal::ZERO;
    let mut bank_fees = Decimal::ZERO;
    let mut depreciation_expense = Decimal::ZERO;
    let mut fuel_expense = Decimal::ZERO;

    for (code, amt) in &is.account_balances {
        let acct = catalog.get(code);
        let role = acct.map(|a| a.role).unwrap_or(AccountRole::Other);
        let lower_name = acct
            .map(|a| a.name.to_ascii_lowercase())
            .unwrap_or_default();

        if role == AccountRole::Depreciation || is_depreciation_expense_account(&catalog, code) {
            depreciation_expense += *amt;
        }
        if role == AccountRole::Fuel {
            fuel_expense += *amt;
        }

        let is_processor_fee_acct = lower_name.contains("processor fee")
            || lower_name.contains("processing fee")
            || lower_name.contains("merchant fee")
            || (lower_name.contains("stripe") && lower_name.contains("fee"))
            || (!is_ag_farm
                && code.as_str() == small_biz_accounts::PROCESSOR_FEES
                && (lower_name.is_empty()
                    || lower_name.contains("fee")
                    || lower_name.contains("merchant")
                    || lower_name.contains("card")
                    || lower_name.contains("processor")
                    || lower_name.contains("processing")));
        if is_processor_fee_acct {
            processor_fees += *amt;
        }

        let is_bank_fee_acct = lower_name.contains("bank fee")
            || lower_name.contains("bank & wire")
            || lower_name.contains("wire fee")
            || lower_name.contains("bank service")
            || (!is_ag_farm
                && code.as_str() == small_biz_accounts::BANK_FEES
                && (lower_name.is_empty()
                    || lower_name.contains("fee")
                    || lower_name.contains("bank")
                    || lower_name.contains("wire")
                    || lower_name.contains("service")
                    || lower_name.contains("charge")));
        if is_bank_fee_acct {
            bank_fees += *amt;
        }
    }

    let sum_role_dr_minus_cr = |target: AccountRole, fallback: &str| -> Decimal {
        let matching: Vec<&AccountCode> = catalog
            .values()
            .filter(|a| a.role == target)
            .map(|a| &a.code)
            .collect();
        if matching.is_empty() {
            tb.account_debit_minus_credit(fallback)
        } else {
            matching
                .into_iter()
                .map(|c| tb.account_debit_minus_credit(c.as_str()))
                .sum()
        }
    };

    let checking_balance = norm_zero(
        sum_role_dr_minus_cr(AccountRole::Bank, small_biz_accounts::CHECKING),
        ccy,
    );
    let card_balance = norm_zero(
        -sum_role_dr_minus_cr(AccountRole::CreditCard, small_biz_accounts::CREDIT_CARD),
        ccy,
    );
    let operating_loc_balance = norm_zero(
        -sum_role_dr_minus_cr(AccountRole::OperatingLoc, accounts::OPERATING_LOC),
        ccy,
    );
    let processor_balance = norm_zero(
        sum_role_dr_minus_cr(
            AccountRole::ProcessorClearing,
            small_biz_accounts::PROCESSOR_CLEARING,
        ),
        ccy,
    );
    let receipt_clearing_balance = norm_zero(
        -sum_role_dr_minus_cr(AccountRole::ReceiptClearing, accounts::GR_IR_CLEARING),
        ccy,
    );
    let tax_payable_balance = norm_zero(-tb.account_debit_minus_credit(accounts::TAX_PAYABLE), ccy);
    let opening_equity_balance = norm_zero(
        -tb.account_debit_minus_credit(small_biz_accounts::OPENING_EQUITY),
        ccy,
    );

    let (form_4797_dispositions, form_4797_net_total) =
        extract_form_4797_dispositions(&is, &catalog, engine.coa(), is_ag_farm);
    let schedule_f = if is_ag_farm {
        let mut sf = build_schedule_f_report_from_is(&is, basis, &catalog, engine.coa());
        apply_sec77_ccc_forfeited_memo(ws, &engine, &is, &catalog, &mut sf)?;
        Some(sf)
    } else {
        None
    };
    let balance_sheet_classification =
        Some(build_classified_balance_sheet(&bs, &catalog, engine.coa(), is_ag_farm));
    let account_names = is.account_balances.keys()
        .chain(bs.assets.keys())
        .chain(bs.liabilities.keys())
        .chain(bs.equity_accounts.keys())
        .cloned()
        .chain(cf.bank_account_balances.keys().map(AccountCode::new))
        .map(|code| {
            let name = engine.coa().name_or_code(&code);
            (code, name)
        })
        .collect();

    Ok(BooksFinancialStatements {
        from,
        to,
        basis,
        balance_sheet_basis: basis,
        account_names,
        trial_balance: tb,
        income_statement: is,
        balance_sheet: bs,
        cash_flow: cf,
        cash_basis_summary,
        ledger_imbalance,
        processor_fees: norm_zero(processor_fees, ccy),
        bank_fees: norm_zero(bank_fees, ccy),
        checking_balance,
        card_balance,
        processor_balance,
        receipt_clearing_balance,
        tax_payable_balance,
        opening_equity_balance,
        operating_loc_balance,
        depreciation_expense: norm_zero(depreciation_expense, ccy),
        fuel_expense: norm_zero(fuel_expense, ccy),
        form_4797_dispositions,
        form_4797_net_total,
        schedule_f,
        balance_sheet_classification,
    })
}

pub(crate) fn load_opening_journal_ids(ws: &BooksWorkspace) -> ErpResult<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    let events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        event_type: Some("books.opening_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in events {
        if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
            ids.insert(je_id.to_string());
        }
    }
    Ok(ids)
}

pub(crate) fn is_opening_journal(entry: &JournalEntry, opening_ids: &BTreeSet<String>) -> bool {
    opening_ids.contains(&entry.id) || is_opening_balance_entry(entry)
}

pub(super) fn journal_entry_source_and_adjusting(entry: &JournalEntry) -> (Option<String>, bool) {
    let explicit_source = entry.lines.iter().find_map(|l| {
        l.dimensions.as_ref().and_then(|d| {
            d.custom
                .get("source")
                .or_else(|| d.custom.get("journal_source"))
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
    });
    let explicit_adjusting = entry.lines.iter().any(|l| {
        l.dimensions.as_ref().is_some_and(|d| {
            d.custom
                .get("is_adjusting_entry")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
        })
    });
    let ref_upper = entry.reference.trim().to_ascii_uppercase();
    let prefix_adjusting = entry.id.starts_with("CPA-ADJ-")
        || entry.id.starts_with("AJE-")
        || ref_upper.starts_with("CPA-ADJ")
        || ref_upper.starts_with("AJE");
    let is_adjusting = entry.period.period == 13
        || explicit_adjusting
        || prefix_adjusting
        || explicit_source
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("cpa_adjustment"));
    let source = explicit_source.or_else(|| {
        if prefix_adjusting || entry.period.period == 13 {
            Some("cpa_adjustment".to_string())
        } else {
            None
        }
    });
    (source, is_adjusting)
}

pub(super) fn is_manual_or_adjusting_journal(entry: &JournalEntry) -> bool {
    let (source, is_adjusting) = journal_entry_source_and_adjusting(entry);
    is_adjusting
        || source.as_deref().is_some_and(|s| {
            s.eq_ignore_ascii_case("cpa_adjustment") || s.eq_ignore_ascii_case("manual")
        })
        || entry.id.starts_with("JE-")
}

pub(super) fn is_fixed_asset_account(catalog: &BTreeMap<AccountCode, BooksAccount>, code: &AccountCode) -> bool {
    let s = code.as_str();
    s == accounts::FIXED_ASSETS
        || s == accounts::ACCUMULATED_DEPRECIATION
        || s.starts_with("15")
        || catalog.get(code).is_some_and(|a| {
            matches!(a.role, AccountRole::FixedAsset | AccountRole::ContraAsset)
        })
}

pub(super) fn is_financing_liability_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    let s = code.as_str();
    s == accounts::OPERATING_LOC
        || s == accounts::LOANS_PAYABLE
        || s.starts_with("25")
        || catalog.get(code).is_some_and(|a| {
            matches!(a.role, AccountRole::OperatingLoc | AccountRole::LoanPayable)
        })
}

pub(super) fn is_depreciation_expense_account(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    let s = code.as_str();
    s == accounts::DEPRECIATION_EXPENSE
        || s == "6800"
        || catalog
            .get(code)
            .is_some_and(|a| a.role == AccountRole::Depreciation)
}

pub(super) fn compute_multi_bank_cash_flow(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<MultiBankCashFlow> {
    let catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    let opening_ids = load_opening_journal_ids(ws)?;
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;

    let fy_start_month = workspace_fiscal_year_start_month(ws);
    let end_bs = engine.balance_sheet_with_fy_start(ws.store(), ws.company(), to, fy_start_month)?;
    let mut beg_bs = match from.pred_opt() {
        Some(prev) => {
            engine.balance_sheet_with_fy_start(ws.store(), ws.company(), prev, fy_start_month)?
        }
        None => {
            engine.balance_sheet_with_fy_start(ws.store(), ws.company(), from, fy_start_month)?
        }
    };
    let is = engine.income_statement(ws.store(), ws.company(), from, to)?;

    // Fold any opening balance migration journals (`books.opening_recorded` / `OPEN-*`) posted
    // within `[from, to]` into the effective opening Balance Sheet so opening balances establish
    // `beginning_bank_cash` instead of polluting period operating/investing/financing cash flows.
    for e in &entries {
        if e.posting_date < from || e.posting_date > to || !is_opening_journal(e, &opening_ids) {
            continue;
        }
        for l in &e.lines {
            match engine.coa().classify(&l.account) {
                AccountType::Asset | AccountType::ContraAsset => {
                    let delta = l.functional_debit - l.functional_credit;
                    *beg_bs.assets.entry(l.account.clone()).or_insert(Decimal::ZERO) += delta;
                    beg_bs.total_assets += delta;
                }
                AccountType::Liability | AccountType::Clearing => {
                    let delta = l.functional_credit - l.functional_debit;
                    *beg_bs
                        .liabilities
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) += delta;
                    beg_bs.total_liabilities += delta;
                }
                AccountType::Equity => {
                    let delta = l.functional_credit - l.functional_debit;
                    *beg_bs
                        .equity_accounts
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) += delta;
                    beg_bs.total_equity += delta;
                }
                _ => {}
            }
        }
    }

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

    // Separate non-cash depreciation on contra-asset (operating add-back) from fixed-asset purchases/disposals (investing).
    let mut period_depreciation_addback = Decimal::ZERO;
    for e in &entries {
        if e.posting_date < from || e.posting_date > to || is_opening_journal(e, &opening_ids) {
            continue;
        }
        let has_depr_exp = e
            .lines
            .iter()
            .any(|l| is_depreciation_expense_account(&catalog, &l.account));
        let touches_fixed_asset_cost = e.lines.iter().any(|l| {
            l.account.as_str() == accounts::FIXED_ASSETS
                || catalog
                    .get(&l.account)
                    .is_some_and(|a| a.role == AccountRole::FixedAsset)
        });
        if has_depr_exp && !touches_fixed_asset_cost {
            for l in &e.lines {
                let is_contra = l.account.as_str() == accounts::ACCUMULATED_DEPRECIATION
                    || catalog
                        .get(&l.account)
                        .is_some_and(|a| a.role == AccountRole::ContraAsset);
                if is_contra {
                    period_depreciation_addback += l.functional_credit - l.functional_debit;
                }
            }
        }
    }

    let operating_non_bank_assets = |bs: &BalanceSheet| -> Decimal {
        bs.assets
            .iter()
            .filter(|(k, _)| !is_bank(k) && !is_fixed_asset_account(&catalog, k))
            .map(|(_, v)| *v)
            .sum()
    };
    let fixed_assets_net = |bs: &BalanceSheet| -> Decimal {
        bs.assets
            .iter()
            .filter(|(k, _)| is_fixed_asset_account(&catalog, k))
            .map(|(_, v)| *v)
            .sum()
    };
    let operating_liabs = |bs: &BalanceSheet| -> Decimal {
        bs.liabilities
            .iter()
            .filter(|(k, _)| !is_financing_liability_account(&catalog, k))
            .map(|(_, v)| *v)
            .sum()
    };
    let financing_liabs = |bs: &BalanceSheet| -> Decimal {
        bs.liabilities
            .iter()
            .filter(|(k, _)| is_financing_liability_account(&catalog, k))
            .map(|(_, v)| *v)
            .sum()
    };
    let delta_operating_assets =
        -(operating_non_bank_assets(&end_bs) - operating_non_bank_assets(&beg_bs));
    let delta_operating_liabs = operating_liabs(&end_bs) - operating_liabs(&beg_bs);
    let operating_adjustments =
        period_depreciation_addback + delta_operating_assets + delta_operating_liabs;
    let operating_cash_flow = is.net_income + operating_adjustments;

    // Investing: Fixed Asset (1500/1590) purchases & disposals net of non-cash depreciation add-back.
    let delta_fixed_assets = fixed_assets_net(&end_bs) - fixed_assets_net(&beg_bs);
    let investing_cash_flow = -(delta_fixed_assets + period_depreciation_addback);

    // Financing: Operating LOC (2310), Loans Payable (2500), and Equity / Owner's Draws (3000/3300).
    let delta_financing_liabs = financing_liabs(&end_bs) - financing_liabs(&beg_bs);
    let delta_equity = (end_bs.total_equity - beg_bs.total_equity) - is.net_income;
    let financing_cash_flow = delta_financing_liabs + delta_equity;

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

#[derive(Debug, Clone)]
pub(crate) struct RecognizedPnlLine {
    pub(super) entry_id: String,
    pub(super) source_id: Option<String>,
    pub(crate) account: AccountCode,
    /// Revenue: `Cr - Dr`; Expense: `Dr - Cr`.
    pub(crate) signed_amount: Decimal,
    pub(crate) dimensions: Option<DimensionTags>,
    pub(crate) cost_center: Option<CostCenter>,
    pub(crate) wbs: Option<WbsId>,
    pub(crate) is_revenue: bool,
    pub(crate) quantity: Option<Decimal>,
    pub(crate) unit: Option<String>,
}

pub(super) fn extract_line_physical_qty(
    dims: Option<&DimensionTags>,
    is_revenue: bool,
) -> (Option<Decimal>, Option<String>) {
    let Some(custom) = dims.map(|d| &d.custom) else {
        return (None, None);
    };
    let explicit_unit = custom
        .get("unit")
        .or_else(|| custom.get("physical_unit"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let is_grain_dockage = !is_revenue && custom.contains_key("grain_ticket_id");
    if !is_grain_dockage
        && let Some(raw_q) = custom.get("quantity").or_else(|| custom.get("physical_qty"))
        && let Ok(q) = raw_q.trim().parse::<Decimal>()
        && !q.is_zero()
    {
        return (Some(q), explicit_unit);
    }

    if is_revenue
        && let Some(raw_bu) = custom.get("net_bushels")
        && let Ok(bu) = raw_bu.trim().parse::<Decimal>()
        && !bu.is_zero()
    {
        return (Some(bu), explicit_unit.or_else(|| Some("bu".to_string())));
    }

    if is_revenue
        && let Some(raw_hd) = custom
            .get("head_count")
            .or_else(|| custom.get("culled_head_count"))
            .or_else(|| custom.get("head"))
        && let Ok(hd) = raw_hd.trim().parse::<Decimal>()
        && !hd.is_zero()
    {
        return (Some(hd), explicit_unit.or_else(|| Some("head".to_string())));
    }

    (None, None)
}

pub(super) struct CashBasisLedgerEval {
    pub(super) pnl_lines: Vec<RecognizedPnlLine>,
    pub(super) prior_cash_net_income: Decimal,
    pub(super) assets: BTreeMap<AccountCode, Decimal>,
    pub(super) liabilities: BTreeMap<AccountCode, Decimal>,
    pub(super) equity_accounts: BTreeMap<AccountCode, Decimal>,
}

pub(super) fn evaluate_cash_basis_ledger(
    ws: &BooksWorkspace,
    engine: &bomcad_finance::FinanceEngine,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    pnl_from: NaiveDate,
    as_of: NaiveDate,
    compute_bs: bool,
) -> ErpResult<CashBasisLedgerEval> {
    let entries = engine.load_journal_entries_for_ledger(ws.store(), ws.company(), "0L")?;
    let opening_ids = load_opening_journal_ids(ws)?;
    let ccy = ws.currency();

    let entries_by_id: BTreeMap<String, &JournalEntry> =
        entries.iter().map(|e| (e.id.clone(), e)).collect();

    // Index AR and AP subledger invoices and settlements across all dates so prior-period items
    // settled inside `[pnl_from, as_of]` trace back to their originating revenue and expense lines.
    let mut ar_inv_meta: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
    let mut ar_inv_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut ar_receipt_by_je: BTreeMap<String, Vec<(String, Decimal)>> = BTreeMap::new();
    let mut ar_refund_by_je: BTreeMap<String, Vec<(String, Decimal)>> = BTreeMap::new();

    for ev in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ar".to_string()),
        ..Default::default()
    })? {
        match ev.event_type.as_str() {
            "ar.invoice_posted" => {
                if let (Some(inv_id), Some(je_id), Some(gt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("functional_grand_total")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ar_inv_meta.insert(inv_id.to_string(), (je_id.to_string(), gt));
                    ar_inv_je_ids.insert(je_id.to_string());
                }
            }
            "ar.receipt_posted" => {
                if let (Some(inv_id), Some(je_id), Some(amt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("booked_functional_amount")
                        .or_else(|| ev.payload.get("amount"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ar_receipt_by_je
                        .entry(je_id.to_string())
                        .or_default()
                        .push((inv_id.to_string(), amt));
                }
            }
            "ar.credit_note_refunded" => {
                if let (Some(cn_id), Some(je_id), Some(amt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("booked_functional_amount")
                        .or_else(|| ev.payload.get("amount"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ar_refund_by_je
                        .entry(je_id.to_string())
                        .or_default()
                        .push((cn_id.to_string(), amt));
                }
            }
            _ => {}
        }
    }

    let reversed_entry_ids: BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.posting_date <= as_of)
        .filter_map(|e| e.reverses_entry_id.as_deref())
        .collect();
    let mut deferred_grain_basis_by_inv: BTreeMap<String, Vec<&JournalEntry>> = BTreeMap::new();
    let mut deferred_grain_basis_je_ids: BTreeSet<String> = BTreeSet::new();
    for entry in &entries {
        if entry.reverses_entry_id.is_some()
            || reversed_entry_ids.contains(entry.id.as_str())
            || (!entry.id.starts_with("GRAIN-BASIS-")
                && !entry.reference.starts_with("GRAIN-BASIS:"))
        {
            continue;
        }
        let linked_inv = entry
            .reference
            .split_once(":INV:")
            .map(|(_, inv)| inv.trim().to_string())
            .filter(|inv| !inv.is_empty())
            .or_else(|| {
                entry
                    .id
                    .strip_prefix("GRAIN-BASIS-")
                    .map(|tid| format!("GRAIN-DEF-{tid}"))
            });
        if let Some(inv_id) = linked_inv
            && ar_inv_meta.contains_key(&inv_id)
        {
            deferred_grain_basis_by_inv
                .entry(inv_id)
                .or_default()
                .push(entry);
            deferred_grain_basis_je_ids.insert(entry.id.clone());
        }
    }

    let mut ap_inv_meta: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
    let mut ap_inv_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut ap_payment_by_je: BTreeMap<String, Vec<(String, Decimal)>> = BTreeMap::new();

    for ev in ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        ..Default::default()
    })? {
        match ev.event_type.as_str() {
            "ap.invoice_posted" => {
                if let (Some(inv_id), Some(je_id), Some(gt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("functional_grand_total")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ap_inv_meta.insert(inv_id.to_string(), (je_id.to_string(), gt));
                    ap_inv_je_ids.insert(je_id.to_string());
                }
            }
            "ap.payment_posted" => {
                if let (Some(inv_id), Some(je_id), Some(amt)) = (
                    ev.payload.get("invoice_id").and_then(|v| v.as_str()),
                    ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
                    ev.payload
                        .get("booked_functional_amount")
                        .or_else(|| ev.payload.get("amount"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<Decimal>().ok()),
                ) {
                    ap_payment_by_je
                        .entry(je_id.to_string())
                        .or_default()
                        .push((inv_id.to_string(), amt));
                }
            }
            _ => {}
        }
    }

    let deposit_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_customer_deposit".to_string()),
        ..Default::default()
    })?;
    let mut deposit_target_rev_by_id: BTreeMap<String, AccountCode> = BTreeMap::new();
    let mut deposit_target_rev_by_je: BTreeMap<String, AccountCode> = BTreeMap::new();
    for ev in &deposit_events {
        if ev.event_type == "books.customer_deposit_recorded"
            && let (Some(dep_id), Some(je_id)) = (
                ev.payload.get("deposit_id").and_then(|v| v.as_str()),
                ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
            )
            && let Some(target) = ev
                .payload
                .get("target_revenue_account")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let code = AccountCode::from(target);
            deposit_target_rev_by_id.insert(dep_id.to_string(), code.clone());
            deposit_target_rev_by_je.insert(je_id.to_string(), code);
        }
    }
    for ev in &deposit_events {
        if ev.event_type == "books.customer_deposit_recognized"
            && let (Some(dep_id), Some(je_id)) = (
                ev.payload.get("deposit_id").and_then(|v| v.as_str()),
                ev.payload.get("journal_entry_id").and_then(|v| v.as_str()),
            )
            && let Some(code) = deposit_target_rev_by_id.get(dep_id)
        {
            deposit_target_rev_by_je.insert(je_id.to_string(), code.clone());
        }
    }
    let default_prepayment_revenue_acct = if engine
        .coa()
        .classify(&AccountCode::from(accounts::PRODUCT_REVENUE))
        == AccountType::Revenue
    {
        AccountCode::from(accounts::PRODUCT_REVENUE)
    } else {
        catalog
            .values()
            .find(|a| a.active && a.account_type == AccountType::Revenue)
            .map(|a| a.code.clone())
            .unwrap_or_else(|| AccountCode::from(accounts::PRODUCT_REVENUE))
    };
    let resolve_prepayment_rev_acct = |entry: &JournalEntry| -> AccountCode {
        deposit_target_rev_by_je
            .get(&entry.id)
            .or_else(|| {
                entry
                    .reverses_entry_id
                    .as_ref()
                    .and_then(|orig| deposit_target_rev_by_je.get(orig))
            })
            .cloned()
            .unwrap_or_else(|| default_prepayment_revenue_acct.clone())
    };

    // Constructive-receipt / constructive-payment settlement accounts (Bank, Undeposited Funds
    // 1120, Processor Clearing 1150, Credit Cards 2050, Operating LOC 2510 per IRS Rev. Rul. 78-38).
    let is_settlement_acct = |code: &AccountCode| -> bool {
        matches!(
            code.as_str(),
            accounts::CASH
                | accounts::UNDEPOSITED_FUNDS
                | accounts::PROCESSOR_CLEARING
                | accounts::CREDIT_CARD
                | accounts::OPERATING_LOC
        ) || catalog.get(code).is_some_and(|a| a.role.is_settlement_like())
    };

    let is_non_cash_tax_deduction = |code: &AccountCode| -> bool {
        is_depreciation_expense_account(catalog, code)
    };

    let is_inventory_cogs_line = |code: &AccountCode| -> bool {
        matches!(
            code.as_str(),
            accounts::COGS
                | accounts::SUBCONTRACT_COGS
                | accounts::PURCHASE_PRICE_VARIANCE
                | accounts::MFG_USAGE_VARIANCE
                | accounts::SCRAP_CYCLE_VARIANCE
                | accounts::DIRECT_LABOR_APPLIED
                | accounts::MACHINE_OVERHEAD_APPLIED
        ) || catalog.get(code).is_some_and(|a| {
            matches!(
                a.role,
                AccountRole::Cogs
                    | AccountRole::WarrantyRma
                    | AccountRole::Variance
                    | AccountRole::CostAbsorption
            )
        })
    };

    let mut cum_settled_by_orig: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut cum_alloc_by_orig: BTreeMap<String, Vec<Decimal>> = BTreeMap::new();
    let mut trace_originating = |out: &mut Vec<RecognizedPnlLine>,
                                 settlement: &JournalEntry,
                                 orig_je: &JournalEntry,
                                 settled_amt: Decimal,
                                 orig_grand: Decimal,
                                 sign: Decimal| {
        if orig_grand <= Decimal::ZERO || settled_amt <= Decimal::ZERO {
            return;
        }
        let mut eligible: Vec<(&bomcad_erp_core::JournalLine, AccountType, Decimal)> = Vec::new();
        for l in &orig_je.lines {
            let acct_type = engine.coa().classify(&l.account);
            let base = match acct_type {
                AccountType::Revenue => l.functional_credit - l.functional_debit,
                AccountType::Expense => l.functional_debit - l.functional_credit,
                _ => continue,
            };
            if !base.is_zero() {
                eligible.push((l, acct_type, base));
            }
        }
        if eligible.is_empty() {
            return;
        }
        let bases: Vec<Decimal> = eligible.iter().map(|(_, _, b)| *b).collect();
        let prev_settled = cum_settled_by_orig.get(&orig_je.id).copied().unwrap_or(Decimal::ZERO);
        let new_settled = prev_settled + sign * settled_amt;
        let prev_alloc = cum_alloc_by_orig
            .get(&orig_je.id)
            .cloned()
            .unwrap_or_else(|| vec![Decimal::ZERO; bases.len()]);
        let new_alloc = allocate_cumulative_lines(&bases, new_settled, orig_grand, ccy);
        cum_settled_by_orig.insert(orig_je.id.clone(), new_settled);
        cum_alloc_by_orig.insert(orig_je.id.clone(), new_alloc.clone());
        let exact_full = settled_amt == orig_grand;
        for (idx, (l, acct_type, base)) in eligible.into_iter().enumerate() {
            let delta = new_alloc[idx] - prev_alloc.get(idx).copied().unwrap_or(Decimal::ZERO);
            if !delta.is_zero() {
                let is_rev = acct_type == AccountType::Revenue;
                let (raw_qty, unit) = extract_line_physical_qty(l.dimensions.as_ref(), is_rev);
                let scaled_qty = raw_qty.map(|q| {
                    let directed = if is_rev && base < Decimal::ZERO { -q.abs() } else { q };
                    if exact_full {
                        sign * directed
                    } else {
                        (sign * directed * settled_amt / orig_grand).round_dp(3)
                    }
                });
                out.push(RecognizedPnlLine {
                    entry_id: settlement.id.clone(),
                    source_id: Some(orig_je.id.clone()),
                    account: l.account.clone(),
                    signed_amount: delta,
                    dimensions: l.dimensions.clone(),
                    cost_center: l.cost_center.clone(),
                    wbs: l.wbs.clone(),
                    is_revenue: is_rev,
                    quantity: scaled_qty,
                    unit,
                });
            }
        }
    };

    let push_direct_pnl_lines = |out: &mut Vec<RecognizedPnlLine>, entry: &JournalEntry| {
        for l in &entry.lines {
            let acct_type = engine.coa().classify(&l.account);
            if matches!(acct_type, AccountType::Revenue | AccountType::Expense) {
                let signed = match acct_type {
                    AccountType::Revenue => l.functional_credit - l.functional_debit,
                    AccountType::Expense => l.functional_debit - l.functional_credit,
                    _ => Decimal::ZERO,
                };
                if !signed.is_zero() {
                    let is_rev = acct_type == AccountType::Revenue;
                    let (qty, unit) = extract_line_physical_qty(l.dimensions.as_ref(), is_rev);
                    out.push(RecognizedPnlLine {
                        entry_id: entry.id.clone(),
                        source_id: None,
                        account: l.account.clone(),
                        signed_amount: signed,
                        dimensions: l.dimensions.clone(),
                        cost_center: l.cost_center.clone(),
                        wbs: l.wbs.clone(),
                        is_revenue: is_rev,
                        quantity: qty.map(|q| {
                            if is_rev && signed < Decimal::ZERO {
                                -q.abs()
                            } else {
                                q
                            }
                        }),
                        unit,
                    });
                }
            }
        }
    };

    let mut pnl_lines: Vec<RecognizedPnlLine> = Vec::new();
    let mut prior_cash_net_income = Decimal::ZERO;
    let mut assets: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut liabilities: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut equity_accounts: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut gl_tracer = cash_basis_gl::UnlinkedGlTracer::build(
        &entries, engine.coa(), catalog, &opening_ids, &ar_inv_je_ids, &ap_inv_je_ids,
    );
    let mut payroll_tax_tracer = cash_basis_gl::AccruedPayrollTaxTracer::build(
        &entries, engine.coa(), catalog, &opening_ids, &ar_inv_je_ids, &ap_inv_je_ids,
    );

    for entry in &entries {
        if entry.posting_date > as_of
            || bomcad_finance::is_year_end_closing_entry(entry, engine.coa())
        {
            continue;
        }
        if is_opening_journal(entry, &opening_ids) {
            if compute_bs {
                for l in &entry.lines {
                    match engine.coa().classify(&l.account) {
                        AccountType::Asset | AccountType::ContraAsset => {
                            *assets.entry(l.account.clone()).or_insert(Decimal::ZERO) +=
                                l.functional_debit - l.functional_credit;
                        }
                        AccountType::Liability | AccountType::Clearing => {
                            *liabilities
                                .entry(l.account.clone())
                                .or_insert(Decimal::ZERO) +=
                                l.functional_credit - l.functional_debit;
                        }
                        AccountType::Equity => {
                            *equity_accounts
                                .entry(l.account.clone())
                                .or_insert(Decimal::ZERO) +=
                                l.functional_credit - l.functional_debit;
                        }
                        AccountType::Revenue => {
                            prior_cash_net_income += l.functional_credit - l.functional_debit;
                        }
                        AccountType::Expense => {
                            prior_cash_net_income -= l.functional_debit - l.functional_credit;
                        }
                    }
                }
            }
            continue;
        }
        let is_subledger_settlement = ar_receipt_by_je.contains_key(&entry.id)
            || ar_refund_by_je.contains_key(&entry.id)
            || ap_payment_by_je.contains_key(&entry.id)
            || entry.reverses_entry_id.as_ref().is_some_and(|orig_id| {
                ar_receipt_by_je.contains_key(orig_id)
                    || ar_refund_by_je.contains_key(orig_id)
                    || ap_payment_by_je.contains_key(orig_id)
            });
        if !compute_bs && entry.posting_date < pnl_from && !is_subledger_settlement && !gl_tracer.has_origins() && !payroll_tax_tracer.has_origins() {
            continue;
        }
        let in_window = entry.posting_date >= pnl_from;

        let mut entry_accrual_ni = Decimal::ZERO;
        if compute_bs {
            for l in &entry.lines {
                match engine.coa().classify(&l.account) {
                    AccountType::Asset | AccountType::ContraAsset => {
                        *assets.entry(l.account.clone()).or_insert(Decimal::ZERO) +=
                            l.functional_debit - l.functional_credit;
                    }
                    AccountType::Liability | AccountType::Clearing => {
                        *liabilities
                            .entry(l.account.clone())
                            .or_insert(Decimal::ZERO) += l.functional_credit - l.functional_debit;
                    }
                    AccountType::Equity => {
                        *equity_accounts
                            .entry(l.account.clone())
                            .or_insert(Decimal::ZERO) += l.functional_credit - l.functional_debit;
                    }
                    AccountType::Revenue => {
                        entry_accrual_ni += l.functional_credit - l.functional_debit;
                    }
                    AccountType::Expense => {
                        entry_accrual_ni -= l.functional_debit - l.functional_credit;
                    }
                }
            }
        }

        let mut entry_cash_lines: Vec<RecognizedPnlLine> = Vec::new();

        // 1. AR collection (or reversal) traces every originating invoice covered by this receipt.
        if let Some((receipts, sign)) = ar_receipt_by_je
            .get(&entry.id)
            .map(|list| (list, Decimal::ONE))
            .or_else(|| {
                entry.reverses_entry_id.as_ref().and_then(|orig_id| {
                    ar_receipt_by_je
                        .get(orig_id)
                        .map(|list| (list, -Decimal::ONE))
                })
            })
        {
            let mut subledger_ar_settled = Decimal::ZERO;
            for (inv_id, settled_amt) in receipts {
                if let Some((orig_je_id, orig_grand)) = ar_inv_meta.get(inv_id)
                    && let Some(&orig_je) = entries_by_id.get(orig_je_id)
                {
                    subledger_ar_settled += *settled_amt;
                    let mut inv_lines = Vec::new();
                    trace_originating(&mut inv_lines, entry, orig_je, *settled_amt, *orig_grand, sign);
                    if compute_bs {
                        let traced_inv_ni = pnl_lines_net_income(&inv_lines);
                        if !traced_inv_ni.is_zero() {
                            let ar_acct = find_cash_basis_ar_account(entry, Some(orig_je), engine.coa(), catalog);
                            *assets.entry(ar_acct).or_insert(Decimal::ZERO) += traced_inv_ni;
                        }
                    }
                    entry_cash_lines.extend(inv_lines);
                    if let Some(basis_entries) = deferred_grain_basis_by_inv.get(inv_id) {
                        for &basis_je in basis_entries {
                            let mut basis_lines = Vec::new();
                            trace_originating(&mut basis_lines, entry, basis_je, *settled_amt, *orig_grand, sign);
                            if compute_bs {
                                let traced_basis_ni = pnl_lines_net_income(&basis_lines);
                                if !traced_basis_ni.is_zero() {
                                    let basis_acct = find_non_pnl_asset_account(basis_je, engine.coa());
                                    *assets.entry(basis_acct).or_insert(Decimal::ZERO) += traced_basis_ni;
                                }
                            }
                            entry_cash_lines.extend(basis_lines);
                        }
                    }
                }
            }
            for (_, orig_id, orig_grand, settled_amt, r_sign) in
                gl_tracer.trace_subledger_residual(entry, true, subledger_ar_settled, sign, catalog)
            {
                if let Some(&orig_je) = entries_by_id.get(&orig_id) {
                    let mut traced = Vec::new();
                    trace_originating(&mut traced, entry, orig_je, settled_amt, orig_grand, r_sign);
                    if compute_bs {
                        let ni = pnl_lines_net_income(&traced);
                        if !ni.is_zero() {
                            let a = find_cash_basis_ar_account(entry, Some(orig_je), engine.coa(), catalog);
                            *assets.entry(a).or_insert(Decimal::ZERO) += ni;
                        }
                    }
                    entry_cash_lines.extend(traced);
                }
            }
            // Deposit application against AR (Dr 2400 / Cr 1200) reverses the prepayment revenue
            // already recognized when cash arrived so invoice revenue is counted once.
            for l in &entry.lines {
                if is_cash_basis_deferred_revenue(catalog, &l.account) {
                    let def_net = l.functional_credit - l.functional_debit;
                    if !def_net.is_zero() {
                        entry_cash_lines.push(RecognizedPnlLine {
                            entry_id: entry.id.clone(),
                            source_id: None,
                            account: resolve_prepayment_rev_acct(entry),
                            signed_amount: def_net,
                            dimensions: l.dimensions.clone(),
                            cost_center: l.cost_center.clone(),
                            wbs: l.wbs.clone(),
                            is_revenue: true,
                            quantity: None,
                            unit: None,
                        });
                        if compute_bs {
                            *liabilities
                                .entry(l.account.clone())
                                .or_insert(Decimal::ZERO) -= def_net;
                        }
                    }
                }
            }
            push_direct_pnl_lines(&mut entry_cash_lines, entry);
        } else if let Some((refunds, sign)) = ar_refund_by_je
            .get(&entry.id)
            .map(|list| (list, Decimal::ONE))
            .or_else(|| {
                entry.reverses_entry_id.as_ref().and_then(|orig_id| {
                    ar_refund_by_je
                        .get(orig_id)
                        .map(|list| (list, -Decimal::ONE))
                })
            })
        {
            // 2. AR credit-note cash refund (or reversal) traces credit-note revenue lines.
            for (cn_id, refunded_amt) in refunds {
                if let Some((cn_je_id, cn_grand)) = ar_inv_meta.get(cn_id)
                    && let Some(&cn_je) = entries_by_id.get(cn_je_id)
                {
                    let mut cn_lines = Vec::new();
                    trace_originating(&mut cn_lines, entry, cn_je, *refunded_amt, *cn_grand, sign);
                    if compute_bs {
                        let traced_cn_ni = pnl_lines_net_income(&cn_lines);
                        if !traced_cn_ni.is_zero() {
                            let ar_acct = find_cash_basis_ar_account(
                                entry,
                                Some(cn_je),
                                engine.coa(),
                                catalog,
                            );
                            *assets.entry(ar_acct).or_insert(Decimal::ZERO) += traced_cn_ni;
                        }
                    }
                    entry_cash_lines.extend(cn_lines);
                }
            }
            push_direct_pnl_lines(&mut entry_cash_lines, entry);
        } else if let Some((paid_bills, sign)) = ap_payment_by_je
            .get(&entry.id)
            .map(|list| (list, Decimal::ONE))
            .or_else(|| {
                entry.reverses_entry_id.as_ref().and_then(|orig_id| {
                    ap_payment_by_je
                        .get(orig_id)
                        .map(|list| (list, -Decimal::ONE))
                })
            })
        {
            // 3. AP bill payments trace originating bill expense lines while leaving fixed-asset,
            // inventory, and prepaid AP bills out of P&L.
            let mut subledger_ap_settled = Decimal::ZERO;
            for (bill_id, paid_amt) in paid_bills {
                if let Some((orig_je_id, orig_grand)) = ap_inv_meta.get(bill_id)
                    && let Some(&orig_je) = entries_by_id.get(orig_je_id)
                {
                    subledger_ap_settled += *paid_amt;
                    let mut bill_lines = Vec::new();
                    trace_originating(&mut bill_lines, entry, orig_je, *paid_amt, *orig_grand, sign);
                    if compute_bs {
                        let traced_bill_ni = pnl_lines_net_income(&bill_lines);
                        if !traced_bill_ni.is_zero() {
                            let ap_acct = find_cash_basis_ap_account(orig_je, Some(entry), engine.coa(), catalog);
                            *liabilities.entry(ap_acct).or_insert(Decimal::ZERO) -= traced_bill_ni;
                        }
                    }
                    entry_cash_lines.extend(bill_lines);
                }
            }
            for (_, orig_id, orig_grand, settled_amt, r_sign) in
                gl_tracer.trace_subledger_residual(entry, false, subledger_ap_settled, sign, catalog)
            {
                if let Some(&orig_je) = entries_by_id.get(&orig_id) {
                    let mut traced = Vec::new();
                    trace_originating(&mut traced, entry, orig_je, settled_amt, orig_grand, r_sign);
                    if compute_bs {
                        let ni = pnl_lines_net_income(&traced);
                        if !ni.is_zero() {
                            let a = find_cash_basis_ap_account(orig_je, Some(entry), engine.coa(), catalog);
                            *liabilities.entry(a).or_insert(Decimal::ZERO) -= ni;
                        }
                    }
                    entry_cash_lines.extend(traced);
                }
            }
            push_direct_pnl_lines(&mut entry_cash_lines, entry);
        } else {
            let is_ar_inv = ar_inv_je_ids.contains(&entry.id)
                || entry
                    .reverses_entry_id
                    .as_ref()
                    .is_some_and(|orig| ar_inv_je_ids.contains(orig));
            let is_ap_inv = ap_inv_je_ids.contains(&entry.id)
                || entry
                    .reverses_entry_id
                    .as_ref()
                    .is_some_and(|orig| ap_inv_je_ids.contains(orig));
            let is_grain_basis = deferred_grain_basis_je_ids.contains(&entry.id)
                || entry
                    .reverses_entry_id
                    .as_ref()
                    .is_some_and(|orig| deferred_grain_basis_je_ids.contains(orig));

            // 4. Accrual AR invoices, AP bills, and deferred grain basis entries wait for cash
            // settlement. Strip only the accrual P&L portion from AR/AP/basis on Cash BS.
            if is_ar_inv || is_ap_inv || is_grain_basis {
                if compute_bs && !entry_accrual_ni.is_zero() {
                    if is_ar_inv {
                        let ar_acct = find_cash_basis_ar_account(entry, None, engine.coa(), catalog);
                        *assets.entry(ar_acct).or_insert(Decimal::ZERO) -= entry_accrual_ni;
                    } else if is_ap_inv {
                        let ap_acct = find_cash_basis_ap_account(entry, None, engine.coa(), catalog);
                        *liabilities.entry(ap_acct).or_insert(Decimal::ZERO) += entry_accrual_ni;
                    } else {
                        let basis_acct = find_non_pnl_asset_account(entry, engine.coa());
                        *assets.entry(basis_acct).or_insert(Decimal::ZERO) -= entry_accrual_ni;
                    }
                }
            } else {
                // 5. All other journals: cash customer prepayments plus per-line P&L evaluation.
                let touches_settlement = entry.lines.iter().any(|l| is_settlement_acct(&l.account));
                let touches_ar_or_ap = entry.lines.iter().any(|l| {
                    is_cash_basis_excluded_asset(catalog, &l.account)
                        || is_cash_basis_excluded_payable(catalog, &l.account)
                });
                let touches_deferred_rev = entry
                    .lines
                    .iter()
                    .any(|l| is_cash_basis_deferred_revenue(catalog, &l.account));
                let has_pnl_lines = entry.lines.iter().any(|l| {
                    matches!(
                        engine.coa().classify(&l.account),
                        AccountType::Revenue | AccountType::Expense
                    )
                });

                if touches_settlement && touches_deferred_rev && !has_pnl_lines && !touches_ar_or_ap {
                    for l in &entry.lines {
                        if is_cash_basis_deferred_revenue(catalog, &l.account) {
                            let def_net = l.functional_credit - l.functional_debit;
                            if !def_net.is_zero() {
                                entry_cash_lines.push(RecognizedPnlLine {
                                    entry_id: entry.id.clone(),
                                    source_id: None,
                                    account: resolve_prepayment_rev_acct(entry),
                                    signed_amount: def_net,
                                    dimensions: l.dimensions.clone(),
                                    cost_center: l.cost_center.clone(),
                                    wbs: l.wbs.clone(),
                                    is_revenue: true,
                                    quantity: None,
                                    unit: None,
                                });
                                if compute_bs {
                                    *liabilities
                                        .entry(l.account.clone())
                                        .or_insert(Decimal::ZERO) -= def_net;
                                }
                            }
                        }
                    }
                } else if (touches_settlement || entry.reverses_entry_id.is_some())
                    && touches_ar_or_ap
                    && !has_pnl_lines
                {
                    for (is_ar, orig_id, orig_grand, settled_amt, sign) in
                        gl_tracer.trace_settlement(entry, catalog)
                    {
                        if let Some(&orig_je) = entries_by_id.get(&orig_id) {
                            let mut traced = Vec::new();
                            trace_originating(&mut traced, entry, orig_je, settled_amt, orig_grand, sign);
                            if compute_bs {
                                let ni = pnl_lines_net_income(&traced);
                                if !ni.is_zero() {
                                    if is_ar {
                                        let a = find_cash_basis_ar_account(entry, Some(orig_je), engine.coa(), catalog);
                                        *assets.entry(a).or_insert(Decimal::ZERO) += ni;
                                    } else {
                                        let a = find_cash_basis_ap_account(entry, Some(orig_je), engine.coa(), catalog);
                                        *liabilities.entry(a).or_insert(Decimal::ZERO) -= ni;
                                    }
                                }
                            }
                            entry_cash_lines.extend(traced);
                        }
                    }
                } else {
                    let touches_accrual_subledger = touches_ar_or_ap || touches_deferred_rev;
                    let is_owner_capital_acct = |code: &AccountCode| -> bool {
                        if matches!(code.as_str(), accounts::COMMON_STOCK | "3100") {
                            return true;
                        }
                        catalog.get(code).is_some_and(|a| {
                            a.role == AccountRole::Equity
                                && !matches!(a.code.as_str(), accounts::RETAINED_EARNINGS | "3900")
                                && {
                                    let lc = a.name.to_ascii_lowercase();
                                    lc.contains("owner")
                                        && (lc.contains("capital")
                                            || lc.contains("paid")
                                            || lc.contains("contribution"))
                                }
                        })
                    };
                    let touches_excluded_equity = entry.lines.iter().any(|l| {
                        matches!(l.account.as_str(), accounts::RETAINED_EARNINGS | "3900")
                            || (l.account.as_str() != accounts::COMMON_STOCK
                                && catalog.get(&l.account).is_some_and(|a| {
                                    a.name
                                        .to_ascii_lowercase()
                                        .contains("opening balance equity")
                                }))
                    });
                    let touches_opening_equity = entry.lines.iter().any(|l| {
                        matches!(
                            l.account.as_str(),
                            accounts::COMMON_STOCK | accounts::RETAINED_EARNINGS | "3900"
                        ) || catalog.get(&l.account).is_some_and(|a| {
                            a.name
                                .to_ascii_lowercase()
                                .contains("opening balance equity")
                        })
                    });
                    let is_owner_paid_entry_shape = |e: &JournalEntry| -> bool {
                        let credits_owner_capital = e.lines.iter().any(|l| {
                            is_owner_capital_acct(&l.account) && l.functional_credit > Decimal::ZERO
                        });
                        if !credits_owner_capital { return false; }
                        if e.id.starts_with("RCPT-JE-") || e.reference.starts_with("RCPT:") || e.reference.starts_with("RCPT-") {
                            return true;
                        }
                        is_manual_or_adjusting_journal(e)
                            && e.lines.iter().any(|l| engine.coa().classify(&l.account) == AccountType::Expense)
                    };
                    let is_owner_paid_expense_entry = !touches_accrual_subledger
                        && !touches_excluded_equity
                        && (is_owner_paid_entry_shape(entry)
                            || entry.reverses_entry_id.as_deref().is_some_and(|orig| {
                                entries_by_id.get(orig).is_some_and(|o| is_owner_paid_entry_shape(o))
                                    || (orig.starts_with("RCPT-JE-")
                                        && entry.lines.iter().any(|l| is_owner_capital_acct(&l.account)))
                            }));
                    let is_fixed_asset_disposal_entry = entry.id.starts_with("FA-DISP-")
                        || entry.reference.starts_with("FA-DISP:")
                        || entry.reverses_entry_id.as_deref().is_some_and(|orig| {
                            orig.starts_with("FA-DISP-")
                                || entries_by_id.get(orig).is_some_and(|o| {
                                    o.id.starts_with("FA-DISP-") || o.reference.starts_with("FA-DISP:")
                                })
                        });
                    let is_pnl_reclass_entry = !entry.lines.is_empty()
                        && entry.lines.iter().all(|l| {
                            matches!(engine.coa().classify(&l.account), AccountType::Revenue | AccountType::Expense)
                        });
                    let is_manual_or_cpa_adjustment = !touches_accrual_subledger
                        && !touches_opening_equity
                        && (is_manual_or_adjusting_journal(entry)
                            || entry.reverses_entry_id.as_deref().is_some_and(|orig| {
                                orig.starts_with("CPA-ADJ-")
                                    || orig.starts_with("AJE-")
                                    || entries_by_id.get(orig).is_some_and(|o| is_manual_or_adjusting_journal(o))
                            }));
                    let is_qualified_patronage_entry = !touches_accrual_subledger
                        && entry.lines.iter().any(|l| {
                            l.account.as_str() == small_biz_accounts::COOP_PATRONAGE_DIVIDENDS
                                || catalog
                                    .get(&l.account)
                                    .is_some_and(|a| a.role == AccountRole::PatronageIncome)
                        })
                        && (entry.lines.iter().any(|l| {
                            l.account.as_str() == small_biz_accounts::COOP_RETAINED_EQUITY
                        }) || entry.id.starts_with("PATR-")
                            || entry.reference.starts_with("PATR:")
                            || entry
                                .reverses_entry_id
                                .as_deref()
                                .is_some_and(|orig| orig.starts_with("PATR-")));
                    let touches_liability = entry
                        .lines
                        .iter()
                        .any(|l| engine.coa().classify(&l.account) == AccountType::Liability);
                    let is_ccc_forfeiture_entry = !touches_accrual_subledger
                        && touches_liability
                        && entry.lines.iter().any(|l| {
                            if matches!(
                                l.account.as_str(),
                                small_biz_accounts::CCC_COMMODITY_LOANS | "4151" | "4152"
                            ) {
                                return true;
                            }
                            let hint_matches = |s: &str| {
                                let lc = s.to_ascii_lowercase();
                                lc.contains("ccc")
                                    && (lc.contains("forfeit")
                                        || lc.contains("5b")
                                        || lc.contains("5c"))
                            };
                            catalog
                                .get(&l.account)
                                .and_then(|a| a.tax_line_hint.as_deref())
                                .is_some_and(hint_matches)
                                || l.dimensions
                                    .as_ref()
                                    .and_then(|d| d.tax_line_hint.as_deref())
                                    .is_some_and(hint_matches)
                        });
                    let (deferred_tax_lines, settled_tax_lines, tax_liab_bs_deltas) =
                        payroll_tax_tracer.process_entry(entry, touches_settlement);
                    entry_cash_lines.extend(settled_tax_lines);
                    for (_, _, orig_grand, settled_amt, r_sign) in
                        gl_tracer.settle_deferred_origin_if_prepaid(entry)
                    {
                        trace_originating(&mut entry_cash_lines, entry, entry, settled_amt, orig_grand, r_sign);
                    }
                    for (line_idx, l) in entry.lines.iter().enumerate() {
                        let acct_type = engine.coa().classify(&l.account);
                        if !matches!(acct_type, AccountType::Revenue | AccountType::Expense) {
                            continue;
                        }
                        let include = touches_settlement
                            || is_pnl_reclass_entry
                            || is_manual_or_cpa_adjustment
                            || is_owner_paid_expense_entry
                            || is_qualified_patronage_entry
                            || is_ccc_forfeiture_entry
                            || is_fixed_asset_disposal_entry
                            || is_non_cash_tax_deduction(&l.account)
                            || is_inventory_cogs_line(&l.account);
                        if !include {
                            continue;
                        }
                        let deferred = deferred_tax_lines.get(&line_idx).copied().unwrap_or(Decimal::ZERO);
                        let signed = match acct_type {
                            AccountType::Revenue => l.functional_credit - l.functional_debit,
                            AccountType::Expense => (l.functional_debit - l.functional_credit) - deferred,
                            _ => Decimal::ZERO,
                        };
                        if !signed.is_zero() {
                            let is_rev = acct_type == AccountType::Revenue;
                            let (qty, unit) = extract_line_physical_qty(l.dimensions.as_ref(), is_rev);
                            entry_cash_lines.push(RecognizedPnlLine {
                                entry_id: entry.id.clone(), source_id: None, account: l.account.clone(),
                                signed_amount: signed, dimensions: l.dimensions.clone(),
                                cost_center: l.cost_center.clone(), wbs: l.wbs.clone(), is_revenue: is_rev,
                                quantity: qty.map(|q| if is_rev && signed < Decimal::ZERO { -q.abs() } else { q }),
                                unit,
                            });
                        }
                    }
                    if compute_bs {
                        let entry_cash_ni = pnl_lines_net_income(&entry_cash_lines);
                        let mut residual = entry_accrual_ni - entry_cash_ni;
                        for (acct, delta) in tax_liab_bs_deltas {
                            *liabilities.entry(acct).or_insert(Decimal::ZERO) += delta;
                            residual -= delta;
                        }
                        apply_branch5_bs_residual(
                            entry, engine.coa(), catalog, residual, entry_cash_ni, ccy,
                            &mut assets, &mut liabilities, &mut equity_accounts,
                        );
                    }
                }
            }
        }

        if in_window {
            pnl_lines.extend(entry_cash_lines);
        } else if compute_bs {
            prior_cash_net_income += pnl_lines_net_income(&entry_cash_lines);
        }
    }

    Ok(CashBasisLedgerEval {
        pnl_lines,
        prior_cash_net_income,
        assets,
        liabilities,
        equity_accounts,
    })
}

pub(crate) fn collect_cash_basis_pnl_lines(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<Vec<RecognizedPnlLine>> {
    let catalog = load_accounts_catalog(ws)?;
    let engine = build_finance_engine(ws)?;
    Ok(evaluate_cash_basis_ledger(ws, &engine, &catalog, from, to, false)?.pnl_lines)
}

/// Canonical Cash-Basis Income Statement shared by live Books reports and the CPA Accountant ZIP.
pub fn compute_cash_basis_income_statement(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<IncomeStatement> {
    let engine = build_finance_engine(ws)?;
    let lines = collect_cash_basis_pnl_lines(ws, from, to)?;
    let mut account_balances: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for l in lines {
        *account_balances.entry(l.account).or_insert(Decimal::ZERO) += l.signed_amount;
    }
    account_balances.retain(|_, v| !v.is_zero());
    Ok(build_income_statement_from_accounts(
        ws.company().clone(),
        from,
        to,
        ws.currency(),
        engine.coa(),
        account_balances,
    ))
}

pub(super) fn collect_accrual_pnl_lines(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
) -> ErpResult<Vec<RecognizedPnlLine>> {
    let engine = build_finance_engine(ws)?;
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;
    let mut out = Vec::new();
    for entry in entries {
        if entry.posting_date < from
            || entry.posting_date > to
            || bomcad_finance::is_year_end_closing_entry(&entry, engine.coa())
        {
            continue;
        }
        for l in entry.lines {
            let acct_type = engine.coa().classify(&l.account);
            let signed = match acct_type {
                AccountType::Revenue => l.functional_credit - l.functional_debit,
                AccountType::Expense => l.functional_debit - l.functional_credit,
                _ => continue,
            };
            if !signed.is_zero() {
                let is_rev = acct_type == AccountType::Revenue;
                let (qty, unit) = extract_line_physical_qty(l.dimensions.as_ref(), is_rev);
                out.push(RecognizedPnlLine {
                    entry_id: entry.id.clone(),
                    source_id: None,
                    account: l.account,
                    signed_amount: signed,
                    dimensions: l.dimensions,
                    cost_center: l.cost_center,
                    wbs: l.wbs,
                    is_revenue: is_rev,
                    quantity: qty.map(|q| if is_rev && signed < Decimal::ZERO { -q.abs() } else { q }),
                    unit,
                });
            }
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
pub(crate) struct AccountActivityRequest {
    pub(super) account: AccountCode,
    pub(super) basis: AccountingBasis,
    pub(super) from: NaiveDate,
    pub(super) to: NaiveDate,
}

#[derive(Serialize)]
pub(crate) struct AccountPosting {
    pub(super) entry: JournalEntryView,
    #[serde(with = "rust_decimal::serde::str")]
    pub(super) amount: Decimal,
    pub(super) sources: Vec<SettledSource>,
}

#[derive(Serialize)]
pub(super) struct SettledSource {
    pub(super) entry: JournalEntryView,
    #[serde(with = "rust_decimal::serde::str")]
    pub(super) amount: Decimal,
}

/// The recognition date belongs to the payment. Its source bill or invoice may predate the report.
pub(crate) fn account_activity(
    ws: &BooksWorkspace,
    req: AccountActivityRequest,
) -> ErpResult<Vec<AccountPosting>> {
    if req.to < req.from {
        return Err(ErpError::Validation("Choose an end date on or after the start date.".into()));
    }
    let lines = match req.basis {
        AccountingBasis::Cash => collect_cash_basis_pnl_lines(ws, req.from, req.to)?,
        AccountingBasis::Accrual => collect_accrual_pnl_lines(ws, req.from, req.to)?,
    };
    let mut amounts: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut sources: BTreeMap<String, BTreeMap<String, Decimal>> = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for line in lines.into_iter().filter(|l| l.account == req.account) {
        ids.insert(line.entry_id.clone());
        *amounts.entry(line.entry_id.clone()).or_default() += line.signed_amount;
        if let Some(id) = line.source_id {
            ids.insert(id.clone());
            *sources.entry(line.entry_id).or_default().entry(id).or_default() += line.signed_amount;
        }
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let entries = journal_rows(ws, &JournalListRequest::default(), Some(&ids))?.entries;
    let by_id: BTreeMap<_, _> = entries.iter().map(|e| (&e.id, e)).collect();
    let mut postings = Vec::new();
    for entry in &entries {
        let Some(amount) = amounts.remove(&entry.id) else { continue };
        let mut settled = Vec::new();
        for (id, amount) in sources.remove(&entry.id).unwrap_or_default() {
            let source = by_id.get(&id).ok_or_else(|| ErpError::NotFound(id.clone()))?;
            settled.push(SettledSource { entry: (*source).clone(), amount });
        }
        postings.push(AccountPosting { entry: entry.clone(), amount, sources: settled });
    }
    Ok(postings)
}

pub(super) fn extract_dimension_value(line: &RecognizedPnlLine, key: &str) -> String {
    let k = key.trim().to_ascii_lowercase();
    let val = match k.as_str() {
        "enterprise" => line.dimensions.as_ref().and_then(|d| d.enterprise.as_deref()),
        "class" => line.dimensions.as_ref().and_then(|d| d.class.as_deref()),
        "field_tract" | "field" | "tract" => {
            line.dimensions.as_ref().and_then(|d| d.field_tract.as_deref())
        }
        "job_id" | "job" => line.dimensions.as_ref().and_then(|d| d.job_id.as_deref()),
        "property_id" | "property" => {
            line.dimensions.as_ref().and_then(|d| d.property_id.as_deref())
        }
        "crew_id" | "crew" => line.dimensions.as_ref().and_then(|d| d.crew_id.as_deref()),
        "tax_line_hint" => {
            line.dimensions.as_ref().and_then(|d| d.tax_line_hint.as_deref())
        }
        "cost_center" => line.cost_center.as_ref().map(|c| c.as_str()),
        "wbs" => line.wbs.as_ref().map(|w| w.as_str()),
        _ => line
            .dimensions
            .as_ref()
            .and_then(|d| d.custom.get(key.trim()).map(String::as_str)),
    };
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unassigned")
        .to_string()
}

/// Computes Profit & Loss grouped by an analytical dimension (`enterprise`, `class`, `field_tract`,
/// `job_id`, `property_id`, `crew_id`, `cost_center`, `wbs`, or custom tag) under either Accrual
/// or true IRS Cash basis, reconciling column sums to the total Income Statement.
pub fn dimension_profit_and_loss(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    basis: AccountingBasis,
    dimension_key: &str,
) -> ErpResult<DimensionProfitAndLossReport> {
    if to < from {
        return Err(ErpError::Validation(format!(
            "dimension P&L end date {to} precedes start date {from}"
        )));
    }
    let clean_key = dimension_key.trim();
    if clean_key.is_empty() {
        return Err(ErpError::Validation(
            "dimension_key must not be empty".into(),
        ));
    }

    let engine = build_finance_engine(ws)?;
    let lines = match basis {
        AccountingBasis::Accrual => collect_accrual_pnl_lines(ws, from, to)?,
        AccountingBasis::Cash => collect_cash_basis_pnl_lines(ws, from, to)?,
    };

    #[derive(Default)]
    struct DimPhysAcc {
        rev_qty: Decimal,
        rev_unit: Option<String>,
        exp_qty: Decimal,
        exp_unit: Option<String>,
    }

    let mut by_dim: BTreeMap<String, BTreeMap<AccountCode, Decimal>> = BTreeMap::new();
    let mut phys_by_dim: BTreeMap<String, DimPhysAcc> = BTreeMap::new();
    let mut total_balances: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for line in &lines {
        let dim_val = extract_dimension_value(line, clean_key);
        *by_dim
            .entry(dim_val.clone())
            .or_default()
            .entry(line.account.clone())
            .or_insert(Decimal::ZERO) += line.signed_amount;
        if let Some(q) = line.quantity {
            let acc = phys_by_dim.entry(dim_val).or_default();
            if line.is_revenue {
                acc.rev_qty += q;
                if acc.rev_unit.is_none() {
                    acc.rev_unit = line.unit.clone();
                }
            } else {
                acc.exp_qty += q;
                if acc.exp_unit.is_none() {
                    acc.exp_unit = line.unit.clone();
                }
            }
        }
        *total_balances
            .entry(line.account.clone())
            .or_insert(Decimal::ZERO) += line.signed_amount;
    }

    // Harvest livestock head counts (disposed/culled head or active herd head) by enterprise tag.
    let mut livestock_sold_by_dim: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut livestock_herd_by_dim: BTreeMap<String, Decimal> = BTreeMap::new();
    if clean_key.eq_ignore_ascii_case("enterprise")
        && let Ok(assets) = list_fixed_assets(ws)
    {
        let dim_keys_lower: BTreeMap<String, String> = by_dim
            .keys()
            .map(|k| (k.to_ascii_lowercase(), k.clone()))
            .collect();
        for asset in assets {
            if asset.livestock_class == LivestockClass::None && asset.head_count.is_none() {
                continue;
            }
            let Some(raw_ent) = asset
                .enterprise_tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let target_key = dim_keys_lower
                .get(&raw_ent.to_ascii_lowercase())
                .cloned()
                .unwrap_or_else(|| raw_ent.to_string());
            if !by_dim.contains_key(&target_key) {
                continue;
            }
            let mut sold_head = 0u64;
            for d in &asset.partial_disposals {
                if d.disposal_date >= from
                    && d.disposal_date <= to
                    && let Some(hc) = d.culled_head_count
                {
                    sold_head += u64::from(hc);
                }
            }
            if let Some(ref d) = asset.disposal
                && d.disposal_date >= from
                && d.disposal_date <= to
                && let Some(hc) = d.culled_head_count.or(asset.head_count)
            {
                sold_head += u64::from(hc);
            }
            if sold_head > 0 {
                *livestock_sold_by_dim
                    .entry(target_key)
                    .or_insert(Decimal::ZERO) += Decimal::from(sold_head);
            } else if asset.in_service_date <= to
                && let Some(hc) = asset.remaining_head_count.or(asset.head_count)
                && hc > 0
            {
                *livestock_herd_by_dim
                    .entry(target_key)
                    .or_insert(Decimal::ZERO) += Decimal::from(hc);
            }
        }
    }

    let enterprise_acres_map: BTreeMap<String, Decimal> = if clean_key
        .eq_ignore_ascii_case("enterprise")
        || clean_key.eq_ignore_ascii_case("field_tract")
    {
        list_enterprise_acres(ws)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|rec| {
                let parsed = rec.acres.trim().parse::<Decimal>().ok()?;
                if parsed > Decimal::ZERO {
                    Some((rec.enterprise.trim().to_ascii_lowercase(), parsed))
                } else {
                    None
                }
            })
            .collect()
    } else {
        BTreeMap::new()
    };

    let mut columns = Vec::with_capacity(by_dim.len());
    for (dim_val, mut accts) in by_dim {
        accts.retain(|_, v| !v.is_zero());
        let stmt = build_income_statement_from_accounts(
            ws.company().clone(),
            from,
            to,
            ws.currency(),
            engine.coa(),
            accts.clone(),
        );
        let phys = phys_by_dim.get(&dim_val);
        let sold_head = livestock_sold_by_dim
            .get(&dim_val)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let herd_head = livestock_herd_by_dim
            .get(&dim_val)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let (physical_qty, physical_unit) = if let Some(p) = phys
            && p.rev_qty > Decimal::ZERO
        {
            (Some(p.rev_qty.normalize()), p.rev_unit.clone())
        } else if sold_head > Decimal::ZERO {
            (Some(sold_head.normalize()), Some("head".to_string()))
        } else if let Some(p) = phys
            && p.exp_qty > Decimal::ZERO
        {
            (Some(p.exp_qty.normalize()), p.exp_unit.clone())
        } else if herd_head > Decimal::ZERO {
            (Some(herd_head.normalize()), Some("head".to_string()))
        } else {
            (None, None)
        };
        let avg_price_per_unit = match physical_qty {
            Some(q) if q > Decimal::ZERO && stmt.total_revenue > Decimal::ZERO => {
                let raw = (stmt.total_revenue / q)
                    .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven);
                let clean = if (raw * Decimal::from(100)).fract().is_zero() {
                    raw.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
                } else {
                    raw
                };
                Some(clean)
            }
            _ => None,
        };
        let (acres, revenue_per_acre, expense_per_acre, net_per_acre) = match enterprise_acres_map
            .get(&dim_val.trim().to_ascii_lowercase())
            .copied()
        {
            Some(ac) if ac > Decimal::ZERO => {
                let ccy = ws.currency();
                let total_exp = stmt.total_cogs + stmt.total_opex + stmt.total_variances;
                (
                    Some(ac.normalize().to_string()),
                    Some(format!("{:.2}", round_ccy(stmt.total_revenue / ac, ccy))),
                    Some(format!("{:.2}", round_ccy(total_exp / ac, ccy))),
                    Some(format!("{:.2}", round_ccy(stmt.net_income / ac, ccy))),
                )
            }
            _ => (None, None, None, None),
        };
        columns.push(DimensionPnlColumn {
            dimension_value: dim_val,
            total_revenue: stmt.total_revenue,
            total_cogs: stmt.total_cogs,
            gross_margin: stmt.gross_margin,
            total_operating_expenses: stmt.total_opex + stmt.total_variances,
            net_income: stmt.net_income,
            physical_qty,
            physical_unit,
            avg_price_per_unit,
            acres,
            revenue_per_acre,
            expense_per_acre,
            net_per_acre,
            account_balances: accts,
            income_statement: stmt,
        });
    }

    total_balances.retain(|_, v| !v.is_zero());
    let total = build_income_statement_from_accounts(
        ws.company().clone(),
        from,
        to,
        ws.currency(),
        engine.coa(),
        total_balances,
    );

    Ok(DimensionProfitAndLossReport {
        company: ws.company().to_string(),
        from,
        to,
        basis,
        dimension_key: clean_key.to_string(),
        currency: ws.currency(),
        columns,
        total,
    })
}

