use bomcad_erp_core::{
    Actor, CompanyCode, Currency, EventEnvelope, EventStore, FiscalPeriod, Role, Unit, accounts,
};
use bomcad_ledger::{
    StockLedger,
    inventory_service::{LedgerCaller, stock::post_movement},
    service::opening::{OpeningStockRequest, OpeningStockRow, post_opening_stock},
};
use bomcad_master::{CompanyRecord, EntityKind, ItemKind, ItemRecord, MasterStore, PlantRecord};
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde_json::json;

fn shop(currency: Currency) -> TenantDb {
    company_file(currency, true)
}

fn company_file(currency: Currency, with_plant: bool) -> TenantDb {
    let db = TenantDb::open_in_memory().unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        let company: CompanyRecord = serde_json::from_value(json!({
            "company_code": "SHOP", "legal_name": "Town Cycles",
            "business_profile": "smb_general", "base_currency": currency,
        }))?;
        let plant: PlantRecord = serde_json::from_value(json!({
            "company": "SHOP", "plant_id": "SHOP-1", "name": "Front desk",
            "country_iso2": "US", "timezone": "America/Chicago", "calendar_code": "DEFAULT",
        }))?;
        MasterStore::create(tx, &company)?;
        if with_plant {
            MasterStore::create(tx, &plant)?;
        }
        Ok(())
    })
    .unwrap();
    db
}

fn caller(actor: &Actor) -> LedgerCaller<'_> {
    LedgerCaller {
        actor,
        is_agent: false,
    }
}

fn row(part: &str, qty: &str, cost: &str) -> OpeningStockRow {
    OpeningStockRow {
        part_id: part.into(),
        name: format!("Part {part}"),
        storage_location: "Shelf 2".into(),
        unit: "ea".into(),
        qty: qty.into(),
        unit_cost: cost.into(),
        sell_price: None,
    }
}

fn sheet(rows: Vec<OpeningStockRow>) -> OpeningStockRequest {
    OpeningStockRequest {
        company: "SHOP".into(),
        plant: "SHOP-1".into(),
        posting_date: "2026-12-01".into(),
        rows,
    }
}

fn item(db: &TenantDb, id: &str) -> Option<ItemRecord> {
    db.with_reader(|c| MasterStore::get::<ItemRecord>(c, id))
        .unwrap()
        .map(|row| row.data)
}

fn no_postings(db: &TenantDb) {
    let company = CompanyCode::new("SHOP");
    assert!(item(db, "TUBE").is_none());
    assert!(
        db.query_stock_positions(&company, None, None)
            .unwrap()
            .is_empty()
    );
    assert!(
        db.query_gl_entries(&company, None, None)
            .unwrap()
            .is_empty()
    );
    assert!(db.query_gl_balances(&company, None).unwrap().is_empty());
    let ledger = StockLedger::project(db, &company).unwrap();
    assert_eq!(ledger.positions().count(), 0);
    assert!(ledger.journal_entries().is_empty());
}

#[test]
fn a_new_company_uses_its_stock_service_plant_without_creating_a_second_site() {
    let db = company_file(Currency::USD, false);
    let actor = Actor::system_admin("clerk");
    let request = || sheet(vec![row("TUBE", "10", "1.25")]);
    assert!(post_opening_stock(&db, caller(&actor), request()).is_err());
    no_postings(&db);
    let mut first = request();
    first.plant = "SHOP-01".into();
    let result = post_opening_stock(&db, caller(&actor), first).unwrap();
    assert_eq!(result.total_value, "12.50");
    let ledger = StockLedger::project(&db, &CompanyCode::new("SHOP")).unwrap();
    assert_eq!(
        ledger.positions().next().unwrap().key.plant.as_str(),
        "SHOP-01"
    );
}

