use super::*;
use bomcad_erp_core::{Actor, Role, Unit};

struct Shop {
    db: TenantDb,
    rep: Actor,
}

impl Shop {
    fn new() -> Self {
        let db = TenantDb::open_in_memory().unwrap();
        let company:CompanyRecord=decode(json!({"company_code":"US01","legal_name":"Midwest","business_profile":"enterprise_mfg","base_currency":"USD"})).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &company)?;
            Ok(())
        })
        .unwrap();
        let rep = Actor {
            id: "shari".into(),
            display_name: "Shari".into(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: vec![],
        };
        Self { db, rep }
    }
    fn order(&self, id: &str, currency: &str) {
        let order: SalesOrderRecord=decode(json!({
            "id":id,"company":"US01","plant_id":"MAIN","customer_id":"C1","order_date":"2026-04-02",
            "currency": currency, "status":"partially_shipped",
            "lines":[{"line_no":1,"item_id":"PART","description":"Bracket","unit":Unit::Ea,"qty_ordered":"10","qty_shipped":"3","unit_price":"25.00",
                "configuration_json":{"quote_id":"Q1","estimated_unit_cost":"10.50","study":{"materialCost":105}}}]
        })).unwrap();
        self.db
            .with_writer_tx(|tx| {
                MasterStore::create(tx, &order)?;
                Ok(())
            })
            .unwrap();
    }
    fn caller(&self) -> SalesOrdersCaller<'_> {
        SalesOrdersCaller {
            actor: &self.rep,
            is_agent: false,
        }
    }
    fn get(&self, id: &str) -> OrderMargin {
        order_margin(&self.db, self.caller(), id, MarginQuery { company: None }).unwrap()
    }
    fn save(&self, id: &str, mut command: Value) -> Result<OrderMargin> {
        command["company"] = json!("US01");
        if command.get("expected_version").is_none() {
            command["expected_version"] = json!(self.get(id).version);
        }
        change_order_margin(&self.db, self.caller(), id, decode(command)?)
    }
    fn event(&self, kind: &str, id: &str, event: &str, payload: Value) {
        self.db
            .append(&[EventEnvelope::new(
                "US01", None, "bob", "books", kind, id, event, payload,
            )])
            .unwrap();
    }
    fn receivable(&self, id: &str, kind: &str, grand: &str) {
        self.event("ar",id,"ar.invoice_posted",json!({
            "invoice_id":id, "journal_entry_id":format!("JE-{id}"), "kind":kind,
            "posting_date":"2026-04-03","due_date":"2026-05-03","counterparty_name":"Northstar",
            "counterparty_tax_id":"", "control_account":"1200","currency":"USD",
            "functional_currency":"USD","booking_fx_rate":"1","grand_total":grand, "functional_grand_total":grand
        }));
    }
    fn invoice(&self, id: &str, customer: &str, quantity: &str) {
        self.receivable(id, "standard", "78.75");
        self.event("books_invoice",id,"books.invoice_recorded",json!({
            "invoice_id":id,"customer_id":customer,"date":"2026-04-03","subtotal":"75","grand_total":"78.75",
            "lines":[{"part_id":"PART","quantity":quantity}]
        }));
    }
}

