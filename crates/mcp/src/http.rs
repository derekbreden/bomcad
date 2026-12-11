//! The loopback HTTP transport (Streamable HTTP of 2026-07-28, 2025-11-25 and 2025-06-18) on
//! `std::net`, one bounded pool of threads, nothing async.
//!
//! - Listens on 127.0.0.1 only. A request whose `Host` is not `127.0.0.1:<port>` or
//!   `localhost:<port>` is refused with 403, and so is every request with an `Origin` header
//!   (`null` included): agent apps send none, and a browser always does.
//! - Every request carries the connection's token, as `Authorization: Bearer <token>` or as
//!   the first path segment (`/<token>/mcp`). Without it the answer is a bare 401.
//! - The endpoint is `/mcp` (with the header) or `/<token>/mcp`. POST carries one JSON-RPC
//!   message and is answered with one JSON object; there are no server-to-client streams, so
//!   GET is 405. A legacy session begins with `initialize`, gets a random `Mcp-Session-Id`,
//!   and ends on DELETE; a 2026-07-28 request has no session and must carry
//!   `MCP-Protocol-Version`, `Mcp-Method` and (for `tools/call`) `Mcp-Name` matching its body.
//! - Each request must arrive whole within [`Limits::read_timeout`] and fit
//!   [`Limits::max_head`] and [`Limits::max_body`]; at most [`Limits::max_connections`] are
//!   open at once, served by [`Limits::workers`] threads. Every response closes its connection.

use crate::server::{
    self, Fault, HEADER_MISMATCH, INVALID_REQUEST, LEGACY, Message, Server, Transport,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// How much one request and the server as a whole may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most bytes of a request line and headers.
    pub max_head: usize,
    /// The most bytes of a request body.
    pub max_body: usize,
    /// The longest a whole request may take to arrive.
    pub read_timeout: Duration,
    /// The most connections open at once; one more is answered 503 and closed.
    pub max_connections: usize,
    /// Threads that serve connections.
    pub workers: usize,
    /// The most legacy sessions kept; starting one more ends the least recently used.
    pub max_sessions: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_head: 16 << 10,
            max_body: 1 << 20,
            read_timeout: Duration::from_secs(10),
            max_connections: 32,
            workers: 8,
            max_sessions: 64,
        }
    }
}

/// Where and how to listen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpConfig {
    /// The port on 127.0.0.1; 0 lets the system choose (see [`HttpServer::port`]).
    pub port: u16,
    /// The connection's secret: at least 128 bits, as 32 or more hex digits or 22 or more of
    /// `A-Z a-z 0-9 - _`. [`generate_token`] makes one.
    pub token: String,
    pub limits: Limits,
}

/// A fresh token: 256 random bits as 64 hex digits.
pub fn generate_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(format!("no random bytes from the system: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn check_token(token: &str) -> Result<(), String> {
    if !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err("the token may hold only A-Z a-z 0-9 - _".to_owned());
    }
    let bits = if token.bytes().all(|b| b.is_ascii_hexdigit()) { token.len() * 4 } else { token.len() * 6 };
    if bits < 128 {
        return Err(format!("the token holds at most {bits} bits; it needs at least 128 (generate_token makes one)"));
    }
    Ok(())
}

