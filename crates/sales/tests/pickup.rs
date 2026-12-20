use std::sync::{Arc, Barrier};

use bomcad_books::{
    BooksInvoice,
    finance_service::{FinanceCaller, FinanceError, execute_books_op, open_books_workspace},
};
use bomcad_erp_core::{
    Actor, Checkpoint, CompanyCode, ErpResult, EventEnvelope, EventFilter, EventId, EventStore,
    Qty, Role,
};
use bomcad_ledger::{
    LedgerService, MovementRequest, StockLedger, inventory_service::build_tenant_ledger_policy,
};
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemKind, ItemRecord, MasterEngine, MasterStore,
    SalesOrderRecord, SalesOrderStatus,
};
use bomcad_ops::service::{
    OpsCaller, OpsOutcome, OpsServiceResult,
    transfers::{expedite_transfer, receive_transfer, ship_transfer},
};
use bomcad_platform_db::TenantDb;
use bomcad_sales::{
    SalesOrder,
    orders_service::{
        SalesOrdersCaller, SalesOrdersOutcome, SalesOrdersResult,
        fulfillment::{cancel_order, reschedule_order, ship_order},
        margin::{MarginQuery, OrderMargin, change_order_margin, order_margin},
        pickup::{hold_order, pick_up_order},
    },
    workbench::{
        WorkbenchCaller,
        diagnostics::{
            SalesOrderDiagnosticsResult, get_sales_order_diagnostics,
            get_sales_orders_readiness_summary,
        },
    },
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Value, from_value, json};

fn date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 4, 8).unwrap()
}

fn sale() -> Value {
    json!({
        "company":"BIKES", "receipt_id":"RCPT-4", "date":date(),
        "customer_id":"NELL", "line_no":1, "order_version":1,
        "part_id":"LIGHT", "plant":"SHOP", "storage_location":"Counter",
        "quantity":"1", "unit_price":"24", "currency":"USD", "tax_rate":"8.25",
        "amount_paid":"25.98", "payment":"card", "confirmed":true
    })
}

fn hold_request() -> SalesOrderRecord {
    from_value(json!({
        "id":"SO-1", "company":"BIKES", "plant_id":"SHOP", "customer_id":"NELL",
        "order_date":date(), "requested_date":date(), "status":"confirmed", "currency":"USD",
        "payment_terms_days":0,
        "lines":[{"line_no":1, "item_id":"LIGHT","description":"Rear light", "qty_ordered":"1",
            "unit":"ea", "unit_price":"24", "requested_date":date(),
            "configuration_json":{"pickup_hold":{"tax_rate":"7.5"}}}]
    }))
    .unwrap()
}

struct Shop {
    db: Arc<TenantDb>,
    dir: tempfile::TempDir,
    clerk: Actor,
}

impl Shop {
    fn new(qty: i64) -> Self {
        let shop = Self::stocked(qty);
        shop.hold("SO-1");
        shop
    }

    fn stocked(qty: i64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(dir.path().join("shop.sqlite")).unwrap());
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &from_value::<CompanyRecord>(json!({
                    "company_code":"BIKES", "legal_name":"Willow Spoke Bikes",
                    "business_profile":"smb_general", "base_currency":"USD"
                }))?,
            )?;
            MasterStore::create(
                tx,
                &from_value::<CustomerRecord>(json!({
                    "id":"NELL","company":"BIKES","code":"NELL","name":"Nell West"
                }))?,
            )?;
            MasterStore::create(
                tx,
                &from_value::<ItemRecord>(json!({
                    "id":"LIGHT","company":"BIKES","sku":"LIGHT","name":"Rear light",
                    "kind":"purchased","base_unit":"ea","standard_unit_cost_6dp":"10",
                    "default_sell_price":"29"
                }))?,
            )?;
            Ok(())
        })
        .unwrap();
        let company = CompanyCode::new("BIKES");
        let clerk = Actor::system_admin("Jo");
        let policy = build_tenant_ledger_policy(&db, &company, "stock").unwrap();
        LedgerService::post_movement(
            &*db,
            &clerk,
            &policy,
            MovementRequest::goods_receipt_po(
                "BIKES",
                "SHOP",
                "Counter",
                "LIGHT",
                Qty::each(qty),
                Decimal::new(1125, 2),
                date(),
                "PO-9",
            ),
        )
        .unwrap();
        open_books_workspace(&db, dir.path(), &company).unwrap();
        Self { db, dir, clerk }
    }

    fn two_plants(qty: i64) -> Self {
        let shop = Self::stocked(qty);
        shop.db
            .with_writer_tx(|tx| {
                for id in ["SHOP", "BACK"] {
                    MasterStore::create(
                        tx,
                        &from_value::<bomcad_master::PlantRecord>(json!({
                            "plant_id":id,"name":id,"company":"BIKES","country_iso2":"US",
                            "timezone":"America/Chicago","calendar_code":"US"
                        }))?,
                    )?;
                }
                Ok(())
            })
            .unwrap();
        shop
    }

    fn warehouse(&self) -> OpsCaller<'_> {
        OpsCaller {
            actor: &self.clerk,
            is_agent: false,
        }
    }

    fn transfer(&self, dispatch: bool) -> OpsServiceResult<OpsOutcome> {
        expedite_transfer(
            &self.db,
            self.warehouse(),
            from_value(json!({
                "company":"BIKES", "from_plant_id":"SHOP", "to_plant_id":"BACK", "part_id":"LIGHT",
                "qty":"1","storage_location":"Counter","dest_storage_location":"Dock",
                "posting_date":date(),"dispatch_now":dispatch
            }))
            .unwrap(),
        )
    }

    fn ship(&self, id: &str) -> OpsServiceResult<OpsOutcome> {
        ship_transfer(&self.db,self.warehouse(),id,from_value(json!({
            "company":"BIKES","posting_date":date(),"qty":"1","source_storage_location":"Counter",
            "dest_storage_location":"Dock"
        })).unwrap())
    }

    fn receive(&self, id: &str) -> OpsServiceResult<OpsOutcome> {
        receive_transfer(
            &self.db,
            self.warehouse(),
            id,
            from_value(json!({
                "company":"BIKES","posting_date":date(),"qty":"1","storage_location":"Dock"
            }))
            .unwrap(),
        )
    }

    fn hold(&self, id: &str) {
        self.db.with_writer_tx(|tx| {
            let order: SalesOrderRecord = from_value(json!({
                "id":id, "company":"BIKES","plant_id":"SHOP", "customer_id":"NELL",
                "order_date":date(),"requested_date":date(),"currency":"USD","status":"confirmed",
                "customer_po":"PO-11",
                "lines":[{"line_no":1,"item_id":"LIGHT","description":"Rear light","qty_ordered":"1","unit":"ea","unit_price":"24"}]
            }))?;
            MasterStore::create(tx, &order)?;
            Ok(())
        }).unwrap();
    }

    fn amend(&self, change: impl FnOnce(&mut SalesOrderRecord)) -> u64 {
        self.db
            .with_writer_tx(|tx| {
                let mut order = MasterStore::get::<SalesOrderRecord>(tx, "SO-1")?.unwrap();
                change(&mut order.data);
                Ok(MasterStore::update(tx, &order.data, order.version)?.version)
            })
            .unwrap()
    }

    fn set_aside(&self, order: SalesOrderRecord) -> SalesOrdersResult<SalesOrdersOutcome> {
        hold_order(&self.db, self.caller(), order)
    }

    fn change_pickup(&self, version: u64, day: NaiveDate, note: &str) -> SalesOrdersResult<SalesOrdersOutcome> {
        reschedule_order(
            &self.db,
            self.caller(),
            "SO-1",
            from_value(json!({
                "company":"BIKES", "requested_date":day, "expected_version":version,
                "staff_note":note
            })).unwrap(),
        )
    }

    fn release(&self) -> SalesOrdersResult<SalesOrdersOutcome> {
        cancel_order(
            &self.db,
            self.caller(),
            "SO-1",
            from_value(json!({"company":"BIKES","reason":"Customer changed their mind"})).unwrap(),
        )
    }

    fn customer(&self, change: impl FnOnce(&mut CustomerRecord)) {
        self.db
            .with_writer_tx(|tx| {
                let mut row = MasterStore::get::<CustomerRecord>(tx, "NELL")?.unwrap();
                change(&mut row.data);
                MasterStore::update(tx, &row.data, row.version)?;
                Ok(())
            })
            .unwrap();
    }

    fn caller(&self) -> SalesOrdersCaller<'_> {
        SalesOrdersCaller {
            actor: &self.clerk,
            is_agent: false,
        }
    }

    fn diagnostics(&self) -> SalesOrderDiagnosticsResult {
        get_sales_order_diagnostics(
            &self.db,
            &WorkbenchCaller {
                actor: &self.clerk,
                display_name: "Jo",
                is_agent: false,
            },
            "SO-1",
            Some("BIKES"),
            Vec::new(),
        )
        .unwrap()
    }

    fn pickup(&self, body: Value) -> SalesOrdersResult<SalesOrdersOutcome> {
        pick_up_order(
            &self.db,
            self.dir.path(),
            self.caller(),
            "SO-1",
            from_value(body).unwrap(),
        )
    }

    fn books(&self, op: &str, body: Value) -> Result<Value, FinanceError> {
        let caller = FinanceCaller {
            actor: &self.clerk,
            display_name: "Jo",
            is_agent: false,
        };
        Ok(execute_books_op(&self.db, self.dir.path(), caller, op, body)?.data)
    }

    fn margin(&self) -> OrderMargin {
        order_margin(
            &self.db,
            self.caller(),
            "SO-1",
            MarginQuery {
                company: Some("BIKES".into()),
            },
        )
        .unwrap()
    }

    fn stock(&self) -> Decimal {
        let ledger = StockLedger::project(&*self.db, &"BIKES".into()).unwrap();
        ledger.positions().map(|pos| pos.available()).sum()
    }

    fn count(&self, kind: &str) -> usize {
        self.db
            .query(&EventFilter {
                event_type: Some(kind.into()),
                ..Default::default()
            })
            .unwrap()
            .len()
    }
}