#[test]
fn repeat_quote_checks_delivered_units_and_keeps_freight_once_per_batch() {
    use crate::orders_service::quotes::create_quote;
    use bomcad_master::ItemRecord;
    let shop = Shop::new();
    shop.order("SO1", "USD");
    let item: ItemRecord = decode(json!({
        "id":"PART","company":"US01","sku":"PART","name":"Bracket","kind":"purchased",
        "base_unit":"ea","standard_unit_cost_6dp":"10.50","default_sell_price":"25"
    })).unwrap();
    shop.db.with_writer_tx(|tx| {
        MasterStore::create(tx, &item)?;
        let mut row = MasterStore::get::<SalesOrderRecord>(tx,"SO1")?.unwrap();
        row.data.lines[0].configuration_json = None;
        MasterStore::update(tx,&row.data,row.version)?;
        Ok(())
    }).unwrap();
    shop.invoice("INV1", "C1", "3");
    shop.save("SO1", json!({"action":"link","document_id":"INV1"})).unwrap();
    let quote = |customer: &str, amount: &str| {
        let request = decode(json!({
            "company":"US01","customer_id":customer,"title":"More brackets",
            "lines":[{"line_no":10,"item_id":"PART","description":"Bracket","unit":"ea",
                "qty":"6","unit_price":"25","line_total":"150","configuration_json":{
                    "repeat_order_id":"SO1","repeat_line_no":1,"estimated_unit_cost":"0",
                    "repeat_cost":{"quantity":"3","amount":amount},"additional_batch_cost":"13.86"
                }}]
        })).unwrap();
        create_quote(&shop.db,shop.caller(),request)
    };
    let cost = shop.save("SO1",json!({"action":"record","category":"goods","reference":"Bill 1",
        "date":"2026-04-02","amount":"33.66","line_no":1})).unwrap();
    assert_eq!(cost.lines[0].delivered_cost, Some(Decimal::new(3366,2)));
    assert!(quote("C1","33.66").is_err());
    shop.db.with_writer_tx(|tx| {
        let mut row = MasterStore::get::<SalesOrderRecord>(tx,"SO1")?.unwrap();
        row.data.lines[0].qty_ordered = Decimal::from(3);
        row.data.status = bomcad_master::SalesOrderStatus::Shipped;
        MasterStore::update(tx,&row.data,row.version)?;
        Ok(())
    }).unwrap();
    let margin = shop.save("SO1",json!({"action":"record","category":"freight","reference":"UPS7",
        "date":"2026-04-02","amount":"13.86"})).unwrap();
    assert_eq!(margin.lines[0].delivered_cost, Some(Decimal::new(3366,2)));
    assert!(quote("C1","33.65").is_err());
    assert!(quote("C2","33.66").is_err());
    let next = quote("C1","33.66").unwrap();
    let line = &next.data["quote"]["lines"][0];
    assert_eq!(line["configuration_json"]["estimated_unit_cost"],"13.530000");
    assert_eq!(line["unit_price"],"25");
    assert_eq!(shop.get("SO1").contribution, Some(Decimal::new(2748,2)));
}

#[test]
fn missing_goods_are_costed_only_once_and_corrections_leave_books_intact() {
    let shop = Shop::new();
    shop.order("SO1", "USD");
    let view = shop.get("SO1");
    assert_eq!(view.estimated_margin, Some(Decimal::from(145)));
    assert_eq!(view.delivered_estimate, Some(Decimal::new(435, 1)));
    assert!(view.materials_only && view.can_invoice);
    assert!(view.contribution.is_none());
    shop.invoice("INV1", "C1", "3");
    let billed = shop
        .save("SO1", json!({"action":"link","document_id":"INV1"}))
        .unwrap();
    assert!(!billed.can_invoice);
    assert!(billed.contribution.is_none());
    let cost = json!({"action":"record","category":"goods","reference":"Bill 1","date":"2026-04-02","amount":"33.66","line_no":1});
    let costed = shop.save("SO1", cost.clone()).unwrap();
    assert_eq!(costed.contribution, Some(Decimal::new(4134, 2)));
    let mut duplicate = cost;
    duplicate["reference"] = json!("Bill 2");
    assert!(shop.save("SO1", duplicate).is_err());
    let charge = json!({"action":"record","category":"freight","reference":"BILL   1","date":"2026-04-02","amount":"2"});
    assert!(shop.save("SO1", charge).is_err());
    let freight=shop.save("SO1",json!({"action":"record","category":"freight","reference":"UPS7","date":"2026-04-02","amount":"13.86"})).unwrap();
    assert_eq!(freight.contribution, Some(Decimal::new(2748, 2)));
    let id = freight
        .entries
        .iter()
        .find(|e| e.kind == "freight")
        .unwrap()
        .entry_id
        .unwrap();
    let undo = json!({"action":"remove","entry_id":id});
    let removed = shop.save("SO1", undo.clone()).unwrap();
    assert_eq!(removed.contribution, costed.contribution);
    assert!(shop.save("SO1", undo).is_err());
    assert_eq!(
        events(
            &shop.db,
            &CompanyCode::new("US01"),
            "books_invoice",
            None,
            None
        )
        .unwrap()
        .len(),
        1
    );
    assert_eq!(removed.version, 4);
}

