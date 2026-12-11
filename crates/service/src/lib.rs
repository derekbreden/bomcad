//! One request/response API over the engine, shared by the CLI, MCP and the app.
//!
//! [`API.md`](../API.md) lists the requests.

use anyhow::{Result, bail};
use bomcad_scene::{Units, Up};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// A model file and how to read it.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneFile {
    pub path: PathBuf,
    pub units: Option<Units>,
    pub up: Option<Up>,
}

/// A sliced file and the plate of it to show, counted from 1.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintFile {
    pub path: PathBuf,
    pub plate: u32,
}

/// The two sides of a fit as solid globs, and how they come apart.
#[derive(Clone, Debug, PartialEq)]
pub struct FitSides {
    pub a: Vec<String>,
    pub b: Vec<String>,
    /// The direction `a` leaves `b`, when the project states it.
    pub pull: Option<[f64; 3]>,
    /// The clearance meant, least and most, in mm.
    pub meant: Option<[f64; 2]>,
}

/// What a stage draws for one view of a project.
#[derive(Clone, Debug, PartialEq)]
pub struct StageSpec {
    pub title: String,
    pub subtitle: String,
    pub scene: Option<SceneFile>,
    /// The solids of `scene` that are the thing viewed, as globs; empty for all.
    pub solids: Vec<String>,
    pub print: Option<PrintFile>,
    pub fit: Option<FitSides>,
    /// The view with every name resolved and every default filled in.
    pub view: Value,
}

type Listener = Box<dyn Fn(&str) + Send + Sync>;

struct Inner {
    cache_dir: PathBuf,
    listeners: Mutex<Vec<Listener>>,
}

/// The engine behind every request. Cheap to clone; every clone is the same engine.
#[derive(Clone)]
pub struct Service {
    inner: Arc<Inner>,
}

impl Service {
    /// `cache_dir` holds thumbnails, converted models and model history.
    pub fn new(cache_dir: &Path) -> Result<Service> {
        std::fs::create_dir_all(cache_dir)?;
        Ok(Service { inner: Arc::new(Inner { cache_dir: cache_dir.to_owned(), listeners: Mutex::new(Vec::new()) }) })
    }

    pub fn cache_dir(&self) -> &Path {
        &self.inner.cache_dir
    }

    /// Answers one request. The reply is always a JSON object with `ok`.
    pub fn call(&self, request_json: &str) -> String {
        let op = serde_json::from_str::<Value>(request_json)
            .ok()
            .and_then(|request| request.get("op").and_then(Value::as_str).map(str::to_owned));
        let error = match op {
            None => json!({ "code": "bad_request", "message": "a request is a JSON object with an \"op\"" }),
            Some(op) => json!({ "code": "unsupported", "message": format!("no op named {op:?}") }),
        };
        json!({ "ok": false, "error": error }).to_string()
    }

    /// `listener` hears every event the engine raises, as one JSON object each, on an engine thread.
    pub fn subscribe(&self, listener: impl Fn(&str) + Send + Sync + 'static) {
        self.inner.listeners.lock().unwrap().push(Box::new(listener));
    }

    /// Raises an event to every listener.
    pub fn emit(&self, event: &Value) {
        let text = event.to_string();
        for listener in self.inner.listeners.lock().unwrap().iter() {
            listener(&text);
        }
    }

    /// What a stage draws for `view` (a View as `API.md` describes) of an open project.
    pub fn resolve_stage(&self, project: &str, _view: &Value) -> Result<StageSpec> {
        bail!("no open project {project:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reply_says_ok_or_why_not() {
        let service = Service::new(&std::env::temp_dir().join(format!("bomcad-service-{}", std::process::id()))).unwrap();
        let reply: Value = serde_json::from_str(&service.call("not json")).unwrap();
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "bad_request");
        let reply: Value = serde_json::from_str(&service.call(r#"{"op":"nope"}"#)).unwrap();
        assert_eq!(reply["error"]["code"], "unsupported");
    }
}
