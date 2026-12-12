//! The protocol core: JSON-RPC messages, both eras of the MCP lifecycle, and the tool methods.
//! Transports read bytes, hand messages here, and write back what comes out.

use crate::{
    base64,
    schema,
    tools::{ResourceContent, Tool, ToolResult, ToolSet},
};
use serde_json::{Map, Value, json};
use std::{
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime},
};

/// The revision served statelessly, with the version in every request's `_meta`.
pub const MODERN: &str = "2026-07-28";
/// The revisions that begin with an `initialize` handshake, newest first.
pub const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];
/// Every revision this server speaks, newest first.
pub const SUPPORTED: [&str; 3] = [MODERN, LEGACY[0], LEGACY[1]];

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";
/// How long a client may keep `tools/list` and `server/discover` results, in ms.
const TTL_MS: u64 = 300_000;

pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const RESOURCE_NOT_FOUND: i64 = -32002;
pub(crate) const HEADER_MISMATCH: i64 = -32020;
pub(crate) const UNSUPPORTED_VERSION: i64 = -32022;

/// Which transport a call came over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Stdio,
    Http,
}

/// One tool call, as the app shows it: never the arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    /// The tool the agent asked for, as it spelled it.
    pub tool: String,
    /// When the call arrived.
    pub at: SystemTime,
    /// How long it took to answer.
    pub took: Duration,
    /// False when the answer was an error, the agent's or the tool's.
    pub ok: bool,
    pub transport: Transport,
}

type ActivityHook = Arc<dyn Fn(&Activity) + Send + Sync>;

/// A tool set the server cannot offer, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidTool(pub String);

impl fmt::Display for InvalidTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidTool {}

struct Inner {
    name: String,
    version: String,
    set: Box<dyn ToolSet>,
    tools: Vec<Tool>,
    listing: Vec<Value>,
    resources: Vec<Value>,
    has_ui_app: bool,
    activity: RwLock<Option<ActivityHook>>,
}

/// An MCP server over one tool set. Cheap to clone; every clone is the same server, and one
/// server can serve stdio and HTTP at once.
#[derive(Clone)]
pub struct Server {
    inner: Arc<Inner>,
}

impl Server {
    /// `name` and `version` identify the server to clients. Refuses a tool set whose tool
    /// names are not unique or not `A-Z a-z 0-9 _ - .` (1 to 128), or whose schemas use what
    /// the argument checker does not apply.
    pub fn new(name: &str, version: &str, set: impl ToolSet) -> Result<Server, InvalidTool> {
        let mut tools = set.tools();
        let mut listing = Vec::with_capacity(tools.len());
        for tool in tools.iter_mut() {
            let valid = (1..=128).contains(&tool.name.len())
                && tool.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
            if !valid {
                return Err(InvalidTool(format!(
                    "tool name {:?} must be 1 to 128 of A-Z a-z 0-9 _ - .",
                    tool.name
                )));
            }
            if listing.iter().any(|t: &Value| t["name"] == tool.name.as_str()) {
                return Err(InvalidTool(format!("two tools are named {}", tool.name)));
            }
            schema::prepare(&mut tool.input_schema, &format!("{}'s input schema", tool.name)).map_err(InvalidTool)?;
            if tool.input_schema.get("type") != Some(&json!("object")) {
                return Err(InvalidTool(format!("{}'s input schema must have \"type\": \"object\"", tool.name)));
            }
            if let Some(output) = &mut tool.output_schema {
                schema::prepare(output, &format!("{}'s output schema", tool.name)).map_err(InvalidTool)?;
                if output.get("type") != Some(&json!("object")) {
                    return Err(InvalidTool(format!("{}'s output schema must have \"type\": \"object\"", tool.name)));
                }
            }
            let mut entry = json!({"name": tool.name, "description": tool.description, "inputSchema": tool.input_schema});
            if let Some(title) = &tool.title {
                entry["title"] = json!(title);
            }
            if let Some(output) = &tool.output_schema {
                entry["outputSchema"] = output.clone();
            }
            if let Some(annotations) = tool.annotations.to_json() {
                entry["annotations"] = annotations;
            }
            if let Some(meta) = &tool.meta {
                entry["_meta"] = meta.clone();
            }
            listing.push(entry);
        }
        let mut resources = Vec::new();
        let mut has_ui_app = false;
        for resource in set.resources() {
            if resource.uri.is_empty() {
                return Err(InvalidTool("a resource must have a non-empty uri".to_owned()));
            }
            if resources.iter().any(|r: &Value| r["uri"] == resource.uri.as_str()) {
                return Err(InvalidTool(format!("two resources have uri {}", resource.uri)));
            }
            if resource.uri.starts_with("ui://") {
                has_ui_app = true;
            }
            let mut entry = json!({"uri": resource.uri, "name": resource.name, "mimeType": resource.mime_type});
            if let Some(title) = &resource.title {
                entry["title"] = json!(title);
            }
            if let Some(description) = &resource.description {
                entry["description"] = json!(description);
            }
            if let Some(meta) = &resource.meta {
                entry["_meta"] = meta.clone();
            }
            resources.push(entry);
        }
        Ok(Server {
            inner: Arc::new(Inner {
                name: name.to_owned(),
                version: version.to_owned(),
                set: Box::new(set),
                tools,
                listing,
                resources,
                has_ui_app,
                activity: RwLock::new(None),
            }),
        })
    }

