//! Outbound coordinator host client, per-client E2EE session multiplexer,
//! live event fan-out, and instant device revocation.
mod application_access;

use crate::{
    api::{self, ActiveMacView, ApiOutcome, OpenProjects},
    application::{ApplicationSummary, Grant, Mutations},
    assets,
    crypto::{FRAME_JSON, HostIdentity, MAX_CHUNK_PAYLOAD, server_handshake},
    relay::{CLOSE_REVOKED, LocalRelay, RELAY_CLOSE, RELAY_DATA, RELAY_OPEN, RELAY_PING, RELAY_PONG, decode_relay_frame, encode_relay_frame},
    store::{
        CreatedPair, DEFAULT_RELAY_URL, DEFAULT_WEB_URL, DeviceStore, DeviceSummary, RevokeOutcome, build_pairing_url, now_seconds,
    },
};
use anyhow::{Context, Result, anyhow, bail};
use bomcad_render::model::Stage;
use bomcad_service::Service;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    runtime::Runtime,
    sync::{Semaphore, mpsc, watch},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const BACKOFF_MS: &[u64] = &[500, 1_000, 2_000, 5_000, 15_000];
const MAX_WS_MESSAGE: usize = 4 * 1024 * 1024;

/// Callback invoked for host-side events (`remote.changed`, `remote.paired`, `remote.activity`, `remote.open_view`).
pub type HostEventCallback = Arc<dyn Fn(Value) + Send + Sync>;

/// Configuration passed to [`RemoteManager::start`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartConfig {
    pub data_dir: PathBuf,
    pub host_name: String,
    pub relay_url: String,
    pub web_url: String,
    pub local_relay_port: Option<u16>,
    pub app_version: String,
}

/// Public snapshot of Remote Access status (Section 5 `RemoteStatus` shape).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteStatus {
    pub on: bool,
    pub state: String,
    pub error: Option<String>,
    pub host_id: Option<String>,
    pub host_name: String,
    pub relay_url: String,
    pub web_url: String,
    pub local_relay_port: Option<u16>,
    pub connected_count: usize,
    pub devices: Vec<DeviceSummary>,
    #[serde(default)]
    pub applications: Vec<ApplicationSummary>,
    pub since: Option<f64>,
    pub requests: u64,
}

/// Returned once by [`RemoteManager::create_pair`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairCreation {
    pub id: String,
    pub prefix: String,
    pub label: String,
    pub url: String,
    pub expires_at: f64,
}

#[derive(Clone, Debug)]
struct AuthedSession {
    device_id: String,
    label: String,
}

enum ClientOutbound {
    Json(Value),
    AssetStream {
        header: Value,
        req_id: u32,
        bytes: Vec<u8>,
    },
    PushEvent(Value),
    RevokeAndClose {
        reason: String,
        code: u16,
    },
}

struct ClientSlot {
    in_tx: mpsc::UnboundedSender<Vec<u8>>,
    out_tx: mpsc::UnboundedSender<ClientOutbound>,
    authed: Option<AuthedSession>,
    connection_id: String,
    applications: HashMap<String, Arc<Grant>>,
}

struct SharedState {
    service: Service,
    stage: Arc<Stage>,
    open_projects: Arc<OpenProjects>,
    data_dir: PathBuf,
    store: Mutex<DeviceStore>,
    on_event: HostEventCallback,
    meta: Mutex<RuntimeMeta>,
    clients: Mutex<HashMap<u32, ClientSlot>>,
    mutations: Arc<Mutations>,
    v2_instances: Mutex<HashMap<PathBuf, Arc<application_access::V2HostInstance>>>,
    requests: AtomicU64,
}

struct RuntimeMeta {
    on: bool,
    state: String,
    error: Option<String>,
    host_name: String,
    relay_url: String,
    web_url: String,
    local_relay_port: Option<u16>,
    app_version: String,
    since: Option<f64>,
}

impl SharedState {
    fn status_snapshot(&self) -> RemoteStatus {
        let (connected_count, connections, applications) = {
            let clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            let mut count = 0usize;
            // Deterministic per-device connection selection: prefer a socket with an
            // active grant, otherwise choose the highest `cid` (most recent socket).
            let mut chosen: HashMap<String, (bool, u32, String)> = HashMap::new();
            let mut applications = Vec::new();
            for (&cid, slot) in clients.iter() {
                if let Some(a) = &slot.authed {
                    count += 1;
                    let mut has_active_grant = false;
                    for grant in slot.applications.values().filter(|g| g.active()) {
                        has_active_grant = true;
                        applications.push(grant.summary.clone());
                    }
                    let candidate = (has_active_grant, cid, slot.connection_id.clone());
                    let replace = chosen.get(&a.device_id).is_none_or(|existing| {
                        (candidate.0, candidate.1, &candidate.2)
                            > (existing.0, existing.1, &existing.2)
                    });
                    if replace {
                        chosen.insert(a.device_id.clone(), candidate);
                    }
                }
            }
            applications.sort_by(|a, b| {
                a.device_id
                    .cmp(&b.device_id)
                    .then_with(|| a.project.cmp(&b.project))
                    .then_with(|| a.connection_id.cmp(&b.connection_id))
            });
            let ids: HashMap<String, String> = chosen
                .into_iter()
                .map(|(device_id, (_, _, connection_id))| (device_id, connection_id))
                .collect();
            (count, ids, applications)
        };
        let (host_id, devices) = {
            let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
            let host_id = store.identity().host_id.clone();
            let mut devices = store.summaries(&connections.keys().cloned().collect::<HashSet<_>>());
            for device in &mut devices {
                device.connection_id = connections.get(&device.id).cloned();
            }
            (host_id, devices)
        };
        let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        RemoteStatus {
            on: meta.on,
            state: meta.state.clone(),
            error: meta.error.clone(),
            host_id: Some(host_id),
            host_name: meta.host_name.clone(),
            relay_url: meta.relay_url.clone(),
            web_url: meta.web_url.clone(),
            local_relay_port: meta.local_relay_port,
            connected_count,
            devices,
            applications,
            since: meta.since,
            requests: self.requests.load(Ordering::Relaxed),
        }
    }

