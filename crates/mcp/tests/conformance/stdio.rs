//! The stdio transport over real pipes: newline-delimited messages, nothing but messages on
//! the output, both eras.

use crate::common::*;
use bomcad_mcp::{Activity, MAX_LINE, Transport, serve_lines};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, PipeReader, PipeWriter, Read, Write},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

struct Pipes {
    to: PipeWriter,
    from: BufReader<PipeReader>,
    log: PipeReader,
    thread: JoinHandle<io::Result<()>>,
}

fn spawn_with(server: bomcad_mcp::Server) -> Pipes {
    let (input, to) = io::pipe().unwrap();
    let (from, output) = io::pipe().unwrap();
    let (log, errors) = io::pipe().unwrap();
    let thread = thread::spawn(move || serve_lines(&server, BufReader::new(input), output, errors));
    Pipes { to, from: BufReader::new(from), log, thread }
}

fn spawn() -> Pipes {
    spawn_with(demo())
}

impl Pipes {
    fn send(&mut self, message: &str) {
        self.to.write_all(message.as_bytes()).unwrap();
        self.to.write_all(b"\n").unwrap();
    }

    /// The next line of output, which must be one JSON-RPC message.
    fn next(&mut self) -> Value {
        let mut line = String::new();
        self.from.read_line(&mut line).unwrap();
        assert!(line.ends_with('\n'), "the output ended: {line:?}");
        let message: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout held a non-message ({e}): {line:?}"));
        assert_eq!(message["jsonrpc"], "2.0");
        assert!(message.get("result").is_some() != message.get("error").is_some());
        message
    }

    fn ask(&mut self, message: Value) -> Value {
        self.send(&message.to_string());
        self.next()
    }

    /// Closes the input, waits for the server to end, and returns what is left on stdout and
    /// stderr.
    fn finish(self) -> (String, String) {
        let Pipes { to, mut from, mut log, thread } = self;
        drop(to);
        thread.join().unwrap().unwrap();
        let mut rest = String::new();
        from.read_to_string(&mut rest).unwrap();
        let mut errors = String::new();
        log.read_to_string(&mut errors).unwrap();
        (rest, errors)
    }
}

/// 2026-07-28 basic/transports/stdio: requests carry their revision in `_meta`; no handshake.
#[test]
fn modern_requests_need_no_handshake() {
    let mut pipes = spawn();
    let discover = pipes.ask(modern(json!(1), "server/discover", json!({})));
    assert_eq!(discover["result"]["supportedVersions"][0], "2026-07-28");
    assert_eq!(discover["result"]["instructions"], INSTRUCTIONS);
    let call = pipes.ask(modern(json!(2), "tools/call", json!({"name": "echo", "arguments": {"text": "hi"}})));
    assert_eq!(call["result"]["content"][0]["text"], "hi");
    assert_eq!(call["result"]["resultType"], "complete");
    let ping = pipes.ask(modern(json!(3), "ping", json!({})));
    assert_eq!(ping["error"]["code"], -32601, "ping is not a 2026-07-28 method");
    let (rest, _) = pipes.finish();
    assert_eq!(rest, "");
}

/// basic/versioning §Protocol Version Negotiation over stdio: -32022 with the supported list.
#[test]
fn an_unsupported_version_is_named_with_the_supported_ones() {
    let mut pipes = spawn();
    let mut request = modern(json!(1), "tools/list", json!({}));
    request["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2030-01-01");
    let reply = pipes.ask(request);
    assert_eq!(reply["error"]["code"], -32022);
    assert_eq!(reply["error"]["data"]["requested"], "2030-01-01");
    pipes.finish();
}

/// 2025-11-25 basic/lifecycle: initialize, the initialized notification (no reply), then
/// operation.
#[test]
fn legacy_handshake_then_tools() {
    let mut pipes = spawn();
    let init = pipes.ask(serde_json::from_str(&initialize_body("2025-11-25")).unwrap());
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init["result"]["instructions"], INSTRUCTIONS);
    pipes.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    let ping = pipes.ask(json!({"jsonrpc": "2.0", "id": "p", "method": "ping"}));
    assert_eq!(ping, json!({"jsonrpc": "2.0", "id": "p", "result": {}}));
    let list = pipes.ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 6);
    let again = pipes.ask(serde_json::from_str(&initialize_body("2025-11-25")).unwrap());
    assert_eq!(again["error"]["code"], -32600);
    pipes.finish();
}

/// 2026-07-28 basic/versioning §Compatibility Matrix (Legacy client, Dual-era server) and
/// basic/index §_meta: before initialize, a request naming no revision is -32602.
#[test]
fn a_request_naming_no_revision_is_invalid_params() {
    let mut pipes = spawn();
    let reply = pipes.ask(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    assert_eq!(reply["error"]["code"], -32602);
    assert_eq!(reply["id"], 1);
    let ping = pipes.ask(json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}));
    assert_eq!(ping["result"], json!({}), "a legacy ping is allowed before initialize");
    pipes.finish();
}