#[test]
fn purchased_items_reconcile_to_equity_and_replaying_them_adds_nothing() {
    let db = shop(Currency::USD);
    let mut user = Actor::system_admin("clerk");
    user.roles = vec![Role::WarehouseOperator, Role::Engineer];
    let opening = || {
        let mut cable = row("CABLE", "2.5", "4.123456");
        cable.sell_price = Some("8.95".into());
        cable.storage_location = "Rack".into();
        cable.unit = "m".into();
        sheet(vec![
            row("TUBE", "1", "1.005"),
            row("VALVE", "1", "1.015"),
            cable,
            row("GIFT", "4", "0"),
        ])
    };
    let result = post_opening_stock(&db, caller(&user), opening()).unwrap();
    assert_eq!(
        (
            result.items,
            result.currency.as_str(),
            result.total_value.as_str()
        ),
        (4, "USD", "12.33")
    );
    let cable = item(&db, "CABLE").unwrap();
    assert_eq!(cable.kind, ItemKind::Purchased);
    assert_eq!(cable.base_unit, Unit::M);
    assert_eq!(cable.standard_unit_cost_6dp, Decimal::new(4123456, 6));
    assert_eq!(cable.default_sell_price, Decimal::new(895, 2));
    assert_eq!(item(&db, "GIFT").unwrap().default_sell_price, Decimal::ZERO);
    let company = CompanyCode::new("SHOP");
    let ledger = StockLedger::project(&db, &company).unwrap();
    assert_eq!(ledger.positions().count(), 4);
    let cable = ledger
        .positions()
        .find(|p| p.key.part_id.as_str() == "CABLE")
        .unwrap();
    assert_eq!(cable.key.storage_location.as_str(), "Rack");
    assert_eq!(cable.on_hand, Decimal::new(25, 1));
    assert_eq!(ledger.total_stock_value(), Decimal::new(1233, 2));
    assert_eq!(
        ledger.gl_balance(accounts::INVENTORY_RAW),
        Decimal::new(1233, 2)
    );
    assert_eq!(
        ledger.gl_balance(accounts::COMMON_STOCK),
        Decimal::new(-1233, 2)
    );
    assert_eq!(ledger.reconcile().difference, Decimal::ZERO);
    assert_eq!(ledger.journal_entries().len(), 4);
    assert!(ledger.journal_entries()[2].reference.ends_with("CABLE"));
    let gl = db.query_gl_balances(&company, None).unwrap();
    assert_eq!(
        gl.iter()
            .find(|r| r.account_code == accounts::COMMON_STOCK)
            .unwrap()
            .credit_cents,
        1233
    );
    assert_eq!(
        gl.iter()
            .find(|r| r.account_code == accounts::INVENTORY_RAW)
            .unwrap()
            .debit_cents,
        1233
    );
    let before = db.latest_seq().unwrap();
    let replay = post_opening_stock(&db, caller(&user), opening()).unwrap_err();
    assert!(replay.to_string().contains("Row 1 (TUBE)"), "{replay}");
    assert_eq!(before, db.latest_seq().unwrap());
    assert_eq!(StockLedger::project(&db, &company).unwrap(), ledger);
}

#[test]
fn a_bad_line_reports_its_item_and_leaves_no_partial_catalog_stock_or_journal() {
    let db = shop(Currency::USD);
    let actor = Actor::system_admin("owner");
    for bad in [
        row("bad", "-1", "1"),
        row("bad", "0", "1"),
        row("bad", "2", "-0.01"),
        row("bad", "1", "92233720368547758.07"),
        row("bad", "0.0000001", "1"),
        row("bad", "3.75", "1"),
        row("bad", "2", "0.0000001"),
        row("tube", "2", "4"),
        OpeningStockRow {
            unit: "pcs".into(),
            ..row("bad", "2", "1")
        },
        OpeningStockRow {
            storage_location: " ".into(),
            ..row("bad", "2", "1")
        },
        OpeningStockRow {
            name: " ".into(),
            ..row("bad", "2", "1")
        },
        OpeningStockRow {
            sell_price: Some("4.001".into()),
            ..row("bad", "2", "1")
        },
    ] {
        let expected = format!("Row 2 ({})", bad.part_id);
        let error =
            post_opening_stock(&db, caller(&actor), sheet(vec![row("TUBE", "2", "5"), bad]))
                .unwrap_err();
        assert!(error.to_string().contains(&expected), "{error}");
        assert_eq!(db.latest_seq().unwrap(), 0);
        no_postings(&db);
    }
}

