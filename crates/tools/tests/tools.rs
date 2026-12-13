//! Every tool through a real MCP server against the example projects, each answer checked for
//! what it means.
use bomcad_mcp::{Server, serve_lines};
use bomcad_render::model::Stage;
use bomcad_service::Service;
use bomcad_tools::{AnyFolder, Folders, Tools};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().canonicalize().unwrap()
}

fn pump_mount() -> String {
    repo().join("examples/pump-mount").display().to_string()
}

fn bracket() -> String {
    repo().join("examples/bracket").display().to_string()
}

fn scratch(what: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bomcad-tools-{what}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

struct Kit {
    server: Server,
    /// The engine and stage the tools answer from, for drawing a link's view without them.
    service: Service,
    stage: Arc<Stage>,
    cache: PathBuf,
}

impl Drop for Kit {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cache);
    }
}

fn kit_with(folders: Arc<dyn Folders>) -> Kit {
    let cache = scratch("cache");
    let (service, stage) = (Service::new(&cache).unwrap(), Stage::new());
    let tools = Tools::new(service.clone(), stage.clone(), folders);
    Kit { server: Server::new("bomcad", "test", tools).unwrap(), service, stage, cache }
}

fn kit() -> Kit {
    kit_with(Arc::new(AnyFolder))
}

impl Kit {
    /// One request after the handshake, and its response.
    fn rpc(&self, method: &str, params: Value) -> Value {
        let lines = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params}),
        ];
        let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let (mut output, mut log) = (Vec::new(), Vec::new());
        serve_lines(&self.server, input.as_bytes(), &mut output, &mut log).unwrap();
        let replies: Vec<Value> = String::from_utf8(output).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        replies.into_iter().find(|r| r["id"] == 2).unwrap()
    }

    fn call(&self, name: &str, arguments: Value) -> Value {
        let reply = self.rpc("tools/call", json!({"name": name, "arguments": arguments}));
        assert!(reply.get("error").is_none(), "{name} {arguments} → {reply}");
        reply["result"].clone()
    }

    /// A call that must answer: its structured content.
    fn ok(&self, name: &str, arguments: Value) -> Value {
        let result = self.call(name, arguments.clone());
        assert_eq!(result["isError"], false, "{name} {arguments} → {result}");
        result["structuredContent"].clone()
    }

    /// A call that must be refused: its text.
    fn refused(&self, name: &str, arguments: Value) -> String {
        let result = self.call(name, arguments.clone());
        assert_eq!(result["isError"], true, "{name} {arguments} → {result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

fn link_of(value: &Value) -> &str {
    let link = value["link"].as_str().unwrap_or_else(|| panic!("no link in {value}"));
    assert!(link.starts_with("https://bomcad.com/open#"), "{link}");
    link
}

/// No absolute path inside the project in a reply, but in its links and `root`.
fn assert_relative(value: &Value, root: &str) {
    match value {
        Value::String(s) => assert!(s.starts_with("https://") || !s.contains(root), "absolute path in reply: {s}"),
        Value::Array(items) => items.iter().for_each(|v| assert_relative(v, root)),
        Value::Object(map) => map.iter().filter(|(k, _)| *k != "root").for_each(|(_, v)| assert_relative(v, root)),
        _ => {}
    }
}

#[test]
fn every_tool_is_described_read_only_and_closed() {
    let kit = kit();
    let listed = kit.rpc("tools/list", json!({}))["result"]["tools"].clone();
    let names: Vec<&str> = listed.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "project", "parts", "part", "bom", "link", "picture", "measure", "compare", "fit", "print", "checks",
            "pick", "reference", "view_3d", "open_model_file", "viewer_bytes",
            "erp_overview", "erp_configure", "erp_what_if", "erp_atp", "erp_pick_spare", "erp_reconcile_hsm",
            "erp_copilot_shortage", "erp_copilot_invoice_match", "erp_copilot_sap_repair", "erp_approval_queue",
            "books_summary", "books_statements", "books_dimension_pnl", "books_stock", "books_invoices",
            "books_bills", "books_bank_lines", "books_1099", "books_job_profitability",
            "master_search", "proposals_list",
            "propose_bank_categorizations", "propose_vendor_bill", "propose_quote", "propose_batch_invoices",
            "propose_po", "propose_build", "propose_journal", "propose_eco"
        ]
    );
    let documented = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("TOOLS.md")).unwrap();
    for tool in listed.as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        assert!(documented.contains(&format!("`{name}`")), "TOOLS.md leaves out {name}");
        assert!(tool["title"].is_string(), "{name}");
        assert!(tool["description"].as_str().unwrap().contains("Example"), "{name} has no example");
        if name.starts_with("propose_") {
            assert_eq!(
                tool["annotations"],
                json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}),
                "propose_* tool {name} must advertise non-destructive idempotent write-staging annotations"
            );
        } else {
            assert_eq!(
                tool["annotations"],
                json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}),
                "read tool {name} must advertise strictly read-only annotations"
            );
        }
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], false, "{name}");
        for (key, property) in schema["properties"].as_object().unwrap() {
            assert!(property["description"].as_str().is_some_and(|d| !d.is_empty()), "{name}.{key} is not described");
        }
    }
    let handshake = r#"{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}"#;
    let mut output = Vec::new();
    serve_lines(&kit.server, format!("{handshake}\n").as_bytes(), &mut output, Vec::new()).unwrap();
    let instructions: Value = serde_json::from_slice(&output).unwrap();
    let text = instructions["result"]["instructions"].as_str().unwrap();
    for needed in ["link", "never opens", "pick", "millimetres", "bomcad.toml", "parts.json", "reference", "Pending Review", "propose_"] {
        assert!(text.contains(needed), "the instructions leave out {needed}");
    }
    let lower = text.to_ascii_lowercase();
    for forbidden in ["ask your agent", "copy pick", "revisions.sqlite"] {
        assert!(!lower.contains(forbidden), "instructions must not contain stale phrase {forbidden:?}");
    }
}

#[test]
fn wrong_and_unknown_arguments_are_refused_by_name() {
    let kit = kit();
    let project = pump_mount();
    assert!(kit.refused("parts", json!({"project": project, "colour": "red"})).contains("colour"));
    assert!(kit.refused("measure", json!({"project": project, "question": "volume"})).contains("question"));
    assert!(kit.refused("part", json!({"project": 7, "name": "PM-0003"})).contains("project"));
    assert!(kit.refused("part", json!({"project": project})).contains("name"));
    assert!(kit.refused("measure", json!({"project": project, "question": "around"})).contains("around needs solid"));
    assert!(kit.refused("measure", json!({"project": project, "question": "gap", "a": "pump", "b": "cover", "within": 3})).contains("gap does not use within"));
    assert!(kit.refused("measure", json!({"project": project, "question": "info", "units": "mm"})).contains("units and up go with scene"));
    assert!(kit.refused("project", json!({"project": "examples/pump-mount"})).contains("absolute"));
    assert!(kit.refused("project", json!({"project": "/nowhere/at/all"})).contains("is not a folder"));
    assert!(kit.refused("fit", json!({"project": project, "fit": "pump-on-bracket", "a": "pump"})).contains("not both"));
    let unknown = kit.rpc("tools/call", json!({"name": "bomcad_gap", "arguments": {}}));
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
}

#[test]
fn project_says_what_the_folder_holds() {
    let kit = kit();
    let root = pump_mount();
    let project = kit.ok("project", json!({"project": root}));
    assert_eq!(project["name"], "Pump mount");
    assert_eq!(project["id"], "pump-mount");
    assert_eq!(project["root"], root);
    assert_eq!(project["counts"]["parts"], 8);
    assert_eq!(project["counts"]["fits"], 2);
    assert_eq!(project["scene"], "cad/pump-mount.mesh");
    assert_eq!(project["problems"], json!([]));
    assert!(project["places"].as_array().unwrap().contains(&json!("checks")));
    assert!(link_of(&project).starts_with("https://bomcad.com/open#parts?in="));
    assert_relative(&project, &root);

    let bracket = kit.ok("project", json!({"project": bracket()}));
    assert_eq!(bracket["scene"], "bracket.mesh");
}

#[test]
fn parts_are_found_and_described_with_links() {
    let kit = kit();
    let root = pump_mount();
    let plan = kit.ok("bom", json!({"project": root, "plan": true, "quantity": 2}));
    assert_eq!(plan["quantity"], 2);
    assert!(link_of(&plan).contains("#build/PM-0001?"));
    assert!(plan["rows"].as_array().unwrap().iter().any(|row|row["id"]=="PM-0005" && row["quantity"]==4.));
    let found = kit.ok("parts", json!({"project": root, "query": "screw"}));
    let parts: Vec<&Value> = found["sections"].as_array().unwrap().iter().flat_map(|s| s["parts"].as_array().unwrap()).collect();
    assert!(parts.iter().any(|p| p["name"] == "PM-0005" && p["kind"] == "bought"), "{found}");
    let none = kit.ok("parts", json!({"project": root, "query": "flux capacitor"}));
    assert!(none["note"].as_str().unwrap().contains("no part holds"));

    let all = kit.ok("parts", json!({"project": root}));
    let bracket = all["sections"].as_array().unwrap().iter().flat_map(|s| s["parts"].as_array().unwrap()).find(|p| p["name"] == "PM-0003").unwrap();
    assert!(link_of(bracket).contains("#3d/PM-0003?"), "{bracket}");
    assert_eq!(bracket["print"], true);

    let part = kit.ok("part", json!({"project": root, "name": "PM-0003"}));
    assert_eq!(part["title"], "Bracket");
    assert!(part["links"]["print"].as_str().unwrap().contains("#print/PM-0003"));
    let rows: Vec<&Value> = part["sections"].as_array().unwrap().iter().flat_map(|s| s["rows"].as_array().unwrap()).collect();
    assert!(rows.iter().any(|r| r["label"] == "File" && r["value"] == "cad/bracket.stl"), "{part}");
    assert_relative(&part, &root);

    let missing = kit.refused("part", json!({"project": root, "name": "PM-0033"}));
    assert!(missing.contains("PM-0033") && missing.contains("PM-0003"), "{missing}");
}

#[test]
fn link_names_any_view_and_refuses_what_is_not_there() {
    let kit = kit();
    let root = pump_mount();
    let linked = kit.ok("link", json!({"project": root, "view": "3d", "name": "PM-0001", "camera": "iso", "highlight": ["bracket"], "section": {"at": [0, 0, 20], "normal": [0, 0, 1]}}));
    let link = link_of(&linked);
    assert!(link.starts_with("https://bomcad.com/open#3d/PM-0001?in="), "{link}");
    assert!(link.contains("&project=pump-mount") && link.contains("camera=iso") && link.contains("highlight=bracket") && link.contains("section=0,0,20:0,0,1"), "{link}");
    assert_eq!(linked["title"], "Pump mount");

    let fit = kit.ok("link", json!({"project": root, "view": "fit", "name": "pump-on-bracket", "pose": "apart"}));
    assert!(link_of(&fit).contains("#fit/pump-on-bracket?") && link_of(&fit).contains("pose=apart"));
    let check = kit.ok("link", json!({"project": root, "view": "check", "name": "catalog"}));
    assert!(link_of(&check).contains("#check/catalog?"));
    assert!(kit.refused("link", json!({"project": root, "view": "check", "name": "nope"})).contains("The checks are catalog"));
    assert!(kit.refused("link", json!({"project": root, "view": "3d", "name": "brakcet"})).contains("bracket"));
    assert!(kit.refused("link", json!({"project": root, "view": "fit", "name": "pump-on-cover"})).contains("pump-on-bracket"));

    let scene = repo().join("examples/bracket/bracket.mesh");
    let file = kit.ok("link", json!({"scene": scene, "view": "3d", "highlight": ["motor"]}));
    assert!(link_of(&file).starts_with(&format!("https://bomcad.com/open#3d/bracket.mesh?in={}", bracket())), "{file}");
    assert!(kit.refused("link", json!({"scene": scene, "view": "fit", "name": "a+b"})).contains("needs a project"));
}

