//! In-process and self-hostable coordinator relay speaking the exact Section 2 protocol.
//!
//! Endpoints:
//! - `GET /v1/health` -> `200 OK` JSON `{"ok":true,"service":"bomcad-relay","version":1}`
//! - `WS /v1/host/<host_id>` -> authenticated host uplink multiplexing `[cid: u32 BE][kind: u8][payload]`
//! - `WS /v1/client/<host_id>` -> opaque binary client channel
//! - Optional static HTTP file serving when `static_dir` is provided.

use crate::crypto::{constant_time_eq, valid_host_id};
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::HashMap,
    io::{self, Cursor},
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch},
};
use tokio_tungstenite::{
    accept_async_with_config,
    tungstenite::{
        Message,
        protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode},
    },
};

pub const RELAY_OPEN: u8 = 0x01;
pub const RELAY_DATA: u8 = 0x02;
pub const RELAY_CLOSE: u8 = 0x03;
pub const RELAY_PING: u8 = 0x04;
pub const RELAY_PONG: u8 = 0x05;

pub const CLOSE_LAPTOP_OFFLINE: u16 = 4004;
pub const CLOSE_REVOKED: u16 = 4001;

const MAX_HTTP_HEAD: usize = 16 * 1024;
const MAX_WS_MESSAGE: usize = 4 * 1024 * 1024;

pub fn encode_relay_frame(cid: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.extend_from_slice(&cid.to_be_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    out
}

pub fn decode_relay_frame(bytes: &[u8]) -> Option<(u32, u8, &[u8])> {
    if bytes.len() < 5 {
        return None;
    }
    let cid = u32::from_be_bytes(bytes[..4].try_into().ok()?);
    let kind = bytes[4];
    Some((cid, kind, &bytes[5..]))
}

#[derive(Debug)]
enum ClientCmd {
    Data(Vec<u8>),
    Close(u16, &'static str),
}

struct Room {
    generation: u64,
    room_auth: String,
    host_tx: mpsc::UnboundedSender<Vec<u8>>,
    next_cid: u32,
    clients: HashMap<u32, mpsc::UnboundedSender<ClientCmd>>,
}

struct RelayState {
    rooms: Mutex<HashMap<String, Room>>,
    next_gen: AtomicU64,
    static_dir: Option<PathBuf>,
}

impl RelayState {
    fn new(static_dir: Option<PathBuf>) -> Self {
        let canonical_static = static_dir.and_then(|d| d.canonicalize().ok());
        Self { rooms: Mutex::new(HashMap::new()), next_gen: AtomicU64::new(1), static_dir: canonical_static }
    }
}

/// Running local/self-hosted coordinator relay handle.
pub struct LocalRelay {
    addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
}

impl LocalRelay {
    /// Binds `bind_addr` and spawns the relay accept loop on the current Tokio runtime.
    pub async fn start(bind_addr: SocketAddr, static_dir: Option<PathBuf>) -> Result<Self> {
        let listener = TcpListener::bind(bind_addr)
            .await
            .with_context(|| format!("bind relay on {bind_addr}"))?;
        let addr = listener.local_addr().context("relay local_addr")?;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let state = Arc::new(RelayState::new(static_dir));

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _peer)) => {
                                let state = state.clone();
                                let stop = shutdown_rx.clone();
                                tokio::spawn(async move {
                                    let _ = handle_connection(stream, state, stop).await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                            }
                        }
                    }
                }
            }
            // Close all connected hosts & clients on relay stop.
            let mut rooms = state.rooms.lock().unwrap_or_else(|e| e.into_inner());
            for (_, room) in rooms.drain() {
                for (_, client_tx) in room.clients {
                    let _ = client_tx.send(ClientCmd::Close(CLOSE_LAPTOP_OFFLINE, "laptop_offline"));
                }
            }
        });

        Ok(Self { addr, shutdown_tx })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn ws_url(&self) -> String {
        let host = if self.addr.ip().is_unspecified() {
            "127.0.0.1".to_owned()
        } else {
            self.addr.ip().to_string()
        };
        format!("ws://{host}:{}", self.addr.port())
    }

    pub fn http_url(&self) -> String {
        let host = if self.addr.ip().is_unspecified() {
            "127.0.0.1".to_owned()
        } else {
            self.addr.ip().to_string()
        };
        format!("http://{host}:{}", self.addr.port())
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for LocalRelay {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Replays already-read HTTP request header bytes before delegating reads to `TcpStream`.
struct PrefixedStream {
    prefix: Cursor<Vec<u8>>,
    inner: TcpStream,
}

impl PrefixedStream {
    fn new(prefix: Vec<u8>, inner: TcpStream) -> Self {
        Self { prefix: Cursor::new(prefix), inner }
    }
}

impl AsyncRead for PrefixedStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let pos = self.prefix.position() as usize;
        let data = self.prefix.get_ref();
        if pos < data.len() {
            let remaining = &data[pos..];
            let n = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..n]);
            self.prefix.set_position((pos + n) as u64);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

struct ParsedRequest {
    method: String,
    path: String,
    query: Option<String>,
    headers: HashMap<String, String>,
}

fn parse_http_head(raw: &[u8]) -> Option<ParsedRequest> {
    let text = std::str::from_utf8(raw).ok()?;
    let mut lines = text.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
        None => (target.to_owned(), None),
    };
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    Some(ParsedRequest { method, path, query, headers })
}

