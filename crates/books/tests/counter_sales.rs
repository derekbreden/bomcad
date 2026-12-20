use std::io::Read;
use std::sync::{Arc, Barrier};

use base64::Engine;
use bomcad_books::finance_service::{
    FinanceCaller, FinanceError, execute_books_op, open_books_workspace,
};
use bomcad_books::{
    BooksInvoice, BooksWorkspace, CounterPayment, build_finance_engine,
    dispatch_json, find_existing_journal, list_customer_invoices, list_stock,
};
use bomcad_erp_core::{Actor, CompanyCode, EventStore, PlantId, Qty, Role};
use bomcad_ledger::{
    LedgerService, MovementRequest, StockEventPayload, StockLedger,
    inventory_service::{
        LedgerCaller, build_tenant_ledger_policy,
        stock::{ListMovementsQuery, list_movements},
    },
};
use bomcad_master::{BusinessProfile, CompanyRecord, ItemRecord, MasterStore, SalesOrderRecord};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use flate2::read::ZlibDecoder;
use rust_decimal::Decimal;
use serde_json::{Value, from_value, json};

#[path = "counter_sales/basket.rs"]
mod basket;
#[path = "counter_sales/measured.rs"]
mod measured;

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
    fn books(&self) -> BooksWorkspace {
        open_books_workspace(&self.db, self.dir.path(), &CompanyCode::new("BIKES")).unwrap()
    }

    fn empty(name: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let company: CompanyRecord = from_value(json!({
                "company_code":"BIKES", "legal_name":name,
                "business_profile": BusinessProfile::SmbGeneral, "base_currency":"USD"
            }))?;
            MasterStore::create(tx, &company)?;
            Ok(())
        })
        .unwrap();
        Self { dir, db }
    }

    fn open(qty: i64) -> Self {
        let shop = Self::empty("Willow Spoke Bikes");
        shop.db
            .with_writer_tx(|tx| {
                let light: ItemRecord = from_value(json!({
                    "id":"FF-R", "company":"BIKES", "sku":"FF-R", "name":"Firefly USB rear light",
                    "kind":"purchased", "base_unit":"ea", "standard_unit_cost_6dp":"10.00",
                    "default_sell_price":"24.00"
                }))?;
                MasterStore::create(tx, &light)?;
                Ok(())
            })
            .unwrap();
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

    fn with_store_credit() -> Self {
        let shop = Self::open(1);
        shop.db
            .with_writer_tx(|tx| {
                let tube: ItemRecord = from_value(json!({
                    "id":"TUBE", "company":"BIKES", "sku":"TUBE", "name":"Road tube",
                    "kind":"purchased", "base_unit":"ea", "standard_unit_cost_6dp":"4.00",
                    "default_sell_price":"12.45"
                }))?;
                MasterStore::create(tx, &tube)?;
                Ok(())
            })
            .unwrap();
        shop.stock(MovementRequest::goods_receipt_po(
            "BIKES",
            "SHOP",
            "Counter 3",
            "TUBE",
            Qty::each(4),
            Decimal::from(4),
            date(),
            "PO-13",
        ));
        let mut sold = sale();
        sold["payment"] = json!("card");
        sold["tax_rate"] = json!("8.25");
        sold["amount_paid"] = json!("25.98");
        shop.sell(sold).unwrap();
        let mut returned = return_gift("CM-LIGHT");
        returned["tax_amount"] = json!("1.98");
        shop.gift(returned).unwrap();
        shop
    }
}

fn tube_sale(id: &str, payment: &str, available: &str, amount: &str) -> Value {
    let mut request = sale();
    request["receipt_id"] = json!(id);
    request["part_id"] = json!("TUBE");
    request["unit_price"] = json!("12.45");
    request["amount_paid"] = json!("12.45");
    request["payment"] = json!(payment);
    request["credit"] = json!({
        "credit_id":"CM-LIGHT", "customer_id":"NELL", "customer_name":"Nell West",
        "available":available, "amount":amount
    });
    request
}

fn receipt_text(ws: &BooksWorkspace, id: &str, gift: bool) -> String {
    document_text(ws, id, if gift { "gift-receipt" } else { "receipt" })
}