#[test]
fn customer_currency_and_document_ownership_limit_what_can_be_linked() {
    let shop = Shop::new();
    shop.order("SO1", "USD");
    shop.order("SO2", "USD");
    shop.order("FX", "CAD");
    shop.invoice("INV1", "C1", "4");
    shop.invoice("INV2", "OTHER", "3");
    assert!(shop.get("FX").available.is_empty());
    assert!(!shop.get("FX").can_invoice);
    assert_eq!(shop.get("SO1").available.len(), 1);
    let link = json!({"action":"link","document_id":"INV1"});
    let review = shop.save("SO1", link.clone()).unwrap();
    assert!(!review.can_invoice);
    assert!(review.lines[0].billing.is_none());
    assert!(!review.gaps.is_empty());
    assert!(review.contribution.is_none());
    assert!(shop.save("SO2", link).is_err());
    assert!(
        shop.save("SO2", json!({"action":"link","document_id":"INV2"}))
            .is_err()
    );
    assert!(
        shop.save(
            "SO2",
            json!({"action":"remove","entry_id":review.entries[0].entry_id})
        )
        .is_err()
    );
    assert!(matches!(
        shop.save(
            "SO1",
            json!({"action":"remove","entry_id":review.entries[0].entry_id,"expected_version":0})
        ),
        Err(Error::Conflict(_))
    ));
}

#[test]
fn an_exchange_keeps_the_scrapped_cost_and_counts_the_replacement_once() {
    let shop = Shop::new();
    shop.order("SO1", "USD");
    shop.invoice("INV1", "C1", "3");
    shop.save("SO1", json!({"action":"link","document_id":"INV1"}))
        .unwrap();
    shop.save("SO1",json!({"action":"record","category":"goods","reference":"Bill","date":"2026-04-02","amount":"30","line_no":1})).unwrap();
    shop.event("books_invoice","CR1","books.credit_recorded",json!({"invoice":{
        "invoice_id":"CR1","customer_id":"C1","date":"2026-04-04","subtotal":"0","grand_total":"0","lines":[]
    }}));
    for (event, reference, value) in [
        ("stock.rma_restocked", "RMA:CR1", "10"),
        ("stock.rma_scrapped", "RMA-SCRAP:CR1", "10"),
        ("stock.issued", "RMA-REPL:CR1", "11.25"),
        ("stock.issued", "RMA-REPL:OTHER", "23"),
    ] {
        shop.event("stock","PART",event,json!({"reference":reference,"currency":"USD","posting_date":"2026-04-04","total_value":value}));
    }
    let view = shop
        .save("SO1", json!({"action":"link","document_id":"CR1"}))
        .unwrap();
    assert_eq!(view.return_cost_change, Decimal::new(1125, 2));
    assert_eq!(view.contribution, Some(Decimal::new(3375, 2)));
    assert!(view.credits.is_zero());
}

