use std::sync::{Arc, Barrier};

use bomcad_books::finance_service::{
    FinanceCaller, FinanceError, execute_books_op, open_books_workspace,
};
use bomcad_books::{
    BooksInvoice, CounterPayment, build_finance_engine, list_customer_invoices, list_stock,
};
use bomcad_erp_core::{Actor, CompanyCode, EventStore, PlantId, Qty, Role};
use bomcad_ledger::{
    LedgerService, MovementRequest, StockEventPayload, StockLedger,
    inventory_service::build_tenant_ledger_policy,
};
use bomcad_master::{BusinessProfile, CompanyRecord, ItemRecord, MasterStore, SalesOrderRecord};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Value, from_value, json};

struct Shop {
    dir: tempfile::TempDir,
    db: Arc<TenantDb>,
}

fn date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 15).unwrap()
}

fn sale() -> Value {
    json!({
        "company": "BIKES", "receipt_id": "RCPT-LIGHT", "date": date(),
        "part_id": "FF-R", "plant": "SHOP", "storage_location": "Counter 3",
        "quantity": "1", "unit_price": "24.00", "currency": "USD",
        "tax_rate": "0", "amount_paid": "24.00", "payment": "cash", "confirmed": true,
    })
}

impl Shop {
    fn open(qty: i64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let company: CompanyRecord = from_value(json!({
                "company_code":"BIKES", "legal_name":"Willow Spoke Bikes",
                "business_profile": BusinessProfile::SmbGeneral, "base_currency":"USD"
            }))?;
            MasterStore::create(tx, &company)?;
            let light: ItemRecord = from_value(json!({
                "id":"FF-R", "company":"BIKES", "sku":"FF-R", "name":"Firefly USB rear light",
                "kind":"purchased", "base_unit":"ea", "standard_unit_cost_6dp":"10.00",
                "default_sell_price":"24.00"
            }))?;
            MasterStore::create(tx, &light)?;
            Ok(())
        })
        .unwrap();
        let shop = Self { dir, db };
        shop.stock(MovementRequest::goods_receipt_po(
            "BIKES",
            "SHOP",
            "Counter 3",
            "FF-R",
            Qty::each(qty),
            Decimal::new(1125, 2),
            date(),
            "PO-12",
        ));
        shop
    }

    fn stock(&self, movement: MovementRequest) {
        let policy =
            build_tenant_ledger_policy(&self.db, &CompanyCode::new("BIKES"), "shelf").unwrap();
        LedgerService::post_movement(&*self.db, &Actor::system_admin("Jo"), &policy, movement)
            .unwrap();
    }

    fn attempt(
        &self,
        params: Value,
        actor: &Actor,
        is_agent: bool,
    ) -> Result<BooksInvoice, FinanceError> {
        let caller = FinanceCaller {
            actor,
            display_name: "Jo",
            is_agent,
        };
        let res = execute_books_op(
            &self.db,
            self.dir.path(),
            caller,
            "books.counter.sale",
            params,
        )?;
        assert_eq!(res.notify_event.unwrap()["kind"], "books.counter.sale");
        Ok(from_value(res.data).unwrap())
    }

    fn sell(&self, params: Value) -> Result<BooksInvoice, FinanceError> {
        self.attempt(params, &Actor::system_admin("Jo"), false)
    }
}