    /// `hook` hears every tool call once it is answered, on the thread that answered it.
    /// Replaces any earlier hook.
    pub fn on_activity(&self, hook: impl Fn(&Activity) + Send + Sync + 'static) {
        *self.inner.activity.write().unwrap() = Some(Arc::new(hook));
    }

    fn server_info(&self) -> Value {
        json!({"name": self.inner.name, "version": self.inner.version})
    }

    /// The legacy handshake: the revision to speak and the `initialize` result.
    pub(crate) fn initialize(&self, params: Option<&Map<String, Value>>) -> Result<(&'static str, Value), Fault> {
        let params = params.ok_or_else(|| Fault::params("initialize needs params with protocolVersion, capabilities and clientInfo"))?;
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| Fault::params("initialize needs params.protocolVersion, a string"))?;
        if !params.get("capabilities").is_some_and(Value::is_object) {
            return Err(Fault::params("initialize needs params.capabilities, an object"));
        }
        let client = params.get("clientInfo").and_then(Value::as_object);
        if !client.is_some_and(|c| c.get("name").is_some_and(Value::is_string) && c.get("version").is_some_and(Value::is_string)) {
            return Err(Fault::params("initialize needs params.clientInfo with a name and a version, both strings"));
        }
        let version = LEGACY.iter().find(|v| **v == requested).copied().unwrap_or(LEGACY[0]);
        let mut capabilities = json!({"tools": {"listChanged": false}});
        if !self.inner.resources.is_empty() {
            capabilities["resources"] = json!({"subscribe": false, "listChanged": false});
        }
        if self.inner.has_ui_app {
            capabilities["extensions"] = json!({"io.modelcontextprotocol/ui": {}});
        }
        let result = json!({
            "protocolVersion": version,
            "capabilities": capabilities,
            "serverInfo": self.server_info(),
            "instructions": self.inner.set.instructions(),
        });
        Ok((version, result))
    }

    /// A request in a legacy session, after `initialize`.
    pub(crate) fn legacy(&self, method: &str, params: Option<&Map<String, Value>>, via: Transport) -> Result<Value, Fault> {
        match method {
            "ping" => Ok(json!({})),
            "tools/list" => {
                refuse_cursor(params)?;
                Ok(json!({"tools": self.inner.listing}))
            }
            "tools/call" => self.call(params, false, via),
            "resources/list" if !self.inner.resources.is_empty() => {
                refuse_cursor(params)?;
                Ok(json!({"resources": self.inner.resources}))
            }
            "resources/read" if !self.inner.resources.is_empty() => self.read_resource(params, false),
            "initialize" => Err(Fault::new(INVALID_REQUEST, "this session is already initialized; start a new one to initialize again")),
            other => Err(Fault::method(other)),
        }
    }

    /// A stateless request of the modern revision. `params._meta` has been found to carry
    /// a protocol version (see [`meta_version`]).
    pub(crate) fn modern(&self, method: &str, params: &Map<String, Value>, via: Transport) -> Result<Value, Fault> {
        let version = meta_version(Some(params))?;
        if version != MODERN {
            return Err(unsupported(&version));
        }
        let meta = params.get("_meta").and_then(Value::as_object);
        if !meta.and_then(|m| m.get(META_CAPABILITIES)).is_some_and(Value::is_object) {
            return Err(Fault::params(&format!("params._meta needs \"{META_CAPABILITIES}\", an object")).status(400));
        }
        let mut result = match method {
            "server/discover" => {
                let mut capabilities = json!({"tools": {}});
                if !self.inner.resources.is_empty() {
                    capabilities["resources"] = json!({});
                }
                if self.inner.has_ui_app {
                    capabilities["extensions"] = json!({"io.modelcontextprotocol/ui": {}});
                }
                json!({
                    "supportedVersions": SUPPORTED,
                    "capabilities": capabilities,
                    "instructions": self.inner.set.instructions(),
                    "ttlMs": TTL_MS,
                    "cacheScope": "private",
                })
            }
            "tools/list" => {
                refuse_cursor(Some(params))?;
                json!({"tools": self.inner.listing, "ttlMs": TTL_MS, "cacheScope": "private"})
            }
            "tools/call" => self.call(Some(params), true, via)?,
            "resources/list" if !self.inner.resources.is_empty() => {
                refuse_cursor(Some(params))?;
                json!({"resources": self.inner.resources, "ttlMs": TTL_MS, "cacheScope": "private"})
            }
            "resources/read" if !self.inner.resources.is_empty() => self.read_resource(Some(params), true)?,
            other => return Err(Fault::method(other).status(404)),
        };
        result["resultType"] = json!("complete");
        result["_meta"] = json!({META_SERVER: self.server_info()});
        Ok(result)
    }

    fn read_resource(&self, params: Option<&Map<String, Value>>, modern: bool) -> Result<Value, Fault> {
        let params = params.ok_or_else(|| Fault::params("resources/read needs params with a uri"))?;
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Fault::params("resources/read needs params.uri, a non-empty string"))?;
        let Some(content) = self.inner.set.read_resource(uri) else {
            let mut fault = Fault::new(RESOURCE_NOT_FOUND, &format!("Resource not found: {uri}"))
                .data(json!({"uri": uri}));
            if modern {
                fault = fault.status(404);
            }
            return Err(fault);
        };
        let item = match content {
            ResourceContent::Text { text, mime_type, meta } => {
                let mut obj = json!({"uri": uri, "mimeType": mime_type, "text": text});
                if let Some(meta) = meta {
                    obj["_meta"] = meta;
                }
                obj
            }
            ResourceContent::Blob { data, mime_type, meta } => {
                let mut obj = json!({"uri": uri, "mimeType": mime_type, "blob": base64::encode(&data)});
                if let Some(meta) = meta {
                    obj["_meta"] = meta;
                }
                obj
            }
        };
        Ok(json!({"contents": [item]}))
    }

    fn call(&self, params: Option<&Map<String, Value>>, modern: bool, via: Transport) -> Result<Value, Fault> {
        let started = Instant::now();
        let at = SystemTime::now();
        let params = params.ok_or_else(|| Fault::params("tools/call needs params with a name"))?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| Fault::params("tools/call needs params.name, a string"))?;
        let report = |ok: bool| {
            let hook = self.inner.activity.read().unwrap().clone();
            if let Some(hook) = hook {
                hook(&Activity { tool: name.to_owned(), at, took: started.elapsed(), ok, transport: via });
            }
        };
        let empty = Map::new();
        let arguments = match params.get("arguments") {
            None => &empty,
            Some(Value::Object(arguments)) => arguments,
            Some(_) => {
                report(false);
                return Err(Fault::params("tools/call params.arguments must be an object"));
            }
        };
        let Some(result) = self.answer(name, arguments) else {
            report(false);
            let names = self.inner.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ");
            return Err(Fault::new(INVALID_PARAMS, &format!("Unknown tool: {name}"))
                .data(json!({"tools": names, "hint": "call tools/list for the tools and their arguments"})));
        };
        report(!result.is_error());
        Ok(render(result, modern))
    }

    /// One tool's answer, its arguments checked against its input schema and its answer against
    /// its output schema, as `tools/call` answers it; `None` when no tool has that name.
    pub fn answer(&self, name: &str, arguments: &Map<String, Value>) -> Option<ToolResult> {
        let tool = self.inner.tools.iter().find(|t| t.name == name)?;
        let result = match schema::check(&tool.input_schema, &Value::Object(arguments.clone()), "") {
            Err(problem) => ToolResult::Error {
                message: format!("{name} was not called: {problem}."),
                next: Some("Fix that argument and call again; tools/list has this tool's input schema.".to_owned()),
            },
            Ok(()) => match catch_unwind(AssertUnwindSafe(|| self.inner.set.call(name, arguments))) {
                Ok(result) => result,
                Err(_) => ToolResult::Error {
                    message: format!("{name} failed inside the engine before it could answer."),
                    next: Some("Try again; if it fails the same way, tell the person what you asked.".to_owned()),
                },
            },
        };
        Some(match (&result, &tool.output_schema) {
            (ToolResult::Json(value), Some(output)) => match schema::check(output, value, "") {
                Ok(()) => result,
                Err(problem) => ToolResult::Error {
                    message: format!("{name} produced an answer that does not match its output schema: {problem}."),
                    next: Some("This is a fault in the engine, not in your call; tell the person.".to_owned()),
                },
            },
            _ => result,
        })
    }
}

