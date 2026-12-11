use crate::protocol::{DispatchOutcome, McpDispatcher};
use crate::types::{McpActivityItem, McpStatus, UiEventCallback};
use anyhow::{Context, Result};
use bomcad_project::ProjectSession;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Strict Origin validation against DNS-rebinding & cross-origin browser attacks.
///
/// Permits ONLY:
/// - absent `Origin` header (standard for CLI MCP clients like Claude Code, Codex, Antigravity, OpenCode)
/// - `null`
/// - `https://bomcad.com`
/// - `http://localhost` (with optional `:port`)
/// - `http://127.0.0.1` (with optional `:port`)
pub fn is_allowed_origin(origin: Option<&str>) -> bool {
    let Some(raw) = origin else {
        return true;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "null"
        || lower == "https://bomcad.com"
        || lower == "http://localhost"
        || lower == "http://127.0.0.1"
    {
        return true;
    }
    if let Some(port_part) = lower.strip_prefix("http://localhost:") {
        return !port_part.is_empty() && port_part.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(port_part) = lower.strip_prefix("http://127.0.0.1:") {
        return !port_part.is_empty() && port_part.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// Handle to a running loopback-only Streamable HTTP MCP server.
pub struct McpServerHandle {
    port: u16,
    shutdown: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    dispatcher: Arc<McpDispatcher>,
    accept_thread: Mutex<Option<JoinHandle<()>>>,
}

impl McpServerHandle {
    /// Bound loopback port (`127.0.0.1:<port>`).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Full Streamable HTTP endpoint URL (`http://127.0.0.1:<port>/mcp`).
    pub fn endpoint_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    /// Whether the server accept loop is currently running.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Live status snapshot including recent activity and request counters.
    pub fn status(&self) -> McpStatus {
        let running = self.running.load(Ordering::SeqCst);
        self.dispatcher.status(running, if running { self.port } else { 0 })
    }

    /// Recent activity log items (newest first, max 100).
    pub fn recent_activity(&self) -> Vec<McpActivityItem> {
        self.dispatcher.recent_activity()
    }

    /// Signals clean shutdown, unblocks the accept loop, and joins the server thread.
    pub fn stop(&self) {
        if self.shutdown.swap(true, Ordering::SeqCst) {
            // Already stopping/stopped; ensure thread is joined if still present.
            if let Ok(mut guard) = self.accept_thread.lock()
                && let Some(handle) = guard.take()
            {
                let _ = handle.join();
            }
            return;
        }
        self.running.store(false, Ordering::SeqCst);

        // Wake the blocking `TcpListener::accept()` immediately via a loopback connect.
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(250));

        if let Ok(mut guard) = self.accept_thread.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the embedded Streamable HTTP MCP server strictly on `127.0.0.1:<port>`.
/// Pass `port = 0` to let the OS assign an ephemeral free loopback port.
pub fn start_http_server(
    session: Arc<Mutex<ProjectSession>>,
    port: u16,
    ui_callback: Option<UiEventCallback>,
) -> Result<McpServerHandle> {
    let bind_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let listener = TcpListener::bind(bind_addr)
        .with_context(|| format!("Failed to bind MCP HTTP server on 127.0.0.1:{port}"))?;
    let actual_port = listener
        .local_addr()
        .context("Failed to read bound local address")?
        .port();

    let dispatcher = Arc::new(McpDispatcher::new(session, ui_callback));
    let shutdown = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));

    let accept_dispatcher = Arc::clone(&dispatcher);
    let accept_shutdown = Arc::clone(&shutdown);
    let accept_running = Arc::clone(&running);

    let join = thread::Builder::new()
        .name(format!("bomcad-mcp-http-{actual_port}"))
        .spawn(move || {
            for incoming in listener.incoming() {
                if accept_shutdown.load(Ordering::SeqCst) {
                    break;
                }
                match incoming {
                    Ok(stream) => {
                        if accept_shutdown.load(Ordering::SeqCst) {
                            break;
                        }
                        let disp = Arc::clone(&accept_dispatcher);
                        let _ = thread::Builder::new()
                            .name("bomcad-mcp-conn".to_string())
                            .spawn(move || {
                                handle_connection(stream, &disp);
                            });
                    }
                    Err(err) => {
                        if accept_shutdown.load(Ordering::SeqCst) {
                            break;
                        }
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            accept_running.store(false, Ordering::SeqCst);
        })
        .context("Failed to spawn MCP HTTP accept thread")?;

    Ok(McpServerHandle {
        port: actual_port,
        shutdown,
        running,
        dispatcher,
        accept_thread: Mutex::new(Some(join)),
    })
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

enum ParseHttpError {
    Empty,
    BadRequest(&'static str),
    PayloadTooLarge,
}

fn handle_connection(mut stream: TcpStream, dispatcher: &McpDispatcher) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_nodelay(true);

    let req = match read_http_request(&mut stream) {
        Ok(r) => r,
        Err(ParseHttpError::Empty) => return,
        Err(ParseHttpError::BadRequest(msg)) => {
            let body = format!(r#"{{"error":"{msg}"}}"#);
            let _ = write_http_response(
                &mut stream,
                400,
                "Bad Request",
                &[("Content-Type", "application/json")],
                body.as_bytes(),
            );
            return;
        }
        Err(ParseHttpError::PayloadTooLarge) => {
            let _ = write_http_response(
                &mut stream,
                413,
                "Payload Too Large",
                &[("Content-Type", "application/json")],
                br#"{"error":"Request payload exceeds 16 MiB limit"}"#,
            );
            return;
        }
    };

    let origin = req.headers.get("origin").map(String::as_str);
    if !is_allowed_origin(origin) {
        let _ = write_http_response(
            &mut stream,
            403,
            "Forbidden",
            &[("Content-Type", "application/json")],
            br#"{"error":"Forbidden origin"}"#,
        );
        return;
    }

    let mut extra_headers: Vec<(String, String)> = Vec::new();
    if let Some(allowed_origin) = origin.map(str::trim).filter(|s| !s.is_empty()) {
        extra_headers.push((
            "Access-Control-Allow-Origin".to_string(),
            allowed_origin.to_string(),
        ));
        extra_headers.push(("Vary".to_string(), "Origin".to_string()));
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("OPTIONS", "/mcp") | ("OPTIONS", "/health") => {
            extra_headers.push((
                "Access-Control-Allow-Methods".to_string(),
                "POST, GET, OPTIONS, DELETE".to_string(),
            ));
            extra_headers.push((
                "Access-Control-Allow-Headers".to_string(),
                "Content-Type, Accept, MCP-Protocol-Version, Mcp-Session-Id".to_string(),
            ));
            extra_headers.push((
                "Access-Control-Expose-Headers".to_string(),
                "MCP-Protocol-Version, Mcp-Session-Id".to_string(),
            ));
            extra_headers.push(("Access-Control-Max-Age".to_string(), "600".to_string()));
            let hdr_refs: Vec<(&str, &str)> = extra_headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let _ = write_http_response(&mut stream, 204, "No Content", &hdr_refs, &[]);
        }

        ("GET", "/health") => {
            extra_headers.push(("Content-Type".to_string(), "application/json".to_string()));
            let hdr_refs: Vec<(&str, &str)> = extra_headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let _ = write_http_response(
                &mut stream,
                200,
                "OK",
                &hdr_refs,
                br#"{"ok":true,"server":"bomcad"}"#,
            );
        }

        ("GET", "/mcp") => {
            extra_headers.push(("Allow".to_string(), "POST, OPTIONS, DELETE".to_string()));
            extra_headers.push(("Content-Type".to_string(), "application/json".to_string()));
            let hdr_refs: Vec<(&str, &str)> = extra_headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let _ = write_http_response(
                &mut stream,
                405,
                "Method Not Allowed",
                &hdr_refs,
                br#"{"error":"Method not allowed; send JSON-RPC requests via POST /mcp"}"#,
            );
        }

        ("DELETE", "/mcp") => {
            let hdr_refs: Vec<(&str, &str)> = extra_headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let _ = write_http_response(&mut stream, 204, "No Content", &hdr_refs, &[]);
        }

        ("POST", "/mcp") => {
            let proto_hdr = req
                .headers
                .get("mcp-protocol-version")
                .map(String::as_str);
            let sess_hdr = req.headers.get("mcp-session-id").map(String::as_str);

            let body_str = match std::str::from_utf8(&req.body) {
                Ok(s) => s,
                Err(_) => {
                    extra_headers.push(("Content-Type".to_string(), "application/json".to_string()));
                    let hdr_refs: Vec<(&str, &str)> = extra_headers
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let _ = write_http_response(
                        &mut stream,
                        400,
                        "Bad Request",
                        &hdr_refs,
                        br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Invalid UTF-8 body"}}"#,
                    );
                    return;
                }
            };

            extra_headers.push((
                "Access-Control-Expose-Headers".to_string(),
                "MCP-Protocol-Version, Mcp-Session-Id".to_string(),
            ));

            match dispatcher.dispatch_str(body_str, proto_hdr, sess_hdr) {
                DispatchOutcome::Accepted {
                    protocol_version,
                    session_id,
                } => {
                    extra_headers.push(("MCP-Protocol-Version".to_string(), protocol_version));
                    if let Some(sid) = session_id {
                        extra_headers.push(("Mcp-Session-Id".to_string(), sid));
                    }
                    let hdr_refs: Vec<(&str, &str)> = extra_headers
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let _ = write_http_response(&mut stream, 202, "Accepted", &hdr_refs, &[]);
                }
                DispatchOutcome::Json {
                    value,
                    protocol_version,
                    session_id,
                } => {
                    let payload = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
                    extra_headers.push(("Content-Type".to_string(), "application/json".to_string()));
                    extra_headers.push(("MCP-Protocol-Version".to_string(), protocol_version));
                    if let Some(sid) = session_id {
                        extra_headers.push(("Mcp-Session-Id".to_string(), sid));
                    }
                    let hdr_refs: Vec<(&str, &str)> = extra_headers
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let _ = write_http_response(&mut stream, 200, "OK", &hdr_refs, &payload);
                }
                DispatchOutcome::ParseError {
                    value,
                    protocol_version,
                } => {
                    let payload = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
                    extra_headers.push(("Content-Type".to_string(), "application/json".to_string()));
                    extra_headers.push(("MCP-Protocol-Version".to_string(), protocol_version));
                    let hdr_refs: Vec<(&str, &str)> = extra_headers
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let _ =
                        write_http_response(&mut stream, 400, "Bad Request", &hdr_refs, &payload);
                }
            }
        }

        _ => {
            extra_headers.push(("Content-Type".to_string(), "application/json".to_string()));
            let hdr_refs: Vec<(&str, &str)> = extra_headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let _ = write_http_response(
                &mut stream,
                404,
                "Not Found",
                &hdr_refs,
                br#"{"error":"Not found; MCP endpoint is POST /mcp"}"#,
            );
        }
    }
}

fn read_http_request(stream: &mut TcpStream) -> std::result::Result<HttpRequest, ParseHttpError> {
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&raw) {
            break pos;
        }
        if raw.len() >= MAX_HEADER_BYTES {
            return Err(ParseHttpError::BadRequest("HTTP headers too large"));
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                if raw.is_empty() {
                    return Err(ParseHttpError::Empty);
                }
                return Err(ParseHttpError::BadRequest("Incomplete HTTP request"));
            }
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(_) => return Err(ParseHttpError::Empty),
        }
    };

    let (header_bytes, sep_len) = header_end;
    let header_str = std::str::from_utf8(&raw[..header_bytes])
        .map_err(|_| ParseHttpError::BadRequest("Invalid UTF-8 in HTTP headers"))?;
    let mut lines = header_str.lines();
    let request_line = lines
        .next()
        .ok_or(ParseHttpError::BadRequest("Missing HTTP request line"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or(ParseHttpError::BadRequest("Missing HTTP method"))?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or(ParseHttpError::BadRequest("Missing HTTP path"))?;
    let path = target.split('?').next().unwrap_or(target).to_string();

    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let leftover = raw[header_bytes + sep_len..].to_vec();
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));

    let body = if is_chunked {
        read_chunked_body(stream, leftover)?
    } else if let Some(cl_str) = headers.get("content-length") {
        let content_length: usize = cl_str
            .trim()
            .parse()
            .map_err(|_| ParseHttpError::BadRequest("Invalid Content-Length"))?;
        if content_length > MAX_BODY_BYTES {
            return Err(ParseHttpError::PayloadTooLarge);
        }
        let mut body = leftover;
        if body.len() > content_length {
            body.truncate(content_length);
        } else if body.len() < content_length {
            let remaining = content_length - body.len();
            let old_len = body.len();
            body.resize(content_length, 0);
            stream
                .read_exact(&mut body[old_len..old_len + remaining])
                .map_err(|_| ParseHttpError::BadRequest("Truncated HTTP body"))?;
        }
        body
    } else {
        Vec::new()
    };

    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    for i in 0..buf.len() {
        if i + 4 <= buf.len() && &buf[i..i + 4] == b"\r\n\r\n" {
            return Some((i, 4));
        }
        if i + 2 <= buf.len() && &buf[i..i + 2] == b"\n\n" {
            return Some((i, 2));
        }
    }
    None
}

fn read_chunked_body(
    stream: &mut TcpStream,
    mut buf: Vec<u8>,
) -> std::result::Result<Vec<u8>, ParseHttpError> {
    let mut out = Vec::new();
    let mut tmp = [0u8; 4096];

    loop {
        // Ensure we have a full chunk-size line ending in \r\n (or \n).
        let (line_end, nl_len) = loop {
            if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
                break (pos, 2);
            }
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                break (pos, 1);
            }
            match stream.read(&mut tmp) {
                Ok(0) => return Err(ParseHttpError::BadRequest("Truncated chunked header")),
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(_) => return Err(ParseHttpError::BadRequest("Error reading chunked body")),
            }
            if buf.len() > MAX_HEADER_BYTES {
                return Err(ParseHttpError::BadRequest("Chunk header too long"));
            }
        };

        let size_line = std::str::from_utf8(&buf[..line_end])
            .map_err(|_| ParseHttpError::BadRequest("Invalid chunk size line"))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_size = usize::from_str_radix(size_line, 16)
            .map_err(|_| ParseHttpError::BadRequest("Invalid hex chunk size"))?;
        buf.drain(..line_end + nl_len);

        if chunk_size == 0 {
            break;
        }
        if out.len().saturating_add(chunk_size) > MAX_BODY_BYTES {
            return Err(ParseHttpError::PayloadTooLarge);
        }

        // Need chunk_size bytes + trailing CRLF.
        while buf.len() < chunk_size + 2 {
            match stream.read(&mut tmp) {
                Ok(0) => {
                    if buf.len() >= chunk_size {
                        break;
                    }
                    return Err(ParseHttpError::BadRequest("Truncated chunk payload"));
                }
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(_) => return Err(ParseHttpError::BadRequest("Error reading chunk payload")),
            }
        }

        out.extend_from_slice(&buf[..chunk_size]);
        buf.drain(..chunk_size);
        if buf.starts_with(b"\r\n") {
            buf.drain(..2);
        } else if buf.starts_with(b"\n") {
            buf.drain(..1);
        }
    }

    Ok(out)
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}