fn document_text(ws: &BooksWorkspace, id: &str, kind: &str) -> String {
    let response = dispatch_json(
        ws,
        "books.invoices.pdf",
        json!({
            "invoice_id":id, "as_of":date(), "gift":kind == "gift-receipt",
        }),
    )
    .unwrap();
    assert_eq!(response["filename"], format!("{kind}-{id}.pdf"));
    let pdf = base64::engine::general_purpose::STANDARD
        .decode(response["pdf_base64"].as_str().unwrap())
        .unwrap();
    let mut text = String::new();
    for (offset, _) in pdf
        .windows(8)
        .enumerate()
        .filter(|(_, w)| *w == b"\nstream\n")
    {
        let mut decoded = Vec::new();
        if ZlibDecoder::new(&pdf[offset + 8..])
            .read_to_end(&mut decoded)
            .is_ok()
        {
            for line in String::from_utf8_lossy(&decoded).lines() {
                if let Some((_, value)) = line.split_once(" Tm (")
                    && let Some((label, _)) = value.rsplit_once(") Tj")
                {
                    text.push_str(label);
                    text.push('\n');
                }
            }
        }
    }
    text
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
fn counter_history_links_the_exact_issue_even_when_a_delivery_uses_the_same_reference() {
    let shop = Shop::open(4);
    let shipment = || {
        shop.stock(MovementRequest::sales_delivery(
            "BIKES",
            "SHOP",
            "Counter 3",
            "FF-R",
            Qty::each(1),
            date(),
            "RCPT-LIGHT",
        ));
    };
    shipment();
    let receipt = shop.sell(sale()).unwrap();
    shipment();
    let history = list_movements(
        &shop.db,
        LedgerCaller {
            actor: &Actor::system_admin("Jo"),
            is_agent: false,
        },
        &ListMovementsQuery {
            company: Some("BIKES".into()),
            limit: Some(3),
            ..Default::default()
        },
    )
    .unwrap();
    let rows = history["movements"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|row| row["reference"] == receipt.invoice_id)
    );
    assert!(rows[0]["counter_receipt"].is_null());
    assert_eq!(
        rows[1]["counter_receipt"],
        json!({"id": receipt.invoice_id, "date": date(), "order_id": null})
    );
    assert!(rows[2]["counter_receipt"].is_null());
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
    assert!(invoice.ship_to_street.is_none());
    assert_eq!(invoice.lines[0].description, "Firefly USB rear light");
    let recorded = invoice.counter_sale.as_ref().unwrap();
    assert_eq!(recorded.payment, CounterPayment::Cash);
    assert_eq!(recorded.company, CompanyCode::new("BIKES"));
    assert_eq!(recorded.currency.as_str(), "USD");
    let [recorded] = recorded.items() else {
        panic!("expected one item")
    };
    assert_eq!(recorded.unit_cost, Decimal::new(1125, 2));
    assert_eq!(recorded.storage_location.as_str(), "Counter 3");
    let issue = shop.db.get(recorded.stock_event_id.unwrap()).unwrap().unwrap();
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
        invoice.counter_sale.as_ref().unwrap().total_cost(),
        Decimal::new(2250, 2)
    );
    let ws = open_books_workspace(&shop.db, shop.dir.path(), &CompanyCode::new("BIKES")).unwrap();
    let journal = find_existing_journal(&ws, "AR-REC-RCPT-LIGHT")
        .unwrap()
        .unwrap();
    assert_eq!(journal.entry.lines[0].memo, "Card receipt RCPT-LIGHT");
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
fn a_return_pays_for_the_tube_and_leaves_the_remaining_credit_for_later() {
    let shop = Shop::with_store_credit();
    let first = tube_sale("RCPT-TUBE", "credit", "25.98", "12.45");
    let invoice = shop.sell(first.clone()).unwrap();
    let ws = shop.books();
    assert_eq!(invoice.customer_id, "NELL");
    assert_eq!(invoice.customer_name, "Nell West");
    assert_eq!(invoice.status, "paid");
    assert_eq!(invoice.open_amount, Decimal::ZERO);
    assert_eq!(invoice.amount_paid, Decimal::ZERO);
    assert_eq!(invoice.amount_credited, Decimal::new(1245, 2));
    assert_eq!(invoice.activity.len(), 1);
    assert_eq!(invoice.activity[0].reference, "CM-LIGHT");
    let sales = list_customer_invoices(&ws, date()).unwrap();
    assert!(sales.reconciles_to_gl && sales.invoices.contains(&invoice));
    let memo = sales
        .invoices
        .iter()
        .find(|i| i.invoice_id == "CM-LIGHT")
        .unwrap();
    assert_eq!(memo.open_amount, Decimal::new(-1353, 2));
    assert_eq!(memo.activity[0].reference, invoice.invoice_id);
    assert!(
        find_existing_journal(&ws, "AR-REC-RCPT-TUBE")
            .unwrap()
            .is_none()
    );
    let entry = find_existing_journal(&ws, &invoice.journal_entry_id)
        .unwrap()
        .unwrap();
    assert!(
        entry
            .entry
            .lines
            .iter()
            .any(|line| line.memo.contains("CM-LIGHT"))
    );
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    for (account, cents) in [
        ("1120", 0),
        ("1150", 2598),
        ("1200", -1353),
        ("4000", -1245),
        ("5000", 400),
    ] {
        assert_eq!(
            trial.account_debit_minus_credit(account),
            Decimal::new(cents, 2),
            "{account}"
        );
    }
    let mut next = tube_sale("RCPT-PAIR", "card", "13.53", "13.53");
    next["quantity"] = json!("2");
    next["tax_rate"] = json!("8.25");
    next["amount_paid"] = json!("26.95");
    let split = shop.sell(next.clone()).unwrap();
    assert_eq!(split.amount_paid, Decimal::new(1342, 2));
    assert_eq!(split.amount_credited, Decimal::new(1353, 2));
    assert_eq!(split.tax_amount, Decimal::new(205, 2));
    assert_eq!(split.activity.len(), 2);
    let sales = list_customer_invoices(&ws, date()).unwrap();
    assert!(sales.reconciles_to_gl && sales.invoices.contains(&split));
    assert_eq!(sales.gl_ar_balance, Decimal::ZERO);
    assert!(
        sales
            .invoices
            .iter()
            .any(|i| i.invoice_id == "CM-LIGHT" && i.status == "applied")
    );
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    assert_eq!(
        trial.account_debit_minus_credit("1150"),
        Decimal::new(3940, 2)
    );
    assert_eq!(trial.account_debit_minus_credit("1120"), Decimal::ZERO);

    let seq = shop.db.latest_seq().unwrap();
    assert_eq!(shop.sell(first.clone()).unwrap(), invoice);
    assert_eq!(shop.sell(next).unwrap(), split);
    let mut changed = first.clone();
    changed["credit"]["customer_id"] = json!("OTHER");
    assert!(matches!(shop.sell(changed), Err(FinanceError::Conflict(_))));
    let mut spent = first;
    spent["receipt_id"] = json!("RCPT-SPENT");
    assert!(shop.sell(spent).is_err());
    assert_eq!(shop.db.latest_seq().unwrap(), seq);

    let original = receipt_text(&ws, "RCPT-TUBE", false);
    for text in [
        "Credit memo CM-LIGHT",
        "Nell West",
        "Store credit used",
        "12.45 USD",
        "Balance after this sale 13.53 USD",
    ] {
        assert!(original.contains(text), "{text}");
    }
    assert!(!original.contains("Paid by card") && !original.contains("Cash received"));
    let gift = receipt_text(&ws, "RCPT-TUBE", true);
    assert!(gift.contains("Road tube"));
    for text in [
        "CM-LIGHT",
        "Nell West",
        "Store credit",
        "12.45 USD",
        "13.53 USD",
    ] {
        assert!(!gift.contains(text), "{text}");
    }
    let card = receipt_text(&ws, "RCPT-PAIR", false);
    for text in [
        "Credit memo CM-LIGHT",
        "Paid by card",
        "13.42 USD",
        "13.53 USD",
        "26.95 USD",
    ] {
        assert!(card.contains(text), "{text}");
    }
}

