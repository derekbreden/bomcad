use super::*;

#[test]
fn a_customer_reply_keeps_the_salesperson_who_sent_the_quote() {
    let db = seed_quote_fixture("QT-1");
    for (who, status) in [("shari", "sent"), ("sam", "accepted")] {
        db.append(&[EventEnvelope::new(
            CompanyCode::new("US01"),
            None,
            who,
            "crm",
            CRM_QUOTE_LIFECYCLE_AGG,
            "QT-1",
            CRM_EV_QUOTE_LIFECYCLE_CHANGED,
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
