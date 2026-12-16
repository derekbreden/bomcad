use super::*;
use bomcad_erp_core::EventFilter;

fn garden() -> Shop {
    let shop = Shop::empty("Linden Garden Center");
    for (part, name, shelf, price, cost) in [
        ("CLAY-8", "Terracotta pot, 8 in", "Patio", 26, 11),
        ("BLUE-12", "Blue glazed pot, 12 in", "Greenhouse", 40, 18),
    ] {
        shop.db
            .with_writer_tx(|tx| {
                let item: ItemRecord = from_value(json!({
                    "id":part, "company":"BIKES", "sku":part, "name":name, "kind":"purchased",
                    "base_unit":"ea", "standard_unit_cost_6dp":cost.to_string(),
                    "default_sell_price":price.to_string(),
                }))?;
                MasterStore::create(tx, &item)?;
                Ok(())
            })
            .unwrap();
        shop.stock(MovementRequest::goods_receipt_po(
            "BIKES",
            "SHOP",
            shelf,
            part,
            Qty::each(1),
            Decimal::from(cost),
            date(),
            "PO-7",
        ));
    }
    shop
}

fn pots() -> Value {
    json!({
        "company":"BIKES", "receipt_id":"RCPT-1042", "date":date(), "plant":"SHOP",
        "currency":"USD", "tax_rate":"7.5", "amount_paid":"70.95", "payment":"card",
        "confirmed":true, "lines":[
            {"part_id":"CLAY-8","storage_location":"Patio","quantity":"1","unit_price":"26.00"},
            {"part_id":"BLUE-12","storage_location":"Greenhouse","quantity":"1","unit_price":"40.00"}
        ]
    })
}

fn return_pot(id: &str) -> Value {
    json!({
        "company":"BIKES", "source_receipt_id":"RCPT-1042", "source_receipt_line":1,
        "credit_id":id, "date":date(), "customer_id":"NELL", "customer_name":"Nell West",
        "confirmed":true, "amount":"26.00", "tax_amount":"1.95",
        "rma_restock":{"part_id":"CLAY-8","quantity":"1","destination":"fg"}
    })
}