#[test]
fn goods_a_return_received_in_sales_count_against_the_credit_that_covers_them() {
    let shop = Shop::new();
    shop.order("SO1", "USD");
    shop.invoice("INV1", "C1", "3");
    shop.save("SO1", json!({"action":"link","document_id":"INV1"}))
        .unwrap();
    shop.event("books_invoice","CR2","books.credit_recorded",json!({"invoice":{
        "invoice_id":"CR2","customer_id":"C1","date":"2026-04-04","subtotal":"0","grand_total":"0","lines":[],
        "rma_id":"RMA-00001"
    }}));
    for (event, reference, value) in [
        ("stock.rma_restocked", "RMA:RMA-00001", "10"),
        ("stock.rma_scrapped", "RMA-SCRAP:RMA-00001", "4"),
        ("stock.rma_restocked", "RMA:RMA-00002", "99"),
    ] {
        shop.event("stock","PART",event,json!({"reference":reference,"currency":"USD","posting_date":"2026-04-04","total_value":value}));
    }
    let view = shop
        .save("SO1", json!({"action":"link","document_id":"CR2"}))
        .unwrap();
    assert_eq!(view.return_cost_change, Decimal::new(-6, 0));
    let returned: Vec<_> = view
        .entries
        .iter()
        .filter(|e| e.kind == "restocked" || e.kind == "scrapped")
        .collect();
    assert_eq!(returned.len(), 2);
    assert!(returned.iter().all(|e| e.reference == "CR2"));
}

#[test]
fn staff_permissions_and_shop_scope_apply_before_costs_are_exposed() {
    let mut shop = Shop::new();
    shop.order("SO1", "USD");
    let command = || {
        decode(json!({"action":"record","company":"US01","expected_version":0,"category":"labor","reference":"Timesheet","date":"2026-04-02","amount":"12"})).unwrap()
    };
    let agent = SalesOrdersCaller {
        is_agent: true,
        ..shop.caller()
    };
    assert!(matches!(
        change_order_margin(&shop.db, agent, "SO1", command()),
        Err(Error::Forbidden(_))
    ));
    shop.rep.roles = vec![Role::WarehouseOperator];
    assert!(!shop.get("SO1").can_edit);
    assert!(matches!(
        change_order_margin(&shop.db, shop.caller(), "SO1", command()),
        Err(Error::Forbidden(_))
    ));
    shop.rep.allowed_plants = vec!["OTHER".into()];
    assert!(matches!(
        order_margin(
            &shop.db,
            shop.caller(),
            "SO1",
            MarginQuery { company: None }
        ),
        Err(Error::Forbidden(_))
    ));
}

#[test]
fn spending_existing_store_credit_pays_the_invoice_without_discounting_the_new_sale() {
    let shop = Shop::new();
    shop.order("SO1", "USD");
    shop.invoice("INV1", "C1", "3");
    shop.event("books_invoice","CASH1","books.invoice_recorded",json!({
        "invoice_id":"CASH1","customer_id":"C1","date":"2026-04-03","subtotal":"75","grand_total":"75",
        "counter_sale":{"receipt":"TILL-4"},"lines":[{"part_id":"PART","quantity":"3"}]
    }));
    shop.event(
        "books_invoice",
        "STORE",
        "books.credit_recorded",
        json!({"invoice":{
            "invoice_id":"STORE","customer_id":"C1","date":"2026-04-02","status":"credit_open",
            "subtotal":"-25","grand_total":"-25","lines":[]
        }}),
    );
    shop.receivable("STORE", "credit_note", "25");
    shop.event(
        "ar",
        "INV1",
        "ar.credit_note_applied",
        json!({"application_id":"APP1","credit_note_id":"STORE","target_invoice_id":"INV1","amount":"25",
            "functional_amount":"25", "currency":"USD", "functional_currency":"USD", "apply_date":"2026-04-06"}),
    );
    let view = shop
        .save("SO1", json!({"action":"link","document_id":"INV1"}))
        .unwrap();
    assert_eq!(view.invoiced, Decimal::from(75));
    let billing = view.lines[0].billing.as_ref().unwrap();
    assert_eq!(billing.delivered, Decimal::from(3));
    assert_eq!(billing.invoice_ids, BTreeSet::from(["INV1".to_owned()]));
    let invoice = view
        .entries
        .iter()
        .find_map(|entry| entry.receivable.as_ref())
        .unwrap();
    assert_eq!(invoice.total, Decimal::new(7875, 2));
    assert_eq!(invoice.open_amount, Decimal::new(5375, 2));
    assert_eq!(invoice.due_date.to_string(), "2026-05-03");
    assert_eq!(invoice.credits[0].reference, "STORE");
    assert_eq!(invoice.credits[0].amount, Decimal::from(25));
    assert!(view.credits.is_zero() && view.gaps.is_empty());
    assert!(
        !view
            .available
            .iter()
            .any(|entry| entry.reference == "CASH1")
    );
}

