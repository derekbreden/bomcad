//! Revisions 2025-11-25 and 2025-06-18 over Streamable HTTP: an `initialize` handshake and a
//! session.

use crate::common::*;
use serde_json::json;

/// 2025-11-25 basic/lifecycle §Initialization and §Version Negotiation; basic/transports
/// §Session Management 1: the answer names the version, capabilities, serverInfo and
/// instructions, and assigns a session id of visible ASCII.
#[test]
fn initialize_negotiates_and_assigns_a_session() {
    let http = start();
    let (reply, session) = initialize(http.port(), "2025-11-25");
    assert_eq!(reply.status, 200, "{}", reply.body);
    let result = &reply.json()["result"];
    assert_eq!(result["protocolVersion"], "2025-11-25");
    assert_eq!(result["capabilities"], json!({"tools": {"listChanged": false}}));
    assert_eq!(result["serverInfo"], json!({"name": "bomcad-demo", "version": "1.0.0"}));
    assert_eq!(result["instructions"], INSTRUCTIONS);
    assert!(result.get("resultType").is_none());
    assert_eq!(session.len(), 32);
    assert!(session.bytes().all(|b| (0x21..=0x7e).contains(&b)));
    http.stop();
}

/// basic/transports §Session Management 1: ids are random, not sequential.
#[test]
fn session_ids_are_random() {
    let http = start();
    let ids: Vec<String> = (0..4).map(|_| initialize(http.port(), "2025-11-25").1).collect();
    for (i, a) in ids.iter().enumerate() {
        for b in &ids[i + 1..] {
            assert_ne!(a, b);
            let same_prefix = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
            assert!(same_prefix < 8, "{a} and {b}");
        }
    }
    http.stop();
}

/// basic/lifecycle §Version Negotiation: the requested version when supported, otherwise the
/// latest supported.
#[test]
fn version_negotiation() {
    let http = start();
    let answer = |asked: &str| initialize(http.port(), asked).0.json()["result"]["protocolVersion"].clone();
    assert_eq!(answer("2025-06-18"), "2025-06-18");
    assert_eq!(answer("2024-11-05"), "2025-11-25");
    assert_eq!(answer("2027-01-01"), "2025-11-25");
    http.stop();
}

/// basic/lifecycle §Initialization: initialize carries a version, capabilities and clientInfo.
#[test]
fn initialize_without_its_fields_is_invalid_params() {
    let http = start();
    let body = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}});
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer())], &body.to_string());
    assert_eq!(reply.json()["error"]["code"], -32602);
    assert!(reply.header("Mcp-Session-Id").is_none());
    http.stop();
}

/// The whole legacy exchange: initialized notification (202), ping, tools/list, tools/call.
#[test]
fn a_session_lists_and_calls_tools() {
    let http = start();
    let port = http.port();
    let (_, session) = initialize(port, "2025-11-25");
    let initialized = post_legacy(port, &session, "2025-11-25", &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    assert_eq!(initialized.status, 202);
    assert_eq!(initialized.body, "");
    let ping = post_legacy(port, &session, "2025-11-25", &json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    assert_eq!(ping.json()["result"], json!({}));
    let list = post_legacy(port, &session, "2025-11-25", &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let list = list.json();
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 6);
    assert!(list["result"].get("ttlMs").is_none());
    let call = post_legacy(
        port,
        &session,
        "2025-11-25",
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "measure", "arguments": {"a": "motor"}}}),
    );
    let result = &call.json()["result"];
    assert_eq!(result["structuredContent"], json!({"a": "motor"}));
    assert_eq!(result["isError"], false);
    http.stop();
}

/// basic/transports §Session Management 2: requests after initialize carry the session id.
#[test]
fn a_legacy_request_without_a_session_is_400() {
    let http = start();
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string();
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer()), ("MCP-Protocol-Version", "2025-11-25")], &body);
    assert_eq!(reply.status, 400);
    http.stop();
}

