use super::*;
use crate::resolve_account_in_catalog;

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
            ..Default::default()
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
            ..Default::default()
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
                ..Default::default()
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
                ..Default::default()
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
    use crate::checks::{WriteCheckRequest, write_check};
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
            amount: Some(dec("1200.00")),
            attachment_id: None,
            sign_off: owner.clone(),
            ..Default::default()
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
            amount: Some(dec("1400.00")),
            attachment_id: None,
            sign_off: owner.clone(),
            ..Default::default()
        },
    )
    .unwrap();
    write_check(
        &ws,
        WriteCheckRequest {
            issue_method: None,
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
            amount: Some(dec("1100.00")),
            attachment_id: None,
            sign_off: owner.clone(),
            ..Default::default()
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
            amount: Some(dec("1300.00")),
            attachment_id: None,
            sign_off: owner.clone(),
            ..Default::default()
        },
    )
    .unwrap();
    write_check(
        &ws,
        WriteCheckRequest {
            issue_method: None,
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
        DepreciationMethod, DisposeFixedAssetRequest, LivestockClass,
        PostDepreciationRunRequest, RegisterFixedAssetRequest, dispose_fixed_asset,
        post_depreciation_run, register_fixed_asset,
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

    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "TRACTOR-2023".into(),
            name: "Row-Crop Tractor".into(),
            category: "machinery".into(),
            in_service_date: nd(2023, 1, 15),
            acquisition_date: None,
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
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "Tractor disposed in 2026".into(),
            sign_off: owner.clone(),
        },
    )
    .unwrap();

    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "HERD-2023".into(),
            name: "Angus Breeding Herd".into(),
            category: "livestock".into(),
            in_service_date: nd(2023, 1, 15),
            acquisition_date: None,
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
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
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
    let event_count = ws.store().latest_seq().unwrap();
    let mut request = serde_json::json!({
        "run_id": "DEP-2023", "tax_year": 2023, "posting_date": "2023-12-31",
    });
    let preview = |req| crate::dispatch_json(
        &ws, "books.assets.preview_depreciation", req,
    ).unwrap();
    let post = |req| crate::dispatch_json(&ws, "books.assets.depreciate", req);
    let review = preview(request.clone());
    assert_eq!(review["lines"].as_array().unwrap().len(), 2);
    assert_eq!(ws.store().latest_seq().unwrap(), event_count);
    let before = exported_assets(nd(2023, 1, 1), nd(2023, 12, 31));
    assert_eq!(&before["TRACTOR-2023"][4], "7-year MACRS (200% declining balance)");
    assert_eq!(&before["TRACTOR-2023"][7], "0.00");
    assert_eq!(&before["TRACTOR-2023"][8], "0.00");
    assert_eq!(&before["TRACTOR-2023"][9], "40000.00");

    request["confirmed"] = true.into();
    request["reviewed"] = review.clone();
    request["reviewed"]["lines"][0]["total_depreciation"] = "0.00".into();
    assert!(post(request.clone()).unwrap_err().to_string().contains("Review the updated amounts"));
    assert_eq!(ws.store().latest_seq().unwrap(), event_count);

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
        post_depreciation_run(
            &ws,
            PostDepreciationRunRequest {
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
    let cull1 = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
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
    let cull2 = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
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
    let tractor_disp_26 = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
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
    let herd_disp_26 = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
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
            estimate_id: None,
            revenue_account: Some("4120".into()),
            lines: vec![InvoiceLineInput {
                part_id: "CORN".into(),
                description: "Deferred corn".into(),
                quantity: dec("2000"),
                unit_price: dec("5.00"),
                is_service: false,
                ..Default::default()
            }],
            tax_amount: None,
            tax_note: String::new(),
            sign_off: owner.clone(),
            ..Default::default()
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
