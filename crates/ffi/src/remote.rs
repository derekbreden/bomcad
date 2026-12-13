//! Remote Access management ops (`remote.*`) intercepted in `bc_call`.
//!
//! Implements Section 5 of `PROTOCOL.md`, sharing [`OpenProjects`] with `agents`,
//! forwarding live `Service` events via a weak subscriber, and emitting `remote.*`
//! host events through the engine's `Gate`.

use crate::Gate;
use bomcad_erp_core::Role;
use bomcad_remote::{
    DEFAULT_PAIR_TTL_SECONDS, DEFAULT_RELAY_URL, DEFAULT_WEB_URL, HostEventCallback, OpenProjects, RemoteManager, StartConfig,
};
use bomcad_render::model::Stage;
use bomcad_server::{AppState, DefaultActorConfig, ServerConfig};
use bomcad_service::Service;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Instant,
};

type Answer = Result<Value, (&'static str, String)>;

pub(crate) struct Remote {
    manager: Arc<RemoteManager>,
    open_projects: Arc<OpenProjects>,
    app_states: Mutex<BTreeMap<PathBuf, Weak<bomcad_server::state::ServerState>>>,
}

impl Remote {
    pub(crate) fn new(service: &Service, stage: Arc<Stage>, gate: Arc<Gate>, open_projects: Arc<OpenProjects>) -> Self {
        let on_event: HostEventCallback = Arc::new(move |event| gate.emit(&event));
        let manager = Arc::new(RemoteManager::new(service.clone(), stage, open_projects.clone(), on_event));
        let weak = Arc::downgrade(&manager);
        service.subscribe(move |event_json| {
            if let Some(mgr) = weak.upgrade() {
                mgr.forward_service_event(event_json);
            }
        });
        Self { manager, open_projects, app_states: Mutex::new(BTreeMap::new()) }
    }

    /// Answers `remote.*` requests before `Service::call`; returns `None` for any other op.
    pub(crate) fn answer(&self, request: &str) -> Option<String> {
        if !request.contains("remote.") {
            return None;
        }
        let parsed: Value = serde_json::from_str(request).ok()?;
        let fields = parsed.as_object()?;
        let op = fields.get("op")?.as_str()?;
        if !op.starts_with("remote.") {
            return None;
        }
        let started = Instant::now();
        let answer = match op {
            "remote.start" => self.start(fields),
            "remote.stop" => allow(op, fields, &[]).map(|()| json!(self.manager.stop())),
            "remote.status" => self.status(fields),
            "remote.pair.create" => self.pair_create(fields),
            "remote.device.rename" => self.device_rename(fields),
            "remote.device.revoke" => self.device_revoke(fields),
            "remote.device.revoke_all" => self.device_revoke_all(fields),
            "remote.application.grant" | "remote.application.revoke" | "remote.application.vaults" => {
                self.application(op, fields)
            }
            "remote.mac_view" => self.mac_view(fields),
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

    /// Observes `project.open` and `project.close` to keep [`OpenProjects`] current
    /// (shared with `agents`) and broadcast `projects.changed` to connected remote tablets.
    pub(crate) fn observe(&self, request: &str, reply: &str) {
        if !request.contains("project.open") && !request.contains("project.close") {
            return;
        }
        let (Ok(request), Ok(reply)) = (serde_json::from_str::<Value>(request), serde_json::from_str::<Value>(reply)) else {
            return;
        };
        if reply["ok"] != true {
            return;
        }
        match request["op"].as_str() {
            Some("project.open") => {
                if let Some(updated) = self.open_projects.observe_open(&reply["result"]) {
                    self.manager.notify_projects_changed(updated);
                }
            }
            Some("project.close") => {
                if let Some(handle) = request["project"].as_str()
                    && let Some(updated) = self.open_projects.remove(handle)
                {
                    self.manager.notify_projects_changed(updated);
                }
            }
            _ => {}
        }
    }

    fn start(&self, fields: &Map<String, Value>) -> Answer {
        allow(
            "remote.start",
            fields,
            &["data_dir", "host_name", "relay_url", "web_url", "local_relay_port", "app_version"],
        )?;
        let data_dir = required_text(fields, "data_dir", "remote.start")?;
        let host_name = optional_text(fields, "host_name")?.unwrap_or_default().to_owned();
        let relay_url = optional_text(fields, "relay_url")?.unwrap_or(DEFAULT_RELAY_URL).to_owned();
        let web_url = optional_text(fields, "web_url")?.unwrap_or(DEFAULT_WEB_URL).to_owned();
        let app_version = optional_text(fields, "app_version")?.unwrap_or(env!("CARGO_PKG_VERSION")).to_owned();
        let local_relay_port = match fields.get("local_relay_port") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let p = v
                    .as_u64()
                    .filter(|p| *p <= u16::MAX as u64)
                    .ok_or(("bad_request", "local_relay_port must be null or a whole number from 0 to 65535".to_owned()))?;
                Some(p as u16)
            }
        };

        let config = StartConfig {
            data_dir: PathBuf::from(data_dir),
            host_name,
            relay_url,
            web_url,
            local_relay_port,
            app_version,
        };
        let status = self.manager.start(config).map_err(map_error)?;
        Ok(json!(status))
    }

    fn pair_create(&self, fields: &Map<String, Value>) -> Answer {
        allow("remote.pair.create", fields, &["label", "ttl_seconds"])?;
        let label = optional_text(fields, "label")?;
        let ttl_seconds = match fields.get("ttl_seconds") {
            None | Some(Value::Null) => DEFAULT_PAIR_TTL_SECONDS,
            Some(v) => v
                .as_u64()
                .filter(|t| (1..=86_400).contains(t))
                .ok_or(("bad_request", "ttl_seconds must be a whole number from 1 to 86400".to_owned()))?,
        };
        let created = self.manager.create_pair(label, ttl_seconds).map_err(map_error)?;
        Ok(json!(created))
    }

    fn status(&self, fields: &Map<String, Value>) -> Answer {
        allow("remote.status", fields, &["data_dir"])?;
        let data_dir = optional_text(fields, "data_dir")?.map(PathBuf::from);
        Ok(json!(self.manager.status_in(data_dir.as_deref())))
    }

    fn device_rename(&self, fields: &Map<String, Value>) -> Answer {
        allow("remote.device.rename", fields, &["id", "label", "data_dir"])?;
        let id = required_text(fields, "id", "remote.device.rename")?;
        let label = required_text(fields, "label", "remote.device.rename")?;
        let data_dir = optional_text(fields, "data_dir")?.map(PathBuf::from);
        let status = self.manager.rename_device_in(data_dir.as_deref(), id, label).map_err(map_error)?;
        Ok(json!(status))
    }

    fn device_revoke(&self, fields: &Map<String, Value>) -> Answer {
        allow("remote.device.revoke", fields, &["id", "data_dir"])?;
        let id = required_text(fields, "id", "remote.device.revoke")?;
        let data_dir = optional_text(fields, "data_dir")?.map(PathBuf::from);
        let status = self.manager.revoke_device_in(data_dir.as_deref(), id).map_err(map_error)?;
        Ok(json!(status))
    }

    fn device_revoke_all(&self, fields: &Map<String, Value>) -> Answer {
        allow("remote.device.revoke_all", fields, &["data_dir"])?;
        let data_dir = optional_text(fields, "data_dir")?.map(PathBuf::from);
        let status = self.manager.revoke_all_in(data_dir.as_deref()).map_err(map_error)?;
        Ok(json!(status))
    }

    fn open_application_state(&self, root: &Path) -> anyhow::Result<AppState> {
        let root = root.canonicalize()?;
        anyhow::ensure!(root.is_dir(), "Choose an existing workspace folder.");
        anyhow::ensure!(!root.join("vault.json").is_file(), "Open this company in Books.");
        for file in [
            "server.sqlite",
            "server.sqlite-shm",
            "server.sqlite-wal",
            "server.sqlite-journal",
        ] {
            anyhow::ensure!(!root.join(file).is_symlink(), "Open the original workspace folder.");
        }
        let mut states = self
            .app_states
            .lock()
            .map_err(|_| anyhow::anyhow!("Workspace unavailable."))?;
        if let Some(inner) = states.get(&root).and_then(Weak::upgrade) {
            return Ok(AppState { inner });
        }
        states.retain(|_, state| state.strong_count() != 0);
        let actor = DefaultActorConfig {
            role: Role::Auditor,
            actor_id: "mac-auditor".into(),
            display_name: "Mac reader".into(),
        };
        let config = ServerConfig::new(&root)
            .with_default_actor(actor)
            .with_hsm_path(Some(root.to_owned()));
        let state = AppState::open_embedded(config)?;
        states.insert(root, Arc::downgrade(&state.inner));
        Ok(state)
    }

    fn application(&self, op: &str, fields: &Map<String, Value>) -> Answer {
        let project = required_text(fields, "project", op)?;
        let state = || {
            let root = self.open_projects.root_of(project)
                .filter(|root| root.canonicalize().ok().as_ref() == Some(root))
                .ok_or(("forbidden", "Open this project on the Mac first.".to_owned()))?;
            self.open_application_state(&root)
                .map_err(|_| ("unavailable", "The project workspace could not be opened.".to_owned()))
        };
        if op == "remote.application.vaults" {
            allow(op, fields, &["project"])?;
            return Ok(bomcad_remote::application_choices(&state()?));
        }
        let device = required_text(fields, "device_id", op)?;
        let connection = required_text(fields, "connection_id", op)?;
        if op == "remote.application.revoke" {
            allow(op, fields, &["device_id", "connection_id", "project"])?;
            self.manager.revoke_application(device, connection, project)
        } else {
            allow(op, fields, &["device_id", "connection_id", "project", "scope"])?;
            let scope = serde_json::from_value(fields.get("scope").cloned().unwrap_or(Value::Null))
                .map_err(|_| ("bad_request", "Choose the access to share.".to_owned()))?;
            self.manager.grant_application(device, connection, project, state()?, scope)
        }
        .map_err(|e| ("forbidden", e.to_string()))?;
        Ok(json!(self.manager.status()))
    }

    fn mac_view(&self, fields: &Map<String, Value>) -> Answer {
        allow("remote.mac_view", fields, &["project", "view", "title"])?;
        let project = optional_text(fields, "project")?.map(str::to_owned);
        let view = match fields.get("view") {
            None | Some(Value::Null) => None,
            Some(v) if v.is_object() => Some(v.clone()),
            Some(_) => return Err(("bad_request", "view must be a JSON object or null".to_owned())),
        };
        let title = optional_text(fields, "title")?.map(str::to_owned);
        self.manager.set_mac_view(project, view, title);
        Ok(json!({ "sent": true }))
    }
}

fn required_text<'a>(fields: &'a Map<String, Value>, key: &str, op: &str) -> Result<&'a str, (&'static str, String)> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ("bad_request", format!("{op} needs {key}, non-empty text")))
}