#[test]
fn split_cash_gives_change_only_on_the_difference_and_returns_to_the_same_customer() {
    let shop = Shop::with_store_credit();
    let mut request = tube_sale("RCPT-CASH", "cash", "25.98", "8");
    request["cash_tendered"] = json!("10");
    let split = shop.sell(request).unwrap();
    assert_eq!(split.amount_paid, Decimal::new(445, 2));
    assert_eq!(split.amount_credited, Decimal::from(8));
    let ws = shop.books();
    let receipt = receipt_text(&ws, "RCPT-CASH", false);
    for text in [
        "Credit memo CM-LIGHT",
        "Paid by cash",
        "4.45 USD",
        "10.00 USD",
        "Change",
        "5.55 USD",
        "17.98 USD",
    ] {
        assert!(receipt.contains(text), "{text}");
    }
    let mut back = return_gift("CM-TUBE");
    back["source_receipt_id"] = json!(split.invoice_id);
    back["amount"] = json!("12.45");
    back["rma_restock"]["part_id"] = json!("TUBE");
    for (key, value) in [("customer_id", "OTHER"), ("customer_name", "Nell East")] {
        let mut forged = back.clone();
        forged[key] = json!(value);
        assert!(shop.gift(forged).is_err());
    }
    let restored = shop.gift(back.clone()).unwrap();
    assert_eq!(restored.open_amount, Decimal::new(-1245, 2));
    assert_eq!(restored.customer_id, "NELL");
    back["credit_id"] = json!("CM-AGAIN");
    assert!(shop.gift(back).is_err());
    let sales = list_customer_invoices(&ws, date()).unwrap();
    assert!(sales.reconciles_to_gl);
    assert_eq!(sales.gl_ar_balance, Decimal::new(-3043, 2));
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    assert_eq!(
        trial.account_debit_minus_credit("1120"),
        Decimal::new(445, 2)
    );
    assert_eq!(
        trial.account_debit_minus_credit("1150"),
        Decimal::new(2598, 2)
    );
    let stock = list_stock(&ws, date()).unwrap();
    assert!(stock.reconciles_to_gl);
    assert_eq!(stock.total_stock_value, Decimal::new(2725, 2));
}

