//! The agent connection the person turns on in the app: a loopback MCP server over the app's
//! own engine, offering the agent tools of `bomcad-tools`.
//!
//! The app manages it through `bc_call` with these requests, answered here before the service
//! sees them; each reply is `{ "ok", "elapsed_ms", "result" | "error" }` as every other:
//!
//! | op | Request | Result |
//! | --- | --- | --- |
//! | `agents.start` | `port` (0 lets the system choose), `token`, `next_free` (optional: when `port` is taken, try the next 20) | `{ "on": true, "port", "requests", "since" }`: `port` is the one bound. A port in use is `port_in_use`. |
//! | `agents.stop` | | `{ "on": false }` |
//! | `agents.status` | | `{ "on", "port", "requests", "since" }`: `requests` counts tool calls since the server started; `since` is seconds from 1970. |
//! | `agents.setup` | `port`, `token`, `command` (all optional: the running server's, and `bomcad`) | `{ "lines": [{ "app", "name", "paste": "command" \| "file", "file", "text", "note", "needs_command" }] }`, one per agent app; `needs_command` is `true` for a line that runs the `bomcad` command. |
//!
//! Each tool call raises `{ "event": "agent.request", "tool", "at", "ms", "ok" }`: never its
//! arguments. The server answers about a folder only when it lies inside a project the app has
//! open (through `project.open`), an authorized workspace opened through the app's API
//! bridge (`api.request` / `api.info`), or the engine's own `platform` state directory.

use crate::BCEngine;
use bomcad_mcp::{AgentApp, HttpConfig, HttpServer, Limits, Paste, Server, setup_lines};
use bomcad_tools::{Folders, Tools};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

/// How many ports past the one asked for `next_free` tries.
const NEXT_FREE: u16 = 20;

/// The folders of the projects, Books companies and workspaces the app has open, shared with `remote`.
struct AppFolders {
    open: Arc<bomcad_remote::OpenProjects>,
    api_roots: Mutex<BTreeSet<PathBuf>>,
    default_api_root: Mutex<Option<PathBuf>>,
}

impl AppFolders {
    fn new(open: Arc<bomcad_remote::OpenProjects>) -> Self {
        Self {
            open,
            api_roots: Mutex::new(BTreeSet::new()),
            default_api_root: Mutex::new(None),
        }
    }

    fn set_default_api_root(&self, cache_dir: &Path) {
        if let Some(root) = resolve_confined_candidate(&cache_dir.join("platform")) {
            *self.default_api_root.lock().unwrap_or_else(|e| e.into_inner()) = Some(root);
        }
    }

    fn observe_api_request(&self, cache_dir: &Path, fields: &Map<String, Value>) {
        self.set_default_api_root(cache_dir);
        let Some(op) = fields.get("op").and_then(Value::as_str) else {
            return;
        };
        match op {
            "api.request" | "api.info" => {
                if op == "api.request" {
                    let valid_path = fields
                        .get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|p| {
                            (p == "/api" || p.starts_with("/api/"))
                                && !p.contains('\0')
                                && !p.split('/').any(|seg| seg == "..")
                        });
                    let valid_method = fields
                        .get("method")
                        .and_then(Value::as_str)
                        .is_some_and(|m| !m.trim().is_empty());
                    if !valid_path || !valid_method {
                        return;
                    }
                }
                if let Some(data_dir) = fields
                    .get("data_dir")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
                {
                    if let Some(root) = validate_api_root(Path::new(data_dir), false) {
                        self.api_roots.lock().unwrap_or_else(|e| e.into_inner()).insert(root);
                    }
                } else if let Some(workspace) = fields
                    .get("workspace")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
                    && let Some(root) = validate_api_root(Path::new(workspace), true)
                {
                    self.api_roots.lock().unwrap_or_else(|e| e.into_inner()).insert(root);
                }
            }
            "api.close" => {
                let data_dir = fields.get("data_dir").and_then(Value::as_str);
                let workspace = fields.get("workspace").and_then(Value::as_str);
                let mut guard = self.api_roots.lock().unwrap_or_else(|e| e.into_inner());
                if data_dir.is_none() && workspace.is_none() {
                    guard.clear();
                    return;
                }
                if let Some(raw) = data_dir
                    && let Some(root) = resolve_confined_candidate(Path::new(raw))
                {
                    guard.remove(&root);
                }
                if let Some(raw) = workspace
                    && let Some(root) = resolve_confined_candidate(Path::new(raw))
                {
                    guard.remove(&root);
                }
            }
            _ => {}
        }
    }

    fn is_within_authorized_root(&self, target: &Path) -> bool {
        if self.open.roots().iter().any(|root| is_safe_descendant(target, root)) {
            return true;
        }
        {
            let roots = self.api_roots.lock().unwrap_or_else(|e| e.into_inner());
            if roots.iter().any(|root| is_safe_descendant(target, root)) {
                return true;
            }
        }
        let default_root = self.default_api_root.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(root) = default_root.as_deref()
            && is_safe_descendant(target, root)
        {
            return true;
        }
        false
    }
}

