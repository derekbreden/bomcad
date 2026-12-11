//! Revision 2026-07-28 over Streamable HTTP: no handshake, no session, every request names its
//! revision in `_meta` and in headers.

use crate::common::*;
use serde_json::{Value, json};

fn error(reply: &Reply) -> Value {
    reply.json()["error"].clone()
}

/// server/discover §Response: supported versions, capabilities, instructions, serverInfo in
/// `_meta`, and the cache hints of server/utilities/caching.
#[test]
fn discover_names_versions_capabilities_and_instructions() {
    let http = start();
    let result = modern_result(http.port(), "server/discover", json!({}));
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"], json!(["2026-07-28", "2025-11-25", "2025-06-18"]));
    assert_eq!(result["capabilities"], json!({"tools": {}}));
    assert_eq!(result["instructions"], INSTRUCTIONS);
    assert_eq!(result["_meta"]["io.modelcontextprotocol/serverInfo"], json!({"name": "bomcad-demo", "version": "1.0.0"}));
    assert!(result["ttlMs"].as_u64().is_some());
    assert_eq!(result["cacheScope"], "private");
    http.stop();
}

/// basic/index §Result Responses: every result carries `resultType`; the id is echoed as sent.
#[test]
fn results_carry_result_type_and_echo_the_id() {
    let http = start();
    let reply = post_modern(http.port(), &modern(json!("call-7"), "tools/list", json!({})));
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("Content-Type"), Some("application/json"));
    let body = reply.json();
    assert_eq!(body["jsonrpc"], "2.0");
    assert_eq!(body["id"], "call-7");
    assert_eq!(body["result"]["resultType"], "complete");
    http.stop();
}

/// streamable-http §Protocol Version Header and §Server Validation: a request without
/// `MCP-Protocol-Version` is 400 with HeaderMismatch.
#[test]
fn missing_protocol_version_header_is_400_header_mismatch() {
    let http = start();
    let body = modern(json!(1), "tools/list", json!({})).to_string();
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer()), ("Mcp-Method", "tools/list")], &body);
    assert_eq!(reply.status, 400);
    assert_eq!(error(&reply)["code"], -32020);
    assert_eq!(reply.json()["id"], 1);
    http.stop();
}

/// streamable-http §Protocol Version Header: header and `_meta` must agree.
#[test]
fn header_and_body_versions_must_match() {
    let http = start();
    let body = modern(json!(1), "tools/list", json!({})).to_string();
    let headers = [("Authorization", bearer()), ("MCP-Protocol-Version", "2026-08-01".to_owned()), ("Mcp-Method", "tools/list".to_owned())];
    let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
    let reply = send(http.port(), "POST", "/mcp", &headers, &body);
    assert_eq!(reply.status, 400);
    assert_eq!(error(&reply)["code"], -32020);
    http.stop();
}

/// basic/versioning §Protocol Version Negotiation: an unsupported version is
/// UnsupportedProtocolVersionError listing the supported ones; on HTTP, 400.
#[test]
fn unsupported_version_is_400_with_the_supported_list() {
    let http = start();
    let mut body = modern(json!(1), "tools/list", json!({}));
    body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("1900-01-01");
    let reply = post_modern(http.port(), &body);
    assert_eq!(reply.status, 400);
    let error = error(&reply);
    assert_eq!(error["code"], -32022);
    assert_eq!(error["data"]["requested"], "1900-01-01");
    assert!(error["data"]["supported"].as_array().unwrap().contains(&json!("2026-07-28")));
    http.stop();
}