#[test]
fn invalid_tenders_or_a_failed_payment_cannot_spend_credit_or_issue_stock() {
    let shop = Shop::with_store_credit();
    let request = tube_sale("RCPT-TUBE", "cash", "25.98", "8.00");
    let seq = shop.db.latest_seq().unwrap();
    for (key, value) in [
        ("credit_id", "MISSING"),
        ("credit_id", "RCPT-LIGHT"),
        ("customer_id", "SOMEONE-ELSE"),
        ("customer_name", "Another buyer"),
        ("available", "24.00"),
        ("amount", "0"),
        ("amount", "-1"),
        ("amount", "0.001"),
        ("amount", "12.45"),
        ("amount", "12.46"),
    ] {
        let mut bad = request.clone();
        bad["credit"][key] = json!(value);
        assert!(shop.sell(bad).is_err(), "{key} {value}");
    }
    for (key, value) in [
        ("company", "OTHER"),
        ("company", ""),
        ("payment", "credit"),
        ("cash_tendered", "4.44"),
        ("cash_tendered", "4.451"),
    ] {
        let mut bad = request.clone();
        bad[key] = json!(value);
        assert!(shop.sell(bad).is_err(), "{key} {value}");
    }
    let mut actor = Actor::system_admin("Evan");
    actor.allowed_companies = vec![CompanyCode::new("OTHER")];
    assert!(shop.attempt(request.clone(), &actor, false).is_err());
    let mut missing = sale();
    missing["receipt_id"] = json!("RCPT-EMPTY");
    missing["payment"] = json!("credit");
    assert!(shop.sell(missing).is_err());
    let mut full = tube_sale("RCPT-TUBE", "credit", "25.98", "12.45");
    full["cash_tendered"] = json!("1");
    assert!(shop.sell(full).is_err());
    shop.db.with_writer_tx(|tx| {
        tx.execute_batch("CREATE TRIGGER decline BEFORE INSERT ON events WHEN NEW.event_type = 'ar.receipt_posted' BEGIN SELECT RAISE(ABORT, 'declined'); END")?;
        Ok(())
    }).unwrap();
    assert!(
        shop.sell(request)
            .unwrap_err()
            .to_string()
            .contains("declined")
    );
    assert_eq!(shop.db.latest_seq().unwrap(), seq);
    let full = tube_sale("RCPT-TUBE", "credit", "25.98", "12.45");
    shop.sell(full).unwrap();
}