/// Resolves a candidate directory or target path without allowing `..` traversal or symlink escapes.
fn resolve_confined_candidate(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    if let Ok(canon) = path.canonicalize() {
        return Some(canon);
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let mut missing_tail = Vec::new();
    let mut cursor = path;
    while !cursor.exists() {
        let name = cursor.file_name()?;
        missing_tail.push(name.to_os_string());
        cursor = cursor.parent()?;
    }
    let mut resolved = cursor.canonicalize().ok()?;
    for seg in missing_tail.into_iter().rev() {
        resolved.push(seg);
    }
    Some(resolved)
}

/// Validates a `data_dir` or `workspace` root observed from an `api.*` call before authorizing it.
fn validate_api_root(path: &Path, require_existing_workspace: bool) -> Option<PathBuf> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return None;
            }
            let canon = path.canonicalize().ok()?;
            if require_existing_workspace && canon.join("books-company.json").is_file() {
                return None;
            }
            if has_symlink_db_entry(&canon) {
                return None;
            }
            Some(canon)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound && !require_existing_workspace => {
            resolve_confined_candidate(path)
        }
        Err(_) => None,
    }
}

fn has_symlink_db_entry(root: &Path) -> bool {
    for name in [
        "auth.sqlite",
        "auth.sqlite-wal",
        "auth.sqlite-shm",
        "auth.sqlite-journal",
        "workspace.sqlite",
        "workspace.sqlite-wal",
        "workspace.sqlite-shm",
        "workspace.sqlite-journal",
        "tenants",
    ] {
        if let Ok(meta) = fs::symlink_metadata(root.join(name))
            && meta.file_type().is_symlink()
        {
            return true;
        }
    }
    false
}

/// Checks whether a canonicalized `target` lies inside an existing, non-symlink authorized `root`.
fn is_safe_descendant(target: &Path, root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    let Ok(canon_root) = root.canonicalize() else {
        return false;
    };
    target.starts_with(&canon_root)
}

impl Folders for AppFolders {
    fn check(&self, path: &Path) -> Result<(), String> {
        let resolved = resolve_confined_candidate(path);
        if let Some(ref target) = resolved
            && self.is_within_authorized_root(target)
        {
            return Ok(());
        }
        let display_path = resolved.as_deref().unwrap_or(path);
        let folder = if display_path.extension().is_some() {
            display_path.parent().unwrap_or(display_path)
        } else {
            display_path
        };
        Err(format!(
            "The bomcad app reads only the folders the person has opened in it, and this is not inside one. \
             Ask the person to open {} in bomcad once (Open Folder…), then call again.",
            folder.display()
        ))
    }
}

/// A server that is listening.
struct Running {
    http: HttpServer,
    port: u16,
    token: String,
    since: SystemTime,
    requests: Arc<AtomicU64>,
}

/// The connection's state, one per engine.
pub(crate) struct Agents {
    running: Mutex<Option<Running>>,
    folders: Arc<AppFolders>,
}

impl Agents {
    pub(crate) fn new(open: Arc<bomcad_remote::OpenProjects>) -> Self {
        Self { running: Mutex::new(None), folders: Arc::new(AppFolders::new(open)) }
    }
}