    fn emit_changed(&self) {
        let status = self.status_snapshot();
        (self.on_event)(json!({ "event": "remote.changed", "status": status }));
    }

    fn emit_activity(&self, device_id: &str, label: &str, action: &str, detail: &str, ok: bool) {
        (self.on_event)(json!({
            "event": "remote.activity",
            "device_id": device_id,
            "label": label,
            "action": action,
            "detail": detail,
            "at": now_seconds(),
            "ok": ok,
        }));
    }

    fn broadcast_event(&self, event: Value) {
        let targets: Vec<mpsc::UnboundedSender<ClientOutbound>> = {
            let clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            clients
                .values()
                .filter(|c| c.authed.is_some())
                .map(|c| c.out_tx.clone())
                .collect()
        };
        for tx in targets {
            let _ = tx.send(ClientOutbound::PushEvent(event.clone()));
        }
    }

    fn kick_device(&self, device_id: &str, reason: &str) {
        let targets: Vec<mpsc::UnboundedSender<ClientOutbound>> = {
            let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            clients
                .values_mut()
                .filter_map(|c| {
                    if c.authed.as_ref().is_some_and(|a| a.device_id == device_id) {
                        c.applications.clear();
                        c.authed = None;
                        Some(c.out_tx.clone())
                    } else {
                        None
                    }
                })
                .collect()
        };
        for tx in targets {
            let _ = tx.send(ClientOutbound::RevokeAndClose {
                reason: reason.to_owned(),
                code: CLOSE_REVOKED,
            });
        }
    }

    fn kick_all(&self, reason: &str) {
        let targets: Vec<mpsc::UnboundedSender<ClientOutbound>> = {
            let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            clients
                .values_mut()
                .map(|c| {
                    c.applications.clear();
                    c.authed = None;
                    c.out_tx.clone()
                })
                .collect()
        };
        for tx in targets {
            let _ = tx.send(ClientOutbound::RevokeAndClose {
                reason: reason.to_owned(),
                code: CLOSE_REVOKED,
            });
        }
    }

    fn set_connection_state(&self, state: &str, error: Option<String>) {
        let changed = {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if meta.state == state && meta.error == error {
                false
            } else {
                meta.state = state.to_owned();
                meta.error = error;
                true
            }
        };
        if changed {
            self.emit_changed();
        }
    }
}

struct RunningHost {
    runtime: Runtime,
    shutdown_tx: watch::Sender<bool>,
    local_relay: Option<LocalRelay>,
    config: StartConfig,
}

/// Top-level manager owning the device store, optional local relay, and outbound host tunnel.
pub struct RemoteManager {
    service: Service,
    stage: Arc<Stage>,
    open_projects: Arc<OpenProjects>,
    on_event: HostEventCallback,
    inner: Mutex<ManagerInner>,
    mutations: Arc<Mutations>,
}

struct ManagerInner {
    shared: Option<Arc<SharedState>>,
    running: Option<RunningHost>,
}

impl RemoteManager {
    pub fn new(service: Service, stage: Arc<Stage>, open_projects: Arc<OpenProjects>, on_event: HostEventCallback) -> Self {
        Self {
            service,
            stage,
            open_projects,
            on_event,
            inner: Mutex::new(ManagerInner { shared: None, running: None }),
            mutations: Arc::default(),
        }
    }