#[test]
fn two_tills_cannot_spend_the_same_displayed_balance_even_when_both_amounts_fit() {
    let shop = Shop::with_store_credit();
    let start = Barrier::new(2);
    let successes = std::thread::scope(|scope| {
        ["RCPT-A", "RCPT-B"]
            .map(|id| {
                let (shop, start) = (&shop, &start);
                scope.spawn(move || {
                    let sale = tube_sale(id, "credit", "25.98", "12.45");
                    start.wait();
                    shop.sell(sale).is_ok()
                })
            })
            .map(|job| job.join().unwrap())
    });
    assert_ne!(successes[0], successes[1]);
    let ws = shop.books();
    let report = list_customer_invoices(&ws, date()).unwrap();
    assert!(report.reconciles_to_gl);
    assert_eq!(report.gl_ar_balance, Decimal::new(-1353, 2));
    assert_eq!(
        list_stock(&ws, date()).unwrap().total_stock_value,
        Decimal::new(2325, 2)
    );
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
        first.counter_sale.unwrap().items()[0].stock_event_id,
        second.counter_sale.unwrap().items()[0].stock_event_id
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
    actor.roles = vec![Role::Cashier];
    let cashier_sale = shop.attempt(sale(), &actor, false).unwrap();
    assert_eq!(cashier_sale.status, "paid");

    // Cashier must NOT be able to post manual journals, close periods, alter COA, or export CPA ZIP.
    let cashier_caller = FinanceCaller {
        actor: &actor,
        display_name: "Cashier",
        is_agent: false,
    };
    for (op, body) in [
        (
            "books.journal.post",
            json!({
                "company": "BIKES",
                "date": "2026-04-03",
                "memo": "Unauthorized manual adjustment",
                "lines": [
                    { "account": "1000", "debit": "10.00", "credit": "0.00" },
                    { "account": "4000", "debit": "0.00", "credit": "10.00" }
                ]
            }),
        ),
        (
            "books.period.close",
            json!({ "company": "BIKES", "year": 2026, "month": 4 }),
        ),
        (
            "books.accounts.create",
            json!({ "company": "BIKES", "code": "6999", "name": "Rogue", "account_type": "expense" }),
        ),
        (
            "books.export.accountant_zip",
            json!({ "company": "BIKES", "from": "2026-01-01", "to": "2026-12-31" }),
        ),
        (
            "books.invoices.credit",
            json!({
                "company": "BIKES",
                "credit_id": "CM-UNLINKED",
                "date": "2026-04-03",
                "customer_id": "CUST-1",
                "customer_name": "Unauthorized Customer",
                "amount": "25.00",
                "description": "Arbitrary credit without receipt"
            }),
        ),
        ("books.statements.list", json!({ "company": "BIKES" })),
        (
            "books.reports.statements",
            json!({ "company": "BIKES", "from": "2026-01-01", "to": "2026-12-31" }),
        ),
        ("books.journal.list", json!({ "company": "BIKES" })),
        ("books.reconcile.status", json!({ "company": "BIKES", "account_code": "1100", "cutoff_date": "2026-04-03" })),
        ("books.accounts.list", json!({ "company": "BIKES" })),
        ("books.bills.list", json!({ "company": "BIKES" })),
        ("books.attachments.read", json!({ "company": "BIKES", "attachment_id": "ATT-1" })),
    ] {
        let err = execute_books_op(&shop.db, shop.dir.path(), cashier_caller, op, body)
            .expect_err(&format!("Role::Cashier must be blocked from {op}"));
        assert!(
            matches!(err, bomcad_books::finance_service::FinanceError::Forbidden(_)),
            "expected Forbidden for Role::Cashier on {op}, got {err:?}"
        );
    }

    // Accountant + WarehouseOperator combo still works for a second till receipt.
    let shop2 = Shop::open(1);
    actor.roles = vec![Role::Accountant, Role::WarehouseOperator];
    shop2.attempt(sale(), &actor, false).unwrap();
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