type Answer = Result<Value, (&'static str, String)>;

fn seconds(time: SystemTime) -> f64 {
    time.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl Agents {
    /// The reply to one of the connection's own requests; `None` for any other.
    pub(crate) fn answer(&self, engine: &BCEngine, request: &str) -> Option<String> {
        let maybe_agents = request.contains("agents.");
        let maybe_api = request.contains("api.");
        if !maybe_agents && !maybe_api {
            return None;
        }
        let parsed: Value = serde_json::from_str(request).ok()?;
        let fields = parsed.as_object()?;
        let op = fields.get("op")?.as_str()?;
        if op.starts_with("api.") {
            self.folders.observe_api_request(engine.service.cache_dir(), fields);
            return None;
        }
        if !op.starts_with("agents.") {
            return None;
        }
        let started = Instant::now();
        let answer = match op {
            "agents.start" => self.start(engine, fields),
            "agents.stop" => allow(op, fields, &[]).map(|()| {
                if let Some(running) = self.running.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    running.http.stop();
                }
                json!({ "on": false })
            }),
            "agents.status" => allow(op, fields, &[]).map(|()| self.status()),
            "agents.setup" => self.setup(fields),
            other => Err(("unsupported", format!("no op named {other:?}"))),
        };
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        Some(
            match answer {
                Ok(result) => json!({ "ok": true, "elapsed_ms": elapsed_ms, "result": result }),
                Err((code, message)) => json!({ "ok": false, "elapsed_ms": elapsed_ms, "error": { "code": code, "message": message } }),
            }
            .to_string(),
        )
    }

    fn status(&self) -> Value {
        match self.running.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(r) => json!({ "on": true, "port": r.port, "requests": r.requests.load(Ordering::Relaxed), "since": seconds(r.since) }),
            None => json!({ "on": false, "port": null, "requests": 0, "since": null }),
        }
    }

    fn start(&self, engine: &BCEngine, fields: &Map<String, Value>) -> Answer {
        allow("agents.start", fields, &["port", "token", "next_free"])?;
        self.folders.set_default_api_root(engine.service.cache_dir());
        let port = fields
            .get("port")
            .and_then(Value::as_u64)
            .filter(|p| *p <= u16::MAX as u64)
            .ok_or(("bad_request", "agents.start needs port, a whole number from 0 to 65535".to_owned()))? as u16;
        let token = fields.get("token").and_then(Value::as_str).ok_or(("bad_request", "agents.start needs token, text".to_owned()))?;
        let next_free = match fields.get("next_free") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(("bad_request", "next_free must be true or false".to_owned())),
        };
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = running.as_ref()
            && r.token == token
            && (port == 0 || r.port == port)
        {
            drop(running);
            return Ok(self.status());
        }
        if let Some(old) = running.take() {
            old.http.stop();
        }
        let requests = Arc::new(AtomicU64::new(0));
        let tools = Tools::new(engine.service.clone(), engine.stage.clone(), self.folders.clone());
        let server = Server::new("bomcad", env!("CARGO_PKG_VERSION"), tools).map_err(|e| ("internal", e.to_string()))?;
        let (gate, count) = (engine.gate.clone(), requests.clone());
        server.on_activity(move |call| {
            count.fetch_add(1, Ordering::Relaxed);
            gate.emit(&json!({
                "event": "agent.request",
                "tool": call.tool,
                "at": seconds(call.at),
                "ms": call.took.as_secs_f64() * 1000.0,
                "ok": call.ok,
            }));
        });
        let last = if next_free && port != 0 { port.saturating_add(NEXT_FREE) } else { port };
        let mut tried = port;
        let http = loop {
            match HttpServer::start(server.clone(), HttpConfig { port: tried, token: token.to_owned(), limits: Limits::default() }) {
                Ok(http) => break http,
                Err(e) if e.kind() == io::ErrorKind::AddrInUse && tried < last => tried += 1,
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                    let ports = if last > port { format!("Ports {port} to {last} are") } else { format!("Port {port} is") };
                    return Err(("port_in_use", format!("{ports} in use by another app.")));
                }
                Err(e) if e.kind() == io::ErrorKind::InvalidInput => return Err(("bad_request", e.to_string())),
                Err(e) => return Err(("internal", format!("the connection could not listen: {e}"))),
            }
        };
        *running = Some(Running { port: http.port(), http, token: token.to_owned(), since: SystemTime::now(), requests });
        drop(running);
        Ok(self.status())
    }

    fn setup(&self, fields: &Map<String, Value>) -> Answer {
        allow("agents.setup", fields, &["port", "token", "command"])?;
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let port = match fields.get("port") {
            Some(p) => p.as_u64().filter(|p| (1..=u16::MAX as u64).contains(p)).ok_or(("bad_request", "port must be a whole number from 1 to 65535".to_owned()))? as u16,
            None => running.as_ref().map(|r| r.port).ok_or(("bad_request", "agents.setup needs port while the connection is off".to_owned()))?,
        };
        let token = match fields.get("token") {
            Some(t) => t.as_str().ok_or(("bad_request", "token must be text".to_owned()))?.to_owned(),
            None => running.as_ref().map(|r| r.token.clone()).ok_or(("bad_request", "agents.setup needs token while the connection is off".to_owned()))?,
        };
        let command = match fields.get("command") {
            Some(c) => c.as_str().ok_or(("bad_request", "command must be text".to_owned()))?,
            None => "bomcad",
        };
        let lines: Vec<Value> = setup_lines(port, &token, command)
            .into_iter()
            .map(|line| {
                let (paste, file) = match line.paste {
                    Paste::Command => ("command", Value::Null),
                    Paste::ConfigFile(file) => ("file", json!(file)),
                };
                json!({
                    "app": app_id(line.app),
                    "name": line.app.name(),
                    "paste": paste,
                    "file": file,
                    "text": line.text,
                    "note": line.note,
                    "needs_command": line.needs_command,
                    "plugin_text": line.plugin_text,
                    "plugin_note": line.plugin_note,
                })
            })
            .collect();
        Ok(json!({ "lines": lines }))
    }
}

