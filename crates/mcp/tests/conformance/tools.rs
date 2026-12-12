//! Tool calls: arguments checked against the schema, the shapes of results, and the activity
//! hook.

use crate::common::*;
use bomcad_mcp::{Activity, Resource, ResourceContent, Server, Tool, ToolResult, ToolSet, Transport};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

fn call(port: u16, name: &str, arguments: Value) -> Value {
    modern_result(port, "tools/call", json!({"name": name, "arguments": arguments}))
}

fn text(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

/// server/tools §Error Handling (input validation is a tool execution error) and the house
/// rule: a wrong type is an error naming the key, never coerced.
#[test]
fn a_wrong_type_is_an_error_naming_the_key() {
    let http = start();
    let result = call(http.port(), "measure", json!({"a": "motor", "within": "5"}));
    assert_eq!(result["isError"], true);
    assert!(text(&result).contains("`within` must be a number, not a string"), "{}", text(&result));
    let result = call(http.port(), "measure", json!({"a": "motor", "count": 2.5}));
    assert!(text(&result).contains("`count` must be an integer"), "{}", text(&result));
    let result = call(http.port(), "measure", json!({"a": "motor", "by": [1, 2, "3"]}));
    assert!(text(&result).contains("`by[2]` must be a number"), "{}", text(&result));
    let result = call(http.port(), "measure", json!({"a": 7}));
    assert!(text(&result).contains("`a` must be a string"), "{}", text(&result));
    http.stop();
}

/// An unknown key is an error naming it, never ignored.
#[test]
fn an_unknown_key_is_an_error_naming_it() {
    let http = start();
    let result = call(http.port(), "measure", json!({"a": "motor", "withn": 5}));
    assert_eq!(result["isError"], true);
    let message = text(&result);
    assert!(message.contains("`withn` is not an argument"), "{message}");
    assert!(message.contains("`within`"), "the error lists the keys: {message}");
    let result = call(http.port(), "picture", json!({"size": 3}));
    assert!(text(&result).contains("`size` is not an argument of this tool; it takes no keys"), "{}", text(&result));
    http.stop();
}

#[test]
fn missing_required_and_out_of_range_arguments_are_errors() {
    let http = start();
    assert!(text(&call(http.port(), "measure", json!({}))).contains("`a` is required"));
    assert!(text(&call(http.port(), "measure", json!({"a": "x", "within": -1}))).contains("`within` must be at least 0"));
    assert!(text(&call(http.port(), "measure", json!({"a": "x", "view": "side"}))).contains("one of \"top\", \"iso\""));
    assert!(text(&call(http.port(), "measure", json!({"a": "x", "by": [1, 2]}))).contains("at least 3 items"));
    http.stop();
}

#[test]
fn arguments_that_are_not_an_object_are_invalid_params() {
    let http = start();
    let reply = post_modern(http.port(), &modern(json!(1), "tools/call", json!({"name": "echo", "arguments": ["hi"]})));
    assert_eq!(reply.json()["error"]["code"], -32602);
    http.stop();
}

/// server/tools §Structured Content: JSON results come as structured content and as its text.
#[test]
fn json_results_are_structured_and_text() {
    let http = start();
    let result = call(http.port(), "measure", json!({"a": "motor", "within": 5}));
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"], json!({"a": "motor", "within": 5}));
    assert_eq!(serde_json::from_str::<Value>(&text(&result)).unwrap(), result["structuredContent"]);
    http.stop();
}

/// An image result carries the image and its caption only: no structured content.
#[test]
fn image_results_carry_no_structured_content() {
    let http = start();
    let result = call(http.port(), "picture", json!({}));
    assert_eq!(result["content"][0]["type"], "image");
    assert_eq!(result["content"][0]["mimeType"], "image/png");
    assert_eq!(result["content"][0]["data"], "iVBORw0KGgo=");
    assert_eq!(result["content"][1], json!({"type": "text", "text": "a test picture"}));
    assert!(result.get("structuredContent").is_none());
    http.stop();
}

/// A tool's own error says what happened and what to do next, as a tool execution error.
#[test]
fn tool_errors_say_what_to_do_next() {
    let http = start();
    let result = call(http.port(), "fail", json!({}));
    assert_eq!(result["isError"], true);
    assert_eq!(text(&result), "no part named 'motr'\nnearest: motor, motor_mount");
    http.stop();
}

#[test]
fn a_panicking_tool_is_an_error_and_the_server_lives_on() {
    let http = start();
    let result = call(http.port(), "boom", json!({}));
    assert_eq!(result["isError"], true);
    assert_eq!(text(&call(http.port(), "echo", json!({"text": "still here"}))), "still here");
    http.stop();
}

/// The listed schemas are the enforced ones: objects that do not say are closed.
#[test]
fn listed_schemas_are_closed_and_annotated() {
    let http = start();
    let tools = modern_result(http.port(), "tools/list", json!({}))["tools"].clone();
    let measure = &tools[1];
    assert_eq!(measure["title"], "Measure");
    assert_eq!(measure["inputSchema"]["additionalProperties"], false);
    assert_eq!(measure["outputSchema"]["additionalProperties"], false);
    assert_eq!(
        tools[0]["annotations"],
        json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false})
    );
    assert!(tools[2].get("annotations").is_none());
    http.stop();
}

struct Bad(Vec<Tool>);

impl ToolSet for Bad {
    fn instructions(&self) -> String {
        String::new()
    }
    fn tools(&self) -> Vec<Tool> {
        self.0.clone()
    }
    fn call(&self, _: &str, _: &Map<String, Value>) -> ToolResult {
        ToolResult::Text(String::new())
    }
}

