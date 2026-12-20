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

    let mut bad_fx = balanced_entry("JE-BAD-FX", &[(Currency::EUR, 10000, 2)]);
    bad_fx.lines[0].functional_currency = Currency::USD;
    bad_fx.lines[1].functional_currency = Currency::USD;
    bad_fx.lines[0].functional_debit = Decimal::new(11000, 2);
    bad_fx.lines[1].functional_credit = Decimal::new(10999, 2);
    let bad_fx_ev = journal_event(&bad_fx, "journal.posted");

    let mut neg_line = balanced_entry("JE-NEG", &[(Currency::USD, 1000, 2)]);
    neg_line.lines[0].debit = -Decimal::new(1000, 2);
    neg_line.lines[1].credit = -Decimal::new(1000, 2);
    let neg_ev = journal_event(&neg_line, "journal.posted");

    for store in [&mem as &dyn EventStore, &file as &dyn EventStore, &db as &dyn EventStore] {
        let before = store.latest_seq().unwrap();
        assert!(store.append(&[bad_ev.clone()]).is_err());
        assert!(store.append(&[bad_fx_ev.clone()]).is_err());
        assert!(store.append(&[neg_ev.clone()]).is_err());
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

#[test]
fn all_event_stores_enforce_period_close_and_stock_invariants_identically() {
    let tmp_file = tempfile::tempdir().unwrap();
    let tmp_db = tempfile::tempdir().unwrap();
    let mem = InMemoryEventStore::new();
    let file = JsonlSqliteStore::open(tmp_file.path()).unwrap();
    let db = TenantDb::open(tmp_db.path().join("tenant.sqlite")).unwrap();

    let period_ev = |agg_type: &str, period_key: &str, event_type: &str| {
        EventEnvelope::new(
            "US01",
            None,
            "controller",
            "local",
            agg_type,
            period_key,
            event_type,
            serde_json::json!({ "period": period_key }),
        )
    };

    let mut dec_entry = balanced_entry("JE-DEC-1", &[(Currency::USD, 5000, 2)]);
    dec_entry.posting_date = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
    dec_entry.document_date = dec_entry.posting_date;
    dec_entry.period = FiscalPeriod::new(2026, 12).unwrap();

    let mut may_entry = balanced_entry("JE-MAY-LATE", &[(Currency::USD, 2500, 2)]);
    may_entry.period = FiscalPeriod::new(2026, 5).unwrap();

    // Bad stock events: zero forward qty, negative total_value, zero-qty cycle count, bad layer_delta.
    let bad_stock_events = vec![
        EventEnvelope::new(
            "US01",
            None,
            "warehouse",
            "local",
            "stock",
            "PART-1",
            "stock.received",
            serde_json::json!({ "base_qty": "0", "total_value": "100.00" }),
        ),
        EventEnvelope::new(
            "US01",
            None,
            "warehouse",
            "local",
            "stock",
            "PART-1",
            "stock.issued",
            serde_json::json!({ "base_qty": "5", "total_value": "-10.00" }),
        ),
        EventEnvelope::new(
            "US01",
            None,
            "warehouse",
            "local",
            "stock",
            "PART-1",
            "stock.cycle_counted",
            serde_json::json!({ "base_qty": "0", "total_value": "50.00" }),
        ),
        EventEnvelope::new(
            "US01",
            None,
            "warehouse",
            "local",
            "stock",
            "PART-1",
            "stock.received",
            serde_json::json!({ "layer_deltas": [{ "qty_delta": "0", "value_delta": "25.00" }] }),
        ),
        EventEnvelope::new(
            "US01",
            None,
            "controller",
            "local",
            "period",
            "not-a-period",
            "period.closed",
            serde_json::json!({}),
        ),
    ];

    for store in [&mem as &dyn EventStore, &file as &dyn EventStore, &db as &dyn EventStore] {
        // 1. Corrupt stock and period payloads are rejected with zero writes.
        let before = store.latest_seq().unwrap();
        for bad in &bad_stock_events {
            assert!(store.append(&[bad.clone()]).is_err(), "expected rejection for {}", bad.event_type);
        }
        assert_eq!(store.latest_seq().unwrap(), before);

        // 2. Closing May blocks late journals; stray period.opened does NOT undo sticky close.
        store.append(&[period_ev("period", "2026-05", "period.closed")]).unwrap();
        let after_close = store.latest_seq().unwrap();
        assert!(store.append(&[journal_event(&may_entry, "journal.posted")]).is_err());
        assert_eq!(store.latest_seq().unwrap(), after_close);

        store.append(&[period_ev("period", "2026-05", "period.opened")]).unwrap();
        let after_open = store.latest_seq().unwrap();
        assert!(store.append(&[journal_event(&may_entry, "journal.posted")]).is_err());
        assert_eq!(store.latest_seq().unwrap(), after_open);

        // 3. Explicit audited period.reopened unlocks posting into May.
        store.append(&[period_ev("period", "2026-05", "period.reopened")]).unwrap();
        let may_ok = journal_event(&may_entry, "journal.posted");
        store.append(&[may_ok.clone()]).unwrap();
        // Idempotent duplicate of already-stored journal stays a no-op even after re-closing.
        store.append(&[period_ev("period", "2026-05", "period.closed")]).unwrap();
        let dup = store.append(&[may_ok]).unwrap();
        assert!(dup.is_empty());

        // 4. Closing year-end Period 13 blocks December (Period 12) postings too.
        store.append(&[period_ev("period", "2026-13", "period.closed")]).unwrap();
        let after_p13 = store.latest_seq().unwrap();
        assert!(store.append(&[journal_event(&dec_entry, "journal.posted")]).is_err());
        assert_eq!(store.latest_seq().unwrap(), after_p13);

        // 5. Same-batch period.closed followed by a journal in that period is rejected atomically.
        let mut jun_entry = balanced_entry("JE-JUN-SAME-BATCH", &[(Currency::USD, 1200, 2)]);
        jun_entry.period = FiscalPeriod::new(2026, 6).unwrap();
        let seq_before_batch = store.latest_seq().unwrap();
        assert!(
            store
                .append(&[
                    period_ev("fiscal_period", "2026-06", "period.closed"),
                    journal_event(&jun_entry, "journal.posted"),
                ])
                .is_err()
        );
        assert_eq!(store.latest_seq().unwrap(), seq_before_batch);
    }

    // Forking a store with close -> reopen -> journal -> re-close preserves causal seq order.
    let forked = InMemoryEventStore::fork_from(&db).unwrap();
    assert_eq!(forked.export_snapshot().unwrap().len(), db.export_snapshot().unwrap().len());
    assert_eq!(forked.latest_seq().unwrap(), 6);
    let mut blocked_again = balanced_entry("JE-MAY-POST-FORK", &[(Currency::USD, 100, 2)]);
    blocked_again.period = FiscalPeriod::new(2026, 5).unwrap();
    assert!(forked.append(&[journal_event(&blocked_again, "journal.posted")]).is_err());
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

        // Skew functional side alone while transaction side stays balanced.
        let mut func_skewed = je.clone();
        let f_line = &mut func_skewed.lines[idx];
        if f_line.functional_debit > Decimal::ZERO {
            f_line.functional_debit += Decimal::new(1, 4);
        } else {
            f_line.functional_credit += Decimal::new(1, 4);
        }
        prop_assert!(func_skewed.validate_balanced().is_err());
        prop_assert!(store.append(&[journal_event(&func_skewed, "journal.posted")]).is_err());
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
