use bomcad_service::Service;
use serde_json::json;
use std::fs;

#[test]
fn plans_price_shared_components_and_separate_stock_from_orders() {
    let cache = std::env::temp_dir().join(format!("bomcad-plan-{}", std::process::id()));
    let root = cache.join("project");
    fs::create_dir_all(&root).unwrap();
    let service = Service::new(&cache).unwrap();
    let catalog = json!({
        "schema":1, "roots":["tool", "kit"], "cost_root":"kit", "parts":[
            {"id":"tool","name":"Jig","kind":"tool","bom":[{"part":"P","quantity":2}]},
            {"id":"kit","name":"Kit","kind":"assembly","bom":[{"part":"sub","quantity":2},{"part":"P","quantity":1},{"part":"Q","quantity":1}]},
            {"id":"sub","name":"Subassembly","kind":"assembly","bom":[{"part":"P","quantity":2}]},
            {"id":"P","name":"Plate","kind":"made"},
            {"id":"Q","name":"Nut","kind":"bought"}
        ]
    });
    fs::write(root.join("parts.json"), catalog.to_string()).unwrap();
    fs::write(root.join("bom.md"), "## 1. Materials\n| Selections <!--@stock--> <!--parts P:5 Q:1--> | $12.00 |\n| Missing <!--@stock--> <!--parts kit--> | — |\n").unwrap();
    fs::write(root.join("labor.md"), "[$60](LABOR_RATE)\n## 2. Work\n| Assemble <!--parts sub--> | [8](minutes) |\n| **Subtotal** | 8 |\n").unwrap();
    fs::write(
        root.join("purchases.export.json"),
        json!({"purchases":[
            {"purchase_id":"pack","quantity":2,"fulfillment":"ACQUIRED"},
            {"purchase_id":"order","quantity":5,"fulfillment":"ON-ORDER"}
        ]})
        .to_string(),
    )
    .unwrap();
    fs::write(root.join("stock.json"),json!({"resources":[
        {"id":"nuts","name":"Nuts","unit":"ea","purchases":[{"id":"pack","packSize":4},"order"],"reserved":3,"deducted":1,"planning":{"root":"kit","perUnit":3}},
        {"id":"plates","name":"Plates","unit":"ea","balanceUnknown":true,"planning":{"root":"kit","perUnit":5}}
    ], "events":[{"kind":"receipt","resource":"nuts","quantity":1}]}).to_string()).unwrap();
    let opened = service
        .answer(&json!({"op":"project.open","root":root}))
        .unwrap();
    let request = |name: &str, qty: u64| {
        service.answer(
            &json!({"op":"build.plan","project":opened["project"],"quantity":qty,"name":name}),
        )
    };
    let r = service
        .answer(&json!({"op":"build.plan","project":opened["project"],"quantity":2}))
        .unwrap();
    assert_eq!(r["id"], "kit");
    assert_eq!(r["cost"], 24.);
    assert_eq!(r["currency"], "USD");
    assert!(r["toBuy"].is_null() && r["buildable"].is_null());
    assert_eq!(r["minutes"], 16.);
    assert_eq!(r["hourlyRate"], 60.);
    assert_eq!(r["unpricedLines"], 1);
    assert_eq!(r["rows"].as_array().unwrap().len(), 3);
    assert_eq!(r["stock"][0]["available"], 5.);
    assert_eq!(r["stock"][0]["incoming"], 4.);
    assert_eq!(r["stock"][0]["shortage"], 1.);
    assert!(r["stock"][1]["available"].is_null());
    assert!(r["stock"][1]["shortage"].is_null());
    assert!(!r.to_string().contains("ACQUIRED"));
    let tool = request("tool", 1).unwrap();
    assert_eq!(tool["cost"], 4.);
    assert!(tool["stock"][0]["needed"].is_null());
    assert!(request("P", 1).is_err());
    assert!(request("kit", 0).is_err());
    let mut cycle = catalog;
    cycle["parts"][2]["bom"][0]["part"] = json!("kit");
    fs::write(root.join("parts.json"), cycle.to_string()).unwrap();
    service
        .answer(&json!({"op":"project.refresh","project":opened["project"]}))
        .unwrap();
    assert!(request("kit", 1).is_err());
    let _ = fs::remove_dir_all(cache);
}

