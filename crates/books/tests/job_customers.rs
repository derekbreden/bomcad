use bomcad_books::{
    ActionSignOff, BooksWorkspace, batch_invoice_completed_visits, complete_visit, list_jobs,
    list_service_customers, schedule_visit,
};
use bomcad_erp_core::CompanyCode;
use bomcad_master::{BusinessProfile, CustomerRecord, MasterStore};
use bomcad_platform_db::TenantDb;
use serde_json::{from_value, json};
use std::sync::Arc;

fn shop() -> (tempfile::TempDir, BooksWorkspace) {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("company.sqlite")).unwrap());
    let ws = BooksWorkspace::open_on_tenant_db(
        db.clone(),
        CompanyCode::new("WIRE"),
        dir.path().join("attachments"),
        Some(BusinessProfile::SmbGeneral),
    )
    .unwrap();
    db.with_writer_tx(|tx| {
        let record: CustomerRecord = from_value(json!({
            "id":"HOME", "code":"PALMER", "company":"WIRE", "name":"Jo Palmer",
            "payment_terms_days":0, "email":"jo@example.com", "credit_limit":"1200",
            "customer_tier":"Gold", "price_list_id":"RESIDENTIAL",
            "billing_address":{"street":"26 Oak Lane","city":"Omaha","state":"NE","postal_code":"68102","country_iso2":"US"},
            "contacts":[{"id":"A","name":"Jo","email":"jo@example.com"}]
        }))?;
        MasterStore::create(tx,&record)?;
        Ok(())
    }).unwrap();
    (dir, ws)
}

fn account(ws: &BooksWorkspace) -> CustomerRecord {
    ws.tenant_db()
        .unwrap()
        .with_reader(|conn| {
            Ok(MasterStore::get::<CustomerRecord>(conn, "HOME")?
                .unwrap()
                .data)
        })
        .unwrap()
}

fn owner() -> ActionSignOff {
    ActionSignOff::owner_confirmed("owner")
}

fn appointment() -> serde_json::Value {
    json!({"source":"job", "name":"Kitchen lights", "price":"95", "visit_date":"2026-12-16",
        "start_time":"09:00:00","crew_id":"West","customer_id":"HOME","location":"26 Oak Lane",
        "payment_terms_days":15, "sign_off":owner()})
}

#[test]
fn a_free_estimate_stays_in_the_calendar_and_out_of_the_invoice() {
    let (_dir, ws) = shop();
    let today = chrono::Local::now().date_naive();
    let mut booking = appointment();
    booking["visit_date"] = json!(today);
    booking["price"] = json!("-0.01");
    assert!(schedule_visit(&ws, from_value(booking.clone()).unwrap()).is_err());
    booking["price"] = json!("0");
    booking["name"] = json!("Garage walk-through");
    let visit = schedule_visit(&ws, from_value(booking.clone()).unwrap()).unwrap();
    let finish = |id: &str| {
        complete_visit(
            &ws,
            from_value(json!({"visit_id":id, "sign_off":owner()})).unwrap(),
        ).unwrap();
    };
    finish(&visit.visit_id);
    let bill = |id: &str| batch_invoice_completed_visits(&ws, from_value(json!({
        "batch_id":id, "invoice_date":today, "sign_off":owner()
    })).unwrap());
    assert!(bill("WALK").unwrap_err().to_string().contains("Nothing is ready"));
    booking["price"] = json!("95");
    booking["name"] = json!("Kitchen lights");
    booking["start_time"] = json!("11:00:00");
    let paid = schedule_visit(&ws, from_value(booking).unwrap()).unwrap();
    finish(&paid.visit_id);
    let batch = bill("LIGHTS").unwrap();
    assert_eq!(batch.invoice_count, 1);
    assert_eq!(batch.invoices[0].grand_total, rust_decimal::Decimal::from(95));
    let jobs = list_jobs(&ws).unwrap();
    let estimate = jobs.iter().find(|j| j.visit.visit_id == visit.visit_id).unwrap();
    assert!(estimate.total.is_zero());
    assert!(estimate.visit.billed_invoice_id.is_none());
    assert!(jobs.iter().any(|j| j.visit.visit_id == paid.visit_id && j.visit.billed_invoice_id.is_some()));
}

