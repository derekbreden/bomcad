//! An electrician's estimate, written in the workspace or brought in from the no-account tool,
//! billed straight to an invoice and paid; and the rules that keep one quote on one path.
use std::sync::Arc;

use bomcad_books::{
    create_customer_invoice, finance_service::open_books_workspace, list_customer_invoices,
    record_customer_payment,
};
use bomcad_master::{CompanyRecord, CustomerDocument};

use super::*;

const ESTIMATE: &str = "EST-20261012-A1B2C3D4";
const INVOICE: &str = "INV-20261012-A1B2C3D4";

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 12).unwrap()
}

fn service_company() -> (tempfile::TempDir, Arc<TenantDb>) {
    let directory = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open_in_memory().unwrap());
    let company: CompanyRecord = serde_json::from_value(json!({
        "company_code": "US01", "legal_name": "Willow Electric",
        "business_profile": "local_service", "base_currency": "USD"
    }))
    .unwrap();
    let customer: CustomerRecord = serde_json::from_value(json!({
        "id": "CUST-MORGAN", "company": "US01", "code": "MORGAN", "name": "Morgan Ellis",
        "billing_address": {"street": "48 Elm Avenue", "city": "Allston", "state": "MA",
            "postal_code": "02134", "country_iso2": "US"}
    }))
    .unwrap();
    let plant: bomcad_master::PlantRecord = serde_json::from_value(json!({
        "plant_id": "P100", "company": "US01", "name": "Shop", "country_iso2": "US",
        "timezone": "America/New_York", "calendar_code": "US-STD"
    }))
    .unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(tx, &company)?;
        MasterStore::create(tx, &customer)?;
        MasterStore::create(tx, &plant)?;
        Ok(())
    })
    .unwrap();
    (directory, db)
}

fn catalog_item(db: &TenantDb, id: &str, kind: ItemKind, unit: Unit) {
    let item: ItemRecord = serde_json::from_value(json!({
        "id": id, "company": "US01", "sku": id, "name": id, "kind": kind, "base_unit": unit,
        "standard_unit_cost_6dp": "40.00", "default_sell_price": "95.00"
    }))
    .unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &item)?;
        Ok(())
    })
    .unwrap();
}

/// The no-account tool's record of an estimate or invoice, with one revision per entry in `hours`.
fn copy(kind: &str, id: &str, hours: &[u32], source: Option<&str>) -> CustomerDocument {
    let revisions: Vec<_> = hours
        .iter()
        .enumerate()
        .map(|(index, hours)| json!({
            "revision": index + 1,
            "savedAt": "2026-10-12T09:00:00.000Z",
            "fields": {
                "customer": "Morgan Ellis", "seller": "Willow Electric", "job": "Garage outlet",
                "date": "2026-10-12", "dueDate": "2026-11-11", "notes": "Includes testing", "tax": "8.50",
                "lines": [{"description": "Install outlet", "unit": "hr", "quantity": hours.to_string(), "unitPrice": "100.00"}],
            },
        }))
        .collect();
    let mut record = json!({
        "format": "bomcad-work", "kind": kind, "id": id, "updatedAt": "2026-10-12T09:00:00.000Z",
        "draft": revisions.last().unwrap()["fields"], "revisions": revisions,
    });
    if let Some(estimate) = source {
        record["from"] = json!(estimate);
    }
    serde_json::from_value(json!({
        "seller": "Willow Electric", "job": "Garage outlet", "notes": "Includes testing", "units": ["hr"],
        "address": {"street": "48 Elm Avenue", "city": "Allston", "state": "MA", "postal_code": "02134", "country_iso2": "US"},
        "editable_copy": record,
    }))
    .unwrap()
}

fn arriving(customer: &str, hours: &[u32]) -> CreateSalesQuoteRequest {
    let worked = hours.last().copied().unwrap_or(1);
    serde_json::from_value(json!({
        "id": ESTIMATE, "company": "US01", "customer_id": customer, "title": "Garage outlet",
        "quote_date": day().to_string(), "valid_until": "2026-11-11", "notes": "Includes testing",
        "tax_amount": "8.50",
        "lines": [{"line_no": 1, "description": "Install outlet", "qty": worked.to_string(), "unit": "hr",
            "unit_price": "100.00", "line_total": format!("{}.00", worked * 100)}],
        "customer_document": copy("estimate", ESTIMATE, hours, None),
    }))
    .unwrap()
}

