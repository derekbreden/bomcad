use super::*;

#[test]
fn grain_settlement_draws_and_cash_flow_reconcile_on_both_bases() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = books(tmp.path(), "VOSS", "Voss Family Farms LLC");

    // 1. Opening migration (Cash $50k, Tractor $100k, Loan $40k, Opening Equity $110k)
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "VOSS-OPEN".into(),
            date: d(2026, 1, 1),
            memo: "Opening farm balances".into(),
            lines: vec![
                OpeningBalanceLine { account: "1100".into(), amount: dec("50000.00"), side: None },
                OpeningBalanceLine { account: "1500".into(), amount: dec("100000.00"), side: None },
                OpeningBalanceLine { account: "2500".into(), amount: dec("40000.00"), side: None },
                OpeningBalanceLine { account: "3000".into(), amount: dec("110000.00"), side: None },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // 2. Operating LOC draw ($25k) & paydown ($10k) -> must NOT hit Cash P&L, must hit Financing CF!
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-LOC-DRAW".into(),
            date: d(2026, 2, 1),
            reference: "LOC-1".into(),
            memo: "Draw operating line".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: Some(dec("25000.00")),
                    credit: None,
                    memo: "Cash from LOC".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "2310".into(),
                    debit: None,
                    credit: Some(dec("25000.00")),
                    memo: "Operating LOC".into(),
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

    // 3. Split check: $520 farm electric (6350) + $130 personal Owner's Draw (3300) = $650 check!
    //    Old broken `if has_equity { continue; }` erased the $520 electric!
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-SPLIT-ELEC".into(),
            date: d(2026, 3, 10),
            reference: "CHK-1042".into(),
            memo: "Rural electric split".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6350".into(),
                    debit: Some(dec("520.00")),
                    credit: None,
                    memo: "Farm shop & bin electric".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "3300".into(),
                    debit: Some(dec("130.00")),
                    credit: None,
                    memo: "Farmhouse personal electric".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("650.00")),
                    memo: "Check 1042".into(),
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

    // 4. Credit card charge ($200 SaaS on Mar 15) + card payment from Checking on Apr 5 (Rev. Rul. 78-38!)
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-CC-CHARGE".into(),
            date: d(2026, 3, 15),
            reference: "CC-01".into(),
            memo: "Ag software".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6310".into(),
                    debit: Some(dec("200.00")),
                    credit: None,
                    memo: "Precision ag software".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("soybeans")),
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "2050".into(),
                    debit: None,
                    credit: Some(dec("200.00")),
                    memo: "Farm Visa".into(),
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
    record_transfer(
        &ws,
        TransferRequest {
            transfer_id: "CC-PAY-APR".into(),
            date: d(2026, 4, 5),
            from_account: "1100".into(),
            to_account: "2050".into(),
            amount: dec("200.00"),
            memo: "Pay Farm Visa".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // 5. Multi-line vendor bill (Nutrien: $10k Corn seed + $6k Soybean seed) billed Mar 20, UNPAID in Q1!
    record_vendor_bill(
        &ws,
        RecordBillRequest {
            bill_id: "NUT-2026-1".into(),
            date: d(2026, 3, 20),
            due_date: Some(d(2026, 4, 20)),
            vendor_id: "V-NUT".into(),
            vendor_name: "Nutrien Ag".into(),
            printed_reference: "NUT-2026-1".into(),
            receipt_id: None,
            offset_account: None,
            description: "Spring seed".into(),
            amount: None,
            currency: None,
            fx_rate_to_functional: None,
            lines: vec![
                BillLineInput {
                    account_code: "6320".into(),
                    amount: dec("10000.00"),
                    memo: "Hybrid seed corn".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                },
                BillLineInput {
                    account_code: "6320".into(),
                    amount: dec("6000.00"),
                    memo: "Soybean seed".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("soybeans")),
                },
            ],
            dimensions: None,
            final_receipt_match: false,
            attachment_id: None,
            sign_off: owner(),
        },
    )
    .unwrap();

    // 6. Cargill grain settlement on Mar 28 ($81,000 gross corn - $7,020 drying/checkoff = $73,980 AR)
    //    Check settles on Apr 2!
    let grain = create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "CARGILL-2026-01".into(),
            date: d(2026, 3, 28),
            due_date: Some(d(2026, 4, 7)),
            customer_id: "C-CARGILL".into(),
            customer_name: "Cargill Grain".into(),
            estimate_id: None,
            customer_po: Some("TICKET-8841".into()),
            revenue_account: None,
            lines: vec![
                InvoiceLineInput {
                    part_id: "CORN-2".into(),
                    description: "18,000 bu #2 Yellow Corn @ $4.50".into(),
                    quantity: dec("18000"),
                    unit_price: dec("4.50"),
                    is_service: false,
                    revenue_account: Some("4000".into()),
                    deduction_expense_account: None,
                    dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                },
                InvoiceLineInput {
                    part_id: "".into(),
                    description: "Grain drying & storage".into(),
                    quantity: dec("1"),
                    unit_price: dec("-4500.00"),
                    is_service: true,
                    revenue_account: None,
                    deduction_expense_account: Some("6330".into()),
                    dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                },
                InvoiceLineInput {
                    part_id: "".into(),
                    description: "Checkoff & elevator hauling".into(),
                    quantity: dec("1"),
                    unit_price: dec("-2520.00"),
                    is_service: true,
                    revenue_account: None,
                    deduction_expense_account: Some("6330".into()),
                    dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                },
            ],
            dimensions: None,
            tax_amount: None,
            tax_note: "Exempt ag commodity".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(grain.gross_revenue, dec("81000.00"));
    assert_eq!(grain.total_deductions, dec("7020.00"));
    assert_eq!(grain.grand_total, dec("73980.00"));

    // 7. Non-cash MACRS Depreciation on Mar 31 ($12,000) -> MUST appear on Cash P&L too!
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-DEPR-Q1".into(),
            date: d(2026, 3, 31),
            reference: "DEPR-Q1".into(),
            memo: "Tractor depreciation".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6520".into(),
                    debit: Some(dec("12000.00")),
                    credit: None,
                    memo: "Q1 tractor depreciation".into(),
                    dimensions: Some(DimensionTags::new().with_enterprise("corn")),
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1590".into(),
                    debit: None,
                    credit: Some(dec("12000.00")),
                    memo: "Accum depr".into(),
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

    // 8. Equipment purchase ($15k cash + $35k loan = $50k Fixed Asset) + Loan P+I payment ($2k prin + $500 int)
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-PLANTER".into(),
            date: d(2026, 3, 31),
            reference: "DEERE-1".into(),
            memo: "Buy planter".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "1500".into(),
                    debit: Some(dec("50000.00")),
                    credit: None,
                    memo: "16-row planter".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("15000.00")),
                    memo: "Down payment".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "2500".into(),
                    debit: None,
                    credit: Some(dec("35000.00")),
                    memo: "Deere Financial note".into(),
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
            entry_id: "JE-LOAN-PI".into(),
            date: d(2026, 3, 31),
            reference: "LOAN-PMT-1".into(),
            memo: "Loan payment".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "2500".into(),
                    debit: Some(dec("2000.00")),
                    credit: None,
                    memo: "Principal".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "6550".into(),
                    debit: Some(dec("500.00")),
                    credit: None,
                    memo: "Loan interest".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("2500.00")),
                    memo: "ACH payment".into(),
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

    // === Verify Q1 (Jan 1 - Mar 31): Accrual vs Cash MUST DIFFER! ===
    let q1_accrual = financial_statements(&ws, d(2026, 1, 1), d(2026, 3, 31), AccountingBasis::Accrual).unwrap();
    let q1_cash = financial_statements(&ws, d(2026, 1, 1), d(2026, 3, 31), AccountingBasis::Cash).unwrap();

    // Accrual Q1: Revenue = $81,000; Expenses = 520 + 200 + 16,000 + 7,020 + 12,000 + 500 = $36,240; NI = $44,760
    assert_eq!(q1_accrual.income_statement.total_revenue, dec("81000.00"));
    assert_eq!(q1_accrual.income_statement.total_opex, dec("36240.00"));
    assert_eq!(q1_accrual.income_statement.net_income, dec("44760.00"));

    // Cash Q1: Revenue = $0 (Cargill unpaid!); Expenses = $520 electric (NOT erased!) + $200 CC charge (Rev Rul 78-38!) + $12,000 depreciation + $500 interest = $13,220!
    //          LOC draw ($25k), Planter ($50k), Loan principal ($2k), Personal draw ($130), Unpaid seed bill ($16k) ALL EXCLUDED!
    assert_eq!(q1_cash.income_statement.total_revenue, dec("0.00"));
    assert_eq!(q1_cash.income_statement.total_opex, dec("13220.00"));
    assert_eq!(q1_cash.income_statement.net_income, dec("-13220.00"));
    assert_eq!(q1_cash.cash_basis_summary.cash_disbursements_expense, dec("13220.00"));
    assert_eq!(q1_cash.cash_basis_summary.net_cash_income, dec("-13220.00"));

    // Verify Multi-Bank Cash Flow in Q1:
    // Opening cash = $50,000 (excluded from period operating CF!)
    // Investing CF = -$50,000 (planter purchase; $12k depreciation added back in operating!)
    // Financing CF = +$25,000 (LOC) + $35,000 (Deere loan) - $2,000 (loan prin) - $130 (draw) = +$57,870
    // Operating CF = -$520 (elec) - $500 (int) = -$1,020
    // Ending cash = 50,000 - 1,020 - 50,000 + 57,870 = $56,850 == GL 1100!
    assert!(q1_accrual.cash_flow.reconciles_to_gl);
    assert_eq!(q1_accrual.cash_flow.beginning_bank_cash, dec("50000.00"));
    assert_eq!(q1_accrual.cash_flow.operating_cash_flow, dec("-1020.00"));
    assert_eq!(q1_accrual.cash_flow.investing_cash_flow, dec("-50000.00"));
    assert_eq!(q1_accrual.cash_flow.financing_cash_flow, dec("57870.00"));
    assert_eq!(q1_accrual.cash_flow.ending_bank_cash, dec("56850.00"));

    // === April: Cargill $73,980 check clears + Nutrien $16,000 seed bill paid ===
    record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "CARGILL-CHK-1".into(),
            invoice_id: "CARGILL-2026-01".into(),
            date: d(2026, 4, 2),
            amount: dec("73980.00"),
            deposit_account: "1100".into(),
            tip_amount: None,
            tip_account: None,
            reference: "Cargill check".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    pay_vendor_bill(
        &ws,
        PayBillRequest {
            payment_id: "PAY-NUT-1".into(),
            bill_id: "NUT-2026-1".into(),
            vendor_id: Some("V-NUT".into()),
            date: d(2026, 4, 10),
            amount: dec("16000.00"),
            pay_from_account: "1100".into(),
            reference: "ACH Nutrien".into(),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();

    // April Cash-Basis P&L:
    // - Cargill check grosses up to $81,000 revenue + $7,020 drying/checkoff expense!
    // - Nutrien bill traces to $16,000 seed expense!
    // - April $200 CC payment (transfer 1100 -> 2050) is NOT double-counted!
    let apr_cash = financial_statements(&ws, d(2026, 4, 1), d(2026, 4, 30), AccountingBasis::Cash).unwrap();
    assert_eq!(apr_cash.income_statement.total_revenue, dec("81000.00"));
    assert_eq!(apr_cash.income_statement.total_opex, dec("23020.00")); // 7,020 + 16,000
    assert_eq!(apr_cash.income_statement.net_income, dec("57980.00"));

    let seeds = |basis, day| account_activity(&ws, AccountActivityRequest {
        account: AccountCode::from("6320"), from: day, to: day, basis,
    }).unwrap();
    let paid = d(2026, 4, 10);
    let billed = d(2026, 3, 20);
    let cash = seeds(AccountingBasis::Cash, paid);
    assert_eq!(cash.len(), 1);
    assert_eq!(cash[0].amount, dec("16000.00"));
    assert_eq!(cash[0].entry.date, paid);
    assert_eq!(cash[0].sources.len(), 1);
    assert_eq!(cash[0].sources[0].entry.date, billed);
    assert_eq!(cash[0].sources[0].amount, cash[0].amount);
    assert!(seeds(AccountingBasis::Cash, billed).is_empty());
    assert!(seeds(AccountingBasis::Accrual, paid).is_empty());
    let invoice = seeds(AccountingBasis::Accrual, billed);
    assert_eq!(invoice.len(), 1);
    assert_eq!(invoice[0].entry.id, cash[0].sources[0].entry.id);

    // Dimension P&L by `enterprise` under Cash Basis (April):
    // - corn: $81,000 rev - ($7,020 drying + $10,000 corn seed) = $63,980
    // - soybeans: $0 rev - $6,000 bean seed = -$6,000
    let dim_cash =
        dimension_profit_and_loss(&ws, d(2026, 4, 1), d(2026, 4, 30), AccountingBasis::Cash, "enterprise")
            .unwrap();
    let corn = dim_cash.columns.iter().find(|c| c.dimension_value == "corn").unwrap();
    let soy = dim_cash.columns.iter().find(|c| c.dimension_value == "soybeans").unwrap();
    assert_eq!(corn.total_revenue, dec("81000.00"));
    assert_eq!(corn.total_operating_expenses, dec("17020.00"));
    assert_eq!(corn.net_income, dec("63980.00"));
    assert_eq!(soy.total_operating_expenses, dec("6000.00"));
    assert_eq!(soy.net_income, dec("-6000.00"));
    assert_eq!(corn.net_income + soy.net_income, dim_cash.total.net_income);
}

#[test]
fn invoices_payments_returns_and_reopening_survive_together() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = books(tmp.path(), "SHOP2", "Precision Shop & Service LLC");

    // 1. Deactivate unused zero-balance SAP account (1250) + create child account with parent_code!
    let deact = set_account_active(
        &ws,
        DeactivateAccountRequest {
            code: "1250".into(),
            active: false,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(!deact.active);

    let sub_acct = create_account(
        &ws,
        CreateAccountRequest {
            code: "6351".into(),
            name: "CNC Shop Electric".into(),
            account_type: AccountType::Expense,
            role: AccountRole::Expense,
            parent_code: Some("6350".into()),
            tax_line_hint: Some("Schedule C Line 25".into()),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(sub_acct.parent_code, Some(AccountCode::from("6350")));
    let all_accts = list_accounts(&ws, d(2026, 6, 30)).unwrap();
    assert_eq!(
        all_accts
            .iter()
            .find(|a| a.code.as_str() == "6351")
            .unwrap()
            .parent_code,
        Some(AccountCode::from("6350"))
    );

    // 4. Two invoices to one customer, the second mixing product and NRE.
    let inv1 = create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-AERO-1".into(),
            date: d(2026, 5, 8),
            due_date: None,
            customer_id: "C-AERO".into(),
            customer_name: "Aero Robotics".into(),
            estimate_id: None,
            customer_po: Some("PO-AERO-77".into()),
            revenue_account: None,
            lines: vec![InvoiceLineInput {
                part_id: "GIZMO-PRO".into(),
                description: "Gizmo Pro".into(),
                quantity: dec("1"),
                unit_price: dec("500.00"),
                is_service: false,
                revenue_account: Some("4000".into()),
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
    assert_eq!(inv1.customer_name, "Aero Robotics");
    assert_eq!(inv1.customer_po.as_deref(), Some("PO-AERO-77"));
    assert_eq!(inv1.grand_total, dec("500.00"));

    let inv2 = create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-AERO-2".into(),
            date: d(2026, 5, 9),
            due_date: None,
            customer_id: "C-AERO".into(),
            customer_name: "Aero Robotics".into(),
            estimate_id: None,
            customer_po: Some("PO-AERO-77".into()),
            revenue_account: None,
            lines: vec![
                InvoiceLineInput {
                    part_id: "GIZMO-PRO".into(),
                    description: "2x Gizmo Pro".into(),
                    quantity: dec("2"),
                    unit_price: dec("400.00"),
                    is_service: false,
                    revenue_account: Some("4000".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                },
                InvoiceLineInput {
                    part_id: "".into(),
                    description: "CNC Fixture NRE".into(),
                    quantity: dec("1"),
                    unit_price: dec("300.00"),
                    is_service: true,
                    revenue_account: Some("4300".into()),
                    deduction_expense_account: None,
                    dimensions: None,
                },
            ],
            dimensions: None,
            tax_amount: None,
            tax_note: String::new(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(inv2.grand_total, dec("1100.00"));

    // 5. Customer payment with tip -> 2250 Crew Tips Payable + 1120 Undeposited Funds!
    record_customer_payment(
        &ws,
        RecordCustomerPaymentRequest {
            payment_id: "PAY-TIP-1".into(),
            invoice_id: "INV-AERO-1".into(),
            date: d(2026, 5, 10),
            amount: dec("500.00"),
            deposit_account: "1120".into(),
            tip_amount: Some(dec("45.00")),
            tip_account: Some("2250".into()),
            reference: "Check + crew tip".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Service credit to 4300, quarantine restock to 1340 and a cash refund.
    let crn = record_customer_credit(
        &ws,
        RecordCustomerCreditRequest {
            credit_id: "CRN-RMA-1".into(),
            date: d(2026, 5, 12),
            customer_id: "C-AERO".into(),
            customer_name: "Aero Robotics".into(),
            amount: dec("100.00"),
            tax_amount: None,
            description: "NRE adjustment + 1 unit RMA quarantine".into(),
            apply_to_invoice_id: None,
            revenue_account: Some("4300".into()),
            rma_restock: Some(RmaRestockInput {
                part_id: "GIZMO-PRO".into(),
                quantity: dec("1"),
                destination: "quarantine".into(),
                lot_id: Some("HEAT-A1".into()),
                serial_no: Some("G01".into()),
                unit_cost: Some(dec("80.00")),
            }),
            refund_from_account: Some("1100".into()),
            sign_off: owner(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(crn.revenue_account.as_str(), "4300");
    assert_eq!(crn.open_amount, dec("0.00"));
    let stock_after_rma = list_stock(&ws, d(2026, 5, 31)).unwrap();
    assert!(stock_after_rma.reconciles_to_gl, "RMA quarantine restock must reconcile to GL 1340!");

    // 7. Negative processor payout (refunds > charges -> credits bank & debits 1150 cleanly, NO 422 crash!)
    let neg_pout = record_processor_payout(
        &ws,
        ProcessorPayoutRequest {
            payout_id: "NEG-POUT-1".into(),
            date: d(2026, 5, 15),
            bank_account: "1100".into(),
            processor_account: "1150".into(),
            fee_account: "6200".into(),
            gross_collected: None,
            items: vec![
                ProcessorSettlementItem {
                    item_id: "ch_neg_1".into(),
                    kind: "charge".into(),
                    amount: dec("25.00"),
                    invoice_id: None,
                    description: "Small order".into(),
                },
                ProcessorSettlementItem {
                    item_id: "re_neg_1".into(),
                    kind: "refund".into(),
                    amount: dec("100.00"),
                    invoice_id: None,
                    description: "Customer return".into(),
                },
            ],
            direct_revenue_account: Some("4000".into()),
            fee_amount: dec("2.00"),
            net_deposit: dec("-77.00"),
            reference: "Negative Stripe payout".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(neg_pout.net_deposit, dec("-77.00"));
    assert_eq!(neg_pout.remaining_processor_balance, dec("0.00"));

    // Verify balances across 1120, 2250, 4300, 1200 AR reconciliation!
    let may = financial_statements(&ws, d(2026, 5, 1), d(2026, 5, 31), AccountingBasis::Accrual).unwrap();
    assert_eq!(may.balance_sheet.asset("1120"), dec("545.00")); // 500 + 45 tip
    assert_eq!(may.balance_sheet.liability("2250"), dec("45.00"));
    assert_eq!(
        may.income_statement.account_balances.get(&AccountCode::from("4300")),
        Some(&dec("200.00")) // 300 NRE - 100 credit memo (NOT debited against 4000!)
    );
    assert!(list_customer_invoices(&ws, d(2026, 5, 31)).unwrap().reconciles_to_gl);

    // 8. Dispatch ops smoke: books.journal.post -> books.journal.reverse -> close -> books.period.reopen -> adjust!
    let posted = dispatch_json(
        &ws,
        "books.journal.post",
        json!({
            "confirmed": true,
            "entry_id": "JE-DISP-1",
            "date": "2026-05-20",
            "memo": "Deferred rev recognition",
            "lines": [
                { "account": "2400", "debit": "100.00", "memo": "Release deferred rev" },
                { "account": "4000", "credit": "100.00", "memo": "Recognize Kickstarter rev" }
            ]
        }),
    )
    .unwrap();
    assert_eq!(posted["entry"]["id"], "JE-DISP-1");

    let rev = dispatch_json(
        &ws,
        "books.journal.reverse",
        json!({
            "confirmed": true,
            "entry_id": "JE-DISP-1",
            "date": "2026-05-21",
            "reason": "Correcting cutoff"
        }),
    )
    .unwrap();
    assert_eq!(rev["entry"]["reverses_entry_id"], "JE-DISP-1");

    close_month(
        &ws,
        CloseMonthRequest {
            year: 2026,
            month: 5,
            require_bank_reconciliation: false,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    let reopened = dispatch_json(
        &ws,
        "books.period.reopen",
        json!({
            "confirmed": true,
            "role": "accountant",
            "year": 2026,
            "month": 5,
            "reason": "CPA year-end adjustment"
        }),
    )
    .unwrap();
    assert_eq!(reopened["status"], "open");
    assert_eq!(reopened["previous_status"], "closed");
}

#[test]
fn list_journal_entries_register_running_balance_search_and_reversals() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = books(tmp.path(), "REG1", "Register Test Farm LLC");

    // Prior-period opening balance on 2026-01-15: $10,000 in 1100 Checking.
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "JE-OPEN".into(),
            date: d(2026, 1, 15),
            memo: "Opening checking balance".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("10000.00"),
                    side: None,
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("10000.00"),
                    side: None,
                },
            ],
            sign_off: owner(),
        },
    )
    .unwrap();

    // In-period deposit on 2026-02-05: +$3,500.00 to 1100 (running = $13,500.00).
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-DEP-1".into(),
            date: d(2026, 2, 5),
            reference: "CARGILL-CHK-44".into(),
            memo: "Grain delivery check".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: Some(dec("3500.00")),
                    credit: None,
                    memo: "Cargill corn deposit".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "4000".into(),
                    debit: None,
                    credit: Some(dec("3500.00")),
                    memo: "Corn revenue".into(),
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

    // In-period expense on 2026-02-10: -$1,200.00 from 1100 (running = $12,300.00), later reversed!
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-FUEL-1".into(),
            date: d(2026, 2, 10),
            reference: "COOP-FUEL-09".into(),
            memo: "Off-road diesel purchase".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6400".into(),
                    debit: Some(dec("1200.00")),
                    credit: None,
                    memo: "Red diesel delivery".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("1200.00")),
                    memo: "Check 201 to Co-op".into(),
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

    // Reverse JE-FUEL-1 on 2026-02-12: +$1,200.00 back to 1100 (running = $13,500.00).
    reverse_journal(
        &ws,
        ReverseJournalRequest {
            entry_id: "JE-FUEL-1".into(),
            date: d(2026, 2, 12),
            reason: "Duplicate fuel ticket".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // Unrelated non-cash entry on 2026-02-15 (must not appear in 1100 checkbook register).
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-DEPR-1".into(),
            date: d(2026, 2, 15),
            reference: "DEPR-FEB".into(),
            memo: "Monthly depreciation".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6520".into(),
                    debit: Some(dec("500.00")),
                    credit: None,
                    memo: "Depreciation".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1590".into(),
                    debit: None,
                    credit: Some(dec("500.00")),
                    memo: "Accum depr".into(),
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

    // Post-range entry on 2026-03-05 (must be excluded when `to = 2026-02-28`).
    post_manual_journal(
        &ws,
        PostManualJournalRequest {
            entry_id: "JE-MAR-1".into(),
            date: d(2026, 3, 5),
            reference: "RENT-MAR".into(),
            memo: "March cash rent".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6300".into(),
                    debit: Some(dec("2000.00")),
                    credit: None,
                    memo: "Land rent".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("2000.00")),
                    memo: "Check 202".into(),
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

    // 1. Checkbook Register on account "1100" for Feb 2026 in chronological order ("asc").
    let reg = list_journal_entries(
        &ws,
        JournalListRequest {
            account: Some("1100".into()),
            from: Some(d(2026, 2, 1)),
            to: Some(d(2026, 2, 28)),
            order: Some("asc".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(reg.account.as_deref(), Some("1100"));
    assert_eq!(reg.opening_balance, Some(dec("10000.00")));
    assert_eq!(reg.closing_balance, Some(dec("13500.00")));
    assert_eq!(reg.total, 3);
    assert_eq!(reg.entries[0].id, "JE-DEP-1");
    assert_eq!(reg.entries[0].account_delta, Some(dec("3500.00")));
    assert_eq!(reg.entries[0].running_balance, Some(dec("13500.00")));
    assert!(!reg.entries[0].is_reversed);

    assert_eq!(reg.entries[1].id, "JE-FUEL-1");
    assert_eq!(reg.entries[1].account_delta, Some(dec("-1200.00")));
    assert_eq!(reg.entries[1].running_balance, Some(dec("12300.00")));
    assert!(reg.entries[1].is_reversed);
    assert_eq!(
        reg.entries[1].reversed_by_id.as_deref(),
        Some("REV-JE-FUEL-1")
    );

    assert_eq!(reg.entries[2].id, "REV-JE-FUEL-1");
    assert_eq!(reg.entries[2].account_delta, Some(dec("1200.00")));
    assert_eq!(reg.entries[2].running_balance, Some(dec("13500.00")));
    assert!(!reg.entries[2].is_reversed);
    assert_eq!(
        reg.entries[2].reverses_entry_id.as_deref(),
        Some("JE-FUEL-1")
    );

    // 2. Default newest-first ("desc") preserves exact chronological running balance on each row!
    let desc_reg = list_journal_entries(
        &ws,
        JournalListRequest {
            account: Some("1100".into()),
            from: Some(d(2026, 2, 1)),
            to: Some(d(2026, 2, 28)),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(desc_reg.entries[0].id, "REV-JE-FUEL-1");
    assert_eq!(desc_reg.entries[0].running_balance, Some(dec("13500.00")));
    assert_eq!(desc_reg.entries[1].id, "JE-FUEL-1");
    assert_eq!(desc_reg.entries[1].running_balance, Some(dec("12300.00")));

    // 3. Search `q` matches case-insensitively across reference/memo while keeping true running balance!
    let search = list_journal_entries(
        &ws,
        JournalListRequest {
            account: Some("1100".into()),
            from: Some(d(2026, 2, 1)),
            to: Some(d(2026, 2, 28)),
            q: Some("cargill".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(search.total, 1);
    assert_eq!(search.entries[0].id, "JE-DEP-1");
    assert_eq!(search.entries[0].running_balance, Some(dec("13500.00")));

    // 4. `include_reversed: Some(false)` omits both reversed original and its reversal entry!
    let active_only = list_journal_entries(
        &ws,
        JournalListRequest {
            account: Some("1100".into()),
            from: Some(d(2026, 2, 1)),
            to: Some(d(2026, 2, 28)),
            include_reversed: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(active_only.total, 1);
    assert_eq!(active_only.entries[0].id, "JE-DEP-1");
    assert_eq!(active_only.closing_balance, Some(dec("13500.00")));
}

#[test]
fn checkbook_opening_balance_paper_reconcile_close_month_and_lock_tax_year() {
    let dir = tempfile::tempdir().unwrap();
    let ws = books(dir.path(), "FARM2", "Cedar Ridge Farm LLC");

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "CRO-OPEN-01".into(),
            date: d(2026, 6, 1),
            memo: "Opening farm checking".into(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".into(),
                    amount: dec("42800.00"),
                    side: Some("debit".into()),
                },
                OpeningBalanceLine {
                    account: "3000".into(),
                    amount: dec("42800.00"),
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
            entry_id: "JE-FUEL-JUNE".into(),
            date: d(2026, 6, 12),
            reference: "CHK-1001".into(),
            memo: "Off-road diesel purchase".into(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: "6400".into(),
                    debit: Some(dec("800.00")),
                    credit: None,
                    memo: "Diesel".into(),
                    dimensions: None,
                    cost_center: None,
                    wbs: None,
                    ..Default::default()
                },
                ManualJournalLineInput {
                    account: "1100".into(),
                    debit: None,
                    credit: Some(dec("800.00")),
                    memo: "Checking outflow".into(),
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

    // Checkbook register with no `from` filter MUST still report opening_balance = 42800.00!
    let reg = list_journal_entries(
        &ws,
        JournalListRequest {
            account: Some("1100".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(reg.opening_balance, Some(dec("42800.00")));
    assert_eq!(reg.closing_balance, Some(dec("42000.00")));

    // Complete a Paper-Statement Reconcile for June 2026 (no CSV/OFX import!), then close_month!
    crate::banking::paper_reconcile_toggle(
        &ws,
        crate::banking::PaperReconcileToggleRequest {
            account_code: "1100".into(),
            statement_date: d(2026, 6, 30),
            journal_entry_id: "JE-FUEL-JUNE".into(),
            cleared: Some(true),
            ending_balance: Some(dec("42000.00")),
            sign_off: owner(),
        },
    )
    .unwrap();
    let completed = crate::banking::paper_reconcile_complete(
        &ws,
        crate::banking::PaperReconcileCompleteRequest {
            utc_offset_minutes: Some(-360),
            reconciliation_id: Some("PAPER-1100-20260630".into()),
            account_code: "1100".into(),
            statement_date: d(2026, 6, 30),
            ending_balance: dec("42000.00"),
            opening_balance: None,
            cleared_entry_ids: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(completed.is_completed);
    let desc = completed.all_entries[0].display_description.as_deref().unwrap_or("");
    assert!(!desc.is_empty() && !desc.contains("::"), "expected humanized description, got '{desc}'");

    let history = crate::banking::paper_reconcile_history(
        &ws,
        crate::banking::PaperReconcileHistoryRequest {
            account_code: Some("1100".into()),
        },
    )
    .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].status, "completed");
    let signed = (history[0].completed_at - chrono::Duration::hours(6)).date_naive();
    assert_eq!(history[0].completed_on, signed);
    let statement = crate::banking::bank_statement_document(
        &ws,
        crate::banking::PaperReconcileStatusRequest {
            account_code: "1100".into(),
            statement_date: history[0].statement_date,
            ending_balance: None,
            opening_balance: None,
        },
    )
    .unwrap();
    assert_eq!(statement.reconciled_date, Some(signed));

    let closed_jun = close_month(
        &ws,
        CloseMonthRequest {
            year: 2026,
            month: 6,
            require_bank_reconciliation: true,
            bank_reconciliation_waiver_reason: None,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(closed_jun.period, "2026-06");
    assert_eq!(closed_jun.bank_reconciliations_verified.len(), 1);
    assert_eq!(closed_jun.bank_reconciliations_verified[0].status, "paper_reconciled_locked");

    // Reopen paper reconciliation cleanly
    let reopened = crate::banking::paper_reconcile_reopen(
        &ws,
        crate::banking::PaperReconcileReopenRequest {
            reconciliation_id: "PAPER-1100-20260630".into(),
            reason: "Adjust uncleared check".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(reopened.status, "reopened");

    // Lock prior tax year 2025 -> locks all 12 months; second run skips all 12!
    let lock_res = lock_tax_year(
        &ws,
        LockTaxYearRequest {
            year: 2025,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert_eq!(lock_res.locked_periods.len(), 12);
    assert!(lock_res.already_closed_periods.is_empty());

    let closed_list = list_closed_periods(&ws).unwrap();
    assert!(closed_list.contains(&"2025-01".to_string()));
    assert!(closed_list.contains(&"2025-12".to_string()));
    assert!(closed_list.contains(&"2026-06".to_string()));

    let lock_again = lock_tax_year(
        &ws,
        LockTaxYearRequest {
            year: 2025,
            sign_off: owner(),
        },
    )
    .unwrap();
    assert!(lock_again.locked_periods.is_empty());
    assert_eq!(lock_again.already_closed_periods.len(), 12);
}

#[test]
fn ag_farm_schedule_f_separates_form_4797_classifies_loc_current_and_uses_role_aggregation() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    let dir = tempfile::TempDir::new().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("FARM-RPT");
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

    let engine = build_finance_engine(&ws).unwrap();
    let actor = owner().require_confirmed(&company, "test").unwrap();
    let ccy = ws.currency();
    let d26 = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();

    // 1. Opening checking ($50k) + Farm Savings ($15k) + Machinery Term Loan ($40k) + Farmland Mortgage ($200k)
    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "OPEN-FARM-RPT".into(),
                company: company.clone(),
                posting_date: d26(1, 1),
                document_date: d26(1, 1),
                period: FiscalPeriod::from_date(d26(1, 1)),
                reference: "OPEN:FARM".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("1100", dec("50000.00"), ccy, "Opening checking"),
                    JournalLine::debit("1110", dec("15000.00"), ccy, "Opening farm savings"),
                    JournalLine::debit("1500", dec("240000.00"), ccy, "Machinery & land"),
                    JournalLine::credit("2520", dec("40000.00"), ccy, "Machinery term loan"),
                    JournalLine::credit("2530", dec("200000.00"), ccy, "Farmland mortgage"),
                    JournalLine::credit("3000", dec("65000.00"), ccy, "Owner capital"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    // 2. Grain sale ($80k -> Schedule F Line 2) + Breeding livestock sale ($12k -> Form 4797 Part I, NOT SE-taxable)
    //    + Sec 1245 equipment recapture ($3k -> Form 4797 Part III)
    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "FARM-REV-1".into(),
                company: company.clone(),
                posting_date: d26(3, 15),
                document_date: d26(3, 15),
                period: FiscalPeriod::from_date(d26(3, 15)),
                reference: "GRAIN-SALE".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("1100", dec("95000.00"), ccy, "Deposits"),
                    JournalLine::credit("4120", dec("80000.00"), ccy, "Corn harvest"),
                    JournalLine::credit("4900", dec("12000.00"), ccy, "Culled breeding cows"),
                    JournalLine::credit("4920", dec("3000.00"), ccy, "Sec 1245 recapture"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    // 3. Farm & Crop Insurance (6200 = $4,500 -> Line 20) + Mortgage Interest (6210 = $6,200 -> Line 21a)
    //    + Fuel (6190 = $3,100 -> Line 19) paid from checking
    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "FARM-EXP-1".into(),
                company: company.clone(),
                posting_date: d26(4, 10),
                document_date: d26(4, 10),
                period: FiscalPeriod::from_date(d26(4, 10)),
                reference: "FARM-EXP".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("6200", dec("4500.00"), ccy, "Crop insurance"),
                    JournalLine::debit("6210", dec("6200.00"), ccy, "Mortgage interest"),
                    JournalLine::debit("6190", dec("3100.00"), ccy, "Off-road diesel"),
                    JournalLine::credit("1100", dec("13800.00"), ccy, "Farm checking"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    // 4. Seeds purchased directly on Farm Credit Operating LOC (2510 = $10,000 -> MUST count on Cash P&L & Current Liability!)
    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "FARM-LOC-SEED".into(),
                company: company.clone(),
                posting_date: d26(5, 1),
                document_date: d26(5, 1),
                period: FiscalPeriod::from_date(d26(5, 1)),
                reference: "LOC-SEED".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("6260", dec("10000.00"), ccy, "Hybrid seed corn"),
                    JournalLine::credit("2510", dec("10000.00"), ccy, "Operating LOC draw"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    let stmts = financial_statements(&ws, d26(1, 1), d26(12, 31), AccountingBasis::Cash).unwrap();

    // Role-based aggregation: 6200 Insurance & 6210 Mortgage Interest MUST NOT bleed into processor_fees/bank_fees!
    assert_eq!(stmts.processor_fees, dec("0.00"));
    assert_eq!(stmts.bank_fees, dec("0.00"));
    assert_eq!(stmts.fuel_expense, dec("3100.00"));
    assert_eq!(stmts.operating_loc_balance, dec("10000.00"));
    // Bank balance sums BOTH 1100 ($50k + $95k - $13.8k = $131.2k) AND 1110 Farm Savings ($15k) = $146.2k!
    assert_eq!(stmts.checking_balance, dec("146200.00"));

    // Schedule F report separates Form 4797 from SE-taxable farm profit & ties to comprehensive net income!
    let sf = stmts.schedule_f.as_ref().expect("ag_farm populates schedule_f");
    assert_eq!(sf.gross_farm_income_line_9, dec("80000.00"));
    // Expenses = 4,500 (Line 20) + 6,200 (Line 21a) + 3,100 (Line 19) + 10,000 (Line 26 via Operating LOC!) = 23,800
    assert_eq!(sf.total_farm_expenses_line_33, dec("23800.00"));
    assert_eq!(sf.net_farm_profit_line_34, dec("56200.00"));
    assert_eq!(sf.form_4797_net_total, dec("15000.00"));
    assert_eq!(sf.total_comprehensive_net_income, dec("71200.00"));
    assert_eq!(sf.total_comprehensive_net_income, stmts.income_statement.net_income);
    assert_eq!(
        sf.part_ii_expenses.iter().find(|l| l.line == "20").unwrap().amount,
        dec("4500.00")
    );
    assert_eq!(
        sf.part_ii_expenses.iter().find(|l| l.line == "21a").unwrap().amount,
        dec("6200.00")
    );
    assert_eq!(
        sf.part_ii_expenses.iter().find(|l| l.line == "26").unwrap().amount,
        dec("10000.00")
    );

    // Balance Sheet Current vs Long-Term classification: 2510 LOC = current; 2520/2530 = long_term; NO 2250!
    let bs_cls = stmts.balance_sheet_classification.as_ref().unwrap();
    assert!(bs_cls.current_liabilities.iter().any(|l| l.account_code.as_str() == "2510" && l.classification == "current"));
    assert!(bs_cls.long_term_liabilities.iter().any(|l| l.account_code.as_str() == "2520" && l.classification == "long_term"));
    assert!(bs_cls.long_term_liabilities.iter().any(|l| l.account_code.as_str() == "2530" && l.classification == "long_term"));
    assert!(!bs_cls.current_liabilities.iter().any(|l| l.account_code.as_str() == "2250"));
    assert_eq!(bs_cls.total_current_liabilities, dec("10000.00"));
    assert_eq!(bs_cls.total_long_term_liabilities, dec("240000.00"));
}

#[test]
fn schedule_f_part_i_keeps_taxable_and_gross_sublines_distinct_in_line_9() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;
    use crate::accounts::{CreateAccountRequest, create_account};

    let dir = tempfile::TempDir::new().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("FARM-SF1");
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

    for (code, name, hint) in [
        ("4131", "Taxable Cooperative Distributions", "Schedule F Line 3b"),
        ("4141", "Taxable Agricultural Program Payments", "Schedule F Line 4b"),
        ("4151", "CCC Loans Forfeited (Gross)", "Schedule F Line 5b"),
        ("4152", "CCC Loans Forfeited (Taxable)", "Schedule F Line 5c"),
        ("4161", "Crop Insurance Proceeds (Taxable)", "Schedule F Line 6b"),
        ("4162", "Crop Insurance Deferred From Prior Year", "Schedule F Line 6d"),
    ] {
        create_account(
            &ws,
            CreateAccountRequest {
                code: code.into(),
                name: name.into(),
                account_type: AccountType::Revenue,
                role: AccountRole::Revenue,
                parent_code: None,
                tax_line_hint: Some(hint.into()),
                sign_off: owner(),
            },
        )
        .unwrap();
    }

    let engine = build_finance_engine(&ws).unwrap();
    let actor = owner().require_confirmed(&company, "test.sf1").unwrap();
    let ccy = ws.currency();
    let dt = NaiveDate::from_ymd_opt(2025, 11, 15).unwrap();

    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "JE-SF1-LINES".into(),
                company: company.clone(),
                posting_date: dt,
                document_date: dt,
                period: FiscalPeriod::from_date(dt),
                reference: "SF1-INCOME".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("1100", dec("130500.00"), ccy, "Farm deposits"),
                    JournalLine::debit("5000", dec("4000.00"), ccy, "Cost of resale steers"),
                    JournalLine::credit("4110", dec("10000.00"), ccy, "Resale steers (1a)"),
                    JournalLine::credit("4120", dec("50000.00"), ccy, "Raised corn (2)"),
                    JournalLine::credit("4130", dec("5000.00"), ccy, "Patronage total (3a)"),
                    JournalLine::credit("4131", dec("3800.00"), ccy, "Patronage taxable (3b)"),
                    JournalLine::credit("4140", dec("9000.00"), ccy, "USDA total (4a)"),
                    JournalLine::credit("4141", dec("7500.00"), ccy, "USDA taxable (4b)"),
                    JournalLine::credit("4150", dec("8000.00"), ccy, "CCC election (5a)"),
                    JournalLine::credit("4151", dec("12000.00"), ccy, "CCC forfeited gross (5b)"),
                    JournalLine::credit("4152", dec("1500.00"), ccy, "CCC forfeited taxable (5c)"),
                    JournalLine::credit("4160", dec("15000.00"), ccy, "Crop ins received (6a)"),
                    JournalLine::credit("4161", dec("6000.00"), ccy, "Crop ins taxable (6b)"),
                    JournalLine::credit("4162", dec("4000.00"), ccy, "Crop ins deferred prior (6d)"),
                    JournalLine::credit("4170", dec("2000.00"), ccy, "Custom combining (7)"),
                    JournalLine::credit("4180", dec("700.00"), ccy, "Fuel credit refund (8)"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    let sf = build_schedule_f_report(
        &ws,
        NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
        NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
        AccountingBasis::Accrual,
    )
    .unwrap();

    let line_amt = |code: &str| {
        sf.part_i_income
            .iter()
            .find(|l| l.line == code)
            .unwrap_or_else(|| panic!("missing Schedule F line {code}"))
            .amount
    };

    assert_eq!(line_amt("1a"), dec("10000.00"));
    assert_eq!(line_amt("1b"), dec("4000.00"));
    assert_eq!(line_amt("1c"), dec("6000.00"));
    assert_eq!(line_amt("2"), dec("50000.00"));
    assert_eq!(line_amt("3a"), dec("5000.00"));
    assert_eq!(line_amt("3b"), dec("3800.00"));
    assert_eq!(line_amt("4a"), dec("9000.00"));
    assert_eq!(line_amt("4b"), dec("7500.00"));
    assert_eq!(line_amt("5a"), dec("8000.00"));
    assert_eq!(line_amt("5b"), dec("12000.00"));
    assert_eq!(line_amt("5c"), dec("1500.00"));
    assert_eq!(line_amt("6a"), dec("15000.00"));
    assert_eq!(line_amt("6b"), dec("6000.00"));
    assert_eq!(line_amt("6d"), dec("4000.00"));
    assert_eq!(line_amt("7"), dec("2000.00"));
    assert_eq!(line_amt("8"), dec("700.00"));

    // Line 9 = 1c(6000) + 2(50000) + 3b(3800) + 4b(7500) + 5a(8000) + 5c(1500) + 6b(6000) + 6d(4000) + 7(2000) + 8(700)
    //        = 89,500.00 (excludes informational 3a, 4a, 5b, and 6a).
    assert_eq!(sf.gross_farm_income_line_9, dec("89500.00"));
}

#[test]
fn schedule_f_defaults_qualified_coop_distributions_3a_into_3b_and_line_9() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;

    let dir = tempfile::TempDir::new().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("SF3B");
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
    let engine = build_finance_engine(&ws).unwrap();
    let actor = owner().require_confirmed(&company, "test.sf3b").unwrap();
    let ccy = ws.currency();
    let dt = NaiveDate::from_ymd_opt(2025, 11, 20).unwrap();

    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "JE-PATR-DEFAULT".into(),
                company: company.clone(),
                posting_date: dt,
                document_date: dt,
                period: FiscalPeriod::from_date(dt),
                reference: "PATR-2025".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("1100", dec("2400.00"), ccy, "Co-op patronage check"),
                    JournalLine::credit("4130", dec("2400.00"), ccy, "1099-PATR patronage"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    let sf = build_schedule_f_report(
        &ws,
        NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
        NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
        AccountingBasis::Cash,
    )
    .unwrap();
    let line_amt = |code: &str| {
        sf.part_i_income
            .iter()
            .find(|l| l.line == code)
            .map(|l| l.amount)
            .unwrap_or(Decimal::ZERO)
    };
    assert_eq!(line_amt("3a"), dec("2400.00"));
    assert_eq!(line_amt("3b"), dec("2400.00"));
    assert_eq!(sf.gross_farm_income_line_9, dec("2400.00"));
}

#[test]
fn cash_basis_schedule_f_includes_reclass_retained_patronage_and_ccc_forfeiture() {
    use std::sync::Arc;
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantDb;
    use crate::ag_domain::{
        CccLoanTaxElection, CccSettlementKind, RecordCccLoanRequest,
        RecordPatronageDividendRequest, SettleCccLoanRequest, record_ccc_loan,
        record_patronage_dividend, settle_ccc_loan,
    };

    let dir = tempfile::TempDir::new().unwrap();
    let tenant_db = Arc::new(TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap());
    let company = CompanyCode::new("SFCASH");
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

    create_account(
        &ws,
        CreateAccountRequest {
            code: "2420".into(),
            name: "CCC Commodity Loan Payable".into(),
            account_type: AccountType::Liability,
            role: AccountRole::LoanPayable,
            parent_code: None,
            tax_line_hint: Some("USDA CCC Loan Liability".into()),
            sign_off: owner(),
        },
    )
    .unwrap();

    let engine = build_finance_engine(&ws).unwrap();
    let actor = owner().require_confirmed(&company, "test.sfcash").unwrap();
    let ccy = ws.currency();
    let dt = d(2026, 11, 15);

    // 1. Pure P&L reclassification (Dr 6310 Vet / Cr 6280 Supplies) and CPA adjusting entry.
    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "JE-RECLASS-1".into(),
                company: company.clone(),
                posting_date: dt,
                document_date: dt,
                period: FiscalPeriod::from_date(dt),
                reference: "RECLASS-VET".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("6310", dec("400.00"), ccy, "Reclass to veterinary"),
                    JournalLine::credit("6280", dec("400.00"), ccy, "Reclass out of supplies"),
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
                id: "CPA-ADJ-SEED-1".into(),
                company: company.clone(),
                posting_date: dt,
                document_date: dt,
                period: FiscalPeriod::from_date(dt),
                reference: "CPA-ADJ:SEED-1".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("6260", dec("300.00"), ccy, "Apply prepaid seed"),
                    JournalLine::credit("1370", dec("300.00"), ccy, "Prepaid supplies used"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    // 2. 100% qualified retained-equity 1099-PATR patronage dividend (Dr 1820 / Cr 4130).
    record_patronage_dividend(
        &ws,
        RecordPatronageDividendRequest {
            dividend_id: "PATR-RETAINED-ONLY".into(),
            date: dt,
            tax_year: 2026,
            coop_name: "Heartland Farmers Co-op".into(),
            coop_tin: Some("47-1234567".into()),
            cash_amount: Decimal::ZERO,
            qualified_retained_equity: dec("1800.00"),
            nonqualified_retained_equity: Decimal::ZERO,
            section_199a_g_dpad: Decimal::ZERO,
            deposit_account: "1100".into(),
            enterprise_tag: Some("CORN-2026".into()),
            notes: "Qualified written notice of allocation".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // 3. CCC loan origination (LoanLiability -> 2420) followed by commodity forfeiture (Dr 2420 / Cr 4151).
    record_ccc_loan(
        &ws,
        RecordCccLoanRequest {
            loan_id: "CCC-FORF-01".into(),
            date: d(2026, 10, 1),
            maturity_date: d(2027, 7, 1),
            commodity: "corn".into(),
            crop_year: 2026,
            pledged_bushels: dec("4000"),
            loan_rate_per_bushel: dec("2.25"),
            principal_amount: None,
            apr_percent: dec("5.00"),
            tax_election: CccLoanTaxElection::LoanLiability,
            deposit_account: "1100".into(),
            liability_account: Some("2420".into()),
            enterprise_tag: Some("CORN-2026".into()),
            notes: "USDA CCC loan".into(),
            sign_off: owner(),
        },
    )
    .unwrap();
    settle_ccc_loan(
        &ws,
        SettleCccLoanRequest {
            settlement_id: "CCC-FORF-SET-01".into(),
            loan_id: "CCC-FORF-01".into(),
            date: dt,
            settlement_kind: CccSettlementKind::CommodityForfeiture,
            principal_retired: dec("9000.00"),
            cash_paid_or_received: Decimal::ZERO,
            interest_paid: Decimal::ZERO,
            bank_account: "1100".into(),
            notes: "Commodity forfeited to CCC".into(),
            sign_off: owner(),
        },
    )
    .unwrap();

    // 4. Unpaid AR invoice and unpaid AP bill remain excluded on cash basis.
    engine
        .post_journal(
            ws.store(),
            &actor,
            JournalEntry {
                id: "JE-UNPAID-AR".into(),
                company: company.clone(),
                posting_date: dt,
                document_date: dt,
                period: FiscalPeriod::from_date(dt),
                reference: "INV-UNPAID".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("1200", dec("5000.00"), ccy, "Unpaid grain receivable"),
                    JournalLine::credit("4120", dec("5000.00"), ccy, "Accrual grain sale"),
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
                id: "JE-UNPAID-AP".into(),
                company: company.clone(),
                posting_date: dt,
                document_date: dt,
                period: FiscalPeriod::from_date(dt),
                reference: "BILL-UNPAID".into(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit("6170", dec("2000.00"), ccy, "Unpaid fertilizer bill"),
                    JournalLine::credit("2100", dec("2000.00"), ccy, "Accounts payable"),
                ],
                posted_by: actor.id.clone(),
            },
        )
        .unwrap();

    let sf_cash =
        build_schedule_f_report(&ws, d(2026, 1, 1), d(2026, 12, 31), AccountingBasis::Cash)
            .unwrap();
    let line_amt = |sf: &ScheduleFReport, code: &str| {
        sf.part_i_income
            .iter()
            .chain(sf.part_ii_expenses.iter())
            .find(|l| l.line == code)
            .map(|l| l.amount)
            .unwrap_or(Decimal::ZERO)
    };

    assert_eq!(line_amt(&sf_cash, "3a"), dec("1800.00"));
    assert_eq!(line_amt(&sf_cash, "3b"), dec("1800.00"));
    assert_eq!(line_amt(&sf_cash, "5b"), dec("9000.00"));
    assert_eq!(line_amt(&sf_cash, "5c"), dec("9000.00"));
    assert_eq!(line_amt(&sf_cash, "2"), Decimal::ZERO);
    assert_eq!(sf_cash.gross_farm_income_line_9, dec("10800.00"));
    assert_eq!(line_amt(&sf_cash, "31"), dec("400.00"));
    assert_eq!(line_amt(&sf_cash, "28"), dec("-400.00"));
    assert_eq!(line_amt(&sf_cash, "26"), dec("300.00"));
    assert_eq!(line_amt(&sf_cash, "17"), Decimal::ZERO);

    let sf_accrual = build_schedule_f_report(
        &ws,
        d(2026, 1, 1),
        d(2026, 12, 31),
        AccountingBasis::Accrual,
    )
    .unwrap();
    assert_eq!(line_amt(&sf_accrual, "5b"), dec("9000.00"));
    assert_eq!(line_amt(&sf_accrual, "5c"), dec("9000.00"));
    assert_eq!(sf_accrual.gross_farm_income_line_9, dec("15800.00"));
}