#[test]
fn the_quoted_customer_keeps_their_account_and_terms_through_invoicing() {
    let (_dir, ws) = shop();
    let before = account(&ws);
    let customers = list_service_customers(&ws).unwrap();
    assert_eq!(customers.len(), 1);
    assert_eq!(customers[0].payment_terms_days, 0);
    assert!(customers[0].properties.is_empty());
    let mut booking = appointment();
    let today = chrono::Local::now().date_naive();
    booking["visit_date"] = json!(today);
    let visit = schedule_visit(&ws, from_value(booking).unwrap()).unwrap();
    assert_eq!(visit.customer_id, "HOME");
    let mut saved = account(&ws);
    assert_eq!(saved.properties.len(), 1);
    assert_eq!(saved.properties.remove(0).label, "26 Oak Lane");
    assert_eq!(before, saved);
    complete_visit(
        &ws,
        from_value(json!({"visit_id":visit.visit_id,"sign_off":owner()})).unwrap(),
    )
    .unwrap();
    let draft = list_jobs(&ws).unwrap().remove(0);
    assert_eq!(draft.terms_days, 0);
    let bills = batch_invoice_completed_visits(
        &ws,
        from_value(json!({
            "batch_id":"LIGHTS", "invoice_date":today, "sign_off":owner()
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(bills.invoice_count, 1);
    let bill = &bills.invoices[0];
    assert_eq!(bill.customer_id, "HOME");
    assert_eq!(bill.due_date, Some(visit.visit_date));
    assert_eq!(bill.grand_total, rust_decimal::Decimal::from(95));
}

#[test]
fn moving_the_customer_later_keeps_the_completed_visit_at_its_original_site() {
    let (_dir, ws) = shop();
    let mut booking = appointment();
    booking["visit_date"] = json!(chrono::Local::now().date_naive());
    booking["location"] = json!("Garden room");
    let visit = schedule_visit(&ws, from_value(booking).unwrap()).unwrap();
    let change_street = |street: &str| {
        ws.tenant_db()
            .unwrap()
            .with_writer_tx(|tx| {
                let mut customer = MasterStore::get::<CustomerRecord>(tx, "HOME")?.unwrap();
                let site = &mut customer.data.properties[0];
                site.street = street.into();
                site.city = "Lincoln".into();
                site.state = "NE".into();
                site.postal_code = "68508".into();
                site.gate_code = Some("7719".into());
                site.notes = Some("Ask Tony for the key".into());
                MasterStore::update(tx, &customer.data, customer.version)?;
                Ok(())
            })
            .unwrap();
    };
    change_street("40 Maple");
    let address = "Garden room · 40 Maple, Lincoln, NE 68508";
    assert_eq!(list_jobs(&ws).unwrap()[0].location, address);
    let completed = complete_visit(
        &ws,
        from_value(json!({"visit_id":visit.visit_id,"sign_off":owner()})).unwrap(),
    )
    .unwrap();
    assert_eq!(completed.service_location.as_deref(), Some(address));
    change_street("72 Broad");
    assert_eq!(list_jobs(&ws).unwrap()[0].location, address);
}

#[test]
fn only_a_visit_that_has_taken_place_can_reach_friday_billing() {
    let (_dir, ws) = shop();
    let today = chrono::Local::now().date_naive();
    let tomorrow = today.succ_opt().unwrap();
    let mut booking = appointment();
    booking["visit_date"] = json!(tomorrow);
    let visit = schedule_visit(&ws, from_value(booking.clone()).unwrap()).unwrap();
    let finish = || {
        complete_visit(
            &ws,
            from_value(json!({
                "visit_id":visit.visit_id, "sign_off":owner()
            }))
            .unwrap(),
        )
    };
    assert!(finish().unwrap_err().to_string().contains("future"));
    bomcad_books::move_visits(
        &ws,
        from_value(json!({
            "visits":[{"visit_id":visit.visit_id,"revision":1}], "from":tomorrow, "to":today, "sign_off":owner()
        }))
        .unwrap(),
    )
    .unwrap();
    finish().unwrap();
    finish().unwrap();
    let mut again = json!({"source":"route", "route_id":visit.route_id, "visit_date":today,
        "start_time":"09:00:00", "crew_id":"North", "sign_off":owner()});
    assert!(schedule_visit(&ws, from_value(again.clone()).unwrap()).is_err());
    booking["visit_date"] = json!(today);
    booking["crew_id"] = json!("North");
    booking["name"] = json!("Kitchen   LIGHTS");
    assert!(schedule_visit(&ws, from_value(booking).unwrap()).is_err());
    again["start_time"] = json!("13:30:00");
    schedule_visit(&ws, from_value(again).unwrap()).unwrap();
    assert_eq!(list_jobs(&ws).unwrap().len(), 2);
    let bills = batch_invoice_completed_visits(
        &ws,
        from_value(json!({
            "batch_id":"FRIDAY", "invoice_date":today, "sign_off":owner()
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(bills.invoice_count, 1);
    assert_eq!(
        bills.invoices[0].grand_total,
        rust_decimal::Decimal::from(95)
    );
}

#[test]
fn a_name_match_or_a_taken_slot_cannot_create_a_customer_or_location() {
    let (_dir, ws) = shop();
    let mut by_name = appointment();
    by_name["customer_id"] = json!(null);
    by_name["customer"] = json!(" JO   palmer ");
    assert!(schedule_visit(&ws, from_value(by_name).unwrap()).is_err());
    assert!(list_jobs(&ws).unwrap().is_empty());
    let mut plan = appointment();
    plan["repeat"] = json!({"cadence":"weekly","count":3});
    let first = schedule_visit(&ws, from_value(plan).unwrap()).unwrap();
    let mut second = appointment();
    second["location"] = json!("47 Pine");
    second["visit_date"] = json!("2026-12-23");
    let warning = schedule_visit(&ws, from_value(second.clone()).unwrap())
        .unwrap_err()
        .to_string();
    for expected in ["West", "9:00 AM", "2026-12-23", "job 102", "job 104"] {
        assert!(warning.contains(expected), "{warning}");
    }
    assert_eq!(account(&ws).properties.len(), 1);
    assert_eq!(list_jobs(&ws).unwrap().len(), 3);
    second["start_time"] = json!("11:00:00");
    let next = schedule_visit(&ws, from_value(second.clone()).unwrap()).unwrap();
    assert_ne!(first.property_id, next.property_id);
    second["visit_date"] = json!("2026-12-24");
    let again = schedule_visit(&ws, from_value(second).unwrap()).unwrap();
    assert_eq!(again.property_id, next.property_id);
    assert_eq!(account(&ws).properties.len(), 2);
    assert_eq!(list_service_customers(&ws).unwrap().len(), 1);
}

#[test]
fn a_rejected_visit_rolls_back_the_location_and_the_whole_weekly_series() {
    let (_dir, ws) = shop();
    let before = account(&ws);
    ws.tenant_db().unwrap().with_writer_tx(|tx| {
        tx.execute_batch("CREATE TRIGGER reject_visit BEFORE INSERT ON events WHEN NEW.aggregate_type = 'books_route_visit' AND NEW.aggregate_id = '102' BEGIN SELECT RAISE(ABORT,'visit rejected'); END;")?;
        Ok(())
    }).unwrap();
    let mut plan = appointment();
    plan["repeat"] = json!({"cadence":"weekly","count":3});
    assert!(schedule_visit(&ws, from_value(plan).unwrap()).is_err());
    assert_eq!(account(&ws), before);
    assert!(list_jobs(&ws).unwrap().is_empty());
    assert!(
        list_service_customers(&ws).unwrap()[0]
            .properties
            .is_empty()
    );
}

#[test]
fn reassigning_one_visit_leaves_the_rest_of_the_series_and_the_agreement_intact() {
    let (_dir, ws) = shop();
    let mut plan = appointment();
    plan["repeat"] = json!({"cadence":"weekly","count":3});
    schedule_visit(&ws, from_value(plan).unwrap()).unwrap();
    let before = list_jobs(&ws).unwrap();
    let reschedule = |ids: Vec<&str>, day: &str, time: &str, crew: &str| {
        let visits = ids.iter().map(|id| json!({"visit_id":id,"revision":1})).collect::<Vec<_>>();
        bomcad_books::move_visits(
            &ws,
            from_value(json!({"visits":visits,"from":"2026-12-23","to": day,
            "assignment":{"start_time":time,"crew_id":crew},"sign_off":owner()}))
            .unwrap(),
        )
    };
    assert!(reschedule(vec!["102", "103"], "2026-12-23", "11:30:00", "East").is_err());
    assert!(reschedule(vec!["102"], "2026-12-16", "09:00:00", "West").is_err());
    reschedule(vec!["102"], "2026-12-23", "11:30:00", "East").unwrap();
    assert!(reschedule(vec!["102"], "2026-12-23", "13:30:00", "North")
        .unwrap_err().to_string().contains("visit changed"));
    let after = list_jobs(&ws).unwrap();
    assert_eq!(after.len(), 3);
    for i in [0, 2] {
        assert_eq!(before[i].visit, after[i].visit);
    }
    let changed = &after[1];
    assert_eq!(changed.visit.crew_id.as_deref(), Some("East"));
    assert_eq!(
        changed
            .visit
            .appointment
            .as_ref()
            .unwrap()
            .start_time
            .unwrap()
            .to_string(),
        "11:30:00"
    );
    assert_eq!(before[1].total, changed.total);
    assert_eq!(before[1].terms_days, changed.terms_days);
}

#[test]
fn booking_instructions_stay_separate_from_field_logs_and_follow_only_the_changed_visit() {
    let (_dir, ws) = shop();
    let plan = json!({
        "source":"job", "name":"Skylights", "customer":"Mason's", "price":"80",
        "visit_date":"2027-01-05", "crew_id":"West", "repeat":{"cadence":"weekly", "count":2},
        "location":"42 Oak Lane", "phone":" 402-555-0111 ", "crew_instructions":" Side door ",
        "notes":"Ask the office", "sign_off":owner()
    });
    let first = schedule_visit(&ws, from_value(plan).unwrap()).unwrap();
    let customer = list_service_customers(&ws)
        .unwrap()
        .into_iter()
        .find(|c| c.customer_id == first.customer_id)
        .unwrap();
    assert_eq!(customer.phone.as_deref(), Some("402-555-0111"));
    bomcad_books::record_route_visit(
        &ws,
        from_value(json!({
            "field_entry_id":"note", "visit_id":first.visit_id, "visit_date":first.visit_date,
            "route_id":first.route_id, "status":"scheduled", "notes":"Contacted the manager",
            "sign_off":owner()
        }))
        .unwrap(),
    )
    .unwrap();
    let change =
        |instructions: &str| {
            bomcad_books::move_visits(&ws, from_value(json!({
            "visits":[{"visit_id":first.visit_id,"revision":list_jobs(&ws).unwrap()[0].revision}], "from": first.visit_date, "to": first.visit_date,
            "assignment":{"crew_id":"East","crew_instructions":instructions}, "sign_off":owner()
        })).unwrap()).unwrap();
            list_jobs(&ws).unwrap()
        };
    let jobs = change(" Meet at the front ");
    let instructions = |j: &bomcad_books::Job| {
        j.visit
            .appointment
            .as_ref()
            .unwrap()
            .crew_instructions
            .clone()
    };
    assert_eq!(instructions(&jobs[0]).as_deref(), Some("Meet at the front"));
    assert_eq!(instructions(&jobs[1]).as_deref(), Some("Side door"));
    let jobs = change(" ");
    assert_eq!(instructions(&jobs[0]), None);
    assert_eq!(
        jobs[0].visit.notes.as_deref(),
        Some("Ask the office\nContacted the manager")
    );
    assert_eq!(jobs[1].visit.notes.as_deref(), Some("Ask the office"));
}
