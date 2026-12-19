use super::*;
use bomcad_finance::{CombinedBalanceSheet, ConsolidationReport, UnrealizedIcInventoryPosition};
#[path = "../../../../proofs/model.rs"]
mod model;

fn group() -> [CompanyCode; 3] {
    ["A", "B", "C"].map(CompanyCode::new)
}

fn report(
    receivable: i64,
    payable: i64,
    other: i64,
) -> (ConsolidationReport, CombinedBalanceSheet) {
    let engine = FinanceEngine::new("group");
    let admin = Actor::system_admin("accountant");
    let day = d(2026, 3, 1);
    let store = InMemoryEventStore::new();
    for (company, partner, id, amount) in [
        ("A", "B", "SALE", receivable),
        ("B", "A", "BUY", payable),
        ("C", "A", "OTHER", other),
    ] {
        if amount == 0 {
            continue;
        }
        let kind = if amount < 0 {
            InvoiceKind::CreditNote
        } else {
            InvoiceKind::Intercompany
        };
        let invoice = make_invoice(
            id,
            company,
            kind,
            day,
            day,
            Currency::USD,
            Decimal::ONE,
            party("A", "A", "US"),
            party(if company == "A" { partner } else { company }, "B", "US"),
            Decimal::new(amount.abs(), 2),
            Decimal::ZERO,
            Decimal::ZERO,
            None,
            Some(CompanyCode::new(partner)),
        );
        if company == "A" {
            engine
                .post_ar_invoice(&store, &admin, &invoice, Currency::USD, None)
                .unwrap();
        } else {
            engine
                .post_ap_invoice(&store, &admin, &invoice, Currency::USD, None)
                .unwrap();
        }
    }
    let fx = FxTable::new();
    let result = engine
        .consolidate_group(&store, &group(), Currency::USD, &fx, day, day)
        .unwrap();
    let combined = engine
        .combine_entities_balance_sheet(&store, &group(), day, Currency::USD, &fx)
        .unwrap();
    assert!(combined.is_balanced && result.balance_sheet.is_balanced);
    (result, combined)
}

#[test]
fn equal_totals_for_different_partners_are_still_owed() {
    let (full, combined) = report(10000, 0, 10000);
    assert_eq!(
        full.balance_sheet.intercompany_arap_eliminated,
        Decimal::ZERO
    );
    assert_eq!(combined.intercompany_arap_eliminated, Decimal::ZERO);
}

#[test]
fn combined_sheets_eliminate_reciprocal_credit_notes() {
    let (_, combined) = report(-12000, -8000, 0);
    assert_eq!(combined.intercompany_arap_eliminated, dec("-80"));
}

#[test]
fn a_missing_exchange_rate_cannot_leave_half_an_inventory_adjustment() {
    let (mut full, _) = report(10000, 10000, 0);
    let before = full.clone();
    let position = |part, currency| UnrealizedIcInventoryPosition {
        seller: CompanyCode::new("A"),
        buyer: CompanyCode::new("B"),
        part_id: Some(PartId::new(part)),
        unsold_qty: dec("2"),
        transfer_unit_price: dec("50"),
        seller_unit_cost: dec("35"),
        seller_currency: currency,
    };
    let positions = [position("P", Currency::USD), position("Q", Currency::EUR)];
    assert!(
        full.apply_unrealized_ic_profit_eliminations(
            &positions,
            &FxTable::new(),
            full.to,
            &ChartOfAccounts::standard()
        )
        .is_err()
    );
    assert_eq!(full.total_unrealized_ic_profit_eliminated(), Decimal::ZERO);
    assert_eq!(full, before);
}

