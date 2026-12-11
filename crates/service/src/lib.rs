//! One request/response API over the engine, shared by the CLI, MCP and the app.
//!
//! [`API.md`](../API.md) lists the requests. [`Service::call`] answers every one of them;
//! [`Service::resolve_stage`] tells a stage what to draw for a view.

mod bom;
mod checks;
mod details;
mod digests;
pub mod history;
mod measures;
mod parts;
mod projects;
pub mod rules;
mod sample;
pub mod scenes;
mod slices;
pub mod store;
mod thumbs;
mod versions;
mod views;

pub use measures::{FitInputs, meant_of};
pub use versions::Compared;

use anyhow::Result;
use bomcad_project::Project;
use bomcad_scene::{Units, Up};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::Instant,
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
    /// `fixed`, `sliding`, `press` or `clear`, when the project declares the fit.
    pub kind: Option<String>,
    /// How far `a` must be able to move along the pull, in mm, when the project says.
    pub travel: Option<f64>,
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

/// What a stage shows besides the model: a print's toolpaths, a fit's clearance colours.
///
/// A companion is made for one view of one stage. It hands the stage its layers, takes the
/// commands that are its own, and adds its part of the view's state.
pub trait Companion: Send + Sync {
    /// Whether this companion already shows what `spec` names. When it does, it takes
    /// `spec`'s options (layer, time, pose and so on) and answers true; a companion that
    /// answers false is let go and another is made.
    fn retarget(&self, spec: &StageSpec) -> bool;
    /// Answers a command that is this companion's own; `None` for any other.
    fn command(&self, command: &Value) -> Option<anyhow::Result<Value>>;
    /// The keys this companion adds to the view's state.
    fn state(&self) -> serde_json::Map<String, Value>;
}

/// Why a request was not answered: one of API.md's codes, what happened, and what to do.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
    pub hint: Option<String>,
}