    pub fn start(&self, mut config: StartConfig) -> Result<RemoteStatus> {
        if config.relay_url.trim().is_empty() {
            config.relay_url = DEFAULT_RELAY_URL.to_owned();
        }
        if config.web_url.trim().is_empty() {
            config.web_url = DEFAULT_WEB_URL.to_owned();
        }
        if config.host_name.trim().is_empty() {
            config.host_name = default_host_name();
        }
        if config.app_version.trim().is_empty() {
            config.app_version = env!("CARGO_PKG_VERSION").to_owned();
        }

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        // Idempotent if already running with identical configuration.
        if let (Some(running), Some(shared)) = (&guard.running, &guard.shared)
            && running.config == config
        {
            let status = shared.status_snapshot();
            drop(guard);
            return Ok(status);
        }

        // Stop any previous runner first.
        stop_running(&mut guard);

        let store = DeviceStore::open(&config.data_dir)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("bomcad-remote")
            .enable_all()
            .build()
            .context("start remote tokio runtime")?;

        let (local_relay, effective_relay_url, bound_local_port) = match config.local_relay_port {
            Some(port) => {
                let addr: SocketAddr = ([127, 0, 0, 1], port).into();
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                runtime.spawn(async move {
                    let _ = tx.send(LocalRelay::start(addr, None).await);
                });
                let relay = rx.recv().context("local relay startup cancelled")??;
                let ws_url = relay.ws_url();
                let bound = relay.port();
                (Some(relay), ws_url, Some(bound))
            }
            None => (None, config.relay_url.clone(), None),
        };

        let shared = Arc::new(SharedState {
            service: self.service.clone(),
            stage: self.stage.clone(),
            open_projects: self.open_projects.clone(),
            data_dir: config.data_dir.clone(),
            store: Mutex::new(store),
            on_event: self.on_event.clone(),
            meta: Mutex::new(RuntimeMeta {
                on: true,
                state: "connecting".to_owned(),
                error: None,
                host_name: config.host_name.clone(),
                relay_url: effective_relay_url.clone(),
                web_url: config.web_url.clone(),
                local_relay_port: bound_local_port,
                app_version: config.app_version.clone(),
                since: Some(now_seconds()),
            }),
            clients: Mutex::new(HashMap::new()),
            mutations: self.mutations.clone(),
            v2_instances: Mutex::new(HashMap::new()),
            requests: AtomicU64::new(0),
        });

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shared_task = shared.clone();
        runtime.spawn(async move {
            run_host_loop(shared_task, shutdown_rx).await;
        });

        let status = shared.status_snapshot();
        guard.shared = Some(shared.clone());
        guard.running = Some(RunningHost { runtime, shutdown_tx, local_relay, config });
        drop(guard);

        shared.emit_changed();
        Ok(status)
    }

