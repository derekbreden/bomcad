//! The loopback transport's own rules: token, Origin, Host, and bounds.

use crate::common::*;
use bomcad_mcp::{HttpConfig, HttpServer, Limits};
use serde_json::json;
use std::{
    io::Write,
    net::TcpStream,
    time::{Duration, Instant},
};

fn discover() -> String {
    modern(json!(1), "server/discover", json!({})).to_string()
}

fn modern_headers(auth: &str) -> Vec<(&str, &str)> {
    vec![("Authorization", auth), ("MCP-Protocol-Version", "2026-07-28"), ("Mcp-Method", "server/discover")]
}

/// No token, no service: 401 with no body.
#[test]
fn no_token_is_401_with_nothing_else() {
    let http = start();
    let reply = send(http.port(), "POST", "/mcp", &modern_headers(""), &discover());
    assert_eq!(reply.status, 401);
    assert_eq!(reply.body, "");
    assert_eq!(reply.header("Content-Length"), Some("0"));
    assert!(reply.header("Content-Type").is_none());
    http.stop();
}

#[test]
fn wrong_token_is_401_in_either_place() {
    let http = start();
    let port = http.port();
    let wrong = format!("Bearer {}", TOKEN.replace('0', "1"));
    assert_eq!(send(port, "POST", "/mcp", &modern_headers(&wrong), &discover()).status, 401);
    let short = format!("Bearer {}", &TOKEN[..TOKEN.len() - 1]);
    assert_eq!(send(port, "POST", "/mcp", &modern_headers(&short), &discover()).status, 401);
    assert_eq!(send(port, "POST", "/mcp", &modern_headers("Basic abc"), &discover()).status, 401);
    let path = format!("/{}/mcp", TOKEN.replace('a', "b"));
    assert_eq!(send(port, "POST", &path, &modern_headers(""), &discover()).status, 401);
    let right_path = format!("/{TOKEN}/mcp");
    assert_eq!(send(port, "POST", &right_path, &modern_headers(&wrong), &discover()).status, 401, "a wrong header with a right path");
    assert_eq!(send(port, "POST", "/elsewhere", &modern_headers(""), &discover()).status, 401, "no path tells anything without a token");
    http.stop();
}

#[test]
fn token_as_bearer_header_is_accepted() {
    let http = start();
    let reply = send(http.port(), "POST", "/mcp", &modern_headers(&bearer()), &discover());
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.json()["result"]["resultType"], "complete");
    http.stop();
}

#[test]
fn token_as_first_path_segment_is_accepted() {
    let http = start();
    let reply = send(http.port(), "POST", &format!("/{TOKEN}/mcp"), &modern_headers(""), &discover());
    assert_eq!(reply.status, 200, "{}", reply.body);
    http.stop();
}

#[test]
fn a_right_token_on_another_path_is_404() {
    let http = start();
    assert_eq!(send(http.port(), "POST", "/other", &modern_headers(&bearer()), &discover()).status, 404);
    assert_eq!(send(http.port(), "POST", "/mcp/", &modern_headers(&bearer()), &discover()).status, 404);
    http.stop();
}

/// 2026-07-28 streamable-http §Security & Endpoint: an invalid Origin is 403. Here any Origin
/// is invalid: agent apps send none.
#[test]
fn origin_present_is_403() {
    let http = start();
    let auth = bearer();
    let mut headers = modern_headers(&auth);
    headers.push(("Origin", "http://127.0.0.1:3000"));
    let reply = send(http.port(), "POST", "/mcp", &headers, &discover());
    assert_eq!(reply.status, 403);
    assert_eq!(reply.body, "");
    http.stop();
}

/// A sandboxed iframe on any web page sends `Origin: null`.
#[test]
fn origin_null_is_403() {
    let http = start();
    let auth = bearer();
    let mut headers = modern_headers(&auth);
    headers.push(("Origin", "null"));
    assert_eq!(send(http.port(), "POST", "/mcp", &headers, &discover()).status, 403);
    let path = format!("/{TOKEN}/mcp");
    assert_eq!(send(http.port(), "OPTIONS", &path, &[("Origin", "null")], "").status, 403);
    http.stop();
}