#[test]
fn customer_payments_and_refunds_follow_their_documents_without_increasing_margin() {
    let shop = Shop::new();
    shop.order("SO1", "USD");
    shop.invoice("INV1", "C1", "3");
    shop.invoice("OTHER", "C1", "3");
    shop.receivable("RET", "credit_note", "10.50");
    shop.event(
        "books_invoice",
        "RET",
        "books.credit_recorded",
        json!({"invoice":{
            "invoice_id":"RET","customer_id":"C1","date":"2026-04-04","status":"refunded",
            "subtotal":"-10","grand_total":"-10.50","lines":[]
        }}),
    );
    for id in ["INV1", "RET"] {
        shop.save("SO1", json!({"action":"link","document_id":id}))
            .unwrap();
    }
    shop.save("SO1",json!({"action":"record","category":"goods","reference":"PARTS","date":"2026-04-02","amount":"33","line_no":1})).unwrap();
    for (doc, event, reference, amount) in [
        ("INV1", "ar.receipt_posted", "DEP-1", "10.00"),
        ("INV1", "ar.receipt_posted", "DEP-2", "68.75"),
        ("OTHER", "ar.receipt_posted", "UNRELATED", "32.00"),
        ("RET", "ar.credit_note_refunded", "BANK-1", "10.50"),
    ] {
        shop.event("ar",doc,event,json!({
            "invoice_id":doc, "settlement_id":reference,"journal_entry_id":format!("JE-{reference}"),
            "settlement_date":"2026-04-05","currency":"USD","functional_currency":"USD",
            "amount":amount,"settlement_fx_rate":"1","booked_functional_amount":amount,
            "cash_functional_amount":amount,"realized_fx_gain_loss":"0"
        }));
    }
    let result = shop.get("SO1");
    assert_eq!(result.contribution, Some(Decimal::from(32)));
    let invoice = result
        .entries
        .iter()
        .find_map(|entry| entry.receivable.as_ref())
        .unwrap();
    assert!(invoice.open_amount.is_zero());
    assert!(invoice.credits.is_empty());
    let receipts: Vec<_> = result
        .entries
        .iter()
        .filter(|e| e.kind == "receipt")
        .collect();
    assert_eq!(receipts.len(), 2);
    assert!(
        receipts
            .iter()
            .all(|e| e.detail == "INV1" && e.entry_id.is_none())
    );
    assert_eq!(
        receipts.iter().map(|e| e.amount).sum::<Decimal>(),
        Decimal::new(7875, 2)
    );
    let refund = result.entries.iter().find(|e| e.kind == "refund").unwrap();
    assert_eq!(refund.amount, Decimal::new(-1050, 2));
    assert_eq!(refund.reference, "BANK-1");
}

#[test]
fn repeated_service_items_do_not_imply_which_visit_was_billed() {
    let shop = Shop::new();
    shop.order("SO1", "USD");
    shop.db
        .with_writer_tx(|tx| {
            let mut row = MasterStore::get::<SalesOrderRecord>(tx, "SO1")?.unwrap();
            let mut second = row.data.lines[0].clone();
            second.line_no = 2;
            row.data.lines.push(second);
            MasterStore::update(tx, &row.data, row.version)?;
            Ok(())
        })
        .unwrap();
    shop.invoice("INV1", "C1", "3");
    let view = shop
        .save("SO1", json!({"action":"link","document_id":"INV1"}))
        .unwrap();
    assert!(view.lines.iter().all(|line| line.billing.is_none()));
    assert!(
        view.entries
            .iter()
            .any(|e| e.reference == "INV1" && e.receivable.is_some())
    );
}