impl Failure {
    pub fn new(code: &'static str, message: impl Into<String>) -> Failure {
        Failure { code, message: message.into(), hint: None }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Failure {
        self.hint = Some(hint.into());
        self
    }

    fn json(&self) -> Value {
        let mut error = json!({ "code": self.code, "message": self.message });
        if let Some(hint) = &self.hint {
            error["hint"] = json!(hint);
        }
        error
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.hint {
            Some(hint) => write!(f, "{} ({hint})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for Failure {}

pub(crate) type Reply = std::result::Result<Value, Failure>;

pub(crate) fn bad(message: impl Into<String>) -> Failure {
    Failure::new("bad_request", message)
}

pub(crate) fn not_found(message: impl Into<String>) -> Failure {
    Failure::new("not_found", message)
}

/// One request's fields, read strictly.
pub(crate) struct Request<'a> {
    pub op: &'a str,
    pub fields: &'a Map<String, Value>,
}

impl Request<'_> {
    /// Refuses any key besides `op` and `keys`.
    pub fn allow(&self, keys: &[&str]) -> std::result::Result<(), Failure> {
        for key in self.fields.keys() {
            if key != "op" && !keys.contains(&key.as_str()) {
                let takes = if keys.is_empty() { "takes nothing else".to_owned() } else { format!("takes {}", keys.join(", ")) };
                return Err(bad(format!("{} has no key {key:?}; it {takes}", self.op)));
            }
        }
        Ok(())
    }

    pub fn text(&self, key: &str) -> std::result::Result<&str, Failure> {
        self.text_or(key)?.ok_or_else(|| bad(format!("{} needs {key}", self.op)))
    }

    pub fn text_or(&self, key: &str) -> std::result::Result<Option<&str>, Failure> {
        match self.fields.get(key) {
            None => Ok(None),
            Some(Value::String(s)) if !s.is_empty() => Ok(Some(s)),
            Some(_) => Err(bad(format!("{key} must be text"))),
        }
    }

    pub fn whole(&self, key: &str) -> std::result::Result<Option<u64>, Failure> {
        match self.fields.get(key) {
            None => Ok(None),
            Some(v) => v.as_u64().map(Some).ok_or_else(|| bad(format!("{key} must be a whole number"))),
        }
    }

    pub fn texts(&self, key: &str) -> std::result::Result<Option<Vec<String>>, Failure> {
        match self.fields.get(key) {
            None => Ok(None),
            Some(Value::Array(items)) => items
                .iter()
                .map(|i| i.as_str().map(str::to_owned).ok_or_else(|| bad(format!("{key} must be a list of text"))))
                .collect::<std::result::Result<Vec<_>, _>>()
                .map(Some),
            Some(_) => Err(bad(format!("{key} must be a list of text"))),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.get(key)
    }
}

type Listener = Box<dyn Fn(&str) + Send + Sync>;

/// An open project and what the engine remembers about it.
pub(crate) struct Open {
    pub handle: String,
    pub project: Arc<Project>,
    pub options: bomcad_project::Options,
    /// The last result of each check, by id.
    pub checks: BTreeMap<String, Value>,
    /// The checks the background measurer has yet to measure for this reading of the project.
    pub measuring: BTreeSet<String>,
    /// Counts the readings of the project; a measurement of an older one is let go.
    pub generation: u64,
    /// Model files that changed on disk since the engine last saw them.
    pub on_disk: Vec<Value>,
}

pub(crate) struct Inner {
    cache_dir: PathBuf,
    listeners: Mutex<Vec<Listener>>,
    projects: Mutex<Vec<Open>>,
    next: AtomicU64,
    scenes: Arc<scenes::Scenes>,
    digests: Arc<digests::Digests>,
    thumbs: thumbs::Thumbs,
    results: checks::Results,
    measurer: Arc<checks::Measurer>,
    history: Arc<history::History>,
    comparisons: versions::Comparisons,
    /// Held while a project is read again, so two requests that find it changed read it once.
    reading: Mutex<()>,
}

/// The engine behind every request. Cheap to clone; every clone is the same engine.
#[derive(Clone)]
pub struct Service {
    inner: Arc<Inner>,
}

/// Every op [`Service::answer`] answers besides the scene questions of [`scenes::OPS`].
pub const OPS: [&str; 26] = [
    "project.open", "project.close", "project.refresh", "project.sample", "parts.list", "part.details", "view.details", "thumb",
    "link.parse", "link.format", "view.resolve", "checks.list", "check.run", "changes.list", "versions.list", "compare.summary",
    "change.get", "guides.list", "ping", "print.summary", "print.targets", "fit.measure", "fit.choices", "cost.summary", "build.plan", "bom",
];

/// Memory the scene store may hold in decoded scenes, in MiB, unless told otherwise.
pub const CACHE_MB: u64 = 768;

/// Lowers the calling thread's priority below everything a person is waiting on.
pub(crate) fn lower_priority() {
    #[cfg(target_os = "macos")]
    // Sets this thread's own scheduling class; it takes no pointers.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

impl Service {
    /// `cache_dir` holds thumbnails, converted models and model history.
    pub fn new(cache_dir: &Path) -> Result<Service> {
        Service::with_budget(cache_dir, CACHE_MB)
    }

    /// A service whose scene store holds at most `cache_mb` MiB of decoded scenes.
    pub fn with_budget(cache_dir: &Path, cache_mb: u64) -> Result<Service> {
        std::fs::create_dir_all(cache_dir)?;
        let cache_dir = cache_dir.canonicalize()?;
        bomcad_io::trim_step_cache(&cache_dir.join("step"), bomcad_io::STEP_CACHE_BYTES);
        let digests = Arc::new(digests::Digests::new(cache_dir.join("digests.json")));
        Ok(Service {
            inner: Arc::new(Inner {
                thumbs: thumbs::Thumbs::new(&cache_dir, digests.clone()),
                history: Arc::new(history::History::new(&cache_dir, digests.clone())),
                comparisons: Default::default(),
                reading: Mutex::new(()),
                results: checks::Results::new(&cache_dir),
                digests,
                cache_dir,
                listeners: Mutex::new(Vec::new()),
                projects: Mutex::new(Vec::new()),
                next: AtomicU64::new(1),
                scenes: Arc::new(scenes::Scenes::new(cache_mb)?),
                measurer: checks::Measurer::new(),
            }),
        })
    }

    pub fn cache_dir(&self) -> &Path {
        &self.inner.cache_dir
    }

    /// The engine's stage: its GPU device and the models on it, which every view, picture and
    /// thumbnail of the engine shares. Made on the first call.
    pub fn stage(&self) -> Arc<bomcad_render::model::Stage> {
        self.inner.scenes.stage()
    }

    /// Answers one request. The reply is always a JSON object with `ok`.
    pub fn call(&self, request_json: &str) -> String {
        let started = Instant::now();
        let answer = match serde_json::from_str::<Value>(request_json) {
            Err(e) => Err(bad(format!("a request is one JSON object: {e}"))),
            Ok(request) => self.answer(&request),
        };
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        match answer {
            Ok(result) => json!({ "ok": true, "elapsed_ms": elapsed_ms, "result": result }),
            Err(failure) => json!({ "ok": false, "elapsed_ms": elapsed_ms, "error": failure.json() }),
        }
        .to_string()
    }

    /// Answers one request already read as JSON: its result, or why not.
    pub fn answer(&self, request: &Value) -> std::result::Result<Value, Failure> {
        let Some(fields) = request.as_object() else {
            return Err(bad("a request is a JSON object with an \"op\""));
        };
        let op = match fields.get("op") {
            Some(Value::String(op)) => op.as_str(),
            Some(_) => return Err(bad("op must be text")),
            None => return Err(bad("a request is a JSON object with an \"op\"")),
        };
        let request = Request { op, fields };
        if let (Some(Value::String(handle)), false) = (fields.get("project"), op == "project.refresh") {
            self.keep_current(handle);
        }
        match op {
            "project.open" => projects::open(self, &request),
            "project.close" => projects::close(self, &request),
            "project.refresh" => projects::refresh(self, &request),
            "project.sample" => projects::sample(self, &request),
            "parts.list" => parts::list(self, &request),
            "part.details" => parts::details(self, &request),
            "view.details" => details::op(self, &request),
            "thumb" => parts::thumb(self, &request),
            "link.parse" => views::parse(&request),
            "link.format" => views::format(&request),
            "view.resolve" => views::resolve(self, &request),
            "checks.list" => checks::list(self, &request, false),
            "check.run" => checks::list(self, &request, true),
            "changes.list" => projects::changes(self, &request),
            "versions.list" => versions::list(self, &request),
            "compare.summary" => versions::summary(self, &request),
            "versions.storage" => versions::storage(self, &request),
            "versions.clear" => versions::clear(self, &request),
            "change.get" => projects::change(self, &request),
            "guides.list" => projects::guides(self, &request),
            "ping" => {
                request.allow(&[])?;
                Ok(json!({ "protocol": 1, "version": env!("CARGO_PKG_VERSION") }))
            }
            "print.summary" => measures::print_summary(self, &request),
            "print.targets" => Err(Failure::new("unsupported", "print.targets is not answered by the engine: the app finds what prints on the Mac")),
            "fit.measure" => measures::op(self, &request),
            "fit.choices" => measures::choices(self, &request),
            "bom" => bom::op(self, &request),
            "cost.summary" | "build.plan" => Err(Failure::new("unsupported", format!("{op} is not answered by this build"))),
            op if scenes::OPS.contains(&op) => self.scene_op(&request),
            _ => Err(Failure::new("unsupported", format!("no op named {op:?}")).hint(format!("the ops are {}, and the scene questions {}", OPS.join(", "), scenes::OPS.join(", ")))),
        }
    }

    /// Answers a scene question with the command line's old reply: the result, or an error
    /// as one line of text. `scene` is an absolute path.
    pub fn scene_question(&self, request: &Value) -> Result<Value> {
        self.inner.scenes.answer(request)
    }

    /// What the scene store and the renderer hold.
    pub fn scene_status(&self) -> Value {
        match self.inner.scenes.store() {
            Ok(store) => json!({
                "cache": store.status(),
                "render": self.inner.scenes.render_status(),
                "thumbs": { "drawn": self.inner.thumbs.drawn() },
            }),
            Err(_) => json!({ "error": "the scene store stopped after a failure" }),
        }
    }

    fn scene_op(&self, request: &Request) -> Reply {
        let mut fields = request.fields.clone();
        let project = fields.remove("project");
        let name = fields.remove("name");
        let mut allowed: Vec<&str> = vec!["scene", "units", "up"];
        match request.op {
            "info" => (),
            "check" => allowed.push("rules"),
            "render" => allowed.extend(["job", "jobs"]),
            "list" => allowed.push("job"),
            _ => allowed.clear(),
        }
        if !allowed.is_empty() {
            Request { op: request.op, fields: &fields }.allow(&allowed)?;
        }
        match (project, name) {
            (Some(Value::String(handle)), Some(Value::String(name))) => {
                if fields.contains_key("scene") {
                    return Err(bad(format!("{} takes scene, or project and name, not both", request.op)));
                }
                let open = self.project(&handle)?;
                let model = views::model_of(&open, &name)?;
                let read = open.path(&model.read);
                self.inner.history.remember(&open.root, &read, bomcad_io::LoadOptions { units: model.units, up: model.up });
                fields.insert("scene".into(), json!(read));
                if let (Some(units), false) = (model.units, fields.contains_key("units")) {
                    fields.insert("units".into(), json!(units.name()));
                }
                if let (Some(up), false) = (model.up, fields.contains_key("up")) {
                    fields.insert("up".into(), json!(bomcad_project::config::up_name(up)));
                }
            }
            (None, None) => {
                if !fields.get("scene").and_then(Value::as_str).is_some_and(|s| Path::new(s).is_absolute()) {
                    return Err(bad(format!("{} needs scene (an absolute path), or project and name", request.op)));
                }
            }
            _ => return Err(bad(format!("{} names a project's scene with project and name, both text", request.op))),
        }
        self.scene_question(&Value::Object(fields)).map_err(|e| {
            let message = format!("{e:#}");
            let code = if message.contains("scene not found") || message.contains("cannot read") || message.contains("changed while it was read") {
                "unreadable"
            } else if message.contains(" matches ") && message.contains(" solids") {
                "ambiguous"
            } else if message.contains("no solid") || message.contains("matched no") || message.contains("matches no") {
                "not_found"
            } else {
                "bad_request"
            };
            Failure::new(code, message)
        })
    }

    /// `listener` hears every event the engine raises, as one JSON object each, on an engine thread.
    pub fn subscribe(&self, listener: impl Fn(&str) + Send + Sync + 'static) {
        self.inner.listeners.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(listener));
    }

    /// Raises an event to every listener.
    pub fn emit(&self, event: &Value) {
        let text = event.to_string();
        for listener in self.inner.listeners.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            listener(&text);
        }
    }

    /// What a stage draws for `view` (a View as `API.md` describes) of an open project.
    pub fn resolve_stage(&self, project: &str, view: &Value) -> Result<StageSpec> {
        self.keep_current(project);
        let open = self.project(project)?;
        Ok(versions::resolved(self, &open, views::stage(&open, view)?)?)
    }

    /// The open project behind a handle.
    pub(crate) fn project(&self, handle: &str) -> std::result::Result<Arc<Project>, Failure> {
        let projects = self.inner.projects.lock().unwrap_or_else(|e| e.into_inner());
        projects
            .iter()
            .find(|o| o.handle == handle)
            .map(|o| o.project.clone())
            .ok_or_else(|| not_found(format!("no open project {handle:?}")).hint("open it with project.open"))
    }

    pub(crate) fn with_open<T>(&self, handle: &str, f: impl FnOnce(&mut Open) -> T) -> std::result::Result<T, Failure> {
        let mut projects = self.inner.projects.lock().unwrap_or_else(|e| e.into_inner());
        let open = projects.iter_mut().find(|o| o.handle == handle).ok_or_else(|| not_found(format!("no open project {handle:?}")).hint("open it with project.open"))?;
        Ok(f(open))
    }

    /// Reads the open project behind `handle` again when any file or folder it was read from
    /// changed since, so every answer is about the folder as it is now. Every request that
    /// names a project comes through here first.
    pub(crate) fn keep_current(&self, handle: &str) {
        let Ok(project) = self.project(handle) else { return };
        if project.stale().is_none() {
            return;
        }
        let _reading = self.inner.reading.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(project) = self.project(handle) else { return };
        if let Some(paths) = project.stale() {
            let _ = projects::reread(self, handle, &paths);
        }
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
        assert!(reply["error"]["hint"].as_str().unwrap().starts_with("the ops are project.open, project.close"));
        for op in OPS {
            let reply: Value = serde_json::from_str(&service.call(&json!({"op": op}).to_string())).unwrap();
            assert_ne!(reply["error"]["message"], format!("no op named {op:?}"), "{op} is answered");
        }
        let reply: Value = serde_json::from_str(&service.call(r#"{"op":"ping","extra":1}"#)).unwrap();
        assert_eq!(reply["error"]["code"], "bad_request");
        assert_eq!(reply["error"]["message"], "ping has no key \"extra\"; it takes nothing else");
    }
}
