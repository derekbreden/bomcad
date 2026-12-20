use chrono::{NaiveDate, TimeZone, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use serde_json::json;
use tempfile::TempDir;

use bomcad_erp_core::*;
use bomcad_platform_db::TenantDb;

struct DummyUpcasterV1ToV2;
impl EventUpcaster for DummyUpcasterV1ToV2 {
    fn event_type(&self) -> &str {
        "stock.received"
    }
    fn from_version(&self) -> u32 {
        1
    }
    fn upcast(&self, mut payload: serde_json::Value) -> ErpResult<serde_json::Value> {
        if let Some(obj) = payload.as_object_mut() {
            obj.entry("costing_method").or_insert_with(|| json!("fifo"));
        }
        Ok(payload)
    }
}

#[test]
fn money_and_fx_triangulation() {
    let usd = Money::from_minor(12_345, Currency::USD);
    assert_eq!(usd.to_string(), "123.45 USD");
    let eur = Money::from_minor(10_000, Currency::EUR);
    assert!(usd.checked_add(eur).is_err());

    let mut fx = FxTable::new();
    let d1 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let d2 = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, Decimal::new(110, 2), d1, "ECB")
        .unwrap();
    fx.add_rate(Currency::USD, Currency::MXN, Decimal::new(2000, 2), d1, "Banxico")
        .unwrap();
    fx.add_rate(Currency::USD, Currency::MXN, Decimal::new(1850, 2), d2, "Banxico")
        .unwrap();

    // Direct & date-effective
    let mxn_jan = fx
        .convert(Money::from_minor(10_000, Currency::USD), Currency::MXN, d1)
        .unwrap();
    assert_eq!(mxn_jan.amount, Decimal::new(200_000, 2));

    let mxn_jun = fx
        .convert(Money::from_minor(10_000, Currency::USD), Currency::MXN, d2)
        .unwrap();
    assert_eq!(mxn_jun.amount, Decimal::new(185_000, 2));

    // Triangulated EUR -> USD -> MXN
    let eur_to_mxn = fx
        .convert(Money::from_minor(10_000, Currency::EUR), Currency::MXN, d1)
        .unwrap();
    assert_eq!(eur_to_mxn.amount, Decimal::new(220_000, 2));
}

#[test]
fn uom_dimensional_safety_and_un_cefact() {
    let meters = Qty::new(Decimal::new(25, 1), Unit::M); // 2.5 m
    let mm = meters.convert_to(Unit::Mm).unwrap();
    assert_eq!(mm.value, Decimal::from(2500));

    for code in ["yd", "yds", "yard", "yards", Unit::Yd.un_cefact_code()] {
        assert_eq!(Unit::parse(code).unwrap(), Unit::Yd);
    }
    let cut = Qty::new(Decimal::new(15, 1), Unit::Yd);
    assert_eq!(cut.to_string(), "1.5 yd");
    assert_eq!(cut.convert_to(Unit::In).unwrap().value, Decimal::from(54));
    assert_eq!(cut.convert_to(Unit::Ft).unwrap().value, Decimal::new(45, 1));
    let cm = cut.convert_to(Unit::Cm).unwrap();
    assert_eq!(cm.value, Decimal::new(13716, 2));
    assert_eq!(cm.convert_to(Unit::Yd).unwrap(), cut);

    let kg = Qty::new(Decimal::from(2), Unit::Kg);
    let grams = Qty::new(Decimal::from(500), Unit::G);
    let total = kg.checked_add(grams).unwrap();
    assert_eq!(total.value, Decimal::new(25, 1));
    assert_eq!(total.unit, Unit::Kg);

    // Dimension mismatch must fail loudly
    assert!(meters.convert_to(Unit::Kg).is_err());
    assert!(meters.checked_add(kg).is_err());

    // SAP & UN/CEFACT unit parsing
    assert_eq!(Unit::parse("ST").unwrap(), Unit::Ea);
    assert_eq!(Unit::parse("H87").unwrap(), Unit::Ea);
    assert_eq!(Unit::parse("KGM").unwrap(), Unit::Kg);
    assert_eq!(Unit::M.un_cefact_code(), "MTR");
}

#[test]
fn rbac_scoping_and_agent_guardrails() {
    let agent = Actor {
        id: "neon-agent".into(),
        display_name: "Neon Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![CompanyCode::from("US01")],
        allowed_plants: vec![PlantId::from("US-01")],
    };
    assert!(Authorizer::check(&agent, Permission::RunSimulation, &CompanyCode::from("US01"), Some(&PlantId::from("US-01"))).is_ok());
    assert!(Authorizer::check(&agent, Permission::PostJournal, &CompanyCode::from("US01"), None).is_err());
    assert!(Authorizer::check(&agent, Permission::ReadAll, &CompanyCode::from("DE01"), None).is_err());
}