#[test]
fn change_returns_to_the_customer_and_only_the_sale_amount_reaches_cash() {
    let shop = Shop::open(4);
    let before = shop.db.latest_seq().unwrap();
    let mut request = sale();
    for value in ["23.99", "50.001"] {
        request["cash_tendered"] = json!(value);
        assert!(shop.sell(request.clone()).is_err());
    }
    request["cash_tendered"] = json!("50");
    request["payment"] = json!("card");
    assert!(shop.sell(request.clone()).is_err());
    assert_eq!(shop.db.latest_seq().unwrap(), before);
    request["payment"] = json!("cash");
    let invoice = shop.sell(request.clone()).unwrap();
    let after = shop.db.latest_seq().unwrap();
    assert_eq!(
        invoice.counter_sale.as_ref().unwrap().cash_tendered,
        Some(Decimal::from(50))
    );
    assert_eq!(invoice.amount_paid, Decimal::from(24));
    assert_eq!(shop.sell(request.clone()).unwrap(), invoice);
    request["cash_tendered"] = json!("40");
    assert!(shop.sell(request).is_err());
    assert_eq!(shop.db.latest_seq().unwrap(), after);
    let ws = open_books_workspace(&shop.db, shop.dir.path(), &CompanyCode::new("BIKES")).unwrap();
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    assert_eq!(trial.account_debit_minus_credit("1120"), Decimal::from(24));
    assert_eq!(
        list_customer_invoices(&ws, date()).unwrap().invoices,
        vec![invoice]
    );
}

#[test]
fn cash_sale_uses_fifo_cost_and_reopens_as_a_paid_receipt_without_a_delivery() {
    let shop = Shop::open(4);
    let invoice = shop.sell(sale()).unwrap();
    let after = shop.db.latest_seq().unwrap();
    assert_eq!(invoice.invoice_id, "RCPT-LIGHT");
    assert_eq!(invoice.status, "paid");
    assert_eq!(invoice.open_amount, Decimal::ZERO);
    assert_eq!(invoice.amount_paid, Decimal::from(24));
    assert_eq!(invoice.tax_amount, Decimal::ZERO);
    assert_eq!(invoice.date, invoice.due_date);
    assert!(invoice.shipment_id.is_none() && invoice.ship_to_street.is_none());
    assert_eq!(invoice.lines[0].description, "Firefly USB rear light");
    let recorded = invoice.counter_sale.as_ref().unwrap();
    assert_eq!(recorded.payment, CounterPayment::Cash);
    assert_eq!(recorded.company, CompanyCode::new("BIKES"));
    assert_eq!(recorded.currency.as_str(), "USD");
    assert_eq!(recorded.unit_cost, Decimal::new(1125, 2));
    assert_eq!(recorded.storage_location.as_str(), "Counter 3");
    let issue = shop.db.get(recorded.stock_event_id).unwrap().unwrap();
    assert_eq!(issue.actor_id, "Jo");
    let delivery: StockEventPayload = from_value(issue.payload).unwrap();
    assert_eq!(delivery.sap_code, "601");
    assert_eq!(delivery.reference, invoice.invoice_id);

    let db = Arc::new(TenantDb::open(shop.dir.path().join("workspace.sqlite")).unwrap());
    let ws = open_books_workspace(&db, shop.dir.path(), &CompanyCode::new("BIKES")).unwrap();
    let invoices = list_customer_invoices(&ws, date()).unwrap();
    assert!(invoices.reconciles_to_gl && invoices.gl_ar_balance.is_zero());
    assert_eq!(invoices.invoices, vec![invoice.clone()]);
    let stock = list_stock(&ws, date()).unwrap();
    assert!(stock.reconciles_to_gl);
    assert_eq!(stock.total_stock_value, Decimal::new(3375, 2));
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    for (account, cents) in [
        ("1120", 2400),
        ("1200", 0),
        ("1300", 3375),
        ("4000", -2400),
        ("5000", 1125),
    ] {
        assert_eq!(
            trial.account_debit_minus_credit(account),
            Decimal::new(cents, 2),
            "{account}"
        );
    }
    assert_eq!(shop.sell(sale()).unwrap(), invoice);
    for (key, changed) in [
        ("payment", "card"),
        ("storage_location", "Other shelf"),
        ("date", "2026-12-16"),
    ] {
        let mut conflict = sale();
        conflict[key] = json!(changed);
        assert!(matches!(
            shop.sell(conflict),
            Err(FinanceError::Conflict(_))
        ));
    }
    assert_eq!(shop.db.latest_seq().unwrap(), after);
}

