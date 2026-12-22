use super::*;
use crate::orders_service::quotes::lifecycle::{QuoteRevisionsQuery, Transition};

fn owner() -> Actor {
    Actor::system_admin("sales")
}

fn as_caller(actor: &Actor) -> SalesOrdersCaller<'_> {
    SalesOrdersCaller { actor, is_agent: false }
}

fn record(db: &TenantDb, actor: &Actor, quote_id: &str, to: &str) {
    let step = Transition::new(quote_id, "draft", to, &actor.id, Utc::now());
    db.append(&[step.event(&CompanyCode::new("US01")).unwrap()]).unwrap();
}

fn seed_quote(db: &TenantDb, quote_id: &str, status: QuoteStatus, converted_so_id: Option<&str>) {
    let future_valid = business_date(Utc::now(), None) + chrono::Duration::days(30);
    let quote: QuoteEstimateRecord = serde_json::from_value(json!({
        "id": quote_id,
        "company": "US01",
        "customer_id": "CUST-01",
        "quote_date": business_date(Utc::now(), None),
        "valid_until": future_valid,
        "title": format!("Quote {quote_id}"),
        "status": status,
        "converted_so_id": converted_so_id,
        "lines": [{
            "line_no": 1,
            "item_id": "PART-01",
            "description": "Machined Housing",
            "qty": "5",
            "unit": Unit::Ea,
            "unit_price": "150.00",
            "line_total": "750.00"
        }]
    }))
    .expect("quote record");
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(tx, &quote)?;
        Ok(())
    })
    .expect("seed quote");
}

