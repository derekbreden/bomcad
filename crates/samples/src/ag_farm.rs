use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, CheckSplitLine, CreateInvoiceRequest, DepreciationMethod, FuelKind,
    GrainBinDepositRequest, ImportStatementRequest, InvoiceLineInput, LivestockClass, LoanKind,
    ManualJournalLineInput, OpeningBalanceLine, OpeningBalanceRequest, PaymentFrequency,
    PostManualJournalRequest, RawStatementLine, RecordBillRequest,
    RecordCustomerPaymentRequest, RecordFuelPurchaseRequest, RecordGrainScaleTicketRequest,
    RecordLoanPaymentRequest, RecordPatronageDividendRequest, RegisterFixedAssetRequest,
    RegisterLoanRequest, SetEnterpriseAcresRequest, StatementFormat, StatementSignConvention,
    WriteCheckRequest, create_customer_invoice, import_statement,
    post_manual_journal, record_customer_payment, record_fuel_purchase,
    record_grain_bin_deposit, record_grain_scale_ticket, record_loan_payment,
    record_opening_balances, record_patronage_dividend, record_vendor_bill,
    register_fixed_asset, register_loan, set_enterprise_acres, write_check,
};
use bomcad_erp_core::{
    AccountCode, Actor, CompanyCode, Currency, CustomerId, DimensionTags, PlantId, VendorId,
};
use bomcad_master::{
    CustomerRecord, Form1099Type, MasterStore, PlantRecord, PostalAddress, VendorRecord,
};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::SampleResult;
use crate::helpers::{SeededTenantFile, dec, open_books_workspace, recent_ytd_date};