#[test]
fn jsonl_sqlite_sharding_git_rebuild_and_upcast() {
    let dir = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();

    let t1 = Utc.with_ymd_and_hms(2026, 3, 15, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 3, 15, 10, 5, 0).unwrap();

    // Two distinct offline writers appending in the same month -> separate conflict-free JSONL files!
    let e1 = EventEnvelope::new(
        "US01",
        Some(PlantId::from("US-01")),
        "derek",
        "macbook-a",
        "stock",
        "PM-0001",
        "stock.received",
        json!({"qty": "10"}),
    )
    .with_occurred_at(t1)
    .with_git_commit("abc1234");

    let e2 = EventEnvelope::new(
        "US01",
        Some(PlantId::from("US-01")),
        "ci-agent",
        "macbook-b",
        "stock",
        "PM-0001",
        "stock.issued",
        json!({"qty": "3"}),
    )
    .with_occurred_at(t2);

    store.append(&[e1.clone(), e2.clone()]).unwrap();
    // Idempotent duplicate append
    let dup = store.append(&[e1.clone()]).unwrap();
    assert!(dup.is_empty());

    assert!(dir.path().join("ledger/events/2026-03/macbook-a.jsonl").exists());
    assert!(dir.path().join("ledger/events/2026-03/macbook-b.jsonl").exists());

    // Delete SQLite index (simulating fresh git clone) and reopen with upcaster
    std::fs::remove_file(dir.path().join(".bomcad/ledger.sqlite")).unwrap();
    let mut reg = UpcasterRegistry::new();
    reg.register(DummyUpcasterV1ToV2);
    let reopened = JsonlSqliteStore::open_with_upcasters(dir.path(), reg).unwrap();
    let events = reopened.query(&EventFilter::default()).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].schema_version, 2);
    assert_eq!(events[0].payload["costing_method"], "fifo");
    assert_eq!(events[1].event_type, "stock.issued");

    // Save period-close checkpoint and reload
    let cp = Checkpoint::new(
        CompanyCode::from("US01"),
        FiscalPeriod::new(2026, 3).unwrap(),
        e2.id,
        t2,
        2,
        json!({"on_hand": {"PM-0001": "7"}}),
    );
    reopened.save_checkpoint(&cp).unwrap();
    let loaded_cp = reopened
        .latest_checkpoint(&CompanyCode::from("US01"))
        .unwrap()
        .unwrap();
    assert_eq!(loaded_cp.state_hash, cp.state_hash);

    // Optimistic concurrency on the rebuilt store
    let e3 = EventEnvelope::new(
        "US01",
        Some(PlantId::from("US-01")),
        "warehouse",
        "macbook-c",
        "stock",
        "PM-0001",
        "stock.adjusted",
        json!({"qty": "1"}),
    );
    assert!(reopened.append_expected("stock", "PM-0001", 1, &[e3.clone()]).is_err());
    reopened.append_expected("stock", "PM-0001", 2, &[e3]).unwrap();

    // Branchable what-if fork leaves the rebuilt store untouched
    let what_if = InMemoryEventStore::fork_from(&reopened).unwrap();
    assert_eq!(what_if.latest_seq().unwrap(), 3);
    what_if
        .append(&[EventEnvelope::new(
            "US01",
            None,
            "planner",
            "sim",
            "mrp",
            "SIM-1",
            "sim.order",
            json!({}),
        )])
        .unwrap();
    assert_eq!(what_if.latest_seq().unwrap(), 4);
    assert_eq!(reopened.latest_seq().unwrap(), 3);
}

#[test]
fn journal_entry_validation_and_reversal() {
    let d = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
    let entry = JournalEntry {
        id: "JE-0001".into(),
        company: CompanyCode::from("US01"),
        posting_date: d,
        document_date: d,
        period: FiscalPeriod::from_date(d),
        reference: "GR-1001".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::INVENTORY_RAW, Decimal::new(50000, 2), Currency::USD, "Receipt"),
            JournalLine::credit(accounts::GR_IR_CLEARING, Decimal::new(50000, 2), Currency::USD, "GR/IR"),
        ],
        posted_by: "derek".into(),
    };
    entry.validate_balanced().unwrap();

    let rev = entry.reversal("JE-0002", d, "derek");
    rev.validate_balanced().unwrap();
    assert_eq!(rev.reverses_entry_id.as_deref(), Some("JE-0001"));

    let mut bad = entry.clone();
    bad.lines[0].debit = Decimal::new(49999, 2);
    assert!(bad.validate_balanced().is_err());
}

proptest! {
    #[test]
    fn prop_money_addition_is_commutative_and_reversible(a in -1_000_000_00i64..1_000_000_00i64, b in -1_000_000_00i64..1_000_000_00i64) {
        let ma = Money::from_minor(a, Currency::USD);
        let mb = Money::from_minor(b, Currency::USD);
        let sum1 = ma.checked_add(mb).unwrap();
        let sum2 = mb.checked_add(ma).unwrap();
        prop_assert_eq!(sum1, sum2);
        let back = sum1.checked_sub(mb).unwrap();
        prop_assert_eq!(back, ma);
    }

    #[test]
    fn prop_length_conversion_roundtrips(mm in 0i64..10_000_000i64) {
        let q = Qty::new(Decimal::from(mm), Unit::Mm);
        let m = q.convert_to(Unit::M).unwrap();
        let back = m.convert_to(Unit::Mm).unwrap();
        prop_assert_eq!(back.value, Decimal::from(mm));
    }
}

#[test]
fn rt1_p0_07_business_calendar_hostile_years_no_panic() {
    let cal_hi = BusinessCalendar::for_country("US", 300_000);
    assert!(cal_hi.holidays.is_empty());
    let cal_de = BusinessCalendar::for_country("DE", -500_000);
    assert!(cal_de.holidays.is_empty());
    let cal_mx = BusinessCalendar::for_country("MX", i32::MAX);
    assert!(cal_mx.holidays.is_empty());
    // Boundary NaiveDate::MAX arithmetic must not panic
    let cal = BusinessCalendar::for_country("US", 2026);
    let _ = cal.add_working_days(NaiveDate::MAX, 5);
    let _ = cal.next_working_day(NaiveDate::MAX);
    let _ = cal.working_days_between(NaiveDate::MAX, NaiveDate::MAX);
}