/// A tool set the server cannot enforce is refused when the server is made.
#[test]
fn tool_sets_the_checker_cannot_enforce_are_refused() {
    let object = json!({"type": "object"});
    let refused = |tools: Vec<Tool>| Server::new("x", "1", Bad(tools)).err().map(|e| e.0);
    assert!(refused(vec![Tool::new("has space", "", object.clone())]).unwrap().contains("tool name"));
    assert!(refused(vec![Tool::new("a", "", object.clone()), Tool::new("a", "", object.clone())]).unwrap().contains("two tools"));
    let pattern = json!({"type": "object", "properties": {"p": {"type": "string", "pattern": "x"}}});
    assert!(refused(vec![Tool::new("a", "", pattern)]).unwrap().contains("`pattern`"));
    assert!(refused(vec![Tool::new("a", "", json!({"type": "string"}))]).unwrap().contains("\"type\": \"object\""));
    assert!(Server::new("x", "1", Bad(vec![Tool::new("a.b-c_d", "", object)])).is_ok());
}

/// The activity hook hears each call: tool, time, duration, outcome, transport; never the
/// arguments.
#[test]
fn activity_hook_hears_each_call() {
    let server = demo();
    let heard: Arc<Mutex<Vec<Activity>>> = Arc::default();
    let sink = heard.clone();
    server.on_activity(move |call| sink.lock().unwrap().push(call.clone()));
    let http = start_with(server, limits());
    call(http.port(), "echo", json!({"text": "secret words"}));
    call(http.port(), "slow", json!({"ms": 50}));
    call(http.port(), "measure", json!({"a": 1}));
    post_modern(http.port(), &modern(json!(1), "tools/call", json!({"name": "nope"})));
    http.stop();
    let heard = heard.lock().unwrap();
    let seen: Vec<(&str, bool)> = heard.iter().map(|a| (a.tool.as_str(), a.ok)).collect();
    assert_eq!(seen, [("echo", true), ("slow", true), ("measure", false), ("nope", false)]);
    assert!(heard[1].took.as_millis() >= 50);
    assert!(heard.iter().all(|a| a.transport == Transport::Http));
    assert!(!format!("{heard:?}").contains("secret words"));
}

struct WithApp;

impl ToolSet for WithApp {
    fn instructions(&self) -> String {
        "App test".to_owned()
    }

    fn tools(&self) -> Vec<Tool> {
        vec![
            Tool::new("open_view", "Opens a UI.", json!({"type": "object"}))
                .meta(json!({"ui": {"resourceUri": "ui://demo/app.html"}})),
        ]
    }

    fn call(&self, _name: &str, _arguments: &Map<String, Value>) -> ToolResult {
        ToolResult::Json(json!({"ok": true}))
    }

    fn resources(&self) -> Vec<Resource> {
        vec![
            Resource::new("ui://demo/app.html", "Demo app", "text/html;profile=mcp-app")
                .title("Demo")
                .meta(json!({"ui": {"prefersBorder": false}})),
        ]
    }

    fn read_resource(&self, uri: &str) -> Option<ResourceContent> {
        (uri == "ui://demo/app.html").then(|| ResourceContent::Text {
            text: "<!doctype html><html><body>hi</body></html>".to_owned(),
            mime_type: "text/html;profile=mcp-app".to_owned(),
            meta: Some(json!({"ui": {"prefersBorder": false}})),
        })
    }
}

/// Tool `_meta`, `resources/list`, `resources/read`, and MCP App capability advertisement work
/// across both legacy sessions and 2026-07-28 stateless HTTP.
#[test]
fn resources_and_tool_meta_work_in_legacy_and_modern() {
    let server = Server::new("demo-app", "1.0.0", WithApp).unwrap();
    let http = start_with(server, limits());

    // Modern 2026-07-28
    let disc = post_modern(http.port(), &modern(json!(1), "server/discover", json!({}))).json();
    assert!(disc["result"]["capabilities"]["resources"].is_object(), "{disc}");
    assert!(disc["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/ui"].is_object(), "{disc}");
    let listed = post_modern(http.port(), &modern(json!(2), "tools/list", json!({}))).json();
    assert_eq!(listed["result"]["tools"][0]["_meta"]["ui"]["resourceUri"], "ui://demo/app.html");
    let res_list = post_modern(http.port(), &modern(json!(3), "resources/list", json!({}))).json();
    assert_eq!(res_list["result"]["resources"][0]["uri"], "ui://demo/app.html");
    let read = post_modern(http.port(), &modern(json!(4), "resources/read", json!({"uri": "ui://demo/app.html"}))).json();
    assert_eq!(read["result"]["contents"][0]["mimeType"], "text/html;profile=mcp-app");
    assert!(read["result"]["contents"][0]["text"].as_str().unwrap().contains("<body>hi</body>"));
    let missing = post_modern(http.port(), &modern(json!(5), "resources/read", json!({"uri": "ui://demo/nope.html"})));
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()["error"]["code"], -32002);

    // Legacy 2025-11-25
    let (init, sid) = initialize(http.port(), "2025-11-25");
    let init_json = init.json();
    assert!(init_json["result"]["capabilities"]["resources"].is_object(), "{init_json}");
    assert!(init_json["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/ui"].is_object(), "{init_json}");
    let leg_read = post_legacy(
        http.port(),
        &sid,
        "2025-11-25",
        &json!({"jsonrpc": "2.0", "id": 11, "method": "resources/read", "params": {"uri": "ui://demo/app.html"}}),
    )
    .json();
    assert!(leg_read["result"]["contents"][0]["text"].as_str().unwrap().contains("<body>hi</body>"));

    http.stop();
}
