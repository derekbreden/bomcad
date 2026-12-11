use crate::tools::{ALL_TOOL_NAMES, execute_tool, tool_definitions};
use crate::types::{
    AgentUiEvent, McpActivityItem, McpStatus, UiEventCallback, negotiate_protocol_version,
    now_iso8601_utc,
};
use bomcad_project::ProjectSession;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const MAX_ACTIVITY_ITEMS: usize = 100;

/// Outcome of handling a raw JSON-RPC payload over HTTP or stdio.
#[derive(Debug)]
pub enum DispatchOutcome {
    /// JSON-RPC notification (no `"id"`): HTTP returns `202 Accepted`; stdio writes nothing.
    Accepted {
        protocol_version: String,
        session_id: Option<String>,
    },
    /// JSON-RPC response payload (single object or batch array): HTTP returns `200 OK`.
    Json {
        value: Value,
        protocol_version: String,
        session_id: Option<String>,
    },
    /// Malformed HTTP/JSON body that cannot be parsed as JSON.
    ParseError {
        value: Value,
        protocol_version: String,
    },
}

/// Shared MCP JSON-RPC 2.0 dispatcher + live activity tracker used by HTTP and stdio transports.
pub struct McpDispatcher {
    session: Arc<Mutex<ProjectSession>>,
    ui_callback: Option<UiEventCallback>,
    activity: Mutex<VecDeque<McpActivityItem>>,
    next_activity_id: AtomicU64,
    next_session_id: AtomicU64,
    request_count: AtomicU64,
    connected_clients: AtomicUsize,
    last_error: Mutex<Option<String>>,
}

impl McpDispatcher {
    pub fn new(session: Arc<Mutex<ProjectSession>>, ui_callback: Option<UiEventCallback>) -> Self {
        Self {
            session,
            ui_callback,
            activity: Mutex::new(VecDeque::with_capacity(MAX_ACTIVITY_ITEMS)),
            next_activity_id: AtomicU64::new(1),
            next_session_id: AtomicU64::new(1),
            request_count: AtomicU64::new(0),
            connected_clients: AtomicUsize::new(0),
            last_error: Mutex::new(None),
        }
    }

    /// Builds a `McpStatus` snapshot suitable for UI status polling (`bomcad_mcp_status_json`).
    pub fn status(&self, running: bool, port: u16) -> McpStatus {
        let host = "127.0.0.1".to_string();
        let endpoint_url = if running && port > 0 {
            format!("http://{host}:{port}/mcp")
        } else {
            String::new()
        };
        let connect_command = if !endpoint_url.is_empty() {
            format!("claude mcp add --transport http --scope user bomcad {endpoint_url}")
        } else {
            String::new()
        };
        let recent_activity = self
            .activity
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();
        let last_error = self.last_error.lock().ok().and_then(|e| e.clone());

        McpStatus {
            running,
            host,
            port,
            endpoint_url,
            connect_command,
            connected_clients: self.connected_clients.load(Ordering::Relaxed),
            request_count: self.request_count.load(Ordering::Relaxed),
            tools: ALL_TOOL_NAMES.iter().map(|s| (*s).to_string()).collect(),
            recent_activity,
            last_error,
        }
    }