#[test]
fn an_already_paid_card_goes_to_processor_clearing_with_tax_separate() {
    let shop = Shop::open(2);
    let mut card = sale();
    card["payment"] = json!("card");
    card["quantity"] = json!("2");
    card["tax_rate"] = json!("7.125");
    card["amount_paid"] = json!("51.42");
    let invoice = shop.sell(card.clone()).unwrap();
    assert_eq!(invoice.tax_amount, Decimal::new(342, 2));
    assert_eq!(
        invoice.counter_sale.as_ref().unwrap().total_cost,
        Decimal::new(2250, 2)
    );
    let ws = open_books_workspace(&shop.db, shop.dir.path(), &CompanyCode::new("BIKES")).unwrap();
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    for (account, cents) in [
        ("1150", 5142),
        ("1120", 0),
        ("1200", 0),
        ("2200", -342),
        ("4000", -4800),
        ("5000", 2250),
    ] {
        assert_eq!(
            trial.account_debit_minus_credit(account),
            Decimal::new(cents, 2),
            "{account}"
        );
    }
    assert_eq!(shop.sell(card).unwrap(), invoice);
}

#[test]
fn reservations_and_existing_orders_protect_the_last_item() {
    let shop = Shop::open(3);
    shop.stock(MovementRequest::reserve(
        "BIKES",
        "SHOP",
        "Counter 3",
        "FF-R",
        Qty::each(1),
        date(),
        "BUILD",
    ));
    shop.db
        .with_writer_tx(|tx| {
            let order: SalesOrderRecord = from_value(json!({
                "id":"SO-JULES", "company":"BIKES", "plant_id":"SHOP", "customer_id":"JULES",
                "status":"confirmed", "order_date":date(), "currency":"USD",
                "lines":[{"line_no":10,"item_id":"FF-R","description":"Firefly",
                          "qty_ordered":"1","unit":"ea","unit_price":"24.00"}]
            }))?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .unwrap();
    shop.sell(sale()).unwrap();
    let after = shop.db.latest_seq().unwrap();
    let mut second = sale();
    second["receipt_id"] = json!("RCPT-OTHER");
    assert!(
        shop.sell(second)
            .unwrap_err()
            .to_string()
            .contains("available for sale")
    );
    assert_eq!(shop.db.latest_seq().unwrap(), after);
}

#[test]
fn no_payment_no_stock_change_even_if_recording_the_payment_itself_fails() {
    let shop = Shop::open(1);
    let before = shop.db.latest_seq().unwrap();
    for (field, value) in [
        ("amount_paid", json!("23.99")),
        ("quantity", json!("0")),
        ("quantity", json!("-1")),
        ("date", json!("2026-12-14")),
        ("unit_price", json!("24.001")),
        ("tax_rate", json!("-1")),
        ("tax_rate", json!("6.25")),
        ("tax_rate", Value::Null),
        ("confirmed", json!(false)),
        ("currency", json!("CAD")),
        ("plant", json!("OTHER")),
        ("storage_location", json!("Other shelf")),
        ("lot_id", json!("Other lot")),
    ] {
        let mut invalid = sale();
        invalid[field] = value;
        assert!(shop.sell(invalid).is_err(), "{field}");
        assert_eq!(shop.db.latest_seq().unwrap(), before);
    }
    shop.db.with_writer_tx(|tx| {
        tx.execute_batch("CREATE TRIGGER reject_payment BEFORE INSERT ON events WHEN NEW.event_type = 'ar.receipt_posted' BEGIN SELECT RAISE(ABORT, 'payment rejected'); END")?;
        Ok(())
    }).unwrap();
    assert!(
        shop.sell(sale())
            .unwrap_err()
            .to_string()
            .contains("payment rejected")
    );
    assert_eq!(shop.db.latest_seq().unwrap(), before);
    shop.db
        .with_writer_tx(|tx| {
            tx.execute_batch("DROP TRIGGER reject_payment")?;
            Ok(())
        })
        .unwrap();
    shop.sell(sale()).unwrap();
}

#[test]
fn a_second_walk_in_does_not_inherit_the_first_buyers_credit_account() {
    let shop = Shop::open(2);
    let first = shop.sell(sale()).unwrap();
    let mut next = sale();
    next["receipt_id"] = json!("RCPT-NEXT");
    let second = shop.sell(next).unwrap();
    assert_ne!(first.customer_id, second.customer_id);
    assert_ne!(
        first.counter_sale.unwrap().stock_event_id,
        second.counter_sale.unwrap().stock_event_id
    );
}

#[test]
fn posting_requires_a_human_with_sales_stock_and_accounting_access_at_this_location() {
    let shop = Shop::open(1);
    let before = shop.db.latest_seq().unwrap();
    let mut actor = Actor::system_admin("cashier");
    assert!(shop.attempt(sale(), &actor, true).is_err());
    actor.allowed_companies = vec![CompanyCode::new("OTHER")];
    assert!(shop.attempt(sale(), &actor, false).is_err());
    actor.allowed_companies.clear();
    actor.allowed_plants = vec![PlantId::new("OTHER")];
    assert!(shop.attempt(sale(), &actor, false).is_err());
    actor.allowed_plants.clear();
    for role in [
        Role::SalesRep,
        Role::Accountant,
        Role::WarehouseOperator,
        Role::Auditor,
        Role::Agent,
    ] {
        actor.roles = vec![role];
        let mut forged = sale();
        forged["sign_off"] = json!({"confirmed": true, "role": "admin"});
        assert!(shop.attempt(forged, &actor, false).is_err());
    }
    assert_eq!(shop.db.latest_seq().unwrap(), before);
    actor.roles = vec![Role::Accountant, Role::WarehouseOperator];
    shop.attempt(sale(), &actor, false).unwrap();
}

#[test]
fn two_tills_cannot_sell_the_last_light_twice() {
    let shop = Shop::open(1);
    let barrier = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let (shop, barrier) = (&shop, &barrier);
        let jobs = ["RCPT-A", "RCPT-B"].map(|number| {
            scope.spawn(move || {
                let mut req = sale();
                req["receipt_id"] = json!(number);
                barrier.wait();
                shop.sell(req)
            })
        });
        jobs.map(|job| job.join().unwrap())
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let co = CompanyCode::new("BIKES");
    let stock = StockLedger::project(&*shop.db, &co).unwrap();
    assert_eq!(stock.non_zero_positions().count(), 0);
}

fn return_gift(id: &str) -> Value {
    json!({
        "company":"BIKES", "source_receipt_id":"RCPT-LIGHT", "credit_id":id, "date":date(),
        "customer_id":"NELL", "customer_name":"Nell West", "confirmed":true, "amount":"24",
        "rma_restock":{"part_id":"FF-R","quantity":"1","destination":"fg"}
    })
}

impl Shop {
    fn gift(&self, body: Value) -> Result<BooksInvoice, FinanceError> {
        let caller = FinanceCaller {
            actor: &Actor::system_admin("Jo"),
            display_name: "Jo",
            is_agent: false,
        };
        let res = execute_books_op(
            &self.db,
            self.dir.path(),
            caller,
            "books.invoices.credit",
            body,
        )?;
        Ok(from_value(res.data).unwrap())
    }
}

#[test]
fn the_last_light_returns_to_the_original_shelf_at_its_actual_cost() {
    let shop = Shop::open(1);
    shop.sell(sale()).unwrap();
    let start = shop.db.latest_seq().unwrap();
    for (key, value) in [
        ("amount", json!("25")),
        ("source_receipt_id", json!("wrong")),
        ("date", json!("2026-12-14")),
        ("tax_amount", json!("1")),
        ("customer_name", json!("Walk-in")),
        ("rma_restock", json!({"part_id":"FF-R","quantity":"0.5"})),
        (
            "rma_restock",
            json!({"part_id":"FF-R","quantity":"1","unit_cost":"900"}),
        ),
        ("rma_restock", json!({"part_id":"X","quantity":"1"})),
    ] {
        let mut bad = return_gift("CM-1");
        bad[key] = value;
        assert!(shop.gift(bad).is_err(), "{key}");
    }
    assert_eq!(shop.db.latest_seq().unwrap(), start);
    let credit = shop.gift(return_gift("CM-1")).unwrap();
    assert_eq!(credit.customer_name, "Nell West");
    assert_eq!(credit.open_amount, Decimal::from(-24));
    assert!(credit.lines[0].description.contains("RCPT-LIGHT"));
    let seq = shop.db.latest_seq().unwrap();
    assert_eq!(credit, shop.gift(return_gift("CM-1")).unwrap());
    assert!(shop.gift(return_gift("CM-2")).is_err());
    assert_eq!(shop.db.latest_seq().unwrap(), seq);
    let ws = open_books_workspace(&shop.db, shop.dir.path(), &CompanyCode::new("BIKES")).unwrap();
    let invoices = list_customer_invoices(&ws, date()).unwrap();
    assert!(invoices.reconciles_to_gl);
    assert_eq!(invoices.invoices.len(), 2);
    let receipt = invoices
        .invoices
        .iter()
        .find_map(|i| i.counter_sale.as_ref())
        .unwrap();
    assert_eq!(receipt.returns.len(), 1);
    assert_eq!(receipt.returns[0].credit_id, "CM-1");
    let stock = list_stock(&ws, date()).unwrap();
    assert!(stock.reconciles_to_gl);
    assert_eq!(stock.total_stock_value, Decimal::new(1125, 2));
    let ledger = StockLedger::project(ws.store(), ws.company()).unwrap();
    assert!(
        ledger
            .positions()
            .any(|p| p.key.storage_location.as_str() == "Counter 3"
                && p.key.plant.as_str() == "SHOP"
                && p.on_hand == Decimal::ONE)
    );
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    for (code, cents) in [
        ("1120", 2400),
        ("1300", 1125),
        ("1200", -2400),
        ("4000", 0),
        ("5000", 0),
    ] {
        assert_eq!(
            trial.account_debit_minus_credit(code),
            Decimal::new(cents, 2),
            "{code}"
        );
    }
}

#[test]
fn competing_returns_cannot_credit_the_same_receipt_twice() {
    let shop = Shop::open(1);
    shop.sell(sale()).unwrap();
    let start = Barrier::new(2);
    let successes = std::thread::scope(|scope| {
        ["CM-1", "CM-2"]
            .map(|id| {
                let shop = &shop;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    shop.gift(return_gift(id)).is_ok()
                })
            })
            .map(|job| job.join().unwrap())
    });
    assert_ne!(successes[0], successes[1]);
}

#[test]
fn partial_returns_share_the_original_penny_of_sales_tax() {
    let shop = Shop::open(3);
    let mut sold = sale();
    sold["quantity"] = json!("3");
    sold["unit_price"] = json!("0.05");
    sold["tax_rate"] = json!("7");
    sold["amount_paid"] = json!("0.16");
    shop.sell(sold).unwrap();
    for (id, tax) in [("CM-1", "0.00"), ("CM-2", "0.01"), ("CM-3", "0.00")] {
        let mut request = return_gift(id);
        request["amount"] = json!("0.05");
        request["tax_amount"] = json!(tax);
        shop.gift(request).unwrap();
    }
    let ws = open_books_workspace(&shop.db, shop.dir.path(), &CompanyCode::new("BIKES")).unwrap();
    let report = list_customer_invoices(&ws, date()).unwrap();
    assert!(report.reconciles_to_gl);
    assert_eq!(report.total_open_invoices, Decimal::new(-16, 2));
    assert_eq!(
        report
            .invoices
            .iter()
            .map(|i| i.tax_amount)
            .sum::<Decimal>(),
        Decimal::ZERO
    );
}
