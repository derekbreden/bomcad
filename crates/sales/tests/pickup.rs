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
    CompanyRecord, CustomerRecord, ItemRecord, MasterStore, SalesOrderRecord, SalesOrderStatus,
};
use bomcad_platform_db::TenantDb;
use bomcad_sales::{
    SalesOrder,
    orders_service::{
        SalesOrdersCaller, SalesOrdersOutcome, SalesOrdersResult,
        fulfillment::ship_order,
        margin::{MarginQuery, OrderMargin, order_margin},
        pickup::pick_up_order,
    },
    workbench::{
        WorkbenchCaller,
        diagnostics::{SalesOrderDiagnosticsResult, get_sales_order_diagnostics},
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

struct Shop {
    db: Arc<TenantDb>,
    dir: tempfile::TempDir,
    clerk: Actor,
}

impl Shop {
    fn new(qty: i64) -> Self {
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
        let shop = Self { db, dir, clerk };
        shop.hold("SO-1");
        shop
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
    let pickup = receipt.pickup.unwrap();
    assert_eq!(pickup.order_id, "SO-1");
    assert_eq!(receipt.total_cost, Decimal::new(1125, 2));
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
        [receipt.stock_event_id]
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
