use bomcad_erp_core::{Actor, CompanyCode, Currency, InMemoryEventStore, Money, Qty};
use bomcad_ledger::{
    LedgerPolicy, LedgerService, MovementRequest, StockBucket, StockKey, StockLedger,
};
use bomcad_procure::{
    AllocationBasis, LandedCostCharge, LandedCostPostingContext, LandedCostTargetLine,
    LandedCostType, allocate_landed_cost,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn day(n: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 6, n).unwrap()
}

fn receipt_shares(freight: Money, lines: &[(u32, i64, i64)]) -> Vec<Decimal> {
    let targets: Vec<_> = lines
        .iter()
        .map(|&(line, weight, value)| LandedCostTargetLine {
            gr_id: "receipt".into(),
            po_id: "order".into(),
            po_line_no: line,
            part_id: format!("wire-{line}").into(),
            quantity: Decimal::ONE,
            line_value: value.into(),
            total_weight_kg: weight.into(),
            lot_id: None,
            wbs_id: None,
        })
        .collect();
    let charge = LandedCostCharge {
        id: "freight".into(),
        cost_type: LandedCostType::Freight,
        description: "Delivery".into(),
        amount: freight,
        basis: AllocationBasis::ByWeight,
        vendor_id: None,
        credit_account: None,
    };
    let context = LandedCostPostingContext {
        company: CompanyCode::new("shop"),
        posting_date: day(10),
        functional_currency: freight.currency,
        fx_rate_to_functional: Decimal::ONE,
        posted_by: "buyer".into(),
    };
    let allocation = allocate_landed_cost(&charge, &targets, &context).unwrap();
    allocation.journal_entry.validate_balanced().unwrap();
    allocation
        .allocations
        .iter()
        .map(|l| l.allocated_amount.amount)
        .collect()
}

fn layer_shares(freight: Money, quantities: &[i64]) -> Vec<Decimal> {
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("buyer");
    let policy = LedgerPolicy::new(freight.currency);
    let post = |movement| LedgerService::post_movement(&store, &actor, &policy, movement).unwrap();
    for (index, &quantity) in quantities.iter().enumerate() {
        post(MovementRequest::goods_receipt_po(
            "shop",
            "plant",
            "bin",
            "wire",
            Qty::each(quantity),
            Decimal::ONE,
            day(index as u32 + 1),
            format!("receipt-{index}"),
        ));
    }
    post(MovementRequest::capitalize_landed_cost(
        "shop",
        "plant",
        "bin",
        "wire",
        freight.amount,
        day(10),
        "freight",
    ));
    let stock = StockLedger::project(&store, &CompanyCode::new("shop")).unwrap();
    assert!(stock.reconcile().is_reconciled);
    let key = StockKey::new(
        "shop",
        "plant",
        "bin",
        "wire",
        StockBucket::Unrestricted,
        None,
        None,
    );
    stock
        .fifo_layers(&key)
        .iter()
        .map(|layer| layer.remaining_value - layer.remaining_qty)
        .collect()
}

#[test]
fn the_spare_cent_belongs_to_different_lines_on_a_receipt_and_in_fifo() {
    for currency in [Currency::JPY, Currency::USD, Currency::new("KWD").unwrap()] {
        let amount = |minor| Money::from_minor(minor, currency).amount;
        let freight = Money::from_minor(1000, currency);
        assert_eq!(
            receipt_shares(freight, &[(1, 1, 1), (2, 1, 1), (3, 1, 1)]),
            [334, 333, 333].map(amount)
        );
        assert_eq!(
            layer_shares(freight, &[1, 1, 1]),
            [333, 334, 333].map(amount)
        );
    }
}

#[test]
fn equal_thirds_of_a_cent_stay_tied_at_different_magnitudes() {
    let freight = Money::from_minor(1000, Currency::USD);
    // The exact shares in cents are 833⅓, 83⅓ and 83⅓.
    assert_eq!(
        receipt_shares(freight, &[(1, 10, 1), (2, 1, 1), (3, 1, 1)]),
        [834, 83, 83].map(|n| Money::from_minor(n, Currency::USD).amount)
    );
}

#[test]
fn equal_remainders_favor_weight_then_value_then_lower_line_number() {
    let freight = |cents| Money::from_minor(cents, Currency::USD);
    assert_eq!(
        receipt_shares(freight(2), &[(1, 1, 20), (2, 3, 10)]),
        [Decimal::ZERO, freight(2).amount]
    );
    assert_eq!(
        receipt_shares(
            freight(1),
            &[(1, 1, 10), (3, 1, 20), (2, 1, 20), (4, 0, 100)]
        ),
        [
            Decimal::ZERO,
            Decimal::ZERO,
            freight(1).amount,
            Decimal::ZERO
        ]
    );
}

#[test]
fn fifo_midpoints_go_to_the_even_running_total() {
    let cent = |n| Money::from_minor(n, Currency::USD);
    assert_eq!(
        layer_shares(cent(1), &[1, 1]),
        [Decimal::ZERO, cent(1).amount]
    );
    assert_eq!(
        layer_shares(cent(3), &[1, 1]),
        [cent(2).amount, cent(1).amount]
    );
}