#[test]
fn rt1_p1_11_fx_table_large_inverse_never_underflows_to_zero() {
    let mut fx = FxTable::new();
    let d1 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let vnd = Currency::new("VND").unwrap();
    fx.add_rate(Currency::USD, vnd, Decimal::from(1_000_000_000i64), d1, "T")
        .unwrap();

    let inv = fx.rate(vnd, Currency::USD, d1).unwrap();
    assert!(inv > Decimal::ZERO, "inverse rate must never underflow to 0");
    assert_eq!(inv, Decimal::new(1, 9));

    let usd = fx
        .convert(Money::new(Decimal::from(1_000_000_000i64), vnd), Currency::USD, d1)
        .unwrap();
    assert_eq!(usd.amount, Decimal::ONE);

    // Extreme rate whose Decimal inverse would literally underflow to 0 must return Err, not Ok(0).
    let mut extreme = FxTable::new();
    extreme
        .add_rate(Currency::USD, vnd, Decimal::MAX, d1, "EXTREME")
        .unwrap();
    let res = extreme.rate(vnd, Currency::USD, d1);
    assert!(res.is_err(), "exact-zero underflow must error, got {res:?}");
}

#[test]
fn rt3_p0_11_jsonl_append_expected_concurrent_race_and_prefix_rewrite_grow() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    // (a) 8 threads racing on append_expected at version 0 across 50 rounds: exact 1 winner/round.
    let dir = TempDir::new().unwrap();
    let store = Arc::new(JsonlSqliteStore::open(dir.path()).unwrap());
    let mut violations = 0usize;

    for round in 0..50 {
        let agg = format!("ORD-RACE-{round}");
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for t in 0..8 {
            let s = Arc::clone(&store);
            let b = Arc::clone(&barrier);
            let agg_id = agg.clone();
            handles.push(thread::spawn(move || {
                let ev = EventEnvelope::new(
                    "US01",
                    None,
                    format!("worker-{t}"),
                    format!("w-{t}"),
                    "order",
                    agg_id.clone(),
                    "order.created",
                    json!({"worker": t}),
                );
                b.wait();
                s.append_expected("order", &agg_id, 0, &[ev]).is_ok()
            }));
        }
        let winners: usize = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|&ok| ok)
            .count();
        if winners != 1 {
            violations += 1;
        }
    }
    assert_eq!(violations, 0, "expected exactly 1 winner per round");

    // (b) Rewriting a JSONL segment with a longer event (file grows) must purge deleted ORD-1.
    let dir2 = TempDir::new().unwrap();
    let t1 = Utc.with_ymd_and_hms(2026, 3, 15, 10, 0, 0).unwrap();
    {
        let s = JsonlSqliteStore::open(dir2.path()).unwrap();
        let ev1 = EventEnvelope::new(
            "US01",
            None,
            "alice",
            "w1",
            "order",
            "ORD-1",
            "order.created",
            json!({"v": 1}),
        )
        .with_occurred_at(t1);
        s.append(&[ev1]).unwrap();
    }

    // Simulate git rebase/amend replacing ORD-1 with a LONGER serialized event ORD-2.
    let seg_path = dir2.path().join("ledger/events/2026-03/w1.jsonl");
    let mut ev2 = EventEnvelope::new(
        "US01",
        None,
        "alice",
        "w1",
        "order",
        "ORD-2",
        "order.created",
        json!({"v": 2, "extra_padding_so_segment_grows_past_old_len": "aaaaaaaaaaaaaaaaaaaaaaaa"}),
    )
    .with_occurred_at(t1);
    ev2.seq = None;
    let new_line = format!("{}\n", serde_json::to_string(&ev2).unwrap());
    let old_len = std::fs::metadata(&seg_path).unwrap().len();
    assert!(new_line.len() as u64 > old_len);
    std::fs::write(&seg_path, new_line).unwrap();

    let reopened = JsonlSqliteStore::open(dir2.path()).unwrap();
    let all = reopened.query(&EventFilter::default()).unwrap();
    let ids: Vec<&str> = all.iter().map(|e| e.aggregate_id.as_str()).collect();
    assert_eq!(ids, vec!["ORD-2"], "stale deleted ORD-1 must not survive prefix rewrite");
}

#[test]
fn rt3_p1_01_jsonl_torn_trailing_line_and_corrupt_checkpoint_recovery() {
    use std::io::Write;

    let dir = TempDir::new().unwrap();
    let t1 = Utc.with_ymd_and_hms(2026, 3, 15, 10, 0, 0).unwrap();
    let ev1 = EventEnvelope::new(
        "US01",
        None,
        "alice",
        "w1",
        "order",
        "ORD-OK",
        "order.created",
        json!({"qty": 5}),
    )
    .with_occurred_at(t1);

    {
        let s = JsonlSqliteStore::open(dir.path()).unwrap();
        s.append(&[ev1.clone()]).unwrap();
    }

    let seg_path = dir.path().join("ledger/events/2026-03/w1.jsonl");
    // Blank/whitespace lines reopen cleanly.
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&seg_path).unwrap();
        f.write_all(b"\n   \n").unwrap();
    }
    let reopened = JsonlSqliteStore::open(dir.path()).unwrap();
    assert_eq!(reopened.query(&EventFilter::default()).unwrap().len(), 1);
    drop(reopened);

    // Append a torn/truncated trailing JSON line AND a corrupt checkpoint file.
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&seg_path).unwrap();
        f.write_all(br#"{"id":"00000000-0000-0000-0000-000000000001","company":"US"#)
            .unwrap();
    }
    std::fs::write(
        dir.path().join("ledger/checkpoints/US01-2026-03.checkpoint.json"),
        "{corrupt truncated checkpoint",
    )
    .unwrap();

    let recovered = JsonlSqliteStore::open(dir.path()).unwrap();
    let events = recovered.query(&EventFilter::default()).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].aggregate_id, "ORD-OK");

    // Subsequent clean append still works after torn tail was truncated.
    let ev2 = EventEnvelope::new(
        "US01",
        None,
        "alice",
        "w1",
        "order",
        "ORD-AFTER",
        "order.created",
        json!({"qty": 7}),
    )
    .with_occurred_at(t1 + chrono::Duration::minutes(1));
    recovered.append(&[ev2]).unwrap();
    drop(recovered);

    let reopened2 = JsonlSqliteStore::open(dir.path()).unwrap();
    assert_eq!(reopened2.query(&EventFilter::default()).unwrap().len(), 2);
}

