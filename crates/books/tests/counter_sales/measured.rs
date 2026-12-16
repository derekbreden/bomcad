use super::*;
use bomcad_erp_core::Unit;
use bomcad_ledger::service::opening::post_opening_stock;

fn fabric_shop(cost: &str) -> Shop {
    let shop = Shop::empty("Meadow Fabric & Trim");
    post_opening_stock(
        &shop.db,
        LedgerCaller {
            actor: &Actor::system_admin("Noor"),
            is_agent: false,
        },
        from_value(json!({
            "company":"BIKES", "plant":"BIKES-01", "posting_date":date(), "rows":[
                {"part_id":"LINEN", "name":"Slate blue linen", "storage_location":"Wall",
                 "unit":"yd", "qty":"3.75", "unit_cost":cost, "sell_price":"12.75"},
                {"part_id":"BUTTON", "name":"Shell button", "storage_location":"Tray",
                 "unit":"ea", "qty":"3", "unit_cost":"0.25", "sell_price":"1.20"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    shop
}

fn cuts() -> Value {
    json!({
        "company":"BIKES", "plant":"BIKES-01", "receipt_id":"RCPT-1083", "date":date(),
        "currency":"USD", "tax_rate":"0", "amount_paid":"31.08", "payment":"card",
        "confirmed":true, "lines":[
            {"part_id":"LINEN","storage_location":"Wall","quantity":"1.500000","unit_price":"12.75"},
            {"part_id":"LINEN","storage_location":"Wall","quantity":"0.75","unit_price":"12.75"},
            {"part_id":"BUTTON","storage_location":"Tray","quantity":"2","unit_price":"1.20"}
        ]
    })
}

fn returned(id: &str, qty: &str, amount: &str) -> Value {
    json!({
        "company":"BIKES","source_receipt_id":"RCPT-1083","source_receipt_line":1,
        "credit_id":id,"date":date(),"customer_id":"NELL","customer_name":"Nell West",
        "confirmed":true,"amount":amount,
        "rma_restock":{"part_id":"LINEN","quantity":qty,"destination":"fg"}
    })
}

fn stock(ws: &BooksWorkspace, yards: Decimal, cents: i64) {
    let report = list_stock(ws, date()).unwrap();
    assert!(report.reconciles_to_gl);
    assert_eq!(report.total_stock_value, Decimal::new(cents, 2));
    assert_eq!(report.total_units, Decimal::ONE);
    assert_eq!(report.measured_quantities[&Unit::Yd], yards);
    let fabric = report
        .positions
        .iter()
        .find(|p| p.part_id.as_str() == "LINEN")
        .unwrap();
    assert_eq!((fabric.on_hand, fabric.base_unit), (yards, Unit::Yd));
}

#[test]
fn two_cuts_share_a_receipt_but_each_can_only_be_returned_up_to_its_own_length() {
    let shop = fabric_shop("4.13");
    let mut fractional_button = cuts();
    fractional_button["lines"][2]["quantity"] = json!("2.5");
    fractional_button["amount_paid"] = json!("31.68");
    let before = shop.db.latest_seq().unwrap();
    assert!(shop.sell(fractional_button).is_err());
    assert_eq!(shop.db.latest_seq().unwrap(), before);

    let sale = shop.sell(cuts()).unwrap();
    assert_eq!(sale.amount_paid, Decimal::new(3108, 2));
    let ws = shop.books();
    stock(&ws, Decimal::new(15, 1), 644);
    let paper = |gift| receipt_text(&ws, &sale.invoice_id, gift);
    for gift in [true, false] {
        let text = paper(gift);
        assert!(!text.contains("Line 3"), "{text}");
        for label in ["1.5 yd", "0.75 yd", "Line 1", "Line 2", "Shell button"] {
            assert!(text.contains(label), "{text}");
        }
        for price in ["12.75", "19.12", "9.56", "31.08 USD"] {
            assert_eq!(text.contains(price), !gift, "{text}");
        }
    }
    let credit = shop.gift(returned("CM-51", "0.375", "4.78")).unwrap();
    assert_eq!(credit.returned_unit, Some(Unit::Yd));
    assert_eq!(credit.lines[0].quantity, Decimal::new(375, 3));
    assert_eq!(credit.lines[0].unit_price, Decimal::new(1275, 2));
    let memo = document_text(&ws, &credit.invoice_id, "invoice");
    for label in ["0.375 yd", "RCPT-1083", "Line 1", "12.75", "4.78 USD"] {
        assert!(memo.contains(label), "{memo}");
    }
    stock(&ws, Decimal::new(1875, 3), 799);
    for gift in [true, false] {
        let text = paper(gift);
        for label in ["1.5 yd", "0.375 yd returned", "1.125 yd remaining"] {
            assert_eq!(text.matches(label).count(), 1, "{text}");
        }
        for private in ["CM-51", "Nell West", "4.78 USD"] {
            assert!(!text.contains(private), "{text}");
        }
    }
    let before = shop.db.latest_seq().unwrap();
    assert!(shop.gift(returned("CM-52", "1.125001", "14.34")).is_err());
    assert_eq!(shop.db.latest_seq().unwrap(), before);
    shop.gift(returned("CM-52", "1.125", "14.34")).unwrap();
    assert!(shop.gift(returned("CM-53", "0.75", "9.56")).is_err());
    assert_eq!(paper(true).matches("Returned in full").count(), 1);
    stock(&ws, Decimal::from(3), 1264);
    let history = |limit| {
        list_movements(
            &shop.db,
            LedgerCaller {
                actor: &Actor::system_admin("Noor"),
                is_agent: false,
            },
            &ListMovementsQuery {
                company: Some("BIKES".into()),
                part_id: Some("LINEN".into()),
                limit: Some(limit),
                ..Default::default()
            },
        )
        .unwrap()
    };
    for limit in [1, 4] {
        let report = history(limit);
        let rows = report["movements"].as_array().unwrap();
        assert_eq!(rows.len(), limit);
        for (row, qty) in rows.iter().zip([1125, 375, -750, -1500]) {
            assert_eq!(row["unit"], "yd");
            assert_eq!(
                from_value::<Decimal>(row["qty"].clone()).unwrap(),
                Decimal::new(qty, 3)
            );
            assert_eq!(row["counter_receipt"]["id"], sale.invoice_id);
            assert_eq!(row["counter_receipt"]["date"], json!(date()));
        }
    }
}

#[test]
fn a_small_cut_can_return_even_when_its_share_of_stock_cost_rounds_to_zero() {
    let shop = fabric_shop("0.01");
    shop.sell(cuts()).unwrap();
    let ws = shop.books();
    stock(&ws, Decimal::new(15, 1), 26);
    shop.gift(returned("CM-51", "0.125", "1.59")).unwrap();
    stock(&ws, Decimal::new(1625, 3), 26);
    shop.gift(returned("CM-52", "1.375", "17.53")).unwrap();
    stock(&ws, Decimal::from(3), 28);
    let report = list_customer_invoices(&ws, date()).unwrap();
    assert!(report.reconciles_to_gl);
    assert_eq!(report.total_open_invoices, Decimal::new(-1912, 2));
}

#[test]
fn the_last_half_yard_keeps_the_original_price_and_the_last_penny() {
    let shop = fabric_shop("2");
    let mut sale = cuts();
    sale["lines"] = json!([
        {"part_id":"LINEN","storage_location":"Wall","quantity":"1","unit_price":"5.01"}
    ]);
    sale["amount_paid"] = json!("5.01");
    shop.sell(sale).unwrap();
    let ws = shop.books();
    for (id, price) in [("CM-1", "2.50"), ("CM-2", "2.51")] {
        let credit = shop.gift(returned(id, "0.5", price)).unwrap();
        assert_eq!(credit.lines[0].unit_price, Decimal::new(501, 2));
        let memo = document_text(&ws, id, "invoice");
        assert!(memo.lines().any(|line| line == price), "{memo}");
        assert!(memo.contains("5.01") && memo.contains("0.5 yd"), "{memo}");
    }
    let report = list_customer_invoices(&ws, date()).unwrap();
    assert!(report.reconciles_to_gl);
    assert_eq!(report.total_open_invoices, Decimal::new(-501, 2));
}

#[test]
fn a_unit_change_cannot_turn_a_return_in_yards_into_meters() {
    let shop = fabric_shop("4.13");
    shop.sell(cuts()).unwrap();
    shop.db
        .with_writer_tx(|tx| {
            let mut item = MasterStore::get::<ItemRecord>(tx, "LINEN")?.unwrap();
            item.data.base_unit = Unit::M;
            MasterStore::update(tx, &item.data, item.version)?;
            Ok(())
        })
        .unwrap();
    let before = shop.db.latest_seq().unwrap();
    let err = shop.gift(returned("CM-1", "0.375", "4.78")).unwrap_err();
    assert!(err.to_string().contains("receipt uses yd"), "{err}");
    assert_eq!(shop.db.latest_seq().unwrap(), before);
}
