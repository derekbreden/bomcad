use super::*;
use serde_json::{from_value, json};

fn customer(ws: &BooksWorkspace, id: &str) {
    upsert_service_customer(ws, from_value(json!({
        "customer_id": id, "name": id, "payment_terms_days": 0,
        "properties": [{"property_id":"FRONT","label":"Diner"}, {"property_id":"BACK","label":"Kitchen"}],
        "sign_off":owner(),
    })).unwrap()).unwrap();
}

fn route(ws: &BooksWorkspace, id: &str, customer: &str, site: &str, name: &str) {
    upsert_recurring_route(
        ws,
        from_value(json!({
            "route_id": id, "name": name, "customer_id": customer,
            "property_id": site, "day_of_week": 2, "cadence": "weekly", "start_date":"2026-12-08",
            "price":"85", "assigned_crew_id": "Crew 1", "sign_off":owner(),
        }))
        .unwrap(),
    )
    .unwrap();
}

fn booking(ws: &BooksWorkspace, time: &str) -> RouteVisit {
    schedule_visit(ws, from_value(json!({
        "source":"job", "customer_id":"Juniper", "property_id":"FRONT",
        "name":"Storefront windows", "price":"85", "visit_date":"2026-12-08",
        "start_time":time,"crew_id":"Crew 1","notes":"Ask Rosa at the side door.","sign_off":owner()
    })).unwrap()).unwrap()
}

fn log(visit: &RouteVisit, id: &str) -> RecordRouteVisitRequest {
    from_value(json!({
        "visit_id":visit.visit_id,"field_entry_id":id,
        "route_id":visit.route_id,"visit_date":visit.visit_date,
        "status":visit.status,"notes":"Done at 6:40.","sign_off":owner(),
    }))
    .unwrap()
}

fn unscheduled(id: &str, route: &str, day: u32) -> RecordRouteVisitRequest {
    from_value(json!({
        "visit_id":id,"route_id":route,"visit_date":d(2026,12,day),
        "status":"completed","sign_off":owner()
    }))
    .unwrap()
}

fn finish(ws: &BooksWorkspace, visit: &RouteVisit) -> RouteVisit {
    complete_visit(
        ws,
        CompleteVisit {
            visit_id: visit.visit_id.clone(),
            sign_off: owner(),
        },
    )
    .unwrap()
}

fn invoice(id: &str, visits: &[&RouteVisit]) -> ServiceBilling {
    from_value(json!({
        "batch_id":id,"invoice_date":"2026-12-15",
        "filter_ids": visits.iter().map(|v| &v.visit_id).collect::<Vec<_>>(), "sign_off":owner()
    }))
    .unwrap()
}

#[test]
fn crew_and_friday_billing_share_the_scheduled_stop_and_draft() {
    let tmp = TempDir::new().unwrap();
    let ws = make_service_vault(&tmp);
    customer(&ws, "Juniper");
    let booked = booking(&ws, "06:00:00");
    let mut before = log(&booked, "before");
    before.notes = Some("Rosa let us in.".into());
    let scheduled = record_route_visit(&ws, before).unwrap();
    assert_eq!(scheduled.status, VisitStatus::Scheduled);
    let job = finish(&ws, &booked);
    route(&ws, "weekly", "Juniper", "FRONT", "Storefront   WINDOWS");
    let duplicate = unscheduled("second", "weekly", 8);
    assert!(record_route_visit(&ws, duplicate.clone()).is_err());
    let mut entry = log(&job, "after");
    entry.duration_minutes = Some(40);
    entry.mileage = Some(dec("3.5"));
    let logged = record_route_visit(&ws, entry.clone()).unwrap();
    assert_eq!(logged.appointment, booked.appointment);
    assert_eq!(
        logged.notes.as_deref(),
        Some("Ask Rosa at the side door.\nRosa let us in.\nDone at 6:40.")
    );
    assert_eq!(record_route_visit(&ws, entry.clone()).unwrap(), logged);
    assert_eq!(list_jobs(&ws).unwrap().len(), 1);
    let request = || invoice("FRIDAY", &[&job]);
    let mut review = request();
    review.preview = true;
    let summary = bill_service(&ws, review).unwrap();
    assert_eq!(summary.total_grand_total, dec("85"));
    assert_eq!(summary.invoices[0].due_date, Some(d(2026, 12, 15)));
    assert!(list_jobs(&ws).unwrap()[0].visit.billed_invoice_id.is_none());
    let mut posting = request();
    posting.reviewed_invoices = Some(summary.invoices.clone());
    let posted = bill_service(&ws, posting).unwrap();
    assert_eq!(posted, summary);
    assert!(bill_service(&ws, invoice("JOB", &[&job])).is_err());
    assert!(record_route_visit(&ws, duplicate).is_err());
    let mut later = log(&job, "receipt");
    later.notes = Some("Receipt left at front desk.".into());
    let updated = record_route_visit(&ws, later.clone()).unwrap();
    assert_eq!(
        updated.billed_invoice_id.as_deref(),
        Some(posted.invoices[0].invoice_id.as_str())
    );
    assert_eq!(updated.duration_minutes, 40);
    assert_eq!(updated.mileage, dec("3.5"));
    later.field_entry_id = Some("late charge".into());
    later.add_on_lines.push(VisitAddOnLine {
        description: "Sills".into(),
        quantity: dec("1"),
        unit_price: dec("5"),
        taxable: false,
    });
    assert!(record_route_visit(&ws, later).is_err());
    assert_eq!(record_route_visit(&ws, entry).unwrap(), updated);
    let profit = job_profitability_report(&ws, d(2026, 12, 1), d(2026, 12, 15)).unwrap();
    assert_eq!(profit.total_revenue, dec("85"));
    assert_eq!(profit.total_duration_minutes, 40);
    assert_eq!(profit.rows[0].completed_visits, 1);
}

