use super::*;

#[test]
fn a_customer_reply_keeps_the_salesperson_who_sent_the_quote() {
    let db = seed_quote_fixture("QT-1");
    for (who, status, kind) in [("shari", "sent", lifecycle::EV_SENT), ("sam", "accepted", lifecycle::EV_ACCEPTED)] {
        db.append(&[EventEnvelope::new(
            CompanyCode::new("US01"),
            None,
            who,
            "sales",
            lifecycle::QUOTE_AGG,
            "QT-1",
            kind,
            json!({"quote_id":"QT-1","to_status":status,"customer_po":"PO-91"}),
        )])
        .unwrap();
    }
    for (id, mine) in [("shari", true), ("sam", false)] {
        let actor = Actor {
            id: id.into(),
            ..sales_rep_actor()
        };
        let result = list_quotes(
            &db,
            SalesOrdersCaller {
                actor: &actor,
                is_agent: false,
            },
            ListSalesQuotesQuery {
                company: Some("US01".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let quote = &result.data["quotes"][0];
        assert_eq!(quote["sent_by"], "shari");
        assert_eq!(quote["sent_by_me"], mine);
        assert_eq!(quote["customer_po"], "PO-91");
    }
}

#[test]
fn accepted_ship_date_holds_for_standard_quotes_too() {
    let db = seed_quote_fixture("QT-ACCEPTED");
    let mut quote = db
        .with_reader(|c| MasterStore::get::<QuoteEstimateRecord>(c, "QT-ACCEPTED"))
        .unwrap()
        .unwrap()
        .data;
    let today = business_date(Utc::now(), None);
    let due = today + chrono::Duration::days(11);
    quote.status = QuoteStatus::Approved;
    quote.lines[0].configuration_json = Some(json!({"requested_ship_date":due}));
    let mut req = default_award_req();
    assert_eq!(
        configuration::order_dates(&quote, &req, today, 14, Decimal::from(5), None)
            .unwrap()
            .0,
        due
    );
    req.requested_ship_date = Some(due + chrono::Duration::days(2));
    assert!(configuration::order_dates(&quote, &req, today, 14, Decimal::from(5), None).is_err());
}

#[test]
fn the_order_uses_the_buyers_po_and_terms_recorded_at_acceptance() {
    let id = "QT-NET";
    let db = seed_quote_fixture(id);
    let actor = sales_rep_actor();
    let caller = SalesOrdersCaller {
        actor: &actor,
        is_agent: false,
    };
    db.append(&[EventEnvelope::new(
        CompanyCode::new("US01"),None,"shari","sales",lifecycle::QUOTE_AGG,id,
        lifecycle::EV_ACCEPTED,
        json!({"quote_id":id,"to_status":"accepted","customer_po":"PO-91","accepted_terms":{
            "key":"OFFER","seller":"Mill Supply","buyer":"Apex Fabrication","days":14,"currency":"USD"
        }}),
    )]).unwrap();
    let mut req = default_award_req();
    assert!(award_quote(&db, &books_dir(), caller, id, default_award_req()).is_err());
    req.customer_po = None;
    let created = award_quote(&db, &books_dir(), caller, id, req).unwrap();
    let order = &created.data["sales_order_record"];
    assert_eq!(order["customer_po"], "PO-91");
    assert_eq!(order["payment_terms_days"], 14);
}

#[test]
fn the_order_is_dated_the_day_the_customer_accepted() {
    let id = "QT-TUE";
    let db = seed_quote_fixture(id);
    let today = business_date(Utc::now(), Some(0));
    let tuesday = today - chrono::Duration::days(2);
    db.with_writer_tx(|tx| {
        let mut quote = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
        quote.data.valid_until = Some(tuesday);
        MasterStore::update(tx, &quote.data, quote.version)?;
        Ok(())
    })
    .unwrap();
    let accepted_at = tuesday.and_hms_opt(12, 0, 0).unwrap().and_utc();
    db.append(&[EventEnvelope::new(
        CompanyCode::new("US01"), None, "shari", "sales", lifecycle::QUOTE_AGG, id,
        lifecycle::EV_ACCEPTED,
        json!({"quote_id": id, "to_status": "accepted", "occurred_at": accepted_at}),
    )]).unwrap();
    let owner = Actor::system_admin("derek");
    let caller = SalesOrdersCaller { actor: &owner, is_agent: false };
    let created = award_quote(&db, &books_dir(), caller, id, AwardSalesQuoteRequest {
        utc_offset_minutes: Some(0),
        ..default_award_req()
    })
    .unwrap();
    assert_eq!(created.data["sales_order_record"]["order_date"], json!(tuesday));
}