async fn read_http_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let _ = pos;
            return Ok(buf);
        }
        if buf.len() >= MAX_HTTP_HEAD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "HTTP header too large"));
        }
        let n = tokio::time::timeout_at(deadline, stream.read(&mut chunk))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "HTTP header timeout"))??;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF reading HTTP header"));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8], cors: bool) -> io::Result<()> {
    let cors_hdr = if cors {
        "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, OPTIONS\r\nAccess-Control-Allow-Headers: Authorization, Content-Type\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{cors_hdr}Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    let _ = stream.shutdown().await;
    Ok(())
}

fn ws_config() -> WebSocketConfig {
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(MAX_WS_MESSAGE);
    cfg.max_frame_size = Some(MAX_WS_MESSAGE);
    cfg
}

async fn handle_connection(mut stream: TcpStream, state: Arc<RelayState>, stop: watch::Receiver<bool>) -> Result<()> {
    let _ = stream.set_nodelay(true);
    let head_bytes = read_http_head(&mut stream).await?;
    let Some(req) = parse_http_head(&head_bytes) else {
        let _ = write_http_response(&mut stream, "400 Bad Request", "text/plain", b"bad request", false).await;
        return Ok(());
    };

    let is_ws = req
        .headers
        .get("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_ws {
        if let Some(host_id) = req.path.strip_prefix("/v1/host/").map(str::to_owned) {
            return handle_host_ws(stream, head_bytes, req, host_id, state, stop).await;
        }
        if let Some(host_id) = req.path.strip_prefix("/v1/client/").map(str::to_owned) {
            return handle_client_ws(stream, head_bytes, host_id, state, stop).await;
        }
        let _ = write_http_response(&mut stream, "404 Not Found", "text/plain", b"not found", false).await;
        return Ok(());
    }

    if req.method.eq_ignore_ascii_case("OPTIONS") {
        let _ = write_http_response(&mut stream, "204 No Content", "text/plain", b"", true).await;
        return Ok(());
    }

    if req.method.eq_ignore_ascii_case("GET") && req.path == "/v1/health" {
        let body = br#"{"ok":true,"service":"bomcad-relay","version":1}"#;
        let _ = write_http_response(&mut stream, "200 OK", "application/json; charset=utf-8", body, true).await;
        return Ok(());
    }

    if req.method.eq_ignore_ascii_case("GET")
        && let Some(root) = &state.static_dir
    {
        return serve_static(&mut stream, root, &req.path).await;
    }

    let _ = write_http_response(&mut stream, "404 Not Found", "text/plain", b"not found", true).await;
    Ok(())
}

fn extract_room_auth(req: &ParsedRequest) -> Option<String> {
    if let Some(auth) = req.headers.get("authorization") {
        let trimmed = auth.trim();
        if let Some(token) = trimmed.strip_prefix("Bearer ").or_else(|| trimmed.strip_prefix("bearer ")) {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token.to_owned());
            }
        }
    }
    if let Some(query) = &req.query {
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=')
                && k == "auth"
            {
                let decoded = percent_decode(v);
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
        }
    }
    None
}