fn open(name: &str, files: &[(&str, serde_json::Value)], toml: Option<&str>) -> (std::path::PathBuf, Service, serde_json::Value) {
    let cache = std::env::temp_dir().join(format!("bomcad-plan-{name}-{}", std::process::id()));
    let root = cache.join("project");
    let _ = fs::remove_dir_all(&cache);
    fs::create_dir_all(&root).unwrap();
    for (file, value) in files {
        fs::write(root.join(file), serde_json::to_string_pretty(value).unwrap()).unwrap();
    }
    if let Some(toml) = toml {
        fs::write(root.join("bomcad.toml"), toml).unwrap();
    }
    let service = Service::new(&cache).unwrap();
    let opened = service.answer(&json!({"op":"project.open","root":root})).unwrap();
    (cache, service, opened["project"].clone())
}

fn kit_catalog() -> serde_json::Value {
    json!({"schema":1, "roots":["kit"], "parts":[
        {"id":"kit","name":"Kit","kind":"assembly","labor_minutes":10,
         "bom":[{"part":"sub","quantity":2},{"part":"plate","quantity":1},{"part":"screw","quantity":4},{"part":"nut","quantity":1}]},
        {"id":"sub","name":"Subassembly","kind":"assembly","labor_minutes":5,"bom":[{"part":"plate","quantity":2},{"part":"screw","quantity":3}]},
        {"id":"plate","name":"Plate","kind":"made","labor_minutes":1,"bom":[{"part":"sheet","quantity":50}]},
        {"id":"screw","name":"Screw","kind":"bought","buy":[{"from":"Fastener Depot","number":"S-50","url":"https://example.com/s","price":5,"pack":50,"lead_days":3}]},
        {"id":"sheet","name":"Sheet stock","kind":"bought","unit":"g","buy":{"from":"Metal Co","price":20,"pack":1000}},
        {"id":"nut","name":"Nut","kind":"bought"}
    ]})
}

fn by_id<'a>(list: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    list.as_array().unwrap().iter().find(|r| r["id"] == id).unwrap_or_else(|| panic!("{id} in {list}"))
}

#[test]
fn stock_nets_through_two_levels_and_rounds_orders_to_packs() {
    let stock = json!({"schema":1, "stock":[
        {"part":"kit","on_hand":5},
        {"part":"sub","on_hand":1},
        {"part":"plate","on_hand":2,"location":"Rack 2"},
        {"part":"screw","on_hand":10,"counted":"2026-12-01","estimated":true},
        {"part":"sheet","on_hand":100,"reserved":20}
    ]});
    let (cache, service, project) = open("net", &[("parts.json", kit_catalog()), ("stock.json", stock)], None);
    let r = service.answer(&json!({"op":"build.plan","project":project,"quantity":2})).unwrap();
    assert_eq!(r["id"], "kit");
    // Rolled quantities do not look at stock.
    assert_eq!(by_id(&r["rows"], "plate")["quantity"], 10.);
    assert_eq!(by_id(&r["rows"], "sheet")["quantity"], 500.);
    assert_eq!(by_id(&r["rows"], "sheet")["unit"], "g");
    assert_eq!(by_id(&r["rows"], "screw")["unitCost"], 0.1);
    assert_eq!(r["cost"], 12.);
    assert_eq!(r["minutes"], 50.);
    // No currency or labor rate stated: amounts are plain numbers, labor is time only.
    assert!(r["currency"].is_null() && r["hourlyRate"].is_null());

    let stock = &r["stock"];
    assert_eq!(stock.as_array().unwrap().len(), 6, "{stock}");
    assert!(by_id(stock, "kit")["needed"].is_null(), "the product is not netted against its own stock");
    let sub = by_id(stock, "sub");
    assert_eq!((sub["needed"].as_f64(), sub["shortage"].as_f64()), (Some(4.), Some(3.)));
    let plate = by_id(stock, "plate");
    assert_eq!((plate["needed"].as_f64(), plate["shortage"].as_f64(), plate["location"].as_str()), (Some(8.), Some(6.), Some("Rack 2")));
    assert!(plate.get("order").is_none(), "a part made here from its bom is not bought");
    let screw = by_id(stock, "screw");
    assert_eq!((screw["needed"].as_f64(), screw["shortage"].as_f64(), screw["estimated"].as_bool()), (Some(17.), Some(7.), Some(true)));
    assert_eq!(screw["order"], json!({"packs":1.,"pack":50.,"quantity":50.,"cost":5.,"from":"Fastener Depot","number":"S-50","url":"https://example.com/s","leadDays":3.}));
    let sheet = by_id(stock, "sheet");
    assert_eq!((sheet["available"].as_f64(), sheet["needed"].as_f64(), sheet["shortage"].as_f64()), (Some(80.), Some(300.), Some(220.)));
    assert_eq!((sheet["order"]["packs"].as_f64(), sheet["order"]["cost"].as_f64()), (Some(1.), Some(20.)));
    let nut = by_id(stock, "nut");
    assert!(nut["available"].is_null(), "no balance is unknown, not 0");
    assert_eq!(nut["shortage"], 2.);
    assert!(nut["order"]["cost"].is_null(), "no price is unknown, not 0");
    assert!(by_id(&r["rows"], "nut")["cost"].is_null());
    assert_eq!(r["toBuy"], json!({"cost":25.,"unpriced":1,"lines":3,"sellers":2}));
    assert_eq!(r["buildable"], json!({"quantity":0,"limitedBy":[{"id":"nut","name":"Nut"}],"unknown":1}));

    let more = service.answer(&json!({"op":"build.plan","project":project,"quantity":60})).unwrap();
    assert_eq!(by_id(&more["stock"], "screw")["order"]["packs"], 12., "{}", by_id(&more["stock"], "screw"));
    let _ = fs::remove_dir_all(cache);
}