#[test]
fn a_counter_pickup_and_its_return_belong_only_to_the_original_order() {
    let shop = Shop::new();
    shop.order("SO1", "USD");
    shop.order("SO2", "USD");
    shop.receivable("RCPT", "standard", "78.75");
    shop.event("books_invoice", "RCPT", "books.invoice_recorded", json!({
        "invoice_id":"RCPT","customer_id":"C1","date":"2026-04-03","subtotal":"75","grand_total":"78.75",
        "counter_sale":{"pickup":{"order_id":"SO1","line_no":1,"shipment_id":"SHIP1","order_version":1}},
        "lines":[{"part_id":"PART","quantity":"3"}]
    }));
    shop.event(
        "ar",
        "RCPT",
        "ar.receipt_posted",
        json!({
            "invoice_id":"RCPT","settlement_id":"PICKUP","journal_entry_id":"JE-PICKUP",
            "settlement_date":"2026-04-03","currency":"USD","functional_currency":"USD",
            "amount":"78.75","settlement_fx_rate":"1","booked_functional_amount":"78.75",
            "cash_functional_amount":"78.75","realized_fx_gain_loss":"0"
        }),
    );
    shop.invoice("OTHER", "C1", "3");
    assert!(
        shop.save("SO1", json!({"action":"link","document_id":"OTHER"}))
            .is_err()
    );
    let order = shop.get("SO1");
    assert!(!order.can_invoice);
    assert_eq!(order.invoiced, Decimal::from(75));
    let receipt = order
        .entries
        .iter()
        .find(|e| e.reference == "RCPT")
        .unwrap();
    assert!(receipt.entry_id.is_none());
    assert!(receipt.receivable.as_ref().unwrap().open_amount.is_zero());
    assert!(order.lines[0].unbilled.is_zero());
    shop.receivable("CM-1", "credit_note", "26.25");
    shop.event(
        "books_invoice",
        "RCPT",
        "books.counter_returned",
        json!({
            "credit_id":"CM-1","quantity":"1","date":"2026-04-04"
        }),
    );
    shop.event(
        "books_invoice",
        "CM-1",
        "books.credit_recorded",
        json!({"invoice":{
            "invoice_id":"CM-1","customer_id":"C1","date":"2026-04-04","status":"credit_open",
            "subtotal":"-25","grand_total":"-26.25","lines":[{"part_id":"PART","quantity":"1"}]
        }}),
    );
    let after = shop.get("SO1");
    assert_eq!(after.credits, Decimal::from(25));
    assert!(
        after
            .entries
            .iter()
            .any(|e| e.reference == "CM-1" && e.entry_id.is_none())
    );
    assert!(shop.get("SO2").entries.is_empty());
    for doc in ["RCPT", "CM-1"] {
        assert!(
            shop.save("SO2", json!({"action":"link","document_id":doc}))
                .is_err()
        );
    }
}

