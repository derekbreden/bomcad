//! End-to-end integration tests for `bomcad-remote`:
//! LocalRelay + RemoteManager + simulated E2EE WebSocket client + real `examples/pump-mount` project.

use bomcad_remote::{
    OpenProjects, RemoteManager, StartConfig,
    crypto::{
        CHUNK_FLAG_FINAL, FRAME_CHUNK, FRAME_JSON, SessionCipher, client_handshake_finish, client_handshake_start,
    },
    relay::CLOSE_LAPTOP_OFFLINE,
    store::percent_encode,
};
use bomcad_service::Service;
use flate2::read::GzDecoder;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpStream,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::net::TcpStream as TokioTcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

type WsClient = WebSocketStream<MaybeTlsStream<TokioTcpStream>>;

fn pump_mount_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/pump-mount")
        .canonicalize()
        .expect("examples/pump-mount exists")
}

struct SimClient {
    ws: WsClient,
    cipher: SessionCipher,
    next_id: u32,
}

impl SimClient {
    async fn connect(ws_url: &str, host_id: &str, host_pk: &[u8; 65]) -> Self {
        let url = format!("{ws_url}/v1/client/{host_id}");
        let (mut ws, _) = connect_async(&url).await.expect("connect client ws");
        let (state, hello) = client_handshake_start().unwrap();
        ws.send(Message::Binary(hello.into())).await.unwrap();
        let ack = loop {
            match ws.next().await.expect("ws open").expect("ws frame") {
                Message::Binary(b) => break b,
                Message::Ping(p) => ws.send(Message::Pong(p)).await.unwrap(),
                other => panic!("unexpected handshake message: {other:?}"),
            }
        };
        let cipher = client_handshake_finish(state, host_id, host_pk, &ack).expect("verify host proof");
        Self { ws, cipher, next_id: 1 }
    }

    async fn send_json(&mut self, value: &Value) {
        let enc = self.cipher.encrypt_json(value).unwrap();
        self.ws.send(Message::Binary(enc.into())).await.unwrap();
    }

    async fn recv_plaintext(&mut self) -> Vec<u8> {
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(30), self.ws.next())
                .await
                .expect("timed out waiting for server frame")
                .expect("ws closed unexpectedly")
                .expect("ws error");
            match msg {
                Message::Binary(bytes) => return self.cipher.decrypt(&bytes).expect("decrypt server frame"),
                Message::Ping(p) => self.ws.send(Message::Pong(p)).await.unwrap(),
                other => panic!("unexpected ws message: {other:?}"),
            }
        }
    }

    /// Reads JSON frames, skipping unrelated server push events until a reply matching `req_id` arrives.
    async fn call_raw(&mut self, mut req: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        req["id"] = json!(id);
        self.send_json(&req).await;
        loop {
            let pt = self.recv_plaintext().await;
            assert_eq!(pt[0], FRAME_JSON, "expected JSON frame");
            let val: Value = serde_json::from_slice(&pt[1..]).unwrap();
            if val.get("id").and_then(Value::as_u64) == Some(id as u64) {
                return val;
            }
        }
    }

    async fn api_call(&mut self, method: &str, params: Value) -> Value {
        self.call_raw(json!({ "op": "api.call", "method": method, "params": params })).await
    }

    async fn asset_get(&mut self, path: &str, accept_gzip: bool) -> (Value, Vec<u8>) {
        let id = self.next_id;
        self.next_id += 1;
        self.send_json(&json!({ "id": id, "op": "asset.get", "path": path, "accept_gzip": accept_gzip }))
            .await;

        let header = loop {
            let pt = self.recv_plaintext().await;
            if pt[0] != FRAME_JSON {
                continue;
            }
            let val: Value = serde_json::from_slice(&pt[1..]).unwrap();
            if val.get("id").and_then(Value::as_u64) == Some(id as u64) {
                break val;
            }
        };
        if header["ok"] != true {
            return (header, Vec::new());
        }
        assert_eq!(header["stream"], true, "expected stream header: {header}");

        let mut assembled = Vec::new();
        loop {
            let pt = self.recv_plaintext().await;
            if pt[0] == FRAME_JSON {
                // Ignore interleaved push events.
                continue;
            }
            assert_eq!(pt[0], FRAME_CHUNK);
            let chunk_req_id = u32::from_be_bytes(pt[1..5].try_into().unwrap());
            assert_eq!(chunk_req_id, id);
            let flags = pt[5];
            assembled.extend_from_slice(&pt[6..]);
            if (flags & CHUNK_FLAG_FINAL) != 0 {
                break;
            }
        }

        assert_eq!(assembled.len() as u64, header["size"].as_u64().unwrap());
        let final_bytes = if header["encoding"] == "gzip" {
            let mut dec = GzDecoder::new(&assembled[..]);
            let mut raw = Vec::new();
            dec.read_to_end(&mut raw).unwrap();
            raw
        } else {
            assembled
        };
        (header, final_bytes)
    }

    async fn recv_event(&mut self, expected: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let msg = tokio::time::timeout(left, self.ws.next())
                .await
                .expect("timed out waiting for push event")
                .expect("ws closed")
                .expect("ws err");
            if let Message::Binary(bytes) = msg {
                let pt = self.cipher.decrypt(&bytes).unwrap();
                if pt[0] == FRAME_JSON {
                    let val: Value = serde_json::from_slice(&pt[1..]).unwrap();
                    if val.get("event").and_then(Value::as_str) == Some(expected) {
                        return val;
                    }
                }
            }
        }
    }
}

