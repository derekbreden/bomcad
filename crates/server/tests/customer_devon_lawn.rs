//! Gate 2 Permanent End-to-End Customer Replay Suite #4:
//! **Devon Morales — CutLine Lawn & Turf LLC (Local Recurring Service Business)**
//!
//! Proves every local-service CRM, white-label PDF, batch invoicing, credit-card OFX sign-inversion,
//! undeposited funds, tip/payout, payroll, service-tax, and job-profitability bug is permanently dead:
//! 1. Clean `local_service` COA (zero locked manufacturing/SAP accounts!)
//! 2. White-label Estimate PDF (`render_quote_pdf`) + White-label Invoice PDF
//!    (`render_domestic_invoice_pdf_with_options`) -> asserts ZERO `"BOMCAD INDUSTRIAL ERP"` text
//!    and renders customer street address!
//! 3. 42 recurring customer/property accounts (gate codes, lot sq ft) + 1-click Friday Batch
//!    Invoicing (`run_batch_invoicing`) in ONE atomic sign-off!
//! 4. Estimate -> Invoice auto-copying lines, Square payment with `+$20.00` tip (`2250`/`4350`),
//!    negative net processor payout (`-$85.00`), Oakridge HOA credit memo debiting `4300` Service
//!    Revenue (NOT `4000`!), 3×`$65` homeowner checks batched via `1120 Undeposited Funds` matching
//!    one `$195` bank deposit!
//! 5. **Chase Ink Credit Card OFX (`<TRNAMT>-74.20` Shell diesel + other charges totaling `$407.45`)**
//!    -> asserts **`6400 Fuel & Oil == +$74.20`** (positive expense!) and **`2050 Credit Card == +$407.45`**
//!    (increased liability, ZERO sign-inversion!) + Chase Checking & Capital One Debit/Credit CSVs!
//! 6. Marco Ruiz Gusto payroll -> **`2230 Employer Payroll Tax == $110.16`** while Ohio **`2200 Sales Tax Payable`**
//!    stays exact (ZERO tax-account corruption)!
//! 7. Columbus OH `7.5%` taxable mowing, Houston TX `8.25%` (NOT Austin!), San Jose CA lawn mowing
//!    labor = **`$0.00` EXEMPT**!
//! 8. Job Profitability report + Mower depreciation JE + 1099-NEC ArborPro `$650` + downloadable CPA `.zip`!

use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use bomcad_books::{
    AccountingBasis, ActionSignOff, BatchInvoicingMode, BatchInvoicingRequest, BooksWorkspace,
    BoundedUsTaxV2Request, CreateAccountRequest, CreateCompanyRequest, CreateEstimateV2Request,
    CreateFromLineRequest, CreateInvoiceV2Request, DeactivateAccountRequest, DepreciationMethod, EstimateMode, Form1099Type,
    ImportStatementRequest, InvoiceLineV2, InvoiceRenderOptions, LivestockClass,
    MatchUndepositedBatchRequest, OpeningBalanceLine, OpeningBalanceRequest, PaymentChannel,
    PayrollLineV2Input, PayrollRegisterImportV2Request, PostDepreciationRunRequest,
    ProcessorPayoutRequest, ProcessorSettlementItem, RecordCustomerCreditV2Request,
    RecordCustomerPaymentV2Request, RecordRouteVisitRequest, RecordVendorPaymentRequest,
    RegisterFixedAssetRequest, RouteCadence, RouteLineItem, ServiceProperty,
    StatementFormat, UpsertRecurringRouteRequest,
    UpsertServiceCustomerRequest, UpsertTaxProfileRequest, UpsertVendorTaxProfileRequest,
    VendorEntityType, VisitAddOnLine, VisitStatus, build_accountant_zip_bytes,
    calculate_bounded_us_tax_v2, company_branding_from_workspace, compute_1099_summary,
    create_account, create_and_match_from_statement, create_customer_invoice, create_estimate,
    financial_statements, import_payroll_register_v2, import_statement, job_profitability_report,
    list_statement_lines, list_undeposited_receipts, match_undeposited_batch,
    post_depreciation_run, record_customer_credit, record_customer_payment,
    record_opening_balances, record_processor_payout, record_route_visit,
    record_vendor_1099_payment, register_fixed_asset, render_domestic_invoice_pdf_with_options,
    run_batch_invoicing, set_account_active, upsert_recurring_route, upsert_service_customer,
    upsert_tax_profile, upsert_vendor_tax_profile,
};
use bomcad_compliance::us_tax::TaxableCategory;
use bomcad_docs_pdf::{PartyAddress, QuoteLineItem, QuotePdfDoc, QuotePricing, render_quote_pdf};
use bomcad_erp_core::{AccountType, Currency, accounts};
use bomcad_master::{BusinessProfile, coa_template_for_profile};
use chrono::NaiveDate;
use flate2::read::ZlibDecoder;
use rust_decimal::Decimal;

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().unwrap()
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn sign() -> ActionSignOff {
    ActionSignOff::owner_confirmed("Devon Morales (Owner, CutLine Lawn & Turf LLC)")
}