/// A running loopback server. Stops when [`HttpServer::stop`] is called or it is dropped.
pub struct HttpServer {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

struct Shared {
    server: Server,
    token: Vec<u8>,
    port: u16,
    limits: Limits,
    stopping: AtomicBool,
    open: AtomicUsize,
    next: AtomicU64,
    live: Mutex<HashMap<u64, TcpStream>>,
    sessions: Mutex<Sessions>,
}

impl HttpServer {
    /// Binds 127.0.0.1:`config.port` and starts serving `server`. Refuses a weak token, limits
    /// of zero, or a port in use.
    pub fn start(server: Server, config: HttpConfig) -> io::Result<HttpServer> {
        check_token(&config.token).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let limits = config.limits;
        if limits.workers == 0 || limits.max_connections < limits.workers || limits.max_body == 0 || limits.max_sessions == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "limits need at least one worker, at least as many connections as workers, a body size and a session",
            ));
        }
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, config.port)))?;
        // The accept loop polls, so stop ends it even where the process may not connect to itself
        // (a sandboxed app that may listen but not connect).
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared {
            server,
            token: config.token.into_bytes(),
            port,
            limits,
            stopping: AtomicBool::new(false),
            open: AtomicUsize::new(0),
            next: AtomicU64::new(0),
            live: Mutex::new(HashMap::new()),
            sessions: Mutex::new(Sessions::default()),
        });
        let (sender, receiver) = mpsc::sync_channel::<(u64, TcpStream)>(limits.max_connections);
        let receiver = Arc::new(Mutex::new(receiver));
        let mut threads = Vec::with_capacity(limits.workers + 1);
        for n in 0..limits.workers {
            let shared = shared.clone();
            let receiver = receiver.clone();
            threads.push(thread::Builder::new().name(format!("bomcad-mcp-{n}")).spawn(move || {
                loop {
                    let next = receiver.lock().unwrap().recv();
                    let Ok((id, stream)) = next else { return };
                    if !shared.stopping.load(Ordering::SeqCst) {
                        serve_connection(&shared, stream);
                    }
                    shared.live.lock().unwrap().remove(&id);
                    shared.open.fetch_sub(1, Ordering::SeqCst);
                }
            })?);
        }
        let accept = shared.clone();
        threads.push(thread::Builder::new().name("bomcad-mcp-accept".to_owned()).spawn(move || {
            for stream in listener.incoming() {
                if accept.stopping.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(stream) = stream else {
                    thread::sleep(Duration::from_millis(20));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                if accept.open.load(Ordering::SeqCst) >= accept.limits.max_connections {
                    refuse_busy(stream);
                    continue;
                }
                let id = accept.next.fetch_add(1, Ordering::SeqCst);
                if let Ok(copy) = stream.try_clone() {
                    accept.live.lock().unwrap().insert(id, copy);
                }
                accept.open.fetch_add(1, Ordering::SeqCst);
                if sender.send((id, stream)).is_err() {
                    return;
                }
            }
        })?);
        Ok(HttpServer { shared, threads })
    }

    /// The port actually bound.
    pub fn port(&self) -> u16 {
        self.shared.port
    }

    /// Stops listening, stops reading every open connection, and returns when every thread
    /// has ended. A tool call in progress finishes and its answer is sent first.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        if self.threads.is_empty() {
            return;
        }
        self.shared.stopping.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, self.shared.port)), Duration::from_secs(1));
        let accept = self.threads.pop();
        if let Some(accept) = accept {
            let _ = accept.join();
        }
        for stream in self.shared.live.lock().unwrap().values() {
            let _ = stream.shutdown(Shutdown::Read);
        }
        for worker in self.threads.drain(..) {
            let _ = worker.join();
        }
        self.shared.sessions.lock().unwrap().map.clear();
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.halt();
    }
}

fn refuse_busy(stream: TcpStream) {
    let _ = stream.set_nonblocking(true);
    let _ = (&stream).write_all(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = stream.shutdown(Shutdown::Both);
}

/// Legacy sessions by id, with a use counter for choosing which to end when full.
#[derive(Default)]
struct Sessions {
    map: HashMap<String, (&'static str, u64)>,
    clock: u64,
}

impl Sessions {
    fn start(&mut self, version: &'static str, max: usize) -> io::Result<String> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        while self.map.len() >= max {
            let oldest = self.map.iter().min_by_key(|(_, (_, used))| *used).map(|(id, _)| id.clone());
            match oldest {
                Some(oldest) => self.map.remove(&oldest),
                None => break,
            };
        }
        self.clock += 1;
        self.map.insert(id.clone(), (version, self.clock));
        Ok(id)
    }

    fn touch(&mut self, id: &str) -> Option<&'static str> {
        self.clock += 1;
        let clock = self.clock;
        self.map.get_mut(id).map(|(version, used)| {
            *used = clock;
            *version
        })
    }
}

/// A request line and headers, names lower-cased.
struct Head {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn get(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(n, _)| n == name).count()
    }
}