    /// Returns a snapshot of recent activity items (newest first, up to 100).
    pub fn recent_activity(&self) -> Vec<McpActivityItem> {
        self.activity
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Dispatches raw UTF-8 JSON-RPC 2.0 text (single message or batch array).
    pub fn dispatch_str(
        &self,
        body: &str,
        header_protocol_version: Option<&str>,
        header_session_id: Option<&str>,
    ) -> DispatchOutcome {
        let negotiated_default = negotiate_protocol_version(header_protocol_version);
        let parsed: Value = match serde_json::from_str(body) {
            Ok(v) => v,
            Err(e) => {
                return DispatchOutcome::ParseError {
                    value: json_rpc_error(Value::Null, -32700, format!("Parse error: {e}")),
                    protocol_version: negotiated_default,
                };
            }
        };

        if let Value::Array(batch) = parsed {
            if batch.is_empty() {
                return DispatchOutcome::Json {
                    value: json_rpc_error(Value::Null, -32600, "Empty JSON-RPC batch".into()),
                    protocol_version: negotiated_default,
                    session_id: header_session_id.map(str::to_string),
                };
            }
            let mut responses = Vec::new();
            let mut out_proto = negotiated_default;
            let mut out_sess = header_session_id.map(str::to_string);
            for msg in batch {
                let (resp_opt, proto, sess) =
                    self.dispatch_single(msg, Some(out_proto.as_str()), out_sess.as_deref());
                out_proto = proto;
                if sess.is_some() {
                    out_sess = sess;
                }
                if let Some(resp) = resp_opt {
                    responses.push(resp);
                }
            }
            if responses.is_empty() {
                DispatchOutcome::Accepted {
                    protocol_version: out_proto,
                    session_id: out_sess,
                }
            } else {
                DispatchOutcome::Json {
                    value: Value::Array(responses),
                    protocol_version: out_proto,
                    session_id: out_sess,
                }
            }
        } else {
            let (resp_opt, proto, sess) =
                self.dispatch_single(parsed, header_protocol_version, header_session_id);
            match resp_opt {
                Some(value) => DispatchOutcome::Json {
                    value,
                    protocol_version: proto,
                    session_id: sess,
                },
                None => DispatchOutcome::Accepted {
                    protocol_version: proto,
                    session_id: sess,
                },
            }
        }
    }

    fn dispatch_single(
        &self,
        msg: Value,
        header_protocol_version: Option<&str>,
        header_session_id: Option<&str>,
    ) -> (Option<Value>, String, Option<String>) {
        let mut proto = negotiate_protocol_version(header_protocol_version);
        let mut sess = header_session_id.map(str::to_string);

        let Some(obj) = msg.as_object() else {
            return (
                Some(json_rpc_error(
                    Value::Null,
                    -32600,
                    "Invalid Request: expected JSON object".into(),
                )),
                proto,
                sess,
            );
        };

        let id = obj.get("id").cloned();
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            // Responses or invalid objects without a method: if no id, ignore gracefully.
            return if let Some(req_id) = id {
                (
                    Some(json_rpc_error(
                        req_id,
                        -32600,
                        "Invalid Request: missing 'method'".into(),
                    )),
                    proto,
                    sess,
                )
            } else {
                (None, proto, sess)
            };
        };

        let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

        // JSON-RPC notifications have no `"id"` (or explicit `notifications/*` method).
        let is_notification = id.is_none() || method.starts_with("notifications/");
        if is_notification {
            if method == "notifications/initialized" {
                // Acknowledge client initialization cleanly.
            }
            return (None, proto, sess);
        }

        let req_id = id.unwrap_or(Value::Null);
        self.request_count.fetch_add(1, Ordering::Relaxed);

        match method {
            "initialize" => {
                let requested = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .or(header_protocol_version);
                proto = negotiate_protocol_version(requested);
                let sid = self.next_session_id.fetch_add(1, Ordering::Relaxed);
                sess = Some(format!("bomcad-{sid}"));
                self.connected_clients.fetch_add(1, Ordering::Relaxed);

                let project_name = self
                    .session
                    .lock()
                    .map(|s| s.project_name().to_string())
                    .unwrap_or_else(|_| "BOMCAD".to_string());

                let result = json!({
                    "protocolVersion": proto,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "bomcad",
                        "title": "BOMCAD Hardware Engineering Server",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": format!(
                        "Connected to BOMCAD project '{project_name}'. Available tools (15): bomcad_project_overview, bomcad_search, bomcad_list_parts, bomcad_material_info, bomcad_where, bomcad_gap, bomcad_overlap, bomcad_ray, bomcad_section, bomcad_render_view, bomcad_fit_check, bomcad_cost_plan, bomcad_build_plan, bomcad_run_checks, and bomcad_open_tab."
                    )
                });
                (Some(json_rpc_ok(req_id, result)), proto, sess)
            }

            "ping" => (Some(json_rpc_ok(req_id, json!({}))), proto, sess),

            "tools/list" => (
                Some(json_rpc_ok(req_id, json!({ "tools": tool_definitions() }))),
                proto,
                sess,
            ),

            "tools/call" => {
                let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
                    return (
                        Some(json_rpc_error(
                            req_id,
                            -32602,
                            "Invalid params: missing tool 'name'".into(),
                        )),
                        proto,
                        sess,
                    );
                };
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                let started = Instant::now();
                let execution = {
                    match self.session.lock() {
                        Ok(guard) => execute_tool(&guard, tool_name, &args),
                        Err(poisoned) => {
                            let guard = poisoned.into_inner();
                            execute_tool(&guard, tool_name, &args)
                        }
                    }
                };
                let duration_ms = started.elapsed().as_millis() as u64;
                let timestamp = now_iso8601_utc();

                let act_num = self.next_activity_id.fetch_add(1, Ordering::Relaxed);
                let item = McpActivityItem {
                    id: format!("act-{act_num}"),
                    timestamp: timestamp.clone(),
                    tool: tool_name.to_string(),
                    summary: execution.summary.clone(),
                    duration_ms,
                    target_place: execution.target_place.clone(),
                    target_id: execution.target_id.clone(),
                    ok: execution.ok,
                    status: if execution.ok {
                        "ok".to_string()
                    } else {
                        "error".to_string()
                    },
                    client: sess.clone(),
                };
                self.push_activity(item);

                if !execution.ok
                    && let Ok(mut err_slot) = self.last_error.lock()
                {
                    *err_slot = Some(execution.summary.clone());
                }

                // Invoke UI callback AFTER releasing session lock to avoid any re-entrancy deadlock.
                if let Some(ref cb) = self.ui_callback {
                    let event = if let Some(mut open_ev) = execution.ui_event {
                        open_ev.duration_ms = Some(duration_ms);
                        open_ev
                    } else {
                        AgentUiEvent {
                            kind: "activity".to_string(),
                            action: None,
                            tool: Some(tool_name.to_string()),
                            timestamp: Some(timestamp),
                            summary: Some(execution.summary),
                            target_place: execution.target_place,
                            target_id: execution.target_id,
                            duration_ms: Some(duration_ms),
                            ok: Some(execution.ok),
                            ..Default::default()
                        }
                    };
                    cb(&event);
                }

                (Some(json_rpc_ok(req_id, execution.result)), proto, sess)
            }