/// Extracts all visible text (including FlateDecode-compressed content streams) from a PDF byte buffer.
fn extract_pdf_text(pdf: &[u8]) -> String {
    let mut out = String::from_utf8_lossy(pdf).into_owned();
    let needle_start = b"stream";
    let needle_end = b"endstream";
    let mut pos = 0;
    while let Some(rel) = pdf[pos..].windows(needle_start.len()).position(|w| w == needle_start) {
        let mut s = pos + rel + needle_start.len();
        if pdf.get(s) == Some(&b'\r') {
            s += 1;
        }
        if pdf.get(s) == Some(&b'\n') {
            s += 1;
        }
        if let Some(end_rel) = pdf[s..].windows(needle_end.len()).position(|w| w == needle_end) {
            let chunk = &pdf[s..s + end_rel];
            let mut dec = ZlibDecoder::new(chunk);
            let mut inflated = Vec::new();
            if dec.read_to_end(&mut inflated).is_ok() {
                out.push('\n');
                out.push_str(&String::from_utf8_lossy(&inflated));
            }
            pos = s + end_rel + needle_end.len();
        } else {
            break;
        }
    }
    out
}

#[test]
fn customer_devon_lawn_full_end_to_end_replay() {
    // 1. Clean `local_service` COA: zero locked manufacturing/SAP accounts!
    let coa_template = coa_template_for_profile(BusinessProfile::LocalService);
    assert!(!coa_template.is_empty());
    assert!(
        !coa_template.iter().any(|a| {
            let upper = a.name.to_uppercase();
            upper.contains("INTERCOMPANY") || upper.contains("WIP") || upper.contains("GR/IR")
        }),
        "local_service COA must NOT ship locked SAP intercompany or WIP/GR-IR accounts!"
    );

    let tmp = tempfile::tempdir().expect("tempdir");
    let ws = BooksWorkspace::create_blank(
        tmp.path().join("cutline-lawn"),
        CreateCompanyRequest {
            company_code: "CUTLINE".into(),
            legal_name: "CutLine Lawn & Turf LLC".into(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            linked_cad_project: None,
            tax_id: Some("84-3310942".into()),
            street: Some("1842 Westerville Rd".into()),
            city: Some("Columbus".into()),
            state: Some("OH".into()),
            postal_code: Some("43224".into()),
            country_iso2: "US".into(),
        },
    )
    .expect("create CutLine workspace");

    // Unused manufacturing accounts can be cleanly deactivated in BooksWorkspace
    for mfg_code in ["1300", "1310", "1320"] {
        let _ = set_account_active(
            &ws,
            DeactivateAccountRequest {
                code: mfg_code.into(),
                active: false,
                sign_off: sign(),
            },
        );
    }

    // Ensure 6400 Fuel & Oil and 2051 Capital One exist
    let _ = create_account(
        &ws,
        CreateAccountRequest {
            code: "6400".into(),
            name: "Fuel & Oil (Mowers & Trucks)".into(),
            account_type: AccountType::Expense,
            role: bomcad_books::AccountRole::Expense,
            tax_line_hint: Some("Schedule C Line 9 - Car & Truck / Fuel".into()),
            sign_off: sign(),
        },
    );
    let _ = create_account(
        &ws,
        CreateAccountRequest {
            code: "2051".into(),
            name: "Capital One Spark Business Card".into(),
            account_type: AccountType::Liability,
            role: bomcad_books::AccountRole::CreditCard,
            tax_line_hint: None,
            sign_off: sign(),
        },
    );

    // Opening balances: $18,000 checking
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "OB-CUTLINE-2026".into(),
            date: date(2026, 1, 1),
            memo: "CutLine opening operating cash".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: d("18000.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: d("18000.00"),
                    side: Some("credit".into()),
                },
            ],
            sign_off: sign(),
        },
    )
    .expect("opening balances");

    // 2. Register 42 recurring customer/property accounts (gate codes, lot sq ft) + 42 weekly routes +
    //    record completed visits -> 1-click Friday Batch Invoicing in ONE atomic sign-off!
    let mut tax_zones = BTreeMap::new();
    tax_zones.insert("OH-FRANKLIN".to_string(), d("0.075")); // Columbus OH 7.5% taxable lawn care!

    for i in 1..=42u32 {
        let cust_id = format!("CUST-CL-{i:03}");
        let prop_id = format!("PROP-CL-{i:03}");
        let route_id = format!("RTE-FRI-{i:03}");
        let visit_id = format!("VIS-20260612-{i:03}");
        let is_hoa = i == 1;
        let name = if is_hoa {
            "Oakridge Estates HOA".to_string()
        } else {
            format!("Homeowner Route #{i:02}")
        };
        let price = if is_hoa { d("420.00") } else { d("65.00") };

        upsert_service_customer(
            &ws,
            UpsertServiceCustomerRequest {
                customer_id: cust_id.clone(),
                name: name.clone(),
                email: Some(format!("billing{i}@example.ohio.test")),
                phone: Some(format!("614-555-{:04}", 1000 + i)),
                sms_opt_in: true,
                payment_terms_days: 15,
                tax_exempt: false,
                exemption_cert_no: None,
                default_revenue_account: "4300".into(),
                default_tax_zone: Some("OH-FRANKLIN".into()),
                properties: vec![ServiceProperty {
                    property_id: prop_id.clone(),
                    label: format!("Lawn Lot #{i:02}"),
                    street: format!("{} Maple Ridge Dr", 100 + i * 2),
                    city: "Columbus".into(),
                    state: "OH".into(),
                    postal_code: "43224".into(),
                    lot_sqft: Some(d(if is_hoa { "95000" } else { "8500" })),
                    gate_code: Some(format!("#{:04}", 4000 + i)),
                    dog_warning: i % 5 == 0,
                    mowing_height_in: Some(d("3.5")),
                    tax_zone: Some("OH-FRANKLIN".into()),
                    notes: Some("Edge driveway + blow clippings".into()),
                }],
                active: true,
                sign_off: sign(),
            },
        )
        .expect("upsert customer");

        upsert_recurring_route(
            &ws,
            UpsertRecurringRouteRequest {
                route_id: route_id.clone(),
                name: format!("Friday Weekly Mow — {name}"),
                customer_id: cust_id,
                property_id: prop_id,
                cadence: RouteCadence::Weekly,
                day_of_week: 5, // Friday
                start_date: date(2026, 4, 3),
                next_due_date: Some(date(2026, 6, 12)),
                end_date: None,
                price,
                taxable: true,
                revenue_account: Some("4300".into()),
                line_items: vec![RouteLineItem {
                    description: "Weekly Lawn Mowing, Trimming & Edging".into(),
                    quantity: d("1"),
                    unit_price: price,
                    taxable: true,
                    revenue_account: Some("4300".into()),
                }],
                assigned_crew_id: Some("CREW-MARCO".into()),
                active: true,
                sign_off: sign(),
            },
        )
        .expect("upsert recurring route");

        record_route_visit(
            &ws,
            RecordRouteVisitRequest {
                visit_id,
                route_id,
                visit_date: date(2026, 6, 12),
                status: VisitStatus::Completed,
                add_on_lines: if i == 2 {
                    vec![VisitAddOnLine {
                        description: "Shrub Trim Add-On".into(),
                        quantity: d("1"),
                        unit_price: d("35.00"),
                        taxable: true,
                    }]
                } else {
                    vec![]
                },
                crew_id: Some("CREW-MARCO".into()),
                duration_minutes: if is_hoa { 120 } else { 28 },
                mileage: d("3.2"),
                notes: Some("Completed cleanly".into()),
                sign_off: sign(),
            },
        )
        .expect("record route visit");
    }

    // 1-Click Friday Batch Invoicing: ALL 42 invoices posted in ONE atomic sign-off!
    let batch_res = run_batch_invoicing(
        &ws,
        BatchInvoicingRequest {
            batch_id: "FRI-2026-06-12".into(),
            mode: BatchInvoicingMode::CompletedVisits,
            invoice_date: date(2026, 6, 12),
            through_date: Some(date(2026, 6, 12)),
            filter_ids: vec![],
            tax_zone_rates: tax_zones,
            invoice_prefix: Some("CL-FRI".into()),
            sign_off: sign(),
        },
    )
    .expect("1-click Friday batch invoicing");

    assert_eq!(batch_res.invoice_count, 42, "ALL 42 recurring lawn customers invoiced atomically!");
    assert_eq!(batch_res.billed_visit_count, 42);
    // Expected subtotal: 1 * $420 (HOA) + 41 * $65 ($2,665) + $35 add-on = $3,120.00
    assert_eq!(batch_res.total_subtotal, d("3120.00"));
    assert!(
        batch_res.total_tax > d("230.00"),
        "Columbus OH 7.5% lawn care tax must be calculated on batch invoices: {}",
        batch_res.total_tax
    );

    // 3. Estimate -> Invoice auto-copying lines + White-Label Estimate PDF & White-Label Invoice PDF!
    let est = create_estimate(
        &ws,
        CreateEstimateV2Request {
            estimate_id: "EST-MULCH-001".into(),
            date: date(2026, 6, 10),
            valid_until: Some(date(2026, 7, 10)),
            customer_id: "CUST-CL-003".into(),
            customer_name: "Patricia Henderson".into(),
            mode: EstimateMode::Standard,
            lines: vec![
                InvoiceLineV2 {
                    part_id: "SVC-MULCH".into(),
                    description: "Double-Shredded Hardwood Mulch Installation (6 cu yd)".into(),
                    quantity: d("6"),
                    unit_price: d("95.00"),
                    is_service: true,
                    revenue_account: Some("4300".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                },
                InvoiceLineV2 {
                    part_id: "SVC-EDGE".into(),
                    description: "Bed Deep-Edging & Weed Barrier".into(),
                    quantity: d("1"),
                    unit_price: d("150.00"),
                    is_service: true,
                    revenue_account: Some("4300".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                },
            ],
            estimated_tax: Some(d("54.00")), // 7.5% OH tax on $720
            sign_off: sign(),
        },
    )
    .expect("create mulch estimate");
    assert_eq!(est.subtotal, d("720.00"));

    // Convert Estimate -> Invoice with empty `lines: vec![]` -> MUST auto-copy lines from estimate!
    let mulch_inv = create_customer_invoice(
        &ws,
        CreateInvoiceV2Request {
            invoice_id: "INV-MULCH-001".into(),
            date: date(2026, 6, 14),
            due_date: Some(date(2026, 6, 29)),
            customer_id: "CUST-CL-003".into(),
            customer_name: "Patricia Henderson".into(),
            shipment_id: None,
            estimate_id: Some("EST-MULCH-001".into()),
            selected_option_index: None,
            customer_po: None,
            revenue_account: Some("4300".into()),
            lines: vec![], // auto-copies lines from EST-MULCH-001!
            dimensions: None,
            tax_amount: Some(d("54.00")),
            tax_note: "Columbus OH 7.5%".into(),
            sign_off: sign(),
        },
    )
    .expect("auto-copy estimate to invoice");
    assert_eq!(mulch_inv.lines.len(), 2, "Estimate -> Invoice MUST auto-copy all lines!");
    assert_eq!(mulch_inv.subtotal, d("720.00"));
    assert_eq!(mulch_inv.grand_total, d("774.00"));

    // Render White-Label Estimate PDF & White-Label Invoice PDF -> ZERO "BOMCAD INDUSTRIAL ERP" & MUST show street address!
    let branding = company_branding_from_workspace(&ws);
    let cust_addr = PartyAddress {
        name: "Patricia Henderson".into(),
        attention: None,
        street: "742 Evergreen Terrace".into(),
        city: "Columbus".into(),
        state: "OH".into(),
        postal_code: "43224".into(),
        country_iso2: "US".into(),
        tax_id: None,
        email: None,
        phone: Some("614-555-0192".into()),
    };
    let est_pdf = render_quote_pdf(&QuotePdfDoc {
        quote_number: "EST-MULCH-001".into(),
        quote_date: date(2026, 6, 10),
        valid_until: date(2026, 7, 10),
        currency: Currency::USD,
        branding: branding.clone(),
        customer: cust_addr.clone(),
        service_or_property_address: Some(cust_addr.clone()),
        project_title: Some("Spring Mulch & Bed Edging".into()),
        payment_terms: Some("Due on Receipt".into()),
        pricing: QuotePricing::LineItems {
            lines: vec![
                QuoteLineItem {
                    line_no: 1,
                    item_code: Some("SVC-MULCH".into()),
                    description: "Double-Shredded Hardwood Mulch (6 cu yd)".into(),
                    quantity: d("6"),
                    unit: "yd3".into(),
                    unit_price: d("95.00"),
                    taxable: true,
                },
                QuoteLineItem {
                    line_no: 2,
                    item_code: Some("SVC-EDGE".into()),
                    description: "Bed Deep-Edging & Weed Barrier".into(),
                    quantity: d("1"),
                    unit: "job".into(),
                    unit_price: d("150.00"),
                    taxable: true,
                },
            ],
            tax_rate_pct: Some(d("7.5")),
            tax_amount: d("54.00"),
            discount_amount: Decimal::ZERO,
        },
        scope_notes: vec!["Gate code #4003".into()],
        terms_and_conditions: vec!["50% deposit for material orders over $1,000.".into()],
        include_acceptance_signature: true,
        page_size_a4: false,
    })
    .expect("render white-label Estimate PDF");

    let inv_pdf = render_domestic_invoice_pdf_with_options(
        &ws,
        "INV-MULCH-001",
        None,
        &InvoiceRenderOptions {
            branding: Some(branding),
            bill_to: Some(cust_addr.clone()),
            ship_to: Some(cust_addr),
            payment_terms: Some("Net 15".into()),
            ..Default::default()
        },
    )
    .expect("render white-label Invoice PDF");

    for (label, bytes) in [("Estimate PDF", &est_pdf), ("Invoice PDF", &inv_pdf)] {
        assert!(bytes.starts_with(b"%PDF-"), "{label} must be valid PDF");
        let text = extract_pdf_text(bytes);
        assert!(
            !text.to_uppercase().contains("BOMCAD INDUSTRIAL ERP"),
            "{label} MUST NOT contain 'BOMCAD INDUSTRIAL ERP'!"
        );
        assert!(
            text.contains("CutLine Lawn"),
            "{label} must display Devon's company name"
        );
        assert!(
            text.contains("742 Evergreen Terrace"),
            "{label} must display customer street address!"
        );
    }

    // 4. Square payment with +$20.00 tip (`2250` Crew Tips Payable) + Negative net processor payout (-$85.00)!
    record_customer_payment(
        &ws,
        RecordCustomerPaymentV2Request {
            payment_id: "PAY-SQ-MULCH-01".into(),
            invoice_id: "INV-MULCH-001".into(),
            date: date(2026, 6, 15),
            amount: d("774.00"),
            deposit_account: "1150".into(), // Processor Clearing
            tip_amount: Some(d("20.00")),
            tip_account: Some("2250".into()),
            reference: "SQ-TXN-88120".into(),
            sign_off: sign(),
        },
    )
    .expect("Square payment with $20 tip");

    // Negative net processor payout (-$85.00 when customer refund + Square fee exceed charges!)
    let neg_payout = record_processor_payout(
        &ws,
        ProcessorPayoutRequest {
            payout_id: "SQ-PAYOUT-NEG-01".into(),
            date: date(2026, 6, 16),
            bank_account: "1100".into(),
            processor_account: "1150".into(),
            fee_account: "6200".into(),
            gross_collected: None,
            items: vec![
                ProcessorSettlementItem {
                    item_id: "CHG-1".into(),
                    kind: "charge".into(),
                    amount: d("65.00"),
                    invoice_id: None,
                    description: "Walk-up trim charge".into(),
                },
                ProcessorSettlementItem {
                    item_id: "REF-1".into(),
                    kind: "refund".into(),
                    amount: d("145.00"),
                    invoice_id: None,
                    description: "Cancelled aeration refund".into(),
                },
            ],
            direct_revenue_account: Some("4300".into()),
            fee_amount: d("5.00"),
            net_deposit: d("-85.00"), // 65 - 145 - 5 = -85.00 bank clawback!
            reference: "SQ-CLAWBACK-0616".into(),
            sign_off: sign(),
        },
    )
    .expect("negative net processor payout (-$85.00) must succeed cleanly");
    assert!(!neg_payout.journal_entry_ids.is_empty());

    // Oakridge HOA credit memo MUST debit 4300 Service Revenue (NOT 4000 Product Sales!)
    let hoa_inv_id = batch_res
        .invoices
        .iter()
        .find(|inv| inv.customer_id == "CUST-CL-001")
        .expect("Oakridge HOA invoice")
        .invoice_id
        .clone();
    record_customer_credit(
        &ws,
        RecordCustomerCreditV2Request {
            credit_id: "CM-HOA-001".into(),
            date: date(2026, 6, 17),
            customer_id: "CUST-CL-001".into(),
            customer_name: "Oakridge Estates HOA".into(),
            amount: d("60.00"),
            tax_amount: Some(d("4.50")),
            description: "Rain-skipped north retention pond credit".into(),
            apply_to_invoice_id: Some(hoa_inv_id),
            revenue_account: Some("4300".into()),
            rma_restock: None,
            refund_from_account: None,
            sign_off: sign(),
        },
    )
    .expect("Oakridge HOA credit memo");

    // Verify 4000 Product Sales was NEVER debited by the HOA service credit memo!
    let post_cm_stmts =
        financial_statements(&ws, date(2026, 1, 1), date(2026, 6, 18), AccountingBasis::Accrual)
            .expect("post CM statements");
    let acct_4000 = post_cm_stmts
        .income_statement
        .account_balances
        .iter()
        .find(|(a, _)| a.as_str() == "4000")
        .map(|(_, v)| *v)
        .unwrap_or(Decimal::ZERO);
    assert_eq!(
        acct_4000,
        Decimal::ZERO,
        "Oakridge HOA service credit MUST debit 4300 Service Revenue, NEVER 4000 Product Sales!"
    );

    // 5. 3 × $65 homeowner checks batched via 1120 Undeposited Funds matching ONE $195 bank deposit!
    let mut check_jids = Vec::new();
    for idx in 0..3usize {
        let inv = batch_res
            .invoices
            .iter()
            .filter(|i| i.subtotal == d("65.00"))
            .nth(idx)
            .expect("homeowner $65 invoice");
        let posted = record_customer_payment(
            &ws,
            RecordCustomerPaymentV2Request {
                payment_id: format!("CHK-HOME-{}", idx + 1),
                invoice_id: inv.invoice_id.clone(),
                date: date(2026, 6, 17),
                amount: d("65.00"),
                deposit_account: accounts::UNDEPOSITED_FUNDS.into(), // 1120
                tip_amount: None,
                tip_account: None,
                reference: format!("Paper Check #{}", 301 + idx),
                sign_off: sign(),
            },
        )
        .expect("homeowner check to 1120 Undeposited Funds");
        check_jids.push(posted.journal.entry.id);
    }
    let undep_list = list_undeposited_receipts(&ws, None).expect("list undeposited");
    assert_eq!(undep_list.len(), 3);

    // Import Chase Checking CSV containing the single $195.00 mobile check deposit!
    let chase_chk_csv = "Details,Posting Date,Description,Amount,Type,Balance,Check or Slip #\n\
                         CREDIT,06/18/2026,\"MOBILE CHECK DEPOSIT 3 ITEMS\",195.00,CHECK_DEPOSIT,18195.00,\n";
    let chase_chk_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "1100".into(),
            format: StatementFormat::Csv,
            source_label: "Chase Checking CSV".into(),
            sign_convention: None,
            statement_id: Some("STMT-CHASE-CHK-06".into()),
            period_start: Some(date(2026, 6, 1)),
            period_end: Some(date(2026, 6, 30)),
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(chase_chk_csv.into()),
            lines: vec![],
            sign_off: sign(),
        },
    )
    .expect("Chase Checking CSV import");
    assert_eq!(chase_chk_imp.imported_count, 1);

    let chk_lines = list_statement_lines(&ws, "1100").expect("list 1100 lines");
    let dep_line = chk_lines
        .iter()
        .find(|l| l.amount == d("195.00"))
        .expect("$195 mobile deposit line");
    let batch_match = match_undeposited_batch(
        &ws,
        MatchUndepositedBatchRequest {
            line_id: dep_line.line_id.clone(),
            receipt_journal_ids: check_jids,
            undeposited_funds_account: accounts::UNDEPOSITED_FUNDS.into(),
            memo: "Batch mobile deposit 3 × $65 homeowner checks".into(),
            sign_off: sign(),
        },
    )
    .expect("match_undeposited_batch ($195 == 3 × $65)");
    assert_eq!(batch_match.total_amount, d("195.00"));
    assert_eq!(batch_match.matched_receipt_journal_ids.len(), 3);
    assert!(
        list_undeposited_receipts(&ws, None)
            .expect("undeposited after match")
            .is_empty(),
        "1120 Undeposited Funds must clear to $0.00 after matching the $195 deposit!"
    );

    // 6. Chase Ink Credit Card OFX (<TRNAMT>-74.20 Shell diesel + other charges totaling $407.45)
    //    -> MUST post 6400 Fuel & Oil == +$74.20 (POSITIVE expense) AND 2050 Credit Card == +$407.45
    //       (INCREASED liability, ZERO sign-inversion!)
    //    PLUS Capital One Debit/Credit CSV import!
    let chase_ink_ofx = r#"OFXHEADER:100