#[test]
fn the_last_held_light_is_paid_once_and_returns_to_the_same_customer_and_shelf() {
    let shop = Shop::new(1);
    let diag = shop.diagnostics();
    assert!(!diag.can_ship);
    assert!(diag.blockers.iter().any(|b| b.code == "MISSING_SHIP_TO"));
    let offer = diag.pickup.expect("can collect without a delivery address");
    assert_eq!(offer.order_version, 1);
    assert_eq!(offer.shelves[0].storage_location.as_str(), "Counter");
    assert_eq!(offer.shelves[0].available, Decimal::ONE);
    assert!(shop.books("books.counter.sale", sale()).is_err());
    let result = shop.pickup(sale()).unwrap();
    let invoice: BooksInvoice = from_value(result.data).unwrap();
    assert_eq!(invoice.customer_id, "NELL");
    assert_eq!(invoice.customer_name, "Nell West");
    assert_eq!(invoice.customer_po.as_deref(), Some("PO-11"));
    assert_eq!(invoice.status, "paid");
    assert_eq!(invoice.amount_paid, Decimal::new(2598, 2));
    assert_eq!(invoice.tax_amount, Decimal::new(198, 2));
    let receipt = invoice.counter_sale.unwrap();
    let pickup = receipt.pickup.as_ref().unwrap();
    assert_eq!(pickup.order_id, "SO-1");
    assert_eq!(receipt.total_cost(), Decimal::new(1125, 2));
    assert_eq!(shop.stock(), Decimal::ZERO);
    let diag = shop.diagnostics();
    assert!(diag.pickup.is_none());
    assert_eq!(diag.order.status, SalesOrderStatus::Invoiced);
    assert_eq!(diag.order.lines[0].qty_shipped, Decimal::ONE);
    let history = SalesOrder::replay_from_store(&*shop.db, "SO-1").unwrap();
    assert_eq!(history.invoice_ids, ["RCPT-4"]);
    assert_eq!(history.shipments[0].shipment_id, pickup.shipment_id);
    assert_eq!(
        history.shipments[0].lines[0].stock_event_ids,
        [receipt.items()[0].stock_event_id.unwrap()]
    );
    assert_eq!(history.lines[0].invoiced_qty, Decimal::ONE);
    let margin = shop.margin();
    assert!(!margin.can_invoice);
    assert_eq!(margin.invoiced, Decimal::from(24));
    let before = shop.db.latest_seq().unwrap();
    let replay = shop.pickup(sale()).unwrap();
    assert_eq!(replay.data["invoice_id"], "RCPT-4");
    assert!(replay.notify_event.is_none());
    assert!(shop.books("books.counter.sale", sale()).is_err());
    for (field, value) in [
        ("receipt_id", json!("RCPT-5")),
        ("order_version", json!(2)),
        ("payment", json!("cash")),
        ("customer_id", json!("OTHER")),
        ("line_no", json!(2)),
    ] {
        let mut other = sale();
        other[field] = value;
        assert!(shop.pickup(other).is_err(), "{field}");
    }
    assert_eq!(shop.db.latest_seq().unwrap(), before);
    for kind in [
        "stock.issued",
        "so.shipped",
        "ar.invoice_posted",
        "ar.receipt_posted",
        "so.invoiced",
    ] {
        assert_eq!(shop.count(kind), 1, "{kind}");
    }
    let mut body = json!({
        "company":"BIKES","source_receipt_id":"RCPT-4","credit_id":"CREDIT-4","date":date(),
        "customer_id":"OTHER","customer_name":"Nell West","confirmed":true,"amount":"24","tax_amount":"1.98",
        "rma_restock":{"part_id":"LIGHT","quantity":"1","destination":"fg"}
    });
    assert!(shop.books("books.invoices.credit", body.clone()).is_err());
    body["customer_id"] = json!("NELL");
    let credit = shop.books("books.invoices.credit", body).unwrap();
    assert_eq!(credit["customer_id"], "NELL");
    assert_eq!(shop.stock(), Decimal::ONE);
    let margin = shop.margin();
    assert_eq!(margin.credits, Decimal::from(24));
    assert!(!margin.can_invoice);
    assert!(shop.diagnostics().pickup.is_none());
}

#[test]
fn a_changed_customer_price_shelf_or_permission_cannot_release_the_hold() {
    let mut shop = Shop::new(1);
    let before = shop.db.latest_seq().unwrap();
    for (field, value) in [
        ("company", json!("OTHER")),
        ("customer_id", json!("OTHER")),
        ("plant", json!("BACK")),
        ("order_version", json!(2)),
        ("storage_location", json!("Floor")),
        ("lot_id", json!("B")),
        ("serial_no", json!("4")),
        ("part_id", json!("LIGHTS")),
        ("line_no", json!(2)),
        ("confirmed", json!(false)),
    ] {
        let mut other = sale();
        other[field] = value;
        assert!(shop.pickup(other).is_err(), "{field}");
    }
    let mut price = sale();
    price["unit_price"] = json!("20");
    price["amount_paid"] = json!("21.65");
    assert!(shop.pickup(price).is_err());
    let agent = SalesOrdersCaller {
        is_agent: true,
        ..shop.caller()
    };
    assert!(
        pick_up_order(
            &shop.db,
            shop.dir.path(),
            agent,
            "SO-1",
            from_value(sale()).unwrap()
        )
        .is_err()
    );
    shop.clerk.allowed_plants = vec!["BACK".into()];
    assert!(shop.pickup(sale()).is_err());
    shop.clerk.allowed_plants.clear();
    shop.clerk.roles = vec![Role::WarehouseOperator];
    assert!(shop.pickup(sale()).is_err());
    assert!(shop.diagnostics().pickup.is_none());
    assert_eq!(shop.db.latest_seq().unwrap(), before);
    assert_eq!(shop.stock(), Decimal::ONE);
}