fn base64(text: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let digits: Vec<u8> = text.bytes().filter(|c| *c != b'=').map(value).collect();
    digits
        .chunks(4)
        .flat_map(|c| {
            let n = c.iter().enumerate().fold(0u32, |n, (i, d)| n | (*d as u32) << (18 - 6 * i));
            let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
            bytes.into_iter().take(c.len() - 1)
        })
        .collect()
}

#[test]
fn a_picture_is_a_png_of_the_view_with_its_link() {
    let kit = kit();
    let root = pump_mount();
    let result = kit.call("picture", json!({"project": root, "view": "3d", "name": "PM-0001", "camera": "iso", "width": 320, "height": 240}));
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["content"][0]["type"], "image");
    assert_eq!(result["content"][0]["mimeType"], "image/png");
    let bytes = base64(result["content"][0]["data"].as_str().unwrap());
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info().unwrap();
    assert_eq!((reader.info().width, reader.info().height), (320, 240));
    let caption = result["content"][1]["text"].as_str().unwrap();
    assert!(caption.contains("https://bomcad.com/open#3d/PM-0001?") && caption.contains("camera=iso"), "{caption}");

    let file = kit.call("picture", json!({"scene": repo().join("examples/bracket/bracket.mesh"), "view": "3d", "width": 128, "height": 96}));
    assert_eq!(file["content"][0]["type"], "image", "{file}");
    for (view, name) in [("print", "PM-0003"), ("fit", "pump-on-bracket")] {
        let drawn = kit.call("picture", json!({"project": root, "view": view, "name": name, "width": 320, "height": 240}));
        assert_eq!(drawn["isError"], false, "{view}: {drawn}");
        let png = base64(drawn["content"][0]["data"].as_str().unwrap());
        let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        assert_eq!((reader.info().width, reader.info().height), (320, 240), "{view}");
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        let colours: std::collections::HashSet<&[u8]> = pixels[..frame.buffer_size()].chunks(frame.color_type.samples()).collect();
        assert!(colours.len() > 50, "{view}: the picture shows something, in {} colours", colours.len());
        let caption = drawn["content"][1]["text"].as_str().unwrap();
        assert!(caption.contains(&format!("https://bomcad.com/open#{view}/{name}")), "{caption}");
    }
    let check = kit.refused("picture", json!({"project": root, "view": "check"}));
    assert!(check.contains("no picture") && check.contains("https://bomcad.com/open#check?"), "{check}");
}

/// A PNG's pixels.
fn pixels(png: &[u8]) -> Vec<u8> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut pixels).unwrap();
    pixels.truncate(frame.buffer_size());
    pixels
}

/// The share of two pictures' bytes that differ by more than a rounding.
fn differ(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) > 2).count() as f64 / a.len() as f64
}

/// The picture tool's drawing of `arguments`, and the drawing of the link in its caption, read
/// back and resolved as the app opens a link.
fn picture_and_link(kit: &Kit, arguments: Value) -> (Vec<u8>, Vec<u8>, String) {
    let (width, height) = (160, 120);
    let mut arguments = arguments;
    arguments["width"] = json!(width);
    arguments["height"] = json!(height);
    let drawn = kit.call("picture", arguments.clone());
    assert_eq!(drawn["content"][0]["type"], "image", "{arguments} → {drawn}");
    let caption = drawn["content"][1]["text"].as_str().unwrap();
    let link = caption.lines().find(|l| l.starts_with("https://")).unwrap().to_owned();
    let view = bomcad_link::parse(&link).unwrap();
    let opened = kit.service.answer(&json!({"op": "project.open", "root": view["in"]})).unwrap();
    let spec = kit.service.resolve_stage(opened["project"].as_str().unwrap(), &view).unwrap();
    let again = bomcad_tools::picture::draw(&kit.stage, &kit.service, spec, width, height).unwrap();
    (pixels(&base64(drawn["content"][0]["data"].as_str().unwrap())), pixels(&again), link)
}

#[test]
fn a_picture_shows_what_its_link_shows_for_every_option() {
    let kit = kit();
    let root = pump_mount();
    let three = |options: Value| {
        let mut arguments = json!({"project": root, "view": "3d", "name": "PM-0001"});
        arguments.as_object_mut().unwrap().extend(options.as_object().unwrap().clone());
        arguments
    };
    let mut named = Vec::new();
    for camera in ["front", "back", "left", "right", "top", "bottom", "iso"] {
        let (tool, link, said) = picture_and_link(&kit, three(json!({"camera": camera})));
        assert!(said.contains(&format!("camera={camera}")), "{said}");
        assert!(differ(&tool, &link) < 0.001, "camera {camera}: the picture and its link differ");
        named.push((camera, tool));
    }
    for (i, (a, one)) in named.iter().enumerate() {
        for (b, other) in &named[i + 1..] {
            assert!(differ(one, other) > 0.01, "camera {a} and camera {b} draw the same picture");
        }
    }
    let (front_by_direction, _, _) = picture_and_link(&kit, three(json!({"cam": [0, -1, 0]})));
    assert!(differ(&named[0].1, &named[6].1) > 0.01 && differ(&front_by_direction, &named[6].1) > 0.01, "front is not the default iso");
    let cases = [
        three(json!({"camera": "front", "xray": ["cover"]})),
        three(json!({"hide": ["cover"]})),
        three(json!({"only": ["pump", "bracket"]})),
        three(json!({"ghost": ["cover"]})),
        three(json!({"highlight": ["pump"]})),
        three(json!({"select": ["bracket"]})),
        three(json!({"section": {"at": [0, 30, 0], "normal": [0, 1, 0]}})),
        three(json!({"clip": {"axis": "z", "lo": 0, "hi": 30}})),
        three(json!({"pick": ["face: x=50.000 y=30.000 z=30.000"]})),
        three(json!({"edges": false})),
        three(json!({"cam": [1, -1, 0.6], "target": [50, 30, 25], "distance": 300})),
        three(json!({"camera": "top", "span": 60})),
        json!({"project": root, "view": "print", "name": "PM-0003", "layer": 40}),
        json!({"project": root, "view": "print", "name": "PM-0003", "color": "speed", "plate": 1}),
        json!({"project": root, "view": "print", "name": "PM-0003", "time": 600}),
        json!({"project": root, "view": "fit", "name": "pump-on-bracket", "pose": "apart"}),
        json!({"project": root, "view": "fit", "name": "pump-on-bracket", "map": false}),
    ];
    let plain = picture_and_link(&kit, three(json!({}))).0;
    for arguments in cases {
        let (tool, link, said) = picture_and_link(&kit, arguments.clone());
        assert!(differ(&tool, &link) < 0.001, "{arguments}: the picture and its link {said} differ");
        if arguments["view"] == "3d" {
            assert!(differ(&tool, &plain) > 0.0005, "{arguments}: drawn as if the option were not there");
        }
    }

    // A comparison, in a copy whose bracket the engine read and then saw stretched.
    let worktree = scratch("compare-options");
    copy(&repo().join("examples/pump-mount"), &worktree);
    let changed = worktree.display().to_string();
    kit.ok("link", json!({"project": changed, "view": "3d", "name": "PM-0003"}));
    let opened = kit.service.answer(&json!({"op": "project.open", "root": changed})).unwrap();
    let held = || kit.service.answer(&json!({"op": "versions.list", "project": opened["project"], "name": "PM-0003"})).unwrap()["versions"].as_array().is_some_and(|v| !v.is_empty());
    assert!((0..200).any(|_| held() || { std::thread::sleep(std::time::Duration::from_millis(25)); false }), "the engine keeps the bracket it read");
    let model = worktree.join("cad/bracket.stl");
    let mut stl = std::fs::read(&model).unwrap();
    let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    for t in 0..count {
        for v in 0..3 {
            let at = 84 + t * 50 + 12 + v * 12;
            if f32::from_le_bytes(stl[at..at + 4].try_into().unwrap()) > 49.0 {
                stl[at..at + 4].copy_from_slice(&52.0f32.to_le_bytes());
            }
        }
    }
    std::fs::write(&model, stl).unwrap();
    let bracket = |options: Value| {
        let mut arguments = json!({"project": changed, "view": "3d", "name": "PM-0003", "camera": "front"});
        arguments.as_object_mut().unwrap().extend(options.as_object().unwrap().clone());
        arguments
    };
    let now = picture_and_link(&kit, bracket(json!({}))).0;
    let mut compared = Vec::new();
    for options in [json!({"compare": "difference"}), json!({"compare": "wipe"}), json!({"compare": "wipe", "wipe": 0.25}), json!({"compare": "flip"})] {
        let arguments = bracket(options.clone());
        let (tool, link, said) = picture_and_link(&kit, arguments.clone());
        assert!(said.contains("compare=") && said.contains("was="), "{said}");
        assert!(differ(&tool, &link) < 0.001, "{options}: the picture and its link {said} differ");
        compared.push((options, tool));
    }
    assert!(differ(&compared[0].1, &now) > 0.0005, "the difference is tinted");
    assert!(differ(&compared[1].1, &compared[2].1) > 0.0005, "the wipe's divider stands where it is told");
    assert!(differ(&compared[3].1, &now) < 0.001, "flip shows the current version");
    let _ = std::fs::remove_dir_all(&worktree);
}

#[test]
fn measure_answers_every_question_with_a_link() {
    let kit = kit();
    let root = pump_mount();
    let gap = kit.ok("measure", json!({"project": root, "question": "gap", "a": "pump", "b": "cover"}));
    let clearance = gap["data"]["gap"]["clearance_mm"].as_f64().unwrap();
    assert!((clearance - 1.5).abs() < 1e-3, "{gap}");
    assert_eq!(gap["scene"], "cad/pump-mount.mesh");
    assert!(link_of(&gap).contains("#fit/pump+cover?"), "{gap}");
    assert_relative(&gap, &root);

    let info = kit.ok("measure", json!({"project": root, "question": "info"}));
    assert_eq!(info["solids"], 6, "{info}");
    let base = kit.ok("measure", json!({"project": root, "model": "PM-0002", "question": "where", "pattern": "base"}));
    assert_eq!(base["data"]["parts"][0]["name"], "base");
    assert!(link_of(&base).contains("#3d/PM-0002?") && link_of(&base).contains("highlight=base"));
    let around = kit.ok("measure", json!({"project": root, "question": "around", "solid": "pump", "within": 2}));
    assert!(around["data"]["neighbors"].as_array().unwrap().iter().any(|n| n["name"] == "cover"), "{around}");
    let moved = kit.ok("measure", json!({"project": root, "question": "move", "solid": "pump", "by": [0, 0, 10]}));
    assert!(moved["data"].is_object(), "{moved}");
    let section = kit.ok("measure", json!({"project": root, "question": "section", "solid": "base", "normal": [0, 0, 1], "offset": 2.5}));
    assert!(link_of(&section).contains("section=0,0,2.5:0,0,1"), "{section}");
    let ray = kit.ok("measure", json!({"project": root, "question": "ray", "origin": [50, 30, 100], "direction": [0, 0, -1]}));
    assert!(ray["data"].to_string().contains("distance"), "{ray}");
    assert!(kit.refused("measure", json!({"project": root, "question": "gap", "a": "pump", "b": "nothing-here"})).contains("nothing-here"));

    let scene = repo().join("examples/bracket/bracket.mesh");
    let solids = kit.ok("measure", json!({"scene": scene, "question": "where"}));
    assert_eq!(solids["data"]["parts"].as_array().unwrap().len(), 10);
    let overlap = kit.ok("measure", json!({"scene": scene, "question": "overlap", "a": "base_plate", "b": "limit_switch"}));
    assert!(overlap["data"].to_string().contains("40"), "{overlap}");
    assert!(link_of(&overlap).contains("#3d/bracket.mesh?") && link_of(&overlap).contains("highlight=base_plate,limit_switch"), "{overlap}");
    let colliding = kit.ok("measure", json!({"scene": scene, "question": "overlap", "a": "*", "b": "*"}));
    assert_eq!((colliding["data"]["pairs_named"].as_u64(), colliding["data"]["pairs_measured"].as_u64()), (Some(45), Some(13)), "{colliding}");
    let found = colliding["data"]["overlaps"].as_array().unwrap();
    assert_eq!((found.len(), found[0]["a"]["name"].as_str(), found[0]["b"]["name"].as_str()), (1, Some("base_plate"), Some("limit_switch")), "{colliding}");
    assert!(link_of(&colliding).contains("highlight=base_plate,limit_switch"), "{colliding}");
    assert!(kit.refused("measure", json!({"scene": scene, "question": "overlap", "a": "bolt*", "b": "*"})).contains("no solid matches \"bolt*\""));
}