fn render(result: ToolResult, modern: bool) -> Value {
    match result {
        ToolResult::Text(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
        ToolResult::Json(value) => {
            let text = value.to_string();
            let mut out = json!({"content": [{"type": "text", "text": text}], "isError": false});
            if modern || value.is_object() {
                out["structuredContent"] = value;
            }
            out
        }
        ToolResult::Image { data, mime_type, caption } => json!({
            "content": [
                {"type": "image", "data": base64::encode(&data), "mimeType": mime_type},
                {"type": "text", "text": caption},
            ],
            "isError": false,
        }),
        ToolResult::Error { message, next } => {
            let text = match next {
                Some(next) => format!("{message}\n{next}"),
                None => message,
            };
            json!({"content": [{"type": "text", "text": text}], "isError": true})
        }
    }
}

fn refuse_cursor(params: Option<&Map<String, Value>>) -> Result<(), Fault> {
    match params.and_then(|p| p.get("cursor")) {
        None | Some(Value::Null) => Ok(()),
        Some(_) => Err(Fault::params("this server never issues cursors; list without one")),
    }
}

/// Whether a request speaks the modern revision: its `params._meta` carries an
/// `io.modelcontextprotocol/` key.
pub(crate) fn speaks_modern(params: Option<&Map<String, Value>>) -> bool {
    params
        .and_then(|p| p.get("_meta"))
        .and_then(Value::as_object)
        .is_some_and(|m| m.keys().any(|k| k.starts_with("io.modelcontextprotocol/")))
}

/// The protocol version a modern request names in `params._meta`.
pub(crate) fn meta_version(params: Option<&Map<String, Value>>) -> Result<String, Fault> {
    params
        .and_then(|p| p.get("_meta"))
        .and_then(Value::as_object)
        .and_then(|m| m.get(META_VERSION))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(missing_version)
}

/// The error for a request that names no revision: neither after `initialize` nor with a
/// version in `params._meta`.
pub(crate) fn missing_version() -> Fault {
    Fault::params(&format!(
        "params._meta needs \"{META_VERSION}\": this server speaks {MODERN} per request, or {} after initialize",
        LEGACY.join(" and ")
    ))
    .status(400)
}

/// The error for a version this server does not speak per request.
pub(crate) fn unsupported(requested: &str) -> Fault {
    if LEGACY.contains(&requested) {
        return Fault::new(
            INVALID_REQUEST,
            &format!("{requested} begins with an initialize request and is not named per request; per request this server speaks {MODERN}"),
        )
        .status(400);
    }
    Fault::new(UNSUPPORTED_VERSION, "Unsupported protocol version")
        .data(json!({"supported": SUPPORTED, "requested": requested}))
        .status(400)
}

/// A JSON-RPC error, with the HTTP status that carries it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fault {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
    pub status: u16,
}

