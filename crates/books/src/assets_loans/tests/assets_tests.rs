use super::*;

#[test]
fn macrs_tables_sum_to_exact_100_percent() {
    for table in [
        MACRS_3_HY,
        MACRS_5_HY,
        MACRS_7_HY,
        MACRS_10_HY,
        MACRS_10_SL_HY,
        MACRS_15_HY,
        MACRS_20_HY,
    ] {
        let sum: Decimal = table.iter().map(|s| dec(s)).sum();
        assert_eq!(sum, Decimal::ONE, "MACRS HY table must sum to exactly 1.0");
    }
    for mq_group in [
        MACRS_3_MQ,
        MACRS_5_MQ,
        MACRS_7_MQ,
        MACRS_10_MQ,
        MACRS_10_SL_MQ,
        MACRS_15_MQ,
        MACRS_20_MQ,
    ] {
        for table in mq_group {
            let sum: Decimal = table.iter().map(|s| dec(s)).sum();
            assert_eq!(sum, Decimal::ONE, "MACRS MQ table must sum to exactly 1.0");
        }
    }
}

#[test]
fn fixed_assets_macrs7_combine_tradein_sec1245_and_raised_vs_purchased_breeding_cattle() {
    let (_tmp, ws) = farm_books();

    // 1. John Deere Combine: $300,000, 7-yr MACRS placed in service 2024-03-15
    let combine = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "COMBINE-S780".into(),
            name: "John Deere S780 Combine".into(),
            category: "farm_machinery".into(),
            in_service_date: d(2024, 3, 15),
            cost_basis: dec("300000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: Some("1100".into()),
            enterprise_tag: Some("grain".into()),
            serial_or_vin: Some("1H0S780S001".into()),
            notes: "Primary harvest combine".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(combine.cost_basis, dec("300000.00"));

    // 2. Raised Breeding Cows: $0.00 tax basis, non-depreciable, held > 24 months
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "COWS-RAISED-2023".into(),
            name: "Raised Angus Breeding Cows (12 head)".into(),
            category: "livestock".into(),
            in_service_date: d(2023, 4, 1),
            cost_basis: Decimal::ZERO,
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs5,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: LivestockClass::RaisedBreeding,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: Some("cattle".into()),
            serial_or_vin: None,
            notes: "Home-raised cow-calf replacements".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    // 3. Purchased Breeding Bull: $10,000, 5-yr MACRS
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "BULL-PURCH-2024".into(),
            name: "Registered Angus Herd Bull".into(),
            category: "livestock".into(),
            in_service_date: d(2024, 2, 1),
            cost_basis: dec("10000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs5,
            useful_life_months: None,
            section_179_election: None,
            livestock_class: LivestockClass::PurchasedBreeding,
            asset_account: "1500".into(),
            funding_account: Some("1100".into()),
            enterprise_tag: Some("cattle".into()),
            serial_or_vin: None,
            notes: "Purchased breeding bull".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    // Post TY2024 depreciation: Combine 14.29% ($42,870) + Bull 20.00% ($2,000) + Raised Cows ($0) = $44,870
    let run24 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "TY2024".into(),
            tax_year: 2024,
            posting_date: d(2024, 12, 31),
            asset_ids: vec![],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(run24.total_depreciation, dec("44870.00"));
    assert_eq!(run24.lines.len(), 2); // RaisedBreeding skipped ($0)

    // Post TY2025 depreciation: Combine 24.49% ($73,470) + Bull 32.00% ($3,200) = $76,670
    let run25 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "TY2025".into(),
            tax_year: 2025,
            posting_date: d(2025, 12, 31),
            asset_ids: vec![],
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(run25.total_depreciation, dec("76670.00"));

    // Trade in Combine in 2026 for $220,000!
    // Adjusted basis = 300,000 - (42,870 + 73,470) = 183,660. Gain = 220,000 - 183,660 = 36,340 (all Sec 1245 recapture!)
    let combine_disp = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "DISP-COMBINE-2026".into(),
            asset_id: "COMBINE-S780".into(),
            disposal_date: d(2026, 8, 15),
            sale_proceeds: dec("220000.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1500".into(),
            post_to_ledger: true,
            is_cattle_or_horse: false,
            notes: "Trade-in allowance toward S790".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(combine_disp.adjusted_basis, dec("183660.00"));
    assert_eq!(combine_disp.total_gain_loss, dec("36340.00"));
    assert_eq!(combine_disp.section_1245_recapture, dec("36340.00"));
    assert_eq!(combine_disp.section_1231_gain_loss, Decimal::ZERO);

    // Sell Raised Breeding Cows in 2026 (> 24 months held) for $18,000 -> 100% Form 4797 Part I Sec 1231 Capital Gain!
    let raised_disp = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "DISP-COWS-2026".into(),
            asset_id: "COWS-RAISED-2023".into(),
            disposal_date: d(2026, 6, 1),
            sale_proceeds: dec("18000.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1100".into(),
            post_to_ledger: true,
            is_cattle_or_horse: true,
            notes: "Cull raised breeding cows".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(raised_disp.adjusted_basis, Decimal::ZERO);
    assert_eq!(raised_disp.section_1245_recapture, Decimal::ZERO);
    assert_eq!(raised_disp.section_1231_gain_loss, dec("18000.00"));
    assert!(raised_disp.is_long_term_1231);

    // Sell Purchased Bull in 2026 (> 24 months held) for $11,500 (above original $10,000 cost!)
    // Accum depr = $5,200 -> Adj basis = $4,800 -> Total gain = $6,700 -> $5,200 Sec 1245 recapture + $1,500 Sec 1231 cap gain!
    let bull_disp = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "DISP-BULL-2026".into(),
            asset_id: "BULL-PURCH-2024".into(),
            disposal_date: d(2026, 5, 1),
            sale_proceeds: dec("11500.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1100".into(),
            post_to_ledger: true,
            is_cattle_or_horse: true,
            notes: "Sold herd bull".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(bull_disp.total_gain_loss, dec("6700.00"));
    assert_eq!(bull_disp.section_1245_recapture, dec("5200.00"));
    assert_eq!(bull_disp.section_1231_gain_loss, dec("1500.00"));

    let sched26 = fixed_asset_schedule(&ws, 2026).unwrap();
    assert_eq!(sched26.form_4797_disposals.len(), 3);
    assert_eq!(sched26.total_section_1245_recapture, dec("41540.00"));
    assert_eq!(sched26.total_section_1231_gain_loss, dec("19500.00"));

    // Verify Trial Balance is balanced to the penny!
    let engine = build_finance_engine(&ws).unwrap();
    let tb = engine
        .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
        .unwrap();
    assert!(tb.is_balanced);
}

#[test]
fn operating_loc_draw_and_term_loan_amortization_and_split_payment() {
    let (_tmp, ws) = farm_books();

    // 1. Register Operating LOC ($250k limit, $0 initial draw) -> 2310
    let loc = register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOC-2026".into(),
            loan_kind: LoanKind::OperatingLoc,
            lender_name: "First Bank of Nebraska".into(),
            liability_account: None,
            original_principal: Decimal::ZERO,
            credit_limit: Some(dec("250000.00")),
            apr_percent: dec("8.00"),
            origination_date: d(2026, 1, 15),
            maturity_date: d(2027, 1, 15),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: None,
            proceeds_account: None,
            enterprise_tag: Some("grain".into()),
            is_mortgage: None,
            notes: "Spring planting operating line".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(loc.liability_account, AccountCode::from("2310"));

    // Draw $60,000 onto 1100 Checking (tagged as financing!)
    let draw = record_loan_draw(
        &ws,
        RecordLoanDrawRequest {
            draw_id: "DRAW-01".into(),
            loan_id: "LOC-2026".into(),
            date: d(2026, 3, 1),
            amount: dec("60000.00"),
            deposit_account: "1100".into(),
            memo: "Seed & fertilizer draw".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(draw.resulting_principal_balance, dec("60000.00"));

    // Verify draw JE carries financing DimensionTags
    let draw_je = find_existing_journal(&ws, &draw.journal_entry_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        draw_je.entry.lines[0]
            .dimensions
            .as_ref()
            .and_then(|d| d.class.as_deref()),
        Some("financing")
    );

    // 2. Register Term Loan ($120,000, 6.00% APR, 5 years = 60 monthly payments) -> 2500
    let term = register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "TERM-CNC-01".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "Equipment Finance Corp".into(),
            liability_account: None,
            original_principal: dec("120000.00"),
            credit_limit: None,
            apr_percent: dec("6.00"),
            origination_date: d(2026, 1, 1),
            maturity_date: d(2031, 1, 1),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(60),
            proceeds_account: Some("1100".into()),
            enterprise_tag: None,
            is_mortgage: None,
            notes: "CNC 5-axis mill loan".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let sched = amortization_schedule(&term).unwrap();
    assert_eq!(sched.len(), 60);
    assert_eq!(sched[0].interest_amount, dec("600.00")); // 120,000 * 6% / 12
    assert_eq!(sched[59].ending_balance, Decimal::ZERO);
    let sum_princ: Decimal = sched.iter().map(|r| r.principal_amount).sum();
    assert_eq!(sum_princ, dec("120000.00"));

    // Auto-split first payment ($2,319.94 -> $600.00 interest + $1,719.94 principal)
    let pmt = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "PMT-01".into(),
            loan_id: "TERM-CNC-01".into(),
            date: d(2026, 2, 1),
            total_payment: Some(sched[0].scheduled_payment),
            principal_amount: None,
            interest_amount: None,
            use_actual_365_interest: false,
            pay_from_account: "1100".into(),
            memo: "Payment #1".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(pmt.interest_amount, dec("600.00"));
    assert_eq!(pmt.principal_amount, sched[0].principal_amount);
    assert_eq!(pmt.remaining_principal_balance, sched[0].ending_balance);

    // Verify Trial Balance & 6550 Interest Expense!
    let engine = build_finance_engine(&ws).unwrap();
    let tb = engine
        .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
        .unwrap();
    assert!(tb.is_balanced);
    assert_eq!(
        tb.account_debit_minus_credit(accounts::INTEREST_EXPENSE),
        dec("600.00")
    );
}

#[test]
fn form_1099_nec_and_misc_rent_exclude_cards_and_corporations() {
    let (_tmp, ws) = farm_books();

    // 1. Landlord Merle Novak ($38,000 cash rent -> 1099-MISC Box 1!)
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-NOVAK".into(),
            legal_name: "Merle Novak".into(),
            tin_or_ein: "XXX-XX-4411".into(),
            entity_type: VendorEntityType::Individual,
            track_1099: true,
            form_1099_type: Form1099Type::MiscRent,
            is_attorney_or_medical: false,
            address: Some("RR 2, Wahoo, NE 68066".into()),
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();

    // 2. Custom Harvester LLC ($8,500 ACH + $1,200 Credit Card -> $8,500 on 1099-NEC, $1,200 excluded!)
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-HARVEST".into(),
            legal_name: "Platte Valley Custom Harvesting LLC".into(),
            tin_or_ein: "47-2233445".into(),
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

    // 3. C-Corp Supplier ($12,000 check -> EXCLUDED corporate entity!)
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-AGCORP".into(),
            legal_name: "Midwest Ag Supply Inc.".into(),
            tin_or_ein: "47-9988771".into(),
            entity_type: VendorEntityType::CCorp,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: None,
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();

    // 4. Attorney S-Corp ($2,500 check -> INCLUDED despite S-Corp per IRC § 6045(f)!)
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-LAW".into(),
            legal_name: "Keller Ag Law PC".into(),
            tin_or_ein: "47-6655443".into(),
            entity_type: VendorEntityType::SCorp,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: true,
            address: None,
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();

    // 5. Freelancer paid $450 check (below $600) + $900 PayPal (excluded 1099-K) -> NOT reportable!
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-FREELANCE".into(),
            legal_name: "Sam Rivera".into(),
            tin_or_ein: "XXX-XX-9012".into(),
            entity_type: VendorEntityType::SoleProp,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: None,
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();

    // Pay Merle Novak $38,000 via AP bill + Bank Checking
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "RENT-2026".into(),
            date: d(2026, 3, 1),
            due_date: Some(d(2026, 3, 15)),
            vendor_id: "V-NOVAK".into(),
            vendor_name: "Merle Novak".into(),
            printed_reference: "LEASE-2026".into(),
            receipt_id: None,
            offset_account: Some("6300".into()),
            description: "Cash rent 160 acres Saunders County".into(),
            amount: Some(dec("38000.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-NOVAK-1".into(),
            bill_id: "RENT-2026".into(),
            vendor_id: Some("V-NOVAK".into()),
            date: d(2026, 3, 10),
            amount: dec("38000.00"),
            pay_from_account: "1100".into(),
            reference: "CHECK #1045".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    // Pay Custom Harvester: $8,500 ACH + $1,200 Business Credit Card (2050)
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "HARV-2026".into(),
            date: d(2026, 10, 20),
            due_date: Some(d(2026, 11, 20)),
            vendor_id: "V-HARVEST".into(),
            vendor_name: "Platte Valley Custom Harvesting LLC".into(),
            printed_reference: "INV-882".into(),
            receipt_id: None,
            offset_account: Some("6360".into()),
            description: "Custom combining".into(),
            amount: Some(dec("9700.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-HARV-ACH".into(),
            bill_id: "HARV-2026".into(),
            vendor_id: Some("V-HARVEST".into()),
            date: d(2026, 10, 25),
            amount: dec("8500.00"),
            pay_from_account: "1100".into(),
            reference: "ACH-882".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-HARV-CC".into(),
            bill_id: "HARV-2026".into(),
            vendor_id: Some("V-HARVEST".into()),
            date: d(2026, 10, 26),
            amount: dec("1200.00"),
            pay_from_account: "2050".into(),
            reference: "VISA-882".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    // Pay C-Corp $12,000 check, Attorney S-Corp $2,500 check, Freelancer $450 check + $900 PayPal
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VP-CORP".into(),
            vendor_id: "V-AGCORP".into(),
            date: d(2026, 5, 1),
            amount: dec("12000.00"),
            payment_channel: PaymentChannel::Check,
            expense_account: "6320".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "Parts & supplies".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VP-LAW".into(),
            vendor_id: "V-LAW".into(),
            date: d(2026, 6, 10),
            amount: dec("2500.00"),
            payment_channel: PaymentChannel::Check,
            expense_account: "6360".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "Land lease legal review".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VP-FREE-CHK".into(),
            vendor_id: "V-FREELANCE".into(),
            date: d(2026, 7, 1),
            amount: dec("450.00"),
            payment_channel: PaymentChannel::Check,
            expense_account: "6360".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "Drone field photography".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VP-FREE-PP".into(),
            vendor_id: "V-FREELANCE".into(),
            date: d(2026, 7, 15),
            amount: dec("900.00"),
            payment_channel: PaymentChannel::ThirdPartyNetwork,
            expense_account: "6360".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "PayPal invoice #99".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let summary = compute_1099_summary(&ws, 2026).unwrap();

    // 1099-MISC Box 1 Rent: Merle Novak $38,000!
    assert_eq!(summary.misc_rent_vendors.len(), 1);
    assert_eq!(summary.misc_rent_vendors[0].vendor_id, "V-NOVAK");
    assert_eq!(summary.misc_rent_vendors[0].reportable_amount, dec("38000.00"));
    assert_eq!(summary.total_1099_misc_rent, dec("38000.00"));

    // 1099-NEC Box 1: Platte Valley ($8,500, $1,200 CC excluded!) + Keller Law S-Corp ($2,500) = $11,000!
    assert_eq!(summary.nec_vendors.len(), 2);
    assert_eq!(summary.total_1099_nec, dec("11000.00"));
    let harv = summary
        .nec_vendors
        .iter()
        .find(|v| v.vendor_id == "V-HARVEST")
        .unwrap();
    assert_eq!(harv.reportable_amount, dec("8500.00"));
    assert_eq!(harv.excluded_card_or_pse_amount, dec("1200.00"));

    // Excluded Corporate: Midwest Ag Supply Inc. ($12,000)
    assert_eq!(summary.excluded_corporate_vendors.len(), 1);
    assert_eq!(summary.excluded_corporate_vendors[0].vendor_id, "V-AGCORP");

    // Below Threshold: Sam Rivera ($450 check, $900 PayPal excluded under 1099-K)
    assert_eq!(summary.below_threshold_vendors.len(), 1);
    assert_eq!(summary.below_threshold_vendors[0].vendor_id, "V-FREELANCE");
    assert_eq!(summary.below_threshold_vendors[0].reportable_amount, dec("450.00"));
    assert_eq!(summary.below_threshold_vendors[0].excluded_card_or_pse_amount, dec("900.00"));

    // Total excluded 1099-K card/PSE = $1,200 + $900 = $2,100
    assert_eq!(summary.excluded_card_1099k_total, dec("2100.00"));

    // IRIS bulk 1099 CSV export includes all 3 reportable vendors (1 MISC + 2 NEC).
    let iris = build_1099_iris_export(&ws, 2026).unwrap();
    assert_eq!(iris.rows.len(), 3);
    assert!(iris.csv_content.contains("1099-MISC"));
    assert!(iris.csv_content.contains("1099-NEC"));
    assert!(iris.csv_content.contains("38000.00"));
}

#[test]
fn macrs_mid_quarter_bonus_depreciation_sec179_guard_and_partial_herd_culling() {
    let dir = tempfile::tempdir().unwrap();
    let ws = testing::books(
        dir.path().join("farm-v2"),
        CompanyDetails {
            legal_name: "Callahan Farms LLC".into(),
            company_code: "CALLAHAN".into(),
            currency: bomcad_erp_core::Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();

    // Seed checking balance so asset funding succeeds.
    crate::accounts::record_opening_balances(
        &ws,
        crate::accounts::OpeningBalanceRequest {
            entry_id: "OPEN-FARM".into(),
            date: d(2026, 1, 1),
            memo: "Opening".into(),
            lines: vec![
                crate::accounts::OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("500000.00"),
                    side: Some("debit".into()),
                },
                crate::accounts::OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("500000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Real property (27.5-yr residential / 39-yr commercial) MUST reject Section 179!
    assert!(
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: "BLDG-BAD".into(),
                name: "Machine Shed".into(),
                category: "buildings".into(),
                in_service_date: d(2026, 4, 15),
                acquisition_date: None,
                cost_basis: dec("100000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs39MidMonth,
                useful_life_months: None,
                section_179_election: Some(dec("10000.00")),
                bonus_depreciation_elected: false,
                bonus_depreciation_rate_override: None,
                is_real_property: true,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: None,
                opening_accumulated_depreciation: None,
                opening_depreciated_through_year: None,
                opening_section_179_carryforward: None,
                notes: String::new(),
                sign_off: owner(),
            },
        )
        .is_err(),
        "Section 179 is statutorily prohibited on 39-yr real property"
    );

    // 1. Register Q4 7-yr tractor ($100,000 placed in service Nov 10, 2026 -> >40% Q4 triggers Mid-Quarter!)
    let q4_tractor = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "TRAC-Q4".into(),
            name: "Case IH Magnum 340".into(),
            category: "machinery".into(),
            in_service_date: d(2026, 11, 10),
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
            enterprise_tag: Some("CORN-2026".into()),
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "Q4 acquisition".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(!q4_tractor.bonus_depreciation_elected);

    // 2. Register opt-in §168(k) bonus depreciation asset (3-yr MACRS breeding hog / tractor unit, 20% in 2026!).
    let bonus_asset = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "BOAR-3YR".into(),
            name: "Breeding Boar Herd (3-yr MACRS)".into(),
            category: "livestock".into(),
            in_service_date: d(2026, 2, 15),
            acquisition_date: None,
            cost_basis: dec("10000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs3,
            useful_life_months: None,
            section_179_election: None,
            bonus_depreciation_elected: true,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: LivestockClass::PurchasedBreeding,
            asset_account: "1500".into(),
            funding_account: Some("1100".into()),
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: Some(DepreciationTaxRegime::TcjaPhaseDown),
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "Opt-in 2026 20% bonus depreciation".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(bonus_asset.bonus_depreciation_elected);

    // 3. Register purchased breeding cow herd of 10 head ($25,000 = $2,500/head) placed in service Jan 2024 (held > 24 months for §1231!).
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "HERD-ANGUS-10".into(),
            name: "Purchased Angus Cow Herd (10 Head)".into(),
            category: "livestock".into(),
            in_service_date: d(2024, 1, 15),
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
            opening_accumulated_depreciation: Some(Decimal::ZERO),
            opening_depreciated_through_year: Some(2025),
            opening_section_179_carryforward: None,
            notes: "10-head herd".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Check Mid-Quarter trigger: 2026 Q4 personal property = $100,000 / $110,000 = 90.9% > 40%!
    let all_assets = list_fixed_assets(&ws).unwrap();
    assert!(is_mid_quarter_convention_triggered(&all_assets, 2026));

    // Post 2026 depreciation run!
    let run = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEP-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(run.mid_quarter_triggered);
    assert_eq!(run.total_bonus_depreciation, dec("2000.00"));
    // Q4 7-yr MACRS Mid-Quarter Year 1 = 3.57% * $100,000 = $3,570.00 (NOT $14,290 HY!).
    let trac_line = run.lines.iter().find(|l| l.asset_id == "TRAC-Q4").unwrap();
    assert_eq!(trac_line.total_depreciation, dec("3570.00"));
    assert!(trac_line.convention.contains("MQ"));

    // Partial cull 3 of 10 breeding cows in 2026 for $9,000 proceeds (pro-rata cost $7,500)!
    // Because 2026 depreciation was ALREADY posted for HERD-ANGUS-10, safe disposal-year
    // depreciation guard MUST NOT double-depreciate!
    let cull = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "CULL-2026-3HD".into(),
            asset_id: "HERD-ANGUS-10".into(),
            disposal_date: d(2026, 12, 31),
            sale_proceeds: dec("9000.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1100".into(),
            post_to_ledger: true,
            is_cattle_or_horse: true,
            culled_head_count: Some(3),
            auto_post_disposal_year_depreciation: true,
            notes: "Culled 3 open cows".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(cull.culled_head_count, Some(3));
    assert!(cull.is_partial_disposal);
    assert_eq!(cull.disposal_year_depreciation_posted, Decimal::ZERO);
    assert!(
        cull.section_1245_recapture > Decimal::ZERO && cull.section_1231_gain_loss > Decimal::ZERO,
        "3 culled cows sold above original $7,500 pro-rata cost split into §1245 recapture AND §1231 capital gain: {cull:?}"
    );

    // Herd remains active with 7 remaining head and 70% remaining cost basis ($17,500)!
    let updated_herd = list_fixed_assets(&ws)
        .unwrap()
        .into_iter()
        .find(|a| a.asset_id == "HERD-ANGUS-10")
        .unwrap();
    assert_eq!(updated_herd.status, "active");
    assert_eq!(updated_herd.remaining_head_count, Some(7));
    assert_eq!(updated_herd.cost_basis, dec("17500.00"));

    // Verify GL Trial Balance split into 4910 (§1231) and 4920 (§1245)!
    let engine = build_finance_engine(&ws).unwrap();
    let tb = engine
        .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
        .unwrap();
    assert_eq!(
        -tb.account_debit_minus_credit("4910"),
        cull.section_1231_gain_loss
    );
    assert_eq!(
        -tb.account_debit_minus_credit("4920"),
        cull.section_1245_recapture
    );
}

#[test]
fn head_count_disposed_alias_performs_partial_breeding_herd_cull_and_macrs_aliases_parse() {
    // Verify MACRS real-property aliases deserialize cleanly.
    assert_eq!(
        serde_json::from_str::<DepreciationMethod>("\"macrs27_5\"").unwrap(),
        DepreciationMethod::Macrs27_5MidMonth
    );
    assert_eq!(
        serde_json::from_str::<DepreciationMethod>("\"macrs_27_5\"").unwrap(),
        DepreciationMethod::Macrs27_5MidMonth
    );
    assert_eq!(
        serde_json::from_str::<DepreciationMethod>("\"macrs39\"").unwrap(),
        DepreciationMethod::Macrs39MidMonth
    );
    assert_eq!(
        serde_json::from_str::<DepreciationMethod>("\"macrs_39\"").unwrap(),
        DepreciationMethod::Macrs39MidMonth
    );

    let (_tmp, ws) = farm_books();
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "HERD-BREED-20".into(),
            name: "Purchased Breeding Cows (20 Head)".into(),
            category: "livestock".into(),
            in_service_date: d(2024, 1, 10),
            acquisition_date: None,
            cost_basis: dec("40000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs5,
            useful_life_months: None,
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: Some(20),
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
            notes: "20-head breeding herd".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Deserialize payload using legacy/UI alias `head_count_disposed` instead of `culled_head_count`.
    let req: DisposeFixedAssetRequest = serde_json::from_value(serde_json::json!({
        "disposal_id": "CULL-ALIAS-4HD",
        "asset_id": "HERD-BREED-20",
        "disposal_date": "2026-06-15",
        "sale_proceeds": "9200.00",
        "proceeds_account": "1100",
        "head_count_disposed": 4,
        "sign_off": { "confirmed": true, "actor_id": "derek", "role": "admin" }
    }))
    .unwrap();
    assert_eq!(req.culled_head_count, Some(4));

    let disp = dispose_fixed_asset(&ws, req).unwrap();
    assert!(disp.is_partial_disposal);
    assert_eq!(disp.culled_head_count, Some(4));
    assert_eq!(disp.cost_basis, dec("8000.00"));

    // Must NOT dispose the entire herd: 16 head and $32,000 cost basis remain active!
    let herd = list_fixed_assets(&ws)
        .unwrap()
        .into_iter()
        .find(|a| a.asset_id == "HERD-BREED-20")
        .unwrap();
    assert_eq!(herd.status, "active");
    assert!(herd.disposal.is_none());
    assert_eq!(herd.remaining_head_count, Some(16));
    assert_eq!(herd.cost_basis, dec("32000.00"));
    assert_eq!(herd.partial_disposals.len(), 1);
}

#[test]
fn reversing_loan_payment_restores_balance_status_and_master_store() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;
    use crate::reports::{ReverseJournalRequest, reverse_journal};

    let dir = TempDir::new().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        Arc::clone(&tenant_db),
        CompanyCode::new("FARM01"),
        dir.path().join("attachments"),
        None,
    )
    .unwrap();

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-LOAN-TEST".into(),
            date: d(2026, 1, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("100000.00"),
                    side: None,
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("100000.00"),
                    side: None,
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-TRACTOR-1".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "Farm Credit Services".into(),
            liability_account: Some("2500".into()),
            original_principal: dec("20000.00"),
            credit_limit: None,
            apr_percent: dec("6.00"),
            origination_date: d(2026, 1, 15),
            maturity_date: d(2028, 1, 15),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(24),
            proceeds_account: Some("1100".into()),
            enterprise_tag: Some("GRAIN".into()),
            is_mortgage: None,
            notes: "Equipment note".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Pay off the entire $20,000 loan + $500 interest -> status becomes "paid_off".
    let payoff = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "PAY-FULL-01".into(),
            loan_id: "LOAN-TRACTOR-1".into(),
            date: d(2026, 6, 1),
            total_payment: Some(dec("20500.00")),
            principal_amount: Some(dec("20000.00")),
            interest_amount: Some(dec("500.00")),
            use_actual_365_interest: false,
            pay_from_account: "1100".into(),
            memo: "Full payoff".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let paid_off_loan = list_loans(&ws)
        .unwrap()
        .into_iter()
        .find(|l| l.loan_id == "LOAN-TRACTOR-1")
        .unwrap();
    assert_eq!(paid_off_loan.current_principal_balance, dec("0.00"));
    assert_eq!(paid_off_loan.status, "paid_off");
    assert_eq!(paid_off_loan.last_activity_date, Some(d(2026, 6, 1)));
    assert_eq!(list_loan_payments(&ws, Some("LOAN-TRACTOR-1"), None).unwrap().len(), 1);

    // Reverse the payoff journal entry!
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: payoff.journal_entry_id.clone(),
            date: d(2026, 6, 2),
            reason: "Reversed erroneous payoff".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Subledger balance, status, last_activity_date, and payment list MUST all restore!
    let restored = list_loans(&ws)
        .unwrap()
        .into_iter()
        .find(|l| l.loan_id == "LOAN-TRACTOR-1")
        .unwrap();
    assert_eq!(restored.current_principal_balance, dec("20000.00"));
    assert_eq!(restored.total_principal_paid, dec("0.00"));
    assert_eq!(restored.total_interest_paid, dec("0.00"));
    assert_eq!(restored.status, "active");
    assert_eq!(restored.last_activity_date, Some(d(2026, 1, 15)));
    assert!(list_loan_payments(&ws, Some("LOAN-TRACTOR-1"), None).unwrap().is_empty());

    // MasterStore projection MUST also reflect restored balance and Active status immediately!
    let master_loan = tenant_db
        .with_reader(|conn| MasterStore::get::<MasterLoanRecord>(conn, "LOAN-TRACTOR-1"))
        .unwrap()
        .expect("master loan exists");
    assert_eq!(master_loan.data.current_balance, dec("20000.00"));
    assert_eq!(master_loan.data.status, MasterLoanStatus::Active);
}

#[test]
fn farm_macrs_150db_tables_match_irs_pub_946_table_a14_and_obbba_limits() {
    // Every 150% DB HY and MQ table must sum to exact 1.0000.
    for method in [
        DepreciationMethod::Macrs3_150Db,
        DepreciationMethod::Macrs5_150Db,
        DepreciationMethod::Macrs7_150Db,
        DepreciationMethod::Macrs10_150Db,
        DepreciationMethod::Macrs15_150Db,
        DepreciationMethod::Macrs20_150Db,
    ] {
        let hy = method.macrs_table().expect("HY table");
        let sum: Decimal = hy.iter().map(|s| s.parse::<Decimal>().unwrap()).sum();
        assert_eq!(sum, Decimal::ONE, "HY 150% DB sum mismatch for {method:?}");
        for q in 0..4 {
            let mq = method.macrs_mid_quarter_table(q).expect("MQ table");
            let mq_sum: Decimal = mq.iter().map(|s| s.parse::<Decimal>().unwrap()).sum();
            assert_eq!(mq_sum, Decimal::ONE, "MQ Q{} 150% DB sum mismatch for {method:?}", q + 1);
        }
    }

    // Verify post-TCJA (>= 2018) ag_farm defaults to 200% DB for 3/5/7/10-yr machinery
    // and 150% DB for 15/20-yr structures, while pre-2018 ag_farm defaults to 150% DB.
    assert_eq!(
        DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 5),
        DepreciationMethod::Macrs5
    );
    assert_eq!(
        DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 7),
        DepreciationMethod::Macrs7
    );
    assert_eq!(
        DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 10),
        DepreciationMethod::Macrs10
    );
    assert_eq!(
        DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 15),
        DepreciationMethod::Macrs15_150Db
    );
    assert_eq!(
        DepreciationMethod::default_for_profile(Some(BusinessProfile::AgFarm), 20),
        DepreciationMethod::Macrs20_150Db
    );
    assert_eq!(
        DepreciationMethod::default_for_profile_in_year(Some(BusinessProfile::AgFarm), 7, 2017),
        DepreciationMethod::Macrs7_150Db
    );
    assert_eq!(
        DepreciationMethod::default_for_profile_in_year(Some(BusinessProfile::AgFarm), 10, 2017),
        DepreciationMethod::Macrs10_150Db
    );
    assert_eq!(
        DepreciationMethod::default_for_profile(Some(BusinessProfile::SmbGeneral), 7),
        DepreciationMethod::Macrs7
    );

    // Verify serde aliases for 150% DB methods.
    assert_eq!(
        serde_json::from_str::<DepreciationMethod>("\"macrs_7_150db\"").unwrap(),
        DepreciationMethod::Macrs7_150Db
    );
    assert_eq!(
        serde_json::from_str::<DepreciationMethod>("\"macrs10_150\"").unwrap(),
        DepreciationMethod::Macrs10_150Db
    );

    // Verify statutory Section 179 & Bonus options (TCJA vs OBBBA 2025).
    assert_eq!(
        statutory_section_179_limits_for_regime(2025, DepreciationTaxRegime::TcjaPhaseDown),
        (Decimal::from(1_250_000), Decimal::from(3_130_000))
    );
    assert_eq!(
        statutory_section_179_limits_for_regime(2025, DepreciationTaxRegime::Obbba2025),
        (Decimal::from(2_500_000), Decimal::from(4_000_000))
    );
    assert_eq!(
        statutory_bonus_depreciation_rate_for_regime(2025, DepreciationTaxRegime::TcjaPhaseDown),
        dec("0.40")
    );
    assert_eq!(
        statutory_bonus_depreciation_rate_for_regime(2025, DepreciationTaxRegime::Obbba2025),
        dec("1.00")
    );

    // End-to-end 7-year and 10-year 150% DB farm machinery depreciation vs IRS Pub. 946 Table A-14.
    let (_tmp, ws) = farm_books();
    let combine = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "COMBINE-7YR".into(),
            name: "John Deere S780 Combine".into(),
            category: "machinery".into(),
            in_service_date: d(2025, 4, 10),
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
            funding_account: None,
            enterprise_tag: Some("CORN".into()),
            serial_or_vin: None,
            declining_balance_pct: Some(150),
            tax_regime: Some(DepreciationTaxRegime::Obbba2025),
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "7-yr 150% DB farm machinery".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(combine.method, DepreciationMethod::Macrs7_150Db);

    let bin = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "GRAINBIN-10YR".into(),
            name: "Single-Purpose Hog Barn".into(),
            category: "structures".into(),
            in_service_date: d(2025, 5, 1),
            acquisition_date: None,
            cost_basis: dec("100000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs10_150Db,
            useful_life_months: None,
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: Some(DepreciationTaxRegime::Obbba2025),
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "10-yr 150% DB ag structure".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(bin.method, DepreciationMethod::Macrs10_150Db);

    let run_2025 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEP-150DB-2025".into(),
            tax_year: 2025,
            posting_date: d(2025, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: Some(DepreciationTaxRegime::Obbba2025),
            sign_off: owner(),
        },
    )
    .unwrap();
    let c25 = run_2025.lines.iter().find(|l| l.asset_id == "COMBINE-7YR").unwrap();
    let b25 = run_2025.lines.iter().find(|l| l.asset_id == "GRAINBIN-10YR").unwrap();
    // Table A-14 Year 1: 7-yr = 10.71%, 10-yr = 7.50%
    assert_eq!(c25.regular_depreciation, dec("10710.00"));
    assert_eq!(b25.regular_depreciation, dec("7500.00"));

    let run_2026 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEP-150DB-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: Some(DepreciationTaxRegime::Obbba2025),
            sign_off: owner(),
        },
    )
    .unwrap();
    let c26 = run_2026.lines.iter().find(|l| l.asset_id == "COMBINE-7YR").unwrap();
    let b26 = run_2026.lines.iter().find(|l| l.asset_id == "GRAINBIN-10YR").unwrap();
    // Table A-14 Year 2: 7-yr = 19.13%, 10-yr = 13.88%
    assert_eq!(c26.regular_depreciation, dec("19130.00"));
    assert_eq!(b26.regular_depreciation, dec("13880.00"));

    // Verify schedule has statutory_options and zero "-0.00" strings anywhere in serialized JSON.
    let sched = fixed_asset_schedule(&ws, 2026).unwrap();
    assert!(sched.statutory_options.is_some());
    let json = serde_json::to_string(&sched).unwrap();
    assert!(!json.contains("-0.00"), "schedule must never contain -0.00: {json}");
}

#[test]
fn form_1099_threshold_uses_600_through_2025_and_2000_from_2026() {
    assert_eq!(form_1099_threshold(2024), dec("600.00"));
    assert_eq!(form_1099_threshold(2025), dec("600.00"));
    assert_eq!(form_1099_threshold(2026), dec("2000.00"));
    assert_eq!(form_1099_threshold(2027), dec("2000.00"));

    let dir = tempfile::tempdir().unwrap();
    let ws = testing::books(
        dir.path().join("obbba-1099"),
        CompanyDetails {
            legal_name: "Cedar Creek Farms LLC".into(),
            company_code: "CCF1".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: Some("47-1112223".into()),
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".into(),
        },
    )
    .unwrap();

    crate::accounts::record_opening_balances(
        &ws,
        crate::accounts::OpeningBalanceRequest {
            entry_id: "OPEN-1099-OBBBA".into(),
            date: d(2025, 1, 1),
            memo: "Opening cash".into(),
            lines: vec![
                crate::accounts::OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("50000.00"),
                    side: Some("debit".into()),
                },
                crate::accounts::OpeningBalanceLine {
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
            legal_name: "Prairie Fence & Welding".into(),
            tin_or_ein: "123-45-6789".into(),
            entity_type: VendorEntityType::SoleProp,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: Some("200 County Rd 4, Wahoo, NE 68066".into()),
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-SPRAY".into(),
            legal_name: "Platte Aerial Applicators".into(),
            tin_or_ein: "98-7654321".into(),
            entity_type: VendorEntityType::Llc,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: Some("500 Airfield Rd, Fremont, NE 68025".into()),
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();

    // $1,200 in 2025 meets the $600 threshold; $1,200 in 2026 stays below the $2,000 threshold.
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VP-2025-FENCE".into(),
            vendor_id: "V-FENCE".into(),
            date: d(2025, 8, 10),
            amount: dec("1200.00"),
            payment_channel: PaymentChannel::Check,
            expense_account: "6360".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "2025 fence work".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VP-2026-FENCE".into(),
            vendor_id: "V-FENCE".into(),
            date: d(2026, 4, 15),
            amount: dec("1200.00"),
            payment_channel: PaymentChannel::Check,
            expense_account: "6360".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "2026 fence work".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VP-2026-SPRAY".into(),
            vendor_id: "V-SPRAY".into(),
            date: d(2026, 6, 20),
            amount: dec("2100.00"),
            payment_channel: PaymentChannel::Ach,
            expense_account: "6360".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "2026 aerial spraying".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let sum_2025 = compute_1099_summary(&ws, 2025).unwrap();
    assert_eq!(sum_2025.reporting_threshold, dec("600.00"));
    assert_eq!(sum_2025.nec_vendors.len(), 1);
    assert_eq!(sum_2025.nec_vendors[0].vendor_id, "V-FENCE");
    assert!(sum_2025.below_threshold_vendors.is_empty());

    let sum_2026 = compute_1099_summary(&ws, 2026).unwrap();
    assert_eq!(sum_2026.reporting_threshold, dec("2000.00"));
    assert_eq!(sum_2026.nec_vendors.len(), 1);
    assert_eq!(sum_2026.nec_vendors[0].vendor_id, "V-SPRAY");
    assert_eq!(sum_2026.below_threshold_vendors.len(), 1);
    assert_eq!(sum_2026.below_threshold_vendors[0].vendor_id, "V-FENCE");
    assert!(
        sum_2026.below_threshold_vendors[0]
            .exclusion_reason
            .as_deref()
            .unwrap_or("")
            .contains("$2000.00")
    );
}

#[test]
fn form_1099_misc_box6_vet_receipt_cash_only_quick_entry_and_post_tcja_farm_macrs() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;
    use crate::receipts::{
        ApproveReceiptRequest, IngestReceiptRequest, ReceiptSplitLine, approve_receipt,
        ingest_receipt,
    };

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("AG1099");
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

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OPEN-AG1099".into(),
            date: d(2025, 1, 1),
            memo: "Opening cash".into(),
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

    // 1. Incorporated vet clinic (C-Corp) paid on 6310 -> reportable on 1099-MISC Box 6.
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-VET-CORP".into(),
            legal_name: "Cedar Valley Veterinary Clinic PC".into(),
            tin_or_ein: "47-5556667".into(),
            entity_type: VendorEntityType::CCorp,
            track_1099: true,
            form_1099_type: Form1099Type::MiscMedical,
            is_attorney_or_medical: false,
            address: Some("100 Vet Way, Ames, IA 50010".into()),
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "VP-VET-CORP".into(),
            vendor_id: "V-VET-CORP".into(),
            date: d(2026, 4, 10),
            amount: dec("2600.00"),
            payment_channel: PaymentChannel::Check,
            expense_account: "6310".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: Some("CATTLE-2026".into()),
            memo: "Herd pregnancy checks".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // 2. Unprofiled quick-entry ACH vet payment on 6310 -> 1099-MISC Box 6 + missing_w9 flagged.
    let engine = build_finance_engine(&ws).unwrap();
    let actor = owner().require_confirmed(&company, "test.vet_qe").unwrap();
    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "QE-VET-ACH-1".into(),
                company: company.clone(),
                posting_date: d(2026, 5, 12),
                document_date: d(2026, 5, 12),
                period: FiscalPeriod::from_date(d(2026, 5, 12)),
                reference: "ACH-VET-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("6310", dec("2400.00"), Currency::USD, "Vet call")
                        .with_dimensions(
                            DimensionTags::new().with_custom("payee", "Prairie Animal Clinic"),
                        ),
                    JournalLine::credit("1100", dec("2400.00"), Currency::USD, "ACH payment"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    // 3. Tracked custom-hire vendor paid via approved receipt with patronage credit (-$320 on 4130)
    // and a second receipt booked to unpaid AP (2100): only net cash settlement counts on cash basis.
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-COOP-HIRE".into(),
            legal_name: "Heartland Custom Application".into(),
            tin_or_ein: "47-8889990".into(),
            entity_type: VendorEntityType::Llc,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: None,
            w9_on_file: false,
            sign_off: owner(),
        },
    )
    .unwrap();
    let rcpt_cash = ingest_receipt(
        &ws,
        IngestReceiptRequest {
            filename: "custom-hire-cash.txt".into(),
            mime_type: "text/plain".into(),
            content_base64: None,
            raw_text: Some(
                "Heartland Custom Application\nDate: 2026-06-01\nCustom spraying $2,500.00\nPatronage credit -$320.00\nTOTAL DUE: $2,180.00"
                    .into(),
            ),
            search_statement_account: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    approve_receipt(
        &ws,
        ApproveReceiptRequest {
            receipt_id: rcpt_cash.receipt_id,
            date: d(2026, 6, 1),
            vendor: "Heartland Custom Application".into(),
            paid_from_account: "1100".into(),
            attach_only_to_journal_id: None,
            link_statement_line_id: None,
            splits: vec![
                ReceiptSplitLine {
                    category_account: "6130".into(),
                    amount: dec("2500.00"),
                    job_or_wbs: None,
                    memo: "Custom spraying".into(),
                },
                ReceiptSplitLine {
                    category_account: "4130".into(),
                    amount: dec("-320.00"),
                    job_or_wbs: None,
                    memo: "Patronage credit".into(),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();
    let rcpt_ap = ingest_receipt(
        &ws,
        IngestReceiptRequest {
            filename: "custom-hire-ap.txt".into(),
            mime_type: "text/plain".into(),
            content_base64: None,
            raw_text: Some(
                "Heartland Custom Application\nDate: 2026-06-15\nCustom baling\nTOTAL DUE: $900.00"
                    .into(),
            ),
            search_statement_account: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    approve_receipt(
        &ws,
        ApproveReceiptRequest {
            receipt_id: rcpt_ap.receipt_id,
            date: d(2026, 6, 15),
            vendor: "Heartland Custom Application".into(),
            paid_from_account: "2100".into(),
            attach_only_to_journal_id: None,
            link_statement_line_id: None,
            splits: vec![ReceiptSplitLine {
                category_account: "6130".into(),
                amount: dec("900.00"),
                job_or_wbs: None,
                memo: "Unpaid custom baling".into(),
            }],
            sign_off: owner(),
        },
    )
    .unwrap();

    let summary = compute_1099_summary(&ws, 2026).unwrap();
    assert_eq!(summary.misc_medical_vendors.len(), 2);
    assert_eq!(summary.total_1099_misc_medical, dec("5000.00"));
    assert!(summary.excluded_corporate_vendors.is_empty());

    let unprofiled_vet = summary
        .misc_medical_vendors
        .iter()
        .find(|v| v.legal_name == "Prairie Animal Clinic")
        .expect("unprofiled vet row");
    assert_eq!(unprofiled_vet.form_1099_type, Form1099Type::MiscMedical);
    assert!(unprofiled_vet.missing_w9);
    assert!(!unprofiled_vet.w9_on_file);
    assert!(summary.missing_w9_vendor_ids.contains(&unprofiled_vet.vendor_id));

    let coop_nec = summary
        .nec_vendors
        .iter()
        .find(|v| v.vendor_id == "V-COOP-HIRE")
        .expect("coop custom hire row");
    assert_eq!(coop_nec.reportable_amount, dec("2180.00"));
    assert!(coop_nec.missing_w9);
    assert!(summary.missing_w9_vendor_ids.contains(&"V-COOP-HIRE".to_string()));

    // 4. Post-TCJA ag_farm 7-yr tractor defaults to 200% DB (14.29% Year 1); 20-yr barn stays 150% DB;
    // pre-2018 7-yr equipment defaults to 150% DB; explicit 150% DB election is honored.
    let tractor_2026 = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "TRACTOR-2026".into(),
            name: "Row Crop Tractor".into(),
            category: "machinery".into(),
            in_service_date: d(2026, 3, 1),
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
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "Post-TCJA 200% DB default".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(tractor_2026.method, DepreciationMethod::Macrs7);

    let shed_2026 = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "SHED-2026".into(),
            name: "Machine Shed".into(),
            category: "buildings".into(),
            in_service_date: d(2026, 4, 1),
            acquisition_date: None,
            cost_basis: dec("80000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs20,
            useful_life_months: None,
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: LivestockClass::None,
            asset_account: "1510".into(),
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "20-yr farm building stays 150% DB".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(shed_2026.method, DepreciationMethod::Macrs20_150Db);

    let pre_tcja_disk = register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "DISK-2017".into(),
            name: "2017 Field Disk".into(),
            category: "machinery".into(),
            in_service_date: d(2017, 5, 1),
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
            funding_account: None,
            enterprise_tag: None,
            serial_or_vin: None,
            declining_balance_pct: None,
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "Pre-TCJA 150% DB default".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(pre_tcja_disk.method, DepreciationMethod::Macrs7_150Db);

    let dep_run = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEP-TCJA-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["TRACTOR-2026".into()],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(dep_run.lines[0].regular_depreciation, dec("14290.00"));
}