#[test]
fn two_visits_with_one_service_code_keep_their_own_invoices_through_retry_and_reversal() {
    let shop = Shop::new();
    let db = std::sync::Arc::new(shop.db);
    let actor = Actor::system_admin("office");
    let caller = SalesOrdersCaller {
        actor: &actor,
        is_agent: false,
    };
    let tmp = tempfile::tempdir().unwrap();
    let company = CompanyCode::new("US01");
    let order: SalesOrderRecord = decode(json!({
        "id":"SO1","company":"US01","plant_id":"MAIN","customer_id":"C1","order_date":"2026-04-02",
        "currency":"USD","status":"partially_shipped",
        "lines":[
            {"line_no":10,"item_id":"INSTALL","description":"Kitchen","unit":"hr","qty_ordered":"2","qty_shipped":"0","unit_price":"95",
              "configuration_json":{"service_visit_id":"101"}},
            {"line_no":20,"item_id":"INSTALL","description":"Garage","unit":"hr","qty_ordered":"2","qty_shipped":"2","unit_price":"95",
              "configuration_json":{"service_visit_id":"102"}}
        ]
    })).unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &order)?;
        Ok(())
    })
    .unwrap();
    let invoice = |number: u32, version: u64, line: u32| {
        json!({
            "expected_version":version,"company":"US01","currency":"USD",
            "invoice_id":format!("INV-SO1-{number}"),"date":"2026-04-04","due_date":"2026-04-14",
            "customer_id":"C1","customer_name":"June Moreno","revenue_account":"4000","tax_amount":"0",
            "lines":[{"line_no":line,"part_id":"INSTALL","description":if line == 10 {"Kitchen (hr)"} else {"Garage (hr)"},
                "quantity":"2","unit_price":"95","is_service":true}]
        })
    };
    let post = |payload: Value| {
        post_delivery_invoice(&db, tmp.path(), caller, "SO1", decode(payload).unwrap())
    };
    let billing = |view: &OrderMargin| {
        view.lines
            .iter()
            .map(|line| {
                line.billing
                    .as_ref()
                    .unwrap()
                    .invoice_ids
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let draft = invoice(1, 0, 20);
    assert!(post(invoice(1, 0, 10)).is_err());
    let first = post(draft.clone()).unwrap();
    assert_eq!(
        billing(&first),
        [Vec::<String>::new(), vec!["INV-SO1-1".to_owned()]]
    );
    assert_eq!(first.invoiced, Decimal::from(190));
    assert!(first.entries[0].entry_id.is_none());
    assert_eq!(post(draft.clone()).unwrap().version, first.version);
    let mut undercharged = draft.clone();
    undercharged["lines"][0]["unit_price"] = json!("5");
    assert!(post(undercharged).is_err());
    let link = open(&db, caller, "SO1", Some("US01")).unwrap().records[0].id;
    assert!(
        change_order_margin(
            &db,
            caller,
            "SO1",
            MarginChange {
                change: Change::Remove { entry_id: link },
                company: "US01".into(),
                expected_version: first.version
            }
        )
        .is_err()
    );
    db.with_writer_tx(|tx| {
        let mut row = MasterStore::get::<SalesOrderRecord>(tx, "SO1")?.unwrap();
        row.data.lines[0].qty_shipped = Decimal::from(2);
        MasterStore::update(tx, &row.data, row.version)?;
        Ok(())
    })
    .unwrap();
    let second = post(invoice(2, first.version, 10)).unwrap();
    assert_eq!(billing(&second), [vec!["INV-SO1-2"], vec!["INV-SO1-1"]]);
    assert_eq!(post(draft.clone()).unwrap().invoiced, Decimal::from(380));
    let posted = events(
        &db,
        &company,
        "books_invoice",
        None,
        Some("books.invoice_recorded"),
    )
    .unwrap();
    assert_eq!(posted.len(), 2);
    let original = posted
        .iter()
        .find(|e| e.aggregate_id == "INV-SO1-1")
        .unwrap();
    FinanceEngine::new("office")
        .reverse_journal_for_company(
            db.as_ref(),
            &actor,
            &company,
            original.payload["journal_entry_id"].as_str().unwrap(),
            "2026-04-05".parse().unwrap(),
        )
        .unwrap();
    assert!(post(draft).is_err());
    let revised = order_margin(&db, caller, "SO1", MarginQuery { company: None }).unwrap();
    assert_eq!(revised.invoiced, Decimal::from(190));
    assert_eq!(revised.lines[0].unbilled, Decimal::ZERO);
    assert_eq!(revised.lines[1].unbilled, Decimal::from(2));
    let mut replacement = invoice(3, revised.version, 20);
    replacement["date"] = json!("2026-04-06");
    let fixed = post(replacement).unwrap();
    assert_eq!(billing(&fixed), [vec!["INV-SO1-2"], vec!["INV-SO1-3"]]);
    assert_eq!(fixed.invoiced, Decimal::from(380));
    assert!(!fixed.can_invoice);
}