fn bill(db: &Arc<TenantDb>, directory: &tempfile::TempDir, actor: &Actor, quote: &str, invoice: &str) -> SalesOrdersResult<SalesOrdersOutcome> {
    invoice_quote(
        db,
        directory.path(),
        SalesOrdersCaller { actor, is_agent: false },
        quote,
        serde_json::from_value(json!({ "invoice_id": invoice, "date": day().to_string() })).unwrap(),
    )
}

fn status_of(db: &TenantDb, actor: &Actor, id: &str) -> Value {
    list_quotes(
        db,
        SalesOrdersCaller { actor, is_agent: false },
        ListSalesQuotesQuery { company: Some("US01".into()), ..Default::default() },
    )
    .unwrap()
    .data["quotes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["id"] == id)
        .unwrap()
        .clone()
}

#[test]
fn rays_service_estimate_becomes_an_invoice_and_is_paid() {
    let (directory, db) = service_company();
    let ray = Actor::system_admin("ray");
    let caller = SalesOrdersCaller { actor: &ray, is_agent: false };
    let saved = create_quote(&db, caller, serde_json::from_value(json!({
        "company": "US01", "customer_id": "CUST-MORGAN", "title": "Garage outlet",
        "quote_date": day().to_string(), "notes": "Includes testing", "tax_amount": "8.50",
        "lines": [{"line_no": 10, "description": "Install outlet", "qty": "3", "unit": "hr",
            "unit_price": "100.00", "line_total": "300.00"}],
    })).unwrap())
    .unwrap();
    let id = saved.data["quote"]["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("EST-2026-"), "a service company numbers its estimates: {id}");

    let invoiced = bill(&db, &directory, &ray, &id, "INV-RAY-1").unwrap();
    let invoice = &invoiced.data["invoice"];
    assert_eq!(invoice["grand_total"], "308.50");
    assert_eq!(invoice["estimate_id"], json!(id));
    assert_eq!(invoice["lines"][0]["is_service"], true);
    let document = &invoice["customer_document"];
    assert_eq!(document["units"], json!(["hr"]));
    assert_eq!(document["job"], "Garage outlet");
    assert_eq!(document["seller"], "Willow Electric");
    assert_eq!(document["address"]["postal_code"], "02134");
    assert_eq!(invoiced.data["quote"]["converted_invoice_ids"], json!(["INV-RAY-1"]));
    assert_eq!(status_of(&db, &ray, &id)["lifecycle_status"], "converted");

    assert!(matches!(bill(&db, &directory, &ray, &id, "INV-RAY-2"), Err(SalesOrdersError::Conflict(_))));
    let mut award = default_award_req();
    award.selected_qty = FlexDec::Int(3);
    let refused = award_quote(&db, directory.path(), caller, &id, award).expect_err("an invoiced quote cannot become an order");
    assert!(matches!(refused, SalesOrdersError::Conflict(ref m) if m.contains("INV-RAY-1")), "{refused:?}");

    let ws = open_books_workspace(&db, directory.path(), &CompanyCode::new("US01")).unwrap();
    record_customer_payment(&ws, serde_json::from_value::<bomcad_books::RecordCustomerPaymentV2Request>(json!({
        "payment_id": "PAY-RAY-1", "invoice_id": "INV-RAY-1", "date": day().to_string(),
        "amount": "308.50", "sign_off": {"confirmed": true, "actor_id": "ray"}
    })).unwrap())
    .unwrap();
    let paid = list_customer_invoices(&ws, day()).unwrap().invoices;
    assert_eq!(paid.iter().find(|i| i.invoice_id == "INV-RAY-1").unwrap().status, "paid");

    let direct = create_customer_invoice(&ws, serde_json::from_value::<bomcad_books::CreateInvoiceV4Request>(json!({
        "invoice_id": "INV-RAY-3", "date": day().to_string(), "customer_id": "CUST-MORGAN",
        "customer_name": "Morgan Ellis", "estimate_id": id,
        "lines": [{"description": "Install outlet", "quantity": "3", "unit_price": "100.00", "is_service": true}],
        "sign_off": {"confirmed": true, "actor_id": "ray"}
    })).unwrap())
    .expect_err("Books cannot bill a quote behind the quote's back");
    assert!(direct.to_string().contains("Make the invoice from estimate"), "{direct}");
}

#[test]
fn a_quote_that_became_an_order_cannot_also_be_invoiced() {
    let (directory, db) = service_company();
    let owner = Actor::system_admin("owner");
    let caller = SalesOrdersCaller { actor: &owner, is_agent: false };
    catalog_item(&db, "LABOR-HR", ItemKind::Service, Unit::Hr);
    catalog_item(&db, "BRACKET", ItemKind::Manufactured, Unit::Ea);
    let quote = |id: &str, item: &str, unit: &str| {
        create_quote(&db, caller, serde_json::from_value(json!({
            "id": id, "company": "US01", "customer_id": "CUST-MORGAN", "title": id,
            "lines": [{"line_no": 10, "item_id": item, "description": item, "qty": "2", "unit": unit,
                "unit_price": "95.00", "line_total": "190.00"}],
        })).unwrap())
        .unwrap();
    };

    quote("QT-LABOR", "LABOR-HR", "hr");
    let mut award = default_award_req();
    award.selected_qty = FlexDec::Int(2);
    award.customer_po = None;
    award_quote(&db, directory.path(), caller, "QT-LABOR", award).unwrap();
    let refused = bill(&db, &directory, &owner, "QT-LABOR", "INV-LABOR").expect_err("an order bills its deliveries");
    assert!(matches!(refused, SalesOrdersError::Conflict(ref m) if m.contains("became order")), "{refused:?}");

    quote("QT-BRACKET", "BRACKET", "ea");
    let refused = bill(&db, &directory, &owner, "QT-BRACKET", "INV-BRACKET").expect_err("made parts ship from an order");
    assert!(matches!(refused, SalesOrdersError::Validation(ref m) if m.contains("made or stocked")), "{refused:?}");
    assert!(status_of(&db, &owner, "QT-BRACKET")["converted_invoice_ids"].as_array().unwrap().is_empty());
}

#[test]
fn an_estimate_copy_arriving_again_revises_the_quote_and_bills_the_current_copy() {
    let (directory, db) = service_company();
    let ray = Actor::system_admin("ray");
    let caller = SalesOrdersCaller { actor: &ray, is_agent: false };

    let first = create_quote(&db, caller, arriving("CUST-MORGAN", &[3])).unwrap();
    assert_eq!(first.data["quote"]["revision"], 1);
    assert_eq!(first.data["quote"]["customer_document"]["seller"], "Willow Electric");
    assert!(create_quote(&db, caller, arriving("CUST-MORGAN", &[5, 6])).is_err(), "a copy that does not follow");

    let revised = create_quote(&db, caller, arriving("CUST-MORGAN", &[3, 4])).unwrap();
    assert_eq!(revised.data["quote"]["id"], ESTIMATE);
    assert_eq!(revised.data["quote"]["revision"], 2);
    assert_eq!(revised.data["quote"]["lines"][0]["qty"], "4");
    let again = create_quote(&db, caller, arriving("CUST-MORGAN", &[3, 4])).unwrap();
    assert_eq!(again.data["quote"], revised.data["quote"], "the same copy saves once");
    assert!(create_quote(&db, caller, arriving("CUST-MORGAN", &[3])).is_err(), "an older copy");
    assert!(create_quote(&db, caller, arriving("CUST-OTHER", &[3, 4, 5])).is_err(), "another customer");

    let history = quote_revisions(&db, caller, ESTIMATE, Default::default()).unwrap().data;
    let revisions = history["revisions"].as_array().unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0]["revision"], 1);
    assert_eq!(revisions[0]["grand_total"], "308.50");
    assert_eq!(revisions[1]["revision"], 2);
    let (pdf, name) = render_quote_pdf_bytes(&db, caller, ESTIMATE, QuotePdfQuery::default()).unwrap();
    assert!(pdf.starts_with(b"%PDF"));
    assert!(name.ends_with("revision-2.pdf"), "{name}");
    assert!(name.starts_with("Morgan-Ellis-Garage-outlet"), "{name}");

    create_quote(&db, caller, arriving("CUST-MORGAN", &[3, 4, 5, 6])).unwrap();
    let invoiced = bill(&db, &directory, &ray, ESTIMATE, INVOICE).unwrap();
    let invoice = &invoiced.data["invoice"];
    assert_eq!(invoice["grand_total"], "608.50");
    assert_eq!(invoice["lines"][0]["quantity"].to_string().trim_matches('"'), "6");
    assert_eq!(invoice["customer_document"]["units"], json!(["hr"]));
    assert_eq!(invoice["customer_document"]["notes"], "Includes testing");
    assert_eq!(invoice["customer_document"]["address"]["street"], "48 Elm Avenue");
    assert_eq!(invoiced.data["quote"]["revision"], 4);
    assert!(create_quote(&db, caller, arriving("CUST-MORGAN", &[3, 4, 5, 6, 7])).is_err(), "billed already");
}