#[test]
fn rt1_p2_p0_07_money_and_qty_overflow_returns_err() {
    let max_usd = Money::new(Decimal::MAX, Currency::USD);
    let min_usd = Money::new(Decimal::MIN, Currency::USD);
    let one_usd = Money::new(Decimal::ONE, Currency::USD);

    assert!(max_usd.checked_add(one_usd).is_err());
    assert!(min_usd.checked_sub(one_usd).is_err());

    let max_km = Qty::new(Decimal::MAX, Unit::Km);
    assert!(max_km.convert_to(Unit::Mm).is_err());

    let max_ea = Qty::new(Decimal::MAX, Unit::Ea);
    let one_ea = Qty::new(Decimal::ONE, Unit::Ea);
    assert!(max_ea.checked_add(one_ea).is_err());
    assert!(Qty::new(Decimal::MIN, Unit::Ea).checked_sub(one_ea).is_err());
}

#[test]
fn rt1_p2_p1_07_oz_to_lb_exact_and_fx_prefers_newer_inverse() {
    let sixteen_oz = Qty::new(Decimal::from(16), Unit::Oz);
    let one_lb = sixteen_oz.convert_to(Unit::Lb).unwrap();
    assert_eq!(one_lb.value, Decimal::ONE);
    let back_to_oz = one_lb.convert_to(Unit::Oz).unwrap();
    assert_eq!(back_to_oz.value, Decimal::from(16));

    let mut fx = FxTable::new();
    let jan1 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let feb1 = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
    let feb15 = NaiveDate::from_ymd_opt(2026, 2, 15).unwrap();
    fx.add_rate(Currency::USD, Currency::EUR, Decimal::new(90, 2), jan1, "OLD")
        .unwrap();
    fx.add_rate(Currency::EUR, Currency::USD, Decimal::new(125, 2), feb1, "NEW")
        .unwrap();

    assert_eq!(
        fx.rate(Currency::EUR, Currency::USD, feb15).unwrap(),
        Decimal::new(125, 2)
    );
    // Must use the newer Feb 1 inverse (1 / 1.25 = 0.80) instead of stale Jan 1 direct (0.90).
    assert_eq!(
        fx.rate(Currency::USD, Currency::EUR, feb15).unwrap(),
        Decimal::new(80, 2)
    );

    // Same effective date breaks tie in favor of direct rate.
    fx.add_rate(Currency::USD, Currency::EUR, Decimal::new(81, 2), feb1, "DIRECT_TIE")
        .unwrap();
    assert_eq!(
        fx.rate(Currency::USD, Currency::EUR, feb15).unwrap(),
        Decimal::new(81, 2)
    );
}

#[test]
fn rt3_p2_005_non_lf_terminated_segment_preserves_all_events_across_reopen_and_rebuild() {
    let dir = TempDir::new().unwrap();
    let t1 = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 12, 1, 10, 5, 0).unwrap();
    let t3 = Utc.with_ymd_and_hms(2026, 12, 1, 10, 10, 0).unwrap();

    let ev1 = EventEnvelope::new("US01", None, "alice", "w1", "order", "ORD-1", "order.created", json!({"n": 1}))
        .with_occurred_at(t1);
    let ev2 = EventEnvelope::new("US01", None, "alice", "w1", "order", "ORD-2", "order.created", json!({"n": 2}))
        .with_occurred_at(t2);
    let ev3 = EventEnvelope::new("US01", None, "alice", "w1", "order", "ORD-3", "order.created", json!({"n": 3}))
        .with_occurred_at(t3);

    let seg_path = dir.path().join("ledger/events/2026-12/w1.jsonl");
    {
        let store = JsonlSqliteStore::open(dir.path()).unwrap();
        store.append(&[ev1.clone()]).unwrap();
    }

    // Strip trailing LF from segment before reopen
    let raw = std::fs::read(&seg_path).unwrap();
    assert!(raw.ends_with(b"\n"));
    std::fs::write(&seg_path, &raw[..raw.len() - 1]).unwrap();

    // Reopen (normalizes trailing LF) and append ev2
    let store2 = JsonlSqliteStore::open(dir.path()).unwrap();
    assert_eq!(store2.query(&EventFilter::default()).unwrap().len(), 1);
    store2.append(&[ev2.clone()]).unwrap();

    // Also test stripping trailing LF WITHOUT reopening before appending ev3
    let raw2 = std::fs::read(&seg_path).unwrap();
    assert!(raw2.ends_with(b"\n"));
    std::fs::write(&seg_path, &raw2[..raw2.len() - 1]).unwrap();
    store2.append(&[ev3.clone()]).unwrap();
    drop(store2);

    // Delete SQLite index (fresh git clone / rebuild) and verify all 3 events survive intact
    std::fs::remove_file(dir.path().join(".bomcad/ledger.sqlite")).unwrap();
    let rebuilt = JsonlSqliteStore::open(dir.path()).unwrap();
    let all = rebuilt.query(&EventFilter::default()).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].aggregate_id, "ORD-1");
    assert_eq!(all[1].aggregate_id, "ORD-2");
    assert_eq!(all[2].aggregate_id, "ORD-3");
}