fn sales_view(db: &TenantDb, actor: &Actor, id: &str) -> Value {
    let result = list_quotes(
        db,
        as_caller(actor),
        ListSalesQuotesQuery {
            company: Some("US01".into()),
            ..Default::default()
        },
    )
    .unwrap();
    result.data["quotes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["id"] == id)
        .unwrap()
        .clone()
}

fn revisions(db: &TenantDb, actor: &Actor, id: &str) -> Value {
    quote_revisions(
        db,
        as_caller(actor),
        id,
        QuoteRevisionsQuery {
            company: Some("US01".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .data
}

#[test]
fn an_acceptance_keeps_the_day_the_customer_said_yes() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    let today = business_date(Utc::now(), Some(0));
    let tuesday = today - chrono::Duration::days(2);
    for id in ["QT-TUE", "QT-AHEAD", "QT-EARLY"] {
        seed_quote(&db, id, QuoteStatus::Sent, None);
    }
    db.with_writer_tx(|tx| {
        for (id, dated, valid) in [
            ("QT-TUE", tuesday - chrono::Duration::days(1), tuesday),
            ("QT-EARLY", today, today + chrono::Duration::days(30)),
        ] {
            let prior = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
            let mut quote = prior.data;
            quote.quote_date = dated;
            quote.valid_until = Some(valid);
            MasterStore::update(tx, &quote, prior.version)?;
        }
        Ok(())
    })
    .unwrap();
    let accept = |id: &str, day| {
        accept_quote(&db, as_caller(&actor), id, QuoteActionRequest {
            accepted_on: Some(day),
            utc_offset_minutes: Some(0),
            ..Default::default()
        })
    };

    let accepted = accept("QT-TUE", tuesday).unwrap();
    let at: DateTime<Utc> = serde_json::from_value(accepted.data["accepted_at"].clone()).unwrap();
    assert_eq!(at.date_naive(), tuesday);
    let saved = db
        .with_reader(|c| MasterStore::get::<QuoteEstimateRecord>(c, "QT-TUE"))
        .unwrap()
        .unwrap();
    assert_eq!(saved.data.approved_at.map(|at| at.date_naive()), Some(tuesday));
    assert!(accept("QT-AHEAD", today + chrono::Duration::days(1)).is_err());
    assert!(accept("QT-EARLY", today - chrono::Duration::days(1)).is_err());
    assert!(accept("QT-EARLY", today).is_ok());
}

#[test]
fn a_reply_can_be_recorded_through_the_last_day_at_the_selling_desk() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    let id = "QT-TODAY";
    seed_quote(&db, id, QuoteStatus::Sent, None);
    let west = Some(-720);
    let east = Some(840);
    let date = business_date(Utc::now(), west);
    db.with_writer_tx(|tx| {
        let prior = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
        let mut quote = prior.data;
        quote.quote_date = date;
        quote.valid_until = Some(date);
        MasterStore::update(tx, &quote, prior.version)?;
        Ok(())
    })
    .unwrap();
    let answer = |utc_offset_minutes| {
        accept_quote(&db, as_caller(&actor), id, QuoteActionRequest {
            utc_offset_minutes,
            ..Default::default()
        })
    };
    assert!(answer(east).is_err());
    assert!(answer(west).is_ok());
}

#[test]
fn a_reply_identifies_the_offer_even_after_sending_and_excludes_changed_prices() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    let id = "QT-BUYER";
    seed_quote(&db, id, QuoteStatus::Draft, None);
    let before = sales_view(&db, &actor, id);
    let action = || QuoteActionRequest {
        offer_key: Some(before["offer_key"].as_str().unwrap().into()),
        ..Default::default()
    };
    send_quote(&db, as_caller(&actor), id, action()).unwrap();
    assert_eq!(sales_view(&db, &actor, id)["offer_key"], before["offer_key"]);
    db.with_writer_tx(|tx| {
        let prior = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
        let mut changed = prior.data;
        changed.lines[0].unit_price += Decimal::ONE;
        changed.lines[0].line_total += Decimal::from(5);
        MasterStore::update(tx, &changed, prior.version)?;
        Ok(())
    })
    .unwrap();
    assert_ne!(sales_view(&db, &actor, id)["offer_key"], before["offer_key"]);
    assert!(accept_quote(&db, as_caller(&actor), id, action()).is_err());
    assert_eq!(sales_view(&db, &actor, id)["status"], "sent");
}

#[test]
fn accepting_locks_the_offered_terms_even_when_customer_defaults_change() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    let id = "QT-CREDIT";
    seed_quote(&db, id, QuoteStatus::Draft, None);
    db.with_writer_tx(|tx| {
        let account: CustomerRecord = serde_json::from_value(json!({
            "id":"CUST-01","company":"US01","code":"HPR","name":"High Plains","payment_terms_days":0
        }))?;
        MasterStore::create(tx, &account)?;
        Ok(())
    })
    .unwrap();
    let change = |days| {
        db.with_writer_tx(|tx| {
            let stored = MasterStore::get::<CustomerRecord>(tx, "CUST-01")?.unwrap();
            let mut account = stored.data;
            account.payment_terms_days = days;
            MasterStore::update(tx, &account, stored.version)?;
            Ok(())
        })
        .unwrap();
    };
    let before = sales_view(&db, &actor, id);
    let action = || QuoteActionRequest {
        offer_key: Some(before["offer_key"].as_str().unwrap().into()),
        ..Default::default()
    };
    send_quote(&db, as_caller(&actor), id, action()).unwrap();
    change(30);
    assert!(accept_quote(&db, as_caller(&actor), id, action()).is_err());
    change(0);
    accept_quote(&db, as_caller(&actor), id, action()).unwrap();
    change(60);
    let accepted = sales_view(&db, &actor, id);
    assert_eq!(accepted["payment_terms_days"], 0);
    assert_eq!(accepted["offer_buyer"], "High Plains");
    assert_eq!(accepted["offer_key"], before["offer_key"]);
}