/// DNS rebinding: a name that resolves to 127.0.0.1 still carries its own Host.
#[test]
fn host_must_be_loopback_with_the_bound_port() {
    let http = start();
    let port = http.port();
    let with_host = |host: &str| {
        let auth = bearer();
        let mut headers = modern_headers(&auth);
        headers.push(("Host", host));
        send(port, "POST", "/mcp", &headers, &discover()).status
    };
    assert_eq!(with_host(&format!("evil.example:{port}")), 403);
    assert_eq!(with_host(&format!("127.0.0.1:{}", port.wrapping_add(1))), 403);
    assert_eq!(with_host("127.0.0.1"), 403);
    assert_eq!(with_host(""), 403, "no Host at all");
    assert_eq!(with_host(&format!("localhost:{port}")), 200);
    assert_eq!(with_host(&format!("LOCALHOST:{port}")), 200);
    http.stop();
}

#[test]
fn oversized_body_is_413() {
    let limits = Limits { max_body: 1024, ..limits() };
    let http = start_with(demo(), limits);
    let big = format!("{{\"pad\": \"{}\"}}", "x".repeat(2048));
    let reply = send(http.port(), "POST", "/mcp", &modern_headers(&bearer()), &big);
    assert_eq!(reply.status, 413);
    let chunked = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: {}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n800\r\n{}\r\n0\r\n\r\n",
        http.port(),
        bearer(),
        "x".repeat(2048)
    );
    assert_eq!(exchange(http.port(), chunked.as_bytes()).status, 413);
    http.stop();
}

#[test]
fn oversized_head_is_431() {
    let http = start();
    let long = "x".repeat(20 << 10);
    let reply = send(http.port(), "POST", "/mcp", &[("Authorization", &bearer()), ("X-Pad", &long)], "{}");
    assert_eq!(reply.status, 431);
    http.stop();
}

#[test]
fn a_chunked_body_within_the_limit_is_read() {
    let http = start();
    let body = discover();
    let (first, second) = body.split_at(10);
    let raw = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: {}\r\nContent-Type: application/json\r\nMCP-Protocol-Version: 2026-07-28\r\nMcp-Method: server/discover\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{first}\r\n{:x}\r\n{second}\r\n0\r\n\r\n",
        http.port(),
        bearer(),
        first.len(),
        second.len()
    );
    assert_eq!(exchange(http.port(), raw.as_bytes()).status, 200);
    http.stop();
}

/// A client that sends part of a request and stops is cut off when the read deadline passes.
#[test]
fn slow_client_gets_408_at_the_deadline() {
    let http = start_with(demo(), Limits { read_timeout: Duration::from_millis(300), ..limits() });
    let mut stream = TcpStream::connect(("127.0.0.1", http.port())).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let started = Instant::now();
    stream.write_all(b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1").unwrap();
    let reply = read_reply(&mut stream);
    assert_eq!(reply.status, 408);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    http.stop();
}

/// A client that trickles one byte at a time does not extend the deadline.
#[test]
fn trickling_client_does_not_extend_the_deadline() {
    let http = start_with(demo(), Limits { read_timeout: Duration::from_millis(400), ..limits() });
    let mut stream = TcpStream::connect(("127.0.0.1", http.port())).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let started = Instant::now();
    for byte in b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:1\r\nX-Slow: ".iter().cycle().take(200) {
        if stream.write_all(&[*byte]).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        if started.elapsed() > Duration::from_secs(2) {
            break;
        }
    }
    assert!(started.elapsed() < Duration::from_secs(2), "the server kept reading for {:?}", started.elapsed());
    http.stop();
}

/// One connection more than the cap is answered 503 and closed; the server serves again once
/// connections end.
#[test]
fn too_many_connections_are_refused() {
    let limits = Limits { max_connections: 2, workers: 2, read_timeout: Duration::from_millis(500), ..limits() };
    let http = start_with(demo(), limits);
    let port = http.port();
    let idle: Vec<TcpStream> = (0..2).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(100));
    let mut extra = TcpStream::connect(("127.0.0.1", port)).unwrap();
    extra.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let reply = read_reply(&mut extra);
    assert_eq!(reply.status, 503);
    assert_eq!(reply.header("Retry-After"), Some("1"));
    std::thread::sleep(Duration::from_millis(900));
    drop(idle);
    let reply = send(port, "POST", "/mcp", &modern_headers(&bearer()), &discover());
    assert_eq!(reply.status, 200, "{}", reply.body);
    http.stop();
}

