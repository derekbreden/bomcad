use chrono::{NaiveDate, TimeZone, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use serde_json::json;
use tempfile::TempDir;

use bomcad_erp_core::*;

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
fn jsonl_sqlite_sharding_git_rebuild_upcast_and_graduation() {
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

    // One-way solo -> server graduation
    let server_db = dir.path().join("server.sqlite");
    let server = SqliteWalServerStore::open(&server_db).unwrap();
    let migrated = server.graduate_from_jsonl(&reopened).unwrap();
    assert_eq!(migrated, 2);

    // Optimistic concurrency on server store
    let e3 = EventEnvelope::new(
        "US01",
        Some(PlantId::from("US-01")),
        "warehouse",
        "server-1",
        "stock",
        "PM-0001",
        "stock.adjusted",
        json!({"qty": "1"}),
    );
    assert!(server.append_expected("stock", "PM-0001", 1, &[e3.clone()]).is_err());
    server.append_expected("stock", "PM-0001", 2, &[e3]).unwrap();

    // Branchable what-if fork from server snapshot leaves server untouched
    let what_if = InMemoryEventStore::fork_from(&server).unwrap();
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
    assert_eq!(server.latest_seq().unwrap(), 3);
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

#[test]
fn postgres_spec_builds_parameterized_queries() {
    assert!(PostgresEventStoreSpec::MIGRATION_V1.contains("CREATE TABLE IF NOT EXISTS erp_events"));
    let (sql, params) = PostgresEventStoreSpec::build_query_sql(&EventFilter {
        company: Some(CompanyCode::from("DE01")),
        aggregate_type: Some("journal".into()),
        limit: Some(50),
        ..Default::default()
    });
    assert!(sql.contains("company = $1"));
    assert!(sql.contains("aggregate_type = $2"));
    assert!(sql.contains("LIMIT 50"));
    assert_eq!(params, vec!["DE01", "journal"]);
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