/// basic/index §Notifications: the receiver must not reply.
#[test]
fn notifications_get_no_reply() {
    let mut pipes = spawn();
    pipes.send(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#);
    pipes.send(r#"{"jsonrpc":"2.0","method":"no/such/notification"}"#);
    pipes.send(r#"{"jsonrpc":"1.0","method":"a/broken/notification"}"#);
    let next = pipes.ask(json!({"jsonrpc": "2.0", "id": 5, "method": "ping"}));
    assert_eq!(next["id"], 5, "the first reply is the ping's");
    let (rest, log) = pipes.finish();
    assert_eq!(rest, "");
    assert!(log.contains("ignored a notification"), "{log}");
}

/// basic/index §Notifications: a message with an id is a request; a notification method sent
/// with one is an unknown method. An id of null is not an id.
#[test]
fn a_notification_with_an_id_is_a_request() {
    let mut pipes = spawn();
    let reply = pipes.ask(json!({"jsonrpc": "2.0", "id": 3, "method": "notifications/initialized", "params": {"_meta": crate::common::meta()}}));
    assert_eq!(reply["error"]["code"], -32601);
    assert_eq!(reply["id"], 3);
    let reply = pipes.ask(json!({"jsonrpc": "2.0", "id": null, "method": "notifications/initialized"}));
    assert_eq!(reply["error"]["code"], -32600);
    assert!(reply.get("id").is_none());
    pipes.finish();
}

/// JSON-RPC 2.0: malformed JSON is -32700; a batch, a missing `jsonrpc` or a non-object is
/// -32600; an unknown method is -32601.
#[test]
fn malformed_messages_are_answered_and_the_server_goes_on() {
    let mut pipes = spawn();
    pipes.send("{\"jsonrpc\": ");
    let parse = pipes.next();
    assert_eq!(parse["error"]["code"], -32700);
    assert!(parse.get("id").is_none());
    let batch = pipes.ask(json!([{"jsonrpc": "2.0", "id": 1, "method": "ping"}]));
    assert_eq!(batch["error"]["code"], -32600);
    let no_version = pipes.ask(json!({"id": 2, "method": "ping"}));
    assert_eq!((no_version["error"]["code"].clone(), no_version["id"].clone()), (json!(-32600), json!(2)));
    let unknown = pipes.ask(modern(json!(3), "no/such/method", json!({})));
    assert_eq!(unknown["error"]["code"], -32601);
    let unknown_tool = pipes.ask(modern(json!(4), "tools/call", json!({"name": "nope"})));
    assert_eq!(unknown_tool["error"]["code"], -32602);
    pipes.send("");
    pipes.send("   ");
    let alive = pipes.ask(json!({"jsonrpc": "2.0", "id": 5, "method": "ping"}));
    assert_eq!(alive["id"], 5, "blank lines are skipped");
    pipes.finish();
}

/// A line longer than the limit is refused and skipped; the next line is served.
#[test]
fn an_oversized_line_is_refused_and_skipped() {
    let mut pipes = spawn();
    let writer = {
        let mut to = pipes.to.try_clone().unwrap();
        thread::spawn(move || {
            let chunk = vec![b'x'; 1 << 20];
            for _ in 0..=(MAX_LINE >> 20) {
                to.write_all(&chunk).unwrap();
            }
            to.write_all(b"\n").unwrap();
        })
    };
    let refused = pipes.next();
    writer.join().unwrap();
    assert_eq!(refused["error"]["code"], -32600);
    let alive = pipes.ask(json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    assert_eq!(alive["id"], 1);
    pipes.finish();
}

/// basic/transports/stdio §Shutdown: the server ends when its input closes; a CRLF line
/// ending is read like LF.
#[test]
fn ends_when_input_closes() {
    let mut pipes = spawn();
    pipes.to.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\r\n").unwrap();
    assert_eq!(pipes.next()["id"], 1);
    let (rest, log) = pipes.finish();
    assert_eq!((rest.as_str(), log.as_str()), ("", ""));
}

/// The activity hook hears stdio calls too.
#[test]
fn activity_names_the_stdio_transport() {
    let server = demo();
    let heard: Arc<Mutex<Vec<Activity>>> = Arc::default();
    let sink = heard.clone();
    server.on_activity(move |call| sink.lock().unwrap().push(call.clone()));
    let mut pipes = spawn_with(server);
    pipes.ask(modern(json!(1), "tools/call", json!({"name": "fail"})));
    pipes.finish();
    let heard = heard.lock().unwrap();
    assert_eq!(heard.len(), 1);
    assert_eq!((heard[0].tool.as_str(), heard[0].ok, heard[0].transport), ("fail", false, Transport::Stdio));
}