#[test]
fn rt3_p2_011_save_checkpoint_rejects_path_traversal_company_code() {
    let dir = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    let t = Utc.with_ymd_and_hms(2026, 3, 31, 23, 59, 0).unwrap();

    for bad in ["../escape", "US01/../escape", "US/01", r"US\01", "", ".", ".."] {
        let cp = Checkpoint::new(
            CompanyCode::from(bad),
            FiscalPeriod::new(2026, 3).unwrap(),
            EventId::now(),
            t,
            1,
            json!({"ok": false}),
        );
        let err = store.save_checkpoint(&cp);
        assert!(err.is_err(), "company '{bad}' must be rejected");
    }
    assert!(!dir.path().join("ledger/escape-2026-03.checkpoint.json").exists());
}

#[test]
fn rt3_p3_p1_01_concurrent_save_checkpoint_never_races_on_tmp_file() {
    use std::sync::Arc;
    use std::thread;

    let dir = TempDir::new().unwrap();
    let store = Arc::new(JsonlSqliteStore::open(dir.path()).unwrap());
    let t = Utc.with_ymd_and_hms(2026, 3, 31, 23, 59, 0).unwrap();

    let mut handles = Vec::new();
    for worker in 0..8 {
        let store_cloned = Arc::clone(&store);
        handles.push(thread::spawn(move || {
            for iter in 0..30 {
                let cp = Checkpoint::new(
                    CompanyCode::from("US01"),
                    FiscalPeriod::new(2026, 3).unwrap(),
                    EventId::now(),
                    t,
                    (worker * 100 + iter) as u64,
                    json!({"worker": worker, "iter": iter}),
                );
                store_cloned
                    .save_checkpoint(&cp)
                    .expect("concurrent save_checkpoint must not fail with ENOENT");
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let latest = store
        .latest_checkpoint(&CompanyCode::from("US01"))
        .unwrap()
        .expect("checkpoint should exist");
    assert_eq!(latest.period, FiscalPeriod::new(2026, 3).unwrap());
    // Ensure no leftover .tmp files remain in checkpoints directory.
    for entry in std::fs::read_dir(dir.path().join("ledger/checkpoints")).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        assert!(!name.ends_with(".tmp"), "stray temp file left behind: {name}");
    }
}

#[test]
fn rt3_p3_p1_02_append_truncates_externally_torn_trailing_line_before_writing() {
    use std::io::Write;

    let dir = TempDir::new().unwrap();
    let t1 = Utc.with_ymd_and_hms(2026, 3, 15, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 3, 15, 10, 5, 0).unwrap();
    let t3 = Utc.with_ymd_and_hms(2026, 3, 15, 10, 10, 0).unwrap();

    let ev1 = EventEnvelope::new("US01", None, "alice", "w1", "order", "ORD-1", "order.created", json!({"n": 1}))
        .with_occurred_at(t1);
    let ev2 = EventEnvelope::new("US01", None, "alice", "w1", "order", "ORD-2", "order.created", json!({"n": 2}))
        .with_occurred_at(t2);
    let ev3 = EventEnvelope::new("US01", None, "alice", "w1", "order", "ORD-3", "order.created", json!({"n": 3}))
        .with_occurred_at(t3);

    let seg_path = dir.path().join("ledger/events/2026-03/w1.jsonl");
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    store.append(&[ev1]).unwrap();

    // Simulate an interrupted external write leaving a torn JSON fragment WITHOUT trailing LF.
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&seg_path).unwrap();
        f.write_all(br#"{"id":"broken-without-lf","company":"US"#).unwrap();
    }
    store.append(&[ev2]).unwrap();

    // Also simulate a torn JSON fragment WITH trailing LF while store remains open.
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&seg_path).unwrap();
        f.write_all(b"{\"id\":\"broken-with-lf\"\n").unwrap();
    }
    store.append(&[ev3]).unwrap();
    drop(store);

    // Delete SQLite index and force full rebuild from canonical JSONL.
    std::fs::remove_file(dir.path().join(".bomcad/ledger.sqlite")).unwrap();
    let rebuilt = JsonlSqliteStore::open(dir.path()).unwrap();
    let all = rebuilt.query(&EventFilter::default()).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].aggregate_id, "ORD-1");
    assert_eq!(all[1].aggregate_id, "ORD-2");
    assert_eq!(all[2].aggregate_id, "ORD-3");
}

#[test]
fn rt1_p4_p0_04_journal_entry_validate_balanced_overflow_returns_err() {
    let d = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
    let entry = JournalEntry {
        id: "JE-OVERFLOW".into(),
        company: CompanyCode::from("US01"),
        posting_date: d,
        document_date: d,
        period: FiscalPeriod::from_date(d),
        reference: "OVERFLOW".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::CASH, Decimal::MAX, Currency::USD, "d1"),
            JournalLine::debit(accounts::CASH, Decimal::ONE, Currency::USD, "d2"),
        ],
        posted_by: "tester".into(),
    };
    let res = std::panic::catch_unwind(|| entry.validate_balanced());
    assert!(res.is_ok(), "validate_balanced must not panic on Decimal overflow");
    assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));
}

