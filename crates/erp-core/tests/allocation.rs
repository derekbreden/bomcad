use bomcad_erp_core::{Currency, Money, allocation::Weights};
use proptest::prelude::*;
use rust_decimal::Decimal;

fn cents(share: Decimal) -> i64 {
    assert!(share >= Decimal::ZERO && share.scale() <= 2);
    i64::try_from(share * Decimal::ONE_HUNDRED).unwrap()
}

proptest! {
    #[test]
    fn exact_errors_for_mixed_decimal_weights(
        parts in prop::collection::vec(0i64..=1000, 1..24),
        total in 0i64..=1_000_000,
    ) {
        let divisor: i64 = parts.iter().sum();
        prop_assume!(divisor > 0);
        let decimals: Vec<_> = parts.iter().map(|&w| Decimal::new(w, 2).normalize()).collect();
        let weights = Weights::new(&decimals).unwrap();
        let money = Money::from_minor(total, Currency::USD);
        let receipt = weights.by_remainder(money, |i, j| i.cmp(&j)).unwrap();
        let layers = weights.by_running_total(money).unwrap();
        prop_assert_eq!(receipt.len(), parts.len());
        prop_assert_eq!(layers.len(), parts.len());

        let mut errors = Vec::new();
        let mut through = 0;
        let mut cost = 0;
        for (i, &weight) in parts.iter().enumerate() {
            let line = cents(receipt[i]);
            let layer = cents(layers[i]);
            if weight == 0 {
                prop_assert_eq!((line, layer), (0, 0));
            }
            // In cents times the common denominator, a full cent of difference
            // is possible only when the earlier line wins a tie.
            let error = line * divisor - weight * total;
            for &earlier in &errors {
                let gap = earlier - error;
                prop_assert!(-divisor < gap && gap <= divisor);
            }
            errors.push(error);
            through += layer;
            cost += total * weight;
            let deviation = (through * divisor - cost).abs() * 2;
            prop_assert!(deviation < divisor || (deviation == divisor && through % 2 == 0));
        }
        prop_assert_eq!(through, total);
        prop_assert_eq!(errors.iter().sum::<i64>(), 0);
    }
}

#[test]
fn one_last_decimal_place_distinguishes_a_tie_from_a_larger_remainder() {
    let total = Money::from_minor(2, Currency::USD);
    for (first, expected) in [
        (Decimal::ONE, [0, 2]),
        (Decimal::ONE + Decimal::new(1, 28), [1, 1]),
    ] {
        let weights = Weights::new(&[first, Decimal::from(3)]).unwrap();
        let shares = weights.by_remainder(total, |i, j| j.cmp(&i)).unwrap();
        let layers = weights.by_running_total(total).unwrap();
        assert_eq!(shares.into_iter().map(cents).collect::<Vec<_>>(), expected);
        assert_eq!(layers.into_iter().map(cents).collect::<Vec<_>>(), expected);
    }
}

#[test]
fn cost_must_fit_exactly_in_the_resulting_layers() {
    let total = Money::new(Decimal::MAX, Currency::USD);
    let single = Weights::new(&[Decimal::ONE]).unwrap();
    assert_eq!(single.by_running_total(total).unwrap(), [Decimal::MAX]);
    let pair = Weights::new(&[Decimal::ONE, Decimal::ONE]).unwrap();
    assert!(pair.by_running_total(total).is_err());
}