fn settlement() -> Vec<[Decimal; 5]> {
    let engine = FinanceEngine::new("fx");
    let admin = Actor::system_admin("accountant");
    let co = CompanyCode::new("US01");
    let tmp = TempDir::new().unwrap();
    let mut rows = Vec::new();
    let mut fx = FxTable::new();
    fx.add_rate(
        Currency::EUR,
        Currency::USD,
        dec("1.14"),
        d(2026, 1, 31),
        "close",
    )
    .unwrap();
    let start = d(2026, 1, 1);
    for (day, payment, rate) in [
        (start, "0", "1.10"),
        (d(2026, 1, 31), "0", "1.14"),
        (d(2026, 2, 1), "40", "1.15"),
        (d(2026, 2, 9), "60", "1.08"),
    ] {
        let store = JsonlSqliteStore::open(tmp.path()).unwrap();
        if day == start {
            let invoice = make_invoice(
                "SALE",
                "US01",
                InvoiceKind::Standard,
                start,
                d(2026, 2, 10),
                Currency::EUR,
                dec(rate),
                party("US", "A", "US"),
                party("DE", "B", "DE"),
                dec("100"),
                Decimal::ZERO,
                Decimal::ZERO,
                None,
                None,
            );
            engine
                .post_ar_invoice(&store, &admin, &invoice, Currency::USD, None)
                .unwrap();
        } else if payment == "0" {
            engine
                .revalue_foreign_balances(&store, &admin, &co, day, &fx, false)
                .unwrap();
        } else {
            engine
                .post_ar_receipt(
                    &store,
                    &admin,
                    &ArReceiptRequest {
                        company: co.clone(),
                        invoice_id: "SALE".into(),
                        receipt_id: day.to_string(),
                        receipt_date: day,
                        amount: dec(payment),
                        currency: Currency::EUR,
                        fx_rate_to_functional: dec(rate),
                        cash_account: None,
                        reference: "wire".into(),
                    },
                )
                .unwrap();
        }
        drop(store);
        let store = JsonlSqliteStore::open(tmp.path()).unwrap();
        let tb = engine.trial_balance(&store, &co, day).unwrap();
        let pnl = engine.income_statement(&store, &co, start, day).unwrap();
        let open = engine.open_ar_items(&store, &co, day).unwrap();
        assert!(tb.is_balanced);
        rows.push(
            [
                open.iter().map(|i| i.open_amount).sum(),
                tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE),
                tb.account_debit_minus_credit(accounts::CASH),
                pnl.fx_realized_gain_loss,
                pnl.fx_unrealized_gain_loss,
            ]
            .map(|amount| amount * Decimal::from(100)),
        );
    }
    rows
}

#[test]
fn partial_settlement_releases_the_corresponding_unrealized_gain() {
    let rows = settlement();
    assert_eq!(rows[2], [6000, 6840, 4600, 200, 240].map(Decimal::from));
    assert_eq!(rows[3], [0, 0, 11080, 80, 0].map(Decimal::from));
}

#[test]
#[ignore = "runs Lean on demand"]
fn group_agrees_with_lean() {
    let mut cases: serde_json::Value = serde_json::from_str(&model::run("Group")).unwrap();
    let expected: Vec<[Decimal; 5]> = serde_json::from_value(cases["fx"].take()).unwrap();
    assert_eq!(settlement(), expected);
    let scenarios: Vec<[i64; 6]> = serde_json::from_value(cases["reports"].take()).unwrap();
    assert_eq!(scenarios.len(), 50);
    let ar = AccountCode::from(accounts::INTERCOMPANY_RECEIVABLE);
    let ap = AccountCode::from(accounts::INTERCOMPANY_PAYABLE);
    for [a, b, c, offset, due, owed] in scenarios {
        let (full, combined) = report(a, b, c);
        let bs = &full.balance_sheet;
        let pnl = &full.income_statement;
        let expected = [offset, due, owed].map(|v| Decimal::new(v, 2));
        for row in [
            [
                bs.intercompany_arap_eliminated,
                bs.assets.get(&ar).copied().unwrap_or_default(),
                bs.liabilities.get(&ap).copied().unwrap_or_default(),
            ],
            [
                combined.intercompany_arap_eliminated,
                combined.assets.get(&ar).copied().unwrap_or_default(),
                combined.liabilities.get(&ap).copied().unwrap_or_default(),
            ],
            [
                pnl.intercompany_revenue_eliminated,
                pnl.statement.intercompany_revenue,
                pnl.statement.intercompany_cogs,
            ],
        ] {
            assert_eq!(
                row, expected,
                "A invoices B {a}, B owes A {b}, C owes A {c}"
            );
        }
        assert_eq!(pnl.intercompany_cogs_eliminated, expected[0]);
        assert!(
            full.eliminations
                .iter()
                .all(|e| e.creditor_or_seller.as_str() == "A" && e.debtor_or_buyer.as_str() == "B")
        );
    }
}

#[test]
fn unassigned_third_party_and_duplicate_reports_cannot_hide_a_balance() {
    let (_, combined) = report(10000, 0, 10000);
    let mut sheets = combined.entities;
    for bs in &mut sheets {
        bs.intercompany.clear();
    }
    let combine = |sheets: &[bomcad_finance::BalanceSheet]| {
        bomcad_finance::combine_balance_sheets(
            sheets,
            combined.as_of,
            Currency::USD,
            &FxTable::new(),
        )
    };
    assert_eq!(
        combine(&sheets).unwrap().intercompany_arap_eliminated,
        Decimal::ZERO
    );
    assert!(combine(&[sheets[0].clone(), sheets[0].clone()]).is_err());
    sheets[0].as_of = d(2026, 3, 2);
    assert!(combine(&sheets).is_err());
}