#[test]
fn fit_print_and_checks_answer_with_links() {
    let kit = kit();
    let root = pump_mount();
    let fit = kit.ok("fit", json!({"project": root, "fit": "pump-on-bracket"}));
    assert_eq!(fit["state"], "fits");
    assert!((fit["least"]["mm"].as_f64().unwrap() - 0.2).abs() < 1e-3, "{fit}");
    assert!(fit.get("report").is_none());
    assert!(link_of(&fit).contains("#fit/pump-on-bracket?"));
    let sides = kit.ok("fit", json!({"project": root, "a": "pump", "b": "cover"}));
    assert!(link_of(&sides).contains("#fit/pump+cover?"), "{sides}");
    let pair = kit.ok("fit", json!({"project": root, "model": "PM-0001", "a": "pump", "b": "cover"}));
    assert!((pair["least"]["mm"].as_f64().unwrap() - 1.5).abs() < 1e-3, "{pair}");
    assert!(pair["meant"].is_null());
    assert!(link_of(&pair).contains("#fit/PM-0001?") && link_of(&pair).contains("moving=pump&fixed=cover"), "{pair}");
    let link = kit.ok("link", json!({"project": root, "view": "fit", "name": "PM-0001", "moving": "pump", "fixed": "cover"}));
    assert_eq!(link_of(&link), link_of(&pair));
    assert!(kit.refused("fit", json!({"project": root, "fit": "pump-in-bore"})).contains("pump-on-bracket"));

    let print = kit.ok("print", json!({"project": root, "name": "PM-0003"}));
    assert_eq!(print["layers"], 156);
    assert_eq!(print["file"], "prints/bracket.gcode.3mf");
    assert!(link_of(&print).contains("#print/PM-0003?"));
    let assembly = kit.ok("print", json!({"project": root, "name": "PM-0001", "component": "PM-0003"}));
    assert_eq!(assembly["layers"], print["layers"]);
    assert!(link_of(&assembly).contains("#print/PM-0001?") && link_of(&assembly).contains("component=PM-0003"));
    let picked = kit.ok("link", json!({"project": root, "view": "print", "name": "PM-0001", "solid": "bracket"}));
    assert!(link_of(&picked).contains("component=PM-0003&solid=bracket"));
    assert!(kit.refused("print", json!({"project": root, "name": "PM-0002"})).contains("no sliced file"));

    let listed = kit.ok("checks", json!({"project": root}));
    assert!(listed["checks"].as_array().unwrap().iter().all(|c| c["state"] == "pass" || c["state"] == "measuring"), "the background's states, at once: {listed}");
    let checks = kit.ok("checks", json!({"project": root, "measure": true}));
    let list = checks["checks"].as_array().unwrap();
    assert!(list.iter().all(|c| c["state"] == "pass"), "measured now: {checks}");
    assert!(checks.get("note").is_none());
    assert!(list.iter().all(|c| c["link"].as_str().is_some_and(|l| l.contains("#check/") || l.contains("#fit/"))), "{checks}");
    assert!(list.iter().any(|c| c["id"] == "fit:pump-on-bracket"), "{checks}");
    assert!(link_of(&checks).contains("#check?"));
    let one = kit.ok("checks", json!({"project": root, "id": "catalog"}));
    assert_eq!(one["checks"].as_array().unwrap().len(), 1);
    assert_eq!(one["checks"][0]["state"], "pass");

    let failing = kit.ok("checks", json!({"project": bracket(), "measure": true}));
    let failed: Vec<&Value> = failing["checks"].as_array().unwrap().iter().filter(|c| c["state"] == "fail").collect();
    assert!(!failed.is_empty() && failed.iter().all(|c| !c["evidence"].is_null()), "{failing}");
}

#[test]
fn pick_reads_every_fixture_and_refuses_by_line() {
    let kit = kit();
    let scene = repo().join("examples/bracket/bracket.mesh");
    let cases: Vec<Value> = serde_json::from_str(bomcad_pick::FIXTURE).unwrap();
    for case in &cases {
        let text = case["text"].as_str().unwrap();
        let result = kit.call("pick", json!({"scene": scene, "text": text}));
        if result["isError"] == true {
            let why = result["content"][0]["text"].as_str().unwrap();
            assert!(why.contains("solid:"), "{}: {why}", case["name"]);
            continue;
        }
        let read = &result["structuredContent"];
        let lines = text.lines().filter(|l| !["file:", "solid:", "view:", "sources:"].iter().any(|p| l.starts_with(p))).count();
        assert_eq!(read["picks"].as_array().unwrap().len(), lines, "{}: {read}", case["name"]);
        assert!(link_of(read).contains("pick="), "{read}");
    }
    let refused: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(repo().join("crates/pick/fixtures/refused.json")).unwrap()).unwrap();
    for case in &refused {
        let why = kit.refused("pick", json!({"scene": scene, "text": case["text"]}));
        assert!(why.contains(&format!("line {}", case["line"])), "{}: {why}", case["name"]);
    }

    let root = pump_mount();
    let read = kit.ok("pick", json!({"project": root, "text": "file: cad/pump-mount.mesh\nface: x=70.000 y=20.000 z=5.000"}));
    assert_eq!(read["model"], "cad/pump-mount.mesh");
    assert_eq!(read["picks"][0]["drawn"]["probes"][0]["on"]["solid"], "base", "{read}");
    assert!(link_of(&read).contains("#3d/cad/pump-mount.mesh?") && link_of(&read).contains("pick=face"), "{read}");
    assert_relative(&read, &root);
    let elsewhere = kit.refused("pick", json!({"project": root, "text": "file: models/bracket.step\nclick: x=1.000 y=2.000 z=3.000"}));
    assert!(elsewhere.contains("models/bracket.step") && elsewhere.contains("model"), "{elsewhere}");
}

