//! Balance Sheet, Trial Balance, General Ledger, COGS, aging, and check register CSV builders.

use super::*;

// =============================================================================
// 03 — Balance Sheet CSV
// =============================================================================

pub(super) fn build_balance_sheet_csv(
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

pub(super) fn build_trial_balance_csv(tb: &bomcad_finance::TrialBalance) -> ErpResult<String> {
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
pub(super) struct GlEnrichment {
    pub(super) payee_by_je: BTreeMap<String, String>,
    pub(super) check_no_by_je: BTreeMap<String, String>,
    pub(super) doc_num_by_je: BTreeMap<String, String>,
    pub(super) due_date_by_je: BTreeMap<String, NaiveDate>,
    pub(super) settled_doc_by_je: BTreeMap<String, Vec<String>>,
    pub(super) receipt_id_by_je: BTreeMap<String, String>,
}

pub(super) fn build_gl_enrichment(
    ws: &BooksWorkspace,
    entries: &[JournalEntry],
) -> ErpResult<GlEnrichment> {
    let mut enrich = GlEnrichment::default();

    // 1. Vendor bills & AP bill payments.
    if let Ok(bills) = list_vendor_bills(ws, NaiveDate::MAX) {
        let mut vendor_by_bill: BTreeMap<String, String> = BTreeMap::new();
        let mut display_by_bill: BTreeMap<String, String> = BTreeMap::new();
        for b in &bills.bills {
            let doc_label = if !b.printed_reference.trim().is_empty() {
                b.printed_reference.trim().to_string()
            } else {
                b.bill_id.clone()
            };
            enrich
                .payee_by_je
                .entry(b.journal_entry_id.clone())
                .or_insert_with(|| b.vendor_name.clone());
            enrich
                .doc_num_by_je
                .entry(b.journal_entry_id.clone())
                .or_insert_with(|| doc_label.clone());
            enrich
                .due_date_by_je
                .entry(b.journal_entry_id.clone())
                .or_insert(b.due_date);
            if let Some(ref gr_id) = b.receipt_id
                && !gr_id.trim().is_empty()
            {
                enrich
                    .receipt_id_by_je
                    .entry(b.journal_entry_id.clone())
                    .or_insert_with(|| gr_id.trim().to_string());
            }
            vendor_by_bill.insert(b.internal_bill_id.clone(), b.vendor_name.clone());
            vendor_by_bill.entry(b.bill_id.clone()).or_insert_with(|| b.vendor_name.clone());
            display_by_bill.insert(b.internal_bill_id.clone(), doc_label.clone());
            display_by_bill.entry(b.bill_id.clone()).or_insert(doc_label);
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
                        .get("invoice_id")
                        .or_else(|| ev.payload.get("bill_id"))
                        .or_else(|| ev.payload.get("document_id"))
                        .and_then(|v| v.as_str());
                    if let Some(br) = bill_ref {
                        if let Some(vname) = vendor_by_bill.get(br) {
                            enrich
                                .payee_by_je
                                .entry(je_id.to_string())
                                .or_insert_with(|| vname.clone());
                        }
                        if ev.event_type == "ap.payment_posted" {
                            let settled = display_by_bill
                                .get(br)
                                .cloned()
                                .unwrap_or_else(|| br.to_string());
                            let list = enrich
                                .settled_doc_by_je
                                .entry(je_id.to_string())
                                .or_default();
                            if !list.contains(&settled) {
                                list.push(settled);
                            }
                            if let Some(pid) = ev.payload.get("payment_id").and_then(|v| v.as_str()) {
                                enrich
                                    .doc_num_by_je
                                    .entry(je_id.to_string())
                                    .or_insert_with(|| pid.to_string());
                            }
                        }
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
            enrich
                .doc_num_by_je
                .entry(inv.journal_entry_id.clone())
                .or_insert_with(|| inv.invoice_id.clone());
            enrich
                .due_date_by_je
                .entry(inv.journal_entry_id.clone())
                .or_insert(inv.due_date);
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
                    if let Some(ir) = inv_ref {
                        if let Some(cname) = cust_by_inv.get(ir) {
                            enrich
                                .payee_by_je
                                .entry(je_id.to_string())
                                .or_insert_with(|| cname.clone());
                        }
                        if ev.event_type == "ar.receipt_posted" {
                            let list = enrich
                                .settled_doc_by_je
                                .entry(je_id.to_string())
                                .or_default();
                            if !list.iter().any(|s| s == ir) {
                                list.push(ir.to_string());
                            }
                            if let Some(rid) = ev.payload.get("receipt_id").and_then(|v| v.as_str()) {
                                enrich
                                    .doc_num_by_je
                                    .entry(je_id.to_string())
                                    .or_insert_with(|| rid.to_string());
                            }
                        }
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

    // 3b. Customer deposits and deposit recognitions preserve customer name on IIF/GL export.
    if let Ok(deposits) = crate::builds_sales::list_customer_deposits(ws) {
        for dep in deposits {
            if !dep.customer_name.trim().is_empty() {
                enrich
                    .payee_by_je
                    .entry(dep.journal_entry_id.clone())
                    .or_insert_with(|| dep.customer_name.clone());
                for rec in dep.recognitions {
                    enrich
                        .payee_by_je
                        .entry(rec.journal_entry_id)
                        .or_insert_with(|| dep.customer_name.clone());
                }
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

pub(super) fn format_class_enterprise(line: &JournalLine) -> String {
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

pub(super) fn build_gl_detail_csv(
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

pub(super) fn build_cogs_rollforward_csv(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    coa: &bomcad_finance::ChartOfAccounts,
    statements: &crate::reports::BooksFinancialStatements,
    entries: &[JournalEntry],
) -> ErpResult<(String, Decimal)> {
    let costs = inventory_costs::rollforward(ws, catalog, coa, statements, entries)?;
    let goods_available = costs.opening + costs.purchases + costs.labor + costs.other + costs.direct;
    let calculated_cogs = goods_available - costs.ending;
    let gl_cogs = statements.income_statement.total_cogs;
    let variance = calculated_cogs - gl_cogs;

    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record(["line_item", "form_reference", "amount", "notes"])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;

    let rows: &[(&str, &str, Decimal, &str)] = &[
        (
            "Beginning Inventory",
            "Form 1125-A Line 1 / Schedule C Line 35",
            costs.opening,
            "Prior closing inventory plus opening balances recorded during the period",
        ),
        (
            "Purchases (Materials & Merchandise)",
            "Form 1125-A Line 2 / Schedule C Line 36",
            costs.purchases,
            "Inventory received less supplier returns and refunds",
        ),
        (
            "Cost of Direct Labor",
            "Form 1125-A Line 3 / Schedule C Line 37",
            costs.labor,
            "Direct labor added to inventory, net of reversals",
        ),
        (
            "Subcontract, Overhead & Production Variances",
            "Form 1125-A Line 5 / Schedule C Line 38-39",
            costs.other,
            "Overhead added to inventory and subcontract costs expensed directly",
        ),
        (
            "Direct Costs Expensed Without Inventory",
            "",
            costs.direct,
            "Other costs posted directly to cost of goods sold, less refunds and reversals",
        ),
        (
            "Goods Available for Sale",
            "Form 1125-A Line 6 / Schedule C Line 40",
            goods_available,
            "Beginning inventory plus purchases and direct costs",
        ),
        (
            "Less: Ending Inventory",
            "Form 1125-A Line 7 / Schedule C Line 41",
            costs.ending,
            "Closing inventory includes customer returns restored to stock at cost",
        ),
        (
            "Calculated Cost of Goods Sold (Rollforward)",
            "Form 1125-A Line 8 / Schedule C Line 42",
            calculated_cogs,
            "Goods Available for Sale minus Ending Inventory",
        ),
        (
            "GL Recorded Cost of Goods Sold",
            "Income Statement",
            gl_cogs,
            "All accounts in the income statement’s cost of goods sold section",
        ),
        (
            "Rollforward vs GL Variance",
            "Reconciliation Check",
            variance,
            "Calculated less recorded cost of goods sold, including stock changes posted elsewhere",
        ),
    ];

    for &(item, form_ref, amt, note) in rows {
        wtr.write_record([item, form_ref, &fmt_money_2(amt), note])
            .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    let mut residual_variance = variance;
    if !costs.variance_bridge.is_empty() {
        let mut bridged_total = Decimal::ZERO;
        for (code, amt) in &costs.variance_bridge {
            let name = catalog
                .get(code)
                .map(|a| a.name.as_str())
                .unwrap_or(code.as_str());
            bridged_total += *amt;
            wtr.write_record([
                &format!("Less: P&L Variance Bridge — {} {}", code.as_str(), name),
                &format!("Income Statement Variance Section ({})", code.as_str()),
                &fmt_money_2(-*amt),
                "Inventory-offsetting production or scrap variance reported in P&L Variance section rather than COGS",
            ])
            .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
        }
        residual_variance = variance - bridged_total;
        wtr.write_record([
            "Unexplained Rollforward Variance After P&L Bridge",
            "Reconciliation Check",
            &fmt_money_2(residual_variance),
            "Residual difference not accounted for by P&L production or scrap variance accounts",
        ])
        .map_err(|e| ErpError::Storage(format!("csv write error: {e}")))?;
    }

    Ok((csv_into_string(wtr)?, residual_variance.round_dp(2)))
}

pub(super) fn build_schedule_f_csv(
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

pub(super) fn build_1099_summary_csv(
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
    {
        let (summary_1099, summary_jes) = collect_1099_summary_and_journals(ws, from..=to)?;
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

pub(super) fn mask_tin(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 {
        format!("***-**-{}", &digits[digits.len() - 4..])
    } else if raw.trim().is_empty() {
        "W-9 REQUIRED".into()
    } else {
        "***-**-****".into()
    }
}