#[test]
fn buildable_counts_what_stock_on_hand_covers() {
    let stock = json!({"schema":1, "stock":[
        {"part":"sub","on_hand":1},
        {"part":"plate","on_hand":2},
        {"part":"screw","on_hand":10,"on_order":40},
        {"part":"sheet","on_hand":100,"reserved":20},
        {"part":"nut","on_hand":5}
    ]});
    let toml = "[costs]\ncurrency = \"EUR\"\nlabor_rate = 30\n";
    let (cache, service, project) = open("buildable", &[("parts.json", kit_catalog()), ("stock.json", stock)], Some(toml));
    let r = service.answer(&json!({"op":"build.plan","project":project,"quantity":2})).unwrap();
    assert_eq!((r["currency"].as_str(), r["hourlyRate"].as_f64()), (Some("EUR"), Some(30.)));
    assert_eq!(r["buildable"], json!({"quantity":1,"limitedBy":[{"id":"screw","name":"Screw"},{"id":"sheet","name":"Sheet stock"}],"unknown":0}));
    assert!(by_id(&r["stock"], "screw").get("order").is_none(), "what is on order covers the shortage");
    assert_eq!(by_id(&r["stock"], "screw")["incoming"], 40.);
    assert_eq!(r["toBuy"], json!({"cost":20.,"unpriced":0,"lines":1,"sellers":1}));
    let one = service.answer(&json!({"op":"build.plan","project":project,"quantity":1})).unwrap();
    for bought in ["screw", "sheet", "nut"] {
        assert_eq!(by_id(&one["stock"], bought)["shortage"], 0., "{bought}");
    }
    assert_eq!(by_id(&one["stock"], "sub")["shortage"], 1., "one more subassembly is put together from stock");
    assert_eq!(one["toBuy"], json!({"cost":0.,"unpriced":0,"lines":0,"sellers":0}));
    let _ = fs::remove_dir_all(cache);
}

#[test]
fn without_a_stock_file_or_prices_nothing_is_guessed() {
    let mut catalog = kit_catalog();
    for part in catalog["parts"].as_array_mut().unwrap() {
        part.as_object_mut().unwrap().remove("buy");
    }
    let (cache, service, project) = open("unknown", &[("parts.json", catalog)], None);
    let r = service.answer(&json!({"op":"build.plan","project":project,"quantity":1})).unwrap();
    assert!(r["cost"].is_null(), "no prices is an unknown cost, not 0");
    assert_eq!(r["minutes"], 10. + 2. * 5. + 5. * 1.);
    assert!(r["rows"].as_array().unwrap().iter().all(|row| row["cost"].is_null() && row["unitCost"].is_null()));
    assert_eq!(r["stock"], json!([]));
    assert!(r["toBuy"].is_null() && r["buildable"].is_null());
    assert!(service.answer(&json!({"op":"cost.summary","project":project})).is_err());
    let _ = fs::remove_dir_all(cache);
}