/// basic/transports §Session Management 3: an unknown or ended session is 404.
#[test]
fn an_unknown_session_is_404() {
    let http = start();
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let reply = post_legacy(http.port(), "0123456789abcdef0123456789abcdef", "2025-11-25", &body);
    assert_eq!(reply.status, 404);
    http.stop();
}

/// basic/transports §Session Management 5: DELETE ends the session; it is 404 afterwards.
#[test]
fn delete_ends_the_session() {
    let http = start();
    let port = http.port();
    let (_, session) = initialize(port, "2025-11-25");
    let headers = [("Authorization", bearer()), ("Mcp-Session-Id", session.clone())];
    let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
    assert_eq!(send(port, "DELETE", "/mcp", &headers, "").status, 204);
    assert_eq!(send(port, "DELETE", "/mcp", &headers, "").status, 404);
    let reply = post_legacy(port, &session, "2025-11-25", &json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    assert_eq!(reply.status, 404);
    assert_eq!(send(port, "DELETE", "/mcp", &[("Authorization", &bearer())], "").status, 400, "DELETE without a session");
    http.stop();
}

/// basic/transports §Protocol Version Header: an unsupported or different version is 400.
#[test]
fn protocol_version_header_must_name_the_session_version() {
    let http = start();
    let (_, session) = initialize(http.port(), "2025-11-25");
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    assert_eq!(post_legacy(http.port(), &session, "2025-06-18", &ping).status, 400);
    assert_eq!(post_legacy(http.port(), &session, "1999-01-01", &ping).status, 400);
    assert_eq!(post_legacy(http.port(), &session, "", &ping).status, 200, "absent: the session's version");
    http.stop();
}

/// A session is initialized once.
#[test]
fn a_second_initialize_in_a_session_is_refused() {
    let http = start();
    let (_, session) = initialize(http.port(), "2025-11-25");
    let body: serde_json::Value = serde_json::from_str(&initialize_body("2025-11-25")).unwrap();
    let reply = post_legacy(http.port(), &session, "2025-11-25", &body);
    assert_eq!(reply.json()["error"]["code"], -32600);
    http.stop();
}

/// basic/index §Notifications: a message with an id is a request, so a notification's method
/// sent with an id is an unknown request method, answered as such.
#[test]
fn a_notification_with_an_id_is_answered_as_an_unknown_method() {
    let http = start();
    let (_, session) = initialize(http.port(), "2025-11-25");
    let reply = post_legacy(http.port(), &session, "2025-11-25", &json!({"jsonrpc": "2.0", "id": 9, "method": "notifications/initialized"}));
    let body = reply.json();
    assert_eq!(body["id"], 9);
    assert_eq!(body["error"]["code"], -32601);
    http.stop();
}

/// The least recently used session ends when the cap is reached.
#[test]
fn sessions_are_capped() {
    let http = start_with(demo(), bomcad_mcp::Limits { max_sessions: 2, ..limits() });
    let port = http.port();
    let (_, first) = initialize(port, "2025-11-25");
    let (_, second) = initialize(port, "2025-11-25");
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    assert_eq!(post_legacy(port, &first, "2025-11-25", &ping).status, 200);
    let (_, _third) = initialize(port, "2025-11-25");
    assert_eq!(post_legacy(port, &second, "2025-11-25", &ping).status, 404);
    assert_eq!(post_legacy(port, &first, "2025-11-25", &ping).status, 200);
    http.stop();
}

/// Both eras on one endpoint at once (2026-07-28 basic/versioning §Backward Compatibility).
#[test]
fn both_eras_share_the_endpoint() {
    let http = start();
    let (_, session) = initialize(http.port(), "2025-11-25");
    assert_eq!(modern_result(http.port(), "tools/list", json!({}))["resultType"], "complete");
    let reply = post_legacy(http.port(), &session, "2025-11-25", &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    assert_eq!(reply.status, 200);
    http.stop();
}