struct Response {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Response {
    fn bare(status: u16) -> Response {
        Response { status, headers: Vec::new(), body: Vec::new() }
    }

    fn json(status: u16, body: &Value) -> Response {
        Response {
            status,
            headers: vec![("Content-Type", "application/json".to_owned())],
            body: body.to_string().into_bytes(),
        }
    }

    fn fault(fault: Fault, id: Option<&Value>) -> Response {
        Response::json(fault.status, &fault.to_json(id))
    }

    fn header(mut self, name: &'static str, value: String) -> Response {
        self.headers.push((name, value));
        self
    }
}

enum WireError {
    Timeout,
    TooLarge(u16),
    Malformed(String),
    Gone,
}

/// Bytes of one connection, read against a deadline.
struct Wire {
    stream: TcpStream,
    buffer: Vec<u8>,
    start: usize,
    deadline: Instant,
}

impl Wire {
    fn more(&mut self) -> Result<(), WireError> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(WireError::Timeout);
        }
        self.stream.set_read_timeout(Some(left)).map_err(|_| WireError::Gone)?;
        let mut chunk = [0u8; 8192];
        match self.stream.read(&mut chunk) {
            Ok(0) => Err(WireError::Gone),
            Ok(n) => {
                self.buffer.extend_from_slice(&chunk[..n]);
                Ok(())
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Err(WireError::Timeout),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(()),
            Err(_) => Err(WireError::Gone),
        }
    }

    fn available(&self) -> &[u8] {
        &self.buffer[self.start..]
    }

    fn head(&mut self, max: usize) -> Result<Head, WireError> {
        loop {
            if let Some(end) = find(self.available(), b"\r\n\r\n") {
                if end > max {
                    return Err(WireError::TooLarge(431));
                }
                let text = self.available()[..end].to_vec();
                self.start += end + 4;
                return parse_head(&text);
            }
            if self.available().len() > max {
                return Err(WireError::TooLarge(431));
            }
            self.more()?;
        }
    }

    fn line(&mut self, max: usize) -> Result<Vec<u8>, WireError> {
        loop {
            if let Some(end) = find(self.available(), b"\r\n") {
                let line = self.available()[..end].to_vec();
                self.start += end + 2;
                return Ok(line);
            }
            if self.available().len() > max {
                return Err(WireError::Malformed("a chunk line is too long".to_owned()));
            }
            self.more()?;
        }
    }

    fn take(&mut self, count: usize) -> Result<Vec<u8>, WireError> {
        while self.available().len() < count {
            self.more()?;
        }
        let out = self.available()[..count].to_vec();
        self.start += count;
        Ok(out)
    }