#[test]
fn same_day_visits_keep_distinct_times_services_and_properties() {
    let tmp = TempDir::new().unwrap();
    let ws = make_service_vault(&tmp);
    customer(&ws, "Juniper");
    customer(&ws, "Beech");
    let morning = finish(&ws, &booking(&ws, "06:00:00"));
    let afternoon = finish(&ws, &booking(&ws, "14:00:00"));
    let original = record_route_visit(&ws, log(&afternoon, "pm")).unwrap();
    assert_eq!(original.visit_id, afternoon.visit_id);
    assert_eq!(list_route_visits(&ws).unwrap()[0].notes, morning.notes);
    route(&ws, "weekly", "Juniper", "FRONT", "Storefront windows");
    route(&ws, "kitchen", "Juniper", "BACK", "Storefront windows");
    route(&ws, "floors", "Juniper", "FRONT", "Floors");
    route(&ws, "other", "Beech", "FRONT", "Storefront windows");
    assert!(record_route_visit(&ws, unscheduled("third", "weekly", 8)).is_err());
    for (name, day) in [("weekly", 15), ("kitchen", 8), ("floors", 8), ("other", 8)] {
        record_route_visit(&ws, unscheduled(name, name, day)).unwrap();
    }
    let mut review = invoice("GROUP", &[&morning, &afternoon]);
    review.preview = true;
    let summary = bill_service(&ws, review).unwrap();
    assert_eq!((summary.invoice_count, summary.billed_visit_count), (1, 2));
    let mut addition = log(&afternoon, "add");
    addition.add_on_lines.push(VisitAddOnLine {
        description: "Sills".into(),
        quantity: dec("1"),
        unit_price: dec("5"),
        taxable: false,
    });
    record_route_visit(&ws, addition.clone()).unwrap();
    record_route_visit(&ws, addition).unwrap();
    let mut changed = invoice("GROUP", &[&morning, &afternoon]);
    changed.reviewed_invoices = Some(summary.invoices);
    assert!(bill_service(&ws, changed).is_err());
    let mut stale = invoice("single", &[&afternoon]);
    stale.reviewed_total = Some(dec("85"));
    assert!(bill_service(&ws, stale).is_err());
    assert_eq!(
        bill_service(&ws, invoice("single", &[&afternoon]))
            .unwrap()
            .total_subtotal,
        dec("90")
    );
    assert!(bill_service(&ws, invoice("GROUP", &[&morning, &afternoon])).is_err());
    let remaining = bill_service(&ws, invoice("rest", &[])).unwrap();
    assert_eq!(
        (remaining.invoice_count, remaining.billed_visit_count),
        (3, 5)
    );
    let profit = job_profitability_report(&ws, d(2026, 12, 1), d(2026, 12, 15)).unwrap();
    assert_eq!(profit.rows.len(), 3);
    assert_eq!(profit.total_revenue, dec("515"));
    assert_eq!(
        profit
            .rows
            .iter()
            .find(|r| r.customer_name == "Beech")
            .unwrap()
            .revenue,
        dec("85")
    );
}
