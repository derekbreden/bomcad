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
    assert_eq!(r["usd"], 24.);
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
    assert_eq!(tool["usd"], 4.);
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