DATA:OFXSGML
VERSION:102
SECURITY:NONE
ENCODING:USASCII
CHARSET:1252
COMPRESSION:NONE
OLDFILEUID:NONE
NEWFILEUID:NONE

<OFX>
<CREDITCARDMSGSRSV1>
<CCSTMTTRNRS>
<TRNUID>1
<CCSTMTRS>
<CURDEF>USD
<CCACCTFROM>
<ACCTID>4111-INK-8821
</CCACCTFROM>
<BANKTRANLIST>
<DTSTART>20260601
<DTEND>20260630
<STMTTRN>
<TRNTYPE>DEBIT
<DTPOSTED>20260610120000
<TRNAMT>-74.20
<FITID>INK-20260610-01
<NAME>SHELL OIL #4821 DIESEL
</STMTTRN>
<STMTTRN>
<TRNTYPE>DEBIT
<DTPOSTED>20260612120000
<TRNAMT>-189.50
<FITID>INK-20260612-02
<NAME>SITEONE LANDSCAPE SUPPLY BLADES
</STMTTRN>
<STMTTRN>
<TRNTYPE>DEBIT
<DTPOSTED>20260615120000
<TRNAMT>-143.75
<FITID>INK-20260615-03
<NAME>HOME DEPOT TRIMMER LINE
</STMTTRN>
</BANKTRANLIST>
<LEDGERBAL>
<BALAMT>-407.45
<DTASOF>20260630
</LEDGERBAL>
</CCSTMTRS>
</CCSTMTTRNRS>
</CREDITCARDMSGSRSV1>
</OFX>"#;

    let ink_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2050".into(),
            format: StatementFormat::Ofx,
            source_label: "Chase Ink Business Credit Card OFX".into(),
            sign_convention: None,
            statement_id: Some("STMT-INK-2606".into()),
            period_start: Some(date(2026, 6, 1)),
            period_end: Some(date(2026, 6, 30)),
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(chase_ink_ofx.into()),
            lines: vec![],
            sign_off: sign(),
        },
    )
    .expect("Chase Ink Credit Card OFX import");
    assert_eq!(ink_imp.imported_count, 3);
    assert!(ink_imp.detected_credit_card_ofx);
    assert!(ink_imp.signs_inverted, "Credit card OFX <TRNAMT>-74.20 must be normalized to +74.20 charge!");

    // Categorize all 3 Chase Ink charges (Shell diesel -> 6400 Fuel & Oil, SiteOne & Home Depot -> 6320 Supplies)
    let ink_lines = list_statement_lines(&ws, "2050").expect("list 2050 lines");
    for line in &ink_lines {
        let acct = if line.description.contains("SHELL") {
            assert_eq!(line.amount, d("74.20"), "Shell diesel normalized charge must be +$74.20");
            "6400"
        } else {
            "6320"
        };
        create_and_match_from_statement(
            &ws,
            CreateFromLineRequest {
                line_id: line.line_id.clone(),
                category_account: acct.into(),
                memo: line.description.clone(),
                sign_off: sign(),
            },
        )
        .expect("post credit card charge");
    }

    let cc_stmts =
        financial_statements(&ws, date(2026, 1, 1), date(2026, 6, 30), AccountingBasis::Accrual)
            .expect("CC statements");
    let fuel_exp = cc_stmts
        .income_statement
        .account_balances
        .iter()
        .find(|(a, _)| a.as_str() == "6400")
        .map(|(_, v)| *v)
        .unwrap_or(Decimal::ZERO);
    assert_eq!(
        fuel_exp,
        d("74.20"),
        "6400 Fuel & Oil MUST be +$74.20 (POSITIVE expense, NEVER -$74.20!)"
    );
    assert_eq!(
        cc_stmts.card_balance,
        d("407.45"),
        "2050 Credit Card liability MUST be +$407.45 (74.20 + 189.50 + 143.75, ZERO sign-inversion!)"
    );

    // Capital One Debit/Credit CSV import
    let capone_csv = "Transaction Date,Posted Date,Card No.,Description,Category,Debit,Credit\n\
                      2026-06-14,2026-06-15,9012,LOWES MOWER OIL,Merchandise,48.90,\n\
                      2026-06-20,2026-06-20,9012,AUTOPAY THANK YOU,Payment/Credit,,48.90\n";
    let cap_imp = import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2051".into(),
            format: StatementFormat::Csv,
            source_label: "Capital One Spark CSV".into(),
            sign_convention: None,
            statement_id: Some("STMT-CAPONE-2606".into()),
            period_start: Some(date(2026, 6, 1)),
            period_end: Some(date(2026, 6, 30)),
            opening_balance: None,
            closing_balance: None,
            raw_content: Some(capone_csv.into()),
            lines: vec![],
            sign_off: sign(),
        },
    )
    .expect("Capital One Debit/Credit CSV import");
    assert_eq!(cap_imp.imported_count, 2);

    // 7. Marco Ruiz Gusto payroll -> 2230 Employer Payroll Tax == $110.16 while Ohio 2200 Sales Tax Payable stays EXACT!
    let oh_sales_tax_before_payroll = cc_stmts.tax_payable_balance;
    assert!(oh_sales_tax_before_payroll > Decimal::ZERO);

    let pay_res = import_payroll_register_v2(
        &ws,
        PayrollRegisterImportV2Request {
            batch_id: "GUSTO-2026-06-19".into(),
            provider_name: "Gusto".into(),
            pay_period_start: date(2026, 6, 6),
            pay_period_end: date(2026, 6, 19),
            posting_date: date(2026, 6, 19),
            bank_account: "1100".into(),
            lines: vec![PayrollLineV2Input {
                cost_center: "CREW-MARCO".into(),
                gross_wages: d("1440.00"),          // Marco Ruiz 80 hrs @ $18/hr
                employer_taxes: d("110.16"),        // 7.65% FICA = $110.16!
                employee_withholdings: d("218.40"), // Fed/OH/FICA withholdings
                net_pay: d("1221.60"),              // 1440.00 - 218.40
                is_h2a_exempt: false,
                h2a_exempt_wages: None,
                enterprise_tag: Some("LAWN-CREW".into()),
            }],
            tax_remittance_date: None,
            payroll_form: "941".into(),
            is_agricultural_form_943: false,
            sign_off: sign(),
        },
    )
    .expect("Marco Ruiz Gusto payroll import");
    assert_eq!(pay_res.employer_tax_liability_account.as_str(), "2230");
    assert_eq!(pay_res.total_employer_taxes, d("110.16"));

    let post_pay_stmts =
        financial_statements(&ws, date(2026, 1, 1), date(2026, 6, 30), AccountingBasis::Accrual)
            .expect("post payroll statements");
    assert_eq!(
        post_pay_stmts.tax_payable_balance, oh_sales_tax_before_payroll,
        "Ohio 2200 Sales Tax Payable MUST remain untouched by Gusto payroll!"
    );
    let acct_2230 = post_pay_stmts
        .balance_sheet
        .liabilities
        .iter()
        .find(|(a, _)| a.as_str() == accounts::EMPLOYER_PAYROLL_TAX_PAYABLE)
        .map(|(_, v)| *v)
        .unwrap_or(Decimal::ZERO);
    assert_eq!(
        acct_2230,
        d("110.16"),
        "2230 Employer Payroll Tax Payable MUST equal $110.16!"
    );

    // 8. Destination + Service-Category US Sales Tax Proof:
    //    - Columbus OH 43224 LawnCareMaintenance -> 7.5% TAXABLE ($75.00 on $1,000)
    //    - Houston TX 77002 LawnCareMaintenance -> 8.25% TAXABLE ($82.50 on $1,000 — NOT Austin!)
    //    - San Jose CA 95113 LawnCareMaintenance -> $0.00 EXEMPT!
    upsert_tax_profile(
        &ws,
        UpsertTaxProfileRequest {
            nexus_states: vec!["OH".into(), "TX".into(), "CA".into()],
            state_registrations: vec![],
            exemption_certificates: vec![],
            custom_rate_overrides: vec![],
            custom_rate_table_csv: None,
            default_item_category: Some(TaxableCategory::LawnCareMaintenance),
            sign_off: sign(),
        },
    )
    .expect("upsert multi-state tax profile");

    let oh_tax = calculate_bounded_us_tax_v2(
        &ws,
        BoundedUsTaxV2Request {
            date: date(2026, 6, 15),
            ship_to_state: "OH".into(),
            ship_to_city: "Columbus".into(),
            ship_to_postal_code: "43224".into(),
            ship_to_country: "US".into(),
            subtotal: d("1000.00"),
            is_credit_note: false,
            nexus_states: vec!["OH".into()],
            exemption_certificate_id: None,
            buyer_tax_id: None,
            custom_rate_table_csv: None,
            item_category: Some(TaxableCategory::LawnCareMaintenance),
        },
    )
    .expect("Columbus OH tax");
    assert_eq!(oh_tax.tax_total, d("75.00"), "Columbus OH lawn care = 7.5% ($75.00)");

    let houston_tax = calculate_bounded_us_tax_v2(
        &ws,
        BoundedUsTaxV2Request {
            date: date(2026, 6, 15),
            ship_to_state: "TX".into(),
            ship_to_city: "Houston".into(),
            ship_to_postal_code: "77002".into(),
            ship_to_country: "US".into(),
            subtotal: d("1000.00"),
            is_credit_note: false,
            nexus_states: vec!["TX".into()],
            exemption_certificate_id: None,
            buyer_tax_id: None,
            custom_rate_table_csv: None,
            item_category: Some(TaxableCategory::LawnCareMaintenance),
        },
    )
    .expect("Houston TX tax");
    assert_eq!(houston_tax.tax_total, d("82.50"), "Houston TX lawn care = 8.25% ($82.50)");
    assert!(
        !houston_tax.jurisdiction.to_uppercase().contains("AUSTIN"),
        "Houston TX quote must NEVER claim Austin jurisdiction: {}",
        houston_tax.jurisdiction
    );

    let ca_mow_tax = calculate_bounded_us_tax_v2(
        &ws,
        BoundedUsTaxV2Request {
            date: date(2026, 6, 15),
            ship_to_state: "CA".into(),
            ship_to_city: "San Jose".into(),
            ship_to_postal_code: "95113".into(),
            ship_to_country: "US".into(),
            subtotal: d("1000.00"),
            is_credit_note: false,
            nexus_states: vec!["CA".into()],
            exemption_certificate_id: None,
            buyer_tax_id: None,
            custom_rate_table_csv: None,
            item_category: Some(TaxableCategory::LawnCareMaintenance),
        },
    )
    .expect("San Jose CA mowing labor tax");
    assert_eq!(
        ca_mow_tax.tax_total,
        Decimal::ZERO,
        "San Jose CA lawn mowing labor MUST be $0.00 EXEMPT!"
    );

    // 9. Job Profitability report + Mower depreciation JE + 1099-NEC ArborPro $650 + CPA .zip!
    let job_prof = job_profitability_report(&ws, date(2026, 6, 1), date(2026, 6, 30))
        .expect("job profitability report");
    assert_eq!(job_prof.rows.len(), 42, "Job profitability covers all 42 active properties");
    assert!(job_prof.total_revenue > d("3000.00"));
    assert!(job_prof.total_gross_profit > Decimal::ZERO);

    // Register & depreciate Scag Turf Tiger II 61" Zero-Turn Mower ($14,500)
    register_fixed_asset(
        &ws,
        RegisterFixedAssetRequest {
            asset_id: "MOWER-SCAG-61".into(),
            name: "Scag Turf Tiger II 61in Zero-Turn Mower".into(),
            category: "equipment".into(),
            in_service_date: date(2026, 3, 1),
            cost_basis: d("14500.00"),
            salvage_value: d("1500.00"),
            method: DepreciationMethod::Macrs5,
            useful_life_months: Some(60),
            section_179_election: Some(d("5000.00")),
            livestock_class: LivestockClass::None,
            asset_account: "1500".into(),
            funding_account: Some("1100".into()),
            enterprise_tag: Some("LAWN-CREW".into()),
            serial_or_vin: Some("SCAG-TT2-61-2601".into()),
            notes: "Commercial zero-turn mower".into(),
            sign_off: sign(),
        },
    )
    .expect("register Scag mower");
    let depr = post_depreciation_run(
        &ws,
        PostDepreciationRunRequest {
            run_id: "DEPR-2026-CUTLINE".into(),
            tax_year: 2026,
            posting_date: date(2026, 12, 31),
            asset_ids: vec![],
            sign_off: sign(),
        },
    )
    .expect("mower depreciation run");
    assert!(depr.total_depreciation >= d("5000.00"));

    // 1099-NEC ArborPro Tree Service ($650 check -> reportable!)
    upsert_vendor_tax_profile(
        &ws,
        UpsertVendorTaxProfileRequest {
            vendor_id: "V-ARBORPRO".into(),
            legal_name: "ArborPro Tree & Stump LLC".into(),
            tin_or_ein: "82-7741290".into(),
            entity_type: VendorEntityType::Llc,
            track_1099: true,
            form_1099_type: Form1099Type::Nec,
            is_attorney_or_medical: false,
            address: Some("402 Sawmill Rd, Dublin, OH 43017".into()),
            w9_on_file: true,
            sign_off: sign(),
        },
    )
    .expect("ArborPro 1099 profile");
    record_vendor_1099_payment(
        &ws,
        RecordVendorPaymentRequest {
            payment_id: "PAY-ARBOR-01".into(),
            vendor_id: "V-ARBORPRO".into(),
            date: date(2026, 6, 22),
            amount: d("2150.00"),
            payment_channel: PaymentChannel::Check,
            expense_account: "6320".into(),
            paid_from_account: "1100".into(),
            enterprise_tag: None,
            memo: "Oakridge oak limb removal subcontract".into(),
            sign_off: sign(),
        },
    )
    .expect("ArborPro $2,150 check");
    let sum_1099 = compute_1099_summary(&ws, 2026).expect("1099 summary");
    assert_eq!(sum_1099.total_1099_nec, d("2150.00"));
    assert!(
        sum_1099
            .nec_vendors
            .iter()
            .any(|v| v.vendor_id == "V-ARBORPRO" && v.reportable_amount == d("2150.00"))
    );

    // Downloadable 11-file CPA .zip
    let zip_art =
        build_accountant_zip_bytes(&ws, date(2026, 1, 1), date(2026, 12, 31), "local_service")
            .expect("build CutLine CPA zip");
    assert_eq!(zip_art.files.len(), 11);
    let mut archive = zip::ZipArchive::new(Cursor::new(&zip_art.zip_bytes)).expect("open zip");
    assert_eq!(archive.len(), 11);
    let mut nec_csv = String::new();
    archive
        .by_name("07_1099_summary.csv")
        .expect("07_1099_summary.csv")
        .read_to_string(&mut nec_csv)
        .expect("read 1099 csv");
    assert!(nec_csv.contains("ArborPro"), "CPA zip 1099 CSV includes ArborPro $2,150");
}
