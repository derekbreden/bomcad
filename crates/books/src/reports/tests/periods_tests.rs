use super::*;

#[test]
fn cash_basis_schedule_f_includes_manual_bs_to_pnl_adjusting_entries_without_secret_prefix() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    let dir = tempfile::TempDir::new().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("SFADJ");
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

    let post = |entry_id: &str,
                date: NaiveDate,
                reference: &str,
                p13: bool,
                dr_acct: &str,
                cr_acct: &str,
                amt: &str| {
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: entry_id.into(),
                date,
                reference: reference.into(),
                memo: reference.into(),
                period_13_adjustment: p13,
                lines: vec![
                    ManualJournalLineInput {
                        account: dr_acct.into(),
                        debit: Some(dec(amt)),
                        credit: None,
                        memo: format!("Dr {dr_acct}"),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                        ..Default::default()
                    },
                    ManualJournalLineInput {
                        account: cr_acct.into(),
                        debit: None,
                        credit: Some(dec(amt)),
                        memo: format!("Cr {cr_acct}"),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                        ..Default::default()
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap()
    };

    // Cash expenses paid from farm checking during 2026.
    post("CASH-REPAIR", d(2026, 6, 15), "CHK-101", false, "6250", "1100", "8000.00");
    post("CASH-SUPPLIES", d(2026, 7, 10), "CHK-102", false, "6280", "1100", "1500.00");
    post("CASH-INTEREST", d(2026, 8, 12), "CHK-103", false, "6215", "1100", "900.00");

    // Manual BS-to-P&L adjustments with ordinary references (no CPA-ADJ/AJE prefix).
    let p13 = post("YE-2026-01", d(2026, 12, 31), "YE-2026-01", true, "1500", "6250", "5000.00");
    assert_eq!(p13.entry.period.period, 13);
    post("RECLASS-1", d(2026, 11, 20), "RECLASS-1", false, "3300", "6280", "450.00");
    post("LOAN-RECLASS-1", d(2026, 12, 15), "LOAN-ADJ", false, "2520", "6215", "300.00");

    // Accrual-only AR/AP/Deferred Revenue entries remain excluded on cash basis.
    post("UNPAID-AR-1", d(2026, 12, 20), "INV-900", false, "1200", "4120", "4000.00");
    post("UNPAID-AP-1", d(2026, 12, 20), "BILL-900", false, "6170", "2100", "1800.00");
    post("DEF-REV-1", d(2026, 12, 20), "DEF-900", false, "2400", "4180", "750.00");

    let sf = build_schedule_f_report(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        AccountingBasis::Cash,
    )
    .unwrap();
    let line_amt = |report: &ScheduleFReport, code: &str| {
        report
            .part_i_income
            .iter()
            .chain(report.part_ii_expenses.iter())
            .find(|l| l.line == code)
            .map(|l| l.amount)
            .unwrap_or(Decimal::ZERO)
    };
    assert_eq!(line_amt(&sf, "25"), dec("3000.00"));
    assert_eq!(line_amt(&sf, "28"), dec("1050.00"));
    assert_eq!(line_amt(&sf, "21b"), dec("600.00"));
    assert_eq!(line_amt(&sf, "2"), Decimal::ZERO);
    assert_eq!(line_amt(&sf, "17"), Decimal::ZERO);
    assert_eq!(line_amt(&sf, "8"), Decimal::ZERO);

    // Reversing a manual BS-to-P&L adjustment restores the cash-basis balance.
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: "RECLASS-1".into(),
            date: d(2026, 12, 31),
            reason: "Remove personal-use reclass".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let sf_after = build_schedule_f_report(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        AccountingBasis::Cash,
    )
    .unwrap();
    assert_eq!(line_amt(&sf_after, "28"), dec("1500.00"));
}

#[test]
fn reverse_journal_enforces_statement_match_and_paper_reconciliation_locks() {
    use crate::banking::{
        ImportStatementRequest, MatchLineRequest, PaperReconcileCompleteRequest,
        PaperReconcileReopenRequest, PaperReconcileToggleRequest, RawStatementLine,
        StatementFormat, import_statement, list_statement_lines, match_statement_line,
        paper_reconcile_complete, paper_reconcile_reopen, paper_reconcile_toggle,
        unmatch_statement_line, UnmatchLineRequest,
    };

    let tmp = tempfile::tempdir().unwrap();
    let ws = books(tmp.path(), "REVLOCK", "Reconcile Lock Farms LLC");

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-LOCK".into(),
            date: d(2026, 6, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("10000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("10000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    let post_cash_expense = |entry_id: &str, date: NaiveDate, amt: &str| {
        post_manual_journal(
            &ws,
            PostManualJournalRequest {
                entry_id: entry_id.into(),
                date,
                reference: entry_id.into(),
                memo: "Farm supplies".into(),
                period_13_adjustment: false,
                lines: vec![
                    ManualJournalLineInput {
                        account: "6400".into(),
                        debit: Some(dec(amt)),
                        credit: None,
                        memo: "Supplies".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                        ..Default::default()
                    },
                    ManualJournalLineInput {
                        account: "1100".into(),
                        debit: None,
                        credit: Some(dec(amt)),
                        memo: "Checking".into(),
                        dimensions: None,
                        cost_center: None,
                        wbs: None,
                        ..Default::default()
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap()
    };

    post_cash_expense("JE-LOCK-STMT", d(2026, 6, 5), "250.00");
    post_cash_expense("JE-LOCK-PAPER", d(2026, 6, 10), "400.00");

    // 1. Bank statement line match blocks reversal until unmatched.
    import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::JsonLines,
            source_label: "june-bank.json".into(),
            sign_convention: None,
            statement_id: Some("STMT-JUN-2026".into()),
            period_start: Some(d(2026, 6, 1)),
            period_end: Some(d(2026, 6, 30)),
            opening_balance: Some(dec("10000.00")),
            closing_balance: Some(dec("9750.00")),
            raw_content: None,
            lines: vec![RawStatementLine {
                date: d(2026, 6, 5),
                external_id: Some("BANK-250".into()),
                description: "Farm supplies debit".into(),
                amount: dec("-250.00"),
                pending: false,
                replaces_pending_id: None,
                removed: false,
                check_number: None,
            }],
            sign_off: owner(),
        },
    )
    .unwrap();
    let stmt_line_id = list_statement_lines(&ws, "1100").unwrap()[0].line_id.clone();
    match_statement_line(
        &ws,
        MatchLineRequest {
            line_id: stmt_line_id.clone(),
            journal_entry_id: "JE-LOCK-STMT".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let stmt_err = reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: "JE-LOCK-STMT".into(),
            date: d(2026, 6, 12),
            reason: "Attempt reverse while matched".into(),
            sign_off: owner(),
        },
    )
    .unwrap_err();
    assert!(
        matches!(stmt_err, ErpError::Validation(_))
            && stmt_err.to_string().contains(&stmt_line_id)
            && stmt_err.to_string().contains("unmatch"),
        "unexpected statement lock error: {stmt_err}"
    );

    unmatch_statement_line(
        &ws,
        UnmatchLineRequest {
            line_id: stmt_line_id,
            reason: "Reversing entry".into(),
            reverse_created_journal: false,
            reversal_date: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: "JE-LOCK-STMT".into(),
            date: d(2026, 6, 12),
            reason: "Reversed after unmatch".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // 2. Completed paper reconciliation blocks reversal until reopened.
    paper_reconcile_toggle(
        &ws,
        PaperReconcileToggleRequest {
            account_code: "1100".into(),
            statement_date: d(2026, 6, 30),
            journal_entry_id: "JE-LOCK-PAPER".into(),
            cleared: Some(true),
            ending_balance: Some(dec("9600.00")),
            sign_off: owner(),
        },
    )
    .unwrap();
    paper_reconcile_complete(
        &ws,
        PaperReconcileCompleteRequest {
            utc_offset_minutes: None,
            reconciliation_id: Some("PAPER-LOCK-2026".into()),
            account_code: "1100".into(),
            statement_date: d(2026, 6, 30),
            ending_balance: dec("9600.00"),
            opening_balance: None,
            cleared_entry_ids: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    let paper_err = reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: "JE-LOCK-PAPER".into(),
            date: d(2026, 6, 30),
            reason: "Attempt reverse while paper reconciled".into(),
            sign_off: owner(),
        },
    )
    .unwrap_err();
    assert!(
        matches!(paper_err, ErpError::Validation(_))
            && paper_err.to_string().contains("PAPER-LOCK-2026")
            && paper_err.to_string().contains("reopen"),
        "unexpected paper reconciliation lock error: {paper_err}"
    );

    paper_reconcile_reopen(
        &ws,
        PaperReconcileReopenRequest {
            reconciliation_id: "PAPER-LOCK-2026".into(),
            reason: "Correcting reconciled June entry".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: "JE-LOCK-PAPER".into(),
            date: d(2026, 6, 30),
            reason: "Reversed after reopening reconciliation".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
}

#[test]
fn cash_basis_includes_owner_paid_receipts_manual_jes_and_zero_proceeds_asset_writeoffs() {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    use crate::assets_loans::{
        DepreciationMethod, DisposeFixedAssetRequest, RegisterFixedAssetRequest,
        dispose_fixed_asset, register_fixed_asset,
    };
    use crate::receipts::{
        ApproveReceiptRequest, IngestReceiptRequest, ReceiptSplitLine, approve_receipt,
        ingest_receipt,
    };

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("FARMOWN");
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

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-FARMOWN".into(),
            date: d(2026, 1, 1),
            memo: "Opening farm cash".into(),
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

    // Owner-paid shoebox receipt crediting 3000 appears on cash-basis P&L and Schedule F.
    let rcpt = ingest_receipt(
        &ws,
        IngestReceiptRequest {
            filename: "owner-parts.txt".into(),
            mime_type: "text/plain".into(),
            content_base64: None,
            raw_text: Some(
                "John Deere Parts\nDate: 2026-04-12\nHydraulic Hose\nTOTAL $485.00".into(),
            ),
            search_statement_account: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    let approved = approve_receipt(
        &ws,
        ApproveReceiptRequest {
            receipt_id: rcpt.receipt_id,
            date: d(2026, 4, 12),
            vendor: "John Deere Parts".into(),
            paid_from_account: "3000".into(),
            attach_only_to_journal_id: None,
            link_statement_line_id: None,
            splits: vec![ReceiptSplitLine {
                category_account: "6250".into(),
                amount: dec("485.00"),
                job_or_wbs: None,
                memo: "Hydraulic hose paid personally".into(),
            }],
            sign_off: owner(),
        },
    )
    .unwrap();
    let rcpt_je_id = approved.journal_entry_id.unwrap();

    // Manual journal crediting 3000 for an owner-paid expense appears on cash-basis P&L and Schedule F.
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-OWNER-FUEL".into(),
            date: d(2026, 5, 10),
            reference: "OWNER-FUEL-1".into(),
            memo: "Owner paid diesel personally".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6190".into(),
                    debit: Some(dec("315.00")),
                    credit: None,
                    memo: "Off-road diesel".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "3000".into(),
                    debit: None,
                    credit: Some(dec("315.00")),
                    memo: "Owner capital contribution".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Zero-proceeds fixed asset disposal posts 6590 Form 4797 loss with no settlement line.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "AUGER-2024".into(),
            name: "Grain Auger".into(),
            category: "machinery".into(),
            in_service_date: d(2024, 3, 1),
            cost_basis: dec("10000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: Some("1100".into()),
            enterprise_tag: None,
            serial_or_vin: None,
            notes: "Scrapped auger".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let disp = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "SCRAP-AUGER-26".into(),
            asset_id: "AUGER-2024".into(),
            disposal_date: d(2026, 6, 15),
            sale_proceeds: Decimal::ZERO,
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1100".into(),
            post_to_ledger: true,
            is_cattle_or_horse: false,
            notes: "Zero-proceeds write-off".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let disp_je_id = disp.journal_entry_id.unwrap();

    let cash_stmts =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();
    let accrual_stmts = financial_statements(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        AccountingBasis::Accrual,
    )
    .unwrap();

    assert_eq!(
        cash_stmts
            .income_statement
            .account_balances
            .get(&AccountCode::from("6250"))
            .copied(),
        Some(dec("485.00"))
    );
    assert_eq!(
        cash_stmts
            .income_statement
            .account_balances
            .get(&AccountCode::from("6190"))
            .copied(),
        Some(dec("315.00"))
    );
    assert_eq!(
        cash_stmts
            .income_statement
            .account_balances
            .get(&AccountCode::from("6590"))
            .copied(),
        Some(dec("10000.00"))
    );
    assert_eq!(
        cash_stmts.income_statement.total_opex,
        accrual_stmts.income_statement.total_opex
    );
    assert_eq!(
        cash_stmts.income_statement.net_income,
        accrual_stmts.income_statement.net_income
    );
    assert_eq!(cash_stmts.form_4797_net_total, dec("-10000.00"));
    assert_eq!(
        cash_stmts.form_4797_net_total,
        accrual_stmts.form_4797_net_total
    );

    let sf = cash_stmts.schedule_f.as_ref().expect("Schedule F");
    let sf_line = |code: &str| {
        sf.part_ii_expenses
            .iter()
            .find(|l| l.line == code)
            .map(|l| l.amount)
            .unwrap_or(Decimal::ZERO)
    };
    assert_eq!(sf_line("25"), dec("485.00"));
    assert_eq!(sf_line("19"), dec("315.00"));
    assert_eq!(sf.total_farm_expenses_line_33, dec("800.00"));
    assert_eq!(sf.form_4797_net_total, dec("-10000.00"));

    // Reversing all three entries zeroes cash-basis P&L cleanly.
    for je_id in [rcpt_je_id, "JE-OWNER-FUEL".to_string(), disp_je_id] {
        reverse_journal(
            &ws,
            ReverseJournalRequest {
                entry_id: je_id,
                date: d(2026, 6, 30),
                reason: "Reverse test entry".into(),
                sign_off: owner(),
            },
        )
        .unwrap();
    }
    let cash_after = compute_cash_basis_income_statement(&ws, d(2026, 1, 1), d(2026, 12, 31))
        .unwrap();
    assert_eq!(cash_after.total_opex, Decimal::ZERO);
    assert_eq!(cash_after.net_income, Decimal::ZERO);
}

#[test]
fn reverse_journal_on_check_voids_check_reopens_ap_bills_and_clears_1099() {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    use crate::assets_loans::{
        Form1099Type, UpsertVendorTaxProfileRequest, VendorEntityType, compute_1099_summary,
        upsert_vendor_tax_profile,
    };
    use crate::checks::{WriteCheckRequest, write_check};

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("CHKREV");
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

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-CHKREV".into(),
            date: d(2026, 1, 1),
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

    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-FENCE".into(),
            legal_name: "Prairie Fencing LLC".into(),
            tin_or_ein: "47-1234567".into(),
            entity_type: VendorEntityType::Llc,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: None,
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();

    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-FENCE-1".into(),
            date: d(2026, 4, 1),
            due_date: Some(d(2026, 5, 1)),
            vendor_id: "V-FENCE".into(),
            vendor_name: "Prairie Fencing LLC".into(),
            printed_reference: "INV-F-1".into(),
            receipt_id: None,
            offset_account: None,
            description: "Pasture fence repair".into(),
            amount: Some(dec("2500.00")),
            currency: None,
            fx_rate_to_functional: None,
            lines: vec![BillLineInput {
                account_code: "6250".into(),
                amount: dec("2500.00"),
                memo: "Fence posts and labor".into(),
                dimensions: None,
            }],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    let chk = write_check(
        &ws,
        WriteCheckRequest {
            issue_method: None,
            check_id: Some("CHK-1100-1001".into()),
            check_number: Some("1001".into()),
            bank_account_code: "1100".into(),
            date: d(2026, 4, 10),
            payee_vendor_id: Some("V-FENCE".into()),
            payee_name: "Prairie Fencing LLC".into(),
            memo: "Pay fence bill".into(),
            lines: vec![],
            apply_to_bills: vec![],
            apply_to_bill_ids: vec!["BILL-FENCE-1".into()],
            payee_address_lines: vec![],
            bank_name: None,
            micr: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(chk.status, CheckStatus::Issued);
    assert_eq!(
        compute_1099_summary(&ws, 2026).unwrap().total_1099_nec,
        dec("2500.00")
    );
    let bills_before = list_vendor_bills(&ws, d(2026, 4, 30)).unwrap();
    assert_eq!(bills_before.total_open_bills, Decimal::ZERO);

    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: chk.journal_entry_id.clone(),
            date: d(2026, 4, 12),
            reason: "Reversed duplicate check".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let checks_after = list_checks(&ws).unwrap();
    let voided = checks_after
        .iter()
        .find(|c| c.check_id == chk.check_id)
        .expect("check record");
    assert_eq!(voided.status, CheckStatus::Voided);
    assert_eq!(voided.void_date, Some(d(2026, 4, 12)));
    assert_eq!(
        voided.void_journal_entry_id.as_deref(),
        Some(format!("REV-{}", chk.journal_entry_id).as_str())
    );

    let bills_after = list_vendor_bills(&ws, d(2026, 4, 30)).unwrap();
    assert!(bills_after.reconciles_to_gl);
    assert_eq!(bills_after.total_open_bills, dec("2500.00"));
    let reopened = bills_after
        .bills
        .iter()
        .find(|b| b.bill_id == "BILL-FENCE-1")
        .expect("reopened bill");
    assert_eq!(reopened.open_amount, dec("2500.00"));

    let s1099_after = compute_1099_summary(&ws, 2026).unwrap();
    assert_eq!(s1099_after.total_1099_nec, Decimal::ZERO);

    let cash_pl =
        compute_cash_basis_income_statement(&ws, d(2026, 1, 1), d(2026, 12, 31)).unwrap();
    assert_eq!(cash_pl.total_opex, Decimal::ZERO);
    assert_eq!(cash_pl.net_income, Decimal::ZERO);
}

#[test]
fn multi_year_accrual_and_cash_balance_sheets_roll_retained_earnings_and_strip_accrual_subledgers()
{
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("MYFARM");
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

    // 2025 opening capital $50,000, cash grain sale $40,000, cash seed $12,000.
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-MYFARM".into(),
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
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-2025-SALE".into(),
            date: d(2025, 6, 15),
            reference: "CASH-SALE-25".into(),
            memo: "Cash grain sale".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: Some(dec("40000.00")),
                    credit: None,
                    memo: "Deposit".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "4120".into(),
                    debit: None,
                    credit: Some(dec("40000.00")),
                    memo: "Grain sales".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-2025-SEED".into(),
            date: d(2025, 8, 1),
            reference: "CASH-SEED-25".into(),
            memo: "Cash seed purchase".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6260".into(),
                    debit: Some(dec("12000.00")),
                    credit: None,
                    memo: "Seed".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("12000.00")),
                    memo: "Checking".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Unpaid 2025 AR invoice ($18,000) and unpaid 2025 AP bill ($6,000).
    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-2025-DEF".into(),
            date: d(2025, 12, 20),
            due_date: Some(d(2026, 1, 20)),
            customer_id: "C-ELEV".into(),
            customer_name: "Heartland Elevator".into(),
            estimate_id: None,
            customer_po: None,
            revenue_account: None,
            lines: vec![InvoiceLineInput {
                part_id: "CORN".into(),
                description: "Deferred grain contract".into(),
                quantity: dec("4000"),
                unit_price: dec("4.50"),
                is_service: false,
                revenue_account: Some("4120".into()),
                deduction_expense_account: None,
                dimensions: None,
            }],
            dimensions: None,
            tax_amount: None,
            tax_note: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-2025-FERT".into(),
            date: d(2025, 12, 22),
            due_date: Some(d(2026, 1, 22)),
            vendor_id: "V-COOP".into(),
            vendor_name: "Valley Co-op".into(),
            printed_reference: "FERT-25".into(),
            receipt_id: None,
            offset_account: None,
            description: "Fall fertilizer".into(),
            amount: Some(dec("6000.00")),
            currency: None,
            fx_rate_to_functional: None,
            lines: vec![BillLineInput {
                account_code: "6170".into(),
                amount: dec("6000.00"),
                memo: "Fertilizer".into(),
                dimensions: None,
            }],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    let st25_accr =
        financial_statements(&ws, d(2025, 1, 1), d(2025, 12, 31), AccountingBasis::Accrual)
            .unwrap();
    let st25_cash =
        financial_statements(&ws, d(2025, 1, 1), d(2025, 12, 31), AccountingBasis::Cash)
            .unwrap();
    assert_eq!(st25_accr.balance_sheet_basis, AccountingBasis::Accrual);
    assert_eq!(st25_cash.balance_sheet_basis, AccountingBasis::Cash);
    assert_eq!(st25_accr.balance_sheet.asset("1200"), dec("18000.00"));
    assert_eq!(st25_accr.balance_sheet.liability("2100"), dec("6000.00"));
    assert_eq!(st25_accr.balance_sheet.current_period_net_income, dec("40000.00"));
    assert_eq!(st25_cash.balance_sheet.asset("1200"), Decimal::ZERO);
    assert_eq!(st25_cash.balance_sheet.liability("2100"), Decimal::ZERO);
    assert_eq!(st25_cash.balance_sheet.equity(accounts::RETAINED_EARNINGS), Decimal::ZERO);
    assert_eq!(st25_cash.balance_sheet.current_period_net_income, dec("28000.00"));
    assert_eq!(st25_cash.balance_sheet.total_assets, dec("78000.00"));
    assert_eq!(
        st25_cash.balance_sheet.total_assets,
        st25_cash.balance_sheet.total_liabilities + st25_cash.balance_sheet.total_equity
    );

    // 2026: Collect 2025 AR, pay 2025 AP, record 2026 cash activity plus open 2026 AR/AP.
    record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "PMT-2026-AR25".into(),
            invoice_id: "INV-2025-DEF".into(),
            date: d(2026, 1, 15),
            amount: dec("18000.00"),
            deposit_account: "1100".into(),
            tip_amount: None,
            tip_account: None,
            reference: "2025 deferred payment".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-2026-AP25".into(),
            bill_id: "BILL-2025-FERT".into(),
            vendor_id: Some("V-COOP".into()),
            date: d(2026, 1, 20),
            amount: dec("6000.00"),
            pay_from_account: "1100".into(),
            reference: "Pay 2025 fertilizer".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-2026-SALE".into(),
            date: d(2026, 6, 10),
            reference: "CASH-SALE-26".into(),
            memo: "2026 cash grain".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: Some(dec("30000.00")),
                    credit: None,
                    memo: "Deposit".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "4120".into(),
                    debit: None,
                    credit: Some(dec("30000.00")),
                    memo: "Grain sales".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-2026-FERT".into(),
            date: d(2026, 10, 1),
            reference: "CASH-FERT-26".into(),
            memo: "2026 cash fertilizer".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6170".into(),
                    debit: Some(dec("5000.00")),
                    credit: None,
                    memo: "Fertilizer".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("5000.00")),
                    memo: "Checking".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-2026-OPEN".into(),
            date: d(2026, 7, 5),
            due_date: Some(d(2026, 8, 5)),
            customer_id: "C-ELEV".into(),
            customer_name: "Heartland Elevator".into(),
            estimate_id: None,
            customer_po: None,
            revenue_account: None,
            lines: vec![InvoiceLineInput {
                part_id: "CORN".into(),
                description: "Open 2026 grain invoice".into(),
                quantity: dec("2000"),
                unit_price: dec("4.50"),
                is_service: false,
                revenue_account: Some("4120".into()),
                deduction_expense_account: None,
                dimensions: None,
            }],
            dimensions: None,
            tax_amount: None,
            tax_note: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-2026-OPEN".into(),
            date: d(2026, 9, 12),
            due_date: Some(d(2026, 10, 12)),
            vendor_id: "V-COOP".into(),
            vendor_name: "Valley Co-op".into(),
            printed_reference: "FERT-26".into(),
            receipt_id: None,
            offset_account: None,
            description: "Open 2026 fertilizer bill".into(),
            amount: Some(dec("4000.00")),
            currency: None,
            fx_rate_to_functional: None,
            lines: vec![BillLineInput {
                account_code: "6170".into(),
                amount: dec("4000.00"),
                memo: "Fertilizer".into(),
                dimensions: None,
            }],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    let st26_accr =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Accrual)
            .unwrap();
    let st26_cash =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();

    // 2026 Accrual TB rolls 2025 earnings into 3100 and isolates 4120/6170 to 2026.
    assert!(st26_accr.trial_balance.is_balanced);
    assert_eq!(
        -st26_accr.trial_balance.account_debit_minus_credit(accounts::RETAINED_EARNINGS),
        dec("40000.00")
    );
    assert_eq!(
        -st26_accr.trial_balance.account_debit_minus_credit("4120"),
        dec("39000.00")
    );
    assert_eq!(
        st26_accr.trial_balance.account_debit_minus_credit("6170"),
        dec("9000.00")
    );

    // 2026 Accrual BS separates 2025 Retained Earnings ($40k) from 2026 Net Income ($30k).
    assert_eq!(st26_accr.balance_sheet_basis, AccountingBasis::Accrual);
    assert_eq!(st26_accr.balance_sheet.equity(accounts::RETAINED_EARNINGS), dec("40000.00"));
    assert_eq!(st26_accr.balance_sheet.current_period_net_income, dec("30000.00"));
    assert_eq!(
        st26_accr.balance_sheet.current_period_net_income,
        st26_accr.income_statement.net_income
    );
    assert_eq!(st26_accr.balance_sheet.total_assets, dec("124000.00"));
    assert!(st26_accr.cash_flow.reconciles_to_gl);
    assert_eq!(st26_accr.cash_flow.beginning_bank_cash, dec("78000.00"));
    assert_eq!(st26_accr.cash_flow.ending_bank_cash, dec("115000.00"));

    // 2026 Cash BS excludes open AR/AP, rolls 2025 Cash NI ($28k) into 3100, and ties NI ($37k) to Cash P&L.
    assert_eq!(st26_cash.balance_sheet_basis, AccountingBasis::Cash);
    assert!(st26_cash.balance_sheet.is_balanced);
    assert_eq!(st26_cash.balance_sheet.asset("1200"), Decimal::ZERO);
    assert_eq!(st26_cash.balance_sheet.liability("2100"), Decimal::ZERO);
    assert_eq!(st26_cash.balance_sheet.equity(accounts::RETAINED_EARNINGS), dec("28000.00"));
    assert_eq!(st26_cash.balance_sheet.current_period_net_income, dec("37000.00"));
    assert_eq!(
        st26_cash.balance_sheet.current_period_net_income,
        st26_cash.income_statement.net_income
    );
    assert_eq!(
        st26_cash.balance_sheet.current_period_net_income,
        st26_cash.schedule_f.as_ref().unwrap().net_farm_profit_line_34
    );
    assert_eq!(st26_cash.balance_sheet.total_assets, dec("115000.00"));
    assert_eq!(
        st26_cash.balance_sheet.total_assets,
        st26_cash.balance_sheet.total_liabilities + st26_cash.balance_sheet.total_equity
    );

    // Deferred revenue (2400) is excluded from Cash BS liabilities while staying balanced.
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-2026-DEFER".into(),
            date: d(2026, 11, 1),
            reference: "DEF-26".into(),
            memo: "Customer prepayment".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: Some(dec("1500.00")),
                    credit: None,
                    memo: "Prepayment cash".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: accounts::DEFERRED_REVENUE.into(),
                    debit: None,
                    credit: Some(dec("1500.00")),
                    memo: "Deferred revenue".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    let st26_cash_def =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();
    assert_eq!(
        st26_cash_def
            .balance_sheet
            .liability(accounts::DEFERRED_REVENUE),
        Decimal::ZERO
    );
    assert_eq!(
        st26_cash_def.balance_sheet.total_assets,
        st26_cash_def.balance_sheet.total_liabilities
            + st26_cash_def.balance_sheet.total_equity
    );
}

#[test]
fn cash_basis_equipment_trade_in_ties_form_4797_pnl_and_balance_sheet() {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    use crate::assets_loans::{
        DepreciationMethod, DisposeFixedAssetRequest, PostDepreciationRunRequest,
        RegisterFixedAssetRequest, dispose_fixed_asset, post_depreciation_run,
        register_fixed_asset,
    };

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("FARMTRD");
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

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-FARMTRD".into(),
            date: d(2024, 1, 1),
            memo: "Opening farm cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("200000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("200000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    register_fixed_asset(
        &ws,
        crate::assets_loans::RegisterFixedAssetRequest {
            asset_id: "TRAC-2024".into(),
            name: "Row-Crop Tractor".into(),
            category: "machinery".into(),
            in_service_date: d(2024, 3, 1),
            acquisition_date: None,
            cost_basis: dec("100000.00"),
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
            opening_accumulated_depreciation: Some(Decimal::ZERO),
            opening_depreciated_through_year: Some(2025),
            opening_section_179_carryforward: None,
            notes: "Tractor held over 12 months".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Recovery year 3 of 7-year MACRS HY is 17.49% ($17,490.00).
    let dep26 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEP-TRAC-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 6, 30),
            asset_ids: vec!["TRAC-2024".into()],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(dep26.total_depreciation, dec("17490.00"));

    // Trade in tractor for $110,000 toward replacement equipment on 1500.
    // Adjusted basis = $82,510 -> $17,490 Sec 1245 recapture (4920) + $10,000 Sec 1231 gain (4910).
    let trac_disp = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "TRADE-TRAC-26".into(),
            asset_id: "TRAC-2024".into(),
            disposal_date: d(2026, 8, 15),
            sale_proceeds: dec("110000.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1500".into(),
            post_to_ledger: true,
            is_cattle_or_horse: false,
            notes: "Equipment trade-in credit".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(trac_disp.section_1245_recapture, dec("17490.00"));
    assert_eq!(trac_disp.section_1231_gain_loss, dec("10000.00"));

    // Short-term equipment trade-in posts ordinary Form 4797 gain to 4900.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "SPRAY-2026".into(),
            name: "Boom Sprayer".into(),
            category: "machinery".into(),
            in_service_date: d(2026, 2, 1),
            cost_basis: dec("20000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: Some("1100".into()),
            enterprise_tag: Some("CORN".into()),
            serial_or_vin: None,
            notes: "Short-term sprayer traded in same year".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let spray_disp = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "TRADE-SPRAY-26".into(),
            asset_id: "SPRAY-2026".into(),
            disposal_date: d(2026, 9, 15),
            sale_proceeds: dec("23000.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1500".into(),
            post_to_ledger: true,
            is_cattle_or_horse: false,
            notes: "Short-term equipment trade-in".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(spray_disp.total_gain_loss, dec("3000.00"));
    let spray_je_id = spray_disp.journal_entry_id.unwrap();

    let cash =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();
    let accrual = financial_statements(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        AccountingBasis::Accrual,
    )
    .unwrap();

    assert_eq!(
        cash.income_statement
            .account_balances
            .get(&AccountCode::from("4920"))
            .copied(),
        Some(dec("17490.00"))
    );
    assert_eq!(
        cash.income_statement
            .account_balances
            .get(&AccountCode::from("4910"))
            .copied(),
        Some(dec("10000.00"))
    );
    assert_eq!(
        cash.income_statement
            .account_balances
            .get(&AccountCode::from("4900"))
            .copied(),
        Some(dec("3000.00"))
    );
    assert_eq!(cash.income_statement.total_revenue, dec("30490.00"));
    assert_eq!(cash.income_statement.total_opex, dec("17490.00"));
    assert_eq!(cash.income_statement.net_income, dec("13000.00"));
    assert_eq!(
        cash.income_statement.net_income,
        accrual.income_statement.net_income
    );
    assert_eq!(cash.form_4797_net_total, dec("30490.00"));

    let sf = cash.schedule_f.as_ref().expect("Schedule F");
    let sf_direct =
        build_schedule_f_report(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();
    assert_eq!(sf.form_4797_net_total, dec("30490.00"));
    assert_eq!(sf_direct.form_4797_net_total, dec("30490.00"));
    assert_eq!(sf.net_farm_profit_line_34, dec("-17490.00"));
    assert_eq!(sf.total_comprehensive_net_income, dec("13000.00"));
    assert_eq!(
        sf.total_comprehensive_net_income,
        cash.income_statement.net_income
    );

    let bs = &cash.balance_sheet;
    assert!(bs.is_balanced);
    assert_eq!(bs.total_assets, dec("213000.00"));
    assert_eq!(bs.total_liabilities, Decimal::ZERO);
    assert_eq!(bs.current_period_net_income, cash.income_statement.net_income);
    assert_eq!(bs.equity(accounts::RETAINED_EARNINGS), Decimal::ZERO);
    assert_eq!(bs.total_assets, bs.total_liabilities + bs.total_equity);

    // Reversing the short-term trade-in journal removes the 4900 gain and keeps 3100 at zero.
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: spray_je_id,
            date: d(2026, 9, 30),
            reason: "Reverse short-term trade-in".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let cash_after =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();
    assert!(
        !cash_after
            .income_statement
            .account_balances
            .contains_key(&AccountCode::from("4900"))
    );
    assert_eq!(cash_after.form_4797_net_total, dec("27490.00"));
    assert_eq!(cash_after.income_statement.net_income, dec("10000.00"));
    assert_eq!(
        cash_after.balance_sheet.current_period_net_income,
        cash_after.income_statement.net_income
    );
    assert_eq!(
        cash_after.balance_sheet.equity(accounts::RETAINED_EARNINGS),
        Decimal::ZERO
    );
    assert_eq!(
        cash_after.balance_sheet.total_assets,
        cash_after.balance_sheet.total_liabilities + cash_after.balance_sheet.total_equity
    );
}

#[test]
fn cash_basis_balance_sheet_preserves_unpaid_equipment_ap_without_retained_earnings_plug() {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    use crate::builds_sales::{
        CreateInvoiceRequest, InvoiceLineInput, RecordCustomerPaymentRequest,
    };
    use crate::purchasing::RecordBillRequest;

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("EQAPBS");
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

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-EQAP".into(),
            date: d(2026, 1, 1),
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

    // Unpaid equipment AP bill: Dr 1500 $25,000 / Cr 2100 $25,000.
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-EQ-25K".into(),
            date: d(2026, 3, 1),
            due_date: Some(d(2026, 4, 1)),
            vendor_id: "V-DEERE".into(),
            vendor_name: "Heartland Implement".into(),
            printed_reference: "INV-EQ-25K".into(),
            receipt_id: None,
            offset_account: Some("1500".into()),
            description: "Grain cart equipment".into(),
            amount: Some(dec("25000.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    // Unpaid inventory AP bill: Dr 1350 $4,000 / Cr 2100 $4,000.
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-INV-4K".into(),
            date: d(2026, 3, 5),
            due_date: Some(d(2026, 4, 5)),
            vendor_id: "V-GRAIN".into(),
            vendor_name: "Prairie Seed & Grain".into(),
            printed_reference: "INV-GR-4K".into(),
            receipt_id: None,
            offset_account: Some("1350".into()),
            description: "Grain inventory lot".into(),
            amount: Some(dec("4000.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    // Unpaid expense AP bill: Dr 6200 $1,200 / Cr 2100 $1,200.
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-EXP-1200".into(),
            date: d(2026, 3, 10),
            due_date: Some(d(2026, 4, 10)),
            vendor_id: "V-INS".into(),
            vendor_name: "Midwest Crop Insurance".into(),
            printed_reference: "INV-INS-1200".into(),
            receipt_id: None,
            offset_account: Some("6200".into()),
            description: "Crop insurance premium".into(),
            amount: Some(dec("1200.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    // Unpaid taxed AR invoice: Dr 1200 $5,400 / Cr 4120 $5,000 / Cr 2200 $400.
    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-TAX-5400".into(),
            date: d(2026, 3, 15),
            due_date: Some(d(2026, 4, 15)),
            customer_id: "C-MARKET".into(),
            customer_name: "Lakeside Market".into(),
            estimate_id: None,
            revenue_account: Some("4120".into()),
            lines: vec![InvoiceLineInput {
                part_id: "CORN".into(),
                description: "Specialty grain lot".into(),
                quantity: dec("1000"),
                unit_price: dec("5.00"),
                is_service: false,
                ..Default::default()
            }],
            tax_amount: Some(dec("400.00")),
            tax_note: "State sales tax".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    let unpaid =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();
    let bs = &unpaid.balance_sheet;
    assert!(bs.is_balanced);
    assert_eq!(bs.total_assets, bs.total_liabilities + bs.total_equity);
    assert_eq!(bs.equity(accounts::RETAINED_EARNINGS), Decimal::ZERO);
    assert_eq!(bs.current_period_net_income, Decimal::ZERO);
    assert_eq!(unpaid.income_statement.net_income, Decimal::ZERO);
    assert_eq!(bs.asset("1100"), dec("50000.00"));
    assert_eq!(bs.asset("1500"), dec("25000.00"));
    assert_eq!(bs.asset("1350"), dec("4000.00"));
    assert_eq!(bs.asset("1200"), dec("400.00"));
    assert_eq!(bs.liability("2100"), dec("29000.00"));
    assert_eq!(bs.liability("2200"), dec("400.00"));
    assert_eq!(bs.total_assets, dec("79400.00"));
    assert_eq!(bs.total_liabilities, dec("29400.00"));
    assert_eq!(bs.total_equity, dec("50000.00"));

    // Collect 50% of taxed AR invoice ($2,700 -> $2,500 cash sales + $200 tax) and pay
    // equipment ($25,000) and expense ($1,200) bills.
    record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "PMT-TAX-HALF".into(),
            invoice_id: "INV-TAX-5400".into(),
            date: d(2026, 5, 1),
            amount: dec("2700.00"),
            deposit_account: "1100".into(),
            reference: "ACH-HALF".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-EQ-25K".into(),
            bill_id: "BILL-EQ-25K".into(),
            vendor_id: Some("V-DEERE".into()),
            date: d(2026, 5, 10),
            amount: dec("25000.00"),
            pay_from_account: "1100".into(),
            reference: "CHK-EQ".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-EXP-1200".into(),
            bill_id: "BILL-EXP-1200".into(),
            vendor_id: Some("V-INS".into()),
            date: d(2026, 5, 12),
            amount: dec("1200.00"),
            pay_from_account: "1100".into(),
            reference: "CHK-INS".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    let settled =
        financial_statements(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();
    assert!(settled.balance_sheet.is_balanced);
    assert_eq!(
        settled.balance_sheet.equity(accounts::RETAINED_EARNINGS),
        Decimal::ZERO
    );
    assert_eq!(settled.income_statement.net_income, dec("1300.00"));
    assert_eq!(settled.balance_sheet.current_period_net_income, dec("1300.00"));
    assert_eq!(settled.balance_sheet.asset("1100"), dec("26500.00"));
    assert_eq!(settled.balance_sheet.asset("1200"), dec("200.00"));
    assert_eq!(settled.balance_sheet.liability("2100"), dec("4000.00"));
    assert_eq!(settled.balance_sheet.liability("2200"), dec("400.00"));
    assert_eq!(
        settled.balance_sheet.total_assets,
        settled.balance_sheet.total_liabilities + settled.balance_sheet.total_equity
    );

    // Year-end accrual closing entry into 3100 is excluded from Cash BS retained earnings,
    // while a direct non-closing equity distribution out of 3100 reduces 2027 retained earnings.
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "CLOSE-2026".into(),
            date: d(2026, 12, 31),
            reference: "CLOSE:2026".into(),
            memo: "Accrual year-end closing entry".into(),
            period_13_adjustment: true,
            lines: vec![
                ManualJournalLineInput {
                    account: "4120".into(),
                    debit: Some(dec("5000.00")),
                    credit: None,
                    memo: "Close grain sales".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "6200".into(),
                    debit: None,
                    credit: Some(dec("1200.00")),
                    memo: "Close insurance".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: accounts::RETAINED_EARNINGS.into(),
                    debit: None,
                    credit: Some(dec("3800.00")),
                    memo: "Close accrual net income".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "DIST-2027-01".into(),
            date: d(2027, 1, 10),
            reference: "DIST-2027".into(),
            memo: "Owner distribution from retained earnings".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: accounts::RETAINED_EARNINGS.into(),
                    debit: Some(dec("500.00")),
                    credit: None,
                    memo: "Retained earnings distribution".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("500.00")),
                    memo: "Checking disbursement".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    let fy27 =
        financial_statements(&ws, d(2027, 1, 1), d(2027, 3, 31), AccountingBasis::Cash)
            .unwrap();
    assert!(fy27.balance_sheet.is_balanced);
    assert_eq!(
        fy27.balance_sheet.equity(accounts::RETAINED_EARNINGS),
        dec("800.00")
    );
    assert_eq!(fy27.balance_sheet.current_period_net_income, Decimal::ZERO);
    assert_eq!(fy27.balance_sheet.asset("1100"), dec("26000.00"));
    assert_eq!(fy27.balance_sheet.total_assets, dec("55200.00"));
    assert_eq!(fy27.balance_sheet.total_liabilities, dec("4400.00"));
    assert_eq!(fy27.balance_sheet.total_equity, dec("50800.00"));
    assert_eq!(
        fy27.balance_sheet.total_assets,
        fy27.balance_sheet.total_liabilities + fy27.balance_sheet.total_equity
    );
}