impl Fault {
    pub fn new(code: i64, message: &str) -> Fault {
        let status = match code {
            PARSE_ERROR | INVALID_REQUEST | HEADER_MISMATCH | UNSUPPORTED_VERSION => 400,
            _ => 200,
        };
        Fault { code, message: message.to_owned(), data: None, status }
    }

    pub fn params(message: &str) -> Fault {
        Fault::new(INVALID_PARAMS, message)
    }

    pub fn method(method: &str) -> Fault {
        Fault::new(METHOD_NOT_FOUND, &format!("Method not found: {method}"))
    }

    pub fn data(mut self, data: Value) -> Fault {
        self.data = Some(data);
        self
    }

    pub fn status(mut self, status: u16) -> Fault {
        self.status = status;
        self
    }

    /// The error response; `id` is left out when the request's id could not be read.
    pub fn to_json(&self, id: Option<&Value>) -> Value {
        let mut error = json!({"code": self.code, "message": self.message});
        if let Some(data) = &self.data {
            error["data"] = data.clone();
        }
        let mut out = json!({"jsonrpc": "2.0", "error": error});
        if let Some(id) = id {
            out["id"] = id.clone();
        }
        out
    }
}

/// A result response.
pub(crate) fn success(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// One message a client sent.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Message {
    Request { id: Value, method: String, params: Option<Map<String, Value>> },
    Notification { method: String },
    /// A JSON-RPC response. This server sends no requests, so it never expects one.
    Response,
}