    fn body(&mut self, head: &Head, max: usize) -> Result<Vec<u8>, WireError> {
        let chunked = match head.get("transfer-encoding") {
            None => false,
            Some(te) if te.eq_ignore_ascii_case("chunked") && head.count("transfer-encoding") == 1 => true,
            Some(_) => return Err(WireError::Malformed("only Transfer-Encoding: chunked is accepted".to_owned())),
        };
        if chunked {
            if head.get("content-length").is_some() {
                return Err(WireError::Malformed("a request may not carry both Content-Length and Transfer-Encoding".to_owned()));
            }
            let mut body = Vec::new();
            loop {
                let line = self.line(64)?;
                let size = std::str::from_utf8(&line)
                    .ok()
                    .map(|l| l.split(';').next().unwrap_or("").trim())
                    .and_then(|hex| usize::from_str_radix(hex, 16).ok())
                    .ok_or_else(|| WireError::Malformed("a chunk size is not hexadecimal".to_owned()))?;
                if body.len() + size > max {
                    return Err(WireError::TooLarge(413));
                }
                if size == 0 {
                    loop {
                        if self.line(1024)?.is_empty() {
                            return Ok(body);
                        }
                    }
                }
                body.extend(self.take(size)?);
                if !self.take(2)?.eq(b"\r\n") {
                    return Err(WireError::Malformed("a chunk does not end with CRLF".to_owned()));
                }
            }
        }
        let lengths: Vec<&str> = head.headers.iter().filter(|(n, _)| n == "content-length").map(|(_, v)| v.as_str()).collect();
        let length = match lengths.as_slice() {
            [] => return Err(WireError::Malformed("a POST needs Content-Length".to_owned())),
            [one] => one.parse::<usize>().map_err(|_| WireError::Malformed("Content-Length is not a number".to_owned()))?,
            _ => return Err(WireError::Malformed("Content-Length is given more than once".to_owned())),
        };
        if length > max {
            return Err(WireError::TooLarge(413));
        }
        self.take(length)
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_head(bytes: &[u8]) -> Result<Head, WireError> {
    let malformed = |what: &str| WireError::Malformed(what.to_owned());
    let text = std::str::from_utf8(bytes).map_err(|_| malformed("the request head is not text"))?;
    let mut lines = text.split("\r\n");
    let request = lines.next().unwrap_or("");
    let mut parts = request.split(' ');
    let (Some(method), Some(target), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(malformed("the request line is not METHOD TARGET VERSION"));
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(malformed("only HTTP/1.1 and HTTP/1.0 are spoken"));
    }
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) || !target.starts_with('/') {
        return Err(malformed("the request line is not METHOD /path VERSION"));
    }
    let mut headers = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(malformed("a header line has no colon"));
        };
        let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        if name.is_empty() || !name.bytes().all(token) {
            return Err(malformed("a header name is not a token"));
        }
        let value = value.trim_matches(|c| c == ' ' || c == '\t');
        if !value.bytes().all(|b| b == b'\t' || (0x20..0x7f).contains(&b)) {
            return Err(malformed("a header value holds characters outside visible ASCII"));
        }
        headers.push((name.to_ascii_lowercase(), value.to_owned()));
        if headers.len() > 100 {
            return Err(WireError::TooLarge(431));
        }
    }
    Ok(Head { method: method.to_owned(), target: target.to_owned(), headers })
}

