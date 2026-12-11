//! The bill of materials of a nested assembly, worked by hand.
use bomcad_service::Service;
use serde_json::{Value, json};

const CATALOG: &str = r#"{
  "schema": 1,
  "roots": ["A"],
  "parts": [
    { "id": "A", "name": "Machine", "kind": "assembly", "bom": [
      { "part": "B", "quantity": 2 }, { "part": "S", "quantity": 4 }, { "part": "P", "quantity": 1 } ] },
    { "id": "B", "name": "Module", "kind": "assembly", "bom": [
      { "part": "S", "quantity": 3 }, { "part": "M", "quantity": 1 }, { "part": "C", "quantity": 1 } ] },
    { "id": "C", "name": "Clamp", "kind": "assembly", "bom": [
      { "part": "S", "quantity": 1 }, { "part": "W", "quantity": 2 } ] },
    { "id": "S", "name": "Screw", "kind": "bought", "maker_number": "M4x10" },
    { "id": "W", "name": "Washer", "kind": "bought" },
    { "id": "M", "name": "Bracket", "kind": "made" },
    { "id": "P", "name": "Plate", "kind": "made" },
    { "id": "T", "name": "Jig", "kind": "tool" }
  ]
}"#;

fn ask(service: &Service, request: Value) -> Value {
    let reply: Value = serde_json::from_str(&service.call(&request.to_string())).unwrap();
    assert_eq!(reply["ok"], true, "{request} → {reply}");
    reply["result"].clone()
}

fn line<'a>(list: &'a Value, id: &str) -> &'a Value {
    list.as_array().unwrap().iter().find(|l| l["id"] == id).unwrap_or_else(|| panic!("no {id} in {list}"))
}

#[test]
fn a_nested_assembly_rolls_up_by_hand() {
    let dir = std::env::temp_dir().join(format!("bomcad-bom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("cache")).unwrap();
    std::fs::write(dir.join("parts.json"), CATALOG).unwrap();
    let service = Service::new(&dir.join("cache")).unwrap();
    let root = dir.canonicalize().unwrap();
    let p = ask(&service, json!({"op": "project.open", "root": root}))["project"].as_str().unwrap().to_owned();

    let bom = ask(&service, json!({"op": "bom", "project": p}));
    assert_eq!(bom["of"][0]["id"], "A", "the products by default");
    // S: 4 in A, 2 × 3 in B, 2 × 1 × 1 in C.
    let screw = line(&bom["buy"], "S");
    assert_eq!((screw["quantity"].as_f64(), screw["maker_number"].as_str()), (Some(12.0), Some("M4x10")));
    assert_eq!(screw["used_in"], json!([{"id": "A", "name": "Machine", "quantity": 4.0}, {"id": "B", "name": "Module", "quantity": 6.0}, {"id": "C", "name": "Clamp", "quantity": 2.0}]));
    assert_eq!(line(&bom["buy"], "W")["quantity"], 4.0);
    assert_eq!(line(&bom["make"], "M")["quantity"], 2.0);
    assert_eq!(line(&bom["make"], "P")["quantity"], 1.0);
    assert_eq!(bom["make"].as_array().unwrap().len() + bom["buy"].as_array().unwrap().len(), 4, "sub-assemblies are rolled up, not listed");
    assert_eq!(line(&bom["tools"], "T")["quantity"], Value::Null, "a tool no bom names is listed without a quantity");

    let three = ask(&service, json!({"op": "bom", "project": p, "quantity": 3}));
    assert_eq!(line(&three["buy"], "S")["quantity"], 36.0);
    let module = ask(&service, json!({"op": "bom", "project": p, "name": "B"}));
    assert_eq!(line(&module["buy"], "S")["quantity"], 4.0);

    let tree = ask(&service, json!({"op": "bom", "project": p, "tree": true}));
    let items = &tree["tree"][0]["items"];
    let b = line(items, "B");
    assert_eq!(b["quantity"], 2.0);
    let c = line(&b["items"], "C");
    assert_eq!((c["quantity"].as_f64(), line(&c["items"], "W")["quantity"].as_f64()), (Some(2.0), Some(4.0)));
    assert_eq!(line(items, "S")["quantity"], 4.0);

    let refused: Value = serde_json::from_str(&service.call(&json!({"op": "bom", "project": p, "name": "S"}).to_string())).unwrap();
    assert_eq!(refused["error"]["code"], "bad_request");
    let _ = std::fs::remove_dir_all(&dir);
}