#[test]
fn reference_holds_each_format() {
    let kit = kit();
    let text = |topic: &str| kit.call("reference", json!({"topic": topic}))["content"][0]["text"].as_str().unwrap().to_owned();
    assert!(text("project").contains("## `bomcad.toml`"));
    let rules = text("rules");
    assert!(rules.starts_with("## The rules file") && rules.contains("```toml") && rules.contains("\n## check\n"), "{rules}");
    let costs = text("costs");
    assert!(costs.starts_with("## Costs, labor and stock"), "{costs}");
    for key in ["[costs]", "labor_rate", "\"buy\"", "\"labor_minutes\"", "\"on_hand\"", "cost_root", "A ledger kept as Markdown tables"] {
        assert!(costs.contains(key), "{key}");
    }
    assert!(!costs.contains("## Names"));
    assert!(text("links").contains("# Links, version 1"));
    assert!(text("picks").contains("# Pick grammar"));
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

#[test]
fn a_worktree_is_answered_from_its_own_files_as_they_change() {
    let kit = kit();
    let worktree = scratch("worktree");
    copy(&repo().join("examples/pump-mount"), &worktree);
    let root = worktree.display().to_string();
    let before = kit.ok("part", json!({"project": root, "name": "PM-0003"}));
    assert_eq!(before["title"], "Bracket");
    let catalog = std::fs::read_to_string(worktree.join("parts.json")).unwrap().replace("\"name\": \"Bracket\"", "\"name\": \"Bracket, thicker\"");
    std::fs::write(worktree.join("parts.json"), catalog).unwrap();
    let after = kit.ok("part", json!({"project": root, "name": "PM-0003"}));
    assert_eq!(after["title"], "Bracket, thicker");
    assert!(after["links"]["3d"].as_str().unwrap().contains(&format!("in={root}")), "{after}");
    let _ = std::fs::remove_dir_all(&worktree);
}

/// The app's rule: only the folders the person opened.
struct Opened(PathBuf);

impl Folders for Opened {
    fn check(&self, path: &Path) -> Result<(), String> {
        if path.starts_with(&self.0) { Ok(()) } else { Err(format!("Ask the person to open {} in bomcad once, then call again.", path.display())) }
    }
}

#[test]
fn a_folder_the_person_has_not_opened_is_refused_with_what_to_ask() {
    let kit = kit_with(Arc::new(Opened(repo().join("examples/bracket"))));
    assert_eq!(kit.ok("project", json!({"project": bracket()}))["scene"], "bracket.mesh");
    let refused = kit.refused("project", json!({"project": pump_mount()}));
    assert!(refused.contains("bomcad cannot read") && refused.contains("open") && refused.contains("pump-mount"), "{refused}");
    let scene = kit.refused("measure", json!({"scene": repo().join("examples/pump-mount/cad/pump-mount.mesh"), "question": "info"}));
    assert!(scene.contains("bomcad cannot read"), "{scene}");
}

#[test]
fn compare_says_what_changed_and_draws_the_difference() {
    let kit = kit();
    let worktree = scratch("compare");
    copy(&repo().join("examples/pump-mount"), &worktree);
    let root = worktree.display().to_string();
    kit.ok("measure", json!({"project": root, "question": "info", "model": "PM-0003"}));
    let model = worktree.join("cad/bracket.stl");
    let mut stl = std::fs::read(&model).unwrap();
    let kept = (0..200).any(|_| {
        let missing = kit.refused("compare", json!({"project": root, "name": "PM-0003"}));
        assert!(missing.contains("no earlier version of cad/bracket.stl is kept"), "{missing}");
        let noted = std::fs::read_dir(kit.cache.join("history")).is_ok_and(|d| d.flatten().any(|f| f.path().join("index.json").is_file()));
        if !noted {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        noted
    });
    assert!(kept, "the engine keeps the version it measured");
    // Every vertex of the bracket moves 3 mm up: the same shape, moved.
    let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    for t in 0..count {
        for v in 0..3 {
            let at = 84 + t * 50 + 12 + v * 12 + 8;
            let z = f32::from_le_bytes(stl[at..at + 4].try_into().unwrap()) + 3.0;
            stl[at..at + 4].copy_from_slice(&z.to_le_bytes());
        }
    }
    std::fs::write(&model, stl).unwrap();
    let answer = kit.ok("compare", json!({"project": root, "name": "PM-0003"}));
    assert_eq!((answer["summary"]["changed"].as_u64(), answer["summary"]["moved"].as_u64()), (Some(0), Some(1)), "{answer}");
    assert!(answer["words"].as_str().unwrap().starts_with("Against "), "{answer}");
    assert_eq!(answer["summary"]["solids"][0]["moved_by"], json!([0.0, 0.0, 3.0]), "{answer}");
    assert!(answer["summary"]["words"].as_str().unwrap().contains("bracket moved 3 mm without changing shape"), "{answer}");
    assert!(link_of(&answer).contains("3d/PM-0003?") && link_of(&answer).contains("compare=difference&was="), "{answer}");
    assert_relative(&answer, &root);
    let drawn = kit.call("compare", json!({"project": root, "name": "PM-0003", "picture": true}));
    assert_eq!(drawn["content"][0]["type"], "image", "{drawn}");
    let caption = drawn["content"][1]["text"].as_str().unwrap();
    assert!(caption.contains("compare=difference"), "{caption}");
    let wipe = kit.call("picture", json!({"project": root, "view": "3d", "name": "PM-0003", "compare": "wipe", "width": 320, "height": 240}));
    assert_eq!(wipe["content"][0]["type"], "image", "{wipe}");
    let _ = std::fs::remove_dir_all(&worktree);
}

#[test]
fn mcp_app_viewer_resources_and_tools_work() {
    let kit = kit();
    let root = pump_mount();

    // Resources list & read both panel and file-viewer surfaces.
    let res_list = kit.rpc("resources/list", json!({}))["result"]["resources"].clone();
    let uris: Vec<&str> = res_list.as_array().unwrap().iter().map(|r| r["uri"].as_str().unwrap()).collect();
    assert_eq!(uris, ["ui://bomcad/viewer.html", "ui://bomcad/file-viewer.html"]);

    let panel_html = kit.rpc("resources/read", json!({"uri": "ui://bomcad/viewer.html"}))["result"]["contents"][0].clone();
    assert_eq!(panel_html["mimeType"], "text/html;profile=mcp-app");
    let panel_text = panel_html["text"].as_str().unwrap();
    assert!(panel_text.contains("<bomcad-viewer") && panel_text.contains("data-surface=\"panel\""), "panel html missing viewer");
    assert!(panel_text.len() < 10 * 1024 * 1024, "panel html exceeds 10 MiB cap");

    let file_html = kit.rpc("resources/read", json!({"uri": "ui://bomcad/file-viewer.html"}))["result"]["contents"][0].clone();
    assert!(file_html["text"].as_str().unwrap().contains("data-surface=\"file\""), "file html missing file surface");

    // Tool metadata advertises Antigravity and Codex entrypoints.
    let listed = kit.rpc("tools/list", json!({}))["result"]["tools"].clone();
    let by_name = |name: &str| listed.as_array().unwrap().iter().find(|t| t["name"] == name).unwrap().clone();
    let view_meta = &by_name("view_3d")["_meta"];
    assert_eq!(view_meta["ui"]["resourceUri"], "ui://bomcad/viewer.html");
    assert_eq!(view_meta["com.google.antigravity/ui"]["entrypoints"][0]["type"], "aux_pane");
    assert_eq!(view_meta["openai/ui"]["entrypoints"][0]["type"], "thread");

    let file_meta = &by_name("open_model_file")["_meta"];
    assert_eq!(file_meta["ui"]["resourceUri"], "ui://bomcad/file-viewer.html");
    assert_eq!(file_meta["com.google.antigravity/ui"]["entrypoints"][0]["extensions"], json!([".mesh", ".glb", ".stl"]));
    assert_eq!(file_meta["openai/ui"]["entrypoints"][0]["extensions"], json!([".mesh", ".glb", ".stl"]));

    assert_eq!(by_name("viewer_bytes")["_meta"]["ui"]["visibility"], json!(["app"]));

    // Empty launch `{}` for manual side-panel open.
    let empty = kit.ok("view_3d", json!({}));
    assert_eq!(empty["empty"], true);

    // Project model launch + app-only geometry fetch.
    let shown = kit.ok("view_3d", json!({"project": root, "model": "PM-0001", "highlight": ["pump"]}));
    assert_eq!(shown["file"], "cad/pump-mount.mesh");
    assert!(link_of(&shown).contains("#3d/PM-0001?"));
    assert_eq!(shown["options"]["highlight"], json!(["pump"]));

    let payload = kit.ok("viewer_bytes", shown["fetch"].clone());
    assert_eq!(payload["file"], "cad/pump-mount.mesh");
    let expected = std::fs::read(repo().join("examples/pump-mount/cad/pump-mount.mesh")).unwrap();
    assert_eq!(base64(payload["blob"].as_str().unwrap()), expected);

    // 3MF converts to flat `.mesh` v3 on the fly for the inline viewer.
    let threemf = kit.ok("viewer_bytes", json!({"scene": repo().join("examples/bracket/bracket.3mf")}));
    assert_eq!(threemf["format"], "mesh");
    assert!(threemf["bytes"].as_u64().unwrap() > 100);

    // Custom file viewer echoes opaque host file handle.
    let opened = kit.ok("open_model_file", json!({"file": {"name": "bracket.stl", "resourceUri": "antigravity-file://123/bracket.stl"}}));
    assert_eq!(opened["file"]["name"], "bracket.stl");
}

#[test]
fn erp_mcp_operator_tools_run_live_engines_end_to_end() {
    use bomcad_erp_core::{
        Actor, BusinessCalendar, CompanyCode, CompanyProfile, Currency, CustomerId, ErpOrigin,
        Money, PartId, PlantId, PlantProfile, Qty, Revision, SerialNo, SqliteWalServerStore,
        StorageLocation, Unit,
    };
    use bomcad_field::{
        AsBuiltComponent, AssetStatus, InstalledAsset, Interchangeability, SiteLocation,
        SupersessionMap, SupersessionRule,
    };
    use bomcad_ledger::{
        InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
        ValuationMethod,
    };
    use bomcad_mrp::{
        BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
    };
    use bomcad_sales::TransferLane;
    use bomcad_server::ErpStateSnapshot;
    use chrono::NaiveDate;
    use rust_decimal::Decimal;
    use std::collections::BTreeMap;

    let kit = kit();
    let d = |y: i32, m: u32, day: u32| NaiveDate::from_ymd_opt(y, m, day).unwrap();

    // 1. `erp_configure`: live valid quote & live 3D clash-blocked quote via real bomcad-fit!
    let verified = kit.ok(
        "erp_configure",
        json!({
            "family_id": "VT-MCR",
            "selections": {
                "drum_diameter_mm": 600,
                "motor_frame": "IEC132",
                "bracket_profile": "Standard",
                "travel_length_m": 100,
                "voltage": "400V",
                "slip_ring_poles": 8,
                "atex_zone": "Zone1"
            }
        }),
    );
    assert_eq!(verified["status"], "verified");
    assert_eq!(verified["selling_price"]["amount"], "12366.40");
    assert_eq!(verified["fit_results"].as_array().unwrap().len(), 6);

    let blocked = kit.ok(
        "erp_configure",
        json!({
            "family_id": "VT-MCR",
            "selections": {
                "drum_diameter_mm": 400,
                "motor_frame": "IEC132",
                "bracket_profile": "Compact",
                "travel_length_m": 50,
                "voltage": "400V",
                "slip_ring_poles": 8,
                "atex_zone": "None"
            }
        }),
    );
    assert_eq!(blocked["status"], "blocked_by_geometry");
    assert!(!blocked["geometry_violations"].as_array().unwrap().is_empty());

    // 2. Build a real Enterprise Workspace in a tempdir for overview, what-if, ATP, and pick-spare
    let ws = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(ws.path().join("state")).unwrap();
    let store = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();
    let admin = Actor::system_admin("mcp-test");

    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer("mcp-test")
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("MX01", Currency::MXN);
    policy.register_part(PartValuationConfig::new(
        "VT-MCR-600",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG",
            "VT-MCR-600",
            Qty::new(Decimal::from(10), Unit::Ea),
            Decimal::from(4500),
            d(2026, 2, 10),
            "PO-US-1",
        ),
    )
    .unwrap();

    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("VT-MCR-600"), Decimal::from(2));
    init_stock.insert(PartId::new("VT-MTR-IEC132"), Decimal::from(2));
    let mrp_input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-01-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("VT-MCR-600"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: Decimal::from(1),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(4500),
            },
            MrpPart {
                part_id: PartId::new("VT-MTR-IEC132"),
                plant: PlantId::new("US-01"),
                lead_days: 10,
                safety_stock: Decimal::from(2),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(950),
            },
        ],
        bom_edges: vec![BomEdge::new("VT-MCR-600", "VT-MTR-IEC132", Decimal::ONE)],
        initial_stock: init_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-1".into(),
            part_id: PartId::new("VT-MCR-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 25),
            qty: Decimal::from(3),
        }],
    };

    let mut supersessions = SupersessionMap::new();
    supersessions
        .add_rule(SupersessionRule::new(
            "VT-SEAL-V1",
            "VT-SEAL-V2",
            d(2020, 1, 1),
            Interchangeability::AdapterKitRequired(PartId::new("VT-KIT-01")),
            "ECO-2020-05",
            "Adapter kit needed",
        ))
        .unwrap();
    let mut spare_prices = BTreeMap::new();
    spare_prices.insert("VT-SEAL-V2".into(), Money::new(Decimal::from(310), Currency::USD));
    spare_prices.insert("VT-KIT-01".into(), Money::new(Decimal::from(75), Currency::USD));

    let snapshot = ErpStateSnapshot {
        schema_version: 1,
        workspace_name: "MCP ERP Test".into(),
        fiscal_year: 2026,
        companies: vec![
            CompanyProfile {
                code: CompanyCode::new("US01"),
                legal_name: "VoltTrack US".into(),
                country_iso2: "US".into(),
                functional_currency: Currency::USD,
                tax_id: "47-1234567".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::Native,
            },
            CompanyProfile {
                code: CompanyCode::new("MX01"),
                legal_name: "VoltTrack MX".into(),
                country_iso2: "MX".into(),
                functional_currency: Currency::MXN,
                tax_id: "VTM200101AB1".into(),
                fiscal_year_start_month: 1,
                erp_origin: ErpOrigin::SapBusinessOne,
            },
        ],
        plants: vec![
            PlantProfile {
                id: PlantId::new("US-01"),
                company: CompanyCode::new("US01"),
                name: "Omaha".into(),
                city: "Omaha".into(),
                country_iso2: "US".into(),
                calendar_id: "US-01-STD".into(),
                default_storage_location: StorageLocation::new("FG"),
            },
            PlantProfile {
                id: PlantId::new("MX-01"),
                company: CompanyCode::new("MX01"),
                name: "Monterrey".into(),
                city: "Monterrey".into(),
                country_iso2: "MX".into(),
                calendar_id: "MX-01-STD".into(),
                default_storage_location: StorageLocation::new("FG"),
            },
        ],
        mrp_input: Some(mrp_input),
        transfer_lanes: vec![TransferLane {
            from_plant: PlantId::new("US-01"),
            from_company: CompanyCode::new("US01"),
            to_plant: PlantId::new("MX-01"),
            to_company: CompanyCode::new("MX01"),
            transit_working_days: 3,
            customs_days: 1,
            transfer_cost_per_unit: Decimal::from(140),
            currency: Currency::USD,
            priority: 1,
        }],
        field_assets: vec![InstalledAsset {
            asset_id: "A-1".into(),
            serial_no: SerialNo::new("SN-MCP-01"),
            part_id: PartId::new("VT-MCR-600"),
            revision: Revision::new("A"),
            description: "Reel".into(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            customer_id: CustomerId::new("C-1"),
            sales_order_id: None,
            wbs_id: None,
            site_location: SiteLocation {
                site_name: "Site".into(),
                street: "1 St".into(),
                city: "Omaha".into(),
                state: "NE".into(),
                country_iso2: "US".into(),
                postal_code: "68102".into(),
                coordinates: None,
                operating_environment: None,
            },
            ship_date: d(2016, 1, 1),
            warranty_end: d(2018, 1, 1),
            status: AssetStatus::InService,
            git_commit: "deadbeef".into(),
            assembly_3d_path: "cad/reel.mesh".into(),
            as_built_bom: vec![AsBuiltComponent::new(
                "reel/seal_01",
                vec!["seal_01".into()],
                "VT-SEAL-V1",
                "A",
                "Seal V1",
                Qty::new(Decimal::ONE, Unit::Ea),
            )],
            certificates: vec![],
            service_history: vec![],
        }],
        supersessions,
        spare_prices,
        ..ErpStateSnapshot::default()
    };
    std::fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snapshot).unwrap(),
    )
    .unwrap();
    let ws_str = ws.path().display().to_string();

    // 3. `erp_overview`
    let ov = kit.ok("erp_overview", json!({ "workspace": ws_str }));
    assert_eq!(ov["workspace_name"], "MCP ERP Test");
    assert_eq!(ov["all_stock_reconciled"], true);
    assert!(ov["total_events"].as_u64().unwrap() >= 2);

    // 4. `erp_what_if` (exceeds live StockLedger 10 on-hand minus SO-1's 3 and safety stock 1)
    let wif = kit.ok(
        "erp_what_if",
        json!({
            "workspace": ws_str,
            "scenario_name": "MCP Rush",
            "rush_part_id": "VT-MCR-600",
            "rush_qty": 8,
            "rush_due_date": "2026-06-12",
            "lead_time_delta_days": 10
        }),
    );
    let delta: Decimal = wif["diff"]["delta_spend"].as_str().unwrap().parse().unwrap();
    assert!(delta > Decimal::ZERO, "expected positive spend delta: {wif}");

    // 5. `erp_atp`
    let atp = kit.ok(
        "erp_atp",
        json!({
            "workspace": ws_str,
            "requesting_plant": "MX-01",
            "part_id": "VT-MCR-600",
            "quantity": 4,
            "requested_date": "2026-06-15"
        }),
    );
    assert_eq!(atp["fulfillment_path"], "intercompany_sto");
    assert_eq!(atp["source_plant"], "US-01");
    assert_eq!(atp["shortage_qty"], "0");

    // 6. `erp_pick_spare`
    let spare = kit.ok(
        "erp_pick_spare",
        json!({
            "workspace": ws_str,
            "serial_no": "SN-MCP-01",
            "picked_solid": "seal_01@face:1",
            "as_of": "2026-06-15"
        }),
    );
    assert_eq!(spare["as_built_part"], "VT-SEAL-V1");
    assert_eq!(spare["resolved_part"], "VT-SEAL-V2");
    assert_eq!(spare["required_adapter_kits"][0]["resolved_kit_part"], "VT-KIT-01");

    // 7. `erp_reconcile_hsm` when `BOMCAD_HSM_ROOT` is set
    if let Ok(hsm_env) = std::env::var("BOMCAD_HSM_ROOT") {
        let hsm_path = Path::new(&hsm_env);
        if hsm_path.join("hardware/ledger/materials.json").is_file() {
            let hsm = kit.ok("erp_reconcile_hsm", json!({ "path": hsm_path.display().to_string() }));
            assert_eq!(hsm["is_clean"], true);
            assert_eq!(hsm["purchase_spend_delta"]["amount"], "0.00");
            assert!(hsm["parts_total"].as_u64().unwrap() > 100);
        }
    }
}

