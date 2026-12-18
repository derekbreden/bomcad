use super::*;

fn revised_line() -> QuoteLineRecord {
    let components = json!([{"part_id":"BOARD","unit":"ea","qty_required":"10"}]);
    serde_json::from_value(json!({
        "line_no": 10, "item_id": "PART-DEP-1", "description": "Manifold with two boards",
        "qty":"5", "unit":"ea", "unit_price":"400.00", "line_total":"2000.00",
        "is_configured_mto":true,
        "configured_bom_json": { "lines":components },
        "configuration_json":{
            "study": {
                "partId":"PART-DEP-1", "company":"US01", "plant":"P100", "toRevision":"B",
                "quantity":5, "unit":"ea", "components":components, "materialCost":650,
                "change":"Check clearances"
            },
            "estimated_unit_cost":"1", "additional_batch_cost":"121.23"
        }
    }))
    .unwrap()
}

#[test]
fn price_uses_the_catalog_or_the_reviewed_batch_and_charges_setup_once() {
    let db = seed_quote_fixture("QT-BASE");
    let mut stock = revised_line();
    stock.is_configured_mto = false;
    stock.configuration_json = Some(json!({"estimated_unit_cost":"1"}));
    let lines =
        configuration::price_basis(&db, &"US01".into(), vec![stock, revised_line()]).unwrap();
    let cost = |i: usize| {
        lines[i].configuration_json.as_ref().unwrap()["estimated_unit_cost"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap()
    };
    assert_eq!(cost(0), Decimal::from(120));
    assert_eq!(cost(1), Decimal::new(154246, 3));
    assert_eq!(
        configuration::customer_item_code(&lines[1]).unwrap(),
        "PART-DEP-1 · Rev B"
    );
}

#[test]
fn machine_estimate_counts_one_setup_then_each_cycle_and_rounds_the_whole_run() {
    let db = seed_quote_fixture("QT-BASE");
    let mut line = revised_line();
    let cfg = line.configuration_json.as_mut().unwrap();
    cfg["machine_time"] = json!({"setupMinutes":"30", "cycleMinutes":"2.5", "hourlyRate":"90.00", "fixedCost":"10.00"});
    cfg["additional_batch_cost"] = json!("73.75");
    let price = |line| configuration::price_basis(&db, &"US01".into(), vec![line]);
    let priced = price(line.clone()).unwrap();
    let basis = priced[0].configuration_json.as_ref().unwrap();
    assert_eq!(basis["estimated_unit_cost"], "144.750000");
    assert_eq!(basis["machine_time"]["cycleMinutes"], "2.5");
    for (key, value) in [
        ("setupMinutes", "29"),
        ("cycleMinutes", "2.5001"),
        ("hourlyRate", "0"),
        ("fixedCost", "-1"),
    ] {
        let mut bad = line.clone();
        bad.configuration_json.as_mut().unwrap()["machine_time"][key] = json!(value);
        assert!(price(bad).is_err());
    }
    let mut stale = line.clone();
    stale.qty = Decimal::from(6);
    assert!(price(stale).is_err());
    let cfg = line.configuration_json.as_mut().unwrap();
    cfg["machine_time"] =
        json!({"setupMinutes":"0", "cycleMinutes":"0.06", "hourlyRate":"1.00", "fixedCost":"0.00"});
    cfg["additional_batch_cost"] = json!("0.01");
    assert!(price(line.clone()).is_ok());
    line.configuration_json.as_mut().unwrap()["additional_batch_cost"] = json!("0.00");
    assert!(price(line).is_err());
}

#[test]
fn engineering_approval_covers_only_one_exact_batch() {
    let today = Utc::now().date_naive();
    let check = |line: QuoteLineRecord, status: &str| {
        configuration::reviewed_revision(&[line], status, &"P100".into(), today).is_ok()
    };
    assert!(check(revised_line(), "accepted"));
    assert!(!check(revised_line(), "sent"));
    let mut wrong_qty = revised_line();
    wrong_qty.qty = Decimal::from(6);
    assert!(!check(wrong_qty, "accepted"));
    let mut wrong_parts = revised_line();
    wrong_parts.configured_bom_json.as_mut().unwrap()["lines"][0]["qty_required"] = json!("5");
    assert!(!check(wrong_parts, "accepted"));
    let mut rerouted = revised_line();
    rerouted.configuration_json.as_mut().unwrap()["study"]["plant"] = json!("P200");
    assert!(!check(rerouted, "accepted"));
}

#[test]
fn a_component_cannot_override_the_total_with_a_per_unit_quantity_or_cost() {
    let db = seed_quote_fixture("QT-BASE");
    for field in ["qty", "qty_per", "unit_cost"] {
        let mut line = revised_line();
        let components = &mut line.configuration_json.as_mut().unwrap()["study"]["components"];
        components[0][field] = json!("1");
        line.configured_bom_json = Some(json!({"lines": components}));
        assert!(configuration::price_basis(&db, &"US01".into(), vec![line]).is_err());
    }
}

#[test]
fn customer_acceptance_alone_cannot_release_the_build_or_leave_a_sku_on_file() {
    let db = seed_quote_fixture("QT-BASE");
    db.with_writer_tx(|tx| {
        let mut parent = MasterStore::get::<ItemRecord>(tx, "PART-DEP-1")?
            .unwrap()
            .data;
        parent.id = PartId::new("BOARD");
        parent.sku = "BOARD".into();
        MasterStore::create(tx, &parent)?;
        let mut quote = MasterStore::get::<QuoteEstimateRecord>(tx, "QT-BASE")?
            .unwrap()
            .data;
        quote.id = "QT-REV".into();
        quote.lines = vec![revised_line()];
        quote.status = QuoteStatus::Approved;
        MasterStore::create(tx, &quote)?;
        Ok(())
    })
    .unwrap();
    let mut owner = sales_rep_actor();
    owner.roles = vec![Role::Admin];
    let caller = SalesOrdersCaller {
        actor: &owner,
        is_agent: false,
    };
    let mut request = default_award_req();
    request.create_work_order = true;
    let err = award_quote(&db, &books_dir(), caller, "QT-REV", request).unwrap_err();
    assert!(err.to_string().contains("engineering review"), "{err}");
    db.with_reader(|conn| {
        assert!(MasterStore::get::<ItemRecord>(conn, "PART-DEP-1-B-QT-REV")?.is_none());
        assert!(
            MasterStore::get::<QuoteEstimateRecord>(conn, "QT-REV")?
                .unwrap()
                .data
                .converted_so_id
                .is_none()
        );
        Ok(())
    })
    .unwrap();
    let company = CompanyCode::new("US01");
    assert!(
        list_all_master::<SalesOrderRecord>(&db, &company)
            .unwrap()
            .is_empty()
    );
    assert!(
        list_all_master::<WorkOrderRecord>(&db, &company)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn handwritten_quotes_reject_unusable_private_costs() {
    let db = seed_quote_fixture("Q-COST");
    for invalid in [json!(-1), json!("-4"), json!("unknown"), json!("1.1234567")] {
        let line = serde_json::from_value(json!({
            "line_no":1,"unit":"hr","description":"Travel","qty":"3","unit_price":"10","line_total":"30",
            "configuration_json":{"estimated_unit_cost":invalid}
        })).unwrap();
        assert!(configuration::price_basis(&db, &"US01".into(), vec![line]).is_err());
    }
}

#[test]
fn build_options_isolate_cost_and_enforce_exact_accepted_terms() {
    let db = seed_quote_fixture("QT-ALTERNATIVES");
    let today = Utc::now().date_naive();
    let option = |qty: u32| {
        let mut line = revised_line();
        line.qty = Decimal::from(qty);
        line.line_total = line.qty * line.unit_price;
        line.configured_routing_json = Some(json!({"plant":"P100"}));
        let cfg = line.configuration_json.as_mut().unwrap();
        cfg["study"]["unitPrice"] = json!("400.00");
        cfg["study"]["quantity"] = json!(qty);
        cfg["study"]["materialCost"] = json!(100 * qty);
        cfg["study"]["components"][0]["qty_required"] = json!((qty * 2).to_string());
        line.configured_bom_json = Some(json!({"lines": cfg["study"]["components"]}));
        json!({"option_id":qty.to_string(), "label":"Shop-only instruction", "qty":qty.to_string(),
            "unit_price":"400.00", "total_price":line.line_total.to_string(), "batch":line})
    };
    let mut quote: QuoteEstimateRecord = serde_json::from_value(json!({
        "id":"QT-MANIFOLD","company":"US01","customer_id":"CUST-DEP-1","title":"Manifold",
        "quote_date":today,"mode":"mutually_exclusive_qty_breaks","qty_options":[option(12),option(20),option(50)]
    })).unwrap();
    let mut mixed = quote.clone();
    mixed.qty_options[1].batch.as_mut().unwrap().description = "Different part".into();
    assert!(alternatives::prepare(&db, &mut mixed, today).is_err());
    let mut mismatch = quote.clone();
    mismatch.qty_options[1].total_price += Decimal::ONE;
    assert!(alternatives::prepare(&db, &mut mismatch, today).is_err());
    alternatives::prepare(&db, &mut quote, today).unwrap();
    assert!(quote.lines.is_empty());
    let request = default_award_req();
    let twenty = Decimal::from(20);
    assert!(alternatives::check_award(&quote, twenty, false, &request).is_err());
    quote.qty_options[1].selected = true;
    let accepted = quote.qty_options[1].batch.clone().unwrap();
    let cfg = accepted.configuration_json.as_ref().unwrap();
    assert_eq!(cfg["estimated_unit_cost"], "106.061500");
    assert_eq!(cfg["study"]["components"][0]["qty_required"], "40");
    assert_ne!(quote.qty_options[1].label, "Shop-only instruction");
    quote.lines.push(accepted);
    alternatives::check_award(&quote, twenty, true, &request).unwrap();
    assert!(alternatives::check_award(&quote, Decimal::from(50), true, &request).is_err());
    quote.lines[0].unit_price += Decimal::ONE;
    assert!(alternatives::check_award(&quote, twenty, true, &request).is_err());
}