/// basic/index §_meta: a request missing a required `_meta` field is -32602, on HTTP 400.
#[test]
fn missing_meta_fields_are_400_invalid_params() {
    let http = start();
    let mut no_version = modern(json!(1), "tools/list", json!({}));
    no_version["params"]["_meta"].as_object_mut().unwrap().remove("io.modelcontextprotocol/protocolVersion");
    let reply = send(
        http.port(),
        "POST",
        "/mcp",
        &[("Authorization", &bearer()), ("MCP-Protocol-Version", "2026-07-28"), ("Mcp-Method", "tools/list")],
        &no_version.to_string(),
    );
    assert_eq!(reply.status, 400);
    assert_eq!(error(&reply)["code"], -32602);

    let mut no_capabilities = modern(json!(2), "tools/list", json!({}));
    no_capabilities["params"]["_meta"].as_object_mut().unwrap().remove("io.modelcontextprotocol/clientCapabilities");
    let reply = post_modern(http.port(), &no_capabilities);
    assert_eq!(reply.status, 400);
    assert_eq!(error(&reply)["code"], -32602);
    http.stop();
}

/// streamable-http §Standard Request Headers: `Mcp-Method` is required and must match.
#[test]
fn mcp_method_header_is_required_and_must_match() {
    let http = start();
    let body = modern(json!(1), "tools/list", json!({})).to_string();
    let base = [("Authorization", bearer()), ("MCP-Protocol-Version", "2026-07-28".to_owned())];
    let mut headers: Vec<(&str, &str)> = base.iter().map(|(n, v)| (*n, v.as_str())).collect();
    let reply = send(http.port(), "POST", "/mcp", &headers, &body);
    assert_eq!((reply.status, error(&reply)["code"].clone()), (400, json!(-32020)));
    headers.push(("Mcp-Method", "tools/call"));
    let reply = send(http.port(), "POST", "/mcp", &headers, &body);
    assert_eq!((reply.status, error(&reply)["code"].clone()), (400, json!(-32020)));
    http.stop();
}

/// streamable-http §Standard Request Headers and §Value Encoding: `Mcp-Name` is required for
/// tools/call, may be Base64-encoded, and must match `params.name`.
#[test]
fn mcp_name_header_is_required_decoded_and_compared() {
    let http = start();
    let body = modern(json!(1), "tools/call", json!({"name": "echo", "arguments": {"text": "hi"}})).to_string();
    let with_name = |name: &str| {
        send(
            http.port(),
            "POST",
            "/mcp",
            &[("Authorization", &bearer()), ("MCP-Protocol-Version", "2026-07-28"), ("Mcp-Method", "tools/call"), ("Mcp-Name", name)],
            &body,
        )
    };
    let missing = with_name("");
    assert_eq!((missing.status, error(&missing)["code"].clone()), (400, json!(-32020)));
    let other = with_name("fail");
    assert_eq!((other.status, error(&other)["code"].clone()), (400, json!(-32020)));
    assert_eq!(with_name("echo").status, 200);
    assert_eq!(with_name("=?base64?ZWNobw==?=").status, 200);
    assert_eq!(with_name("=?base64?not base64?=").status, 400);
    http.stop();
}

/// streamable-http §Protocol Version Header: an unknown method is 404 with -32601.
#[test]
fn unknown_method_is_404_method_not_found() {
    let http = start();
    let reply = post_modern(http.port(), &modern(json!(1), "resources/list", json!({})));
    assert_eq!(reply.status, 404);
    assert_eq!(error(&reply)["code"], -32601);
    http.stop();
}

/// 2026-07-28 changelog, major change 5: `ping` was removed.
#[test]
fn ping_is_not_a_2026_method() {
    let http = start();
    let reply = post_modern(http.port(), &modern(json!(1), "ping", json!({})));
    assert_eq!(reply.status, 404);
    assert_eq!(error(&reply)["code"], -32601);
    http.stop();
}

/// streamable-http §Sending Messages 5: an accepted notification is 202 with no body.
#[test]
fn a_notification_is_202_with_no_body() {
    let http = start();
    let body = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}});
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer())], &body.to_string());
    assert_eq!(reply.status, 202);
    assert_eq!(reply.body, "");
    http.stop();
}

/// streamable-http §Sending Messages 4: the client must not send responses.
#[test]
fn a_response_from_the_client_is_400() {
    let http = start();
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer())], r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
    assert_eq!(reply.status, 400);
    http.stop();
}

