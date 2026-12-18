mod common;

use axum::Router;
use axum::http::{Method, StatusCode};
use bomcad_erp_core::accounts;
use bomcad_server::{ServerConfig, boot_local_workspace, build_router, openapi_json, route_table};
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use common::{assert_matches_openapi, json_req, send_json};

/// A machinist's free company, driven through the routes the workspace calls. Every reply is
/// checked against the contract.
struct Shop {
    router: Router,
    auth: String,
    spec: Value,
}

/// The contract's path for a request: the same segments, its placeholders standing for any one,
/// and the most literal segments when several fit.
fn route_of(spec: &Value, method: &Method, uri: &str) -> String {
    let path = uri.split('?').next().unwrap();
    let parts: Vec<&str> = path.split('/').collect();
    let method = method.as_str().to_ascii_lowercase();
    spec["paths"].as_object().unwrap().iter()
        .filter(|(_, operations)| operations.get(&method).is_some())
        .map(|(template, _)| template)
        .filter_map(|template| {
            let pattern: Vec<&str> = template.split('/').collect();
            let fits = pattern.len() == parts.len() && pattern.iter().zip(&parts)
                .all(|(want, have)| want.starts_with('{') || want == have);
            fits.then(|| (pattern.iter().filter(|part| !part.starts_with('{')).count(), template.clone()))
        })
        .max()
        .map(|(_, template)| template)
        .unwrap_or_else(|| panic!("no contract path for {method} {path}"))
}

impl Shop {
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let uri = format!("/api/tenants/hollis{path}");
        let (status, _, reply) =
            send_json(&self.router, json_req(method.clone(), &uri, Some(&self.auth), None, body)).await;
        assert!(status.is_success(), "{method} {path} answered {status}: {reply}");
        assert_matches_openapi(&self.spec, &route_of(&self.spec, &method, &uri), method, status, &reply);
        reply["data"].clone()
    }

    async fn get(&self, path: &str) -> Value {
        self.call(Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        self.call(Method::POST, path, Some(body)).await
    }

    async fn put(&self, path: &str, body: Value) -> Value {
        self.call(Method::PUT, path, Some(body)).await
    }

    async fn on_hand(&self, part: &str) -> Decimal {
        let stock = self.get("/ledger/stock?company=US01").await;
        stock["positions"].as_array().unwrap().iter()
            .filter(|row| row["part_id"] == part)
            .map(|row| amount(&row["on_hand"]))
            .sum()
    }

    async fn needs(&self, work_order: &str) -> Value {
        let report = self.get(&format!("/ops/work-orders/{work_order}/availability?company=US01")).await;
        report["components"][0].clone()
    }

    /// Quotes 12 pump adapters at $38.50, records the customer's acceptance on the day it came and
    /// makes the order. A first quote describes the item in words; the order names the catalog item.
    async fn quote(&self, catalog: bool, po: &str, accepted: NaiveDate, start: &str, ship: &str) -> (String, String) {
        let quoted = accepted - Duration::days(1);
        let mut line = json!({ "line_no": 10, "description": "Pump adapter", "qty": "12", "unit": "ea",
            "unit_price": "38.50", "line_total": "462.00", "taxable": true });
        if catalog {
            line["item_id"] = json!("PA-100");
        }
        let quote = self.post("/sales/quotes", json!({
            "company": "US01", "customer_id": "CUST-101", "title": "Pump adapters",
            "quote_date": quoted.to_string(), "valid_until": (quoted + Duration::days(30)).to_string(),
            "mode": "standard_lines", "lines": [line],
        })).await;
        let id = quote["quote"]["id"].as_str().unwrap().to_string();
        self.post(&format!("/sales/quotes/{id}/send"), json!({ "company": "US01" })).await;
        self.post(&format!("/sales/quotes/{id}/accept"), json!({
            "company": "US01", "customer_po": po, "notes": "Dana Ruiz", "accepted_on": accepted, "utc_offset_minutes": 0,
        })).await;
        let parts = if catalog { json!({}) } else { json!({ "10": "PA-100" }) };
        let award = self.post(&format!("/sales/quotes/{id}/award"), json!({
            "company": "US01", "selected_qty": "12", "customer_po": po, "line_parts": parts, "utc_offset_minutes": 0,
            "create_work_order": true, "requested_ship_date": ship, "production_start": start,
        })).await;
        assert_eq!(award["sales_order_record"]["order_date"], json!(accepted), "the order is dated the day of acceptance");
        let order = award["sales_order_record"]["id"].as_str().unwrap().to_string();
        let job = award["work_orders"][0]["id"].as_str().unwrap().to_string();
        (order, job)
    }
}

fn amount(value: &Value) -> Decimal {
    value.as_str().map(str::to_string).unwrap_or_else(|| value.to_string()).parse().unwrap()
}