fn http_get(port: u16, path: &str) -> (String, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    let (head, body) = resp.split_once("\r\n\r\n").unwrap_or((&resp, ""));
    let status = head.lines().next().unwrap_or_default().to_owned();
    (status, head.to_owned(), body.to_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_live_tunnel_assets_api_and_instant_revocation() {
    let base = std::env::temp_dir().join(format!("bomcad-remote-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let cache_dir = base.join("cache");
    let data_dir = base.join("remote-data");

    let service = Service::new(&cache_dir).unwrap();
    let stage = service.stage();
    let open_projects = Arc::new(OpenProjects::new());

    // Open examples/pump-mount and register in OpenProjects
    let open_res = service
        .answer(&json!({ "op": "project.open", "root": pump_mount_root() }))
        .unwrap();
    let project_handle = open_res["project"].as_str().unwrap().to_owned();
    open_projects.observe_open(&open_res).unwrap();

    let host_events: Arc<Mutex<Vec<Value>>> = Arc::default();
    let host_events_cb = host_events.clone();
    let manager = RemoteManager::new(
        service.clone(),
        stage,
        open_projects.clone(),
        Arc::new(move |ev| host_events_cb.lock().unwrap().push(ev)),
    );

    let status = manager
        .start(StartConfig {
            data_dir: data_dir.clone(),
            host_name: "Derek's Test Mac".to_owned(),
            relay_url: String::new(),
            web_url: "https://bomcad.com/remote/".to_owned(),
            local_relay_port: Some(0),
            app_version: "0.1.0-test".to_owned(),
        })
        .unwrap();
    let port = status.local_relay_port.expect("local relay port bound");
    let ws_url = format!("ws://127.0.0.1:{port}");

    // Wait for host uplink to connect
    let deadline = Instant::now() + Duration::from_secs(10);
    while manager.status().state != "connected" {
        assert!(Instant::now() < deadline, "host failed to connect: {:?}", manager.status());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let identity = manager.host_identity().unwrap();

    // 1. Relay health check & CORS header
    let (http_status, headers, body) = http_get(port, "/v1/health");
    assert!(http_status.contains("200 OK"), "{http_status}");
    assert!(headers.to_ascii_lowercase().contains("access-control-allow-origin: *"), "{headers}");
    let health: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(health, json!({ "ok": true, "service": "bomcad-relay", "version": 1 }));

    // 2. Client connecting to an offline host gets close code 4004 "laptop_offline"
    {
        let (mut ws, _) = connect_async(format!("{ws_url}/v1/client/offline_host_id_123456")).await.unwrap();
        let close = ws.next().await.unwrap().unwrap();
        match close {
            Message::Close(Some(frame)) => {
                assert_eq!(u16::from(frame.code), CLOSE_LAPTOP_OFFLINE);
                assert_eq!(frame.reason.as_str(), "laptop_offline");
            }
            other => panic!("expected 4004 close frame, got {other:?}"),
        }
    }

    // 3. Rogue host trying to hijack active room with wrong room_auth gets 403 Forbidden
    {
        let mut req = format!("{ws_url}/v1/host/{}", identity.host_id).into_client_request().unwrap();
        req.headers_mut().insert("Authorization", "Bearer wrong_room_auth_token".parse().unwrap());
        let err = connect_async(req).await.unwrap_err();
        assert!(err.to_string().contains("403"), "expected 403 rejection, got {err}");
    }

    // 4. Create one-time pairing secret on host
    let created = manager.create_pair(Some("Workshop iPad"), 600).unwrap();
    let secret = created
        .url
        .split("&p=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_owned();
    assert!(secret.starts_with("bcr_p_"));

    // 5. Connect simulated client, complete E2EE handshake
    let mut client = SimClient::connect(&ws_url, &identity.host_id, &identity.host_pk).await;

    // Pre-auth gating: api.call before auth MUST be rejected
    let unauth = client.api_call("projects.list", json!({})).await;
    assert_eq!(unauth["ok"], false);
    assert_eq!(unauth["error"]["code"], "unauthorized");

    // Pair with one-time secret
    let paired = client
        .call_raw(json!({
            "op": "auth.pair",
            "secret": secret,
            "device": { "platform": "iPadOS", "browser": "Safari", "label": null },
        }))
        .await;
    assert_eq!(paired["ok"], true, "{paired}");
    let device_id = paired["result"]["device_id"].as_str().unwrap().to_owned();
    let device_token = paired["result"]["device_token"].as_str().unwrap().to_owned();
    assert_eq!(paired["result"]["label"], "Workshop iPad");
    assert_eq!(paired["result"]["host_name"], "Derek's Test Mac");
    assert_eq!(paired["result"]["app_version"], "0.1.0-test");

    // Verify status shows 1 connected device and remote.paired event fired
    assert_eq!(manager.status().connected_count, 1);
    assert!(host_events.lock().unwrap().iter().any(|e| e["event"] == "remote.paired" && e["pair_id"] == created.id));

    let connection = manager.status().devices[0].connection_id.clone().unwrap();
    let request = json!({"project": project_handle, "method":"GET", "path":"/api/engineering"});
    assert_eq!(client.api_call("app.request", request.clone()).await["error"]["code"], "forbidden");
    let state = bomcad_server::AppState::open_embedded(bomcad_server::ServerConfig::new(pump_mount_root())).unwrap();
    let scope = bomcad_remote::ApplicationScope { operations:Some("auditor".into()), ..Default::default() };
    assert!(manager.grant_application(&device_id, "stale", &project_handle, state.clone(), scope.clone()).is_err());
    manager.grant_application(&device_id, &connection, &project_handle, state.clone(), scope.clone()).unwrap();
    assert_eq!(manager.status().applications.len(), 1);
    assert_eq!(client.recv_event("app.changed").await["project"], project_handle);
    let access = client.api_call("app.access", json!({"project":project_handle})).await;
    assert_eq!(access["result"]["operations"], "auditor");
    assert_eq!(access["result"]["revisions"], json!(false));
    let view = client.api_call("app.request", request.clone()).await;
    assert_eq!(view["result"]["body"]["data"]["project"], "Pump mount", "{view}");
    manager.revoke_application(&device_id, &connection, &project_handle).unwrap();
    assert!(manager.status().applications.is_empty());
    assert_eq!(client.api_call("app.request", request.clone()).await["error"]["code"], "forbidden");
    manager.grant_application(&device_id, &connection, &project_handle, state, scope).unwrap();

    // 6. Fetch /app/boot.json and multi-chunk /app/remote.js over encrypted stream
    let (boot_hdr, boot_bytes) = client.asset_get("/app/boot.json", true).await;
    assert_eq!(boot_hdr["ok"], true, "{boot_hdr}");
    let boot: Value = serde_json::from_slice(&boot_bytes).unwrap();
    assert_eq!(boot["files"]["js"], "/app/remote.js");
    assert_eq!(boot["files"]["css"], "/app/remote.css");

    let (js_hdr_raw, js_bytes_raw) = client.asset_get("/app/remote.js", false).await;
    assert_eq!(js_hdr_raw["ok"], true, "{js_hdr_raw}");
    assert_eq!(js_hdr_raw["encoding"], "identity");
    assert!(!js_bytes_raw.is_empty());

    let (js_hdr_gz, js_bytes_gz) = client.asset_get("/app/remote.js", true).await;
    assert_eq!(js_hdr_gz["ok"], true, "{js_hdr_gz}");
    assert_eq!(js_bytes_gz, js_bytes_raw, "gzipped asset must round-trip identically");
    assert_eq!(js_hdr_gz["etag"], js_hdr_raw["etag"]);

    // 7. Call projects.list, parts.list, checks.list, bom, guides.list, changes.list
    let projects = client.api_call("projects.list", json!({})).await;
    assert_eq!(projects["ok"], true, "{projects}");
    assert_eq!(projects["result"]["host_name"], "Derek's Test Mac");
    let proj_list = projects["result"]["projects"].as_array().unwrap();
    assert_eq!(proj_list.len(), 1);
    assert_eq!(proj_list[0]["project"], project_handle);
    assert!(proj_list[0].get("root").is_none(), "must not leak host filesystem root");

    let parts = client.api_call("parts.list", json!({ "project": project_handle })).await;
    assert_eq!(parts["ok"], true, "{parts}");
    assert!(!parts["result"]["sections"].as_array().unwrap().is_empty());

    let checks = client.api_call("checks.list", json!({ "project": project_handle })).await;
    assert_eq!(checks["ok"], true, "{checks}");

    let bom = client.api_call("bom", json!({ "project": project_handle })).await;
    assert_eq!(bom["ok"], true, "{bom}");

    let guides = client.api_call("guides.list", json!({ "project": project_handle })).await;
    assert_eq!(guides["ok"], true, "{guides}");
    let guide_name = guides["result"]["guides"][0]["name"].as_str().unwrap().to_owned();

    let changes = client.api_call("changes.list", json!({ "project": project_handle })).await;
    assert_eq!(changes["ok"], true, "{changes}");
    let change_id = changes["result"]["changes"][0]["id"].as_str().unwrap().to_owned();

    // 8. Security boundary checks
    let forbidden_op = client.api_call("project.open", json!({ "root": "/tmp" })).await;
    assert_eq!(forbidden_op["ok"], false);
    assert_eq!(forbidden_op["error"]["code"], "forbidden");

    let forbidden_scene = client.api_call("info", json!({ "scene": "/etc/passwd" })).await;
    assert_eq!(forbidden_scene["ok"], false);
    assert_eq!(forbidden_scene["error"]["code"], "forbidden");

    let closed_proj = client.api_call("parts.list", json!({ "project": "p999" })).await;
    assert_eq!(closed_proj["ok"], false);
    assert_eq!(closed_proj["error"]["code"], "forbidden");

    let (trav_hdr, _) = client
        .asset_get(&format!("/api/change-pic?project={project_handle}&change={change_id}&file=../entry.md"), false)
        .await;
    assert_eq!(trav_hdr["ok"], false);
    assert_eq!(trav_hdr["error"]["code"], "bad_request");

    // 9. Fetch /api/scene, /api/thumb, /api/render, /api/guide, /api/change-pic
    let view_param = percent_encode(&json!({ "view": "3d", "name": "pump-mount" }).to_string());
    let (scene_hdr, scene_bytes) = client
        .asset_get(&format!("/api/scene?project={project_handle}&view={view_param}"), true)
        .await;
    assert_eq!(scene_hdr["ok"], true, "{scene_hdr}");
    assert!(scene_bytes.len() > 100, "scene bytes should be non-trivial");

    let (thumb_hdr, thumb_bytes) = client
        .asset_get(&format!("/api/thumb?project={project_handle}&name=pump-mount&px=128"), false)
        .await;
    assert_eq!(thumb_hdr["ok"], true, "{thumb_hdr}");
    assert_eq!(thumb_hdr["content_type"], "image/png");
    assert_eq!(&thumb_bytes[..8], b"\x89PNG\r\n\x1a\n");

    let (render_hdr, render_bytes) = client
        .asset_get(&format!("/api/render?project={project_handle}&view={view_param}&w=200&h=150"), false)
        .await;
    assert_eq!(render_hdr["ok"], true, "{render_hdr}");
    assert_eq!(render_hdr["content_type"], "image/png");
    assert_eq!(&render_bytes[..8], b"\x89PNG\r\n\x1a\n");

    let (guide_hdr, guide_bytes) = client
        .asset_get(&format!("/api/guide?project={project_handle}&name={}", percent_encode(&guide_name)), true)
        .await;
    assert_eq!(guide_hdr["ok"], true, "{guide_hdr}");
    assert_eq!(guide_hdr["content_type"], "application/pdf");
    assert!(guide_bytes.starts_with(b"%PDF-"));

    let (pic_hdr, pic_bytes) = client
        .asset_get(&format!("/api/change-pic?project={project_handle}&change={change_id}&file=1-after.png"), false)
        .await;
    assert_eq!(pic_hdr["ok"], true, "{pic_hdr}");
    assert_eq!(pic_hdr["content_type"], "image/png");
    assert_eq!(&pic_bytes[..8], b"\x89PNG\r\n\x1a\n");

    // 10. mac.open emits remote.open_view on host, and set_mac_view pushes mac.view to client
    let opened = client
        .api_call("mac.open", json!({ "project": project_handle, "view": { "view": "3d", "name": "bracket" } }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["result"]["sent"], true);
    assert!(host_events.lock().unwrap().iter().any(|e| e["event"] == "remote.open_view" && e["project"] == project_handle));

    manager.set_mac_view(Some(project_handle.clone()), Some(json!({ "view": "3d", "name": "bracket" })), Some("Bracket".into()));
    let pushed = client.recv_event("mac.view").await;
    assert_eq!(pushed["project"], project_handle);
    assert_eq!(pushed["title"], "Bracket");

    // 11. Second client reconnects with saved device_id + device_token (auth.session)
    let mut client2 = SimClient::connect(&ws_url, &identity.host_id, &identity.host_pk).await;
    let sess = client2
        .call_raw(json!({
            "op": "auth.session",
            "device_id": device_id,
            "device_token": device_token,
        }))
        .await;
    assert_eq!(sess["ok"], true, "{sess}");
    assert_eq!(sess["result"]["device_id"], device_id);
    assert_eq!(client2.api_call("app.request", request.clone()).await["error"]["code"], "forbidden");
    assert_eq!(client.api_call("app.request", request.clone()).await["result"]["status"], 200);
    manager.notify_projects_changed(open_projects.remove(&project_handle).unwrap());
    open_projects.observe_open(&open_res).unwrap();
    assert!(manager.status().applications.is_empty());
    assert_eq!(client.api_call("app.request", request).await["error"]["code"], "forbidden");
    drop(client2);

    // 12. Instant revocation kicks live client AND blocks subsequent reconnect with "revoked"
    manager.revoke_device(&device_id).unwrap();
    let revoked_ev = client.recv_event("session.revoked").await;
    assert!(revoked_ev["reason"].as_str().unwrap().contains("revoked"), "{revoked_ev}");

    // Reconnect attempt MUST fail with error code "revoked"
    let mut client3 = SimClient::connect(&ws_url, &identity.host_id, &identity.host_pk).await;
    let rejected = client3
        .call_raw(json!({
            "op": "auth.session",
            "device_id": device_id,
            "device_token": device_token,
        }))
        .await;
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert_eq!(rejected["error"]["code"], "revoked");

    manager.stop();
    let _ = std::fs::remove_dir_all(&base);
}

fn copy_dir_excluding_bomcad(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".bomcad" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(name);
        if entry.file_type()?.is_dir() {
            copy_dir_excluding_bomcad(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_bare_pump_mount_revisions_and_multi_connection() {
    let nonce = bomcad_remote::crypto::hex_encode(&bomcad_remote::crypto::random_bytes::<8>().unwrap());
    let base = std::env::temp_dir().join(format!("bomcad-remote-revisions-e2e-{nonce}"));
    let _ = std::fs::remove_dir_all(&base);
    let cache_dir = base.join("cache");
    let data_dir = base.join("remote-data");
    let project_dir = base.join("pump-mount");
    copy_dir_excluding_bomcad(&pump_mount_root(), &project_dir).unwrap();
    let project_dir = project_dir.canonicalize().unwrap();

    let pump_py_before = std::fs::read(project_dir.join("pump_mount.py")).unwrap();
    let parts_json_before = std::fs::read(project_dir.join("parts.json")).unwrap();

    let service = Service::new(&cache_dir).unwrap();
    let stage = service.stage();
    let open_projects = Arc::new(OpenProjects::new());

    let open_res = service
        .answer(&json!({ "op": "project.open", "root": project_dir }))
        .unwrap();
    let project_handle = open_res["project"].as_str().unwrap().to_owned();
    open_projects.observe_open(&open_res).unwrap();

    let manager = RemoteManager::new(
        service.clone(),
        stage,
        open_projects.clone(),
        Arc::new(|_| {}),
    );
    let status = manager
        .start(StartConfig {
            data_dir: data_dir.clone(),
            host_name: "Test Mac".to_owned(),
            relay_url: String::new(),
            web_url: "https://bomcad.com/remote/".to_owned(),
            local_relay_port: Some(0),
            app_version: "0.1.0-test".to_owned(),
        })
        .unwrap();
    let port = status.local_relay_port.expect("local relay port bound");
    let ws_url = format!("ws://127.0.0.1:{port}");

    let deadline = Instant::now() + Duration::from_secs(10);
    while manager.status().state != "connected" {
        assert!(Instant::now() < deadline, "host failed to connect: {:?}", manager.status());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let identity = manager.host_identity().unwrap();
    let created = manager.create_pair(Some("Bench Tablet"), 600).unwrap();
    let secret = created
        .url
        .split("&p=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_owned();

    let mut client = SimClient::connect(&ws_url, &identity.host_id, &identity.host_pk).await;
    let paired = client
        .call_raw(json!({
            "op": "auth.pair",
            "secret": secret,
            "device": { "platform": "iPadOS", "browser": "Safari", "label": null },
        }))
        .await;
    assert_eq!(paired["ok"], true, "{paired}");
    let device_id = paired["result"]["device_id"].as_str().unwrap().to_owned();
    let device_token = paired["result"]["device_token"].as_str().unwrap().to_owned();
    let connection = manager.status().devices[0].connection_id.clone().unwrap();

    // Ungranted access advertises revisions: false.
    let no_grant_access = client
        .api_call("app.access", json!({ "project": project_handle }))
        .await;
    assert_eq!(no_grant_access["ok"], true, "{no_grant_access}");
    assert_eq!(no_grant_access["result"]["revisions"], json!(false));

    // Bare Pump Mount opens in BareReadOnly mode (no server.sqlite or ledger/events/).
    let state = bomcad_server::AppState::open_embedded(bomcad_server::ServerConfig::new(&project_dir)).unwrap();
    assert_eq!(state.mode(), bomcad_server::WorkspaceMode::BareReadOnly);

    // Auditor grant cannot access revisions.
    let auditor_scope = bomcad_remote::ApplicationScope {
        operations: Some("auditor".into()),
        ..Default::default()
    };
    manager
        .grant_application(&device_id, &connection, &project_handle, state.clone(), auditor_scope)
        .unwrap();
    assert_eq!(client.recv_event("app.changed").await["project"], project_handle);
    let auditor_access = client
        .api_call("app.access", json!({ "project": project_handle }))
        .await;
    assert_eq!(auditor_access["result"]["revisions"], json!(false));
    let rev_get = json!({
        "project": project_handle,
        "method": "GET",
        "path": "/api/engineering/revisions?part=PM-0003",
    });
    assert_eq!(
        client.api_call("app.request", rev_get.clone()).await["error"]["code"],
        "forbidden"
    );

    // Engineer grant on bare Pump Mount advertises revisions: true and supports GET + POST revisions.
    let engineer_scope = bomcad_remote::ApplicationScope {
        operations: Some("engineer".into()),
        ..Default::default()
    };
    manager
        .grant_application(
            &device_id,
            &connection,
            &project_handle,
            state.clone(),
            engineer_scope.clone(),
        )
        .unwrap();
    assert_eq!(client.recv_event("app.changed").await["project"], project_handle);
    let eng_access = client
        .api_call("app.access", json!({ "project": project_handle }))
        .await;
    assert_eq!(eng_access["result"]["operations"], "engineer");
    assert_eq!(eng_access["result"]["revisions"], json!(true));

    // Initial GET returns empty queue without creating .bomcad/revisions.sqlite.
    let initial = client.api_call("app.request", rev_get.clone()).await;
    assert_eq!(initial["ok"], true, "{initial}");
    assert_eq!(initial["result"]["status"], 200, "{initial}");
    assert_eq!(initial["result"]["body"]["ok"], json!(true));
    assert_eq!(initial["result"]["body"]["data"]["applies_changes"], json!(false));
    assert_eq!(initial["result"]["body"]["data"]["part"]["id"], "PM-0003");
    assert_eq!(initial["result"]["body"]["data"]["requests"], json!([]));
    assert!(!project_dir.join(".bomcad/revisions.sqlite").exists());

    // POST action=request succeeds on bare Pump Mount and persists to .bomcad/revisions.sqlite.
    let rev_post = json!({
        "project": project_handle,
        "method": "POST",
        "path": "/api/engineering/revisions",
        "request_id": "e2e-rev-req-01",
        "body": {
            "action": "request",
            "part": "PM-0003",
            "prompt": "Thicken bracket foot from 4 mm to 6 mm",
            "constraints": "Keep 0.20 mm pump-on-bracket clearance",
        }
    });
    let created_rev = client.api_call("app.request", rev_post.clone()).await;
    assert_eq!(created_rev["ok"], true, "{created_rev}");
    assert_eq!(created_rev["result"]["status"], 200, "{created_rev}");
    assert_eq!(created_rev["result"]["body"]["ok"], json!(true));
    assert_eq!(created_rev["result"]["body"]["data"]["applies_changes"], json!(false));
    assert_eq!(created_rev["result"]["body"]["data"]["request"]["status"], "pending");
    assert_eq!(created_rev["result"]["body"]["data"]["request"]["version"], 1);
    assert!(project_dir.join(".bomcad/revisions.sqlite").is_file());
    let req_id = created_rev["result"]["body"]["data"]["request"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Idempotent retry returns identical cached result.
    let retried = client.api_call("app.request", rev_post).await;
    assert_eq!(retried["result"], created_rev["result"]);

    // POST action=update alias advances version 1 -> 2.
    let updated = client
        .api_call(
            "app.request",
            json!({
                "project": project_handle,
                "method": "POST",
                "path": "/api/engineering/revisions",
                "request_id": "e2e-rev-upd-02",
                "body": {
                    "action": "update",
                    "part": "PM-0003",
                    "id": req_id,
                    "expected_version": 1,
                    "prompt": "Thicken bracket foot from 4 mm to 6 mm with PETG slice check",
                }
            }),
        )
        .await;
    assert_eq!(updated["result"]["status"], 200, "{updated}");
    assert_eq!(updated["result"]["body"]["data"]["request"]["version"], 2);

    // Failed 409 CAS conflict releases request_id so retrying with corrected version succeeds.
    let stale_cas = client
        .api_call(
            "app.request",
            json!({
                "project": project_handle,
                "method": "POST",
                "path": "/api/engineering/revisions",
                "request_id": "e2e-rev-wd-03",
                "body": {
                    "action": "withdraw",
                    "part": "PM-0003",
                    "id": req_id,
                    "expected_version": 1,
                    "reason": "Stale attempt",
                }
            }),
        )
        .await;
    assert_eq!(stale_cas["result"]["status"], 409, "{stale_cas}");
    let withdrawn = client
        .api_call(
            "app.request",
            json!({
                "project": project_handle,
                "method": "POST",
                "path": "/api/engineering/revisions",
                "request_id": "e2e-rev-wd-03",
                "body": {
                    "action": "withdraw",
                    "part": "PM-0003",
                    "id": req_id,
                    "expected_version": 2,
                    "reason": "Withdrawn after test",
                }
            }),
        )
        .await;
    assert_eq!(withdrawn["result"]["status"], 200, "{withdrawn}");
    assert_eq!(withdrawn["result"]["body"]["data"]["request"]["status"], "withdrawn");
    assert_eq!(withdrawn["result"]["body"]["data"]["request"]["version"], 3);

    // Non-revision ERP mutations stay blocked on bare Pump Mount.
    let blocked_erp = client
        .api_call(
            "app.request",
            json!({
                "project": project_handle,
                "method": "POST",
                "path": "/api/finance/journal",
                "request_id": "e2e-erp-blk-01",
                "body": {
                    "company": "US01",
                    "posting_date": "2026-06-01",
                    "description": "Blocked on bare project",
                    "currency": "USD",
                    "lines": [],
                }
            }),
        )
        .await;
    assert_eq!(blocked_erp["ok"], false, "{blocked_erp}");
    assert_eq!(blocked_erp["error"]["code"], "forbidden");

    // GET reflects persisted history and source CAD/catalog files stay byte-identical.
    let after = client.api_call("app.request", rev_get.clone()).await;
    assert_eq!(after["result"]["status"], 200, "{after}");
    let requests = after["result"]["body"]["data"]["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["status"], "withdrawn");
    assert_eq!(requests[0]["history"].as_array().unwrap().len(), 3);
    assert_eq!(std::fs::read(project_dir.join("pump_mount.py")).unwrap(), pump_py_before);
    assert_eq!(std::fs::read(project_dir.join("parts.json")).unwrap(), parts_json_before);

    // Pipelined app.request + app.access + api.call complete cleanly via spawned tasks.
    let pipe_ids: Vec<u32> = (0..3)
        .map(|_| {
            let id = client.next_id;
            client.next_id += 1;
            id
        })
        .collect();
    client
        .send_json(&json!({
            "id": pipe_ids[0],
            "op": "api.call",
            "method": "app.request",
            "params": rev_get,
        }))
        .await;
    client
        .send_json(&json!({
            "id": pipe_ids[1],
            "op": "api.call",
            "method": "app.access",
            "params": { "project": project_handle },
        }))
        .await;
    client
        .send_json(&json!({
            "id": pipe_ids[2],
            "op": "api.call",
            "method": "projects.list",
            "params": {},
        }))
        .await;
    let mut seen_pipe = std::collections::HashSet::new();
    while seen_pipe.len() < pipe_ids.len() {
        let pt = client.recv_plaintext().await;
        if pt[0] != FRAME_JSON {
            continue;
        }
        let val: Value = serde_json::from_slice(&pt[1..]).unwrap();
        if let Some(id) = val.get("id").and_then(Value::as_u64).map(|n| n as u32)
            && pipe_ids.contains(&id)
        {
            assert_eq!(val["ok"], true, "{val}");
            seen_pipe.insert(id);
        }
    }

    // Multi-connection determinism and clean revocation with two live sockets for the same device.
    let mut client2 = SimClient::connect(&ws_url, &identity.host_id, &identity.host_pk).await;
    let sess = client2
        .call_raw(json!({
            "op": "auth.session",
            "device_id": device_id,
            "device_token": device_token,
        }))
        .await;
    assert_eq!(sess["ok"], true, "{sess}");
    assert_eq!(manager.status().connected_count, 2);
    // Socket with the active grant stays selected deterministically.
    for _ in 0..8 {
        assert_eq!(manager.status().devices[0].connection_id.as_deref(), Some(connection.as_str()));
    }
    manager.revoke_application(&device_id, &connection, &project_handle).unwrap();
    assert!(manager.status().applications.is_empty());
    // After revocation, the newer connection (higher cid) is selected deterministically.
    let next_conn = manager.status().devices[0].connection_id.clone().unwrap();
    assert_ne!(next_conn, connection);
    for _ in 0..8 {
        assert_eq!(manager.status().devices[0].connection_id.as_deref(), Some(next_conn.as_str()));
    }
    // Granting on client2 still blocks a second simultaneous grant on client1, while
    // revoke_application on client1 is never blocked by client2's active grant.
    manager
        .grant_application(
            &device_id,
            &next_conn,
            &project_handle,
            state.clone(),
            engineer_scope.clone(),
        )
        .unwrap();
    assert!(
        manager
            .grant_application(&device_id, &connection, &project_handle, state, engineer_scope)
            .is_err()
    );
    manager.revoke_application(&device_id, &connection, &project_handle).unwrap();
    manager.revoke_application(&device_id, &next_conn, &project_handle).unwrap();
    assert!(manager.status().applications.is_empty());

    drop(client2);
    drop(client);
    manager.stop();
    let _ = std::fs::remove_dir_all(&base);
}