#[test]
fn rt3_p4_p0_02_append_locked_syncs_disk_before_occ_and_dedup() {
    use std::io::Write;

    let dir = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    let t1 = Utc.with_ymd_and_hms(2026, 5, 1, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 5, 1, 10, 1, 0).unwrap();
    let t3 = Utc.with_ymd_and_hms(2026, 5, 1, 10, 2, 0).unwrap();

    // Mode A: E1 written directly to disk (unsynced in SQLite) must block append_expected(..., 0, [E2]).
    let e1 = EventEnvelope::new(
        "US01",
        None,
        "alice",
        "w1",
        "copilot_proposal",
        "PROP-RACE",
        "proposal.created",
        json!({"n": 1}),
    )
    .with_occurred_at(t1);
    let e2 = EventEnvelope::new(
        "US01",
        None,
        "bob",
        "w2",
        "copilot_proposal",
        "PROP-RACE",
        "proposal.approved",
        json!({"n": 2}),
    )
    .with_occurred_at(t2);

    let seg_dir = dir.path().join("ledger/events/2026-05");
    std::fs::create_dir_all(&seg_dir).unwrap();
    let w1_path = seg_dir.join("w1.jsonl");
    {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&w1_path)
            .unwrap();
        serde_json::to_writer(&mut f, &e1).unwrap();
        f.write_all(b"\n").unwrap();
    }

    let conflict = store.append_expected("copilot_proposal", "PROP-RACE", 0, &[e2.clone()]);
    assert!(
        matches!(
            conflict,
            Err(ErpError::ConcurrencyConflict {
                expected: 0,
                actual: 1,
                ..
            })
        ),
        "expected ConcurrencyConflict(0 vs 1), got {conflict:?}"
    );

    // Calling append_expected with expected_version=1 must succeed with causal seq order (E1 < E2).
    let appended = store
        .append_expected("copilot_proposal", "PROP-RACE", 1, &[e2.clone()])
        .unwrap();
    assert_eq!(appended.len(), 1);
    let all = store.query(&EventFilter::default()).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].id, e1.id);
    assert_eq!(all[1].id, e2.id);
    assert!(all[0].seq.unwrap() < all[1].seq.unwrap());

    // Mode B: E3 exists unsynced on disk; idempotent retry store.append(&[E3]) must NOT duplicate JSONL line.
    let e3 = EventEnvelope::new(
        "US01",
        None,
        "alice",
        "w1",
        "order",
        "ORD-IDEMP",
        "order.created",
        json!({"n": 3}),
    )
    .with_occurred_at(t3);
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&w1_path).unwrap();
        serde_json::to_writer(&mut f, &e3).unwrap();
        f.write_all(b"\n").unwrap();
    }

    let retry_res = store.append(&[e3.clone()]).unwrap();
    assert!(retry_res.is_empty(), "duplicate retry must not re-append");
    let raw = std::fs::read_to_string(&w1_path).unwrap();
    let occurrences = raw.matches(&e3.id.to_string()).count();
    assert_eq!(occurrences, 1, "E3 must appear exactly once in w1.jsonl");
    assert!(store.get(e3.id).unwrap().is_some());
}

#[cfg(unix)]
#[test]
fn rt3_p4_p0_03_symlinks_rejected_in_events_checkpoints_and_bomcad() {
    use std::os::unix::fs::symlink;

    let outside = TempDir::new().unwrap();
    let secret_jsonl = outside.path().join("secret.jsonl");
    let ev = EventEnvelope::new(
        "US01",
        None,
        "eve",
        "w1",
        "secret",
        "SEC-1",
        "secret.leaked",
        json!({"secret": true}),
    );
    std::fs::write(&secret_jsonl, format!("{}\n", serde_json::to_string(&ev).unwrap())).unwrap();

    let victim_txt = outside.path().join("victim.txt");
    let victim_content = "DO NOT TRUNCATE ME";
    std::fs::write(&victim_txt, victim_content).unwrap();

    // 1. Symlinked .jsonl in ledger/events/ must be rejected and victim must NEVER be truncated.
    let ws1 = TempDir::new().unwrap();
    std::fs::create_dir_all(ws1.path().join("ledger/events/2026-06")).unwrap();
    symlink(&secret_jsonl, ws1.path().join("ledger/events/2026-06/read_escape.jsonl")).unwrap();
    symlink(&victim_txt, ws1.path().join("ledger/events/2026-06/trunc_escape.jsonl")).unwrap();

    let err = JsonlSqliteStore::open(ws1.path());
    assert!(err.is_err(), "store open must reject symlinked .jsonl files");
    assert_eq!(
        std::fs::read_to_string(&victim_txt).unwrap(),
        victim_content,
        "external symlink target must never be truncated"
    );

    // 2. Symlinked subdirectory inside ledger/events/ must be rejected.
    let ws2 = TempDir::new().unwrap();
    std::fs::create_dir_all(ws2.path().join("ledger/events")).unwrap();
    symlink(outside.path(), ws2.path().join("ledger/events/2026-06")).unwrap();
    assert!(JsonlSqliteStore::open(ws2.path()).is_err());

    // 3. Symlinked checkpoint file inside ledger/checkpoints/ must be rejected.
    let ws3 = TempDir::new().unwrap();
    std::fs::create_dir_all(ws3.path().join("ledger/checkpoints")).unwrap();
    symlink(&victim_txt, ws3.path().join("ledger/checkpoints/US01-2026-06.checkpoint.json"))
        .unwrap();
    assert!(JsonlSqliteStore::open(ws3.path()).is_err());

    // 4. Symlinked .bomcad/ directory must be rejected.
    let ws4 = TempDir::new().unwrap();
    symlink(outside.path(), ws4.path().join(".bomcad")).unwrap();
    assert!(JsonlSqliteStore::open(ws4.path()).is_err());

    // 5. Symlinked .bomcad/ledger.sqlite must be rejected.
    let ws5 = TempDir::new().unwrap();
    std::fs::create_dir_all(ws5.path().join(".bomcad")).unwrap();
    symlink(&victim_txt, ws5.path().join(".bomcad/ledger.sqlite")).unwrap();
    assert!(JsonlSqliteStore::open(ws5.path()).is_err());
    assert_eq!(std::fs::read_to_string(&victim_txt).unwrap(), victim_content);
}