#[tokio::test]
async fn one_order_runs_from_quote_to_payment_in_an_empty_company() {
    let dir = tempfile::tempdir().expect("tempdir");
    let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3480)).expect("boot");
    let auth = format!("Bearer {}", booted.loopback_token);
    let router = build_router(booted.app);
    let (status, _, created) = send_json(&router, json_req(Method::POST, "/api/tenants", Some(&auth), None, Some(json!({
        "slug": "hollis", "legal_name": "Hollis Machine Works", "company_code": "US01",
        "business_profile": "cnc_job_shop", "currency": "USD", "fiscal_year_start_month": 1, "country_iso2": "US",
    })))).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let shop = Shop { router, auth, spec: openapi_json(&route_table()) };
    let today = bomcad_erp_core::calendar::business_date(Utc::now(), Some(0));
    let start = (today + Duration::days(2)).to_string();
    let ship = (today + Duration::days(14)).to_string();

    // The quote meets a customer and an item the company has never seen.
    shop.post("/master/customers", json!({
        "id": "CUST-101", "company": "US01", "code": "CUST-101", "name": "Ridgeline Irrigation",
        "payment_terms_days": 30, "customer_tier": "Standard",
    })).await;
    shop.post("/master/items", json!({
        "id": "PA-100", "company": "US01", "sku": "PA-100", "name": "Pump adapter", "kind": "manufactured",
        "base_unit": "ea", "standard_unit_cost_6dp": "12.00", "default_sell_price": "38.50",
    })).await;
    let tuesday = today - Duration::days(2);
    let (order, job) = shop.quote(false, "RI-4471", tuesday, &start, &ship).await;
    let plant = shop.get(&format!("/master/sales-orders/{order}")).await["data"]["plant_id"]
        .as_str().unwrap().to_string();
    assert!(shop.needs(&job).await.is_null(), "the work order knows no parts yet");

    // The order asks what one pump adapter is made from and how many blanks are on the rack.
    shop.post("/master/items", json!({
        "id": "6061-BLANK", "company": "US01", "sku": "6061-BLANK", "name": "6061 blank", "kind": "purchased",
        "base_unit": "ea", "standard_unit_cost_6dp": "9.25", "default_sell_price": "0",
    })).await;
    shop.post("/master/boms", json!({
        "id": "BOM-PA-100", "company": "US01", "plant_id": plant, "parent_item_id": "PA-100", "revision": "A",
        "alt_bom": "", "base_qty": "1",
        "lines": [{ "component_item_id": "6061-BLANK", "qty_per": "1", "unit": "ea", "component_scrap_pct": "0" }],
    })).await;
    shop.put(&format!("/ops/work-orders/{job}/components"), json!({
        "company": "US01",
        "components": [{ "part_id": "6061-BLANK", "description": "6061 blank", "unit": "ea", "qty_required": "12" }],
    })).await;
    shop.post("/ledger/movements", json!({
        "movement_type": "561", "company": "US01", "plant": plant, "part_id": "6061-BLANK",
        "storage_location": "MAIN", "unit": "ea", "qty": "8", "expected_on_hand": "0", "expected_reserved": "0",
        "unit_cost": "9.25", "posting_date": today.to_string(), "reference": "OPENING", "reason": "Opening stock at MAIN",
    })).await;
    let blanks = shop.needs(&job).await;
    assert_eq!(
        (amount(&blanks["qty_required"]), amount(&blanks["available"]), amount(&blanks["shortfall"])),
        (Decimal::from(12), Decimal::from(8), Decimal::from(4)),
    );

    // The shortage becomes a purchase order for this work order, and the supplier's price stays on the blank.
    shop.post("/master/vendors", json!({
        "id": "V-MILLER-METALS", "company": "US01", "code": "V-MILLER-METALS", "name": "Miller Metals",
        "currency": "USD", "payment_terms_days": 30,
    })).await;
    let bought = shop.post("/procure/purchase-orders", json!({
        "company": "US01", "plant_id": plant, "vendor_id": "V-MILLER-METALS",
        "lines": [{ "item_id": "6061-BLANK", "description": "6061 blank", "qty_ordered": "4", "unit": "ea",
            "unit_cost": "9.25", "work_order_id": job, "required_date": start }],
    })).await;
    let purchase = bought["record"]["id"].as_str().unwrap().to_string();
    assert_eq!(bought["record"]["status"], "issued");
    assert_eq!(bought["record"]["lines"][0]["work_order_id"], job.as_str());
    let blank = shop.get("/master/items/6061-BLANK").await["data"].clone();
    assert_eq!(blank["plant_mrp"][&plant]["preferred_vendor_id"], "V-MILLER-METALS");
    assert_eq!(amount(&blank["plant_mrp"][&plant]["pir_price_breaks"][0]["unit_price_6dp"]), Decimal::new(925, 2));
    let incoming = shop.needs(&job).await;
    assert_eq!((amount(&incoming["incoming_qty"]), incoming["next_po_id"].as_str()), (Decimal::from(4), Some(purchase.as_str())));

    // Receiving fills the rack, and the build consumes every blank.
    shop.post(&format!("/procure/purchase-orders/{purchase}/receive"), json!({
        "company": "US01", "posting_date": today.to_string(),
        "lines": [{ "po_line_no": 10, "quantity_received": "4" }],
    })).await;
    assert_eq!(shop.on_hand("6061-BLANK").await, Decimal::from(12));
    assert_eq!(shop.needs(&job).await["shortfall"], "0");
    shop.post(&format!("/ops/work-orders/{job}/complete"), json!({
        "company": "US01", "good_qty": "12", "storage_location": "MAIN", "lot_id": job,
        "backflush_remaining": true, "close_when_complete": true, "completion_date": today.to_string(),
    })).await;
    assert_eq!(shop.on_hand("6061-BLANK").await, Decimal::ZERO);
    assert_eq!(shop.on_hand("PA-100").await, Decimal::from(12));

    // Shipping to the address kept on the customer makes the delivery that the invoice bills.
    let customer = shop.get("/master/customers/CUST-101").await;
    let address = json!({ "street": "410 Canal Rd", "city": "Twin Falls", "state": "ID", "postal_code": "83301", "country_iso2": "US" });
    let mut kept = customer["data"].clone();
    kept["shipping_address"] = address.clone();
    kept["billing_address"] = address;
    shop.put("/master/customers/CUST-101", json!({ "expected_version": customer["version"], "data": kept })).await;
    shop.post(&format!("/sales/orders/{order}/ship"), json!({
        "company": "US01", "posting_date": today.to_string(),
        "lines": [{ "line_no": 10, "quantity_shipped": "12", "storage_location": "MAIN", "lot_id": job }],
    })).await;
    assert_eq!(shop.on_hand("PA-100").await, Decimal::ZERO);
    let margin = shop.get(&format!("/sales/orders/{order}/margin?company=US01")).await;
    assert_eq!((margin["can_invoice"].as_bool(), amount(&margin["lines"][0]["unbilled"])), (Some(true), Decimal::from(12)));
    let invoice = format!("INV-{order}-1");
    shop.post(&format!("/sales/orders/{order}/invoice"), json!({
        "expected_version": margin["version"], "company": "US01", "currency": "USD", "invoice_id": invoice,
        "date": today.to_string(), "due_date": (today + Duration::days(30)).to_string(),
        "customer_id": "CUST-101", "customer_name": "Ridgeline Irrigation", "customer_po": "RI-4471",
        "revenue_account": accounts::PRODUCT_REVENUE, "tax_amount": "0.00",
        "lines": [{ "line_no": 10, "part_id": "PA-100", "description": "Pump adapter", "quantity": "12",
            "unit_price": "38.50", "is_service": false }],
    })).await;
    let billed = shop.get(&format!("/sales/orders/{order}/margin?company=US01")).await;
    let receivable = billed["entries"].as_array().unwrap().iter()
        .find(|entry| entry["reference"] == invoice.as_str()).expect("invoice on the order")["receivable"].clone();
    assert_eq!((amount(&receivable["total"]), amount(&receivable["open_amount"])), (Decimal::new(46200, 2), Decimal::new(46200, 2)));

    // The payment of the open balance settles the invoice the order made.
    shop.post("/books/op/books.payments.collect", json!({
        "payment_id": format!("PAY-{invoice}"), "invoice_id": invoice, "date": today.to_string(),
        "amount": receivable["open_amount"], "deposit_account": "1100", "reference": format!("Payment for {invoice}"),
    })).await;
    let paid = shop.get(&format!("/sales/orders/{order}/margin?company=US01")).await;
    let entries = paid["entries"].as_array().unwrap();
    let settled = entries.iter().find(|entry| entry["reference"] == invoice.as_str()).unwrap();
    assert_eq!(amount(&settled["receivable"]["open_amount"]), Decimal::ZERO);
    assert!(entries.iter().any(|entry| entry["kind"] == "receipt" && amount(&entry["amount"]) == Decimal::new(46200, 2)), "{paid}");

    // The next order for pump adapters finds the price, the parts and the supplier already known.
    let price = shop.post("/sales/price-lookup", json!({
        "company": "US01", "customer_id": "CUST-101", "part_id": "PA-100", "qty": "12",
    })).await;
    assert_eq!(amount(&price["net_unit_price"]), Decimal::new(3850, 2));
    let (_, next) = shop.quote(true, "RI-4502", today, &start, &ship).await;
    let again = shop.needs(&next).await;
    assert_eq!((again["part_id"].as_str(), amount(&again["shortfall"])), (Some("6061-BLANK"), Decimal::from(12)));
    let blank = shop.get("/master/items/6061-BLANK").await["data"].clone();
    assert_eq!(blank["plant_mrp"][&plant]["preferred_vendor_id"], "V-MILLER-METALS");
}