#[test]
fn a_counteroffer_revises_the_quote_under_its_number_with_no_po_or_stale_acceptance() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    let id = "QT-PROPOSAL";
    seed_quote(&db, id, QuoteStatus::Sent, None);
    let before = sales_view(&db, &actor, id);
    let proposal = || {
        let mut line: QuoteLineRecord = serde_json::from_value(before["lines"][0].clone()).unwrap();
        line.qty = Decimal::from(10);
        line.unit_price = Decimal::from(129);
        line.line_total = Decimal::from(1290);
        ReviseQuoteRequest {
            offer_key: Some(before["offer_key"].as_str().unwrap().into()),
            customer_request: Some("June asks for ten at 125".into()),
            proposed_lines: Some(vec![line]),
            ..Default::default()
        }
    };
    let mut wrong = proposal();
    wrong.offer_key = Some("another offer".into());
    assert!(revise_quote(&db, as_caller(&actor), id, wrong).is_err());
    let mut wrong = proposal();
    wrong.proposed_lines.as_mut().unwrap()[0].qty = Decimal::from(11);
    assert!(revise_quote(&db, as_caller(&actor), id, wrong).is_err());
    let result = revise_quote(&db, as_caller(&actor), id, proposal()).unwrap();
    assert!(revise_quote(&db, as_caller(&actor), id, proposal()).is_err());
    assert_eq!(result.data["quote"]["id"], id);
    assert_eq!(result.data["revision"], 2);

    let current = sales_view(&db, &actor, id);
    assert_eq!(current["revision"], 2);
    assert_eq!(current["lifecycle_status"], "draft");
    assert_eq!(current["customer_request"], "June asks for ten at 125");
    assert!(current["customer_po"].is_null() && current["notes"].is_null());
    assert_eq!(current["lines"][0]["qty"], "10");
    assert_ne!(current["offer_key"], before["offer_key"]);
    let history = revisions(&db, &actor, id);
    assert_eq!(history["revisions"].as_array().unwrap().len(), 2);
    assert_eq!(history["revisions"][0]["revision"], 1);
    assert_eq!(history["revisions"][0]["lifecycle_status"], "revised");
    assert_eq!(history["revisions"][1]["customer_request"], "June asks for ten at 125");

    send_quote(&db, as_caller(&actor), id, QuoteActionRequest::default()).unwrap();
    let accept = |offer: &Value| QuoteActionRequest {
        offer_key: Some(offer["offer_key"].as_str().unwrap().into()),
        customer_po: Some("PO-105".into()),
        notes: Some("June Moreno".into()),
        ..Default::default()
    };
    assert!(accept_quote(&db, as_caller(&actor), id, accept(&before)).is_err());
    accept_quote(&db, as_caller(&actor), id, accept(&current)).unwrap();
    let accepted = sales_view(&db, &actor, id);
    assert_eq!(accepted["customer_po"], "PO-105");
    assert_eq!(accepted["buyer_note"], "June Moreno");
}

#[test]
fn customer_must_choose_one_offered_batch_and_cannot_switch_after_acceptance() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    let id = "QT-OPTIONS";
    seed_quote(&db, id, QuoteStatus::Sent, None);
    db.with_writer_tx(|tx| {
        let stored = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
        let mut quote = stored.data;
        let mut batch = quote.lines.remove(0);
        quote.mode = QuoteMode::MutuallyExclusiveQtyBreaks;
        for qty in [12, 20, 50] {
            batch.qty = Decimal::from(qty);
            batch.line_total = batch.unit_price * batch.qty;
            quote.qty_options.push(serde_json::from_value(json!({
                "option_id":qty.to_string(),"label":"Machined housing","qty":qty.to_string(),
                "unit_price":"150.00","total_price":batch.line_total.to_string(),"batch":batch
            }))?);
        }
        MasterStore::update(tx, &quote, stored.version)?;
        Ok(())
    })
    .unwrap();
    let accept = |qty: Option<i64>| {
        accept_quote(&db, as_caller(&actor), id, QuoteActionRequest {
            selected_qty: qty.map(FlexDec::Int),
            ..Default::default()
        })
    };
    let history = revisions(&db, &actor, id);
    assert!(history["revisions"][0]["grand_total"].is_null());
    assert_eq!(history["revisions"][0]["option_count"], 3);
    assert!(accept(None).is_err());
    assert!(accept(Some(19)).is_err());
    let accepted = accept(Some(20)).unwrap();
    let saved: QuoteEstimateRecord = serde_json::from_value(accepted.data["quote"].clone()).unwrap();
    assert_eq!(saved.lines.len(), 1);
    assert_eq!(saved.lines[0].qty, Decimal::from(20));
    assert_eq!(saved.lines[0].line_total, Decimal::from(3000));
    assert_eq!(saved.qty_options.iter().filter(|o| o.selected).count(), 1);
    assert!(accept(Some(12)).is_err());
}

#[test]
fn converted_quotes_report_converted_and_reject_all_lifecycle_transitions() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    seed_quote(&db, "QT-CONV-BOTH", QuoteStatus::Converted, Some("SO-2026-0001"));
    seed_quote(&db, "QT-CONV-SO-ONLY", QuoteStatus::Sent, Some("SO-2026-0002"));
    seed_quote(&db, "QT-CONV-STATUS-ONLY", QuoteStatus::Converted, None);
    for id in ["QT-CONV-BOTH", "QT-CONV-SO-ONLY", "QT-CONV-STATUS-ONLY"] {
        record(&db, &actor, id, "sent");
    }
    for id in ["QT-CONV-BOTH", "QT-CONV-SO-ONLY", "QT-CONV-STATUS-ONLY"] {
        let history = revisions(&db, &actor, id);
        assert_eq!(history["revisions"][0]["lifecycle_status"], "converted", "{id}");
        let refused = |result: SalesOrdersResult<SalesOrdersOutcome>| {
            matches!(result, Err(SalesOrdersError::Validation(ref m)) if m.contains("converted"))
        };
        assert!(refused(revise_quote(&db, as_caller(&actor), id, ReviseQuoteRequest::default())), "{id}");
        assert!(refused(send_quote(&db, as_caller(&actor), id, QuoteActionRequest::default())), "{id}");
        assert!(refused(accept_quote(&db, as_caller(&actor), id, QuoteActionRequest::default())), "{id}");
        assert!(refused(expire_quote(&db, as_caller(&actor), id, QuoteActionRequest::default())), "{id}");
    }
}