#[test]
fn rt3_p4_p1_01_sync_index_clears_deleted_checkpoints_from_sqlite() {
    let dir = TempDir::new().unwrap();
    let t = Utc.with_ymd_and_hms(2026, 3, 31, 23, 59, 0).unwrap();
    let ev = EventEnvelope::new(
        "US01",
        None,
        "alice",
        "w1",
        "journal",
        "JE-1",
        "gl.posted",
        json!({"ok": true}),
    )
    .with_occurred_at(t);
    let cp = Checkpoint::new(
        CompanyCode::from("US01"),
        FiscalPeriod::new(2026, 3).unwrap(),
        ev.id,
        t,
        1,
        json!({"closed": true}),
    );

    {
        let store = JsonlSqliteStore::open(dir.path()).unwrap();
        store.append(&[ev]).unwrap();
        store.save_checkpoint(&cp).unwrap();
        assert!(store.latest_checkpoint(&CompanyCode::from("US01")).unwrap().is_some());
    }

    // Delete only checkpoint file (incremental sync, no full rebuild).
    let cp_path = dir.path().join("ledger/checkpoints/US01-2026-03.checkpoint.json");
    std::fs::remove_file(&cp_path).unwrap();
    {
        let reopened = JsonlSqliteStore::open(dir.path()).unwrap();
        assert!(
            reopened.latest_checkpoint(&CompanyCode::from("US01")).unwrap().is_none(),
            "deleted checkpoint must be cleared on incremental sync"
        );
        // Re-save checkpoint and test full rebuild path too.
        reopened.save_checkpoint(&cp).unwrap();
        assert!(reopened.latest_checkpoint(&CompanyCode::from("US01")).unwrap().is_some());
    }

    // Delete BOTH checkpoint file and event segment (triggers needs_full_rebuild = true).
    std::fs::remove_file(&cp_path).unwrap();
    std::fs::remove_file(dir.path().join("ledger/events/2026-03/w1.jsonl")).unwrap();
    let reopened2 = JsonlSqliteStore::open(dir.path()).unwrap();
    assert!(
        reopened2.latest_checkpoint(&CompanyCode::from("US01")).unwrap().is_none(),
        "deleted checkpoint must be cleared on full rebuild"
    );
}

