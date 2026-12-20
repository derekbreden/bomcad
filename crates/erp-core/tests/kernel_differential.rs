//! Randomized differential tests covering the outer Decimal and EventStore boundaries
//! against `bomcad-erp-kernel`.

use std::cmp::Ordering;

use bomcad_erp_core::{
    CompanyCode, Currency, EventEnvelope, EventStore, FiscalPeriod, InMemoryEventStore,
    JournalEntry, JournalLine, JsonlSqliteStore, Money, accounts, allocation::Weights,
};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use proptest::prelude::*;
use rust_decimal::Decimal;

fn sample_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 5, 15).unwrap()
}

fn balanced_entry(id: &str, specs: &[(Currency, i64, u32)]) -> JournalEntry {
    let mut lines = Vec::with_capacity(specs.len() * 2);
    for &(ccy, cents, scale) in specs {
        let amt = Decimal::new(cents, scale);
        lines.push(JournalLine::debit(accounts::CASH, amt, ccy, "dr"));
        lines.push(JournalLine::credit(accounts::PRODUCT_REVENUE, amt, ccy, "cr"));
    }
    JournalEntry {
        id: id.into(),
        company: CompanyCode::from("US01"),
        posting_date: sample_date(),
        document_date: sample_date(),
        period: FiscalPeriod::new(2026, 5).unwrap(),
        reference: id.into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines,
        posted_by: "auditor".into(),
    }
}

fn journal_event(entry: &JournalEntry, event_type: &str) -> EventEnvelope {
    EventEnvelope::new(
        "US01",
        None,
        "auditor",
        "local",
        "journal",
        entry.id.clone(),
        event_type,
        serde_json::to_value(entry).unwrap(),
    )
}