            "resources/list" => {
                let resources = json!({
                    "resources": [
                        {
                            "uri": "bomcad://project/overview",
                            "name": "project-overview",
                            "title": "Project Overview",
                            "description": "High-level BOMCAD project metadata, models list, and live stats.",
                            "mimeType": "application/json"
                        },
                        {
                            "uri": "bomcad://project/materials",
                            "name": "project-materials",
                            "title": "Parts & Materials Catalog",
                            "description": "Complete enriched BOM materials catalog with costs, stock, models, and where-used.",
                            "mimeType": "application/json"
                        },
                        {
                            "uri": "bomcad://project/plates",
                            "name": "project-plates",
                            "title": "Print Plates Catalog",
                            "description": "Discovered 3D print plates with layers, filament usage, and print time.",
                            "mimeType": "application/json"
                        },
                        {
                            "uri": "bomcad://project/fits",
                            "name": "project-fits",
                            "title": "Clearance Fits Catalog",
                            "description": "Authored mechanical clearance & interference fits.",
                            "mimeType": "application/json"
                        },
                        {
                            "uri": "bomcad://project/checks",
                            "name": "project-checks",
                            "title": "Project Verification Checks",
                            "description": "Live engineering verification report across BOM, stock, fits, plates, and guides.",
                            "mimeType": "application/json"
                        }
                    ]
                });
                (Some(json_rpc_ok(req_id, resources)), proto, sess)
            }

            "resources/read" => {
                let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                    return (
                        Some(json_rpc_error(
                            req_id,
                            -32602,
                            "Invalid params: missing resource 'uri'".into(),
                        )),
                        proto,
                        sess,
                    );
                };

                let payload_res: Result<String, String> = {
                    let guard = match self.session.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    match uri {
                        "bomcad://project/overview" => {
                            serde_json::to_string_pretty(&guard.overview())
                                .map_err(|e| e.to_string())
                        }
                        "bomcad://project/materials" => {
                            serde_json::to_string_pretty(&guard.parts())
                                .map_err(|e| e.to_string())
                        }
                        "bomcad://project/plates" => {
                            serde_json::to_string_pretty(&guard.plates())
                                .map_err(|e| e.to_string())
                        }
                        "bomcad://project/fits" => {
                            serde_json::to_string_pretty(&guard.fits())
                                .map_err(|e| e.to_string())
                        }
                        "bomcad://project/checks" => {
                            serde_json::to_string_pretty(&guard.checks(None))
                                .map_err(|e| e.to_string())
                        }
                        other => Err(format!("Unknown resource URI: {other}")),
                    }
                };

                match payload_res {
                    Ok(text) => (
                        Some(json_rpc_ok(
                            req_id,
                            json!({
                                "contents": [
                                    {
                                        "uri": uri,
                                        "mimeType": "application/json",
                                        "text": text
                                    }
                                ]
                            }),
                        )),
                        proto,
                        sess,
                    ),
                    Err(msg) => (Some(json_rpc_error(req_id, -32002, msg)), proto, sess),
                }
            }

            other => (
                Some(json_rpc_error(
                    req_id,
                    -32601,
                    format!("Method not found: '{other}'"),
                )),
                proto,
                sess,
            ),
        }
    }

    fn push_activity(&self, item: McpActivityItem) {
        if let Ok(mut q) = self.activity.lock() {
            q.push_front(item);
            while q.len() > MAX_ACTIVITY_ITEMS {
                q.pop_back();
            }
        }
    }
}

fn json_rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn json_rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}