#[test]
fn opening_and_shelf_counts_use_whole_items_and_measured_lengths() {
    let db = shop(Currency::USD);
    let owner = Actor::system_admin("Noor");
    let count = |part: &str, unit: &str, kind: &str, qty: &str, prior: &str| {
        let movement = serde_json::from_value(json!({
            "company":"SHOP", "plant":"SHOP-1", "storage_location":"Shelf 2",
            "part_id":part, "unit":unit, "qty":qty, "unit_cost":"4.00",
            "movement_type":kind, "expected_on_hand":prior, "posting_date":"2026-12-01"
        }))
        .unwrap();
        post_movement(&db, caller(&owner), movement)
    };
    for unit in ["ea", "roll", "pair", "pack", "set"] {
        let mut fabric = row("FABRIC", "3.75", "4.00");
        fabric.unit = unit.into();
        let err = post_opening_stock(&db, caller(&owner), sheet(vec![fabric])).unwrap_err();
        assert!(err.to_string().contains("whole quantity"), "{err}");
        assert!(item(&db, "FABRIC").is_none());
    }
    assert!(count("BUTTON", "ea", "561", "3.75", "0").is_err());
    assert!(count("BUTTON", "ea", "701", "3.75", "0").is_err());
    assert_eq!(db.latest_seq().unwrap(), 0);
    count("BUTTON", "ea", "561", "4.00", "0").unwrap();
    let before = db.latest_seq().unwrap();
    assert!(count("BUTTON", "ea", "702", "-0.25", "4").is_err());
    assert_eq!(db.latest_seq().unwrap(), before);

    let mut rows = Vec::new();
    for unit in ["yd", "m", "cm", "in", "ft", "mm"] {
        let mut fabric = row(&format!("CLOTH-{unit}"), "3.75", "4.00");
        fabric.unit = unit.into();
        rows.push(fabric);
    }
    let opening = post_opening_stock(&db, caller(&owner), sheet(rows)).unwrap();
    assert_eq!(opening.total_value, "90.00");
    assert!(count("CLOTH-yd", "yd", "701", "0.0000001", "3.75").is_err());
    count("CLOTH-yd", "yd", "702", "-0.125", "3.75").unwrap();
    let ledger = StockLedger::project(&db, &"SHOP".into()).unwrap();
    let shelf = ledger
        .positions()
        .find(|p| p.base_unit == Unit::Yd)
        .unwrap();
    assert_eq!(shelf.on_hand, Decimal::new(3625, 3));
    assert_eq!(shelf.total_value(), Decimal::new(1450, 2));
    assert!(ledger.reconcile().is_reconciled);
}

#[test]
fn a_count_can_correct_a_fractional_piece_to_a_whole_balance() {
    let db = shop(Currency::USD);
    let owner = Actor::system_admin("Noor");
    let post = |kind: &str, qty: &str, prior: Option<&str>| {
        let movement = serde_json::from_value(json!({
            "company":"SHOP", "plant":"SHOP-1", "storage_location":"Shelf 2",
            "part_id":"TRIM", "unit":"ea", "qty":qty, "unit_cost":"4.00",
            "movement_type":kind, "expected_on_hand":prior, "posting_date":"2026-12-01"
        }))
        .unwrap();
        post_movement(&db, caller(&owner), movement)
    };
    post("101", "3.75", None).unwrap();
    assert!(post("701", "1", Some("3.75")).is_err());
    post("701", "0.25", Some("3.75")).unwrap();
    let ledger = StockLedger::project(&db, &"SHOP".into()).unwrap();
    assert_eq!(ledger.positions().next().unwrap().on_hand, Decimal::from(4));
    assert!(ledger.reconcile().is_reconciled);
}

#[test]
fn malformed_cells_name_the_row_and_only_use_decimal_strings() {
    let first = json!({
        "part_id": "CABLE", "name": "Blue cable", "unit": "m", "storage_location": "Rack",
        "qty": "3", "unit_cost": "2.55"
    });
    for (key, value) in [
        ("units", json!("m")),
        ("qty", json!(3)),
        ("sell_price", json!(null)),
    ] {
        let mut second = first.clone();
        second[key] = value;
        let error = serde_json::from_value::<OpeningStockRequest>(json!({
            "plant": "SHOP-1", "company": "SHOP", "posting_date": "2026-12-01", "rows": [first, second]
        })).unwrap_err();
        assert!(error.to_string().contains("Row 2"), "{error}");
    }
}

