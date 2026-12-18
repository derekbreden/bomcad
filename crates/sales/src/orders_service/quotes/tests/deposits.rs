use super::*;
use bomcad_ledger::{
    LedgerService, MovementRequest, inventory_service::build_tenant_ledger_policy,
};

use crate::workbench::{WorkbenchCaller, get_sales_order_diagnostics};

#[test]
fn a_declined_deposit_cannot_leave_a_collectible_order() {
    let db = seed_quote_fixture("QT-PAID");
    let actor = Actor::system_admin("Jo");
    let company = CompanyCode::new("US01");
    let today = business_date(Utc::now(), None);
    let stock = MovementRequest::goods_receipt_po(
        "US01",
        "P100",
        "Counter",
        "PART-DEP-1",
        Qty::each(10),
        Decimal::from(120),
        today,
        "PO-1",
    );
    let policy = build_tenant_ledger_policy(&db, &company, "stock").unwrap();
    LedgerService::post_movement(db.as_ref(), &actor, &policy, stock).unwrap();
    let award = |id, pct| {
        award_quote(
            &db,
            &books_dir(),
            SalesOrdersCaller {
                actor: &actor,
                is_agent: false,
            },
            id,
            AwardSalesQuoteRequest {
                deposit_pct: Some(FlexDec::Int(pct)),
                ..default_award_req()
            },
        )
    };
    db.with_writer_tx(|tx| {
        tx.execute_batch("CREATE TRIGGER decline BEFORE INSERT ON events WHEN NEW.event_type = 'journal.posted' BEGIN SELECT RAISE(ABORT, 'deposit declined'); END")?;
        Ok(())
    }).unwrap();
    let before = db.latest_seq().unwrap();
    assert!(
        award("QT-PAID", 25)
            .unwrap_err()
            .to_string()
            .contains("deposit declined")
    );
    assert_eq!(db.latest_seq().unwrap(), before);
    db.with_writer_tx(|tx| {
        let quote = MasterStore::get::<QuoteEstimateRecord>(tx, "QT-PAID")?
            .unwrap()
            .data;
        assert_eq!(quote.status, QuoteStatus::Sent);
        assert!(quote.converted_so_id.is_none());
        assert!(
            MasterStore::list::<SalesOrderRecord>(tx, &Default::default())?
                .items
                .is_empty()
        );
        tx.execute_batch("DROP TRIGGER decline")?;
        Ok(())
    })
    .unwrap();

    let collect = |id, pct| {
        let order = award(id, pct).unwrap().data;
        let id = order["sales_order_record"]["id"].as_str().unwrap();
        let diagnostics = get_sales_order_diagnostics(
            &db,
            &WorkbenchCaller {
                actor: &actor,
                display_name: "Jo",
                is_agent: false,
            },
            id,
            Some("US01"),
            vec![],
        )
        .unwrap();
        diagnostics.pickup
    };
    assert!(collect("QT-PAID", 25).is_none());
    let mut second = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<QuoteEstimateRecord>(conn, "QT-PAID")?
                .unwrap()
                .data)
        })
        .unwrap();
    second.id = "QT-UNPAID".into();
    second.converted_so_id = None;
    second.status = QuoteStatus::Sent;
    second.approved_at = None;
    db.with_writer_tx(|tx| MasterStore::create(tx, &second))
        .unwrap();
    assert!(collect("QT-UNPAID", 0).is_some());
}