#[test]
fn an_estimate_arriving_at_its_second_revision_keeps_the_first_in_its_history() {
    let (_directory, db) = service_company();
    let ray = Actor::system_admin("ray");
    let caller = SalesOrdersCaller { actor: &ray, is_agent: false };
    create_quote(&db, caller, arriving("CUST-MORGAN", &[3, 4])).unwrap();
    let history = quote_revisions(&db, caller, ESTIMATE, Default::default()).unwrap().data;
    let revisions = history["revisions"].as_array().unwrap();
    assert_eq!(history["revision"], 2);
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0]["revision"], 1);
    assert_eq!(revisions[0]["lifecycle_status"], "revised");
    assert_eq!(revisions[0]["grand_total"], "308.50");
    assert_eq!(revisions[1]["revision"], 2);
    assert_eq!(revisions[1]["grand_total"], "408.50");
}

#[test]
fn an_invoice_brought_in_first_is_linked_when_its_estimate_arrives() {
    let (directory, db) = service_company();
    let ray = Actor::system_admin("ray");
    let caller = SalesOrdersCaller { actor: &ray, is_agent: false };
    let ws = open_books_workspace(&db, directory.path(), &CompanyCode::new("US01")).unwrap();
    let posted = create_customer_invoice(&ws, serde_json::from_value::<bomcad_books::CreateInvoiceV4Request>(json!({
        "invoice_id": INVOICE, "date": day().to_string(), "customer_id": "CUST-MORGAN",
        "customer_name": "Morgan Ellis", "estimate_id": ESTIMATE, "tax_amount": "8.50",
        "lines": [{"description": "Install outlet", "quantity": "3", "unit_price": "100.00", "is_service": true}],
        "customer_document": copy("invoice", INVOICE, &[3], Some(ESTIMATE)),
        "sign_off": {"confirmed": true, "actor_id": "ray"}
    })).unwrap())
    .unwrap();
    assert_eq!(posted.estimate_id.as_deref(), Some(ESTIMATE));

    let wrong = create_quote(&db, caller, arriving("CUST-OTHER", &[3])).unwrap_err();
    assert!(wrong.to_string().contains(INVOICE), "{wrong}");
    let arrived = create_quote(&db, caller, arriving("CUST-MORGAN", &[3])).unwrap();
    assert_eq!(arrived.data["quote"]["converted_invoice_ids"], json!([INVOICE]));
    assert_eq!(status_of(&db, &ray, ESTIMATE)["lifecycle_status"], "converted");
    assert!(matches!(bill(&db, &directory, &ray, ESTIMATE, "INV-SECOND"), Err(SalesOrdersError::Conflict(_))));
}