    pub fn stop(&self) -> RemoteStatus {
        let (status, shared_to_emit) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            stop_running(&mut guard);
            if let Some(shared) = &guard.shared {
                {
                    let mut meta = shared.meta.lock().unwrap_or_else(|e| e.into_inner());
                    meta.on = false;
                    meta.state = "disconnected".to_owned();
                    meta.error = None;
                    meta.local_relay_port = None;
                    meta.since = None;
                }
                shared.clients.lock().unwrap_or_else(|e| e.into_inner()).clear();
                shared.v2_instances.lock().unwrap_or_else(|e| e.into_inner()).clear();
                let _ = shared.store.lock().unwrap_or_else(|e| e.into_inner()).flush();
                (shared.status_snapshot(), Some(shared.clone()))
            } else {
                (empty_status(), None)
            }
        };
        if let Some(shared) = shared_to_emit {
            shared.emit_changed();
        }
        status
    }

    pub fn status(&self) -> RemoteStatus {
        self.status_in(None)
    }

    /// Returns status, lazily loading persisted device records from `data_dir` if the host
    /// has not been started in this session yet (so users can audit/revoke keys while off).
    pub fn status_in(&self, data_dir: Option<&std::path::Path>) -> RemoteStatus {
        if let Some(shared) = self.ensure_shared_optional(data_dir) {
            shared.status_snapshot()
        } else {
            empty_status()
        }
    }

    pub fn create_pair(&self, label: Option<&str>, ttl_seconds: u64) -> Result<PairCreation> {
        let shared = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.running.is_none() {
                bail!("Remote Access is not turned on");
            }
            guard.shared.clone().ok_or_else(|| anyhow!("Remote Access is not initialized"))?
        };

        let (created, url) = {
            let mut store = shared.store.lock().unwrap_or_else(|e| e.into_inner());
            let created: CreatedPair = store.create_pair(label, ttl_seconds)?;
            let meta = shared.meta.lock().unwrap_or_else(|e| e.into_inner());
            let url = build_pairing_url(&meta.web_url, &meta.relay_url, store.identity(), &created.secret);
            (created, url)
        };

        shared.emit_changed();
        Ok(PairCreation {
            id: created.id,
            prefix: created.prefix,
            label: created.label,
            url,
            expires_at: created.expires_at,
        })
    }

    pub fn rename_device(&self, id: &str, label: &str) -> Result<RemoteStatus> {
        self.rename_device_in(None, id, label)
    }

    pub fn rename_device_in(&self, data_dir: Option<&std::path::Path>, id: &str, label: &str) -> Result<RemoteStatus> {
        let shared = self.require_shared_in(data_dir)?;
        {
            let mut store = shared.store.lock().unwrap_or_else(|e| e.into_inner());
            let updated_label = store.rename(id, label)?;
            let mut clients = shared.clients.lock().unwrap_or_else(|e| e.into_inner());
            for slot in clients.values_mut() {
                if let Some(a) = &mut slot.authed
                    && a.device_id == id
                {
                    a.label = updated_label.clone();
                }
            }
        }
        let status = shared.status_snapshot();
        shared.emit_changed();
        Ok(status)
    }

    pub fn revoke_device(&self, id: &str) -> Result<RemoteStatus> {
        self.revoke_device_in(None, id)
    }

    pub fn revoke_device_in(&self, data_dir: Option<&std::path::Path>, id: &str) -> Result<RemoteStatus> {
        let shared = self.require_shared_in(data_dir)?;
        let outcome = {
            let mut store = shared.store.lock().unwrap_or_else(|e| e.into_inner());
            store.revoke(id)?
        };
        match &outcome {
            RevokeOutcome::Device { id, label } => {
                shared.kick_device(id, "Access was revoked on the Mac.");
                shared.emit_activity(id, label, "revoked", "Access revoked on the Mac", true);
            }
            RevokeOutcome::Pending { id, label } => {
                shared.emit_activity(id, label, "revoked", "Pairing code cancelled", true);
            }
        }
        let status = shared.status_snapshot();
        shared.emit_changed();
        Ok(status)
    }

    pub fn revoke_all(&self) -> Result<RemoteStatus> {
        self.revoke_all_in(None)
    }

    pub fn revoke_all_in(&self, data_dir: Option<&std::path::Path>) -> Result<RemoteStatus> {
        let shared = self.require_shared_in(data_dir)?;
        let revoked = {
            let mut store = shared.store.lock().unwrap_or_else(|e| e.into_inner());
            store.revoke_all()?
        };
        shared.kick_all("Access was revoked on the Mac.");
        for (id, label) in revoked {
            shared.emit_activity(&id, &label, "revoked", "All devices revoked on the Mac", true);
        }
        let status = shared.status_snapshot();
        shared.emit_changed();
        Ok(status)
    }

    /// Records the active view on the Mac and pushes `mac.view` to connected tablets.
    pub fn set_mac_view(&self, project: Option<String>, view: Option<Value>, title: Option<String>) {
        match (project, view) {
            (Some(project), Some(view)) if view.is_object() => {
                let active = ActiveMacView { project: project.clone(), view: view.clone(), title: title.clone() };
                self.open_projects.set_active_view(Some(active));
                if let Some(shared) = self.current_shared() {
                    shared.broadcast_event(json!({
                        "event": "mac.view",
                        "project": project,
                        "view": view,
                        "title": title,
                    }));
                }
            }
            _ => {
                self.open_projects.set_active_view(None);
            }
        }
    }

    /// Broadcasts `projects.changed` to all authenticated remote clients.
    pub fn notify_projects_changed(&self, projects: Vec<Value>) {
        if let Some(shared) = self.current_shared() {
            shared.expire_applications();
            shared.broadcast_event(json!({
                "event": "projects.changed",
                "projects": projects,
            }));
        }
    }

    /// Forwards relevant live engine events (`project.changed`, `checks.changed`, `thumb.ready`)
    /// to authenticated remote clients, filtering to open projects and stripping local disk paths.
    pub fn forward_service_event(&self, event_json: &str) {
        let Some(shared) = self.current_shared() else { return };
        if !event_json.contains("project.changed")
            && !event_json.contains("checks.changed")
            && !event_json.contains("thumb.ready")
        {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(event_json) else { return };
        let Some(event_name) = val.get("event").and_then(Value::as_str) else { return };
        let Some(project) = val.get("project").and_then(Value::as_str) else { return };
        if !self.open_projects.contains(project) {
            return;
        }
        let outbound = match event_name {
            "project.changed" | "checks.changed" => val,
            "thumb.ready" => {
                let Some(name) = val.get("name").and_then(Value::as_str) else { return };
                json!({ "event": "thumb.ready", "project": project, "name": name })
            }
            _ => return,
        };
        shared.broadcast_event(outbound);
    }

    /// Returns the host's public key bytes if initialized (useful for tests/diagnostics).
    pub fn host_identity(&self) -> Option<HostIdentity> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .shared
            .as_ref()
            .map(|s| s.store.lock().unwrap_or_else(|e| e.into_inner()).identity().clone())
    }

    fn current_shared(&self) -> Option<Arc<SharedState>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.running.as_ref()?;
        guard.shared.clone()
    }

    fn ensure_shared_optional(&self, data_dir: Option<&std::path::Path>) -> Option<Arc<SharedState>> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(shared) = &guard.shared {
            return Some(shared.clone());
        }
        let dir = data_dir?;
        if !dir.join("state.json").is_file() {
            return None;
        }
        let store = DeviceStore::open(dir).ok()?;
        let shared = Arc::new(SharedState {
            service: self.service.clone(),
            stage: self.stage.clone(),
            open_projects: self.open_projects.clone(),
            data_dir: dir.to_path_buf(),
            store: Mutex::new(store),
            on_event: self.on_event.clone(),
            meta: Mutex::new(RuntimeMeta {
                on: false,
                state: "disconnected".to_owned(),
                error: None,
                host_name: default_host_name(),
                relay_url: DEFAULT_RELAY_URL.to_owned(),
                web_url: DEFAULT_WEB_URL.to_owned(),
                local_relay_port: None,
                app_version: env!("CARGO_PKG_VERSION").to_owned(),
                since: None,
            }),
            clients: Mutex::new(HashMap::new()),
            mutations: self.mutations.clone(),
            v2_instances: Mutex::new(HashMap::new()),
            requests: AtomicU64::new(0),
        });
        guard.shared = Some(shared.clone());
        Some(shared)
    }

    fn require_shared_in(&self, data_dir: Option<&std::path::Path>) -> Result<Arc<SharedState>> {
        self.ensure_shared_optional(data_dir)
            .ok_or_else(|| anyhow!("Remote Access has not been configured yet"))
    }
}

impl Drop for RemoteManager {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.lock() {
            stop_running(&mut guard);
        }
    }
}

