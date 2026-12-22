use super::*;

#[test]
fn section_179_business_income_carryforward_prevents_double_deduction_and_recovers_in_later_years()
{
    let (_tmp, ws) = farm_books();

    // Asset 1: $100,000 7-yr tractor with full $100,000 § 179 election and 100% OBBBA bonus enabled.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "CF-FULL-179".into(),
            name: "Row Crop Tractor".into(),
            category: "machinery".into(),
            in_service_date: d(2025, 4, 1),
            acquisition_date: Some(d(2025, 4, 1)),
            cost_basis: dec("100000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: Some(dec("100000.00")),
            bonus_depreciation_elected: true,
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
            notes: "Full § 179 election tested under income cap".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let yr1 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "CF-2025".into(),
            tax_year: 2025,
            posting_date: d(2025, 12, 31),
            asset_ids: vec!["CF-FULL-179".into()],
            business_income_limit: Some(dec("30000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(yr1.lines.len(), 1);
    assert_eq!(yr1.lines[0].section_179_amount, dec("30000.00"));
    assert_eq!(yr1.lines[0].bonus_depreciation_amount, Decimal::ZERO);
    assert_eq!(yr1.lines[0].regular_depreciation, Decimal::ZERO);
    assert_eq!(yr1.lines[0].total_depreciation, dec("30000.00"));
    assert_eq!(yr1.lines[0].section_179_carryforward, dec("70000.00"));
    assert_eq!(yr1.section_179_carryforward, dec("70000.00"));

    let after_yr1 = list_fixed_assets(&ws)
        .unwrap()
        .into_iter()
        .find(|a| a.asset_id == "CF-FULL-179")
        .unwrap();
    assert_eq!(after_yr1.accumulated_depreciation, dec("30000.00"));
    assert_eq!(after_yr1.section_179_carryforward, dec("70000.00"));

    let yr2 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "CF-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["CF-FULL-179".into()],
            business_income_limit: Some(dec("50000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(yr2.lines[0].section_179_amount, dec("50000.00"));
    assert_eq!(yr2.lines[0].bonus_depreciation_amount, Decimal::ZERO);
    assert_eq!(yr2.lines[0].regular_depreciation, Decimal::ZERO);
    assert_eq!(yr2.lines[0].section_179_carryforward, dec("20000.00"));
    assert_eq!(yr2.lines[0].ending_accumulated_depreciation, dec("80000.00"));

    let yr3 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "CF-2027".into(),
            tax_year: 2027,
            posting_date: d(2027, 12, 31),
            asset_ids: vec!["CF-FULL-179".into()],
            business_income_limit: Some(dec("100000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(yr3.lines[0].section_179_amount, dec("20000.00"));
    assert_eq!(yr3.lines[0].total_depreciation, dec("20000.00"));
    assert_eq!(yr3.lines[0].section_179_carryforward, Decimal::ZERO);
    assert_eq!(yr3.lines[0].ending_accumulated_depreciation, dec("100000.00"));
    assert_eq!(yr3.lines[0].ending_adjusted_basis, Decimal::ZERO);

    let yr4 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "CF-2028".into(),
            tax_year: 2028,
            posting_date: d(2028, 12, 31),
            asset_ids: vec!["CF-FULL-179".into()],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(yr4.lines.is_empty());

    // A second 2025 run in the same workspace cannot reuse the $30,000 business income limit already consumed by CF-FULL-179.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "CF-SECOND-179".into(),
            name: "Grain Cart".into(),
            category: "machinery".into(),
            in_service_date: d(2025, 6, 1),
            acquisition_date: None,
            cost_basis: dec("20000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: Some(dec("20000.00")),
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
            notes: "Second 2025 asset under same $30,000 income cap".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    let capped_same_year = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "CF-2025-SECOND".into(),
            tax_year: 2025,
            posting_date: d(2025, 12, 31),
            asset_ids: vec!["CF-SECOND-179".into()],
            business_income_limit: Some(dec("30000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(capped_same_year.lines[0].section_179_amount, Decimal::ZERO);
    assert_eq!(capped_same_year.lines[0].section_179_carryforward, dec("20000.00"));

    // Asset 2 (fresh workspace): partial $60,000 § 179 election + MACRS on remaining $40,000 basis.
    let (_tmp2, ws) = farm_books();
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "CF-PARTIAL-179".into(),
            name: "16-Row Planter".into(),
            category: "machinery".into(),
            in_service_date: d(2025, 5, 1),
            acquisition_date: None,
            cost_basis: dec("100000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs7,
            useful_life_months: None,
            section_179_election: Some(dec("60000.00")),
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
            notes: "Partial § 179 with MACRS remainder".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    let p1 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "CF-P-2025".into(),
            tax_year: 2025,
            posting_date: d(2025, 12, 31),
            asset_ids: vec!["CF-PARTIAL-179".into()],
            business_income_limit: Some(dec("20000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(p1.lines[0].section_179_amount, dec("20000.00"));
    assert_eq!(p1.lines[0].section_179_carryforward, dec("40000.00"));
    // MACRS Year 1 applies to $40,000 ($100,000 - $60,000 elected), yielding $5,716.00.
    assert_eq!(p1.lines[0].regular_depreciation, dec("5716.00"));

    let p2 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "CF-P-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec!["CF-PARTIAL-179".into()],
            business_income_limit: Some(dec("100000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(p2.lines[0].section_179_amount, dec("40000.00"));
    assert_eq!(p2.lines[0].section_179_carryforward, Decimal::ZERO);
    assert_eq!(p2.lines[0].regular_depreciation, dec("9796.00"));

    for yr in 2027..=2032 {
        post_depreciation_run(
            &ws,
            PostDepreciationRunRequest {
                run_id: format!("CF-P-{yr}"),
                tax_year: yr,
                posting_date: d(yr, 12, 31),
                asset_ids: vec!["CF-PARTIAL-179".into()],
                business_income_limit: None,
                tax_regime: None,
                sign_off: owner(),
            },
        )
        .unwrap();
    }
    let finished = list_fixed_assets(&ws)
        .unwrap()
        .into_iter()
        .find(|a| a.asset_id == "CF-PARTIAL-179")
        .unwrap();
    assert_eq!(finished.accumulated_depreciation, dec("100000.00"));
    assert_eq!(finished.net_book_value, Decimal::ZERO);
}

#[test]
fn obbba_2025_defaults_for_2025_plus_and_enforces_jan_19_bonus_cutoff() {
    assert_eq!(
        StatutoryDepreciationOptions::for_year(2024).default_regime,
        DepreciationTaxRegime::TcjaPhaseDown
    );
    assert_eq!(
        StatutoryDepreciationOptions::for_year(2025).default_regime,
        DepreciationTaxRegime::Obbba2025
    );
    let opts_2025 = StatutoryDepreciationOptions::for_year(2025);
    assert_eq!(opts_2025.obbba_section_179_max, Decimal::from(2_500_000));
    assert_eq!(
        opts_2025.obbba_section_179_phaseout,
        Decimal::from(4_000_000)
    );
    let opts_2026 = StatutoryDepreciationOptions::for_year(2026);
    assert_eq!(opts_2026.default_regime, DepreciationTaxRegime::Obbba2025);
    assert_eq!(opts_2026.obbba_section_179_max, Decimal::from(2_560_000));
    assert_eq!(
        opts_2026.obbba_section_179_phaseout,
        Decimal::from(4_090_000)
    );
    assert_eq!(
        statutory_section_179_limits_for_regime(2025, DepreciationTaxRegime::Obbba2025),
        (Decimal::from(2_500_000), Decimal::from(4_000_000))
    );
    assert_eq!(
        statutory_section_179_limits_for_regime(2026, DepreciationTaxRegime::Obbba2025),
        (Decimal::from(2_560_000), Decimal::from(4_090_000))
    );
    assert_eq!(
        statutory_bonus_depreciation_rate_for_date(d(2024, 6, 15), DepreciationTaxRegime::Obbba2025),
        dec("0.60")
    );
    assert_eq!(
        statutory_bonus_depreciation_rate_for_date(d(2025, 1, 19), DepreciationTaxRegime::Obbba2025),
        dec("0.40")
    );
    assert_eq!(
        statutory_bonus_depreciation_rate_for_date(d(2025, 1, 20), DepreciationTaxRegime::Obbba2025),
        dec("1.00")
    );
    assert_eq!(
        statutory_bonus_depreciation_rate_for_date(d(2026, 2, 1), DepreciationTaxRegime::TcjaPhaseDown),
        dec("0.20")
    );
    // Cross-year binding contract (acquired Dec 2024, placed in service Mar 2025) falls back
    // to the 2025 placed-in-service TCJA rate (40%), never the 2024 rate (60%) or 100% OBBBA.
    assert_eq!(
        statutory_bonus_depreciation_rate_for_dates(
            d(2025, 3, 1),
            Some(d(2024, 12, 15)),
            DepreciationTaxRegime::Obbba2025
        ),
        dec("0.40")
    );

    let (_tmp, ws) = farm_books();
    for (id, dt, regime) in [
        ("CUTOFF-JAN19", d(2025, 1, 19), None),
        ("CUTOFF-JAN20", d(2025, 1, 20), None),
        (
            "EXPLICIT-TCJA",
            d(2025, 6, 15),
            Some(DepreciationTaxRegime::TcjaPhaseDown),
        ),
    ] {
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: id.into(),
                name: id.into(),
                category: "machinery".into(),
                in_service_date: dt,
                acquisition_date: Some(dt),
                cost_basis: dec("10000.00"),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                bonus_depreciation_elected: true,
                bonus_depreciation_rate_override: None,
                is_real_property: false,
                head_count: None,
                livestock_class: LivestockClass::None,
                asset_account: "1500".into(),
                funding_account: None,
                enterprise_tag: None,
                serial_or_vin: None,
                declining_balance_pct: None,
                tax_regime: regime,
                opening_accumulated_depreciation: None,
                opening_depreciated_through_year: None,
                opening_section_179_carryforward: None,
                notes: String::new(),
                sign_off: owner(),
            },
        )
        .unwrap();
    }

    let run = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "OBBBA-CUTOFF-2025".into(),
            tax_year: 2025,
            posting_date: d(2025, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    let jan19 = run.lines.iter().find(|l| l.asset_id == "CUTOFF-JAN19").unwrap();
    let jan20 = run.lines.iter().find(|l| l.asset_id == "CUTOFF-JAN20").unwrap();
    let tcja = run.lines.iter().find(|l| l.asset_id == "EXPLICIT-TCJA").unwrap();
    assert_eq!(jan19.bonus_depreciation_amount, dec("4000.00"));
    assert_eq!(jan20.bonus_depreciation_amount, dec("10000.00"));
    assert_eq!(jan20.regular_depreciation, Decimal::ZERO);
    assert_eq!(tcja.bonus_depreciation_amount, dec("4000.00"));
}

#[test]
fn unprofiled_repair_6250_and_equipment_rent_6240_flag_1099_and_iris_uses_box6_column() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("AG6250");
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
            entry_id: "OPEN-AG6250".into(),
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

    let engine = build_finance_engine(&ws).unwrap();
    let actor = owner().require_confirmed(&company, "test.6250").unwrap();
    for (id, acct, amt, payee) in [
        ("QE-REP-HI", "6250", "2800.00", "Miller Diesel Repair"),
        ("QE-RENT-HI", "6240", "3100.00", "Valley Equipment Rental"),
        ("QE-REP-LO", "6250", "450.00", "County Bolt Supply"),
        ("QE-VET-HI", "6310", "2600.00", "Prairie Animal Clinic"),
    ] {
        engine
            .post_journal(
                ws.store(),
                &actor,
                JournalEntry {
                    id: id.into(),
                    company: company.clone(),
                    posting_date: d(2026, 5, 10),
                    document_date: d(2026, 5, 10),
                    period: FiscalPeriod::from_date(d(2026, 5, 10)),
                    reference: id.into(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(acct, dec(amt), Currency::USD, payee)
                            .with_dimensions(DimensionTags::new().with_custom("payee", payee)),
                        JournalLine::credit("1100", dec(amt), Currency::USD, "Checking"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )
            .unwrap();
    }

    let summary = compute_1099_summary(&ws, 2026).unwrap();
    let repair = summary
        .nec_vendors
        .iter()
        .find(|v| v.legal_name == "Miller Diesel Repair")
        .expect("high-dollar 6250 repair flagged on 1099-NEC");
    assert!(repair.missing_w9);
    assert_eq!(repair.reportable_amount, dec("2800.00"));
    assert!(summary.missing_w9_vendor_ids.contains(&repair.vendor_id));

    let rent = summary
        .misc_rent_vendors
        .iter()
        .find(|v| v.legal_name == "Valley Equipment Rental")
        .expect("high-dollar 6240 equipment rent flagged on 1099-MISC Box 1");
    assert!(rent.missing_w9);
    assert_eq!(rent.reportable_amount, dec("3100.00"));
    assert!(summary.missing_w9_vendor_ids.contains(&rent.vendor_id));

    assert!(
        summary
            .below_threshold_vendors
            .iter()
            .any(|v| v.legal_name == "County Bolt Supply")
    );
    assert!(
        !summary
            .nec_vendors
            .iter()
            .any(|v| v.legal_name == "County Bolt Supply")
    );

    let iris = build_1099_iris_export(&ws, 2026).unwrap();
    assert!(
        iris.csv_content.starts_with(
            "TaxYear,FormType,PayerName,PayerTIN,RecipientVendorId,RecipientName,RecipientTIN,RecipientAddress,Box1Amount,Box6Amount,W9OnFile\n"
        ),
        "{}",
        iris.csv_content
    );
    let vet_row = iris
        .rows
        .iter()
        .find(|r| r.recipient_legal_name == "Prairie Animal Clinic")
        .expect("vet row in IRIS export");
    assert_eq!(vet_row.box_1_amount, "");
    assert_eq!(vet_row.box_6_amount, "2600.00");
    let rent_row = iris
        .rows
        .iter()
        .find(|r| r.recipient_legal_name == "Valley Equipment Rental")
        .expect("rent row in IRIS export");
    assert_eq!(rent_row.box_1_amount, "3100.00");
    assert_eq!(rent_row.box_6_amount, "");
}

#[test]
fn multi_bill_check_counts_all_bills_and_classifies_ap_vet_and_unprofiled_vendors() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;
    use crate::checks::{WriteCheckRequest, write_check};

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("MB1099");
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
            entry_id: "OPEN-MB1099".into(),
            date: d(2026, 1, 1),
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

    // 1. Profiled custom-hire vendor paid across two bills on a single check ($1,100 + $1,300 = $2,400).
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-COMBINE".into(),
            legal_name: "Platte Custom Combining LLC".into(),
            tin_or_ein: "47-1002003".into(),
            entity_type: VendorEntityType::Llc,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: Some("10 Grain Rd, Wahoo, NE 68066".into()),
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();
    let c_b1 = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "COMB-1".into(),
            date: d(2026, 9, 10),
            due_date: Some(d(2026, 10, 10)),
            vendor_id: "V-COMBINE".into(),
            vendor_name: "Platte Custom Combining LLC".into(),
            printed_reference: "INV-C1".into(),
            receipt_id: None,
            offset_account: Some("6130".into()),
            description: "North 80 combining".into(),
            amount: Some(dec("1100.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let c_b2 = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "COMB-2".into(),
            date: d(2026, 9, 15),
            due_date: Some(d(2026, 10, 15)),
            vendor_id: "V-COMBINE".into(),
            vendor_name: "Platte Custom Combining LLC".into(),
            printed_reference: "INV-C2".into(),
            receipt_id: None,
            offset_account: Some("6130".into()),
            description: "South 80 combining".into(),
            amount: Some(dec("1300.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    write_check(
        &ws,
        WriteCheckRequest {
            issue_method: None,
            check_id: Some("CHK-MB-COMB".into()),
            check_number: Some("4001".into()),
            bank_account_code: "1100".into(),
            date: d(2026, 9, 25),
            payee_vendor_id: Some("V-COMBINE".into()),
            payee_name: "Platte Custom Combining LLC".into(),
            memo: "Settle both combining bills".into(),
            lines: vec![],
            apply_to_bills: vec![],
            apply_to_bill_ids: vec![c_b1.internal_bill_id, c_b2.internal_bill_id],
            payee_address_lines: vec![],
            bank_name: None,
            micr: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    // 2. Profiled C-Corp vet clinic created with default Nec, paid on 6310 via multi-bill check -> Box 6.
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-VET-PC".into(),
            legal_name: "Boone Veterinary Associates PC".into(),
            tin_or_ein: "47-4445556".into(),
            entity_type: VendorEntityType::CCorp,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: Some("220 Main St, Boone, IA 50036".into()),
            w9_on_file: true,
            sign_off: owner(),
        },
    )
    .unwrap();
    let v_b1 = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "VET-PC-1".into(),
            date: d(2026, 4, 5),
            due_date: Some(d(2026, 5, 5)),
            vendor_id: "V-VET-PC".into(),
            vendor_name: "Boone Veterinary Associates PC".into(),
            printed_reference: "V-101".into(),
            receipt_id: None,
            offset_account: Some("6310".into()),
            description: "Spring herd vaccinations".into(),
            amount: Some(dec("1400.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let v_b2 = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "VET-PC-2".into(),
            date: d(2026, 4, 18),
            due_date: Some(d(2026, 5, 18)),
            vendor_id: "V-VET-PC".into(),
            vendor_name: "Boone Veterinary Associates PC".into(),
            printed_reference: "V-102".into(),
            receipt_id: None,
            offset_account: Some("6310".into()),
            description: "Pregnancy testing".into(),
            amount: Some(dec("1200.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    write_check(
        &ws,
        WriteCheckRequest {
            issue_method: None,
            check_id: Some("CHK-MB-VETPC".into()),
            check_number: Some("4002".into()),
            bank_account_code: "1100".into(),
            date: d(2026, 4, 28),
            payee_vendor_id: Some("V-VET-PC".into()),
            payee_name: "Boone Veterinary Associates PC".into(),
            memo: "Settle April vet bills".into(),
            lines: vec![],
            apply_to_bills: vec![],
            apply_to_bill_ids: vec![v_b1.internal_bill_id, v_b2.internal_bill_id],
            payee_address_lines: vec![],
            bank_name: None,
            micr: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    // 3. Unprofiled vet vendor paid across two 6310 bills on one check -> synthesized Box 6 + missing W-9.
    let uv_b1 = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "UVET-1".into(),
            date: d(2026, 6, 2),
            due_date: Some(d(2026, 7, 2)),
            vendor_id: "V-UNPROF-VET".into(),
            vendor_name: "Cedar Creek Large Animal Vet".into(),
            printed_reference: "UV-1".into(),
            receipt_id: None,
            offset_account: Some("6310".into()),
            description: "Calf scours treatment".into(),
            amount: Some(dec("1150.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    let uv_b2 = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "UVET-2".into(),
            date: d(2026, 6, 12),
            due_date: Some(d(2026, 7, 12)),
            vendor_id: "V-UNPROF-VET".into(),
            vendor_name: "Cedar Creek Large Animal Vet".into(),
            printed_reference: "UV-2".into(),
            receipt_id: None,
            offset_account: Some("6310".into()),
            description: "Bull breeding soundness".into(),
            amount: Some(dec("1250.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    write_check(
        &ws,
        WriteCheckRequest {
            issue_method: None,
            check_id: Some("CHK-MB-UVET".into()),
            check_number: Some("4003".into()),
            bank_account_code: "1100".into(),
            date: d(2026, 6, 20),
            payee_vendor_id: Some("V-UNPROF-VET".into()),
            payee_name: "Cedar Creek Large Animal Vet".into(),
            memo: "June vet care".into(),
            lines: vec![],
            apply_to_bills: vec![],
            apply_to_bill_ids: vec![uv_b1.internal_bill_id, uv_b2.internal_bill_id],
            payee_address_lines: vec![],
            bank_name: None,
            micr: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    // 4. Unprofiled repair shop paid on 6250 via AP bill payment -> synthesized 1099-NEC + missing W-9.
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "UREP-1".into(),
            date: d(2026, 7, 1),
            due_date: Some(d(2026, 7, 31)),
            vendor_id: "V-UNPROF-REP".into(),
            vendor_name: "Heartland Diesel & Hydraulic".into(),
            printed_reference: "R-701".into(),
            receipt_id: None,
            offset_account: Some("6250".into()),
            description: "Combine hydraulic pump overhaul".into(),
            amount: Some(dec("2200.00")),
            attachment_id: None,
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-UREP-1".into(),
            bill_id: "UREP-1".into(),
            vendor_id: Some("V-UNPROF-REP".into()),
            date: d(2026, 7, 15),
            amount: dec("2200.00"),
            pay_from_account: "1100".into(),
            reference: "ACH-REP-701".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    let summary = compute_1099_summary(&ws, 2026).unwrap();
    assert!(summary.excluded_corporate_vendors.is_empty());

    let combine_row = summary
        .nec_vendors
        .iter()
        .find(|v| v.vendor_id == "V-COMBINE")
        .expect("multi-bill custom combiner row");
    assert_eq!(combine_row.reportable_amount, dec("2400.00"));
    assert_eq!(combine_row.payment_count, 2);

    let unprof_rep = summary
        .nec_vendors
        .iter()
        .find(|v| v.vendor_id == "V-UNPROF-REP")
        .expect("unprofiled 6250 AP repair row");
    assert_eq!(unprof_rep.reportable_amount, dec("2200.00"));
    assert!(unprof_rep.missing_w9);
    assert!(summary.missing_w9_vendor_ids.contains(&"V-UNPROF-REP".to_string()));

    let vet_pc = summary
        .misc_medical_vendors
        .iter()
        .find(|v| v.vendor_id == "V-VET-PC")
        .expect("profiled C-Corp vet routed to 1099-MISC Box 6");
    assert_eq!(vet_pc.form_1099_type, Form1099Type::MiscMedical);
    assert_eq!(vet_pc.reportable_amount, dec("2600.00"));
    assert_eq!(vet_pc.payment_count, 2);

    let unprof_vet = summary
        .misc_medical_vendors
        .iter()
        .find(|v| v.vendor_id == "V-UNPROF-VET")
        .expect("unprofiled multi-bill AP vet routed to 1099-MISC Box 6");
    assert_eq!(unprof_vet.form_1099_type, Form1099Type::MiscMedical);
    assert_eq!(unprof_vet.reportable_amount, dec("2400.00"));
    assert_eq!(unprof_vet.payment_count, 2);
    assert!(unprof_vet.missing_w9);
    assert!(summary.missing_w9_vendor_ids.contains(&"V-UNPROF-VET".to_string()));

    let iris = build_1099_iris_export(&ws, 2026).unwrap();
    assert_eq!(iris.total_1099_nec, dec("4600.00"));
    assert_eq!(iris.total_1099_misc_medical, dec("5000.00"));
    let iris_vet_pc = iris
        .rows
        .iter()
        .find(|r| r.recipient_vendor_id == "V-VET-PC")
        .expect("IRIS row for V-VET-PC");
    assert_eq!(iris_vet_pc.box_1_amount, "");
    assert_eq!(iris_vet_pc.box_6_amount, "2600.00");
    let iris_unprof_vet = iris
        .rows
        .iter()
        .find(|r| r.recipient_vendor_id == "V-UNPROF-VET")
        .expect("IRIS row for V-UNPROF-VET");
    assert_eq!(iris_unprof_vet.box_1_amount, "");
    assert_eq!(iris_unprof_vet.box_6_amount, "2400.00");
    assert!(!iris_unprof_vet.w9_on_file);
}

#[test]
fn feeder_resale_livestock_disposals_report_gross_line_1a_and_basis_line_1b_on_schedule_f() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("FEEDER1A");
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
            entry_id: "OPEN-FEEDER".into(),
            date: d(2026, 1, 1),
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

    // Register 4 feeder steer lots on 1360 (Feeder Livestock Held for Resale).
    for (id, name, cost) in [
        ("STEER-GAIN", "Lot 1 Feeder Steers (Gain)", "20000.00"),
        ("STEER-LOSS", "Lot 2 Feeder Steers (Loss)", "18000.00"),
        ("STEER-EVEN", "Lot 3 Feeder Steers (Break-Even)", "5000.00"),
        ("STEER-DEAD", "Lot 4 Feeder Steer (Death Loss)", "1500.00"),
    ] {
        register_fixed_asset(
            &ws,
            RegisterFixedAssetRequest {
                asset_id: id.into(),
                name: name.into(),
                category: "livestock".into(),
                in_service_date: d(2026, 2, 1),
                cost_basis: dec(cost),
                salvage_value: Decimal::ZERO,
                method: DepreciationMethod::Macrs5,
                useful_life_months: None,
                section_179_election: None,
                livestock_class: LivestockClass::FeederResale,
                asset_account: "1360".into(),
                funding_account: Some("1100".into()),
                enterprise_tag: Some("CATTLE-2026".into()),
                serial_or_vin: None,
                notes: name.into(),
                sign_off: owner(),
                ..Default::default()
            },
        )
        .unwrap();
    }

    // Dispose Loss lot first to verify negative Line 1c on Schedule F without touching Form 4797 (6590).
    let disp_loss = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "DISP-STEER-LOSS".into(),
            asset_id: "STEER-LOSS".into(),
            disposal_date: d(2026, 8, 10),
            sale_proceeds: dec("12000.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1100".into(),
            post_to_ledger: true,
            is_cattle_or_horse: true,
            notes: "Sold at market decline".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(disp_loss.total_gain_loss, dec("-6000.00"));
    assert_eq!(disp_loss.form_4797_part, "Schedule F Part I Line 1");

    for basis in [
        crate::types::AccountingBasis::Cash,
        crate::types::AccountingBasis::Accrual,
    ] {
        let sf_loss = crate::reports::build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            basis,
        )
        .unwrap();
        let line = |code: &str| {
            sf_loss
                .part_i_income
                .iter()
                .find(|l| l.line == code)
                .unwrap()
                .amount
        };
        assert_eq!(line("1a"), dec("12000.00"));
        assert_eq!(line("1b"), dec("18000.00"));
        assert_eq!(line("1c"), dec("-6000.00"));
        assert_eq!(sf_loss.gross_farm_income_line_9, dec("-6000.00"));
        assert_eq!(sf_loss.net_farm_profit_line_34, dec("-6000.00"));
        assert!(sf_loss.form_4797_part_i_iii.is_empty());
        assert_eq!(sf_loss.form_4797_net_total, Decimal::ZERO);
    }

    // Dispose Gain, Break-Even, and $0-proceeds Death Loss lots.
    for (did, aid, proceeds) in [
        ("DISP-STEER-GAIN", "STEER-GAIN", "30000.00"),
        ("DISP-STEER-EVEN", "STEER-EVEN", "5000.00"),
        ("DISP-STEER-DEAD", "STEER-DEAD", "0.00"),
    ] {
        dispose_fixed_asset(
            &ws,
            DisposeFixedAssetRequest {
                disposal_id: did.into(),
                asset_id: aid.into(),
                disposal_date: d(2026, 9, 15),
                sale_proceeds: dec(proceeds),
                disposal_costs: Decimal::ZERO,
                proceeds_account: "1100".into(),
                post_to_ledger: true,
                is_cattle_or_horse: true,
                notes: did.into(),
                sign_off: owner(),
                ..Default::default()
            },
        )
        .unwrap();
    }

    for basis in [
        crate::types::AccountingBasis::Cash,
        crate::types::AccountingBasis::Accrual,
    ] {
        let sf = crate::reports::build_schedule_f_report(
            &ws,
            d(2026, 1, 1),
            d(2026, 12, 31),
            basis,
        )
        .unwrap();
        let line = |code: &str| {
            sf.part_i_income
                .iter()
                .find(|l| l.line == code)
                .unwrap()
                .amount
        };
        // 1a = 12,000 + 30,000 + 5,000 + 0 = 47,000; 1b = 18,000 + 20,000 + 5,000 + 1,500 = 44,500; 1c = 2,500.
        assert_eq!(line("1a"), dec("47000.00"));
        assert_eq!(line("1b"), dec("44500.00"));
        assert_eq!(line("1c"), dec("2500.00"));
        assert_eq!(sf.gross_farm_income_line_9, dec("2500.00"));
        assert_eq!(sf.net_farm_profit_line_34, dec("2500.00"));
        assert!(sf.form_4797_part_i_iii.is_empty());
        assert_eq!(sf.form_4797_net_total, Decimal::ZERO);
    }

    let engine = build_finance_engine(&ws).unwrap();
    let tb = engine
        .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
        .unwrap();
    assert!(tb.is_balanced);
    assert_eq!(tb.account_debit_minus_credit("1360"), Decimal::ZERO);
    assert_eq!(tb.account_debit_minus_credit("6590"), Decimal::ZERO);
}

#[test]
fn receipt_1099_prefers_approved_vendor_and_je_dimensions_over_ocr_and_receipt_hash() {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_master::{BusinessProfile, MasterStore};
    use bomcad_platform_db::TenantDb;

    use crate::receipts::{
        ApproveReceiptRequest, IngestReceiptRequest, ReceiptSplitLine, approve_receipt,
        ingest_receipt,
    };

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("RCPT1099");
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
            entry_id: "OPEN-RCPT1099".into(),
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
            vendor_id: "V-WELD".into(),
            legal_name: "Prairie Custom Welding LLC".into(),
            tin_or_ein: "47-8889991".into(),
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

    // Noisy OCR vendor overridden at approval matches the tracked vendor profile.
    let r1 = ingest_receipt(
        &ws,
        IngestReceiptRequest {
            filename: "garbled-weld.txt".into(),
            mime_type: "text/plain".into(),
            content_base64: None,
            raw_text: Some(
                "PR4IRIE W3LD\nDate: 2026-05-05\nCombine repair\nTOTAL $2,400.00".into(),
            ),
            search_statement_account: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    approve_receipt(
        &ws,
        ApproveReceiptRequest {
            receipt_id: r1.receipt_id,
            date: d(2026, 5, 5),
            vendor: "Prairie Custom Welding LLC".into(),
            paid_from_account: "1100".into(),
            attach_only_to_journal_id: None,
            link_statement_line_id: None,
            splits: vec![ReceiptSplitLine {
                category_account: "6250".into(),
                amount: dec("2400.00"),
                job_or_wbs: None,
                memo: "Combine weld".into(),
            }],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Missing OCR vendor overridden at approval surfaces the real payee name rather than RCPT-<hash>.
    let r2 = ingest_receipt(
        &ws,
        IngestReceiptRequest {
            filename: "blank-ocr-haying.txt".into(),
            mime_type: "text/plain".into(),
            content_base64: None,
            raw_text: Some("Date: 2026-06-10\nTOTAL $2,200.00".into()),
            search_statement_account: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    approve_receipt(
        &ws,
        ApproveReceiptRequest {
            receipt_id: r2.receipt_id,
            date: d(2026, 6, 10),
            vendor: "Miller Custom Haying".into(),
            paid_from_account: "1100".into(),
            attach_only_to_journal_id: None,
            link_statement_line_id: None,
            splits: vec![ReceiptSplitLine {
                category_account: "6130".into(),
                amount: dec("2200.00"),
                job_or_wbs: None,
                memo: "Custom baling".into(),
            }],
            sign_off: owner(),
        },
    )
    .unwrap();

    let summary = compute_1099_summary(&ws, 2026).unwrap();
    let tracked = summary
        .nec_vendors
        .iter()
        .find(|v| v.vendor_id == "V-WELD")
        .expect("tracked vendor matched via approved_vendor");
    assert_eq!(tracked.reportable_amount, dec("2400.00"));
    assert!(tracked.reportable);

    let unprofiled = summary
        .nec_vendors
        .iter()
        .find(|v| v.legal_name == "Miller Custom Haying")
        .expect("unprofiled vendor uses approved vendor name");
    assert_eq!(unprofiled.vendor_id, "DIRECT-miller-custom-haying");
    assert_eq!(unprofiled.reportable_amount, dec("2200.00"));
    assert!(unprofiled.missing_w9);

    for v in summary
        .nec_vendors
        .iter()
        .chain(summary.below_threshold_vendors.iter())
    {
        assert!(
            !v.vendor_id.contains("RCPT-") && !v.legal_name.contains("RCPT-"),
            "synthetic receipt hash leaked into 1099 row: {v:?}"
        );
    }
}

#[test]
fn partial_herd_cull_preserves_prior_year_schedule_ties_1590_and_scales_sec179() {
    let (_tmp, ws) = farm_books();

    // Register a 10-head breeding herd in 2025 with $25,000 basis and $10,000 § 179 election.
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "HERD-SEC179-10".into(),
            name: "Purchased Angus Breeding Herd (10 Head)".into(),
            category: "livestock".into(),
            in_service_date: d(2025, 2, 1),
            acquisition_date: None,
            cost_basis: dec("25000.00"),
            salvage_value: Decimal::ZERO,
            method: DepreciationMethod::Macrs5,
            useful_life_months: None,
            section_179_election: Some(dec("10000.00")),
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
            notes: "10-head breeding herd with partial § 179".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // 2025 depreciation: $10,000 § 179 + 20% MACRS Yr 1 on remaining $15,000 = $13,000.
    let run25 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEP-HERD-2025".into(),
            tax_year: 2025,
            posting_date: d(2025, 12, 31),
            asset_ids: vec![],
            business_income_limit: Some(dec("100000.00")),
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    let line25 = run25
        .lines
        .iter()
        .find(|l| l.asset_id == "HERD-SEC179-10")
        .unwrap();
    assert_eq!(line25.section_179_amount, dec("10000.00"));
    assert_eq!(line25.regular_depreciation, dec("3000.00"));
    assert_eq!(line25.total_depreciation, dec("13000.00"));

    let sched25_before = fixed_asset_schedule(&ws, 2025).unwrap();
    assert_eq!(sched25_before.total_cost_basis, dec("25000.00"));
    assert_eq!(sched25_before.total_accumulated_depreciation, dec("13000.00"));
    assert_eq!(sched25_before.total_net_book_value, dec("12000.00"));

    // Cull 3 of 10 head in 2026: clears $7,500 cost basis and $3,900 accumulated depreciation.
    let cull = dispose_fixed_asset(
        &ws,
        DisposeFixedAssetRequest {
            disposal_id: "CULL-HERD-2026-3HD".into(),
            asset_id: "HERD-SEC179-10".into(),
            disposal_date: d(2026, 4, 15),
            sale_proceeds: dec("9000.00"),
            disposal_costs: Decimal::ZERO,
            proceeds_account: "1100".into(),
            post_to_ledger: true,
            is_cattle_or_horse: true,
            culled_head_count: Some(3),
            auto_post_disposal_year_depreciation: false,
            notes: "Partial herd cull of 3 open cows".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(cull.is_partial_disposal);
    assert_eq!(cull.cost_basis, dec("7500.00"));
    assert_eq!(cull.accumulated_depreciation, dec("3900.00"));

    // Unposted 2026 schedule projects MACRS on 7/10 surviving basis ($17,500 - $7,000 = $10,500).
    let sched26_preview = fixed_asset_schedule(&ws, 2026).unwrap();
    let row26_preview = sched26_preview
        .rows
        .iter()
        .find(|r| r.asset_id == "HERD-SEC179-10")
        .unwrap();
    assert_eq!(row26_preview.cost_basis, dec("17500.00"));
    assert_eq!(row26_preview.beginning_accumulated_depreciation, dec("13000.00"));
    assert_eq!(row26_preview.current_year_depreciation, dec("3360.00"));
    assert!(!row26_preview.current_year_posted);
    assert_eq!(row26_preview.ending_accumulated_depreciation, dec("12460.00"));

    // 2026 depreciation scales prior § 179 pro-rata by 7/10 ($7,000), leaving $10,500 MACRS basis.
    // MACRS 5-year Yr 2 (32%) * $10,500 = $3,360.00.
    let run26 = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEP-HERD-2026".into(),
            tax_year: 2026,
            posting_date: d(2026, 12, 31),
            asset_ids: vec![],
            business_income_limit: None,
            tax_regime: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    let line26 = run26
        .lines
        .iter()
        .find(|l| l.asset_id == "HERD-SEC179-10")
        .unwrap();
    assert_eq!(line26.section_179_amount, Decimal::ZERO);
    assert_eq!(line26.regular_depreciation, dec("3360.00"));
    assert_eq!(line26.total_depreciation, dec("3360.00"));
    assert_eq!(line26.ending_accumulated_depreciation, dec("12460.00"));
    assert_eq!(line26.ending_adjusted_basis, dec("5040.00"));

    // 2025 schedule stays unchanged at original 10-head basis and ties to 2025-12-31 GL 1500/1590.
    let sched25 = fixed_asset_schedule(&ws, 2025).unwrap();
    let row25 = sched25
        .rows
        .iter()
        .find(|r| r.asset_id == "HERD-SEC179-10")
        .unwrap();
    assert_eq!(row25.cost_basis, dec("25000.00"));
    assert_eq!(row25.beginning_accumulated_depreciation, Decimal::ZERO);
    assert_eq!(row25.current_year_depreciation, dec("13000.00"));
    assert_eq!(row25.ending_accumulated_depreciation, dec("13000.00"));
    assert_eq!(row25.adjusted_tax_basis, dec("12000.00"));
    assert_eq!(sched25.total_cost_basis, dec("25000.00"));
    assert_eq!(sched25.total_accumulated_depreciation, dec("13000.00"));
    assert_eq!(sched25.total_net_book_value, dec("12000.00"));
    assert!(sched25.form_4797_disposals.is_empty());

    let engine = build_finance_engine(&ws).unwrap();
    let tb25 = engine
        .trial_balance(ws.store(), ws.company(), d(2025, 12, 31))
        .unwrap();
    assert_eq!(tb25.account_debit_minus_credit("1500"), sched25.total_cost_basis);
    assert_eq!(
        -tb25.account_debit_minus_credit("1590"),
        sched25.total_accumulated_depreciation
    );

    // 2026 schedule shows 7-head basis, cleared accum depr, and ties to 2026-12-31 GL 1500/1590.
    let sched26 = fixed_asset_schedule(&ws, 2026).unwrap();
    let row26 = sched26
        .rows
        .iter()
        .find(|r| r.asset_id == "HERD-SEC179-10")
        .unwrap();
    assert_eq!(row26.cost_basis, dec("17500.00"));
    assert_eq!(row26.beginning_accumulated_depreciation, dec("13000.00"));
    assert_eq!(row26.current_year_depreciation, dec("3360.00"));
    assert!(row26.current_year_posted);
    assert_eq!(row26.ending_accumulated_depreciation, dec("12460.00"));
    assert_eq!(row26.adjusted_tax_basis, dec("5040.00"));
    assert_eq!(sched26.total_cost_basis, dec("17500.00"));
    assert_eq!(sched26.total_accumulated_depreciation, dec("12460.00"));
    assert_eq!(sched26.total_net_book_value, dec("5040.00"));
    assert_eq!(sched26.form_4797_disposals.len(), 1);

    let tb26 = engine
        .trial_balance(ws.store(), ws.company(), d(2026, 12, 31))
        .unwrap();
    assert!(tb26.is_balanced);
    assert_eq!(tb26.account_debit_minus_credit("1500"), sched26.total_cost_basis);
    assert_eq!(
        -tb26.account_debit_minus_credit("1590"),
        sched26.total_accumulated_depreciation
    );

    // 2027 roll-forward begins at 2026 ending 1590 ($12,460) and projects 19.2% * $10,500 = $2,016.
    let sched27 = fixed_asset_schedule(&ws, 2027).unwrap();
    let row27 = sched27
        .rows
        .iter()
        .find(|r| r.asset_id == "HERD-SEC179-10")
        .unwrap();
    assert_eq!(row27.cost_basis, dec("17500.00"));
    assert_eq!(row27.beginning_accumulated_depreciation, dec("12460.00"));
    assert_eq!(row27.current_year_depreciation, dec("2016.00"));
}

#[test]
fn farm_mortgage_flag_and_2530_routing_separates_line_21a_and_21b() {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    use crate::accounts::{CreateAccountRequest, create_account};

    let dir = tempfile::tempdir().unwrap();
    let tenant_db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("MRTG21A");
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
            entry_id: "OPEN-MRTG".into(),
            date: d(2026, 1, 1),
            memo: "Opening cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("500000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("500000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // Custom liability account whose COA name contains "mortgage".
    create_account(
        &ws,
        CreateAccountRequest {
            code: "2535".into(),
            name: "East Pasture Mortgage Payable".into(),
            account_type: AccountType::Liability,
            role: AccountRole::LoanPayable,
            parent_code: None,
            tax_line_hint: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    // 1. Explicit is_mortgage = Some(true) on a generic lender routes to 6210 (Line 21a).
    let explicit_yes = register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-FLAG-YES".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "First National Bank".into(),
            liability_account: Some("2520".into()),
            original_principal: dec("100000.00"),
            credit_limit: None,
            apr_percent: dec("6.00"),
            origination_date: d(2026, 1, 15),
            maturity_date: d(2036, 1, 15),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(10),
            proceeds_account: Some("1100".into()),
            enterprise_tag: None,
            is_mortgage: Some(true),
            notes: "Generic note flagged as mortgage".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(explicit_yes.is_mortgage, Some(true));
    assert_eq!(explicit_yes.notes, "Generic note flagged as mortgage");

    // 2. Liability account 2530 routes to 6210 (Line 21a) with generic lender and omitted flag.
    let acct_2530 = register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-ACCT-2530".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "First National Bank".into(),
            liability_account: Some("2530".into()),
            original_principal: dec("200000.00"),
            credit_limit: None,
            apr_percent: dec("5.50"),
            origination_date: d(2026, 1, 15),
            maturity_date: d(2046, 1, 15),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(20),
            proceeds_account: Some("1100".into()),
            enterprise_tag: None,
            is_mortgage: None,
            notes: "Annual bank note".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(acct_2530.liability_account, AccountCode::from("2530"));
    assert_eq!(acct_2530.is_mortgage, None);

    // 3. Explicit is_mortgage = Some(false) opts out even on a Farm Credit lender and 2530.
    let explicit_no = register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-FLAG-NO".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "Farm Credit Services".into(),
            liability_account: Some("2530".into()),
            original_principal: dec("80000.00"),
            credit_limit: None,
            apr_percent: dec("6.50"),
            origination_date: d(2026, 1, 15),
            maturity_date: d(2031, 1, 15),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(5),
            proceeds_account: Some("1100".into()),
            enterprise_tag: None,
            is_mortgage: Some(false),
            notes: "Equipment note on farmland credit line".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(explicit_no.is_mortgage, Some(false));

    // 4. Mortgage keyword in notes routes to 6210 and persists on LoanRecord.
    let notes_kw = register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-NOTES-KW".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "Valley Community Bank".into(),
            liability_account: Some("2500".into()),
            original_principal: dec("150000.00"),
            credit_limit: None,
            apr_percent: dec("5.75"),
            origination_date: d(2026, 1, 15),
            maturity_date: d(2041, 1, 15),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(15),
            proceeds_account: Some("1100".into()),
            enterprise_tag: None,
            is_mortgage: None,
            notes: "80-acre farmland purchase (Form 1098)".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(notes_kw.notes, "80-acre farmland purchase (Form 1098)");

    // 5. Custom COA liability account name containing "mortgage" routes to 6210.
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-COA-NAME".into(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "Regional Bank".into(),
            liability_account: Some("2535".into()),
            original_principal: dec("90000.00"),
            credit_limit: None,
            apr_percent: dec("6.25"),
            origination_date: d(2026, 1, 15),
            maturity_date: d(2036, 1, 15),
            payment_frequency: PaymentFrequency::Annual,
            term_periods: Some(10),
            proceeds_account: Some("1100".into()),
            enterprise_tag: None,
            is_mortgage: None,
            notes: "Note 4".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Replay via list_loans preserves is_mortgage and notes.
    let listed = list_loans(&ws).unwrap();
    let listed_yes = listed.iter().find(|l| l.loan_id == "LOAN-FLAG-YES").unwrap();
    assert_eq!(listed_yes.is_mortgage, Some(true));
    let listed_no = listed.iter().find(|l| l.loan_id == "LOAN-FLAG-NO").unwrap();
    assert_eq!(listed_no.is_mortgage, Some(false));
    let listed_kw = listed.iter().find(|l| l.loan_id == "LOAN-NOTES-KW").unwrap();
    assert_eq!(listed_kw.notes, "80-acre farmland purchase (Form 1098)");

    // MasterStore sync reflects mortgage vs operating interest accounts.
    let m_2530 = tenant_db
        .with_reader(|conn| MasterStore::get::<MasterLoanRecord>(conn, "LOAN-ACCT-2530"))
        .unwrap()
        .unwrap();
    assert_eq!(m_2530.data.interest_expense_account, AccountCode::from("6210"));
    let m_no = tenant_db
        .with_reader(|conn| MasterStore::get::<MasterLoanRecord>(conn, "LOAN-FLAG-NO"))
        .unwrap()
        .unwrap();
    assert_eq!(m_no.data.interest_expense_account, AccountCode::from("6215"));

    // Record payments and verify interest line account routing.
    let cases = [
        ("PMT-YES", "LOAN-FLAG-YES", "1100.00", "6210"),
        ("PMT-2530", "LOAN-ACCT-2530", "2200.00", "6210"),
        ("PMT-NO", "LOAN-FLAG-NO", "1500.00", "6215"),
        ("PMT-KW", "LOAN-NOTES-KW", "3300.00", "6210"),
        ("PMT-COA", "LOAN-COA-NAME", "400.00", "6210"),
    ];
    for (pid, lid, int_amt, expected_acct) in cases {
        let pmt = record_loan_payment(
            &ws,
            RecordLoanPaymentRequest {
                payment_id: pid.into(),
                loan_id: lid.into(),
                date: d(2026, 6, 15),
                total_payment: None,
                principal_amount: Some(dec("1000.00")),
                interest_amount: Some(dec(int_amt)),
                use_actual_365_interest: false,
                pay_from_account: "1100".into(),
                memo: pid.into(),
                sign_off: owner(),
            },
        )
        .unwrap();
        let je = find_existing_journal(&ws, &pmt.journal_entry_id)
            .unwrap()
            .unwrap();
        assert!(
            je.entry
                .lines
                .iter()
                .any(|l| l.account == AccountCode::from(expected_acct) && l.debit == dec(int_amt)),
            "loan {lid} expected interest on {expected_acct}, lines={:?}",
            je.entry.lines
        );
    }

    // Schedule F Line 21a sums the four mortgage loans ($7,000); Line 21b holds the opt-out loan ($1,500).
    let sf = crate::reports::build_schedule_f_report(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        crate::types::AccountingBasis::Cash,
    )
    .unwrap();
    let line_amt = |code: &str| {
        sf.part_ii_expenses
            .iter()
            .find(|l| l.line == code)
            .map(|l| l.amount)
            .unwrap_or(Decimal::ZERO)
    };
    assert_eq!(line_amt("21a"), dec("7000.00"));
    assert_eq!(line_amt("21b"), dec("1500.00"));

    // Omitting is_mortgage and notes in JSON deserializes cleanly via serde defaults.
    let parsed: RegisterLoanRequest = serde_json::from_value(serde_json::json!({
        "loan_id": "LOAN-JSON-DEF",
        "loan_kind": "term_loan",
        "lender_name": "First National Bank",
        "liability_account": "2530",
        "original_principal": "50000.00",
        "apr_percent": "6.00",
        "origination_date": "2026-01-01",
        "maturity_date": "2036-01-01"
    }))
    .unwrap();
    assert_eq!(parsed.is_mortgage, None);
    assert!(parsed.notes.is_empty());
}

#[test]
fn multi_draw_actual_365_loan_accrues_interest_across_every_balance_interval() {
    let (_tmp, ws) = farm_books();
    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOC-MULTI".into(),
            loan_kind: LoanKind::OperatingLoc,
            lender_name: "Prairie Ag Credit".into(),
            liability_account: Some("2310".into()),
            original_principal: dec("10000.00"),
            credit_limit: Some(dec("50000.00")),
            apr_percent: dec("10.00"),
            origination_date: d(2026, 1, 1),
            maturity_date: d(2026, 12, 31),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: None,
            proceeds_account: Some("1100".into()),
            enterprise_tag: None,
            is_mortgage: Some(false),
            notes: "Operating LOC".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Draw another $5,000 on Jan 16 without settling the first 15 days of accrued interest ($41.10).
    record_loan_draw(
        &ws,
        RecordLoanDrawRequest {
            draw_id: "DRAW-JAN16".into(),
            loan_id: "LOC-MULTI".into(),
            date: d(2026, 1, 16),
            amount: dec("5000.00"),
            deposit_account: "1100".into(),
            memo: "Mid-month draw".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Payment on Jan 31 must accrue both intervals:
    // $10,000 * 10% * 15/365 ($41.09589...) + $15,000 * 10% * 15/365 ($61.64383...) = $102.74.
    let pmt = record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "PMT-JAN31".into(),
            loan_id: "LOC-MULTI".into(),
            date: d(2026, 1, 31),
            principal_amount: None,
            interest_amount: None,
            total_payment: Some(dec("1000.00")),
            use_actual_365_interest: true,
            pay_from_account: "1100".into(),
            memo: "Jan 31 payment".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    assert_eq!(pmt.interest_amount, dec("102.74"));
    assert_eq!(pmt.principal_amount, dec("897.26"));
    assert_eq!(pmt.remaining_principal_balance, dec("14102.74"));
}