#[test]
fn an_accepted_quote_that_lapsed_revises_with_a_fresh_validity() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    let today = business_date(Utc::now(), None);
    let expired: QuoteEstimateRecord = serde_json::from_value(json!({
        "id": "QT-ACC-EXP",
        "company": "US01",
        "customer_id": "CUST-01",
        "quote_date": today - chrono::Duration::days(35),
        "valid_until": today - chrono::Duration::days(5),
        "title": "Expired Accepted Quote",
        "status": QuoteStatus::Approved,
        "lines": [{
            "line_no": 1, "item_id": "PART-01", "description": "Machined Housing",
            "qty": "5", "unit": Unit::Ea, "unit_price": "150.00", "line_total": "750.00"
        }]
    }))
    .unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(tx, &expired)?;
        Ok(())
    })
    .unwrap();
    record(&db, &actor, "QT-ACC-EXP", "accepted");
    assert_eq!(revisions(&db, &actor, "QT-ACC-EXP")["revisions"][0]["lifecycle_status"], "expired");

    let revised = revise_quote(&db, as_caller(&actor), "QT-ACC-EXP", ReviseQuoteRequest {
        company: Some("US01".into()),
        reason: Some("Refresh expired accepted quote".into()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(revised.data["quote"]["id"], "QT-ACC-EXP");
    assert_eq!(revised.data["lifecycle_status"], "draft");
    assert_eq!(revised.data["quote"]["valid_until"], (today + chrono::Duration::days(30)).to_string());
    let history = revisions(&db, &actor, "QT-ACC-EXP");
    assert_eq!(history["revisions"][0]["lifecycle_status"], "revised");
    assert_eq!(history["revisions"][1]["lifecycle_status"], "draft");
    assert_eq!(history["revisions"][1]["reason"], "Refresh expired accepted quote");

    seed_quote(&db, "QT-ACC-LIVE", QuoteStatus::Approved, None);
    let live = revise_quote(&db, as_caller(&actor), "QT-ACC-LIVE", ReviseQuoteRequest::default())
        .expect_err("a current accepted quote is final");
    assert!(matches!(live, SalesOrdersError::Validation(ref m) if m.contains("accepted")), "{live:?}");
}

#[test]
fn quotes_change_only_through_the_quote_engine() {
    let db = TenantDb::open_in_memory().unwrap();
    let actor = owner();
    seed_quote(&db, "QT-LOCKED", QuoteStatus::Sent, None);
    let stored = db
        .with_reader(|c| MasterStore::get::<QuoteEstimateRecord>(c, "QT-LOCKED"))
        .unwrap()
        .unwrap();
    let mut reset = serde_json::to_value(&stored.data).unwrap();
    reset["status"] = json!("draft");
    assert!(bomcad_master::MasterEngine::update_entity(&db, &actor, "quotes", "QT-LOCKED", stored.version, reset.clone()).is_err());
    reset["id"] = json!("QT-NEW");
    assert!(bomcad_master::MasterEngine::create_entity(&db, &actor, "quotes", reset).is_err());
}

#[test]
fn accepted_quote_allows_only_approved_engineering_correction_in_place() {
    use bomcad_issues::{IssueEngine as Tickets, TransitionIssueRequest};

    let db = seed_quote_fixture("QT-ENG-1");
    let actor = owner();
    let lead = Actor {
        id: "pat".into(),
        display_name: "Pat Lead".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    let today = business_date(Utc::now(), None);
    let components = json!([{"part_id": "BOARD", "unit": "ea", "qty_required": "10"}]);
    let make_study = |rev: &str, price: &str, revision_of: Option<&str>| {
        let mut evidence = json!({
            "effectiveDate": "2026-12-15",
            "currentPart": "BOARD",
            "proposedPart": "BOARD",
            "currentQty": "1",
            "proposedQty": "2",
            "unit": "ea",
            "basis": "per assembly",
            "reason": "Adjust enclosure spacing",
            "measurement": "4 mm clear",
            "shortages": "",
            "orderImpact": "",
            "workOrders": [],
            "salesOrders": []
        });
        if let Some(parent) = revision_of {
            evidence["revisionOf"] = json!(parent);
        }
        json!({
            "tenant": "telemetry",
            "company": "US01",
            "plant": "P100",
            "effectiveDate": "2026-12-15",
            "bomId": "BOM-1",
            "partId": "PART-DEP-1",
            "partName": "Precision Manifold",
            "unit": "ea",
            "fromRevision": "A",
            "toRevision": rev,
            "change": "Adjust enclosure spacing",
            "quantity": 5,
            "currentMaterialCost": 500,
            "materialCost": 650,
            "unitPrice": price,
            "components": components,
            "evidence": evidence
        })
    };
    let make_line = |study: Value, unit_price: &str, total: &str| -> QuoteLineRecord {
        serde_json::from_value(json!({
            "line_no": 10,
            "item_id": "PART-DEP-1",
            "description": "Manifold with two boards",
            "qty": "5",
            "unit": "ea",
            "unit_price": unit_price,
            "line_total": total,
            "is_configured_mto": true,
            "configured_bom_json": { "lines": components },
            "configured_routing_json": { "plant": "P100" },
            "configuration_json": { "study": study }
        }))
        .unwrap()
    };

    let study_b = make_study("B", "400.00", None);
    db.with_writer_tx(|tx| {
        let stored = MasterStore::get::<QuoteEstimateRecord>(tx, "QT-ENG-1")?.unwrap();
        let mut q = stored.data;
        q.quote_date = today;
        q.valid_until = Some(today + chrono::Duration::days(30));
        q.status = QuoteStatus::Draft;
        q.lines = vec![make_line(study_b.clone(), "400.00", "2000.00")];
        MasterStore::update(tx, &q, stored.version)?;
        Ok(())
    })
    .unwrap();

    send_quote(&db, as_caller(&actor), "QT-ENG-1", QuoteActionRequest::default()).unwrap();
    accept_quote(&db, as_caller(&actor), "QT-ENG-1", QuoteActionRequest {
        customer_po: Some("HPR-834".into()),
        ..Default::default()
    })
    .unwrap();

    Tickets::create_project(
        &db,
        &lead,
        serde_json::from_value(json!({
            "key": "ENG",
            "name": "Engineering",
            "company": "US01",
            "workflow_preset": "engineering_quality"
        }))
        .unwrap(),
    )
    .unwrap();

    let submit_ticket = |study: &Value, title: &str| {
        Tickets::create_issue(
            &db,
            &lead,
            serde_json::from_value(json!({
                "project_key": "ENG",
                "issue_type": "change_request",
                "title": title,
                "description": "Engineering review for manifold batch",
                "custom_fields": { "change_study": study },
                "initial_links": [{"kind": "domain_entity", "entity_kind": "part", "entity_id": "PART-DEP-1"}]
            }))
            .unwrap(),
        )
        .unwrap()
    };
    let transition = |key: &str, version: u64, action: &str, note: &str| {
        Tickets::transition_issue(
            &db,
            &lead,
            key,
            TransitionIssueRequest {
                budget_available_cents: None,
                fit_verification: None,
                expected_version: version,
                action: action.into(),
                resolution: None,
                comment: Some(note.into()),
            },
        )
        .unwrap()
    };

    let eng1 = submit_ticket(&study_b, "Rev B review");
    transition(&eng1.issue.key, eng1.issue.version, "Return for revision", "Adjust spacing");

    let study_c_ticket = make_study("C", "420.00", Some(&eng1.issue.key));
    let eng2 = submit_ticket(&study_c_ticket, "Rev C correction");

    // Non-correction revision on accepted quote still fails.
    let plain_err = revise_quote(&db, as_caller(&actor), "QT-ENG-1", ReviseQuoteRequest {
        title: Some("Renamed".into()),
        ..Default::default()
    })
    .expect_err("non-correction revision on accepted quote must fail");
    assert!(matches!(plain_err, SalesOrdersError::Validation(ref m) if m.contains("accepted")));

    let mut study_c_linked = study_c_ticket.clone();
    study_c_linked["ticketId"] = json!(eng2.issue.key);
    let corrected_line = make_line(study_c_linked.clone(), "420.00", "2100.00");

    // Unapproved ENG-2 cannot revise the accepted quote.
    assert!(revise_quote(&db, as_caller(&actor), "QT-ENG-1", ReviseQuoteRequest {
        company: Some("US01".into()),
        proposed_lines: Some(vec![corrected_line.clone()]),
        reason: Some("Engineering correction · ENG-2".into()),
        ..Default::default()
    })
    .is_err());

    let verified = transition(&eng2.issue.key, eng2.issue.version, "Record verification", "Fits");
    transition(&eng2.issue.key, verified.issue.version, "Approve revision", "Approved for 5");

    // Smuggling replaces_quote_id is rejected even after approval.
    let mut with_legacy = corrected_line.clone();
    with_legacy.configuration_json.as_mut().unwrap()["replaces_quote_id"] = json!("QT-ENG-1");
    assert!(revise_quote(&db, as_caller(&actor), "QT-ENG-1", ReviseQuoteRequest {
        company: Some("US01".into()),
        proposed_lines: Some(vec![with_legacy]),
        ..Default::default()
    })
    .is_err());

    // Approved engineering correction revises QT-ENG-1 in-place to Revision 2 (draft, no PO).
    let revised = revise_quote(&db, as_caller(&actor), "QT-ENG-1", ReviseQuoteRequest {
        company: Some("US01".into()),
        proposed_lines: Some(vec![corrected_line]),
        reason: Some("Engineering correction · ENG-2".into()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(revised.data["quote"]["id"], "QT-ENG-1");
    assert_eq!(revised.data["revision"], 2);
    assert_eq!(revised.data["lifecycle_status"], "draft");

    let current = sales_view(&db, &actor, "QT-ENG-1");
    assert_eq!(current["revision"], 2);
    assert_eq!(current["lifecycle_status"], "draft");
    assert!(current["customer_po"].is_null());
    assert_eq!(current["lines"][0]["unit_price"], "420.00");
    assert_eq!(current["lines"][0]["configuration_json"]["study"]["toRevision"], "C");
    assert_eq!(current["lines"][0]["configuration_json"]["study"]["ticketId"], "ENG-2");
    assert!(current["lines"][0]["configuration_json"].get("replaces_quote_id").is_none());

    let history = revisions(&db, &actor, "QT-ENG-1");
    assert_eq!(history["revisions"].as_array().unwrap().len(), 2);
    assert_eq!(history["revisions"][0]["revision"], 1);
    assert_eq!(history["revisions"][0]["lifecycle_status"], "revised");
    assert_eq!(history["revisions"][0]["customer_po"], "HPR-834");
    assert_eq!(history["revisions"][0]["study"]["toRevision"], "B");
    assert_eq!(history["revisions"][0]["lines"][0]["unit_price"], "400.00");
    assert_eq!(history["revisions"][1]["revision"], 2);
    assert_eq!(history["revisions"][1]["lifecycle_status"], "draft");
    assert!(history["revisions"][1]["customer_po"].is_null());
    assert_eq!(history["revisions"][1]["study"]["toRevision"], "C");
    assert_eq!(history["revisions"][1]["reason"], "Engineering correction · ENG-2");

    // Once Revision 2 (approved ENG-2) is sent and accepted with HPR-836, another correction is rejected.
    send_quote(&db, as_caller(&actor), "QT-ENG-1", QuoteActionRequest::default()).unwrap();
    accept_quote(&db, as_caller(&actor), "QT-ENG-1", QuoteActionRequest {
        customer_po: Some("HPR-836".into()),
        ..Default::default()
    })
    .unwrap();

    let study_d_ticket = make_study("D", "430.00", Some(&eng2.issue.key));
    let eng3 = submit_ticket(&study_d_ticket, "Rev D follow-up");
    let v3 = transition(&eng3.issue.key, eng3.issue.version, "Record verification", "Checked");
    transition(&eng3.issue.key, v3.issue.version, "Approve revision", "Approved");
    let mut study_d_linked = study_d_ticket.clone();
    study_d_linked["ticketId"] = json!(eng3.issue.key);
    let err = revise_quote(&db, as_caller(&actor), "QT-ENG-1", ReviseQuoteRequest {
        company: Some("US01".into()),
        proposed_lines: Some(vec![make_line(study_d_linked, "430.00", "2150.00")]),
        ..Default::default()
    })
    .expect_err("accepted quote with an already-approved engineering study cannot be revised");
    assert!(err.to_string().contains("accepted"), "{err:?}");

    let final_history = revisions(&db, &actor, "QT-ENG-1");
    assert_eq!(final_history["revisions"][0]["customer_po"], "HPR-834");
    assert_eq!(final_history["revisions"][1]["customer_po"], "HPR-836");
}