#[test]
fn all_event_stores_reject_unbalanced_and_malformed_journals() {
    let tmp_file = tempfile::tempdir().unwrap();
    let tmp_db = tempfile::tempdir().unwrap();
    let mem = InMemoryEventStore::new();
    let file = JsonlSqliteStore::open(tmp_file.path()).unwrap();
    let db = TenantDb::open(tmp_db.path().join("tenant.sqlite")).unwrap();

    let mut bad = balanced_entry("JE-BAD", &[(Currency::USD, 10000, 2)]);
    bad.lines[0].debit += Decimal::new(1, 2);
    let bad_ev = journal_event(&bad, "journal.posted");
    let malformed = EventEnvelope::new(
        "US01",
        None,
        "auditor",
        "local",
        "journal",
        "JE-EMPTY",
        "journal.posted",
        serde_json::json!({}),
    );

    for store in [&mem as &dyn EventStore, &file as &dyn EventStore, &db as &dyn EventStore] {
        let before = store.latest_seq().unwrap();
        assert!(store.append(&[bad_ev.clone()]).is_err());
        assert!(store.append(&[malformed.clone()]).is_err());
        assert_eq!(store.latest_seq().unwrap(), before);
    }

    let ok = balanced_entry("JE-OK", &[(Currency::USD, 10000, 2), (Currency::EUR, 4500, 2)]);
    let ok_ev = journal_event(&ok, "journal.posted");
    let rev_ev = journal_event(&ok.reversal("JE-OK-REV", sample_date(), "auditor"), "journal.reversed");
    for store in [&mem as &dyn EventStore, &file as &dyn EventStore, &db as &dyn EventStore] {
        store.append(&[ok_ev.clone(), rev_ev.clone()]).unwrap();
        assert_eq!(store.latest_seq().unwrap(), 2);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(80))]

    #[test]
    fn random_multicurrency_journals_and_perturbations(
        rows in prop::collection::vec(
            (prop_oneof![Just(Currency::USD), Just(Currency::EUR), Just(Currency::JPY)], 1i64..=500_000, 0u32..=4),
            1..=8
        ),
        bump_idx in any::<prop::sample::Index>(),
    ) {
        let je = balanced_entry("JE-PROP", &rows);
        prop_assert!(je.validate_balanced().is_ok());

        let rev = je.reversal("JE-PROP-REV", sample_date(), "auditor");
        prop_assert!(rev.validate_balanced().is_ok());

        let store = InMemoryEventStore::new();
        store.append(&[journal_event(&je, "journal.posted"), journal_event(&rev, "journal.reversed")]).unwrap();

        let mut skewed = je.clone();
        let idx = bump_idx.index(skewed.lines.len());
        let line = &mut skewed.lines[idx];
        if line.debit > Decimal::ZERO {
            line.debit += Decimal::new(1, 4);
        } else {
            line.credit += Decimal::new(1, 4);
        }
        prop_assert!(skewed.validate_balanced().is_err());
        let before = store.latest_seq().unwrap();
        prop_assert!(store.append(&[journal_event(&skewed, "journal.posted")]).is_err());
        prop_assert_eq!(store.latest_seq().unwrap(), before);
    }

    #[test]
    fn random_decimal_allocations_conserve_total_across_scales_and_currencies(
        raw_weights in prop::collection::vec(1i64..=500, 1..=6),
        weight_scales in prop::collection::vec(0u32..=3, 6..=6),
        whole_total in 1i64..=50_000,
        trailing_zeros in 0u32..=4,
        frac_mantissa in 1i64..=500_000,
        frac_scale in 1u32..=6,
        ccy in prop_oneof![
            Just(Currency::JPY),
            Just(Currency::USD),
            Just(Currency::new("KWD").unwrap())
        ],
    ) {
        let weights_dec: Vec<Decimal> = raw_weights
            .iter()
            .enumerate()
            .map(|(i, &w)| Decimal::new(w, weight_scales[i % weight_scales.len()]))
            .collect();
        let weights = Weights::new(&weights_dec).unwrap();

        // Whole quantities with trailing decimal zeros (e.g. 10, 10.0, 10.000) must conserve exact sum.
        let scale_mul = 10i64.pow(trailing_zeros);
        let qty_with_zeros = Decimal::new(whole_total * scale_mul, trailing_zeros);
        let whole_shares = weights.split_quantity(qty_with_zeros).unwrap();
        prop_assert_eq!(whole_shares.len(), weights_dec.len());
        prop_assert!(whole_shares.iter().all(|s| *s >= Decimal::ZERO && s.fract().is_zero()));
        let whole_sum: Decimal = whole_shares.iter().copied().sum();
        prop_assert_eq!(whole_sum, Decimal::from(whole_total));

        // Fractional quantities conserve exact total with no negative shares.
        let frac_qty = Decimal::new(frac_mantissa, frac_scale);
        let frac_shares = weights.split_quantity(frac_qty).unwrap();
        prop_assert!(frac_shares.iter().all(|s| *s >= Decimal::ZERO));
        let frac_sum: Decimal = frac_shares.iter().copied().sum();
        prop_assert_eq!(frac_sum, frac_qty);

        // Currency remainder and running-total allocations both conserve exact rounded money.
        let money = Money::new(Decimal::new(whole_total, ccy.minor_units()), ccy);
        let rem_shares = weights.by_remainder(money, |i, j| i.cmp(&j)).unwrap();
        let run_shares = weights.by_running_total(money).unwrap();
        let rem_sum: Decimal = rem_shares.iter().copied().sum();
        let run_sum: Decimal = run_shares.iter().copied().sum();
        prop_assert_eq!(rem_sum, money.rounded().amount);
        prop_assert_eq!(run_sum, money.rounded().amount);
        prop_assert!(rem_shares.iter().all(|s| *s >= Decimal::ZERO));
        prop_assert!(run_shares.iter().all(|s| *s >= Decimal::ZERO));

        // Equal weights with reversed tie-break preserve the same sum.
        let rev_shares = weights.by_remainder(money, |i, j| j.cmp(&i)).unwrap();
        let rev_sum: Decimal = rev_shares.iter().copied().sum();
        prop_assert_eq!(rev_sum, money.rounded().amount);
        let _ = Ordering::Equal;
    }
}