async fn handle_host_ws(
    mut stream: TcpStream,
    head_bytes: Vec<u8>,
    req: ParsedRequest,
    host_id: String,
    state: Arc<RelayState>,
    mut stop: watch::Receiver<bool>,
) -> Result<()> {
    if !valid_host_id(&host_id) {
        let _ = write_http_response(&mut stream, "400 Bad Request", "text/plain", b"invalid host_id", false).await;
        return Ok(());
    }
    let Some(room_auth) = extract_room_auth(&req) else {
        let _ = write_http_response(&mut stream, "401 Unauthorized", "text/plain", b"missing room auth", false).await;
        return Ok(());
    };

    // Pre-check room ownership before upgrading to WebSocket.
    let auth_mismatch = {
        let rooms = state.rooms.lock().unwrap_or_else(|e| e.into_inner());
        rooms
            .get(&host_id)
            .is_some_and(|existing| !constant_time_eq(existing.room_auth.as_bytes(), room_auth.as_bytes()))
    };
    if auth_mismatch {
        let _ = write_http_response(&mut stream, "403 Forbidden", "text/plain", b"room auth mismatch", false).await;
        return Ok(());
    }

    let ws = accept_async_with_config(PrefixedStream::new(head_bytes, stream), Some(ws_config())).await?;
    let (mut ws_sink, mut ws_stream) = ws.split();
    let (host_tx, mut host_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let generation = state.next_gen.fetch_add(1, Ordering::Relaxed);

    // Register room; re-check room_auth under lock to prevent races.
    let register_result: std::result::Result<Vec<mpsc::UnboundedSender<ClientCmd>>, ()> = {
        let mut rooms = state.rooms.lock().unwrap_or_else(|e| e.into_inner());
        if rooms
            .get(&host_id)
            .is_some_and(|existing| !constant_time_eq(existing.room_auth.as_bytes(), room_auth.as_bytes()))
        {
            Err(())
        } else {
            let old = rooms.insert(
                host_id.clone(),
                Room { generation, room_auth, host_tx: host_tx.clone(), next_cid: 1, clients: HashMap::new() },
            );
            Ok(old.map(|r| r.clients.into_values().collect()).unwrap_or_default())
        }
    };
    let replaced_clients = match register_result {
        Ok(clients) => clients,
        Err(()) => {
            let _ = ws_sink
                .send(Message::Close(Some(CloseFrame { code: CloseCode::from(4003), reason: "forbidden".into() })))
                .await;
            return Ok(());
        }
    };

    for client_tx in replaced_clients {
        let _ = client_tx.send(ClientCmd::Close(CLOSE_LAPTOP_OFFLINE, "laptop_offline"));
    }

    let writer = tokio::spawn(async move {
        while let Some(frame) = host_rx.recv().await {
            if ws_sink.send(Message::Binary(frame.into())).await.is_err() {
                break;
            }
        }
        let _ = ws_sink.close().await;
    });

    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => {
                if *stop.borrow() {
                    break;
                }
            }
            next = ws_stream.next() => {
                let Some(Ok(msg)) = next else { break };
                match msg {
                    Message::Binary(bytes) => {
                        let Some((cid, kind, payload)) = decode_relay_frame(&bytes) else { continue };
                        match kind {
                            RELAY_DATA => {
                                let client_tx = {
                                    let rooms = state.rooms.lock().unwrap_or_else(|e| e.into_inner());
                                    rooms.get(&host_id).filter(|r| r.generation == generation).and_then(|r| r.clients.get(&cid).cloned())
                                };
                                if let Some(tx) = client_tx {
                                    let _ = tx.send(ClientCmd::Data(payload.to_vec()));
                                }
                            }
                            RELAY_CLOSE => {
                                let code = if payload.len() >= 2 {
                                    u16::from_be_bytes([payload[0], payload[1]])
                                } else {
                                    1000
                                };
                                let client_tx = {
                                    let mut rooms = state.rooms.lock().unwrap_or_else(|e| e.into_inner());
                                    rooms.get_mut(&host_id).filter(|r| r.generation == generation).and_then(|r| r.clients.remove(&cid))
                                };
                                if let Some(tx) = client_tx {
                                    let reason = if code == CLOSE_REVOKED { "revoked" } else { "" };
                                    let _ = tx.send(ClientCmd::Close(code, reason));
                                }
                            }
                            RELAY_PING => {
                                let _ = host_tx.send(encode_relay_frame(0, RELAY_PONG, &[]));
                            }
                            RELAY_PONG => {}
                            _ => {}
                        }
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) | Message::Text(_) | Message::Frame(_) => {}
                }
            }
        }
    }

    writer.abort();

    // Only clean up room if our generation is still the active host.
    let orphaned_clients: Vec<mpsc::UnboundedSender<ClientCmd>> = {
        let mut rooms = state.rooms.lock().unwrap_or_else(|e| e.into_inner());
        if rooms.get(&host_id).is_some_and(|r| r.generation == generation) {
            rooms
                .remove(&host_id)
                .map(|r| r.clients.into_values().collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        }
    };
    for client_tx in orphaned_clients {
        let _ = client_tx.send(ClientCmd::Close(CLOSE_LAPTOP_OFFLINE, "laptop_offline"));
    }
    Ok(())
}