/// streamable-http §Sending Messages 4: the body is a single message; batches are refused.
#[test]
fn a_batch_is_400_invalid_request() {
    let http = start();
    let batch = json!([modern(json!(1), "tools/list", json!({}))]).to_string();
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer()), ("MCP-Protocol-Version", "2026-07-28"), ("Mcp-Method", "tools/list")], &batch);
    assert_eq!(reply.status, 400);
    assert_eq!(error(&reply)["code"], -32600);
    assert!(reply.json().get("id").is_none());
    http.stop();
}

/// JSON-RPC 2.0 §5.1: malformed JSON is -32700, with no id.
#[test]
fn malformed_json_is_400_parse_error() {
    let http = start();
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer())], "{\"jsonrpc\": \"2.0\", ");
    assert_eq!(reply.status, 400);
    assert_eq!(error(&reply)["code"], -32700);
    assert!(reply.json().get("id").is_none());
    http.stop();
}

/// basic/index §Requests: a request is an object with `"jsonrpc": "2.0"` and an id that is a
/// string or an integer, never null.
#[test]
fn requests_must_be_strict_json_rpc() {
    let http = start();
    let port = http.port();
    let post = |body: &str| send(port, "POST", "/mcp", &[("Authorization", &bearer())], body);
    let reply = post(r#"{"id":1,"method":"tools/list"}"#);
    assert_eq!((reply.status, error(&reply)["code"].clone(), reply.json()["id"].clone()), (400, json!(-32600), json!(1)));
    let reply = post(r#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#);
    assert_eq!((reply.status, error(&reply)["code"].clone()), (400, json!(-32600)));
    let reply = post(r#""just a string""#);
    assert_eq!((reply.status, error(&reply)["code"].clone()), (400, json!(-32600)));
    http.stop();
}

/// 2026-07-28 streamable-http §Earlier Streamable HTTP Revisions: no GET stream.
#[test]
fn get_is_405() {
    let http = start();
    let reply = send(http.port(), "GET", "/mcp", &[("Authorization", &bearer()), ("Accept", "text/event-stream")], "");
    assert_eq!(reply.status, 405);
    assert_eq!(reply.header("Allow"), Some("POST, DELETE"));
    http.stop();
}

/// streamable-http §Sending Messages 2 and 6: the answer is application/json; a client that
/// will not take JSON, or does not send it, is refused.
#[test]
fn content_negotiation() {
    let http = start();
    let body = modern(json!(1), "tools/list", json!({})).to_string();
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer()), ("Content-Type", "text/plain")], &body);
    assert_eq!(reply.status, 415);
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer()), ("Accept", "text/event-stream")], &body);
    assert_eq!(reply.status, 406);
    http.stop();
}

/// server/tools §Error Handling: an unknown tool is a protocol error, -32602.
#[test]
fn unknown_tool_is_invalid_params() {
    let http = start();
    let reply = post_modern(http.port(), &modern(json!(1), "tools/call", json!({"name": "nope", "arguments": {}})));
    assert_eq!(reply.status, 200);
    let error = error(&reply);
    assert_eq!(error["code"], -32602);
    assert_eq!(error["message"], "Unknown tool: nope");
    http.stop();
}

/// server/utilities/caching §Cacheable Results: tools/list carries ttlMs and cacheScope; the
/// list comes in the same order every time.
#[test]
fn tools_list_is_cacheable_and_deterministic() {
    let http = start();
    let first = modern_result(http.port(), "tools/list", json!({}));
    let second = modern_result(http.port(), "tools/list", json!({}));
    assert!(first["ttlMs"].as_u64().is_some());
    assert_eq!(first["cacheScope"], "private");
    assert_eq!(first["tools"], second["tools"]);
    let names: Vec<&str> = first["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["echo", "measure", "picture", "fail", "boom", "slow"]);
    let reply = post_modern(http.port(), &modern(json!(1), "tools/list", json!({"cursor": "x"})));
    assert_eq!(error(&reply)["code"], -32602, "a cursor this server never issued");
    http.stop();
}