#[test]
fn recheck_other_promises_approval_blocks_service_and_updated_order_under_the_writer() {
    let shop = Shop::new(1);
    assert!(shop.diagnostics().pickup.is_some());
    shop.hold("SO-2");
    assert!(shop.pickup(sale()).is_err());
    assert!(shop.diagnostics().pickup.is_none());
    assert_eq!(shop.stock(), Decimal::ONE);

    let shop = Shop::new(1);
    let mut body = sale();
    let version = shop.amend(|order| order.customer_po = Some("PO-12".into()));
    assert!(shop.pickup(body.clone()).is_err());
    body["order_version"] = json!(version);
    assert!(shop.diagnostics().pickup.is_some());
    body["order_version"] =
        json!(shop.amend(|order| order.billing_block = Some("pricing_hold".into())));
    assert!(shop.pickup(body.clone()).is_err());
    assert!(shop.diagnostics().pickup.is_none());
    body["order_version"] = json!(shop.amend(|order| {
        order.billing_block = None;
        order.lines[0].configuration_json = Some(json!({"service_visit_id":"VISIT-1"}));
    }));
    assert!(shop.pickup(body).is_err());
    assert!(shop.diagnostics().pickup.is_none());
    assert_eq!(shop.count("so.shipped"), 0);
}

#[test]
fn a_payment_rejection_rolls_back_the_stock_order_receipt_and_journal() {
    let shop = Shop::new(1);
    let before = shop.db.latest_seq().unwrap();
    shop.db.with_writer_tx(|tx| {
        tx.execute_batch("CREATE TRIGGER reject_payment BEFORE INSERT ON events WHEN NEW.event_type = 'ar.receipt_posted' BEGIN SELECT RAISE(ABORT, 'declined'); END")?;
        Ok(())
    }).unwrap();
    assert!(
        shop.pickup(sale())
            .unwrap_err()
            .to_string()
            .contains("declined")
    );
    assert_eq!(shop.db.latest_seq().unwrap(), before);
    assert_eq!(shop.stock(), Decimal::ONE);
    assert_eq!(shop.diagnostics().pickup.unwrap().order_version, 1);
    shop.db
        .with_writer_tx(|tx| {
            tx.execute_batch("DROP TRIGGER reject_payment")?;
            Ok(())
        })
        .unwrap();
    shop.pickup(sale()).unwrap();
}

#[test]
fn simultaneous_pickups_cannot_issue_twice_even_with_another_light_on_the_shelf() {
    let shop = Shop::new(2);
    let barrier = Barrier::new(2);
    let run = |id: &str| {
        let mut body = sale();
        body["receipt_id"] = json!(id);
        barrier.wait();
        shop.pickup(body)
    };
    let results = std::thread::scope(|scope| {
        let second = scope.spawn(|| run("RCPT-5"));
        [run("RCPT-4"), second.join().unwrap()]
    });
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert_eq!(shop.stock(), Decimal::ONE);
    assert_eq!(shop.count("ar.receipt_posted"), 1);
}

#[test]
fn ordinary_shipment_and_pickup_compete_for_the_same_held_order() {
    let shop = Shop::new(2);
    let version = shop.amend(|order| order.ship_to = Some(from_value(json!({
        "street":"84 South St","city":"Lansing","state":"MI","postal_code":"48910","country_iso2":"US"
    })).unwrap()));
    let mut body = sale();
    body["order_version"] = json!(version);
    let diag = shop.diagnostics();
    assert!(diag.can_ship && diag.pickup.is_some(), "{diag:?}");
    let barrier = Barrier::new(2);
    let results =
        std::thread::scope(|scope| {
            let freight =
                scope.spawn(|| {
                    barrier.wait();
                    ship_order(&shop.db, shop.caller(), "SO-1", from_value(json!({
                "company":"BIKES","shipment_id":"SHP-1","posting_date":date(),
                "lines":[{"line_no":1,"quantity_shipped":"1","storage_location":"Counter"}]
            })).unwrap())
                });
            barrier.wait();
            [shop.pickup(body), freight.join().unwrap()]
        });
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert_eq!(shop.stock(), Decimal::ONE);
    assert_eq!(shop.count("so.shipped"), 1);
    assert_eq!(
        shop.count("ar.receipt_posted"),
        usize::from(results[0].is_ok())
    );
}

fn deposit() -> Value {
    json!({
        "company":"BIKES", "deposit_id":"DEP-8", "date":date(),"amount":"8",
        "customer_id":"NELL","customer_name":"Nell West","reference_order_id":"SO-1","confirmed":true
    })
}

#[test]
fn existing_order_deposits_block_the_full_payment_and_the_reverse_race_is_safe() {
    let shop = Shop::new(1);
    shop.books("books.deposits.record", deposit()).unwrap();
    let before = shop.db.latest_seq().unwrap();
    assert!(shop.diagnostics().pickup.is_none());
    assert!(shop.pickup(sale()).is_err());
    assert_eq!(shop.db.latest_seq().unwrap(), before);

    let shop = Shop::new(1);
    let barrier = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let payment = scope.spawn(|| {
            barrier.wait();
            shop.books("books.deposits.record", deposit()).is_ok()
        });
        barrier.wait();
        [shop.pickup(sale()).is_ok(), payment.join().unwrap()]
    });
    assert_ne!(results[0], results[1]);
    assert_eq!(
        shop.count("books.customer_deposit_recorded"),
        usize::from(results[1])
    );
    assert_eq!(shop.count("ar.receipt_posted"), usize::from(results[0]));
}

#[test]
fn pickup_uses_the_customers_credit_and_collects_only_the_difference() {
    let shop = Shop::new(2);
    let mut walk_in = sale();
    walk_in["receipt_id"] = json!("EARLIER");
    walk_in["tax_rate"] = json!("0");
    walk_in["amount_paid"] = json!("24");
    shop.books("books.counter.sale", walk_in).unwrap();
    shop.books(
        "books.invoices.credit",
        json!({
            "company":"BIKES","source_receipt_id":"EARLIER","credit_id":"CM-1","date":date(),
            "customer_id":"NELL","customer_name":"Nell West","confirmed":true,"amount":"24",
            "rma_restock":{"part_id":"LIGHT","quantity":"1","destination":"fg"}
        }),
    )
    .unwrap();
    let mut body = sale();
    body["payment"] = json!("cash");
    body["cash_tendered"] = json!("2");
    body["credit"] = json!({
        "credit_id":"CM-1","customer_id":"NELL","customer_name":"Nell West",
        "amount":"24","available":"24"
    });
    let receipt: BooksInvoice = from_value(shop.pickup(body.clone()).unwrap().data).unwrap();
    assert_eq!(receipt.amount_paid, Decimal::new(198, 2));
    assert_eq!(receipt.amount_credited, Decimal::from(24));
    assert_eq!(receipt.customer_id, "NELL");
    assert_eq!(shop.stock(), Decimal::ONE);
    assert!(shop.pickup(body).unwrap().notify_event.is_none());
}