pub(crate) fn seed_ag_farm_workspace(
    tenant_dir: &Path,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<(Value, Vec<SeededTenantFile>)> {
    let open_date = recent_ytd_date(today, 14);
    let plant = PlantRecord {
        plant_id: PlantId::new("CRO-01"),
        company: company.clone(),
        name: "Cedar Ridge Orchard & Cider Press".to_string(),
        address: PostalAddress {
            street: "1840 Peninsula Orchard Rd".to_string(),
            street2: None,
            city: "Traverse City".to_string(),
            state: "MI".to_string(),
            postal_code: "49686".to_string(),
            country_iso2: "US".to_string(),
        },
        country_iso2: "US".to_string(),
        timezone: "America/Detroit".to_string(),
        calendar_code: "STD".to_string(),
    };
    let customers = vec![
        CustomerRecord {
            id: CustomerId::new("C-MARKET"),
            company: company.clone(),
            code: "C-MARKET".to_string(),
            name: "Great Lakes Harvest Market".to_string(),
            email: Some("receiving@glharvest.example".to_string()),
            phone: Some("231-555-0132".to_string()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "2840 Garfield Rd N".to_string(),
                street2: None,
                city: "Traverse City".to_string(),
                state: "MI".to_string(),
                postal_code: "49686".to_string(),
                country_iso2: "US".to_string(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("30000")),
            tax_exempt: true,
            exemption_cert_no: Some("MI-AG-RESALE-4410".to_string()),
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
        CustomerRecord {
            id: CustomerId::new("C-CIDERY"),
            company: company.clone(),
            code: "C-CIDERY".to_string(),
            name: "Northshore Craft Bottling Co.".to_string(),
            email: Some("ap@northshorecraft.example".to_string()),
            phone: Some("231-555-0166".to_string()),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: "415 Bayview Industrial Dr".to_string(),
                street2: None,
                city: "Suttons Bay".to_string(),
                state: "MI".to_string(),
                postal_code: "49682".to_string(),
                country_iso2: "US".to_string(),
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: Some(dec("20000")),
            tax_exempt: true,
            exemption_cert_no: Some("MI-AG-RESALE-8821".to_string()),
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        },
    ];
    let vendors = vec![
        VendorRecord {
            id: VendorId::new("V-COOP"),
            company: company.clone(),
            code: "V-COOP".to_string(),
            name: "Heartland Ag Co-op".to_string(),
            email: Some("billing@heartlandcoop.example".to_string()),
            phone: Some("231-555-0118".to_string()),
            address: None,
            currency: Currency::USD,
            payment_terms_days: 30,
            tax_id_tin: None,
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: Form1099Type::None,
            default_expense_account: Some(AccountCode::new("6170")),
            is_subcontractor: false,
            intercompany_partner: None,
        },
        VendorRecord {
            id: VendorId::new("V-FUEL"),
            company: company.clone(),
            code: "V-FUEL".to_string(),
            name: "Lakeshore Bulk Fuel & Oil".to_string(),
            email: Some("dispatch@lakeshorefuel.example".to_string()),
            phone: Some("231-555-0185".to_string()),
            address: None,
            currency: Currency::USD,
            payment_terms_days: 15,
            tax_id_tin: None,
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: Form1099Type::None,
            default_expense_account: Some(AccountCode::new("6190")),
            is_subcontractor: false,
            intercompany_partner: None,
        },
    ];

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &plant)?;
        for c in &customers {
            MasterStore::create(tx, c)?;
        }
        for v in &vendors {
            MasterStore::create(tx, v)?;
        }
        Ok(())
    })?;

    let ws = open_books_workspace(tenant_dir, db, company)?;
    let sign_off = ActionSignOff::owner_confirmed(&actor.id);

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "CRO-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening farm checking, orchard land, tractor equipment, breeding herd & loans"
                .to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("42800.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("145000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1520".to_string(),
                    amount: dec("54000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1530".to_string(),
                    amount: dec("420000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2520".to_string(),
                    amount: dec("68000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2530".to_string(),
                    amount: dec("215000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("378800.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: sign_off.clone(),
        },
    )?;

    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "FA-CRO-TRACTOR".to_string(),
            name: "John Deere 5100M Orchard Tractor".to_string(),
            category: "Machinery & Equipment".to_string(),
            in_service_date: open_date,
            acquisition_date: None,
            cost_basis: dec("96500.00"),
            salvage_value: dec("12000.00"),
            method: DepreciationMethod::Macrs7,
            useful_life_months: Some(84),
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: None,
            livestock_class: LivestockClass::None,
            asset_account: "1500".to_string(),
            funding_account: None,
            enterprise_tag: Some("Honeycrisp Orchard".to_string()),
            serial_or_vin: Some("1LV5100MPHH410822".to_string()),
            declining_balance_pct: Some(200),
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "100 HP narrow-cab orchard tractor for spraying & bin hauling".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "FA-CRO-HERD-01".to_string(),
            name: "Breeding Beef Herd (24 head)".to_string(),
            category: "Breeding Livestock".to_string(),
            in_service_date: open_date,
            acquisition_date: None,
            cost_basis: dec("54000.00"),
            salvage_value: dec("14400.00"),
            method: DepreciationMethod::Macrs5,
            useful_life_months: Some(60),
            section_179_election: None,
            bonus_depreciation_elected: false,
            bonus_depreciation_rate_override: None,
            is_real_property: false,
            head_count: Some(24),
            livestock_class: LivestockClass::PurchasedBreeding,
            asset_account: "1520".to_string(),
            funding_account: None,
            enterprise_tag: Some("Row Crops — Corn".to_string()),
            serial_or_vin: Some("EAR-TAG-24-ANGUS".to_string()),
            declining_balance_pct: Some(200),
            tax_regime: None,
            opening_accumulated_depreciation: None,
            opening_depreciated_through_year: None,
            opening_section_179_carryforward: None,
            notes: "24-head registered Black Angus breeding herd ($2,250/head purchased basis)"
                .to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    register_loan(
        &ws,
        RegisterLoanRequest {
            loan_id: "LOAN-CRO-JD5100".to_string(),
            loan_kind: LoanKind::TermLoan,
            lender_name: "GreenStone Farm Credit Services".to_string(),
            liability_account: Some("2520".to_string()),
            original_principal: dec("68000.00"),
            credit_limit: None,
            apr_percent: dec("6.25"),
            origination_date: open_date,
            maturity_date: open_date + ChronoDuration::days(365 * 5),
            payment_frequency: PaymentFrequency::Monthly,
            term_periods: Some(60),
            proceeds_account: None,
            enterprise_tag: Some("Honeycrisp Orchard".to_string()),
            is_mortgage: None,
            notes: "60-month orchard tractor & sprayer equipment term note".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    record_loan_payment(
        &ws,
        RecordLoanPaymentRequest {
            payment_id: "LPAY-CRO-001".to_string(),
            loan_id: "LOAN-CRO-JD5100".to_string(),
            date: recent_ytd_date(today, 3),
            total_payment: Some(dec("1322.55")),
            principal_amount: Some(dec("968.38")),
            interest_amount: Some(dec("354.17")),
            use_actual_365_interest: false,
            pay_from_account: "1100".to_string(),
            memo: "Monthly tractor equipment loan payment #1 (GreenStone Farm Credit)".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    record_fuel_purchase(
        &ws,
        RecordFuelPurchaseRequest {
            purchase_id: "FUEL-CRO-001".to_string(),
            date: recent_ytd_date(today, 6),
            vendor_name: "Lakeshore Bulk Fuel & Oil".to_string(),
            fuel_kind: FuelKind::UndyedOffRoadDiesel,
            gallons: dec("420"),
            total_cost: dec("1596.00"),
            farming_use: true,
            post_to_ledger: true,
            paid_from_account: "1100".to_string(),
            linked_journal_id: None,
            enterprise_tag: Some("Honeycrisp Orchard".to_string()),
            notes: "420 gal clear off-road diesel for orchard sprayer & tractor (Form 4136)"
                .to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    record_grain_bin_deposit(
        &ws,
        GrainBinDepositRequest {
            deposit_id: "GDEP-CRO-001".to_string(),
            date: recent_ytd_date(today, 10),
            bin_id: "BIN-NORTH-01".to_string(),
            commodity: "corn".to_string(),
            crop_year: today.year(),
            gross_bushels: dec("6250"),
            moisture_pct: Some(dec("15.4")),
            shrink_bushels: dec("125"),
            net_bushels: Some(dec("6125")),
            field_tract: Some("South 80 — Sec 14".to_string()),
            enterprise_tag: Some("Row Crops — Corn".to_string()),
            notes: "Harvest deposit into North 10,000-bu grain bin".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    record_grain_scale_ticket(
        &ws,
        RecordGrainScaleTicketRequest {
            ticket_id: "GTKT-CRO-001".to_string(),
            date: recent_ytd_date(today, 5),
            elevator_customer_id: "C-MARKET".to_string(),
            elevator_name: "Grand Traverse Grain Elevator".to_string(),
            commodity: "corn".to_string(),
            crop_year: today.year(),
            bin_id: Some("BIN-NORTH-01".to_string()),
            contract_id: None,
            gross_bushels: dec("1450"),
            moisture_pct: Some(dec("16.2")),
            shrink_bushels: dec("30"),
            net_bushels: Some(dec("1420")),
            price_per_bushel: dec("4.65"),
            drying_charge: dec("142.00"),
            storage_charge: Decimal::ZERO,
            checkoff_assessment: dec("28.40"),
            hauling_deduction: Decimal::ZERO,
            other_deductions: Decimal::ZERO,
            deferred_payment_date: None,
            deposit_account: "1100".to_string(),
            revenue_account: Some("4120".to_string()),
            deduction_expense_account: None,
            enterprise_tag: Some("Row Crops — Corn".to_string()),
            field_tract: Some("South 80 — Sec 14".to_string()),
            notes: "Cash elevator settlement hauled from Bin North-01".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    record_patronage_dividend(
        &ws,
        RecordPatronageDividendRequest {
            dividend_id: "PATR-CRO-001".to_string(),
            date: recent_ytd_date(today, 4),
            tax_year: today.year(),
            coop_name: "Heartland Ag Co-op".to_string(),
            coop_tin: Some("38-4120987".to_string()),
            cash_amount: dec("1450.00"),
            qualified_retained_equity: dec("950.00"),
            nonqualified_retained_equity: dec("300.00"),
            section_199a_g_dpad: dec("225.00"),
            deposit_account: "1100".to_string(),
            enterprise_tag: Some("Row Crops — Corn".to_string()),
            notes: "Annual cooperative patronage notice (IRS Form 1099-PATR)".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    for (enterprise, acres) in [("Honeycrisp Orchard", "45"), ("Row Crops — Corn", "120")] {
        set_enterprise_acres(
            &ws,
            SetEnterpriseAcresRequest {
                enterprise: enterprise.to_string(),
                acres: dec(acres),
                sign_off: sign_off.clone(),
            },
        )?;
    }

    let orchard_576_bu_dims = DimensionTags::new()
        .with_enterprise("Honeycrisp Orchard")
        .with_custom("physical_qty", "576")
        .with_custom("unit", "bu");
    let orchard_dims = DimensionTags::new().with_enterprise("Honeycrisp Orchard");
    let cider_dims = DimensionTags::new().with_enterprise("Sweet Cider Mill");

    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-CRO-1000".to_string(),
            date: recent_ytd_date(today, 12),
            due_date: Some(recent_ytd_date(today, 2)),
            customer_id: "C-MARKET".to_string(),
            customer_name: "Great Lakes Harvest Market".to_string(),
            estimate_id: None,
            customer_po: None,
            revenue_account: Some("4120".to_string()),
            lines: vec![InvoiceLineInput {
                part_id: "APPLES-GALA".to_string(),
                description: "Early-Harvest Honeycrisp & Gala Orchard Bins (576 bu)".to_string(),
                quantity: dec("32"),
                unit_price: dec("400.00"),
                is_service: false,
                revenue_account: Some("4120".to_string()),
                deduction_expense_account: None,
                dimensions: Some(orchard_576_bu_dims),
            }],
            dimensions: Some(orchard_dims.clone()),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Wholesale agricultural food exemption".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;
    record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "PAY-CRO-1000".to_string(),
            invoice_id: "INV-CRO-1000".to_string(),
            date: recent_ytd_date(today, 9),
            amount: dec("12800.00"),
            deposit_account: "1100".to_string(),
            reference: "ACH-GLHARVEST-901".to_string(),
            sign_off: sign_off.clone(),
            ..Default::default()
        },
    )?;

    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-CRO-CIDER-SALE".to_string(),
            date: recent_ytd_date(today, 7),
            reference: "FARMSTAND-CIDER-01".to_string(),
            memo: "Farmstand fresh-pressed sweet cider cash sales (240 gal)".to_string(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "1100".to_string(),
                    debit: Some(dec("2280.00")),
                    credit: None,
                    memo: "Farmstand sweet cider cash deposit".to_string(),
                    dimensions: Some(cider_dims.clone()),
                    cost_center: None,
                    wbs: None,
                    quantity: None,
                    unit: None,
                },
                ManualJournalLineInput {
                    account: "4120".to_string(),
                    debit: None,
                    credit: Some(dec("2280.00")),
                    memo: "Fresh-pressed sweet cider sales (240 gal @ $9.50/gal)".to_string(),
                    dimensions: Some(cider_dims.clone()),
                    cost_center: None,
                    wbs: None,
                    quantity: Some(dec("240")),
                    unit: Some("gal".to_string()),
                },
            ],
            sign_off: sign_off.clone(),
        },
    )?;

    let seed_bill = record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-CRO-2000".to_string(),
            date: recent_ytd_date(today, 11),
            due_date: Some(recent_ytd_date(today, 1)),
            vendor_id: "V-COOP".to_string(),
            vendor_name: "Heartland Ag Co-op".to_string(),
            printed_reference: "COOP-88104".to_string(),
            receipt_id: None,
            offset_account: Some("6260".to_string()),
            description: "Cover crop seed & spring orchard soil amendments".to_string(),
            amount: Some(dec("3450.00")),
            currency: None,
            fx_rate_to_functional: None,
            lines: Vec::new(),
            dimensions: Some(orchard_dims.clone()),
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign_off.clone(),
        },
    )?;
    write_check(
        &ws,
        WriteCheckRequest {
            issue_method: None,
            check_id: None,
            check_number: Some("1418".to_string()),
            bank_account_code: "1100".to_string(),
            date: recent_ytd_date(today, 8),
            payee_vendor_id: Some(seed_bill.vendor_id),
            payee_name: seed_bill.vendor_name,
            memo: format!(
                "Cover crop seed & soil amendments · {}",
                seed_bill.printed_reference
            ),
            lines: Vec::new(),
            apply_to_bills: Vec::new(),
            apply_to_bill_ids: vec![seed_bill.bill_id],
            payee_address_lines: Vec::new(),
            bank_name: None,
            micr: None,
            sign_off: sign_off.clone(),
        },
    )?;
    write_check(
        &ws,
        WriteCheckRequest {
            check_id: None,
            check_number: Some("1419".to_string()),
            bank_account_code: "1100".to_string(),
            date: recent_ytd_date(today, 7),
            payee_vendor_id: None,
            payee_name: "Orchard Packaging Supply".to_string(),
            memo: "Cider bottling jugs, caps & press cloths".to_string(),
            lines: vec![CheckSplitLine {
                account_code: "6280".to_string(),
                amount: dec("640.00"),
                memo: "Cider bottling jugs, caps & press cloths".to_string(),
                dimensions: Some(cider_dims.clone()),
            }],
            sign_off: sign_off.clone(),
            ..Default::default()
        },
    )?;

    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-CRO-1001".to_string(),
            date: recent_ytd_date(today, 5),
            due_date: Some(today + ChronoDuration::days(25)),
            customer_id: "C-MARKET".to_string(),
            customer_name: "Great Lakes Harvest Market".to_string(),
            estimate_id: None,
            customer_po: None,
            revenue_account: Some("4120".to_string()),
            lines: vec![
                InvoiceLineInput {
                    part_id: "APPLES-HC".to_string(),
                    description: "Honeycrisp Apple Wholesale Bins (18-bushel)".to_string(),
                    quantity: dec("12"),
                    unit_price: dec("385.00"),
                    is_service: false,
                    revenue_account: Some("4120".to_string()),
                    deduction_expense_account: None,
                    dimensions: Some(
                        DimensionTags::new()
                            .with_enterprise("Honeycrisp Orchard")
                            .with_custom("physical_qty", "216")
                            .with_custom("unit", "bu"),
                    ),
                },
                InvoiceLineInput {
                    part_id: "CIDER-GAL".to_string(),
                    description: "Fresh Pressed Sweet Cider Cases (4 x 1 gal)".to_string(),
                    quantity: dec("40"),
                    unit_price: dec("34.00"),
                    is_service: false,
                    revenue_account: Some("4120".to_string()),
                    deduction_expense_account: None,
                    dimensions: Some(
                        DimensionTags::new()
                            .with_enterprise("Sweet Cider Mill")
                            .with_custom("physical_qty", "160")
                            .with_custom("unit", "gal"),
                    ),
                },
            ],
            dimensions: Some(orchard_dims.clone()),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Wholesale agricultural food exemption".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-CRO-1002".to_string(),
            date: recent_ytd_date(today, 2),
            due_date: Some(today + ChronoDuration::days(28)),
            customer_id: "C-CIDERY".to_string(),
            customer_name: "Northshore Craft Bottling Co.".to_string(),
            estimate_id: None,
            customer_po: None,
            revenue_account: Some("4120".to_string()),
            lines: vec![InvoiceLineInput {
                part_id: "CIDER-TOTE".to_string(),
                description: "Unpasteurized Heritage Blend Cider Totes (275 gal)".to_string(),
                quantity: dec("6"),
                unit_price: dec("640.00"),
                is_service: false,
                revenue_account: Some("4120".to_string()),
                deduction_expense_account: None,
                dimensions: Some(
                    DimensionTags::new()
                        .with_enterprise("Sweet Cider Mill")
                        .with_custom("physical_qty", "1650")
                        .with_custom("unit", "gal"),
                ),
            }],
            dimensions: Some(cider_dims),
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Wholesale food processing resale".to_string(),
            sign_off: sign_off.clone(),
        },
    )?;

    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-CRO-2001".to_string(),
            date: recent_ytd_date(today, 4),
            due_date: Some(today + ChronoDuration::days(26)),
            vendor_id: "V-COOP".to_string(),
            vendor_name: "Heartland Ag Co-op".to_string(),
            printed_reference: "COOP-88412".to_string(),
            receipt_id: None,
            offset_account: Some("6170".to_string()),
            description: "Orchard potash & dolomitic lime blend — North Block".to_string(),
            amount: Some(dec("2480.00")),
            currency: None,
            fx_rate_to_functional: None,
            lines: Vec::new(),
            dimensions: Some(orchard_dims.clone()),
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign_off.clone(),
        },
    )?;

    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "BILL-CRO-2002".to_string(),
            date: recent_ytd_date(today, 2),
            due_date: Some(today + ChronoDuration::days(13)),
            vendor_id: "V-FUEL".to_string(),
            vendor_name: "Lakeshore Bulk Fuel & Oil".to_string(),
            printed_reference: "LBF-4490".to_string(),
            receipt_id: None,
            offset_account: Some("6190".to_string()),
            description: "Off-road dyed diesel delivery — 350 gal orchard tank".to_string(),
            amount: Some(dec("1190.00")),
            currency: None,
            fx_rate_to_functional: None,
            lines: Vec::new(),
            dimensions: Some(orchard_dims),
            final_receipt_match: false,
            attachment_id: None,
            sign_off: sign_off.clone(),
        },
    )?;

    import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".to_string(),
            format: StatementFormat::JsonLines,
            source_label: "farm-checking-recent.json".to_string(),
            sign_convention: Some(StatementSignConvention::BankChecking),
            statement_id: Some("STMT-CRO-01".to_string()),
            period_start: Some(recent_ytd_date(today, 7)),
            period_end: Some(today),
            opening_balance: Some(dec("42800.00")),
            closing_balance: Some(dec("46760.85")),
            raw_content: None,
            lines: vec![
                RawStatementLine {
                    date: recent_ytd_date(today, 6),
                    external_id: Some("CRO-BNK-01".to_string()),
                    description: "GREAT LAKES HARVEST ACH DEPOSIT".to_string(),
                    amount: dec("3420.00"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
                RawStatementLine {
                    date: recent_ytd_date(today, 5),
                    external_id: Some("CRO-BNK-02".to_string()),
                    description: "TRACTOR SUPPLY CO #418 TRAVERSE CITY".to_string(),
                    amount: dec("-286.45"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
                RawStatementLine {
                    date: recent_ytd_date(today, 3),
                    external_id: Some("CRO-BNK-03".to_string()),
                    description: "CONSUMERS ENERGY RURAL ELECTRIC".to_string(),
                    amount: dec("-418.20"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
                RawStatementLine {
                    date: recent_ytd_date(today, 1),
                    external_id: Some("CRO-BNK-04".to_string()),
                    description: "FARMSTAND SQUARE PAYOUT".to_string(),
                    amount: dec("1245.50"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
            ],
            sign_off,
        },
    )?;

    Ok((
        json!({
            "customers": customers.len(),
            "vendors": vendors.len(),
            "open_invoices": 2,
            "open_bills": 2,
            "fixed_assets": 2,
            "loans": 1,
            "fuel_entries": 1,
            "grain_bins": 1,
            "grain_tickets": 1,
            "patronage_notices": 1,
            "bank_transactions_imported": 4,
        }),
        Vec::new(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{resolve_sample_spec, seed_sample_workspace_db};
    use bomcad_books::{
        AccountingBasis, ChecksBatchRequest, build_schedule_f_report, checks_batch,
        list_vendor_bills, next_check_number,
    };

    #[test]
    fn farm_checks_print_from_the_same_entries_that_pay_the_bill_and_buy_supplies() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(tmp.path().join("workspace.sqlite")).unwrap());
        let spec = resolve_sample_spec("ag_farm").unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        seed_sample_workspace_db(
            spec,
            spec.default_slug,
            tmp.path(),
            &db,
            spec.default_legal_name,
            "owner",
            "Pat Turner",
            Some(today),
        )
        .unwrap();
        let ws =
            open_books_workspace(tmp.path(), &db, &CompanyCode::new(spec.company_code)).unwrap();
        let batch = checks_batch(
            &ws,
            ChecksBatchRequest {
                bank_account_code: Some("1100".into()),
                include_pdf: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(batch.count, 2);
        assert_eq!(batch.total_amount, dec("4090.00"));
        assert!(batch.pdf_base64.unwrap().starts_with("JVBER"));
        let seed = &batch.checks[0].check;
        assert_eq!(seed.check_number, "1418");
        assert_eq!(seed.payee_name, "Heartland Ag Co-op");
        assert_eq!(seed.total_amount, dec("3450.00"));
        let bill = list_vendor_bills(&ws, today)
            .unwrap()
            .bills
            .into_iter()
            .find(|bill| bill.bill_id == "BILL-CRO-2000")
            .unwrap();
        assert!(bill.open_amount.is_zero());
        assert_eq!(seed.applied_bill_ids, [bill.internal_bill_id]);
        let supplies = &batch.checks[1].check;
        assert_eq!(supplies.check_number, "1419");
        assert_eq!(supplies.payee_name, "Orchard Packaging Supply");
        assert_eq!(supplies.lines[0].account_code, "6280");
        assert_eq!(supplies.total_amount, dec("640.00"));
        assert_eq!(next_check_number(&ws, "1100").unwrap(), "1420");

        let report = build_schedule_f_report(
            &ws,
            today.with_ordinal(1).unwrap(),
            today,
            AccountingBasis::Cash,
        )
        .unwrap();
        let expense = |number: &str| {
            report
                .part_ii_expenses
                .iter()
                .find(|line| line.line == number)
                .unwrap()
                .amount
        };
        assert_eq!(expense("26"), seed.total_amount);
        assert_eq!(expense("28"), supplies.total_amount);
    }
}