/// The server answers only on 127.0.0.1, on the port it reports.
#[test]
fn binds_loopback_and_reports_the_port() {
    let http = start();
    assert_ne!(http.port(), 0);
    let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let wanted = free.local_addr().unwrap().port();
    drop(free);
    let fixed = HttpServer::start(demo(), HttpConfig { port: wanted, token: TOKEN.to_owned(), limits: limits() }).unwrap();
    assert_eq!(fixed.port(), wanted);
    let taken = HttpServer::start(demo(), HttpConfig { port: wanted, token: TOKEN.to_owned(), limits: limits() });
    assert!(taken.is_err(), "a port in use is refused");
    fixed.stop();
    http.stop();
}

#[test]
fn weak_tokens_are_refused() {
    for token in ["", "short", "0123456789abcdef0123456789abcde", "has space has space has space"] {
        let started = HttpServer::start(demo(), HttpConfig { port: 0, token: token.to_owned(), limits: limits() });
        assert_eq!(started.err().map(|e| e.kind()), Some(std::io::ErrorKind::InvalidInput), "{token:?}");
    }
}

/// Stop returns once every thread has ended, even with connections open, and the port closes.
#[test]
fn stop_ends_every_thread_and_closes_the_port() {
    let http = start_with(demo(), Limits { read_timeout: Duration::from_secs(30), ..limits() });
    let port = http.port();
    let _idle: Vec<TcpStream> = (0..3).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    http.stop();
    assert!(started.elapsed() < Duration::from_secs(2), "stop took {:?}", started.elapsed());
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "the port still answers");
}

/// A tool call in progress finishes before stop returns, and its answer reaches the client.
#[test]
fn stop_waits_for_a_call_in_progress() {
    let http = start();
    let port = http.port();
    let call = std::thread::spawn(move || {
        post_modern(port, &modern(json!(1), "tools/call", json!({"name": "slow", "arguments": {"ms": 400}})))
    });
    std::thread::sleep(Duration::from_millis(150));
    http.stop();
    let reply = call.join().unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["result"]["content"][0]["text"], "done");
}

#[test]
fn every_response_closes_its_connection() {
    let http = start();
    let reply = send(http.port(), "POST", "/mcp", &modern_headers(&bearer()), &discover());
    assert_eq!(reply.header("Connection"), Some("close"));
    assert_eq!(reply.header("Cache-Control"), Some("no-store"));
    http.stop();
}

/// A client that waits for `100 Continue` gets it once the head has passed every check, and
/// only then sends the body.
#[test]
fn expect_continue_is_answered_before_the_body() {
    let http = start();
    let body = discover();
    let mut stream = TcpStream::connect(("127.0.0.1", http.port())).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: {}\r\nContent-Type: application/json\r\nMCP-Protocol-Version: 2026-07-28\r\nMcp-Method: server/discover\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n",
        http.port(),
        bearer(),
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    let mut interim = [0u8; 25];
    std::io::Read::read_exact(&mut stream, &mut interim).unwrap();
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(body.as_bytes()).unwrap();
    assert_eq!(read_reply(&mut stream).status, 200);
    http.stop();
}

/// Many clients at once are all served.
#[test]
fn concurrent_clients_are_all_served() {
    let http = start();
    let port = http.port();
    let clients: Vec<_> = (0..16)
        .map(|n| {
            std::thread::spawn(move || {
                (0..5)
                    .all(|i| {
                        let text = format!("{n}-{i}");
                        let reply = post_modern(port, &modern(json!(i), "tools/call", json!({"name": "echo", "arguments": {"text": text}})));
                        reply.status == 200 && reply.json()["result"]["content"][0]["text"] == text.as_str()
                    })
            })
        })
        .collect();
    assert!(clients.into_iter().all(|c| c.join().unwrap()));
    http.stop();
}