fn optional_text<'a>(fields: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, (&'static str, String)> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(("bad_request", format!("{key} must be text or null"))),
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

fn map_error(err: anyhow::Error) -> (&'static str, String) {
    if err
        .chain()
        .any(|cause| cause.downcast_ref::<io::Error>().is_some_and(|io_err| io_err.kind() == io::ErrorKind::AddrInUse))
    {
        return ("port_in_use", format!("{err:#}"));
    }
    let msg = format!("{err:#}");
    if msg.contains("no device or pending pairing") {
        ("not_found", msg)
    } else if msg.contains("not turned on") || msg.contains("not initialized") || msg.contains("not been configured") {
        ("not_running", msg)
    } else if msg.contains("must not be empty") {
        ("bad_request", msg)
    } else {
        ("internal", msg)
    }
}

#[cfg(test)]
mod tests {
    use crate::{bc_call, bc_engine_free, bc_engine_new, bc_engine_on_event, bc_free};
    use serde_json::{Value, json};
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        sync::Mutex,
        time::{Duration, Instant},
    };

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
        heard
            .lock()
            .unwrap()
            .push(serde_json::from_str(unsafe { CStr::from_ptr(event) }.to_str().unwrap()).unwrap());
    }

    #[test]
    fn remote_ffi_lifecycle_start_pair_rename_revoke_stop() {
        let base = std::env::temp_dir().join(format!("bomcad-ffi-remote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let cache = base.join("cache");
        let data = base.join("remote-data");

        let options = CString::new(json!({ "cache_dir": cache }).to_string()).unwrap();
        let engine = unsafe { bc_engine_new(options.as_ptr()) };
        assert!(!engine.is_null());

        let heard: &'static Heard = Box::leak(Box::new(Mutex::new(Vec::new())));
        unsafe { bc_engine_on_event(engine, Some(hear), heard as *const Heard as *mut c_void) };

        // Initially off
        let status = call(engine, json!({ "op": "remote.status" }));
        assert_eq!(status["ok"], true, "{status}");
        assert_eq!(status["result"]["on"], false);
        assert_eq!(status["result"]["state"], "disconnected");

        // Unknown field rejected
        assert_eq!(call(engine, json!({ "op": "remote.status", "bogus": 1 }))["error"]["code"], "bad_request");

        // Start with local relay on ephemeral port 0
        let started = call(
            engine,
            json!({
                "op": "remote.start",
                "data_dir": data,
                "host_name": "Test MacBook",
                "web_url": "https://bomcad.com/remote/",
                "local_relay_port": 0,
                "app_version": "0.1.0-test",
            }),
        );
        assert_eq!(started["ok"], true, "{started}");
        assert_eq!(started["result"]["on"], true);
        let local_port = started["result"]["local_relay_port"].as_u64().unwrap() as u16;
        assert!(local_port > 0);
        assert_eq!(started["result"]["relay_url"], format!("ws://127.0.0.1:{local_port}"));
        let host_id = started["result"]["host_id"].as_str().unwrap().to_owned();
        assert_eq!(host_id.len(), 22);

        // Wait until host connects to local relay
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let st = call(engine, json!({ "op": "remote.status" }));
            if st["result"]["state"] == "connected" {
                break;
            }
            assert!(Instant::now() < deadline, "host never connected to local relay: {st}");
            std::thread::sleep(Duration::from_millis(20));
        }

        // Create pairing code
        let created = call(engine, json!({ "op": "remote.pair.create", "label": "Bench iPad", "ttl_seconds": 600 }));
        assert_eq!(created["ok"], true, "{created}");
        let pair_id = created["result"]["id"].as_str().unwrap().to_owned();
        let url = created["result"]["url"].as_str().unwrap().to_owned();
        assert!(pair_id.starts_with("pair_"));
        assert!(url.starts_with(&format!("https://bomcad.com/remote/#h={host_id}&pk=")));
        assert!(url.contains("&p=bcr_p_"));
        assert!(url.contains(&format!("&r=ws%3A%2F%2F127.0.0.1%3A{local_port}")));

        // Status shows pending slot (without secret!)
        let st = call(engine, json!({ "op": "remote.status" }));
        let devices = st["result"]["devices"].as_array().unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0]["id"], pair_id);
        assert_eq!(devices[0]["status"], "pending");
        assert_eq!(devices[0]["label"], "Bench iPad");
        assert!(devices[0]["connection_id"].is_null());
        assert_eq!(st["result"]["applications"], json!([]));
        assert!(!st.to_string().contains(url.split("&p=").nth(1).unwrap().split('&').next().unwrap()));

        let folder = base.join("project");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("bomcad.toml"), "name = \"Workshop\"\n").unwrap();
        let opened = call(engine, json!({"op":"project.open", "root":folder}));
        let project = opened["result"]["project"].as_str().unwrap();
        let choices = call(engine, json!({"op":"remote.application.vaults", "project":project}));
        assert_eq!(choices["result"], json!({"vaults":[], "companies":[], "plants":[]}), "{choices}");
        let pending = call(engine, json!({
            "op":"remote.application.grant", "device_id":pair_id, "connection_id":"pending",
            "project":project, "scope":{"operations":"auditor"}
        }));
        assert_eq!(pending["error"]["code"], "forbidden");
        let wrong = call(engine, json!({"op":"remote.application.vaults","project":project,"workspace":folder}));
        assert_eq!(wrong["error"]["code"], "bad_request");
        assert_eq!(call(engine, json!({"op":"project.close", "project":project}))["ok"], true);
        let closed = call(engine, json!({"op":"remote.application.vaults", "project":project}));
        assert_eq!(closed["error"]["code"], "forbidden");

        // Rename pending slot
        let renamed = call(engine, json!({ "op": "remote.device.rename", "id": pair_id, "label": "Shop iPad" }));
        assert_eq!(renamed["ok"], true, "{renamed}");
        assert_eq!(renamed["result"]["devices"][0]["label"], "Shop iPad");

        // Broadcast active Mac view
        let mac_view = call(
            engine,
            json!({ "op": "remote.mac_view", "project": "p1", "view": { "view": "3d", "name": "bracket" }, "title": "Bracket" }),
        );
        assert_eq!(mac_view["ok"], true, "{mac_view}");
        assert_eq!(mac_view["result"]["sent"], true);

        // Revoke pending slot
        let revoked = call(engine, json!({ "op": "remote.device.revoke", "id": pair_id }));
        assert_eq!(revoked["ok"], true, "{revoked}");
        assert!(revoked["result"]["devices"].as_array().unwrap().is_empty());

        // Stop remote
        let stopped = call(engine, json!({ "op": "remote.stop" }));
        assert_eq!(stopped["ok"], true, "{stopped}");
        assert_eq!(stopped["result"]["on"], false);
        assert_eq!(stopped["result"]["state"], "disconnected");

        // Verify remote.changed events were emitted
        let events = heard.lock().unwrap().clone();
        assert!(events.iter().any(|e| e["event"] == "remote.changed" && e["status"]["state"] == "connected"));
        assert!(events.iter().any(|e| e["event"] == "remote.changed" && e["status"]["on"] == false));

        unsafe { bc_engine_free(engine) };
        let _ = std::fs::remove_dir_all(&base);
    }
}