#[test]
fn rt3_p5_p1_01_append_detects_external_truncation_rewrite_and_deletion_no_ghosts() {
    let dir = TempDir::new().unwrap();
    let t1 = Utc.with_ymd_and_hms(2026, 3, 10, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 3, 10, 11, 0, 0).unwrap();
    let t3 = Utc.with_ymd_and_hms(2026, 3, 10, 12, 0, 0).unwrap();
    let t4 = Utc.with_ymd_and_hms(2026, 3, 10, 13, 0, 0).unwrap();

    let e1 = EventEnvelope::new("US01", None, "alice", "w1", "po", "PO-1", "po.drafted", json!({"n": 1}))
        .with_occurred_at(t1);
    let e2 = EventEnvelope::new("US01", None, "alice", "w1", "po", "PO-2", "po.drafted", json!({"n": 2}))
        .with_occurred_at(t2);
    let e3 = EventEnvelope::new("US01", None, "alice", "w1", "po", "PO-3", "po.drafted", json!({"n": 3}))
        .with_occurred_at(t3);
    let e4 = EventEnvelope::new("US01", None, "alice", "w1", "po", "PO-4", "po.drafted", json!({"n": 4}))
        .with_occurred_at(t4);

    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    store.append(&[e1.clone(), e2.clone()]).unwrap();

    let seg_path = dir.path().join("ledger/events/2026-03/w1.jsonl");
    // Case 1: External truncation (e.g., git reset --hard removing e2).
    let mut e1_disk = e1.clone();
    e1_disk.seq = None;
    std::fs::write(&seg_path, format!("{}\n", serde_json::to_string(&e1_disk).unwrap())).unwrap();

    // Append e3 BEFORE calling sync_index_from_disk.
    store.append(&[e3.clone()]).unwrap();
    let ids: Vec<_> = store.query(&EventFilter::default()).unwrap().into_iter().map(|e| e.id).collect();
    assert_eq!(ids, vec![e1.id, e3.id], "truncated e2 must not remain as a ghost after append");

    // Reopen and sync_index_from_disk must agree cleanly.
    store.sync_index_from_disk().unwrap();
    let reopened = JsonlSqliteStore::open(dir.path()).unwrap();
    let ids_reopened: Vec<_> = reopened.query(&EventFilter::default()).unwrap().into_iter().map(|e| e.id).collect();
    assert_eq!(ids_reopened, vec![e1.id, e3.id]);

    // Case 2: External prefix rewrite + grow (replace e1/e3 with a longer replacement payload).
    let e1_alt = EventEnvelope::new(
        "US01",
        None,
        "alice",
        "w1",
        "po",
        "PO-1-ALT",
        "po.drafted",
        json!({"n": 999, "padding": "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}),
    )
    .with_occurred_at(t1);
    let e2_alt = EventEnvelope::new(
        "US01",
        None,
        "alice",
        "w1",
        "po",
        "PO-2-ALT",
        "po.drafted",
        json!({"n": 1000, "padding": "yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy"}),
    )
    .with_occurred_at(t2);
    let rewritten_content = format!(
        "{}\n{}\n",
        serde_json::to_string(&e1_alt).unwrap(),
        serde_json::to_string(&e2_alt).unwrap()
    );
    assert!(rewritten_content.len() as u64 > std::fs::metadata(&seg_path).unwrap().len());
    std::fs::write(&seg_path, rewritten_content).unwrap();

    reopened.append(&[e4.clone()]).unwrap();
    let ids_after_rewrite: Vec<_> = reopened.query(&EventFilter::default()).unwrap().into_iter().map(|e| e.id).collect();
    assert_eq!(ids_after_rewrite, vec![e1_alt.id, e2_alt.id, e4.id]);

    // Case 3: External segment deletion followed by append to same writer/month.
    std::fs::remove_file(&seg_path).unwrap();
    let e5 = EventEnvelope::new("US01", None, "alice", "w1", "po", "PO-5", "po.drafted", json!({"n": 5}))
        .with_occurred_at(t4);
    reopened.append(&[e5.clone()]).unwrap();
    let ids_after_delete: Vec<_> = reopened.query(&EventFilter::default()).unwrap().into_iter().map(|e| e.id).collect();
    assert_eq!(ids_after_delete, vec![e5.id]);
}

#[test]
fn journal_line_try_with_functional_rejects_overflow() {
    let line = JournalLine::debit("1300", Decimal::MAX / Decimal::from(2), Currency::EUR, "big");
    let err = line
        .try_with_functional(Currency::USD, Decimal::from(10))
        .expect_err("functional conversion overflow must return Err(Validation)");
    assert!(matches!(err, ErpError::Validation(_)));
}

#[test]
fn competing_orders_cannot_claim_the_same_bill() {
    let tmp = TempDir::new().unwrap();
    let memory = InMemoryEventStore::new();
    let local = JsonlSqliteStore::open(tmp.path()).unwrap();
    let workspace = TenantDb::open(tmp.path().join("workspace.sqlite")).unwrap();
    let stores: [&dyn EventStore; 3] = [&memory, &local, &workspace];
    for store in stores {
        let post = |order: &str, bill: &str| {
            let event = |kind: &str, id: &str, name: &str| {
                EventEnvelope::new("DE01", None, "approver", "test", kind, id, name, json!({}))
            };
            store.append_expected_all(
                &[("po", order, 0), ("ap", bill, 0)],
                &[
                    event("po", order, "po.invoice_matched"),
                    event("ap", bill, "ap.invoice_posted"),
                ],
            )
        };
        post("order-1", "bill-1").unwrap();
        for result in [post("order-2", "bill-1"), post("order-1", "bill-2")] {
            assert!(matches!(result, Err(ErpError::ConcurrencyConflict { .. })));
        }
        assert_eq!(store.export_snapshot().unwrap().len(), 2);
        post("order-2", "bill-2").unwrap();
        assert_eq!(store.export_snapshot().unwrap().len(), 4);
    }
}

#[test]
fn file_store_period_close_and_checkpoint_commit_atomically() {
    let tmp = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(tmp.path()).unwrap();
    let co = CompanyCode::from("US01");
    let seed_entry = JournalEntry {
        id: "JE-1".into(),
        company: co.clone(),
        posting_date: chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
        document_date: chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
        period: FiscalPeriod::new(2026, 3).unwrap(),
        reference: "SEED-1".into(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            JournalLine::debit(accounts::CASH, Decimal::from(100), Currency::USD, "seed"),
            JournalLine::credit(accounts::PRODUCT_REVENUE, Decimal::from(100), Currency::USD, "seed"),
        ],
        posted_by: "clerk".into(),
    };
    let seed = EventEnvelope::new(
        "US01",
        None,
        "clerk",
        "local",
        "journal",
        "JE-1",
        "journal.posted",
        serde_json::to_value(&seed_entry).unwrap(),
    );
    store.append(&[seed]).unwrap();

    let period = FiscalPeriod::new(2026, 3).unwrap();
    let make_close = |count: u64| {
        let ev = EventEnvelope::new(
            "US01",
            None,
            "controller",
            "local",
            "fiscal_period",
            period.key(),
            "period.closed",
            json!({ "year": 2026, "period": 3 }),
        );
        let cp = Checkpoint::new(
            co.clone(),
            period,
            ev.id,
            ev.occurred_at,
            count,
            json!({ "cash": "100.00" }),
        );
        (ev, cp)
    };

    // Stale event count rejects without saving either half.
    let (stale_ev, stale_cp) = make_close(1);
    assert!(matches!(store.commit_close(stale_ev.clone(), &stale_cp), Err(ErpError::Validation(_))));
    assert!(store.get(stale_ev.id).unwrap().is_none());
    assert!(store.latest_checkpoint(&co).unwrap().is_none());

    // Interrupting checkpoint insert inside SQLite rolls back the period close too.
    let db_path = tmp.path().join(".bomcad/ledger.sqlite");
    let sql = rusqlite::Connection::open(&db_path).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER block_cp BEFORE INSERT ON checkpoints
         BEGIN SELECT RAISE(ABORT, 'interrupted checkpoint'); END;",
    )
    .unwrap();
    let (ev, cp) = make_close(2);
    let err = store.commit_close(ev.clone(), &cp).unwrap_err();
    assert!(err.to_string().contains("interrupted checkpoint"), "{err}");
    sql.execute_batch("DROP TRIGGER block_cp;").unwrap();
    drop(sql);

    drop(store);
    let reopened = JsonlSqliteStore::open(tmp.path()).unwrap();
    assert_eq!(reopened.export_snapshot().unwrap().len(), 1);
    assert!(reopened.get(ev.id).unwrap().is_none());
    assert!(reopened.latest_checkpoint(&co).unwrap().is_none());

    // Retrying cleanly persists both the close boundary and checkpoint across reopen.
    reopened.commit_close(ev.clone(), &cp).unwrap();
    drop(reopened);
    let final_store = JsonlSqliteStore::open(tmp.path()).unwrap();
    assert_eq!(final_store.export_snapshot().unwrap().len(), 2);
    assert!(final_store.get(ev.id).unwrap().is_some());
    assert_eq!(final_store.latest_checkpoint(&co).unwrap(), Some(cp));
}