fn serve_connection(shared: &Shared, stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(shared.limits.read_timeout));
    let mut wire = Wire { stream, buffer: Vec::new(), start: 0, deadline: Instant::now() + shared.limits.read_timeout };
    let response = match wire.head(shared.limits.max_head) {
        Ok(head) => route(shared, &mut wire, &head),
        Err(error) => match failure(error) {
            Some(response) => response,
            None => return,
        },
    };
    let mut out = Vec::with_capacity(256 + response.body.len());
    out.extend_from_slice(format!("HTTP/1.1 {} {}\r\n", response.status, reason(response.status)).as_bytes());
    for (name, value) in &response.headers {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(
        format!("Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", response.body.len()).as_bytes(),
    );
    out.extend_from_slice(&response.body);
    if wire.stream.write_all(&out).is_err() {
        return;
    }
    let _ = wire.stream.flush();
    let _ = wire.stream.shutdown(Shutdown::Write);
    // Closing with unread bytes would reset the connection, and the client could lose the
    // answer; read what it still sends, briefly.
    let until = Instant::now() + Duration::from_millis(250);
    let mut sink = [0u8; 8192];
    let mut drained = 0;
    while drained < 256 << 10 {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || wire.stream.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match wire.stream.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
}

fn failure(error: WireError) -> Option<Response> {
    match error {
        WireError::Timeout => Some(Response::bare(408)),
        WireError::TooLarge(status) => Some(Response::bare(status)),
        WireError::Malformed(why) => Some(Response::json(400, &Fault::new(INVALID_REQUEST, &format!("Bad HTTP request: {why}")).to_json(None))),
        WireError::Gone => None,
    }
}

/// Compares in time that depends only on the length of `expected`.
fn same_secret(given: &[u8], expected: &[u8]) -> bool {
    let mut difference = u8::from(given.len() != expected.len());
    for (i, e) in expected.iter().enumerate() {
        difference |= given.get(i).copied().unwrap_or(!e) ^ e;
    }
    std::hint::black_box(difference) == 0
}

fn route(shared: &Shared, wire: &mut Wire, head: &Head) -> Response {
    if head.get("origin").is_some() {
        return Response::bare(403);
    }
    let host_ok = head.count("host") == 1
        && head.get("host").is_some_and(|host| {
            let host = host.to_ascii_lowercase();
            host == format!("127.0.0.1:{}", shared.port) || host == format!("localhost:{}", shared.port)
        });
    if !host_ok {
        return Response::bare(403);
    }
    let path = head.target.as_str();
    let segments: Vec<&str> = path[1..].split('/').collect();
    let path_token = match segments.as_slice() {
        [token, "mcp"] => Some(*token),
        _ => None,
    };
    let bearer = match head.count("authorization") {
        0 => None,
        1 => match head.get("authorization").and_then(|v| v.split_once(' ')) {
            Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") => Some(token.trim()),
            _ => return Response::bare(401),
        },
        _ => return Response::bare(401),
    };
    let bearer_ok = bearer.map(|t| same_secret(t.as_bytes(), &shared.token));
    let path_ok = path_token.map(|t| same_secret(t.as_bytes(), &shared.token));
    let authorized = bearer_ok != Some(false) && path_ok != Some(false) && (bearer_ok == Some(true) || path_ok == Some(true));
    if !authorized {
        return Response::bare(401);
    }
    if path != "/mcp" && path_token.is_none() {
        return Response::bare(404);
    }
    match head.method.as_str() {
        "POST" => post(shared, wire, head),
        "DELETE" => delete(shared, head),
        _ => Response::bare(405).header("Allow", "POST, DELETE".to_owned()),
    }
}

fn delete(shared: &Shared, head: &Head) -> Response {
    let Some(id) = head.get("mcp-session-id") else {
        return Response::fault(Fault::new(INVALID_REQUEST, "DELETE ends a session; it needs the Mcp-Session-Id header"), None);
    };
    match shared.sessions.lock().unwrap().map.remove(id) {
        Some(_) => Response::bare(204),
        None => Response::bare(404),
    }
}

fn media_type(value: &str) -> String {
    value.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

fn post(shared: &Shared, wire: &mut Wire, head: &Head) -> Response {
    let content_type = head.get("content-type").unwrap_or("");
    if media_type(content_type) != "application/json" {
        let fault = Fault::new(INVALID_REQUEST, "a POST carries one JSON-RPC message as Content-Type: application/json");
        return Response::fault(fault.status(415), None);
    }
    if let Some(accept) = head.get("accept") {
        let takes_json = accept.split(',').map(media_type).any(|t| t == "application/json" || t == "application/*" || t == "*/*");
        if !takes_json {
            let fault = Fault::new(INVALID_REQUEST, "every answer is application/json; Accept must allow it");
            return Response::fault(fault.status(406), None);
        }
    }
    if head.get("expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue")) {
        let _ = wire.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    let body = match wire.body(head, shared.limits.max_body) {
        Ok(body) => body,
        Err(error) => return failure(error).unwrap_or_else(|| Response::bare(400)),
    };
    let message = match server::parse(&body) {
        Ok(message) => message,
        Err(unreadable) => return Response::fault(unreadable.fault.status(400), unreadable.id.as_ref()),
    };
    let session = head.get("mcp-session-id");
    match message {
        Message::Response => {
            Response::fault(Fault::new(INVALID_REQUEST, "this server sends no requests, so it accepts no responses"), None)
        }
        Message::Notification { .. } => match session {
            Some(id) if shared.sessions.lock().unwrap().touch(id).is_none() => Response::bare(404),
            _ => Response::bare(202),
        },
        Message::Request { id, method, params } => {
            let answered = match session {
                Some(session) => in_session(shared, head, session, &method, params.as_ref()),
                None if method == "initialize" => return initialize(shared, &id, params.as_ref()),
                None => modern(shared, head, &method, params.as_ref()),
            };
            match answered {
                Ok(result) => Response::json(200, &server::success(&id, result)),
                Err(fault) => Response::fault(fault, Some(&id)),
            }
        }
    }
}

fn initialize(shared: &Shared, id: &Value, params: Option<&serde_json::Map<String, Value>>) -> Response {
    let (version, result) = match shared.server.initialize(params) {
        Ok(answer) => answer,
        Err(fault) => return Response::fault(fault, Some(id)),
    };
    match shared.sessions.lock().unwrap().start(version, shared.limits.max_sessions) {
        Ok(session) => Response::json(200, &server::success(id, result)).header("Mcp-Session-Id", session),
        Err(_) => Response::bare(500),
    }
}

fn in_session(
    shared: &Shared,
    head: &Head,
    session: &str,
    method: &str,
    params: Option<&serde_json::Map<String, Value>>,
) -> Result<Value, Fault> {
    let Some(version) = shared.sessions.lock().unwrap().touch(session) else {
        return Err(Fault::new(INVALID_REQUEST, "no such session; send initialize to start a new one").status(404));
    };
    if let Some(named) = head.get("mcp-protocol-version")
        && named != version {
            return Err(Fault::new(
                INVALID_REQUEST,
                &format!("MCP-Protocol-Version is {named}, but this session speaks {version}"),
            )
            .status(400));
        }
    shared.server.legacy(method, params, Transport::Http)
}

fn mismatch(message: String) -> Fault {
    Fault::new(HEADER_MISMATCH, &message)
}

fn modern(shared: &Shared, head: &Head, method: &str, params: Option<&serde_json::Map<String, Value>>) -> Result<Value, Fault> {
    let Some(named) = head.get("mcp-protocol-version") else {
        return Err(mismatch(format!(
            "Header mismatch: MCP-Protocol-Version is required (or begin a {} session with initialize)",
            LEGACY.join(" or ")
        )));
    };
    if LEGACY.contains(&named) {
        return Err(Fault::new(
            INVALID_REQUEST,
            &format!("a {named} request carries the Mcp-Session-Id that initialize returned"),
        )
        .status(400));
    }
    let version = server::meta_version(params)?;
    if named != version {
        return Err(mismatch(format!(
            "Header mismatch: MCP-Protocol-Version header value '{named}' does not match body value '{version}'"
        )));
    }
    if version != server::MODERN {
        return Err(server::unsupported(&version));
    }
    match head.get("mcp-method") {
        None => return Err(mismatch("Header mismatch: Mcp-Method is required".to_owned())),
        Some(m) if m != method => {
            return Err(mismatch(format!("Header mismatch: Mcp-Method header value '{m}' does not match body value '{method}'")));
        }
        Some(_) => {}
    }
    let named_field = match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    };
    if let Some(field) = named_field {
        let body = params.and_then(|p| p.get(field)).and_then(Value::as_str);
        let header = head.get("mcp-name").map(server::header_text);
        match header {
            None => return Err(mismatch("Header mismatch: Mcp-Name is required for this method".to_owned())),
            Some(None) => return Err(mismatch("Header mismatch: Mcp-Name is not valid base64".to_owned())),
            Some(Some(name)) if Some(name.as_str()) != body => {
                return Err(mismatch(format!(
                    "Header mismatch: Mcp-Name header value '{name}' does not match body value '{}'",
                    body.unwrap_or("")
                )));
            }
            Some(Some(_)) => {}
        }
    }
    shared.server.modern(method, params.unwrap_or(&Default::default()), Transport::Http)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_need_128_bits() {
        assert!(check_token(&"a".repeat(32)).is_ok());
        assert!(check_token(&"a".repeat(31)).is_err());
        assert!(check_token("Zx9_Zx9-Zx9_Zx9-Zx9_Zx").is_ok());
        assert!(check_token("short").is_err());
        assert!(check_token(&format!("{}/", "a".repeat(40))).is_err());
        let token = generate_token().unwrap();
        assert_eq!(token.len(), 64);
        assert!(check_token(&token).is_ok());
        assert_ne!(token, generate_token().unwrap());
    }

    #[test]
    fn compares_secrets_whole() {
        assert!(same_secret(b"abcd", b"abcd"));
        assert!(!same_secret(b"abce", b"abcd"));
        assert!(!same_secret(b"abc", b"abcd"));
        assert!(!same_secret(b"abcde", b"abcd"));
        assert!(!same_secret(b"", b"abcd"));
    }
}
