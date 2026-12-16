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