#[test]
fn two_shelves_one_card_charge_and_one_receipt_with_both_pots() {
    let shop = garden();
    let paid = shop.sell(pots()).unwrap();
    let after = shop.db.latest_seq().unwrap();
    assert_eq!(paid.subtotal, Decimal::from(66));
    assert_eq!(paid.tax_amount, Decimal::new(495, 2));
    assert_eq!(paid.amount_paid, Decimal::new(7095, 2));
    assert_eq!(paid.open_amount, Decimal::ZERO);
    assert_eq!(paid.activity.len(), 1);
    assert_eq!(paid.lines.len(), 2);
    let sale = json!(paid.counter_sale);
    assert!(sale.get("part_id").is_none() && sale.get("stock_event_id").is_none());
    assert_eq!(
        from_value::<Decimal>(sale["total_cost"].clone()).unwrap(),
        Decimal::from(29)
    );
    for (index, (part, price, tax, cost)) in [("CLAY-8", 26, 195, 11), ("BLUE-12", 40, 300, 18)]
        .into_iter()
        .enumerate()
    {
        let item = &sale["items"][index];
        assert_eq!(item["part_id"], part);
        assert_eq!(paid.lines[index].part_id, part);
        assert_eq!(paid.lines[index].quantity, Decimal::ONE);
        assert_eq!(paid.lines[index].unit_price, Decimal::from(price));
        for (key, amount) in [
            ("subtotal", Decimal::from(price)),
            ("tax_amount", Decimal::new(tax, 2)),
            ("total_cost", Decimal::from(cost)),
        ] {
            assert_eq!(from_value::<Decimal>(item[key].clone()).unwrap(), amount);
        }
        let event = shop
            .db
            .get(from_value(item["stock_event_id"].clone()).unwrap())
            .unwrap()
            .unwrap();
        let issue: StockEventPayload = from_value(event.payload).unwrap();
        assert_eq!(issue.part_id.as_str(), part);
        assert_eq!(issue.reference, paid.invoice_id);
    }
    for (kind, count) in [
        ("stock.issued", 2),
        ("books.invoice_recorded", 1),
        ("ar.receipt_posted", 1),
    ] {
        assert_eq!(
            shop.db
                .query(&EventFilter {
                    event_type: Some(kind.into()),
                    ..Default::default()
                })
                .unwrap()
                .len(),
            count,
            "{kind}"
        );
    }
    let history = list_movements(
        &shop.db,
        LedgerCaller {
            actor: &Actor::system_admin("Mae"),
            is_agent: false,
        },
        &ListMovementsQuery {
            company: Some("BIKES".into()),
            limit: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    let rows = history["movements"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row["counter_receipt"]["id"] == paid.invoice_id)
    );
    let ws = shop.books();
    assert_eq!(
        list_customer_invoices(&ws, date()).unwrap().invoices,
        vec![paid.clone()]
    );
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    for (account, cents) in [
        ("1150", 7095),
        ("1200", 0),
        ("2200", -495),
        ("4000", -6600),
        ("5000", 2900),
    ] {
        assert_eq!(
            trial.account_debit_minus_credit(account),
            Decimal::new(cents, 2),
            "{account}"
        );
    }
    let receipt = receipt_text(&ws, &paid.invoice_id, false);
    let gift = receipt_text(&ws, &paid.invoice_id, true);
    for label in [
        "CLAY-8",
        "BLUE-12",
        "Terracotta pot, 8 in",
        "Blue glazed pot, 12 in",
    ] {
        assert!(receipt.contains(label) && gift.contains(label), "{label}");
    }
    for label in [
        "26.00",
        "40.00",
        "66.00 USD",
        "4.95 USD",
        "Paid by card",
        "70.95 USD",
    ] {
        assert!(receipt.contains(label) && !gift.contains(label), "{label}");
    }
    assert_eq!(receipt.matches("70.95 USD").count(), 1);
    assert_eq!(shop.sell(pots()).unwrap(), paid);
    let mut changed = pots();
    changed["lines"][1]["storage_location"] = json!("Patio");
    assert!(matches!(shop.sell(changed), Err(FinanceError::Conflict(_))));
    let mut changed = pots();
    changed["lines"].as_array_mut().unwrap().reverse();
    assert!(matches!(shop.sell(changed), Err(FinanceError::Conflict(_))));
    assert_eq!(after, shop.db.latest_seq().unwrap());
}

#[test]
fn returning_one_pot_only_credits_its_own_price_tax_and_cost() {
    let shop = garden();
    shop.db
        .with_writer_tx(|tx| {
            let mut clay = MasterStore::get::<ItemRecord>(tx, "CLAY-8")?.unwrap();
            clay.data.revenue_account = Some("4900".into());
            MasterStore::update(tx, &clay.data, clay.version)?;
            Ok(())
        })
        .unwrap();
    shop.sell(pots()).unwrap();
    let seq = shop.db.latest_seq().unwrap();
    for (field, value) in [
        ("source_receipt_line", json!(null)),
        ("source_receipt_line", json!(0)),
        ("source_receipt_line", json!(2)),
        ("source_receipt_line", json!(3)),
        ("amount", json!("66")),
        ("tax_amount", json!("4.95")),
    ] {
        let mut request = return_pot("CM-1");
        request[field] = value;
        assert!(shop.gift(request).is_err(), "{field}");
    }
    assert_eq!(seq, shop.db.latest_seq().unwrap());
    let credit = shop.gift(return_pot("CM-1")).unwrap();
    assert_eq!(credit.open_amount, Decimal::new(-2795, 2));
    assert_eq!(credit.revenue_account.as_str(), "4900");
    assert!(credit.lines[0].description.contains("Terracotta pot"));
    let seq = shop.db.latest_seq().unwrap();
    assert_eq!(shop.gift(return_pot("CM-1")).unwrap(), credit);
    assert!(shop.gift(return_pot("CM-again")).is_err());
    assert_eq!(seq, shop.db.latest_seq().unwrap());
    let ws = shop.books();
    let stock = list_stock(&ws, date()).unwrap();
    assert!(stock.reconciles_to_gl);
    assert_eq!(stock.total_stock_value, Decimal::from(11));
    let report = list_customer_invoices(&ws, date()).unwrap();
    assert!(report.reconciles_to_gl);
    let sale = report
        .invoices
        .iter()
        .find_map(|i| i.counter_sale.as_ref())
        .unwrap();
    assert_eq!(
        json!(sale.returns),
        json!([{"credit_id":"CM-1","date":date(),"line_no":1,"quantity":"1"}])
    );
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    for (account, cents) in [
        ("1150", 7095),
        ("1200", -2795),
        ("2200", -300),
        ("4000", -4000),
        ("5000", 1800),
    ] {
        assert_eq!(
            trial.account_debit_minus_credit(account),
            Decimal::new(cents, 2),
            "{account}"
        );
    }
    let mut second = return_pot("CM-2");
    second["source_receipt_line"] = json!(2);
    second["rma_restock"]["part_id"] = json!("BLUE-12");
    second["amount"] = json!("40");
    second["tax_amount"] = json!("3.00");
    let credit = shop.gift(second).unwrap();
    assert_eq!(credit.open_amount, Decimal::from(-43));
    assert_eq!(credit.revenue_account.as_str(), "4000");
    assert_eq!(
        list_stock(&ws, date()).unwrap().total_stock_value,
        Decimal::from(29)
    );
}

#[test]
fn a_missing_second_item_or_rejected_payment_leaves_the_entire_sale_unposted() {
    let shop = garden();
    let seq = shop.db.latest_seq().unwrap();
    for (field, value) in [
        ("part_id", json!("MISSING")),
        ("storage_location", json!("Patio")),
        ("quantity", json!("2")),
        ("unit_price", json!("39.99")),
        ("plant", json!("OTHER")),
        ("serial_no", json!("123")),
    ] {
        let mut req = pots();
        req["lines"][1][field] = value;
        assert!(shop.sell(req).is_err(), "{field}");
    }
    let mut empty = pots();
    empty["lines"] = json!([]);
    empty["amount_paid"] = json!("0");
    assert!(shop.sell(empty).is_err());
    let mut duplicate = pots();
    duplicate["lines"][1] = duplicate["lines"][0].clone();
    duplicate["lines"][1]["unit_price"] = json!("40.00");
    assert!(shop.sell(duplicate).is_err());
    assert_eq!(seq, shop.db.latest_seq().unwrap());
    shop.db.with_writer_tx(|tx| {
        tx.execute_batch("CREATE TRIGGER decline BEFORE INSERT ON events WHEN NEW.event_type = 'ar.receipt_posted' BEGIN SELECT RAISE(ABORT, 'declined'); END")?;
        Ok(())
    }).unwrap();
    assert!(
        shop.sell(pots())
            .unwrap_err()
            .to_string()
            .contains("declined")
    );
    assert_eq!(seq, shop.db.latest_seq().unwrap());
}

#[test]
fn store_credit_covers_both_items_before_the_balance_is_counted_as_cash() {
    let shop = Shop::with_store_credit();
    let mut purchase = pots();
    purchase["lines"] = json!([
        {"part_id":"FF-R","storage_location":"Counter 3","quantity":"1","unit_price":"24.00"},
        {"part_id":"TUBE","storage_location":"Counter 3","quantity":"1","unit_price":"12.45"}
    ]);
    purchase["payment"] = json!("cash");
    purchase["amount_paid"] = json!("39.18");
    purchase["credit"] = json!({
        "credit_id":"CM-LIGHT", "customer_id":"NELL", "customer_name":"Nell West",
        "available":"25.98", "amount":"25.98"
    });
    purchase["cash_tendered"] = json!("20.00");
    let invoice = shop.sell(purchase.clone()).unwrap();
    assert_eq!(invoice.activity.len(), 2);
    assert_eq!(invoice.amount_credited, Decimal::new(2598, 2));
    assert_eq!(invoice.amount_paid, Decimal::new(1320, 2));
    let ws = shop.books();
    let receipt = receipt_text(&ws, &invoice.invoice_id, false);
    for text in ["25.98 USD", "13.20 USD", "20.00 USD", "6.80 USD"] {
        assert!(receipt.contains(text), "{text}");
    }
    let trial = build_finance_engine(&ws)
        .unwrap()
        .trial_balance(ws.store(), ws.company(), date())
        .unwrap();
    assert_eq!(
        trial.account_debit_minus_credit("1120"),
        Decimal::new(1320, 2)
    );
    let seq = shop.db.latest_seq().unwrap();
    assert_eq!(shop.sell(purchase).unwrap(), invoice);
    assert_eq!(shop.db.latest_seq().unwrap(), seq);
}

#[test]
fn identical_items_on_a_receipt_keep_their_own_serial_lot_and_cost() {
    let shop = Shop::open(1);
    let mut request = pots();
    request["tax_rate"] = json!("10");
    request["amount_paid"] = json!("22.10");
    request["lines"] = json!([]);
    for (lot, serial, shelf, cost) in [("L-A", "R1", "West", 6), ("L-B", "R2", "East", 7)] {
        shop.stock(
            MovementRequest::goods_receipt_po(
                "BIKES",
                "SHOP",
                shelf,
                "FF-R",
                Qty::each(1),
                Decimal::from(cost),
                date(),
                "PO-14",
            )
            .with_lot(lot)
            .with_serial(serial),
        );
        request["lines"].as_array_mut().unwrap().push(json!({
            "part_id":"FF-R", "storage_location":shelf, "lot_id":lot, "serial_no":serial,
            "quantity":"1", "unit_price":"10.05"
        }));
    }
    let mut wrong = request.clone();
    wrong["lines"][1] = wrong["lines"][0].clone();
    assert!(shop.sell(wrong).is_err());
    let paid = shop.sell(request).unwrap();
    assert_eq!(paid.tax_amount, Decimal::new(200, 2));
    let ws = shop.books();
    let gift = receipt_text(&ws, &paid.invoice_id, true);
    for text in ["Lot L-A", "Serial R1", "Lot L-B", "Serial R2"] {
        assert!(gift.contains(text), "{text}");
    }
    let mut back = return_pot("CM-2");
    back["source_receipt_line"] = json!(2);
    back["rma_restock"]["part_id"] = json!("FF-R");
    back["amount"] = json!("10.05");
    back["tax_amount"] = json!("1.00");
    let credit = shop.gift(back.clone()).unwrap();
    let description = &credit.lines[0].description;
    assert!(description.contains("Serial R2") && description.contains("Lot L-B"));
    assert!(!description.contains("Serial R1"));
    let ledger = StockLedger::project(ws.store(), ws.company()).unwrap();
    assert!(ledger.active_serial_position(&"R1".into()).is_none());
    let returned = ledger.active_serial_position(&"R2".into()).unwrap();
    assert_eq!(returned.key.storage_location.as_str(), "East");
    assert_eq!(returned.key.lot_id.as_ref().unwrap().as_str(), "L-B");
    assert_eq!(
        list_stock(&ws, date()).unwrap().total_stock_value,
        Decimal::new(1825, 2)
    );
    back["credit_id"] = json!("CM-1");
    assert!(shop.gift(back.clone()).is_err());
    back["source_receipt_line"] = json!(1);
    shop.gift(back).unwrap();
    assert_eq!(
        list_stock(&ws, date()).unwrap().total_stock_value,
        Decimal::new(2425, 2)
    );
}

#[test]
fn two_tills_competing_for_the_last_pot_share_no_partial_sale() {
    let shop = garden();
    let barrier = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        ["RCPT-A", "RCPT-B"]
            .map(|id| {
                let (shop, barrier) = (&shop, &barrier);
                scope.spawn(move || {
                    let mut req = pots();
                    req["receipt_id"] = json!(id);
                    barrier.wait();
                    shop.sell(req)
                })
            })
            .map(|job| job.join().unwrap())
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let ws = shop.books();
    assert!(list_stock(&ws, date()).unwrap().total_stock_value.is_zero());
    let report = list_customer_invoices(&ws, date()).unwrap();
    assert!(report.reconciles_to_gl);
    assert_eq!(report.invoices.len(), 1);
    assert_eq!(report.invoices[0].amount_paid, Decimal::new(7095, 2));
}