#[test]
fn same_receipt_sent_twice_returns_the_one_paid_sale() {
    let shop = Shop::new(1);
    let barrier = Barrier::new(2);
    let run = || {
        barrier.wait();
        shop.pickup(sale()).unwrap()
    };
    let results = std::thread::scope(|scope| {
        let retry = scope.spawn(run);
        [run(), retry.join().unwrap()]
    });
    assert_eq!(results[0].data["invoice_id"], results[1].data["invoice_id"]);
    assert_ne!(
        results[0].notify_event.is_some(),
        results[1].notify_event.is_some()
    );
    assert_eq!(shop.count("ar.receipt_posted"), 1);
    assert_eq!(shop.count("so.shipped"), 1);
}

/// Interleave pickup after the warehouse reads a FIFO layer, just before its issue posts.
struct Warehouse<'a> {
    shop: &'a Shop,
    collected: std::sync::atomic::AtomicBool,
}

impl EventStore for Warehouse<'_> {
    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        if !self
            .collected
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.shop.pickup(sale()).unwrap();
        }
        self.shop.db.append_expected_all(expected, events)
    }
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        self.shop.db.append(events)
    }
    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        self.shop.db.query(filter)
    }
    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        self.shop.db.get(id)
    }
    fn latest_seq(&self) -> ErpResult<u64> {
        self.shop.db.latest_seq()
    }
    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        self.shop.db.save_checkpoint(cp)
    }
    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        self.shop.db.latest_checkpoint(company)
    }
}

#[test]
fn a_competing_warehouse_issue_cannot_consume_the_same_light_or_fifo_layer_twice() {
    for replacement in [false, true] {
        let shop = Shop::new(1);
        let policy = build_tenant_ledger_policy(&shop.db, &"BIKES".into(), "warehouse").unwrap();
        if replacement {
            let next = MovementRequest::goods_receipt_po(
                "BIKES",
                "SHOP",
                "Counter",
                "LIGHT",
                Qty::each(1),
                Decimal::from(17),
                date(),
                "PO-10",
            );
            LedgerService::post_movement(&*shop.db, &shop.clerk, &policy, next).unwrap();
        }
        let warehouse = Warehouse {
            shop: &shop,
            collected: false.into(),
        };
        let issue = MovementRequest::sales_delivery(
            "BIKES",
            "SHOP",
            "Counter",
            "LIGHT",
            Qty::each(1),
            date(),
            "Warehouse delivery",
        );
        let result = LedgerService::post_movement(&warehouse, &shop.clerk, &policy, issue);
        if replacement {
            assert_eq!(result.unwrap().total_value.amount, Decimal::from(17));
        } else {
            assert!(result.is_err());
        }
        assert_eq!(shop.count("stock.issued"), 1 + usize::from(replacement));
        assert_eq!(shop.count("ar.receipt_posted"), 1);
        assert_eq!(shop.stock(), Decimal::ZERO);
        assert_eq!(shop.margin().goods_cost, Decimal::new(1125, 2));
    }
}

#[test]
fn walk_ins_and_pickups_can_only_issue_their_share_of_the_same_shelf() {
    for available in [1, 2] {
        let shop = Shop::new(available);
        let mut walk_in = sale();
        walk_in["receipt_id"] = json!("WALKIN");
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            let walk_in = scope.spawn(|| {
                barrier.wait();
                shop.books("books.counter.sale", walk_in)
            });
            barrier.wait();
            shop.pickup(sale()).unwrap();
            assert_eq!(walk_in.join().unwrap().is_ok(), available == 2);
        });
        assert_eq!(shop.stock(), Decimal::ZERO);
        assert_eq!(shop.count("ar.receipt_posted"), available as usize);
        assert_eq!(shop.count("stock.issued"), available as usize);
        assert_eq!(shop.count("so.shipped"), 1);
    }
}

#[test]
fn unrelated_and_external_writes_recheck_the_snapshot_without_losing_either_commit() {
    use std::cell::Cell;
    let shop = Shop::new(1);
    let peer = TenantDb::open(shop.db.path().unwrap()).unwrap();
    let initial = shop.db.latest_seq().unwrap();
    let attempts = Cell::new(0);
    let committed: ErpResult<_> = shop.db.commit_from_snapshot(
        || {
            let order = shop
                .db
                .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-1"))?
                .unwrap();
            let turn = attempts.get();
            attempts.set(turn + 1);
            std::thread::scope(|scope| match turn {
                0 => {
                    scope
                        .spawn(|| shop.db.next_sequence("OTHER"))
                        .join()
                        .unwrap()
                        .unwrap();
                }
                1 => {
                    scope
                        .spawn(|| {
                            peer.with_writer_tx(|tx| {
                                let mut latest =
                                    MasterStore::get::<SalesOrderRecord>(tx, "SO-1")?.unwrap();
                                latest.data.customer_po = Some("PO-CHANGED".into());
                                MasterStore::update(tx, &latest.data, latest.version)?;
                                Ok(())
                            })
                        })
                        .join()
                        .unwrap()
                        .unwrap();
                }
                _ => {}
            });
            Ok(order)
        },
        |tx, mut row| {
            row.data.payment_terms_days = 14;
            MasterStore::update(tx, &row.data, row.version)
        },
    );
    let order = committed.unwrap();
    assert_eq!(attempts.get(), 3);
    assert_eq!(order.data.customer_po.as_deref(), Some("PO-CHANGED"));
    assert_eq!(order.data.payment_terms_days, 14);
    assert_eq!(shop.db.next_sequence("OTHER").unwrap(), 2);
    assert_eq!(shop.db.latest_seq().unwrap(), initial);
    assert!(shop.pickup(sale()).is_err());
    let mut body = sale();
    body["order_version"] = json!(order.version);
    shop.pickup(body).unwrap();
}