/// An agent app's id in replies.
fn app_id(app: AgentApp) -> &'static str {
    match app {
        AgentApp::ClaudeCode => "claude-code",
        AgentApp::Codex => "codex",
        AgentApp::Antigravity => "antigravity",
        AgentApp::OpenCode => "opencode",
        AgentApp::VsCode => "vscode",
        AgentApp::Cursor => "cursor",
        AgentApp::ClaudeDesktop => "claude-desktop",
    }
}

fn allow(op: &str, fields: &Map<String, Value>, keys: &[&str]) -> Result<(), (&'static str, String)> {
    match fields.keys().find(|k| *k != "op" && !keys.contains(&k.as_str())) {
        Some(key) => {
            let takes = if keys.is_empty() { "takes nothing else".to_owned() } else { format!("takes {}", keys.join(", ")) };
            Err(("bad_request", format!("{op} has no key {key:?}; it {takes}")))
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use crate::{bc_call, bc_engine_free, bc_engine_new, bc_engine_on_event, bc_free};
    use serde_json::{Value, json};
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        path::PathBuf,
        sync::Mutex,
        time::{Duration, Instant},
    };

    fn example(name: &str) -> String {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(name).canonicalize().unwrap().display().to_string()
    }

    fn call(engine: *mut crate::BCEngine, request: Value) -> Value {
        let request = CString::new(request.to_string()).unwrap();
        let reply = unsafe { bc_call(engine, request.as_ptr()) };
        let value = serde_json::from_str(unsafe { CStr::from_ptr(reply) }.to_str().unwrap()).unwrap();
        unsafe { bc_free(reply) };
        value
    }

    type Heard = Mutex<Vec<Value>>;

    unsafe extern "C" fn hear(context: *mut c_void, event: *const c_char) {
        let heard = unsafe { &*(context as *const Heard) };
        heard.lock().unwrap().push(serde_json::from_str(unsafe { CStr::from_ptr(event) }.to_str().unwrap()).unwrap());
    }

    /// One POST to the server: the status line and the body.
    fn post(port: u16, token: &str, tool: &str, arguments: Value) -> (String, Value) {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments,
            "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}}}})
        .to_string();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\n\
             MCP-Protocol-Version: 2026-07-28\r\nMcp-Method: tools/call\r\nMcp-Name: {tool}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap_or((&reply, ""));
        (head.lines().next().unwrap_or_default().to_owned(), serde_json::from_str(body).unwrap_or(Value::Null))
    }

    #[test]
    fn the_connection_starts_answers_only_open_folders_and_stops() {
        let cache = std::env::temp_dir().join(format!("bomcad-ffi-agents-{}", std::process::id()));
        let options = CString::new(json!({ "cache_dir": cache }).to_string()).unwrap();
        let engine = unsafe { bc_engine_new(options.as_ptr()) };
        let heard: &'static Heard = Box::leak(Box::new(Mutex::new(Vec::new())));
        unsafe { bc_engine_on_event(engine, Some(hear), heard as *const Heard as *mut c_void) };

        assert_eq!(call(engine, json!({"op": "agents.status"}))["result"]["on"], false);
        assert_eq!(call(engine, json!({"op": "agents.status", "x": 1}))["error"]["code"], "bad_request");
        let token = bomcad_mcp::generate_token().unwrap();
        let started = call(engine, json!({"op": "agents.start", "port": 0, "token": token}));
        assert_eq!(started["result"]["on"], true, "{started}");
        let port = started["result"]["port"].as_u64().unwrap() as u16;
        assert!(port > 0);

        let setup = call(engine, json!({"op": "agents.setup"}));
        let lines = setup["result"]["lines"].as_array().unwrap();
        assert_eq!(lines.len(), 7);
        let desktop = lines.iter().find(|l| l["app"] == "claude-desktop").unwrap();
        assert_eq!(desktop["needs_command"], true);
        assert!(desktop["text"].as_str().unwrap().contains("\"command\": \"bomcad\""), "{desktop}");
        assert_eq!(lines[0]["app"], "claude-code");
        assert!(lines[0]["text"].as_str().unwrap().contains(&format!("127.0.0.1:{port}/mcp")));
        assert!(lines.iter().any(|l| l["paste"] == "file" && l["file"].is_string()));

        let bracket = example("bracket");
        assert_eq!(call(engine, json!({"op": "project.open", "root": bracket}))["ok"], true);
        let (status, answered) = post(port, &token, "project", json!({"project": bracket}));
        assert!(status.contains("200"), "{status}");
        assert_eq!(answered["result"]["isError"], false, "{answered}");
        assert_eq!(answered["result"]["structuredContent"]["scene"], "bracket.mesh");

        let (_, refused) = post(port, &token, "project", json!({"project": example("pump-mount")}));
        let text = refused["result"]["content"][0]["text"].as_str().unwrap_or_default();
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(text.contains("open") && text.contains("pump-mount") && text.contains("once"), "{text}");

        let (wrong, nothing) = post(port, &"0".repeat(64), "project", json!({"project": bracket}));
        assert!(wrong.contains("401") && nothing.is_null(), "{wrong}");

        let start = Instant::now();
        while heard.lock().unwrap().iter().filter(|e| e["event"] == "agent.request").count() < 2 {
            assert!(start.elapsed() < Duration::from_secs(10), "{:?}", heard.lock().unwrap());
            std::thread::sleep(Duration::from_millis(5));
        }
        let requests: Vec<Value> = heard.lock().unwrap().iter().filter(|e| e["event"] == "agent.request").cloned().collect();
        assert_eq!(requests[0]["tool"], "project");
        assert_eq!(requests[0]["ok"], true);
        assert_eq!(requests[1]["ok"], false);
        assert!(requests[0].get("arguments").is_none());
        assert_eq!(call(engine, json!({"op": "agents.status"}))["result"]["requests"], 2);

        let taken = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let busy = taken.local_addr().unwrap().port();
        let refused = call(engine, json!({"op": "agents.start", "port": busy, "token": token}));
        assert_eq!(refused["error"]["code"], "port_in_use", "{refused}");
        assert_eq!(call(engine, json!({"op": "agents.status"}))["result"]["on"], false);
        let next = call(engine, json!({"op": "agents.start", "port": busy, "token": token, "next_free": true}));
        assert!(next["result"]["port"].as_u64().unwrap() > busy as u64, "{next}");

        assert_eq!(call(engine, json!({"op": "agents.stop"}))["result"]["on"], false);
        assert_eq!(call(engine, json!({"op": "agents.status"}))["result"]["on"], false);
        assert!(TcpStream::connect(("127.0.0.1", next["result"]["port"].as_u64().unwrap() as u16)).is_err());
        unsafe { bc_engine_free(engine) };
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn a_books_company_folder_is_an_api_root_but_not_a_project_workspace() {
        let folder = std::env::temp_dir().join(format!("bomcad-ffi-agents-company-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        assert!(super::validate_api_root(&folder, true).is_some());

        std::fs::write(folder.join("books-company.json"), "{}").unwrap();
        assert!(super::validate_api_root(&folder, true).is_none());
        assert!(super::validate_api_root(&folder, false).is_some());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn books_company_roots_are_authorized_and_confined() {
        let base = std::env::temp_dir().join(format!("bomcad-ffi-agents-books-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let cache = base.join("cache");
        let books_dir = base.join("acme-books");
        let secret_dir = base.join("unopened-secret");
        std::fs::create_dir_all(&books_dir).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();

        let options = CString::new(json!({ "cache_dir": cache }).to_string()).unwrap();
        let engine = unsafe { bc_engine_new(options.as_ptr()) };

        let token = bomcad_mcp::generate_token().unwrap();
        let started = call(engine, json!({"op": "agents.start", "port": 0, "token": token}));
        assert_eq!(started["result"]["on"], true, "{started}");
        let port = started["result"]["port"].as_u64().unwrap() as u16;

        // Create the company the way the Books window does, through api.request.
        let create_body = json!({
            "slug": "acme-books",
            "legal_name": "Acme Books LLC",
            "company_code": "US01",
            "currency": "USD"
        })
        .to_string();
        let created = call(
            engine,
            json!({
                "op": "api.request",
                "data_dir": books_dir,
                "method": "POST",
                "path": "/api/tenants",
                "body": create_body,
                "use_local_owner": true
            }),
        );
        assert_eq!(created["ok"], true, "{created}");
        assert_eq!(created["result"]["status"], 201, "{created}");

        let tenant_dir = books_dir.join("tenants/acme-books").canonicalize().unwrap();

        // The company's tenant answers over MCP with no project open.
        let (status, summary) = post(
            port,
            &token,
            "books_summary",
            json!({ "tenant_dir": tenant_dir }),
        );
        assert!(status.contains("200"), "{status}");
        assert_eq!(summary["result"]["isError"], false, "{summary}");

        // Unopened sibling folder and parent traversal are rejected.
        let (_, denied_sibling) = post(
            port,
            &token,
            "books_summary",
            json!({ "tenant_dir": secret_dir.canonicalize().unwrap() }),
        );
        assert_eq!(denied_sibling["result"]["isError"], true, "{denied_sibling}");

        let traversal = books_dir.join("tenants/../../unopened-secret");
        let (_, denied_traversal) = post(
            port,
            &token,
            "books_summary",
            json!({ "tenant_dir": traversal }),
        );
        assert_eq!(denied_traversal["result"]["isError"], true, "{denied_traversal}");

        // Closing the company's API root ends MCP access to it.
        let closed = call(engine, json!({ "op": "api.close", "data_dir": books_dir }));
        assert_eq!(closed["ok"], true, "{closed}");
        let (_, after_close) = post(
            port,
            &token,
            "books_summary",
            json!({ "tenant_dir": tenant_dir }),
        );
        assert_eq!(after_close["result"]["isError"], true, "{after_close}");

        assert_eq!(call(engine, json!({"op": "agents.stop"}))["result"]["on"], false);
        unsafe { bc_engine_free(engine) };
        let _ = std::fs::remove_dir_all(&base);
    }
}