async fn handle_client_ws(
    mut stream: TcpStream,
    head_bytes: Vec<u8>,
    host_id: String,
    state: Arc<RelayState>,
    mut stop: watch::Receiver<bool>,
) -> Result<()> {
    if !valid_host_id(&host_id) {
        let _ = write_http_response(&mut stream, "400 Bad Request", "text/plain", b"invalid host_id", false).await;
        return Ok(());
    }

    let ws = accept_async_with_config(PrefixedStream::new(head_bytes, stream), Some(ws_config())).await?;
    let (mut ws_sink, mut ws_stream) = ws.split();
    let (client_tx, mut client_rx) = mpsc::unbounded_channel::<ClientCmd>();

    let registration = {
        let mut rooms = state.rooms.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(room) = rooms.get_mut(&host_id) {
            let mut cid = room.next_cid;
            if cid == 0 {
                cid = 1;
            }
            while room.clients.contains_key(&cid) {
                cid = cid.wrapping_add(1);
                if cid == 0 {
                    cid = 1;
                }
            }
            room.next_cid = cid.wrapping_add(1);
            if room.next_cid == 0 {
                room.next_cid = 1;
            }
            room.clients.insert(cid, client_tx);
            Some((cid, room.generation, room.host_tx.clone()))
        } else {
            None
        }
    };

    let Some((cid, generation, host_tx)) = registration else {
        let _ = ws_sink
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(CLOSE_LAPTOP_OFFLINE),
                reason: "laptop_offline".into(),
            })))
            .await;
        let _ = ws_sink.flush().await;
        return Ok(());
    };

    let _ = host_tx.send(encode_relay_frame(cid, RELAY_OPEN, &[]));

    let mut closed_by_host = false;
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => {
                if *stop.borrow() {
                    let _ = ws_sink
                        .send(Message::Close(Some(CloseFrame {
                            code: CloseCode::from(CLOSE_LAPTOP_OFFLINE),
                            reason: "laptop_offline".into(),
                        })))
                        .await;
                    break;
                }
            }
            cmd = client_rx.recv() => {
                match cmd {
                    Some(ClientCmd::Data(bytes)) => {
                        if ws_sink.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(ClientCmd::Close(code, reason)) => {
                        closed_by_host = true;
                        let _ = ws_sink
                            .send(Message::Close(Some(CloseFrame {
                                code: CloseCode::from(code),
                                reason: reason.into(),
                            })))
                            .await;
                        let _ = ws_sink.flush().await;
                        break;
                    }
                    None => {
                        closed_by_host = true;
                        break;
                    }
                }
            }
            next = ws_stream.next() => {
                let Some(Ok(msg)) = next else { break };
                match msg {
                    Message::Binary(bytes) => {
                        if host_tx.send(encode_relay_frame(cid, RELAY_DATA, &bytes)).is_err() {
                            break;
                        }
                    }
                    Message::Ping(payload) => {
                        let _ = ws_sink.send(Message::Pong(payload)).await;
                    }
                    Message::Close(_) => break,
                    Message::Text(_) | Message::Pong(_) | Message::Frame(_) => {}
                }
            }
        }
    }

    let removed = {
        let mut rooms = state.rooms.lock().unwrap_or_else(|e| e.into_inner());
        rooms
            .get_mut(&host_id)
            .filter(|r| r.generation == generation)
            .and_then(|r| r.clients.remove(&cid))
            .is_some()
    };
    if removed && !closed_by_host {
        let _ = host_tx.send(encode_relay_frame(cid, RELAY_CLOSE, &[]));
    }
    Ok(())
}

async fn serve_static(stream: &mut TcpStream, root: &Path, raw_path: &str) -> Result<()> {
    let decoded = percent_decode(raw_path);
    if decoded.contains('\0') {
        let _ = write_http_response(stream, "400 Bad Request", "text/plain", b"bad path", false).await;
        return Ok(());
    }
    let rel = decoded.trim_start_matches('/');
    let mut candidate = root.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => candidate.push(seg),
            Component::CurDir => {}
            _ => {
                let _ = write_http_response(stream, "403 Forbidden", "text/plain", b"forbidden", false).await;
                return Ok(());
            }
        }
    }
    if candidate.is_dir() {
        candidate.push("index.html");
    }
    let Ok(canonical) = candidate.canonicalize() else {
        let _ = write_http_response(stream, "404 Not Found", "text/plain", b"not found", false).await;
        return Ok(());
    };
    if !canonical.starts_with(root) || !canonical.is_file() {
        let _ = write_http_response(stream, "403 Forbidden", "text/plain", b"forbidden", false).await;
        return Ok(());
    }
    let path_for_read = canonical.clone();
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path_for_read)).await??;
    let mime = static_content_type(&canonical);
    let _ = write_http_response(stream, "200 OK", mime, &bytes, true).await;
    Ok(())
}

fn static_content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