#[test]
fn a_catalog_collision_during_commit_rolls_back_earlier_rows_and_preserves_the_record() {
    let db = shop(Currency::USD);
    let actor = Actor::system_admin("owner");
    let old: ItemRecord = serde_json::from_value(json!({
        "company": "SHOP", "id": "LIGHT", "sku": "LIGHT", "name": "Discontinued lamp",
        "kind": "purchased", "base_unit": "ea", "standard_unit_cost_6dp": "5", "default_sell_price": "15",
    })).unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &old)?;
        MasterStore::archive(tx, EntityKind::Item, "LIGHT", 1)?;
        Ok(())
    })
    .unwrap();
    let error = post_opening_stock(
        &db,
        caller(&actor),
        sheet(vec![row("TUBE", "2", "5"), row("LIGHT", "1", "20")]),
    )
    .unwrap_err();
    assert!(error.to_string().contains("Row 2 (LIGHT)"), "{error}");
    assert_eq!(item(&db, "LIGHT"), Some(old));
    assert_eq!(db.latest_seq().unwrap(), 0);
    no_postings(&db);
}

#[test]
fn both_human_permissions_scope_and_an_open_period_are_required() {
    let db = shop(Currency::USD);
    let request = || sheet(vec![row("TUBE", "1", "2.5")]);
    let mut actor = Actor::system_admin("owner");
    assert!(
        post_opening_stock(
            &db,
            LedgerCaller {
                actor: &actor,
                is_agent: true
            },
            request()
        )
        .is_err()
    );
    for role in [Role::WarehouseOperator, Role::Engineer] {
        actor.roles = vec![role];
        assert!(post_opening_stock(&db, caller(&actor), request()).is_err());
    }
    actor.roles = vec![Role::Admin];
    actor.allowed_plants = vec!["OTHER".into()];
    assert!(post_opening_stock(&db, caller(&actor), request()).is_err());
    actor.allowed_plants.clear();
    let mut wrong = request();
    wrong.plant = "MISSING".into();
    assert!(post_opening_stock(&db, caller(&actor), wrong).is_err());
    db.append(&[EventEnvelope::new(
        "SHOP",
        None,
        "owner",
        "finance",
        "period",
        FiscalPeriod::new(2026, 12).unwrap().key(),
        "period.closed",
        json!({}),
    )])
    .unwrap();
    let error = post_opening_stock(&db, caller(&actor), request()).unwrap_err();
    assert!(
        error.to_string().to_lowercase().contains("closed"),
        "{error}"
    );
    no_postings(&db);
}

#[test]
fn journal_numbers_are_unique_across_sheets_and_currency_rounding_is_per_line() {
    let db = shop(Currency::JPY);
    let actor = Actor::system_admin("owner");
    for batch in ["RACK", "BIN"] {
        let rows = (0..125)
            .map(|n| row(&format!("{batch}-{n}"), "1", "2.5"))
            .collect();
        let result = post_opening_stock(&db, caller(&actor), sheet(rows)).unwrap();
        assert_eq!(result.total_value, "250");
        assert_eq!(result.currency, "JPY");
    }
    let ledger = StockLedger::project(&db, &CompanyCode::new("SHOP")).unwrap();
    let ids = ledger
        .journal_entries()
        .iter()
        .map(|j| j.id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), 250);
    assert!(ids.contains("JE-2026-0250"));
    assert_eq!(ledger.total_stock_value(), Decimal::from(500));
    assert_eq!(ledger.reconcile().difference, Decimal::ZERO);
}

#[test]
fn simultaneous_sheets_with_one_shared_part_can_only_post_one_whole_sheet() {
    let db = shop(Currency::USD);
    let start = std::sync::Barrier::new(2);
    let submit = |part: &str| {
        let actor = Actor::system_admin(part);
        let rows = vec![row(part, "1", "5.75"), row("COMMON", "2", "1.50")];
        start.wait();
        post_opening_stock(&db, caller(&actor), sheet(rows)).map_err(|e| e.to_string())
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| submit("LIGHT"));
        let b = scope.spawn(|| submit("TUBE"));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?}, {b:?}");
    assert_eq!(item(&db, "LIGHT").is_some(), a.is_ok());
    assert_eq!(item(&db, "TUBE").is_some(), b.is_ok());
    assert!(a.err().or(b.err()).unwrap().contains("Row 2 (COMMON)"));
    let ledger = StockLedger::project(&db, &CompanyCode::new("SHOP")).unwrap();
    assert_eq!(ledger.positions().count(), 2);
    assert_eq!(ledger.journal_entries().len(), 2);
    assert_eq!(ledger.total_stock_value(), Decimal::new(875, 2));
    assert_eq!(ledger.reconcile().difference, Decimal::ZERO);
}
