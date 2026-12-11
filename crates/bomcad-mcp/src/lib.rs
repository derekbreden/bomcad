//! `bomcad-mcp` — Embedded pure-Rust Streamable HTTP (`127.0.0.1`) and Stdio JSON-RPC 2.0
//! Model Context Protocol server for BOMCAD, exposing 15 hardware engineering tools and
//! live desktop UI tab navigation callbacks.

pub mod http;
pub mod protocol;
pub mod stdio;
pub mod tools;
pub mod types;

pub use http::{McpServerHandle, is_allowed_origin, start_http_server};
pub use protocol::{DispatchOutcome, McpDispatcher};
pub use stdio::{run_stdio_server, run_stdio_with_io};
pub use tools::{ALL_TOOL_NAMES, ToolExecution, execute_tool, tool_definitions};
pub use types::{
    AgentUiEvent, DEFAULT_MCP_PORT, DEFAULT_PROTOCOL_VERSION, McpActivityItem, McpStatus,
    SUPPORTED_PROTOCOL_VERSIONS, UiEventCallback, build_open_links, negotiate_protocol_version,
    now_iso8601_utc, url_encode_query_value,
};

/// Returns a stopped `McpStatus` snapshot populated with the canonical tool list.
pub fn stopped_status() -> McpStatus {
    McpStatus {
        running: false,
        host: "127.0.0.1".to_string(),
        port: 0,
        endpoint_url: String::new(),
        connect_command: String::new(),
        connected_clients: 0,
        request_count: 0,
        tools: ALL_TOOL_NAMES.iter().map(|s| (*s).to_string()).collect(),
        recent_activity: Vec::new(),
        last_error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use bomcad_project::ProjectSession;
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use std::io::{Cursor, Read, Write};
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn sample_session() -> Arc<Mutex<ProjectSession>> {
        let session = ProjectSession::open_sample().expect("open sample project");
        Arc::new(Mutex::new(session))
    }

    struct RawHttpResponse {
        status: u16,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    fn send_http(
        port: u16,
        method: &str,
        path: &str,
        extra_headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> RawHttpResponse {
        let mut stream =
            TcpStream::connect(("127.0.0.1", port)).expect("connect to local MCP HTTP server");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("set read timeout");

        let body_bytes = body.unwrap_or(&[]);
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n"
        );
        if body.is_some() {
            req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
        }
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");

        stream.write_all(req.as_bytes()).expect("write request head");
        if !body_bytes.is_empty() {
            stream.write_all(body_bytes).expect("write request body");
        }
        stream.flush().expect("flush request");

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read full HTTP response");

        let sep = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP response header/body separator");
        let head = std::str::from_utf8(&raw[..sep]).expect("UTF-8 response headers");
        let mut lines = head.lines();
        let status_line = lines.next().expect("HTTP status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code token")
            .parse()
            .expect("numeric status code");

        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        RawHttpResponse {
            status,
            headers,
            body: raw[sep + 4..].to_vec(),
        }
    }

    fn post_mcp(port: u16, payload: &Value, extra_headers: &[(&str, &str)]) -> RawHttpResponse {
        let bytes = serde_json::to_vec(payload).expect("serialize JSON-RPC");
        let mut hdrs = vec![("Content-Type", "application/json")];
        hdrs.extend_from_slice(extra_headers);
        send_http(port, "POST", "/mcp", &hdrs, Some(&bytes))
    }

    #[test]
    fn origin_validation_blocks_dns_rebinding() {
        assert!(is_allowed_origin(None));
        assert!(is_allowed_origin(Some("null")));
        assert!(is_allowed_origin(Some("http://localhost")));
        assert!(is_allowed_origin(Some("http://localhost:3000")));
        assert!(is_allowed_origin(Some("http://127.0.0.1")));
        assert!(is_allowed_origin(Some("http://127.0.0.1:48271")));
        assert!(is_allowed_origin(Some("https://bomcad.com")));

        assert!(!is_allowed_origin(Some("https://evil.com")));
        assert!(!is_allowed_origin(Some("http://localhost.evil.com")));
        assert!(!is_allowed_origin(Some("http://127.0.0.1.evil.com")));
        assert!(!is_allowed_origin(Some("http://192.168.1.50:8080")));
        assert!(!is_allowed_origin(Some("https://bomcad.com.attacker.net")));
    }

    #[test]
    fn http_server_full_protocol_and_tools_e2e() {
        let session = sample_session();
        let events: Arc<Mutex<Vec<AgentUiEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let ui_cb: UiEventCallback = Arc::new(move |ev: &AgentUiEvent| {
            events_sink.lock().unwrap().push(ev.clone());
        });

        let server = start_http_server(session, 0, Some(ui_cb)).expect("start MCP HTTP server");
        let port = server.port();
        assert!(port > 0);
        assert!(server.is_running());

        // 1. Health endpoint
        let health = send_http(port, "GET", "/health", &[], None);
        assert_eq!(health.status, 200);
        let health_json: Value = serde_json::from_slice(&health.body).expect("health JSON");
        assert_eq!(health_json["ok"], true);
        assert_eq!(health_json["server"], "bomcad");

        // 2. GET /mcp -> 405
        let get_mcp = send_http(port, "GET", "/mcp", &[], None);
        assert_eq!(get_mcp.status, 405);

        // 3. OPTIONS /mcp preflight with allowed localhost Origin -> 204
        let opt = send_http(
            port,
            "OPTIONS",
            "/mcp",
            &[("Origin", "http://localhost:3000")],
            None,
        );
        assert_eq!(opt.status, 204);
        assert_eq!(
            opt.headers.get("access-control-allow-origin").map(String::as_str),
            Some("http://localhost:3000")
        );

        // 4. Evil Origin rejected with 403 Forbidden
        let evil = post_mcp(
            port,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
            &[("Origin", "https://evil.example.com")],
        );
        assert_eq!(evil.status, 403);

        let rebind = post_mcp(
            port,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
            &[("Origin", "http://localhost.evil.com")],
        );
        assert_eq!(rebind.status, 403);

        // 5. Initialize with 2025-11-25 and 2026-07-28
        for ver in ["2025-11-25", "2026-07-28"] {
            let init = post_mcp(
                port,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": ver,
                        "capabilities": {},
                        "clientInfo": { "name": "test-client", "version": "1.0" }
                    }
                }),
                &[("MCP-Protocol-Version", ver)],
            );
            assert_eq!(init.status, 200);
            assert_eq!(
                init.headers.get("mcp-protocol-version").map(String::as_str),
                Some(ver)
            );
            let body: Value = serde_json::from_slice(&init.body).expect("init JSON");
            assert_eq!(body["result"]["protocolVersion"], ver);
            assert_eq!(body["result"]["serverInfo"]["name"], "bomcad");
        }

        // 6. notifications/initialized -> 202 Accepted
        let notif = post_mcp(
            port,
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
            &[("MCP-Protocol-Version", "2025-11-25")],
        );
        assert_eq!(notif.status, 202);

        // 7. tools/list -> all 15 tools
        let list = post_mcp(
            port,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            &[],
        );
        assert_eq!(list.status, 200);
        let list_json: Value = serde_json::from_slice(&list.body).expect("tools/list JSON");
        let tools_arr = list_json["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools_arr.len(), 15);
        for t in tools_arr {
            assert!(t.get("inputSchema").is_some());
            assert!(t["annotations"].get("readOnlyHint").is_some());
        }

        // 8. tools/call: bomcad_where
        let where_res = post_mcp(
            port,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "bomcad_where",
                    "arguments": { "solid": "manifold-block" }
                }
            }),
            &[],
        );
        assert_eq!(where_res.status, 200);
        let where_json: Value = serde_json::from_slice(&where_res.body).expect("where JSON");
        assert!(where_json["result"].get("isError").is_none());
        assert_eq!(where_json["result"]["structuredContent"]["solid"], "manifold-block");
        assert!(
            where_json["result"]["structuredContent"]["triangles"]
                .as_u64()
                .unwrap_or(0)
                > 100
        );

        // 9. tools/call: bomcad_gap (manifold-block <-> valve-spool ~0.22 mm)
        let gap_res = post_mcp(
            port,
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "bomcad_gap",
                    "arguments": { "solid_a": "manifold-block", "solid_b": "valve-spool" }
                }
            }),
            &[],
        );
        assert_eq!(gap_res.status, 200);
        let gap_json: Value = serde_json::from_slice(&gap_res.body).expect("gap JSON");
        let dist = gap_json["result"]["structuredContent"]["distance_mm"]
            .as_f64()
            .expect("distance_mm");
        assert!(
            (dist - 0.22).abs() < 0.05,
            "expected ~0.22 mm sliding clearance, got {dist}"
        );

        // 10. tools/call: bomcad_render_view (MUST return image block and OMIT structuredContent!)
        let render_res = post_mcp(
            port,
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "bomcad_render_view",
                    "arguments": { "width": 160, "height": 120, "xray": true }
                }
            }),
            &[],
        );
        assert_eq!(render_res.status, 200);
        let render_json: Value = serde_json::from_slice(&render_res.body).expect("render JSON");
        let r_result = &render_json["result"];
        assert!(
            r_result.get("structuredContent").is_none(),
            "structuredContent MUST be omitted on image tool responses for Codex/OpenCode compatibility"
        );
        let content = r_result["content"].as_array().expect("content array");
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["mimeType"], "image/png");
        let png_b64 = content[0]["data"].as_str().expect("base64 PNG");
        let png_bytes = base64::engine::general_purpose::STANDARD
            .decode(png_b64)
            .expect("decode PNG base64");
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(content[1]["type"], "text");

        // 11. tools/call: bomcad_cost_plan
        let cost_res = post_mcp(
            port,
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "bomcad_cost_plan",
                    "arguments": { "finish": "white", "horizon": 5 }
                }
            }),
            &[],
        );
        assert_eq!(cost_res.status, 200);
        let cost_json: Value = serde_json::from_slice(&cost_res.body).expect("cost JSON");
        assert!(
            cost_json["result"]["structuredContent"]["unit_cost_usd"]
                .as_f64()
                .unwrap_or(0.0)
                > 100.0
        );

        // 12. tools/call: bomcad_open_tab -> live UI callback + both clickable links
        let open_res = post_mcp(
            port,
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "bomcad_open_tab",
                    "arguments": { "part": "BVM-0002", "view": "3d" }
                }
            }),
            &[],
        );
        assert_eq!(open_res.status, 200);
        let open_json: Value = serde_json::from_slice(&open_res.body).expect("open_tab JSON");
        assert_eq!(
            open_json["result"]["structuredContent"]["app_link"],
            "bomcad://open?part=BVM-0002&view=3d"
        );
        assert_eq!(
            open_json["result"]["structuredContent"]["universal_link"],
            "https://bomcad.com/open?part=BVM-0002&view=3d"
        );

        let recorded_events = events.lock().unwrap();
        assert!(
            recorded_events
                .iter()
                .any(|e| e.kind == "open_tab" && e.part.as_deref() == Some("BVM-0002")),
            "expected open_tab UI callback event"
        );
        assert!(
            recorded_events.iter().any(|e| e.kind == "activity"),
            "expected activity UI callback events"
        );
        drop(recorded_events);

        // 13. resources/list & resources/read
        let res_list = post_mcp(
            port,
            &json!({ "jsonrpc": "2.0", "id": 8, "method": "resources/list" }),
            &[],
        );
        assert_eq!(res_list.status, 200);
        let res_read = post_mcp(
            port,
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "resources/read",
                "params": { "uri": "bomcad://project/overview" }
            }),
            &[],
        );
        assert_eq!(res_read.status, 200);
        let read_json: Value = serde_json::from_slice(&res_read.body).expect("resources/read JSON");
        assert_eq!(
            read_json["result"]["contents"][0]["mimeType"],
            "application/json"
        );

        // 14. Status & activity tracking
        let status = server.status();
        assert!(status.running);
        assert_eq!(status.port, port);
        assert_eq!(status.endpoint_url, format!("http://127.0.0.1:{port}/mcp"));
        assert!(status.recent_activity.len() >= 5);

        // 15. Clean shutdown
        server.stop();
        assert!(!server.is_running());
    }

    #[test]
    fn stdio_transport_shares_dispatcher() {
        let session = sample_session();
        let dispatcher = McpDispatcher::new(session, None);
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2026-07-28\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"bomcad_project_overview\",\"arguments\":{}}}\n"
        );
        let mut output = Vec::new();
        run_stdio_with_io(&dispatcher, Cursor::new(input.as_bytes()), &mut output)
            .expect("stdio transport run");

        let out_str = String::from_utf8(output).expect("UTF-8 stdio output");
        let lines: Vec<&str> = out_str.lines().collect();
        // Notification must emit no response -> exactly 2 response lines.
        assert_eq!(lines.len(), 2);
        let r1: Value = serde_json::from_str(lines[0]).expect("init response");
        assert_eq!(r1["result"]["protocolVersion"], "2026-07-28");
        let r2: Value = serde_json::from_str(lines[1]).expect("overview response");
        assert_eq!(
            r2["result"]["structuredContent"]["name"],
            "Bench Valve Module (BVM-0001)"
        );
    }
}