#[test]
fn erp_copilot_mcp_tools_shortage_invoice_sap_and_approval_queue() {
    use bomcad_copilots::{
        ApprovalQueue, CopilotKind, ProposalAction, ProposalRequest, ProposalSeverity,
    };
    use bomcad_erp_core::{
        Actor, BusinessCalendar, CompanyCode, CompanyProfile, Currency, ErpOrigin, EventFilter,
        EventStore, InvoiceKind, Money, PartId, PartyTaxInfo, PlantId, PlantProfile, Role,
        SqliteWalServerStore, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit, VendorId,
    };
    use bomcad_mrp::{
        BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
    };
    use bomcad_procure::{GoodsReceipt, GoodsReceiptLine, PoLine, PoStatus, PurchaseOrder, Vendor};
    use bomcad_server::ErpStateSnapshot;
    use bomcad_wire::{Edi810, X12EnvelopeConfig};
    use chrono::{NaiveDate, NaiveTime, Utc};
    use rust_decimal::Decimal;
    use std::collections::BTreeMap;

    let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
    let kit = kit();
    let ws = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(ws.path().join("state")).unwrap();
    std::fs::create_dir_all(ws.path().join("sap/s4")).unwrap();

    let store = SqliteWalServerStore::open(ws.path().join("server.sqlite")).unwrap();

    // Seed one persisted PendingApproval proposal in the live EventStore for `erp_approval_queue`
    let agent = Actor {
        id: "seed-agent".into(),
        display_name: "Seed Copilot".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    let mut seed_queue = ApprovalQueue::new();
    seed_queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-MCP-SEED-001".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Expedite IEC132 Motor PO".into(),
                summary: "Seeded pending proposal".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer],
                evidence: json!({"shortage_qty": "4"}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-EXP-MCP-01".into(),
                    vendor_id: VendorId::new("V-NORD"),
                    part_id: PartId::new("VT-MTR-IEC132"),
                    description: "IEC132 Gearmotor".into(),
                    quantity: Decimal::from(4),
                    unit: Unit::Ea,
                    unit_price: Decimal::from(950),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 6, 10),
                    lead_days: 2,
                    expedite: true,
                },
            },
        )
        .unwrap();
    let events_before = store.query(&EventFilter::default()).unwrap().len();

    // Seed dirty S/4 MARA.csv (invalid UoM "PCSX") for `erp_copilot_sap_repair`
    std::fs::write(
        ws.path().join("sap/s4/MARA.csv"),
        "MATNR,MTART,MEINS,MAKTX,BRGEW,GEWEI\nVT-BOLT-M10,ROH,PCSX,M10 Stainless Bolt,0.05,KG\n",
    )
    .unwrap();
    std::fs::write(
        ws.path().join("sap/s4/MARC.csv"),
        "MATNR,WERKS,DISMM,PLIFZ,EISBE,BESKZ,SOBSL\nVT-BOLT-M10,US-01,PD,5,10,F,\n",
    )
    .unwrap();

    // Seed MRP input with shortage + received PO for 3-way match
    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("VT-MCR-600"), Decimal::ZERO);
    init_stock.insert(PartId::new("VT-MTR-IEC132"), Decimal::ZERO);
    let mrp_input = MrpInput {
        planning_date: d(2026, 6, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-01-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("VT-MCR-600"),
                plant: PlantId::new("US-01"),
                lead_days: 5,
                safety_stock: Decimal::from(1),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: Decimal::from(4500),
            },
            MrpPart {
                part_id: PartId::new("VT-MTR-IEC132"),
                plant: PlantId::new("US-01"),
                lead_days: 15,
                safety_stock: Decimal::from(2),
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::from(950),
            },
        ],
        bom_edges: vec![BomEdge::new("VT-MCR-600", "VT-MTR-IEC132", Decimal::ONE)],
        initial_stock: init_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-SHORT-1".into(),
            part_id: PartId::new("VT-MCR-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 6, 5),
            qty: Decimal::from(4),
        }],
    };

    let now = Utc::now();
    let po = PurchaseOrder {
        id: "PO-MCP-MATCH-01".into(),
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("V-NORD"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        status: PoStatus::Received,
        rfq_id: None,
        created_by: "buyer".into(),
        approved_by: Some("admin".into()),
        created_at: now,
        approved_at: Some(now),
        lines: vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MTR-IEC132"),
            description: "IEC132 Flameproof Gearmotor".into(),
            ordered_qty: Decimal::from(4),
            received_qty: Decimal::from(4),
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: Decimal::from(950),
            weight_kg_per_unit: Some(Decimal::from(50)),
            wbs_id: None,
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        receipts: vec![GoodsReceipt {
            gr_id: "GR-MCP-01".into(),
            po_id: "PO-MCP-MATCH-01".into(),
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            vendor_id: VendorId::new("V-NORD"),
            receipt_date: d(2026, 6, 2),
            currency: Currency::USD,
            delivery_note: Some("DN-MCP-01".into()),
            journal_entry_id: "JE-GR-MCP-01".into(),
            received_by: "warehouse".into(),
            lines: vec![GoodsReceiptLine {
                po_line_no: 1,
                part_id: PartId::new("VT-MTR-IEC132"),
                quantity_received: Decimal::from(4),
                unit: Unit::Ea,
                unit_price: Decimal::from(950),
                extended_value: Money::new(Decimal::from(3800), Currency::USD),
                lot_id: None,
                wbs_id: None,
                storage_location: Some("RAW1".into()),
            }],
        }],
        cancel_reason: None,
    };

    let snapshot = ErpStateSnapshot {
        schema_version: 1,
        workspace_name: "MCP Copilot Test".into(),
        fiscal_year: 2026,
        companies: vec![CompanyProfile {
            code: CompanyCode::new("US01"),
            legal_name: "VoltTrack US Inc.".into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: "47-4829104".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::Native,
        }],
        plants: vec![PlantProfile {
            id: PlantId::new("US-01"),
            company: CompanyCode::new("US01"),
            name: "Omaha".into(),
            city: "Omaha".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01-STD".into(),
            default_storage_location: StorageLocation::new("RAW1"),
        }],
        vendors: vec![Vendor {
            id: VendorId::new("V-NORD"),
            name: "NordDrive Industrial".into(),
            country: "US".into(),
            tax_id: Some("42-1111111".into()),
            default_currency: Currency::USD,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: None,
            notes: None,
        }],
        purchase_orders: vec![po],
        mrp_input: Some(mrp_input),
        ..ErpStateSnapshot::default()
    };
    std::fs::write(
        ws.path().join("state/erp_state.json"),
        serde_json::to_string_pretty(&snapshot).unwrap(),
    )
    .unwrap();
    let ws_str = ws.path().display().to_string();

    // 1. `erp_copilot_shortage` — returns 3D-verified + rejected clashing substitute + proposals
    let shortage = kit.ok("erp_copilot_shortage", json!({ "workspace": ws_str }));
    assert!(shortage["shortages_analyzed"].as_u64().unwrap() >= 1);
    assert!(
        !shortage["verified_substitutes"].as_array().unwrap().is_empty(),
        "expected real 3D verified substitute: {shortage}"
    );
    assert!(
        !shortage["rejected_substitutes"].as_array().unwrap().is_empty(),
        "expected real 3D clashing substitute rejected: {shortage}"
    );
    assert!(!shortage["proposals"].as_array().unwrap().is_empty());

    // 2. `erp_copilot_invoice_match` — validates & 3-way-matches a real ANSI X12 810 invoice
    let tax_inv = TaxInvoice {
        invoice_id: "INV-X12-MCP-001".into(),
        company: CompanyCode::new("US01"),
        series: "US".into(),
        folio: "001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 6, 3)
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 7, 3),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "NordDrive Industrial".into(),
            tax_id: "42-1111111".into(),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "1 Motor Way".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "VoltTrack US Inc.".into(),
            tax_id: "47-4829104".into(),
            country_iso2: "US".into(),
            postal_code: "68102".into(),
            state: "NE".into(),
            city: "Omaha".into(),
            street: "1450 Industrial Pkwy".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "ACH".into(),
        payment_form: "ACH".into(),
        buyer_reference: Some("PO-MCP-MATCH-01".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MTR-IEC132"),
            description: "IEC132 Flameproof Gearmotor".into(),
            quantity: Decimal::from(4),
            unit: Unit::Ea,
            unit_price: Decimal::from(950),
            line_total: Decimal::from(3800),
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::from(3800),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::from(3800),
        reference_po: Some("PO-MCP-MATCH-01".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let raw_x12 = Edi810::from_tax_invoice(&tax_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();
    let inv_match = kit.ok(
        "erp_copilot_invoice_match",
        json!({
            "workspace": ws_str,
            "format": "x12_810",
            "payload": raw_x12,
            "po_id_hint": "PO-MCP-MATCH-01"
        }),
    );
    assert_eq!(inv_match["validation"]["valid"], true);
    assert_eq!(inv_match["approved_for_posting_proposal"], true);
    assert_eq!(inv_match["proposal"]["status"], "pending_approval");

    // 3. `erp_copilot_sap_repair` — synthesizes UoM repair proposal from dirty S/4 MARA.csv
    let sap_rep = kit.ok("erp_copilot_sap_repair", json!({ "workspace": ws_str }));
    assert!(
        sap_rep["actionable_proposals_enqueued"].as_u64().unwrap() >= 1,
        "expected SAP UoM repair proposal: {sap_rep}"
    );
    assert_eq!(
        sap_rep["proposals"][0]["action_payload"]["action"],
        "fix_sap_uom"
    );

    // 4. `erp_approval_queue` — inspects persisted workspace proposals AND confirms read-only tools did NOT mutate store!
    let queue = kit.ok(
        "erp_approval_queue",
        json!({ "workspace": ws_str, "status": "pending_approval" }),
    );
    assert_eq!(queue["summary"]["pending_approval"], 1);
    assert_eq!(queue["proposals"][0]["id"], "PROP-MCP-SEED-001");
    let events_after = store.query(&EventFilter::default()).unwrap().len();
    assert_eq!(
        events_before, events_after,
        "MCP copilot tools must remain strictly read-only on the workspace EventStore"
    );
}

/// Helper seeding a realistic Books vault at `vault_dir` using the live `bomcad_books::dispatch_json`
/// engine (opening cash, bank statement + payee rule, PO + 6-dp bar stock receipt, vendor bill,
/// customer invoice + Qty-Break estimate, dimension-tagged journal, 1099 ACH vs excluded card
/// payments, and recurring service route + visit).
fn seed_rich_books_vault(vault_dir: &Path, company_code: &str) {
    let vp = vault_dir.display().to_string();
    let call_books = |op: &str, mut params: Value| -> Value {
        params["vault_path"] = json!(vp);
        bomcad_books::dispatch_json(op, params)
            .unwrap_or_else(|e| panic!("books seed {op} failed: {e}"))
    };

    call_books(
        "books.vault.create",
        json!({
            "company_code": company_code,
            "legal_name": "Prairie CNC & Service LLC",
            "currency": "USD",
            "fiscal_year_start_month": 1,
            "country_iso2": "US"
        }),
    );

    // 1. Opening checking cash ($25,000 balanced against Opening Equity 3000)
    call_books(
        "books.opening.record",
        json!({
            "entry_id": "OPEN-2026-01",
            "date": "2026-01-01",
            "memo": "Opening balance",
            "confirmed": true,
            "lines": [
                { "account": "1100", "amount": "25000.00" },
                { "account": "3000", "amount": "25000.00" }
            ]
        }),
    );

    // 2. PO + Goods Receipt for 6061 aluminum bar stock (144 in @ $1.333333/in = $192.00)
    call_books(
        "books.po.create",
        json!({
            "po_id": "PO-BAR-01",
            "date": "2026-04-02",
            "vendor_id": "V-METALS",
            "vendor_name": "Midwest Metals",
            "part_id": "6061-BAR-12FT",
            "description": "6061-T6 Round Bar 12ft",
            "quantity": "144",
            "unit_price": "1.333333",
            "unit": "in",
            "confirmed": true
        }),
    );
    call_books(
        "books.po.receive",
        json!({
            "receipt_id": "GR-BAR-01",
            "po_id": "PO-BAR-01",
            "date": "2026-04-05",
            "quantity": "144",
            "lot_id": "LOT-BAR-REM-01",
            "confirmed": true
        }),
    );

    // 3. Multi-line vendor bill (open AP)
    call_books(
        "books.bills.record",
        json!({
            "bill_id": "BILL-TOOLS-101",
            "date": "2026-04-10",
            "due_date": "2026-05-10",
            "vendor_id": "V-CARBIDE",
            "vendor_name": "Carbide Supply Co",
            "description": "End mills and coolant",
            "confirmed": true,
            "lines": [
                { "account": "6320", "description": "Carbide end mills", "amount": "320.00" },
                { "account": "6330", "description": "Freight", "amount": "30.00" }
            ]
        }),
    );

    // 4. Customer estimate (Qty Breaks) + Customer Invoice (open AR)
    call_books(
        "books.estimates.create",
        json!({
            "estimate_id": "EST-CNC-01",
            "date": "2026-04-12",
            "valid_until": "2026-05-12",
            "customer_id": "CUST-AERO",
            "customer_name": "Aero Dynamics",
            "mode": "qty_breaks",
            "confirmed": true,
            "lines": [
                { "description": "Bracket Qty 10", "quantity": "10", "unit_price": "45.00" },
                { "description": "Bracket Qty 100", "quantity": "100", "unit_price": "28.00" }
            ]
        }),
    );
    call_books(
        "books.invoices.create",
        json!({
            "invoice_id": "INV-2026-01",
            "date": "2026-04-14",
            "due_date": "2026-05-14",
            "customer_id": "CUST-AERO",
            "customer_name": "Aero Dynamics",
            "confirmed": true,
            "lines": [
                { "description": "Machined bracket lot", "quantity": "10", "unit_price": "150.00" }
            ]
        }),
    );

    // 5. Dimension-tagged manual journals (Enterprise: Corn-2026 & Property: Oakridge HOA)
    call_books(
        "books.journal.post",
        json!({
            "entry_id": "JE-CORN-REV",
            "date": "2026-04-15",
            "reference": "GRAIN-01",
            "memo": "Corn cash sale",
            "confirmed": true,
            "lines": [
                { "account": "1100", "debit": "4500.00", "memo": "Cash received" },
                { "account": "4000", "credit": "4500.00", "memo": "Corn revenue", "dimensions": { "enterprise": "Corn-2026" } }
            ]
        }),
    );
    call_books(
        "books.journal.post",
        json!({
            "entry_id": "JE-CORN-EXP",
            "date": "2026-04-16",
            "reference": "SEED-01",
            "memo": "Corn diesel expense",
            "confirmed": true,
            "lines": [
                { "account": "6400", "debit": "1200.00", "memo": "Field fuel", "dimensions": { "enterprise": "Corn-2026" } },
                { "account": "1100", "credit": "1200.00", "memo": "Fuel paid" }
            ]
        }),
    );

    // 6. Bank statement import + payee rule for unmatched line suggestions
    call_books(
        "books.statements.rules.upsert",
        json!({
            "rule_id": "RULE-GRAINGER",
            "pattern": "GRAINGER",
            "match_kind": "contains",
            "target_account": "6320",
            "memo_template": "Shop supplies from Grainger",
            "confirmed": true
        }),
    );
    call_books(
        "books.statements.import",
        json!({
            "account_code": "1100",
            "format": "json_lines",
            "source_label": "checking-apr.csv",
            "confirmed": true,
            "lines": [
                { "date": "2026-04-18", "description": "GRAINGER SHOP SUPPLY", "amount": "-185.00", "external_id": "EXT-G-01" },
                { "date": "2026-04-19", "description": "COOP FUEL AND HARDWARE", "amount": "-100.00", "external_id": "EXT-C-02" }
            ]
        }),
    );

    // 7. 1099-NEC vendor profile + ACH payment ($900 reportable) + CreditCard payment ($750 excluded 1099-K!)
    call_books(
        "books.vendors.tax_profile.upsert",
        json!({
            "vendor_id": "V-CONTRACTOR",
            "legal_name": "Casey Welding LLC",
            "tin_or_ein": "42-1234567",
            "entity_type": "sole_prop",
            "track_1099": true,
            "form_1099_type": "nec",
            "w9_on_file": true,
            "confirmed": true
        }),
    );
    call_books(
        "books.1099.payment.record",
        json!({
            "payment_id": "PAY-1099-ACH",
            "vendor_id": "V-CONTRACTOR",
            "date": "2026-04-20",
            "amount": "900.00",
            "payment_channel": "ach",
            "expense_account": "6360",
            "memo": "Welding fabrication ACH",
            "confirmed": true
        }),
    );
    call_books(
        "books.1099.payment.record",
        json!({
            "payment_id": "PAY-1099-CARD",
            "vendor_id": "V-CONTRACTOR",
            "date": "2026-04-21",
            "amount": "750.00",
            "payment_channel": "credit_card",
            "expense_account": "6360",
            "paid_from_account": "2050",
            "memo": "Emergency weld paid by card (1099-K excluded)",
            "confirmed": true
        }),
    );

    // 8. Recurring service route + completed visit for job profitability
    call_books(
        "books.service.customers.upsert",
        json!({
            "customer_id": "CUST-HOA",
            "name": "Oakridge HOA",
            "properties": [
                { "property_id": "PROP-OAK-1", "label": "Oakridge Commons", "street": "100 Oak Rd" }
            ],
            "confirmed": true
        }),
    );
    call_books(
        "books.service.routes.upsert",
        json!({
            "route_id": "RT-OAK-WK",
            "name": "Oakridge Weekly Turf",
            "customer_id": "CUST-HOA",
            "property_id": "PROP-OAK-1",
            "cadence": "weekly",
            "day_of_week": 2,
            "start_date": "2026-04-01",
            "price": "225.00",
            "confirmed": true
        }),
    );
    call_books(
        "books.service.visits.record",
        json!({
            "visit_id": "VIS-OAK-01",
            "route_id": "RT-OAK-WK",
            "visit_date": "2026-04-22",
            "status": "completed",
            "crew_id": "CREW-1",
            "duration_minutes": 90,
            "mileage": "14.5",
            "confirmed": true
        }),
    );
}

#[test]
fn books_master_and_proposal_read_tools_work_end_to_end() {
    use bomcad_erp_core::{CompanyCode, Currency, EventEnvelope, EventStore, PlantId, VendorId};
    use bomcad_master::{
        BusinessProfile, CompanyRecord, MasterStore, VendorRecord, WorkCenterRecord,
    };
    use bomcad_platform_db::TenantDb;
    use rust_decimal::Decimal;

    let kit = kit();
    let dir = tempfile::tempdir().unwrap();

    // Layout: `<tenant_dir>/workspace.sqlite` + `<tenant_dir>/books_vaults/us01/`
    let tenant_dir = dir.path().join("tenant_acme");
    std::fs::create_dir_all(&tenant_dir).unwrap();
    let books_vault_dir = tenant_dir.join("books_vaults").join("us01");
    seed_rich_books_vault(&books_vault_dir, "US01");

    let db = TenantDb::open(tenant_dir.join("workspace.sqlite")).unwrap();
    db.set_tenant_metadata(Some("tenant_acme"), Some("cnc_job_shop"))
        .unwrap();
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::seed_coa_for_profile(tx, "US01", BusinessProfile::CncJobShop)?;
        let co: CompanyRecord = serde_json::from_value(json!({
            "company_code": "US01",
            "legal_name": "Prairie CNC & Service LLC",
            "business_profile": "cnc_job_shop",
            "base_currency": "USD"
        }))
        .unwrap();
        MasterStore::create(tx, &co)?;
        let vend: VendorRecord = serde_json::from_value(json!({
            "id": "V-METALS",
            "company": "US01",
            "code": "METALS",
            "name": "Midwest Stainless & Aluminum",
            "currency": "USD",
            "track_1099": false
        }))
        .unwrap();
        MasterStore::create(tx, &vend)?;
        let wc = WorkCenterRecord {
            id: "WC-HAAS-01".to_string(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            code: "HAAS-VF2".to_string(),
            name: "Haas VF-2 3-Axis Mill".to_string(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            labor_rate_per_hr: Decimal::from(45),
            machine_overhead_rate_per_hr: Decimal::from(65),
            alternate_wc_id: None,
            equipment_ids: vec![],
        };
        MasterStore::create(tx, &wc)?;
        let _ = VendorId::new("V-METALS");
        Ok(())
    })
    .unwrap();

    let tenant_str = tenant_dir.display().to_string();
    let vault_str = books_vault_dir.display().to_string();

    // 1. `books_summary` works via BOTH `tenant_dir` AND standalone `vault_path`!
    let sum_tenant = kit.ok(
        "books_summary",
        json!({ "tenant_dir": tenant_str, "company": "US01", "as_of": "2026-04-30" }),
    );
    assert_eq!(sum_tenant["source_mode"], "tenant_books_vault");
    assert_eq!(sum_tenant["company_profile"]["company_code"], "US01");
    assert_eq!(sum_tenant["ar_summary"]["open_invoice_count"], 1);
    assert_eq!(sum_tenant["ap_summary"]["open_bill_count"], 1);
    assert_eq!(sum_tenant["uncategorized_bank_lines_count"], 2);
    assert_eq!(sum_tenant["open_period_status"]["trial_balance_balanced"], true);
    assert!(sum_tenant["deep_link"]["web_route"].as_str().unwrap().starts_with("/books/US01/"));
    assert!(sum_tenant["deep_link"]["bomcad_uri"].as_str().unwrap().starts_with("bomcad://books/US01/"));

    let sum_standalone = kit.ok(
        "books_summary",
        json!({ "vault_path": vault_str, "as_of": "2026-04-30" }),
    );
    assert_eq!(sum_standalone["source_mode"], "standalone_books_vault");
    assert_eq!(sum_standalone["cash_balance"]["checking_balance"], sum_tenant["cash_balance"]["checking_balance"]);

    // 2. `books_statements` — real dual-basis (accrual vs cash)!
    let stmt_accrual = kit.ok(
        "books_statements",
        json!({ "tenant_dir": tenant_str, "from": "2026-04-01", "to": "2026-04-30", "basis": "accrual" }),
    );
    assert_eq!(stmt_accrual["basis"], "accrual");
    assert_eq!(
        stmt_accrual["ledger_imbalance"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap(),
        Decimal::ZERO
    );
    assert_eq!(stmt_accrual["cash_flow"]["reconciles_to_gl"], true);

    let stmt_cash = kit.ok(
        "books_statements",
        json!({ "vault_path": vault_str, "from": "2026-04-01", "to": "2026-04-30", "basis": "cash" }),
    );
    assert_eq!(stmt_cash["basis"], "cash");
    // Unpaid invoice INV-2026-01 ($1500) is in Accrual revenue ($6000) but excluded from Cash revenue ($4500)!
    assert_eq!(stmt_accrual["income_statement"]["total_revenue"], "6000.00");
    assert_eq!(stmt_cash["income_statement"]["total_revenue"], "4500.00");

    // 3. `books_dimension_pnl` — Corn-2026 enterprise P&L
    let dim = kit.ok(
        "books_dimension_pnl",
        json!({ "tenant_dir": tenant_str, "dimension_key": "enterprise", "from": "2026-04-01", "to": "2026-04-30" }),
    );
    let corn_col = dim["columns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["dimension_value"] == "Corn-2026")
        .expect("Corn-2026 dimension column");
    assert_eq!(corn_col["total_revenue"], "4500.00");
    assert_eq!(corn_col["net_income"], "3300.00");

    // 4. `books_stock` — live FIFO stock & bar-stock remnants reconciled to GL
    let stock = kit.ok("books_stock", json!({ "tenant_dir": tenant_str }));
    assert_eq!(stock["reconciles_to_gl"], true);
    assert!(stock["position_count"].as_u64().unwrap() >= 1);
    assert!(stock["bar_stock_remnants_count"].as_u64().unwrap() >= 1);
    assert_eq!(stock["bar_stock_remnants"][0]["part_id"], "6061-BAR-12FT");

    // 5. `books_invoices` — customer invoices + Qty-Break estimate (open as of Apr 30, overdue as of Jun 1)
    let invs = kit.ok(
        "books_invoices",
        json!({ "tenant_dir": tenant_str, "as_of": "2026-04-30", "status": "open" }),
    );
    assert_eq!(invs["invoice_count"], 1);
    assert_eq!(invs["invoices"][0]["invoice_id"], "INV-2026-01");
    assert_eq!(invs["estimate_count"], 1);
    assert_eq!(invs["estimates"][0]["estimate_id"], "EST-CNC-01");
    let invs_overdue = kit.ok(
        "books_invoices",
        json!({ "tenant_dir": tenant_str, "as_of": "2026-06-01", "status": "overdue", "include_estimates": false }),
    );
    assert_eq!(invs_overdue["invoice_count"], 1);
    assert_eq!(invs_overdue["invoices"][0]["status"], "overdue");

    // 6. `books_bills` — multi-line vendor bills & open AP
    let bills = kit.ok(
        "books_bills",
        json!({ "tenant_dir": tenant_str, "as_of": "2026-04-30", "status": "open" }),
    );
    assert_eq!(bills["bill_count"], 1);
    assert_eq!(bills["bills"][0]["bill_id"], "BILL-TOOLS-101");
    assert_eq!(bills["reconciles_to_gl"], true);

    // 7. `books_bank_lines` — imported lines + payee auto-categorization suggestions
    let bank = kit.ok("books_bank_lines", json!({ "tenant_dir": tenant_str, "account_code": "1100" }));
    assert_eq!(bank["line_count"], 2);
    assert_eq!(bank["unmatched_count"], 2);
    assert_eq!(bank["suggestions_count"], 1);
    assert_eq!(bank["suggestions"][0]["suggested_account"], "6320");

    // 8. `books_1099` — ACH reportable ($900), CreditCard excluded ($750)
    let f1099 = kit.ok("books_1099", json!({ "tenant_dir": tenant_str, "tax_year": 2026 }));
    let v_line = f1099["nec_vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["vendor_id"] == "V-CONTRACTOR")
        .expect("1099-NEC vendor line");
    assert_eq!(v_line["reportable_amount"], "900.00");
    assert_eq!(v_line["excluded_card_or_pse_amount"], "750.00");
    assert_eq!(v_line["reportable"], true);
    assert_eq!(f1099["total_1099_nec"], "900.00");
    assert_eq!(f1099["excluded_card_1099k_total"], "750.00");

    // 9. `books_job_profitability` — recurring route & visit profitability
    let prof = kit.ok(
        "books_job_profitability",
        json!({ "tenant_dir": tenant_str, "from": "2026-04-01", "to": "2026-04-30" }),
    );
    assert_eq!(prof["recurring_routes_count"], 1);
    assert_eq!(prof["recurring_routes"][0]["route_id"], "RT-OAK-WK");

    // 10. `master_search` — queries specific kind & all 21 kinds
    let vendors = kit.ok(
        "master_search",
        json!({ "tenant_dir": tenant_str, "kind": "vendor", "search": "stainless" }),
    );
    assert_eq!(vendors["supported_kinds_count"], 21);
    assert_eq!(vendors["total"], 1);
    assert_eq!(vendors["items"][0]["id"], "V-METALS");

    let all_master = kit.ok("master_search", json!({ "tenant_dir": tenant_str, "kind": "all" }));
    assert_eq!(all_master["total"], 3);
    assert_eq!(all_master["counts_by_kind"]["work_center"], 1);

    // 11. `proposals_list` — reads proj_proposals cleanly
    db.append(&[EventEnvelope::new(
        "US01",
        None,
        "external_agent",
        "test",
        "proposal",
        "PROP-READ-1",
        "proposal.created",
        json!({
            "id": "PROP-READ-1",
            "area": "books",
            "kind": "books.manual_journal",
            "status": "pending_approval",
            "title": "Seeded proposal",
            "verification_passed": true
        }),
    )])
    .unwrap();
    let props = kit.ok(
        "proposals_list",
        json!({ "tenant_dir": tenant_str, "status": "pending_approval" }),
    );
    assert_eq!(props["total"], 1);
    assert_eq!(props["proposals"][0]["proposal_id"], "PROP-READ-1");
    assert_eq!(props["proposals"][0]["verification_passed"], true);

    // Strictly read-only check on standalone Books vault without workspace.sqlite:
    let standalone_only = dir.path().join("standalone_only");
    seed_rich_books_vault(&standalone_only, "ST01");
    let st_master = kit.ok(
        "master_search",
        json!({ "vault_path": standalone_only.display().to_string() }),
    );
    assert_eq!(st_master["total"], 0);
    assert!(
        !standalone_only.join("workspace.sqlite").exists(),
        "read-only master_search must never create workspace.sqlite on disk"
    );
    let _ = Currency::USD;
}

#[test]
fn all_eight_propose_tools_validate_fail_closed_and_stage_into_tenant_db() {
    use bomcad_erp_core::{CompanyCode, EventFilter, EventStore};
    use bomcad_platform_db::TenantDb;

    let kit = kit();
    let dir = tempfile::tempdir().unwrap();
    let tenant_dir = dir.path().join("tenant_stage");
    std::fs::create_dir_all(&tenant_dir).unwrap();
    let books_vault_dir = tenant_dir.join("books_vaults").join("us01");
    seed_rich_books_vault(&books_vault_dir, "US01");

    let db_path = tenant_dir.join("workspace.sqlite");
    let db = TenantDb::open(&db_path).unwrap();
    db.set_tenant_metadata(Some("tenant_stage"), Some("cnc_job_shop"))
        .unwrap();

    let tenant_str = tenant_dir.display().to_string();

    // Snapshot live Books vault event count BEFORE running ANY propose_* tool.
    let books_before = bomcad_books::BooksWorkspace::open(&books_vault_dir)
        .unwrap()
        .store()
        .query(&EventFilter::default())
        .unwrap()
        .len();

    // Discover the two imported unmatched bank statement line IDs dynamically.
    let bank = kit.ok("books_bank_lines", json!({ "tenant_dir": tenant_str, "account_code": "1100" }));
    let bank_lines = bank["lines"].as_array().unwrap();
    let grainger_line_id = bank_lines
        .iter()
        .find(|l| l["description"].as_str().unwrap().contains("GRAINGER"))
        .unwrap()["line_id"]
        .as_str()
        .unwrap()
        .to_string();
    let coop_line_id = bank_lines
        .iter()
        .find(|l| l["description"].as_str().unwrap().contains("COOP"))
        .unwrap()["line_id"]
        .as_str()
        .unwrap()
        .to_string();

    // ---- 1. propose_bank_categorizations (fail-closed bad split sum, then valid batch + split) ----
    let bad_split = kit.refused(
        "propose_bank_categorizations",
        json!({
            "tenant_dir": tenant_str,
            "account_code": "1100",
            "items": [{
                "line_id": coop_line_id,
                "splits": [
                    { "account": "6400", "amount": 50.00 },
                    { "account": "6320", "amount": 40.00 }
                ]
            }]
        }),
    );
    assert!(bad_split.contains("BK-SPLIT-SUM-422"), "{bad_split}");
    assert_eq!(db.query_proposals(&CompanyCode::new("US01"), None).unwrap().len(), 0);

    let p_bank = kit.ok(
        "propose_bank_categorizations",
        json!({
            "tenant_dir": tenant_str,
            "account_code": "1100",
            "items": [
                { "line_id": grainger_line_id, "offset_account": "6320", "memo": "Shop supplies" },
                {
                    "line_id": coop_line_id,
                    "splits": [
                        { "account": "6400", "amount": 60.00, "dimensions": { "enterprise": "Corn-2026" } },
                        { "account": "6320", "amount": 40.00 }
                    ]
                }
            ]
        }),
    );
    assert_eq!(p_bank["staged"], true);
    assert_eq!(p_bank["mutated_ledger"], false);
    assert_eq!(p_bank["proposal"]["status"], "pending_approval");
    assert_eq!(p_bank["proposal"]["source"], "external_agent");
    assert_eq!(p_bank["proposal"]["verification"]["passed"], true);
    assert!(p_bank["deep_link"]["web_route"].as_str().unwrap().starts_with("/books/US01/proposals/PROP-BANK-"));
    assert!(p_bank["deep_link"]["bomcad_uri"].as_str().unwrap().starts_with("bomcad://books/US01/proposals/PROP-BANK-"));

    // ---- 2. propose_vendor_bill (fail-closed 2100 self-offset & duplicate, then valid multi-line bill) ----
    let bad_bill = kit.refused(
        "propose_vendor_bill",
        json!({
            "tenant_dir": tenant_str,
            "bill_id": "BILL-BAD-1",
            "vendor_id": "V-METALS",
            "date": "2026-04-20",
            "lines": [{ "account": "2100", "amount": 100.00 }]
        }),
    );
    assert!(bad_bill.contains("AP-ACCT-400"), "{bad_bill}");

    let p_bill = kit.ok(
        "propose_vendor_bill",
        json!({
            "tenant_dir": tenant_str,
            "bill_id": "BILL-OCR-9001",
            "vendor_id": "V-METALS",
            "vendor_name": "Midwest Metals",
            "date": "2026-04-20",
            "due_date": "2026-05-20",
            "source_document": "receipt-midwest-9001.pdf",
            "lines": [
                { "account": "6320", "description": "Coolant concentrate", "amount": 180.00, "quantity": 3, "unit_price": 60.00 },
                { "account": "6330", "description": "Hazmat freight", "amount": 45.00 }
            ]
        }),
    );
    assert_eq!(p_bill["proposal"]["payload"]["grand_total"], "225.00");
    assert!(p_bill["deep_link"]["bomcad_uri"].as_str().unwrap().contains("PROP-BILL-"));

    // ---- 3. propose_quote (fail-closed duplicate break qty, then valid CNC Qty-Break quote) ----
    let bad_quote = kit.refused(
        "propose_quote",
        json!({
            "tenant_dir": tenant_str,
            "estimate_id": "QT-BAD",
            "customer_id": "CUST-AERO",
            "date": "2026-04-21",
            "mode": "quantity_breaks",
            "lines": [
                { "quantity": 10, "unit_price": 45.00 },
                { "quantity": 10, "unit_price": 40.00 }
            ]
        }),
    );
    assert!(bad_quote.contains("QT-BRK-DUP-422"), "{bad_quote}");

    let p_quote = kit.ok(
        "propose_quote",
        json!({
            "tenant_dir": tenant_str,
            "estimate_id": "QT-CNC-2026-042",
            "customer_id": "CUST-AERO",
            "customer_name": "Aero Dynamics",
            "date": "2026-04-21",
            "valid_until": "2026-05-21",
            "mode": "quantity_breaks",
            "part_id": "PM-0003",
            "lines": [
                { "description": "Proto run", "quantity": 10, "unit_price": 45.00, "setup_fee": 150.00 },
                { "description": "Pilot run", "quantity": 50, "unit_price": 32.00, "setup_fee": 150.00 },
                { "description": "Production run", "quantity": 250, "unit_price": 21.50, "setup_fee": 150.00 }
            ]
        }),
    );
    assert_eq!(p_quote["proposal"]["payload"]["option_totals"].as_array().unwrap().len(), 3);
    assert!(p_quote["proposal"]["payload"]["standard_subtotal"].is_null());

    // ---- 4. propose_batch_invoices (fail-closed duplicate visit_id, then valid HOA batch) ----
    let bad_batch = kit.refused(
        "propose_batch_invoices",
        json!({
            "tenant_dir": tenant_str,
            "billing_date": "2026-04-30",
            "invoices": [
                { "customer_id": "C1", "property_id": "P1", "service_description": "Mow", "unit_price": 100, "visit_ids": ["V-1"] },
                { "customer_id": "C2", "property_id": "P2", "service_description": "Mow", "unit_price": 100, "visit_ids": ["V-1"] }
            ]
        }),
    );
    assert!(bad_batch.contains("AR-VISIT-DUP-409"), "{bad_batch}");

    let p_batch = kit.ok(
        "propose_batch_invoices",
        json!({
            "tenant_dir": tenant_str,
            "billing_date": "2026-04-30",
            "due_date": "2026-05-15",
            "route_id": "RT-OAK-WK",
            "invoices": [
                { "customer_id": "CUST-HOA", "property_id": "Oakridge HOA", "service_description": "April weekly turf", "quantity": 4, "unit_price": 225.00, "visit_ids": ["VIS-1", "VIS-2"] },
                { "customer_id": "CUST-MAPLE", "property_id": "Maple Court", "service_description": "April bi-weekly turf", "quantity": 2, "unit_price": 175.00, "visit_ids": ["VIS-3"] }
            ]
        }),
    );
    assert_eq!(p_batch["proposal"]["payload"]["batch_total"], "1250.00");

    // ---- 5. propose_po (fail-closed negative freight, then valid 6-dp unit cost + landed cost) ----
    let bad_po = kit.refused(
        "propose_po",
        json!({
            "tenant_dir": tenant_str,
            "po_id": "PO-BAD",
            "vendor_id": "V-METALS",
            "date": "2026-04-22",
            "landed_cost_estimate": { "freight": -10 },
            "lines": [{ "part_id": "6061-BAR-12FT", "quantity": 144, "unit_cost_6dp": "1.333333" }]
        }),
    );
    assert!(bad_po.contains("PO-LC-422"), "{bad_po}");

    let p_po = kit.ok(
        "propose_po",
        json!({
            "tenant_dir": tenant_str,
            "po_id": "PO-2026-0108",
            "vendor_id": "V-METALS",
            "vendor_name": "Midwest Metals",
            "plant": "US-01",
            "date": "2026-04-22",
            "expected_delivery": "2026-04-29",
            "landed_cost_estimate": { "freight": 36.00, "duty": 0, "handling": 12.00, "allocation_method": "value" },
            "lines": [{ "part_id": "6061-BAR-12FT", "quantity": 144, "unit": "in", "unit_cost_6dp": "1.333333" }]
        }),
    );
    assert_eq!(p_po["proposal"]["area"], "operations");
    assert_eq!(p_po["proposal"]["payload"]["merchandise_subtotal"], "192.00");
    assert_eq!(p_po["proposal"]["payload"]["grand_total"], "240.00");
    assert_eq!(p_po["proposal"]["payload"]["lines"][0]["effective_landed_unit_cost_6dp"], "1.666667");

    // ---- 6. propose_build (fail-closed self-cycle & stock shortage, then valid multi-component build) ----
    let bad_cycle = kit.refused(
        "propose_build",
        json!({
            "tenant_dir": tenant_str,
            "work_order_id": "WO-BAD",
            "finished_part": "PM-0001",
            "date": "2026-04-22",
            "units": 2,
            "components": [{ "part_id": "PM-0001", "qty_per_unit": 1 }]
        }),
    );
    assert!(bad_cycle.contains("WO-BOM-CYCLE-422"), "{bad_cycle}");

    let bad_shortage = kit.refused(
        "propose_build",
        json!({
            "tenant_dir": tenant_str,
            "work_order_id": "WO-SHORT",
            "finished_part": "PM-0001",
            "date": "2026-04-22",
            "units": 20,
            "require_stock_available": true,
            "components": [{ "part_id": "6061-BAR-12FT", "qty_per_unit": 10 }]
        }),
    );
    assert!(bad_shortage.contains("WO-STK-409"), "{bad_shortage}");

    let p_build = kit.ok(
        "propose_build",
        json!({
            "tenant_dir": tenant_str,
            "work_order_id": "WO-2026-009",
            "finished_part": "PM-0001",
            "revision": "B",
            "plant": "US-01",
            "date": "2026-04-22",
            "units": 2,
            "labor_cost": 180.00,
            "overhead_cost": 95.00,
            "scrap_qty": 0.5,
            "serials": ["SN-PM-001", "SN-PM-002"],
            "require_stock_available": true,
            "components": [{ "part_id": "6061-BAR-12FT", "qty_per_unit": 12, "unit": "in", "scrap_pct": 5 }]
        }),
    );
    assert_eq!(p_build["proposal"]["area"], "operations");
    assert_eq!(p_build["proposal"]["verification"]["passed"], true);

    // ---- 7. propose_journal (MUST FAIL CLOSED ON UNBALANCED JOURNAL + 1300 INVENTORY CONTROL!) ----
    let count_before_unbalanced = db.query_proposals(&CompanyCode::new("US01"), None).unwrap().len();
    let unbalanced = kit.refused(
        "propose_journal",
        json!({
            "tenant_dir": tenant_str,
            "entry_id": "JE-UNBAL-1",
            "date": "2026-04-30",
            "lines": [
                { "account": "6520", "debit": 500.00 },
                { "account": "1590", "credit": 450.00 }
            ]
        }),
    );
    assert!(unbalanced.contains("GL-BAL-001"), "{unbalanced}");
    assert_eq!(
        db.query_proposals(&CompanyCode::new("US01"), None).unwrap().len(),
        count_before_unbalanced,
        "unbalanced journal MUST append ZERO proposals to TenantDb"
    );

    let inv_ctrl = kit.refused(
        "propose_journal",
        json!({
            "tenant_dir": tenant_str,
            "entry_id": "JE-INV-BLOCK",
            "date": "2026-04-30",
            "lines": [
                { "account": "1300", "debit": 100.00 },
                { "account": "1100", "credit": 100.00 }
            ]
        }),
    );
    assert!(inv_ctrl.contains("GL-INV-403"), "{inv_ctrl}");

    let jrn_args = json!({
        "tenant_dir": tenant_str,
        "entry_id": "JE-DEPR-2026-04",
        "date": "2026-04-30",
        "memo": "Monthly CNC depreciation",
        "lines": [
            { "account": "6520", "debit": 500.00, "dimensions": { "cost_center": "CNC-SHOP" } },
            { "account": "1590", "credit": 500.00 }
        ]
    });
    let p_jrn = kit.ok("propose_journal", jrn_args.clone());
    assert_eq!(p_jrn["staged"], true);
    assert_eq!(p_jrn["idempotent_replay"], false);
    assert_eq!(p_jrn["proposal"]["verification"]["passed"], true);

    // Calling propose_journal a second time with identical args is 100% idempotent!
    let p_jrn_replay = kit.ok("propose_journal", jrn_args);
    assert_eq!(p_jrn_replay["idempotent_replay"], true);
    assert_eq!(p_jrn_replay["proposal_id"], p_jrn["proposal_id"]);

    // ---- 8. propose_eco (fail-closed real 3D clash on bracket, then passing real 3D fit on pump-mount!) ----
    let clash_eco = kit.refused(
        "propose_eco",
        json!({
            "tenant_dir": tenant_str,
            "eco_id": "ECO-CLASH-01",
            "part_id": "BRK-01",
            "from_revision": "A",
            "to_revision": "B",
            "reason": "Test clash detection",
            "cad_project": bracket(),
            "fit_a": "base_plate",
            "fit_b": "limit_switch"
        }),
    );
    assert!(clash_eco.contains("ECO-FIT-409"), "{clash_eco}");

    let p_eco = kit.ok(
        "propose_eco",
        json!({
            "tenant_dir": tenant_str,
            "eco_id": "ECO-2026-014",
            "part_id": "PM-0003",
            "from_revision": "A",
            "to_revision": "B",
            "reason": "Reinforce pump mount bracket ribs",
            "bom_changes": [
                { "action": "replace", "component_part_id": "PM-0005", "replacement_part_id": "PM-0005-SS" }
            ],
            "cad_project": pump_mount(),
            "fit_id": "pump-on-bracket"
        }),
    );
    assert_eq!(p_eco["proposal"]["area"], "engineering");
    assert_eq!(p_eco["proposal"]["verification"]["evidence"]["cad_fit"]["state"], "fits");
    assert!(p_eco["proposal"]["verification"]["evidence"]["cad_3d_link"].as_str().unwrap().starts_with("https://bomcad.com/open#fit/"));

    // ---- CRITICAL SECURITY & PERSISTENCE INVARIANTS ----
    // 1. ZERO mutations to Books posted ledger (server.sqlite)!
    let books_after = bomcad_books::BooksWorkspace::open(&books_vault_dir)
        .unwrap()
        .store()
        .query(&EventFilter::default())
        .unwrap()
        .len();
    assert_eq!(
        books_before, books_after,
        "propose_* tools must NEVER directly post to Books server.sqlite!"
    );

    // 2. All 8 distinct proposals persisted into TenantDb `proj_proposals` with verification_passed=true!
    let rows = db.query_proposals(&CompanyCode::new("US01"), Some("pending_approval")).unwrap();
    assert_eq!(rows.len(), 8, "expected all 8 staged proposals in proj_proposals");
    assert!(rows.iter().all(|r| r.verification_passed), "every staged proposal must have verification_passed=true");

    // 3. Readable via MCP `proposals_list` across all 3 areas (books=5, operations=2, engineering=1)
    let inbox = kit.ok(
        "proposals_list",
        json!({ "tenant_dir": tenant_str, "status": "pending_approval" }),
    );
    assert_eq!(inbox["total"], 8);
    assert_eq!(inbox["counts_by_area"]["books"], 5);
    assert_eq!(inbox["counts_by_area"]["operations"], 2);
    assert_eq!(inbox["counts_by_area"]["engineering"], 1);

    // 4. TenantDb projection rebuild preserves exact parity across all 8 proposals!
    db.rebuild_projections().unwrap();
    let rebuilt_rows = db.query_proposals(&CompanyCode::new("US01"), Some("pending_approval")).unwrap();
    assert_eq!(rebuilt_rows, rows);
}