#[test]
fn a_hold_reserves_the_last_light_without_shipping_billing_or_taking_payment() {
    let shop = Shop::stocked(1);
    let order = hold_request();
    let before = shop.db.latest_seq().unwrap();
    let saved = shop.set_aside(order.clone()).unwrap();
    assert_eq!(saved.data, json!(order));
    assert_eq!(saved.notify_event.unwrap()["kind"], "so.created");
    let repeated = shop.set_aside(order.clone()).unwrap();
    assert_eq!(repeated.data, saved.data);
    assert!(repeated.notify_event.is_none());
    assert_eq!(shop.db.latest_seq().unwrap(), before + 1);
    assert_eq!(shop.stock(), Decimal::ONE);
    assert_eq!(shop.count("so.created"), 1);
    let diag = shop.diagnostics();
    assert!(diag.can_ship && diag.can_release, "{diag:?}");
    assert!(diag.pickup.is_some());
    assert!(
        !diag
            .blockers
            .iter()
            .any(|b| matches!(b.code.as_str(), "MISSING_SHIP_TO" | "MISSING_BILL_TO"))
    );
    let summary = get_sales_orders_readiness_summary(
        &shop.db,
        &WorkbenchCaller {
            actor: &shop.clerk,
            display_name: "Jo",
            is_agent: false,
        },
        Some("BIKES"),
        Vec::new(),
    )
    .unwrap();
    assert_eq!(summary["by_order"]["SO-1"]["can_ship"], true);
    assert_eq!(summary["by_order"]["SO-1"]["tax_exempt"], false);
    assert_eq!(summary["open_order_value"].as_str().unwrap().parse::<Decimal>().unwrap(), Decimal::from(24));
    assert_eq!(summary["pickup_receipts"], json!({}));
    assert_eq!(summary["needs_attention"], 0);
    assert!(shop.books("books.counter.sale", sale()).is_err());
    assert!(shop.books("books.deposits.record", deposit()).is_err());
    let error = ship_order(
        &shop.db,
        shop.caller(),
        "SO-1",
        from_value(json!({
            "company":"BIKES", "shipment_id":"SHP-1","posting_date":date(),
            "lines":[{"line_no":1,"quantity_shipped":"1","storage_location":"Counter"}]
        }))
        .unwrap(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("pickup"), "{error}");
    assert_eq!(shop.db.latest_seq().unwrap(), before + 1);
    assert_eq!(shop.count("ar.receipt_posted"), 0);
    assert_eq!(shop.count("so.shipped"), 0);
    let paid: BooksInvoice = from_value(shop.pickup(sale()).unwrap().data).unwrap();
    assert_eq!(paid.tax_amount, Decimal::new(198, 2));
    assert_eq!(paid.customer_id, "NELL");
    let summary = get_sales_orders_readiness_summary(
        &shop.db,
        &WorkbenchCaller { actor: &shop.clerk, display_name: "Jo", is_agent: false },
        Some("BIKES"),
        Vec::new(),
    ).unwrap();
    assert_eq!(summary["open_orders"], 0);
    assert_eq!(summary["pickup_receipts"]["SO-1"], json!({
        "invoice_id":"RCPT-4", "date":date(), "tax_amount":"1.98", "grand_total":"25.98"
    }));
    assert_eq!(shop.stock(), Decimal::ZERO);
    assert_eq!(shop.count("ar.receipt_posted"), 1);
    assert_eq!(shop.count("so.shipped"), 1);
    assert!(!shop.margin().can_invoice);
    assert!(shop.release().is_err());
    assert!(shop.set_aside(order).is_err());
}

#[test]
fn releasing_a_hold_returns_the_light_to_sale_without_a_stock_adjustment() {
    let shop = Shop::stocked(1);
    let mut order = hold_request();
    order.lines[0].configuration_json = Some(json!({"pickup_hold":{}}));
    let saved = shop.set_aside(order.clone()).unwrap();
    assert_eq!(
        saved.data["lines"][0]["configuration_json"]["pickup_hold"],
        json!({})
    );
    let mut without_tax = sale();
    without_tax.as_object_mut().unwrap().remove("tax_rate");
    assert!(
        from_value::<bomcad_sales::orders_service::pickup::PickupRequest>(without_tax).is_err()
    );
    assert!(
        MasterEngine::archive_entity(&shop.db, &shop.clerk, "sales-orders", "SO-1", 1).is_err()
    );
    let released = shop.release().unwrap();
    assert_eq!(released.data["sales_order"]["status"], "cancelled");
    assert!(shop.set_aside(order).is_err());
    assert!(shop.pickup(sale()).is_err());
    assert_eq!(shop.stock(), Decimal::ONE);
    assert_eq!(shop.count("stock.issued"), 0);
    assert_eq!(shop.count("so.cancelled"), 1);
    shop.books("books.counter.sale", sale()).unwrap();
    assert_eq!(shop.stock(), Decimal::ZERO);
}

#[test]
fn an_existing_order_number_cannot_be_reused_or_rewritten_to_move_a_hold() {
    let shop = Shop::stocked(3);
    let order = hold_request();
    assert!(
        MasterEngine::create_entity(&shop.db, &shop.clerk, "sales-orders", json!(order)).is_err()
    );
    shop.set_aside(order.clone()).unwrap();
    for (path, value) in [
        ("/customer_id", json!("OTHER")),
        ("/requested_date", json!("2026-04-09")),
        ("/lines/0/qty_ordered", json!("2")),
        ("/lines/0/unit_price", json!("21")),
        (
            "/lines/0/configuration_json",
            json!({"pickup_hold":{"tax_rate":"0"}}),
        ),
        ("/lines/0/configuration_json", json!({})),
        ("/payment_terms_days", json!(30)),
    ] {
        let mut revised = json!(order);
        *revised.pointer_mut(path).unwrap() = value;
        assert!(
            shop.set_aside(from_value(revised.clone()).unwrap())
                .is_err(),
            "{path}"
        );
        assert!(
            MasterEngine::update_entity(&shop.db, &shop.clerk, "sales-orders", "SO-1", 1, revised)
                .is_err(),
            "{path}"
        );
    }
    assert_eq!(shop.diagnostics().order, order);
    assert_eq!(shop.count("so.created"), 1);
}

#[test]
fn a_hold_excludes_other_invoices_for_the_same_customer() {
    let shop = Shop::stocked(1);
    shop.books(
        "books.invoices.create",
        json!({
            "company":"BIKES", "date":date(), "invoice_id":"LABOR", "customer_id":"NELL",
            "customer_name":"Nell West", "confirmed":true,
            "lines":[{"description":"Assembly","quantity":"1","unit_price":"24","is_service":true}]
        }),
    )
    .unwrap();
    shop.set_aside(hold_request()).unwrap();
    let margin = shop.margin();
    assert!(!margin.can_invoice);
    assert!(margin.available.is_empty());
    let result = change_order_margin(&shop.db,shop.caller(),"SO-1",from_value(json!({
        "company":"BIKES","expected_version":margin.version,"action":"link","document_id":"LABOR"
    })).unwrap());
    assert!(result.unwrap_err().to_string().contains("pickup"));
    shop.pickup(sale()).unwrap();
    let margin = shop.margin();
    assert!(!margin.can_invoice);
    assert!(margin.available.is_empty());
    assert_eq!(margin.invoiced, Decimal::from(24));
}

#[test]
fn holds_check_both_sales_authority_and_the_scope_of_the_clerk() {
    let mut shop = Shop::stocked(1);
    let agent = SalesOrdersCaller {
        is_agent: true,
        ..shop.caller()
    };
    assert!(hold_order(&shop.db, agent, hold_request()).is_err());
    shop.clerk.roles = vec![Role::WarehouseOperator];
    assert!(shop.set_aside(hold_request()).is_err());
    shop.clerk.roles = vec![Role::SalesRep];
    shop.clerk.allowed_companies = vec!["OTHER".into()];
    assert!(shop.set_aside(hold_request()).is_err());
    shop.clerk.allowed_companies = vec!["BIKES".into()];
    shop.clerk.allowed_plants = vec!["BACK".into()];
    assert!(shop.set_aside(hold_request()).is_err());
    shop.clerk.allowed_plants = vec!["SHOP".into()];
    shop.set_aside(hold_request()).unwrap();
    assert!(shop.pickup(sale()).is_err());
    shop.release().unwrap();
    assert_eq!(shop.count("so.created"), 1);
    assert_eq!(shop.stock(), Decimal::ONE);
}

#[test]
fn an_exempt_customer_is_never_charged_tax_even_if_the_hold_changes_at_collection() {
    let shop = Shop::stocked(1);
    shop.customer(|customer| {
        customer.tax_exempt = true;
        customer.exemption_cert_no = Some("M-10".into());
    });
    assert!(shop.set_aside(hold_request()).is_err());
    let mut order = hold_request();
    order.lines[0].configuration_json = Some(json!({"pickup_hold":{"tax_rate":"0"}}));
    let saved = shop.set_aside(order).unwrap();
    assert_eq!(
        saved.data["lines"][0]["configuration_json"]["pickup_hold"]["tax_rate"],
        "0"
    );
    assert!(shop.pickup(sale()).is_err());
    let mut exempt = sale();
    exempt["tax_rate"] = json!("0");
    exempt["amount_paid"] = json!("24");
    let paid: BooksInvoice = from_value(shop.pickup(exempt).unwrap().data).unwrap();
    assert_eq!(paid.tax_amount, Decimal::ZERO);
}

#[test]
fn concurrent_holds_and_walk_ins_compete_for_the_last_unpromised_light() {
    for walk_in in [false, true] {
        let shop = Shop::stocked(1);
        let barrier = Barrier::new(2);
        let wins = std::thread::scope(|scope| {
            let other = scope.spawn(|| {
                barrier.wait();
                if walk_in {
                    shop.books("books.counter.sale", sale()).is_ok()
                } else {
                    let mut order = hold_request();
                    order.id = "SO-2".into();
                    shop.set_aside(order).is_ok()
                }
            });
            barrier.wait();
            [
                shop.set_aside(hold_request()).is_ok(),
                other.join().unwrap(),
            ]
        });
        assert_ne!(wins[0], wins[1], "{wins:?}");
        assert_eq!(shop.count("so.created") + shop.count("stock.issued"), 1);
        assert_eq!(shop.count("so.shipped"), 0);
        assert_eq!(shop.stock(), Decimal::from(shop.count("so.created") as u32));
    }
}

#[test]
fn the_same_price_floor_and_credit_checks_apply_when_setting_stock_aside_and_paying() {
    let shop = Shop::stocked(2);
    let mut order = hold_request();
    let caller = WorkbenchCaller {
        actor: &shop.clerk,
        display_name: "Jo",
        is_agent: false,
    };
    bomcad_sales::workbench::upsert_price_list(
        &shop.db,
        &caller,
        from_value(json!({
            "company":"BIKES","id":"SHOP","name":"Counter prices","currency":"USD",
            "entries":[{"part_id":"LIGHT","base_unit_price":"30","max_discount_pct":"20"}]
        }))
        .unwrap(),
    )
    .unwrap();
    order.lines[0].unit_price = Decimal::new(2399, 2);
    assert!(shop.set_aside(order).is_err());
    shop.customer(|c| c.credit_limit = Some(Decimal::from(23)));
    assert!(shop.set_aside(hold_request()).is_err());
    let mut bypass = hold_request();
    bypass.credit_status = Some("released".into());
    assert!(shop.set_aside(bypass).is_err());
    shop.customer(|c| c.credit_limit = Some(Decimal::from(30)));
    shop.set_aside(hold_request()).unwrap();
    let mut second = hold_request();
    second.id = "SO-2".into();
    assert!(shop.set_aside(second).is_err());
    shop.customer(|c| c.credit_hold = true);
    assert!(!shop.diagnostics().can_ship);
    assert!(shop.pickup(sale()).is_err());
    assert_eq!(shop.count("so.created"), 1);
    assert_eq!(shop.stock(), Decimal::from(2));
    shop.release().unwrap();
}

#[test]
fn holds_require_sellable_stock_through_the_pickup_day_after_reserves() {
    let shop = Shop::stocked(2);
    for (path, value) in [
        ("/lines/0/qty_ordered", json!("3")),
        ("/lines/0/qty_ordered", json!("0.5")),
        ("/lines/0/qty_ordered", json!("0")),
        ("/lines/0/unit_price", json!("0")),
        ("/lines/0/unit_price", json!("10.501")),
        (
            "/lines/0/unit_price",
            json!("79228162514264337593543950335"),
        ),
        (
            "/lines/0/configuration_json",
            json!({"pickup_hold":{},"fulfillment_plant_id":"BACK"}),
        ),
        (
            "/lines/0/configuration_json",
            json!({"pickup_hold":{},"service_visit_id":"JOB-13"}),
        ),
        (
            "/lines/0/configuration_json/pickup_hold/tax_rate",
            json!("100.1"),
        ),
        (
            "/lines/0/configuration_json/pickup_hold/tax_rate",
            json!("-1"),
        ),
        (
            "/lines/0/configuration_json/pickup_hold/tax_rate",
            json!("7.12345"),
        ),
        (
            "/lines/0/configuration_json/pickup_hold/tax_rate",
            json!("free"),
        ),
        ("/requested_date", json!("2026-04-07")),
        ("/customer_id", json!("WALKIN")),
        ("/plant_id", json!("BACK")),
        ("/currency", json!("EUR")),
    ] {
        let mut body = json!(hold_request());
        *body.pointer_mut(path).unwrap() = value;
        assert!(shop.set_aside(from_value(body).unwrap()).is_err(), "{path}");
    }
    let mut mixed = hold_request();
    mixed.lines.push(mixed.lines[0].clone());
    assert!(shop.set_aside(mixed).is_err());
    let mut paid = hold_request();
    paid.lines[0].qty_shipped = Decimal::ONE;
    assert!(shop.set_aside(paid).is_err());
    let change_item = |kind, reserve, end| {
        shop.db
            .with_writer_tx(|tx| {
                let mut row = MasterStore::get::<ItemRecord>(tx, "LIGHT")?.unwrap();
                row.data.kind = kind;
                let at_shop = row.data.plant_mrp.entry("SHOP".into()).or_default();
                at_shop.safety_stock = reserve;
                at_shop.discontinuation_date = end;
                MasterStore::update(tx, &row.data, row.version)?;
                Ok(())
            })
            .unwrap()
    };
    change_item(ItemKind::Service, Decimal::ZERO, None);
    assert!(shop.set_aside(hold_request()).is_err());
    change_item(ItemKind::Purchased, Decimal::from(2), None);
    assert!(shop.set_aside(hold_request()).is_err());
    let tomorrow = date().succ_opt().unwrap();
    change_item(ItemKind::Purchased, Decimal::ZERO, Some(tomorrow));
    let mut future = hold_request();
    future.requested_date = Some(tomorrow);
    future.lines[0].requested_date = Some(tomorrow);
    assert!(shop.set_aside(future).is_err());
    change_item(ItemKind::Purchased, Decimal::ONE, None);
    shop.set_aside(hold_request()).unwrap();
    let mut second = hold_request();
    second.id = "SO-2".into();
    assert!(shop.set_aside(second).is_err());
    assert_eq!(shop.count("so.created"), 1);
}

#[test]
fn simultaneous_transfer_and_pickup_hold_cannot_promise_the_same_light() {
    for dispatch in [true, false] {
        let shop = Shop::two_plants(1);
        let barrier = Barrier::new(2);
        let (transfer, hold) = std::thread::scope(|s| {
            let transfer = s.spawn(|| {
                barrier.wait();
                shop.transfer(dispatch)
            });
            barrier.wait();
            let hold = shop.set_aside(hold_request());
            (transfer.join().unwrap(), hold)
        });
        assert_ne!(transfer.is_ok(), hold.is_ok(), "{transfer:?} {hold:?}");
        assert_eq!(
            shop.count("ops.transfer_expedited") + shop.count("so.created"),
            1
        );
        if hold.is_ok() {
            assert!(shop.transfer(dispatch).is_err());
            shop.pickup(sale()).unwrap();
        } else {
            assert!(shop.set_aside(hold_request()).is_err());
        }
    }
}

#[test]
fn a_transfer_posting_failure_leaves_neither_partial_movements_nor_a_changed_document() {
    let shop = Shop::two_plants(2);
    shop.set_aside(hold_request()).unwrap();
    let attempt = |kind: &str, submit: &dyn Fn() -> OpsServiceResult<OpsOutcome>| {
        let before = shop.db.latest_seq().unwrap();
        let rows = || json!(shop.db.list_stos(&"BIKES".into(), None, None).unwrap());
        let original = rows();
        shop.db.with_writer_tx(|tx| {
            tx.execute_batch(&format!("CREATE TRIGGER reject_transfer BEFORE INSERT ON events WHEN NEW.event_type = '{kind}' BEGIN SELECT RAISE(ABORT, 'transfer refused'); END"))?;
            Ok(())
        }).unwrap();
        let error = submit().unwrap_err();
        assert!(error.to_string().contains("transfer refused"), "{error}");
        assert_eq!(shop.db.latest_seq().unwrap(), before);
        assert_eq!(rows(), original);
        shop.db
            .with_writer_tx(|tx| {
                tx.execute_batch("DROP TRIGGER reject_transfer")?;
                Ok(())
            })
            .unwrap();
    };
    attempt("ops.transfer_expedited", &|| shop.transfer(true));
    let request = shop.transfer(false).unwrap();
    let id = request.data["transfer_id"].as_str().unwrap();
    attempt("ops.transfer_shipped", &|| shop.ship(id));
    let sent = shop.ship(id).unwrap();
    assert_eq!(sent.data["sto"], sent.data["transfer"]);
    assert_eq!(
        sent.data["sto"]["updated_seq"],
        shop.db.latest_seq().unwrap()
    );
    attempt("ops.transfer_received", &|| shop.receive(id));
    let received = shop.receive(id).unwrap();
    assert_eq!(received.data["sto"], received.data["transfer"]);
    assert_eq!(
        received.data["sto"]["updated_seq"],
        shop.db.latest_seq().unwrap()
    );
    shop.pickup(sale()).unwrap();
}

#[test]
fn two_operators_cannot_ship_a_held_light_or_receive_another_transfers_stock() {
    let shop = Shop::two_plants(3);
    shop.set_aside(hold_request()).unwrap();
    let other = shop.transfer(true).unwrap();
    let request = shop.transfer(false).unwrap();
    let id = request.data["transfer_id"].as_str().unwrap();
    let together = |operation: &(dyn Fn() -> OpsServiceResult<OpsOutcome> + Sync)| {
        let barrier = Barrier::new(2);
        std::thread::scope(|s| {
            let first = s.spawn(|| {
                barrier.wait();
                operation()
            });
            barrier.wait();
            let second = operation();
            let first = first.join().unwrap();
            assert_ne!(first.is_ok(), second.is_ok(), "{first:?} {second:?}");
        });
    };
    together(&|| shop.ship(id));
    assert_eq!(shop.count("ops.transfer_shipped"), 1);
    together(&|| shop.receive(id));
    assert_eq!(shop.count("ops.transfer_received"), 1);
    shop.receive(other.data["transfer_id"].as_str().unwrap())
        .unwrap();
    shop.pickup(sale()).unwrap();
    assert_eq!(shop.count("ops.transfer_received"), 2);
    assert_eq!(shop.count("so.shipped"), 1);
}

#[test]
fn editing_a_pickup_keeps_the_same_reservation_and_uses_the_new_version_at_checkout() {
    let shop = Shop::stocked(1);
    shop.set_aside(hold_request()).unwrap();
    let day = date().succ_opt().unwrap();
    let note = "Leave the wrapped light in the back office.";
    let saved = shop.change_pickup(1, day, note).unwrap();
    let mut expected = hold_request();
    expected.requested_date = Some(day);
    expected.lines[0].requested_date = Some(day);
    expected.lines[0].configuration_json.as_mut().unwrap()["pickup_hold"]["staff_note"] = json!(note);
    assert_eq!(shop.diagnostics().order, expected);
    let replayed = SalesOrder::replay_from_store_for_company(&*shop.db, &"BIKES".into(), "SO-1").unwrap();
    assert_eq!(replayed.requested_delivery_date, day);
    assert!(!saved.notify_event.unwrap().to_string().contains(note));
    assert!(shop.change_pickup(1, date(), "Stale copy").is_err());
    assert!(shop.change_pickup(2, day, &"x".repeat(241)).is_err());
    assert!(shop.change_pickup(2, date().pred_opt().unwrap(), "").is_err());
    assert!(shop.pickup(sale()).is_err());
    assert_eq!(shop.diagnostics().order, expected);
    let mut second = hold_request();
    second.id = "SO-2".into();
    assert!(shop.set_aside(second).is_err());
    assert_eq!(shop.count("so.created"), 1);
    assert_eq!(shop.count("so.cancelled"), 0);
    assert_eq!(shop.count("ar.receipt_posted"), 0);
    assert_eq!(shop.stock(), Decimal::ONE);
    shop.change_pickup(2, day, "   ").unwrap();
    let ready = shop.diagnostics();
    assert_eq!(ready.pickup.unwrap().order_version, 3);
    assert_eq!(ready.order.lines[0].configuration_json, hold_request().lines[0].configuration_json);
    let mut request = sale();
    request["order_version"] = json!(3);
    shop.pickup(request).unwrap();
    assert!(shop.change_pickup(4, day, note).is_err());
    assert_eq!(shop.count("ar.receipt_posted"), 1);
    assert_eq!(shop.stock(), Decimal::ZERO);
    for event in shop.db.export_snapshot().unwrap() {
        assert!(!event.payload.to_string().contains(note));
    }
}

#[test]
fn editing_a_pickup_cannot_extend_an_expired_item_or_change_a_released_order() {
    let shop = Shop::stocked(1);
    let day = date().succ_opt().unwrap();
    shop.set_aside(hold_request()).unwrap();
    shop.db.with_writer_tx(|tx| {
        let mut item = MasterStore::get::<ItemRecord>(tx, "LIGHT")?.unwrap();
        item.data.plant_mrp.entry("SHOP".into()).or_default().discontinuation_date = Some(day);
        MasterStore::update(tx, &item.data, item.version)?;
        Ok(())
    }).unwrap();
    assert!(shop.change_pickup(1, day, "Do not save").is_err());
    assert_eq!(shop.diagnostics().order.requested_date, Some(date()));
    shop.release().unwrap();
    assert!(shop.change_pickup(2, date(), "Released").is_err());
    assert!(Shop::new(1).change_pickup(1, day, "Ordinary order").is_err());
}

#[test]
fn editing_a_pickup_and_collecting_the_last_item_cannot_both_use_the_same_version() {
    let shop = Shop::stocked(1);
    shop.set_aside(hold_request()).unwrap();
    let (edit, paid) = std::thread::scope(|s| {
        let payment = s.spawn(|| shop.pickup(sale()));
        let edit = shop.change_pickup(1, date().succ_opt().unwrap(), "New instructions");
        (edit, payment.join().unwrap())
    });
    assert_ne!(edit.is_ok(), paid.is_ok(), "{edit:?} {paid:?}");
    assert_eq!(shop.count("so.cancelled"), 0);
    assert_eq!(shop.count("so.created"), 1);
    assert_eq!(shop.count("ar.receipt_posted"), usize::from(paid.is_ok()));
    assert_eq!(shop.stock(), if paid.is_ok() { Decimal::ZERO } else { Decimal::ONE });
}

#[test]
fn a_staff_note_stays_on_the_hold_and_off_the_sale_and_return() {
    let shop = Shop::stocked(1);
    let mut order = hold_request();
    let note = "Get the dolly.\nMeet Nell by the gate.";
    order.lines[0].configuration_json = Some(json!({
        "pickup_hold":{"tax_rate":"7.5","staff_note":format!("  {note}  ")}
    }));
    let saved = shop.set_aside(order.clone()).unwrap();
    let terms = &saved.data["lines"][0]["configuration_json"]["pickup_hold"];
    assert_eq!(terms["staff_note"], note);
    assert_eq!(terms["tax_rate"], "7.5");
    assert_eq!(
        shop.diagnostics().order.lines[0]
            .configuration_json
            .as_ref()
            .unwrap()["pickup_hold"],
        *terms
    );
    let retried = shop.set_aside(order.clone()).unwrap();
    assert_eq!(retried.data, saved.data);
    assert!(retried.notify_event.is_none());
    order.lines[0].configuration_json.as_mut().unwrap()["pickup_hold"]["staff_note"] =
        json!("Use a cart.");
    assert!(shop.set_aside(order).is_err());
    let private = |document: Value| {
        let text = document.to_string();
        for field in [
            "pickup_hold",
            "staff_note",
            "Get the dolly.",
            "Meet Nell by the gate.",
        ] {
            assert!(
                !text.contains(field),
                "Unexpected {field} on a shared document."
            );
        }
    };
    private(saved.notify_event.unwrap());
    private(json!(shop.diagnostics().pickup.unwrap()));
    let paid = shop.pickup(sale()).unwrap();
    private(paid.data);
    private(paid.notify_event.unwrap());
    private(shop.pickup(sale()).unwrap().data);
    let returned = shop.books("books.invoices.credit", json!({
        "company":"BIKES", "source_receipt_id":"RCPT-4", "credit_id":"CREDIT-4", "date":date(),
        "customer_id":"NELL","customer_name":"Nell West","confirmed":true,"amount":"24","tax_amount":"1.98",
        "rma_restock":{"part_id":"LIGHT","quantity":"1","destination":"fg"}
    })).unwrap();
    private(returned);
    private(json!(shop.margin()));
    for event in shop.db.export_snapshot().unwrap() {
        private(event.payload);
    }
}

#[test]
fn a_staff_note_accepts_240_characters_and_cannot_inject_sales_notes() {
    let shop = Shop::stocked(1);
    let with_note = |note: Value| {
        let mut order = hold_request();
        order.lines[0].configuration_json = Some(json!({"pickup_hold":{"staff_note":note}}));
        order
    };
    for value in [
        json!("é".repeat(241)),
        json!("hidden\0text"),
        json!({}),
        json!(3),
        Value::Null,
    ] {
        assert!(shop.set_aside(with_note(value)).is_err());
    }
    let mut injected = with_note(json!("Bring a cart."));
    injected.notes.push(
        from_value(json!({
            "id":"fake", "created_at":"2026-01-01", "author":"Another clerk", "body":"Fake approval"
        }))
        .unwrap(),
    );
    assert!(shop.set_aside(injected).is_err());
    let mut public = hold_request();
    public.lines[0].configuration_json = Some(json!({"pickup_hold":{"notes":"Leave outside."}}));
    assert!(shop.set_aside(public).is_err());
    let text = "é".repeat(240);
    let saved = shop.set_aside(with_note(json!(text))).unwrap();
    assert_eq!(
        saved.data["lines"][0]["configuration_json"]["pickup_hold"],
        json!({"staff_note":text})
    );
    let empty = Shop::stocked(1)
        .set_aside(with_note(json!("  \n  ")))
        .unwrap();
    assert_eq!(
        empty.data["lines"][0]["configuration_json"]["pickup_hold"],
        json!({})
    );
}

#[test]
fn a_multi_line_pickup_hold_reserves_and_settles_every_item_atomically() {
    let shop = Shop::stocked(1);
    shop.db
        .with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &from_value::<ItemRecord>(json!({
                    "id":"TUBE","company":"BIKES","sku":"TUBE","name":"700x28c Tube",
                    "kind":"purchased","base_unit":"ea","standard_unit_cost_6dp":"4",
                    "default_sell_price":"9"
                }))?,
            )?;
            Ok(())
        })
        .unwrap();
    let company = CompanyCode::new("BIKES");
    let policy = build_tenant_ledger_policy(&shop.db, &company, "stock").unwrap();
    LedgerService::post_movement(
        &*shop.db,
        &shop.clerk,
        &policy,
        MovementRequest::goods_receipt_po(
            "BIKES",
            "SHOP",
            "Counter",
            "TUBE",
            Qty::each(1),
            Decimal::new(400, 2),
            date(),
            "PO-10",
        ),
    )
    .unwrap();

    // Multi-line hold where line 2 is short (qty 2 > 1 on hand) must fail with zero hold on LIGHT.
    let short_hold: SalesOrderRecord = from_value(json!({
        "id":"SO-SHORT", "company":"BIKES", "plant_id":"SHOP", "customer_id":"NELL",
        "order_date":date(), "requested_date":date(), "status":"confirmed", "currency":"USD",
        "payment_terms_days":0,
        "lines":[
            {"line_no":1, "item_id":"LIGHT","description":"Rear light", "qty_ordered":"1",
             "unit":"ea", "unit_price":"24", "requested_date":date(),
             "configuration_json":{"pickup_hold":{"tax_rate":"8.25"}}},
            {"line_no":2, "item_id":"TUBE","description":"700x28c Tube", "qty_ordered":"2",
             "unit":"ea", "unit_price":"9", "requested_date":date(),
             "configuration_json":{"pickup_hold":{"tax_rate":"8.25"}}}
        ]
    }))
    .unwrap();
    assert!(shop.set_aside(short_hold).is_err());
    assert_eq!(shop.count("so.created"), 0);

    // Valid 2-line hold reserves BOTH LIGHT and TUBE atomically.
    let two_line_hold: SalesOrderRecord = from_value(json!({
        "id":"SO-1", "company":"BIKES", "plant_id":"SHOP", "customer_id":"NELL",
        "order_date":date(), "requested_date":date(), "status":"confirmed", "currency":"USD",
        "payment_terms_days":0,
        "lines":[
            {"line_no":1, "item_id":"LIGHT","description":"Rear light", "qty_ordered":"1",
             "unit":"ea", "unit_price":"24", "requested_date":date(),
             "configuration_json":{"pickup_hold":{"tax_rate":"8.25"}}},
            {"line_no":2, "item_id":"TUBE","description":"700x28c Tube", "qty_ordered":"1",
             "unit":"ea", "unit_price":"9", "requested_date":date(),
             "configuration_json":{"pickup_hold":{"tax_rate":"8.25"}}}
        ]
    }))
    .unwrap();
    shop.set_aside(two_line_hold).unwrap();
    assert!(shop.diagnostics().pickup.is_some());

    // A walk-in buyer cannot grab the held TUBE while the 2-line hold is active.
    let walkin_tube = json!({
        "company":"BIKES", "receipt_id":"WALK-TUBE", "date":date(),
        "part_id":"TUBE", "plant":"SHOP", "storage_location":"Counter",
        "quantity":"1", "unit_price":"9", "currency":"USD", "tax_rate":"8.25",
        "amount_paid":"9.74", "payment":"cash", "confirmed":true
    });
    assert!(shop.books("books.counter.sale", walkin_tube).is_err());

    // Picking up the 2-line hold settles both items on one receipt ($24 + $9 = $33, 8.25% tax = $2.72 -> $35.72).
    let pickup_both = json!({
        "company":"BIKES", "receipt_id":"RCPT-MULTI", "date":date(),
        "customer_id":"NELL", "line_no":1, "order_version":1,
        "plant":"SHOP", "currency":"USD", "tax_rate":"8.25",
        "amount_paid":"35.72", "payment":"card", "confirmed":true,
        "lines":[
            {"part_id":"LIGHT", "storage_location":"Counter", "quantity":"1", "unit_price":"24"},
            {"part_id":"TUBE", "storage_location":"Counter", "quantity":"1", "unit_price":"9"}
        ]
    });
    let paid: BooksInvoice = from_value(shop.pickup(pickup_both).unwrap().data).unwrap();
    assert_eq!(paid.grand_total, Decimal::new(3572, 2));
    assert_eq!(paid.lines.len(), 2);
    assert_eq!(shop.stock(), Decimal::ZERO);
}