fn stop_running(guard: &mut ManagerInner) {
    if let Some(running) = guard.running.take() {
        let _ = running.shutdown_tx.send(true);
        if let Some(relay) = running.local_relay {
            relay.stop();
        }
        let runtime = running.runtime;
        if tokio::runtime::Handle::try_current().is_ok() {
            let _ = std::thread::Builder::new()
                .name("bomcad-remote-stop".into())
                .spawn(move || runtime.shutdown_timeout(Duration::from_secs(2)))
                .map(|h| {
                    let _ = h.join();
                });
        } else {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

fn empty_status() -> RemoteStatus {
    RemoteStatus {
        on: false,
        state: "disconnected".to_owned(),
        error: None,
        host_id: None,
        host_name: String::new(),
        relay_url: DEFAULT_RELAY_URL.to_owned(),
        web_url: DEFAULT_WEB_URL.to_owned(),
        local_relay_port: None,
        connected_count: 0,
        devices: Vec::new(),
        applications: Vec::new(),
        since: None,
        requests: 0,
    }
}

fn default_host_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Mac".to_owned())
}

fn ws_config() -> WebSocketConfig {
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(MAX_WS_MESSAGE);
    cfg.max_frame_size = Some(MAX_WS_MESSAGE);
    cfg
}

async fn run_host_loop(shared: Arc<SharedState>, mut shutdown_rx: watch::Receiver<bool>) {
    let mut attempt = 0usize;
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let (relay_url, identity) = {
            let meta = shared.meta.lock().unwrap_or_else(|e| e.into_inner());
            let store = shared.store.lock().unwrap_or_else(|e| e.into_inner());
            (meta.relay_url.clone(), store.identity().clone())
        };
        let ws_url = format!("{}/v1/host/{}", relay_url.trim_end_matches('/'), identity.host_id);

        if attempt == 0 {
            shared.set_connection_state("connecting", None);
        }

        match connect_and_run(&shared, &ws_url, &identity, &mut shutdown_rx).await {
            Ok(()) => {
                // Clean disconnect or shutdown.
                attempt = 0;
                if *shutdown_rx.borrow() {
                    break;
                }
                shared.set_connection_state("connecting", None);
            }
            Err(err) => {
                if *shutdown_rx.borrow() {
                    break;
                }
                shared.set_connection_state("error", Some(format!("{err:#}")));
                let delay_ms = BACKOFF_MS[attempt.min(BACKOFF_MS.len() - 1)];
                attempt = attempt.saturating_add(1);
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                }
            }
        }
    }
    shared.clients.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

async fn connect_and_run(
    shared: &Arc<SharedState>,
    ws_url: &str,
    identity: &HostIdentity,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let mut request = ws_url.into_client_request().context("build relay WebSocket request")?;
    request.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", identity.room_auth).parse().context("Authorization header")?,
    );

    let (ws, _) = tokio::select! {
        res = connect_async_with_config(request, Some(ws_config()), false) => res.context("connect to coordinator relay")?,
        _ = shutdown_rx.changed() => return Ok(()),
    };

    shared.set_connection_state("connected", None);

    let (mut ws_sink, mut ws_stream) = ws.split();
    let (relay_tx, mut relay_rx) = mpsc::unbounded_channel::<Vec<u8>>();

    let writer = tokio::spawn(async move {
        while let Some(frame) = relay_rx.recv().await {
            if ws_sink.send(Message::Binary(frame.into())).await.is_err() {
                break;
            }
        }
        let _ = ws_sink.close().await;
    });

    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.tick().await; // consume immediate first tick

    let mut result = Ok(());
    loop {
        tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = heartbeat.tick() => {
                if relay_tx.send(encode_relay_frame(0, RELAY_PING, &[])).is_err() {
                    result = Err(anyhow!("relay uplink closed"));
                    break;
                }
            }
            next = ws_stream.next() => {
                match next {
                    Some(Ok(Message::Binary(bytes))) => {
                        let Some((cid, kind, payload)) = decode_relay_frame(&bytes) else { continue };
                        match kind {
                            RELAY_OPEN => {
                                spawn_client_session(shared.clone(), cid, identity.clone(), relay_tx.clone());
                            }
                            RELAY_DATA => {
                                let in_tx = {
                                    let clients = shared.clients.lock().unwrap_or_else(|e| e.into_inner());
                                    clients.get(&cid).map(|c| c.in_tx.clone())
                                };
                                if let Some(tx) = in_tx {
                                    let _ = tx.send(payload.to_vec());
                                }
                            }
                            RELAY_CLOSE => {
                                // Dropping in_tx closes the client session cleanly.
                                let removed = shared.clients.lock().unwrap_or_else(|e| e.into_inner()).remove(&cid);
                                if let Some(slot) = removed
                                    && let Some(authed) = slot.authed
                                {
                                    shared.emit_activity(&authed.device_id, &authed.label, "disconnected", "Disconnected", true);
                                    shared.emit_changed();
                                }
                            }
                            RELAY_PING => {
                                let _ = relay_tx.send(encode_relay_frame(0, RELAY_PONG, &[]));
                            }
                            RELAY_PONG => {}
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        break;
                    }
                    Some(Err(e)) => {
                        result = Err(anyhow!("relay connection error: {e}"));
                        break;
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    }

    writer.abort();
    // Disconnect all local client sessions when uplink drops.
    let had_authed = {
        let mut clients = shared.clients.lock().unwrap_or_else(|e| e.into_inner());
        let any = clients.values().any(|c| c.authed.is_some());
        clients.clear();
        any
    };
    if had_authed {
        shared.emit_changed();
    }
    result
}

fn spawn_client_session(
    shared: Arc<SharedState>,
    cid: u32,
    identity: HostIdentity,
    relay_tx: mpsc::UnboundedSender<Vec<u8>>,
) {
    let (in_tx, in_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (out_tx, out_rx) = mpsc::unbounded_channel::<ClientOutbound>();
    let Ok(nonce) = crate::crypto::random_bytes::<16>() else { return };
    let connection_id = crate::crypto::hex_encode(&nonce);

    {
        let mut clients = shared.clients.lock().unwrap_or_else(|e| e.into_inner());
        clients.insert(cid, ClientSlot {
            in_tx, out_tx: out_tx.clone(), authed: None, connection_id, applications: HashMap::new(),
        });
    }

    tokio::spawn(async move {
        run_client_session(shared, cid, identity, in_rx, out_tx, out_rx, relay_tx).await;
    });
}

async fn run_client_session(
    shared: Arc<SharedState>,
    cid: u32,
    identity: HostIdentity,
    mut in_rx: mpsc::UnboundedReceiver<Vec<u8>>,
    out_tx: mpsc::UnboundedSender<ClientOutbound>,
    mut out_rx: mpsc::UnboundedReceiver<ClientOutbound>,
    relay_tx: mpsc::UnboundedSender<Vec<u8>>,
) {
    // Step 1: E2EE Handshake
    let hello_bytes = match tokio::time::timeout(HANDSHAKE_TIMEOUT, in_rx.recv()).await {
        Ok(Some(bytes)) => bytes,
        _ => {
            cleanup_client(&shared, cid, &out_tx, false);
            let _ = relay_tx.send(encode_relay_frame(cid, RELAY_CLOSE, &1008u16.to_be_bytes()));
            return;
        }
    };

    let (ack_bytes, mut cipher) = match server_handshake(&identity.host_id, &identity.host_sk, &identity.host_pk, &hello_bytes) {
        Ok(pair) => pair,
        Err(_) => {
            cleanup_client(&shared, cid, &out_tx, false);
            let _ = relay_tx.send(encode_relay_frame(cid, RELAY_CLOSE, &1002u16.to_be_bytes()));
            return;
        }
    };

    if relay_tx.send(encode_relay_frame(cid, RELAY_DATA, &ack_bytes)).is_err() {
        cleanup_client(&shared, cid, &out_tx, false);
        return;
    }

    let mut authed: Option<AuthedSession> = None;
    let mut was_revoked = false;
    let app_permits = Arc::new(Semaphore::new(8));

    loop {
        tokio::select! {
            biased;
            out = out_rx.recv() => {
                let Some(out) = out else { break };
                match out {
                    ClientOutbound::Json(val) => {
                        let Ok(enc) = cipher.encrypt_json(&val) else { break };
                        if relay_tx.send(encode_relay_frame(cid, RELAY_DATA, &enc)).is_err() {
                            break;
                        }
                    }
                    ClientOutbound::AssetStream { header, req_id, bytes } => {
                        let Ok(enc_hdr) = cipher.encrypt_json(&header) else { break };
                        if relay_tx.send(encode_relay_frame(cid, RELAY_DATA, &enc_hdr)).is_err() {
                            break;
                        }
                        if bytes.is_empty() {
                            let Ok(enc_chunk) = cipher.encrypt_chunk(req_id, true, &[]) else { break };
                            if relay_tx.send(encode_relay_frame(cid, RELAY_DATA, &enc_chunk)).is_err() {
                                break;
                            }
                        } else {
                            let total_chunks = bytes.len().div_ceil(MAX_CHUNK_PAYLOAD);
                            let mut failed = false;
                            for (idx, slice) in bytes.chunks(MAX_CHUNK_PAYLOAD).enumerate() {
                                let is_final = idx + 1 == total_chunks;
                                let Ok(enc_chunk) = cipher.encrypt_chunk(req_id, is_final, slice) else {
                                    failed = true;
                                    break;
                                };
                                if relay_tx.send(encode_relay_frame(cid, RELAY_DATA, &enc_chunk)).is_err() {
                                    failed = true;
                                    break;
                                }
                            }
                            if failed {
                                break;
                            }
                        }
                    }
                    ClientOutbound::PushEvent(val) => {
                        if authed.is_none() {
                            continue;
                        }
                        let Ok(enc) = cipher.encrypt_json(&val) else { break };
                        if relay_tx.send(encode_relay_frame(cid, RELAY_DATA, &enc)).is_err() {
                            break;
                        }
                    }
                    ClientOutbound::RevokeAndClose { reason, code } => {
                        was_revoked = true;
                        let ev = json!({ "event": "session.revoked", "reason": reason });
                        if let Ok(enc) = cipher.encrypt_json(&ev) {
                            let _ = relay_tx.send(encode_relay_frame(cid, RELAY_DATA, &enc));
                        }
                        let _ = relay_tx.send(encode_relay_frame(cid, RELAY_CLOSE, &code.to_be_bytes()));
                        break;
                    }
                }
            }
            incoming = in_rx.recv() => {
                let Some(frame) = incoming else { break };
                let plaintext = match cipher.decrypt(&frame) {
                    Ok(pt) => pt,
                    Err(_) => {
                        let _ = relay_tx.send(encode_relay_frame(cid, RELAY_CLOSE, &1002u16.to_be_bytes()));
                        break;
                    }
                };
                if plaintext.first().copied() != Some(FRAME_JSON) {
                    continue;
                }
                let Ok(req) = serde_json::from_slice::<Value>(&plaintext[1..]) else {
                    continue;
                };
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let op = req.get("op").and_then(Value::as_str).unwrap_or("");

                if authed.is_none() {
                    match op {
                        "auth.pair" => {
                            let secret = req.get("secret").and_then(Value::as_str).unwrap_or("");
                            let dev = req.get("device");
                            let platform = dev.and_then(|d| d.get("platform")).and_then(Value::as_str);
                            let browser = dev.and_then(|d| d.get("browser")).and_then(Value::as_str);
                            let label = dev.and_then(|d| d.get("label")).and_then(Value::as_str);

                            let claim_res = {
                                let mut store = shared.store.lock().unwrap_or_else(|e| e.into_inner());
                                store.claim_pair(secret, platform, browser, label).map(|(pair_id, rec, tok)| {
                                    let summary = store.summary_for(&rec, true);
                                    (pair_id, rec, tok, summary)
                                })
                            };
                            match claim_res {
                                Ok((pair_id, rec, device_token, summary)) => {
                                    let session = AuthedSession { device_id: rec.id.clone(), label: rec.label.clone() };
                                    authed = Some(session.clone());
                                    if let Some(slot) = shared.clients.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&cid)
                                        && slot.out_tx.same_channel(&out_tx)
                                    {
                                        slot.authed = Some(session);
                                    } else {
                                        break;
                                    }
                                    let (host_name, app_version) = {
                                        let meta = shared.meta.lock().unwrap_or_else(|e| e.into_inner());
                                        (meta.host_name.clone(), meta.app_version.clone())
                                    };
                                    let reply = json!({
                                        "id": id,
                                        "ok": true,
                                        "result": {
                                            "device_id": rec.id,
                                            "device_token": device_token,
                                            "prefix": rec.prefix,
                                            "label": rec.label,
                                            "host_name": host_name,
                                            "app_version": app_version,
                                        }
                                    });
                                    let _ = out_tx.send(ClientOutbound::Json(reply));

                                    (shared.on_event)(json!({
                                        "event": "remote.paired",
                                        "pair_id": pair_id,
                                        "device": summary,
                                    }));
                                    let detail = match (&rec.platform, &rec.browser) {
                                        (Some(p), Some(b)) => format!("{p} · {b}"),
                                        (Some(p), None) => p.clone(),
                                        (None, Some(b)) => b.clone(),
                                        (None, None) => "Paired".to_owned(),
                                    };
                                    shared.emit_activity(&rec.id, &rec.label, "paired", &detail, true);
                                    shared.emit_changed();
                                }
                                Err(err) => {
                                    let reply = json!({
                                        "id": id,
                                        "ok": false,
                                        "error": { "code": err.code(), "message": err.message() },
                                    });
                                    let _ = out_tx.send(ClientOutbound::Json(reply));
                                }
                            }
                        }
                        "auth.session" => {
                            let device_id = req.get("device_id").and_then(Value::as_str).unwrap_or("");
                            let device_token = req.get("device_token").and_then(Value::as_str).unwrap_or("");
                            let auth_res = {
                                let mut store = shared.store.lock().unwrap_or_else(|e| e.into_inner());
                                store.authenticate_device(device_id, device_token)
                            };
                            match auth_res {
                                Ok(rec) => {
                                    let session = AuthedSession { device_id: rec.id.clone(), label: rec.label.clone() };
                                    authed = Some(session.clone());
                                    if let Some(slot) = shared.clients.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&cid)
                                        && slot.out_tx.same_channel(&out_tx)
                                    {
                                        slot.authed = Some(session);
                                    } else {
                                        break;
                                    }
                                    let (host_name, app_version) = {
                                        let meta = shared.meta.lock().unwrap_or_else(|e| e.into_inner());
                                        (meta.host_name.clone(), meta.app_version.clone())
                                    };
                                    let reply = json!({
                                        "id": id,
                                        "ok": true,
                                        "result": {
                                            "device_id": rec.id,
                                            "prefix": rec.prefix,
                                            "label": rec.label,
                                            "host_name": host_name,
                                            "app_version": app_version,
                                        }
                                    });
                                    let _ = out_tx.send(ClientOutbound::Json(reply));
                                    shared.emit_activity(&rec.id, &rec.label, "connected", "Connected", true);
                                    shared.emit_changed();
                                }
                                Err(err) => {
                                    let reply = json!({
                                        "id": id,
                                        "ok": false,
                                        "error": { "code": err.code(), "message": err.message() },
                                    });
                                    let _ = out_tx.send(ClientOutbound::Json(reply));
                                }
                            }
                        }
                        _ => {
                            let reply = json!({
                                "id": id,
                                "ok": false,
                                "error": { "code": "unauthorized", "message": "Authenticate before sending requests." },
                            });
                            let _ = out_tx.send(ClientOutbound::Json(reply));
                        }
                    }
                    continue;
                }

                // Post-auth requests
                let session = authed.as_ref().expect("checked above").clone();
                match op {
                    "api.call" => {
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
                        let params = req.get("params").cloned().unwrap_or(Value::Null);
                        if matches!(method.as_str(), "app.access" | "app.request" | "api.v2.request") {
                            let shared_c = shared.clone();
                            let out_tx_c = out_tx.clone();
                            let permits = app_permits.clone();
                            tokio::spawn(async move {
                                let _permit = if matches!(method.as_str(), "app.request" | "api.v2.request") {
                                    let Ok(p) = permits.acquire_owned().await else { return };
                                    Some(p)
                                } else {
                                    None
                                };
                                let result = shared_c
                                    .application_call(cid, &out_tx_c, &session, &method, params)
                                    .await;
                                shared_c.requests.fetch_add(1, Ordering::Relaxed);
                                let _ = shared_c
                                    .store
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .record_request(&session.device_id);
                                let response = match result {
                                    Ok(result) => json!({"id": id, "ok": true, "result": result}),
                                    Err(err) => json!({"id": id, "ok": false, "error": err.json()}),
                                };
                                let _ = out_tx_c.send(ClientOutbound::Json(response));
                            });
                            continue;
                        }
                        let shared_c = shared.clone();
                        let out_tx_c = out_tx.clone();
                        let host_name = shared.meta.lock().unwrap_or_else(|e| e.into_inner()).host_name.clone();
                        tokio::task::spawn_blocking(move || {
                            let res = api::dispatch(
                                &shared_c.service,
                                &shared_c.stage,
                                &shared_c.open_projects,
                                &host_name,
                                &method,
                                &params,
                            );
                            shared_c.requests.fetch_add(1, Ordering::Relaxed);
                            let label = shared_c
                                .store
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .record_request(&session.device_id)
                                .unwrap_or_else(|| session.label.clone());
                            match res {
                                Ok(ApiOutcome::Reply { result, activity_detail }) => {
                                    let _ = out_tx_c.send(ClientOutbound::Json(json!({
                                        "id": id,
                                        "ok": true,
                                        "result": result,
                                    })));
                                    if let Some(detail) = activity_detail {
                                        shared_c.emit_activity(&session.device_id, &label, "viewed", &detail, true);
                                    }
                                }
                                Ok(ApiOutcome::OpenOnMac { project, view }) => {
                                    (shared_c.on_event)(json!({
                                        "event": "remote.open_view",
                                        "project": project,
                                        "view": view,
                                    }));
                                    let _ = out_tx_c.send(ClientOutbound::Json(json!({
                                        "id": id,
                                        "ok": true,
                                        "result": { "sent": true },
                                    })));
                                    shared_c.emit_activity(&session.device_id, &label, "viewed", "Opened view on Mac", true);
                                }
                                Err(err) => {
                                    let _ = out_tx_c.send(ClientOutbound::Json(json!({
                                        "id": id,
                                        "ok": false,
                                        "error": err.json(),
                                    })));
                                }
                            }
                        });
                    }
                    "asset.get" => {
                        let Some(req_id) = id.as_u64().and_then(|n| u32::try_from(n).ok()) else {
                            let _ = out_tx.send(ClientOutbound::Json(json!({
                                "id": id,
                                "ok": false,
                                "error": { "code": "bad_request", "message": "asset.get requires a numeric u32 id" },
                            })));
                            continue;
                        };
                        let path = req.get("path").and_then(Value::as_str).unwrap_or("").to_owned();
                        let accept_gzip = req.get("accept_gzip").and_then(Value::as_bool).unwrap_or(true);
                        let shared_c = shared.clone();
                        let out_tx_c = out_tx.clone();
                        tokio::task::spawn_blocking(move || {
                            let res = assets::fetch(
                                &shared_c.service,
                                &shared_c.stage,
                                &shared_c.open_projects,
                                &path,
                                accept_gzip,
                            );
                            shared_c.requests.fetch_add(1, Ordering::Relaxed);
                            let label = shared_c
                                .store
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .record_request(&session.device_id)
                                .unwrap_or_else(|| session.label.clone());
                            match res {
                                Ok(asset) => {
                                    let header = json!({
                                        "id": req_id,
                                        "ok": true,
                                        "stream": true,
                                        "content_type": asset.content_type,
                                        "encoding": asset.encoding,
                                        "size": asset.bytes.len(),
                                        "etag": asset.etag,
                                    });
                                    let _ = out_tx_c.send(ClientOutbound::AssetStream {
                                        header,
                                        req_id,
                                        bytes: asset.bytes,
                                    });
                                    if let Some(detail) = asset.activity_detail {
                                        shared_c.emit_activity(&session.device_id, &label, "viewed", &detail, true);
                                    }
                                }
                                Err(err) => {
                                    let _ = out_tx_c.send(ClientOutbound::Json(json!({
                                        "id": req_id,
                                        "ok": false,
                                        "error": err.json(),
                                    })));
                                }
                            }
                        });
                    }
                    other => {
                        let _ = out_tx.send(ClientOutbound::Json(json!({
                            "id": id,
                            "ok": false,
                            "error": { "code": "unsupported", "message": format!("Unknown op {other:?}") },
                        })));
                    }
                }
            }
        }
    }

    cleanup_client(&shared, cid, &out_tx, was_revoked);
}

fn cleanup_client(shared: &Arc<SharedState>, cid: u32, out: &mpsc::UnboundedSender<ClientOutbound>, was_revoked: bool) {
    let removed = {
        let mut clients = shared.clients.lock().unwrap_or_else(|e| e.into_inner());
        if !clients.get(&cid).is_some_and(|slot| slot.out_tx.same_channel(out)) {
            return;
        }
        clients.remove(&cid)
    };
    if let Some(slot) = removed
        && let Some(authed) = slot.authed
    {
        let _ = shared.store.lock().unwrap_or_else(|e| e.into_inner()).flush();
        if !was_revoked {
            shared.emit_activity(&authed.device_id, &authed.label, "disconnected", "Disconnected", true);
        }
        shared.emit_changed();
    }
}
