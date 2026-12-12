//! The demo tool set, a server on a spare loopback port, and a plain HTTP/1.1 client.

use bomcad_mcp::{Annotations, HttpConfig, HttpServer, Limits, Server, Tool, ToolResult, ToolSet};
use serde_json::{Map, Value, json};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

pub const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";
pub const INSTRUCTIONS: &str = "Demo tools. Hand the person a link instead of describing a view.";
pub const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

pub struct Demo;

impl ToolSet for Demo {
    fn instructions(&self) -> String {
        INSTRUCTIONS.to_owned()
    }

    fn tools(&self) -> Vec<Tool> {
        vec![
            Tool::new("echo", "Returns its text.", json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}))
                .annotations(Annotations::reads()),
            Tool::new(
                "measure",
                "Returns its arguments as JSON.",
                json!({"type": "object", "required": ["a"], "properties": {
                    "a": {"type": "string"},
                    "within": {"type": "number", "minimum": 0},
                    "by": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                    "count": {"type": "integer"},
                    "view": {"enum": ["top", "iso"]}}}),
            )
            .title("Measure")
            .output_schema(json!({"type": "object", "properties": {"a": {"type": "string"}, "within": {"type": "number"}}})),
            Tool::new("picture", "Returns a picture.", json!({"type": "object"})),
            Tool::new("fail", "Always fails.", json!({"type": "object"})),
            Tool::new("boom", "Panics.", json!({"type": "object"})),
            Tool::new("slow", "Waits `ms` milliseconds.", json!({"type": "object", "properties": {"ms": {"type": "integer", "minimum": 0}}})),
        ]
    }

    fn call(&self, name: &str, arguments: &Map<String, Value>) -> ToolResult {
        match name {
            "echo" => ToolResult::Text(arguments["text"].as_str().unwrap().to_owned()),
            "measure" => {
                let mut out = json!({"a": arguments["a"]});
                if let Some(within) = arguments.get("within") {
                    out["within"] = within.clone();
                }
                ToolResult::Json(out)
            }
            "picture" => ToolResult::png(PNG.to_vec(), "a test picture"),
            "fail" => ToolResult::error("no part named 'motr'", "nearest: motor, motor_mount"),
            "slow" => {
                std::thread::sleep(Duration::from_millis(arguments.get("ms").and_then(Value::as_u64).unwrap_or(0)));
                ToolResult::Text("done".to_owned())
            }
            _ => panic!("the demo panics"),
        }
    }
}

pub fn demo() -> Server {
    Server::new("bomcad-demo", "1.0.0", Demo).unwrap()
}

pub fn limits() -> Limits {
    Limits { read_timeout: Duration::from_secs(2), ..Limits::default() }
}

pub fn start_with(server: Server, limits: Limits) -> HttpServer {
    HttpServer::start(server, HttpConfig { port: 0, token: TOKEN.to_owned(), limits }).unwrap()
}

pub fn start() -> HttpServer {
    start_with(demo(), limits())
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {:?}", self.body))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Writes `bytes`, reads until the server closes, and reads the response.
pub fn exchange(port: u16, bytes: &[u8]) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    stream.write_all(bytes).unwrap();
    read_reply(&mut stream)
}

pub fn read_reply(stream: &mut TcpStream) -> Reply {
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or_else(|| panic!("no response head in {text:?}"));
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines
        .map(|l| {
            let (n, v) = l.split_once(':').unwrap();
            (n.to_owned(), v.trim().to_owned())
        })
        .collect();
    Reply { status, headers, body: body.to_owned() }
}

/// An HTTP/1.1 request. A `Host` for the server is added unless `headers` names one; a
/// header with an empty value is left out.
pub fn send(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let mut text = format!("{method} {path} HTTP/1.1\r\n");
    if !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("host")) {
        text.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    if method == "POST" && !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("content-type")) {
        text.push_str("Content-Type: application/json\r\n");
    }
    for (name, value) in headers {
        if !value.is_empty() {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    if method == "POST" {
        text.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    text.push_str("\r\n");
    text.push_str(body);
    exchange(port, text.as_bytes())
}

pub fn bearer() -> String {
    format!("Bearer {TOKEN}")
}

pub fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "conformance", "version": "1"},
    })
}

/// A 2026-07-28 request: `params` with the required `_meta` added.
pub fn modern(id: Value, method: &str, mut params: Value) -> Value {
    params["_meta"] = meta();
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// Posts a 2026-07-28 message with the headers its body calls for.
pub fn post_modern(port: u16, body: &Value) -> Reply {
    let version = body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"].as_str().unwrap_or("");
    let method = body["method"].as_str().unwrap_or("");
    let name = match method {
        "tools/call" => body["params"]["name"].as_str().unwrap_or(""),
        "resources/read" => body["params"]["uri"].as_str().unwrap_or(""),
        _ => "",
    };
    send(
        port,
        "POST",
        "/mcp",
        &[
            ("Authorization", &bearer()),
            ("Accept", "application/json, text/event-stream"),
            ("MCP-Protocol-Version", version),
            ("Mcp-Method", method),
            ("Mcp-Name", name),
        ],
        &body.to_string(),
    )
}

/// The result of a successful 2026-07-28 request.
pub fn modern_result(port: u16, method: &str, params: Value) -> Value {
    let reply = post_modern(port, &modern(json!(1), method, params));
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.json()["result"].clone()
}

pub fn initialize_body(version: &str) -> String {
    json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "conformance", "version": "1"}}})
    .to_string()
}

/// Begins a legacy session; returns the reply and the session id.
pub fn initialize(port: u16, version: &str) -> (Reply, String) {
    let reply = send(port, "POST", "/mcp", &[("Authorization", &bearer()), ("Accept", "application/json, text/event-stream")], &initialize_body(version));
    let session = reply.header("Mcp-Session-Id").unwrap_or("").to_owned();
    (reply, session)
}

pub fn post_legacy(port: u16, session: &str, version: &str, body: &Value) -> Reply {
    send(
        port,
        "POST",
        "/mcp",
        &[
            ("Authorization", &bearer()),
            ("Accept", "application/json, text/event-stream"),
            ("Mcp-Session-Id", session),
            ("MCP-Protocol-Version", version),
        ],
        &body.to_string(),
    )
}