/// A message that could not be read: the error to send, the id when it could be read, and
/// whether it was a notification (which never gets a reply).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Unreadable {
    pub id: Option<Value>,
    pub notification: bool,
    pub fault: Fault,
}

/// Reads one JSON-RPC 2.0 message strictly: one object (never a batch), `"jsonrpc": "2.0"`,
/// a string method, an id that is a string or an integer, params that are an object.
pub(crate) fn parse(bytes: &[u8]) -> Result<Message, Unreadable> {
    let bad = |id: Option<Value>, notification: bool, code: i64, message: &str| Unreadable {
        id,
        notification,
        fault: Fault::new(code, message),
    };
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|e| bad(None, false, PARSE_ERROR, &format!("Parse error: the message is not JSON ({e})")))?;
    let object = match value {
        Value::Object(object) => object,
        Value::Array(_) => {
            return Err(bad(None, false, INVALID_REQUEST, "Invalid Request: batches are not accepted; send one JSON-RPC message at a time"));
        }
        _ => return Err(bad(None, false, INVALID_REQUEST, "Invalid Request: a message is a JSON object")),
    };
    let notification = !object.contains_key("id") && object.contains_key("method");
    let id = match object.get("id") {
        None => None,
        Some(id @ Value::String(_)) => Some(id.clone()),
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Some(Value::Number(n.clone())),
        Some(_) => return Err(bad(None, false, INVALID_REQUEST, "Invalid Request: id must be a string or an integer, never null")),
    };
    if object.get("jsonrpc") != Some(&json!("2.0")) {
        return Err(bad(id, notification, INVALID_REQUEST, "Invalid Request: \"jsonrpc\" must be \"2.0\""));
    }
    let Some(method) = object.get("method") else {
        if id.is_some() && (object.contains_key("result") || object.contains_key("error")) {
            return Ok(Message::Response);
        }
        return Err(bad(id, false, INVALID_REQUEST, "Invalid Request: a request needs a method"));
    };
    let Some(method) = method.as_str() else {
        return Err(bad(id, notification, INVALID_REQUEST, "Invalid Request: method must be a string"));
    };
    let params = match object.get("params") {
        None => None,
        Some(Value::Object(params)) => Some(params.clone()),
        Some(_) => return Err(bad(id, notification, INVALID_PARAMS, "Invalid params: params must be an object")),
    };
    Ok(match id {
        Some(id) => Message::Request { id, method: method.to_owned(), params },
        None => Message::Notification { method: method.to_owned() },
    })
}

/// Decodes a `=?base64?…?=` header value; any other value is returned as it is.
pub(crate) fn header_text(value: &str) -> Option<String> {
    match value.strip_prefix("=?base64?").and_then(|v| v.strip_suffix("?=")) {
        Some(encoded) => String::from_utf8(base64::decode(encoded)?).ok(),
        None => Some(value.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_messages_strictly() {
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#), Ok(Message::Request { .. })));
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","method":"x"}"#), Ok(Message::Notification { .. })));
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","id":1,"result":{}}"#), Ok(Message::Response)));
        let refused = |text: &str| parse(text.as_bytes()).unwrap_err();
        assert_eq!(refused("{").fault.code, PARSE_ERROR);
        assert_eq!(refused(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#).fault.code, INVALID_REQUEST);
        assert_eq!(refused(r#"{"id":1,"method":"ping"}"#).id, Some(json!(1)));
        assert_eq!(refused(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#).id, None);
        assert_eq!(refused(r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#).fault.code, INVALID_REQUEST);
        assert_eq!(refused(r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[]}"#).fault.code, INVALID_PARAMS);
        assert!(refused(r#"{"jsonrpc":"1.0","method":"x"}"#).notification);
    }

    #[test]
    fn decodes_header_values() {
        assert_eq!(header_text("plain").unwrap(), "plain");
        assert_eq!(header_text("=?base64?SGVsbG8sIOS4lueVjA==?=").unwrap(), "Hello, 世界");
        assert!(header_text("=?base64?***?=").is_none());
    }
}
