use super::*;

#[test]
fn accountant_zip_contains_all_11_verified_files_and_roundtrips_cpa_adjustments() {
    let tmp = TempDir::new().unwrap();
    let ws = testing::books(
        tmp.path().join("farm"),
        CompanyDetails {
            company_code: "PCF".into(),
            legal_name: "Prairie Creek Farms LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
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
            estimate_id: None,
            revenue_account: Some("4000".into()),
            lines: vec![InvoiceLineInput {
                part_id: "CORN-2026".into(),
                description: "Yellow Dent Corn Load #1".into(),
                quantity: dec("1000"),
                unit_price: dec("5.00"),
                is_service: false,
                ..Default::default()
            }],
            tax_amount: Some(dec("0.00")),
            tax_note: "Ag commodity exempt".into(),
            sign_off: owner.clone(),
            ..Default::default()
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
            ..Default::default()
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
            amount: Some(dec("850.00")),
            attachment_id: None,
            sign_off: owner.clone(),
            ..Default::default()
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
            ..Default::default()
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
    let ws = testing::books(
        dir.path().join("iris-ein-check"),
        crate::workspace::CompanyDetails {
            legal_name: "Cedar Ridge Orchard LLC".into(),
            company_code: "CRO1".into(),
            currency: bomcad_erp_core::Currency::USD,
            fiscal_year_start_month: 1,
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

    let day = nd(2026, 6, 1);
    let period = build_accountant_zip_bytes_extended(&ws, day, day, "ag_farm", true).unwrap();
    let mut arc = ZipArchive::new(Cursor::new(period.zip_bytes.as_slice())).unwrap();
    let vendors = String::from_utf8(read_zip_entry(&mut arc, "07_1099_summary.csv")).unwrap();
    assert_eq!(vendors.lines().count(), 1);
    let fuel = String::from_utf8(read_zip_entry(&mut arc, "12_form_4136_fuel_credit.csv")).unwrap();
    assert!(!fuel.contains("FUEL-SSOT-1") && !fuel.contains("1750.00"), "{fuel}");
    assert!(fuel.lines().skip(1).all(|row| row.contains(",2026-06-01,")));
    let payroll = String::from_utf8(read_zip_entry(&mut arc, "13_form_943_payroll_summary.csv")).unwrap();
    assert!(payroll.contains("period_total,2026-06-01 to 2026-06-01"));
    let fuel_day = nd(2026, 6, 15);
    let included = build_form_4136_fuel_csv(&ws, fuel_day, fuel_day).unwrap();
    assert!(included.contains("FUEL-SSOT-1") && included.contains("1750.00"));

    let payment = nd(2026, 6, 11);
    crate::ag_domain::record_patronage_dividend(
        &ws,
        crate::ag_domain::RecordPatronageDividendRequest {
            dividend_id: "PATR-COOP".into(),
            date: payment,
            tax_year: 2026,
            coop_name: "Heartland Co-op".into(),
            coop_tin: None,
            cash_amount: dec("400.00"),
            qualified_retained_equity: Decimal::ZERO,
            nonqualified_retained_equity: Decimal::ZERO,
            section_199a_g_dpad: Decimal::ZERO,
            deposit_account: "1100".into(),
            enterprise_tag: None,
            notes: String::new(),
            sign_off: owner,
        },
    ).unwrap();
    let excluded = build_patronage_1099_patr_csv(&ws, day, day).unwrap();
    assert_eq!(excluded.lines().count(), 1);
    let included = build_patronage_1099_patr_csv(&ws, payment, payment).unwrap();
    assert!(included.contains("PATR-COOP") && included.contains("400.00"));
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
        PayrollLineInput, PayrollRegisterImportRequest, import_payroll_register,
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
    import_payroll_register(
        &ws,
        PayrollRegisterImportRequest {
            batch_id: "PR-2025-01".into(),
            provider_name: "Gusto".into(),
            pay_period_start: nd(2025, 10, 1),
            pay_period_end: nd(2025, 10, 15),
            posting_date: nd(2025, 10, 15),
            bank_account: "1100".into(),
            lines: vec![PayrollLineInput {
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
    import_payroll_register(
        &ws,
        PayrollRegisterImportRequest {
            batch_id: "PR-2026-01".into(),
            provider_name: "Gusto".into(),
            pay_period_start: nd(2026, 3, 1),
            pay_period_end: nd(2026, 3, 15),
            posting_date: nd(2026, 3, 15),
            bank_account: "1100".into(),
            lines: vec![PayrollLineInput {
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
fn concurrent_cpa_adjustment_imports_serialize_and_verify_flags_duplicate_journals() {
    use std::sync::{Arc, Barrier};

    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(bomcad_platform_db::TenantDb::open(dir.path().join("race.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&db),
        bomcad_erp_core::CompanyCode::new("SHOP"),
        dir.path().join("attachments"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    let delbert = ActionSignOff {
        confirmed: true,
        actor_id: Some("delbert.cpa".into()),
        display_name: Some("Delbert CPA".into()),
        role: Some("cpa".into()),
    };
    let csv = "Date,EntryRef,AccountCode,Debit,Credit,Enterprise,Memo,Period\n\
               2026-01-31,CPA1,6320,10.00,0.00,,Reclass,1\n\
               2026-01-31,CPA1,6300,0.00,10.00,,Reclass,1\n";

    let barrier = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let h1 = scope.spawn(|| {
            barrier.wait();
            import_cpa_adjusting_entries_csv(&ws, csv, delbert.clone())
        });
        let h2 = scope.spawn(|| {
            barrier.wait();
            import_cpa_adjusting_entries_csv(&ws, csv, delbert.clone())
        });
        [h1.join().unwrap().unwrap(), h2.join().unwrap().unwrap()]
    });

    let total_posted: usize = results.iter().map(|r| r.posted_count).sum();
    let total_skipped: usize = results.iter().map(|r| r.skipped_existing_count).sum();
    assert_eq!(total_posted, 1, "overlapping imports should post once: {results:?}");
    assert_eq!(total_skipped, 1, "losing import should skip idempotently: {results:?}");

    let posted_events = ws
        .store()
        .query(&EventFilter {
            company: Some(bomcad_erp_core::CompanyCode::new("SHOP")),
            aggregate_type: Some("journal".into()),
            aggregate_id: Some("CPA-ADJ-CPA1".into()),
            event_type: Some("journal.posted".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(posted_events.len(), 1);
    assert!(crate::verify::verify_workspace(&ws).unwrap().passed);

    // Store-level write guard blocks appending a duplicate journal.posted with the same entry ID.
    let mut dup_ev = posted_events[0].clone();
    dup_ev.id = bomcad_erp_core::EventId::now();
    dup_ev.seq = None;
    let store_err = ws
        .store()
        .append(&[dup_ev.clone()])
        .expect_err("store guard must reject duplicate journal entry ID");
    assert!(
        store_err.to_string().contains("duplicate journal entry id"),
        "unexpected store error: {store_err}"
    );
    // Bypassing the store guard via raw SQL still fails verify_workspace.
    ws.store()
        .with_writer_tx(|tx| {
            let (payload_json, recorded_at, occurred_at): (String, String, String) =
                tx.query_row(
                    "SELECT payload_json, recorded_at, occurred_at FROM events WHERE aggregate_id = 'CPA-ADJ-CPA1' LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
            tx.execute(
                "INSERT INTO events (event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, git_commit, event_type, payload_json) \
                 VALUES (?1, 1, ?2, ?3, 'SHOP', NULL, 'delbert', 'books', 'journal', 'CPA-ADJ-CPA1', NULL, NULL, NULL, NULL, 'journal.posted', ?4)",
                rusqlite::params![dup_ev.id.to_string(), occurred_at, recorded_at, payload_json],
            )?;
            Ok(())
        })
        .unwrap();
    let report = crate::verify::verify_workspace(&ws).unwrap();
    assert!(!report.passed, "duplicate journal.posted entry ID should fail verify");
}

