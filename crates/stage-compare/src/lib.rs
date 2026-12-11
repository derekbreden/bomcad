//! Two versions of a model on one stage, from the same camera: a wipe the person drags, the
//! difference tinted, and flip.
//!
//! [`open`] returns at once, the stage still showing what it showed. The comparison is made (or
//! found in the cache) on a thread of its own, and only then does the stage show something new,
//! so it says it has loaded once both versions and the comparison's geometry are on it: the
//! compare scene, which holds every solid of the current version once and the earlier version of
//! each solid that changed, so the two versions share the GPU's copy of every solid they have in
//! common; or, with nothing to compare against, the file as it is now.
//! Commands and `compare.report` are in [`Comparing::command`]; the View keys it reads and writes
//! are `compare`, `was` and `wipe`.

mod layer;

pub use layer::{CompareLayer, Mode, Names, Picture};

use anyhow::{Context, Result, anyhow, bail};
use bomcad_compare::Change;
use bomcad_render::viewport::{Show, Viewport};
use bomcad_service::{Companion, Compared, Failure, SceneFile, Service, StageSpec};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant, SystemTime};

/// The View keys the companion keeps itself.
const KEYS: [&str; 3] = ["compare", "was", "wipe"];
/// How often the model file is looked at for a change.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// Where the divider stands unless a View says.
pub const WIPE: f64 = 0.5;
/// How often a comparison under way says how far it has got.
const PROGRESS_EVERY: Duration = Duration::from_millis(150);
/// How many digits of a digest name the version compared against.
const PREFIX: usize = 12;

/// How far the comparison has got.
#[derive(Clone, Debug, PartialEq)]
enum Status {
    Comparing,
    /// No earlier version is kept: the engine's words.
    Missing(String),
    Failed(String),
    Ready,
}

struct State {
    status: Status,
    compared: Option<Arc<Compared>>,
    /// The version the View asked for: `previous` or a digest's first digits.
    was: String,
    /// Counts comparisons started; a result from an older one is dropped.
    run: u64,
    stamp: Option<(u64, SystemTime)>,
    /// When the stage was opened, and how long the comparison took to be ready, ms.
    opened: Instant,
    ready_ms: Option<f64>,
    /// Solids compared so far, of how many.
    progress: (usize, usize),
    /// Whether the next show keeps the camera: what the stage was opened with, until the first
    /// show, and always after it.
    keep_camera: bool,
}

/// One comparison on one stage.
pub struct Comparing {
    viewport: Arc<Viewport>,
    service: Service,
    root: PathBuf,
    scene: SceneFile,
    label: String,
    /// The View as shown, without the keys this companion keeps itself.
    view: Mutex<Value>,
    layer: Arc<CompareLayer>,
    state: Mutex<State>,
    me: Weak<Comparing>,
}

fn stamp_of(path: &std::path::Path) -> Option<(u64, SystemTime)> {
    let meta = path.metadata().ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// `compare`, `was` and `wipe` from a View.
fn options_of(view: &Value) -> Result<(Mode, String, f64)> {
    let mode = Mode::parse(view.get("compare").and_then(Value::as_str).context("a comparison's View names compare")?)?;
    let was = view.get("was").and_then(Value::as_str).unwrap_or("previous").to_owned();
    let wipe = match view.get("wipe") {
        None | Some(Value::Null) => WIPE,
        Some(Value::Number(n)) => n.as_f64().filter(|w| (0.0..=1.0).contains(w)).context("wipe is from 0 to 1")?,
        Some(Value::String(s)) => s.parse::<f64>().ok().filter(|w| (0.0..=1.0).contains(w)).context("wipe is from 0 to 1")?,
        Some(other) => bail!("wipe is from 0 to 1, not {other}"),
    };
    Ok((mode, was, wipe))
}

fn stripped(view: &Value) -> Value {
    let mut view = view.clone();
    if let Some(o) = view.as_object_mut() {
        for key in KEYS {
            o.remove(key);
        }
    }
    view
}

/// The solids the layer draws, by what happened to them.
fn names_of(compared: &Compared) -> Names {
    let s = &compared.summary;
    Names {
        changed: s.names(Change::Changed),
        remeshed: s.solids.iter().filter(|c| matches!(c.change, Change::Remeshed | Change::Moved)).map(|c| c.name.clone()).collect(),
        added: s.names(Change::Added),
        removed: s.names(Change::Removed),
    }
}

/// Puts the comparison `spec` names on `viewport` and returns what draws and switches it.
/// Returns at once.
pub fn open(viewport: &Arc<Viewport>, service: &Service, spec: &StageSpec, keep_camera: bool) -> Result<Arc<dyn Companion>> {
    Ok(Comparing::open(viewport, service, spec, keep_camera)?)
}

impl Comparing {
    /// [`open`], keeping the companion's own type.
    pub fn open(viewport: &Arc<Viewport>, service: &Service, spec: &StageSpec, keep_camera: bool) -> Result<Arc<Comparing>> {
        let scene = spec.scene.clone().with_context(|| format!("{} has no model to compare", spec.title))?;
        let root = PathBuf::from(spec.view["in"].as_str().context("a comparison is of a project's model")?);
        let (mode, was, wipe) = options_of(&spec.view)?;
        let layer = Arc::new(CompareLayer::new(Picture { mode, wipe, flipped: false, names: None }));
        let label = scene.path.strip_prefix(&root).unwrap_or(&scene.path).display().to_string();
        let comparing = Arc::new_cyclic(|me| Comparing {
            viewport: viewport.clone(),
            service: service.clone(),
            root,
            scene,
            label,
            view: Mutex::new(stripped(&spec.view)),
            layer: layer.clone(),
            state: Mutex::new(State { status: Status::Comparing, compared: None, was, run: 0, stamp: None, opened: Instant::now(), ready_ms: None, progress: (0, 0), keep_camera }),
            me: me.clone(),
        });
        viewport.set_layers(vec![layer]);
        comparing.compare();
        comparing.watch();
        Ok(comparing)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shows the compare scene once it is made, else the file as it is now. Moving from one to
    /// the other keeps the camera where it stands.
    fn show(&self, keep_camera: bool) {
        let mut view = self.view.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let compared = self.lock().compared.clone();
        let path = compared.as_ref().map_or(self.scene.path.clone(), |c| c.scene.clone());
        let options = match compared {
            Some(_) => bomcad_io::LoadOptions::default(),
            None => bomcad_io::LoadOptions { units: self.scene.units, up: self.scene.up },
        };
        let standing = stripped(&self.viewport.view_state());
        let placed = ["cam", "target", "distance", "up", "span", "camera"].iter().any(|k| view.get(*k).is_some());
        if keep_camera && !placed && let (Some(o), Some(now)) = (view.as_object_mut(), standing.as_object()) {
            for key in ["cam", "up", "target", "distance", "span"] {
                if let Some(v) = now.get(key) {
                    o.insert(key.into(), v.clone());
                }
            }
        }
        self.viewport.show(Show { path, options, view, solids: Vec::new(), keep_camera, label: self.label.clone() });
    }

    /// Tells the stage's host that the comparison changed.
    fn tell(&self) {
        self.viewport.tell(json!({ "event": "compare.changed" }));
        self.viewport.redraw();
    }

    /// Makes the comparison on a thread of its own; the stage follows when it is ready.
    fn compare(&self) {
        let (run, was) = {
            let mut st = self.lock();
            st.run += 1;
            st.status = Status::Comparing;
            st.progress = (0, 0);
            st.stamp = stamp_of(&self.scene.path);
            (st.run, st.was.clone())
        };
        self.tell();
        let (me, service, root, scene) = (self.me.clone(), self.service.clone(), self.root.clone(), self.scene.clone());
        let spawned = std::thread::Builder::new().name("bomcad compare".into()).spawn(move || {
            let mut told = Instant::now();
            let made = service.comparison_with(&root, &scene, &was, &mut |done, total| {
                let Some(comparing) = me.upgrade() else { return false };
                let mut st = comparing.lock();
                if st.run != run {
                    return false;
                }
                st.progress = (done, total);
                drop(st);
                if told.elapsed() > PROGRESS_EVERY {
                    told = Instant::now();
                    comparing.viewport.tell(json!({ "event": "compare.changed" }));
                }
                true
            });
            if let Some(comparing) = me.upgrade() {
                comparing.arrived(run, made);
            }
        });
        if spawned.is_err() {
            self.lock().status = Status::Failed("no thread to compare on".into());
            self.tell();
        }
    }

    fn arrived(&self, run: u64, made: std::result::Result<Arc<Compared>, Failure>) {
        {
            let mut st = self.lock();
            if st.run != run {
                return;
            }
            match made {
                Ok(compared) => {
                    self.layer.picture().names = Some(names_of(&compared));
                    let ms = st.opened.elapsed().as_secs_f64() * 1000.0;
                    st.ready_ms.get_or_insert(ms);
                    st.compared = Some(compared);
                    st.status = Status::Ready;
                }
                Err(failure) if failure.code == "not_found" => {
                    st.status = Status::Missing("The earlier version is no longer kept, so this is the model as it is now.".into());
                    st.compared = None;
                    self.layer.picture().names = None;
                }
                Err(failure) => {
                    st.status = Status::Failed(failure.to_string());
                    st.compared = None;
                    self.layer.picture().names = None;
                }
            }
        }
        let keep = std::mem::replace(&mut self.lock().keep_camera, true);
        self.show(keep);
        self.tell();
    }

    /// The model file changed since it was compared: compare again.
    fn refresh_if_changed(&self) -> bool {
        let now = stamp_of(&self.scene.path);
        let changed = {
            let st = self.lock();
            now.is_some() && st.stamp.is_some() && now != st.stamp
        };
        if changed {
            self.compare();
        }
        changed
    }

    fn watch(&self) {
        let me = self.me.clone();
        let _ = std::thread::Builder::new().name("bomcad compare watch".into()).spawn(move || {
            loop {
                std::thread::sleep(WATCH_EVERY);
                let Some(comparing) = me.upgrade() else { return };
                comparing.refresh_if_changed();
            }
        });
    }

    fn set_mode(&self, mode: Mode) {
        let mut picture = self.layer.picture();
        picture.mode = mode;
        picture.flipped = false;
        drop(picture);
        self.tell();
    }

    fn set_wipe(&self, at: f64) -> Result<()> {
        if !(0.0..=1.0).contains(&at) {
            bail!("the wipe stands from 0 to 1, not {at}");
        }
        let mut picture = self.layer.picture();
        picture.wipe = at;
        drop(picture);
        self.viewport.redraw();
        Ok(())
    }

    fn set_flipped(&self, before: bool) {
        self.layer.picture().flipped = before;
        self.tell();
    }

    /// Whether the stage shows what the comparison came to: the compare scene, loaded, or the
    /// file as it is now when there is nothing to compare with.
    fn ready(&self) -> bool {
        let st = self.lock();
        let shown = self.viewport.status()["model"]["digest"].as_str().map(str::to_owned);
        match (&st.status, &st.compared) {
            (Status::Comparing, _) => false,
            (Status::Ready, Some(c)) => !self.viewport.loading() && shown.as_deref() == Some(c.scene_digest.as_str()),
            _ => !self.viewport.loading(),
        }
    }

    /// Where the comparison stands, as `compare.report` answers it.
    pub fn report(&self) -> Value {
        let st = self.lock();
        let picture = self.layer.picture().clone();
        let (status, reason) = match &st.status {
            Status::Comparing => ("comparing", None),
            Status::Missing(why) => ("missing", Some(why.clone())),
            Status::Failed(why) => ("failed", Some(why.clone())),
            Status::Ready => ("ready", None),
        };
        let mut out = json!({
            "status": status,
            "reason": reason,
            "mode": picture.mode.name(),
            "wipe": picture.wipe,
            "flipped": picture.flipped,
            "file": self.label,
            "done": st.progress.0,
            "total": st.progress.1,
        });
        if let Some(c) = &st.compared {
            out["was"] = json!({ "digest": c.before, "seen": c.seen });
            out["summary"] = json!(c.summary);
            out["computed"] = json!(c.computed);
            out["ms"] = json!(c.ms);
            out["ready_ms"] = json!(st.ready_ms);
        }
        out
    }
}

impl Companion for Comparing {
    fn retarget(&self, spec: &StageSpec) -> bool {
        if spec.scene.as_ref() != Some(&self.scene) {
            return false;
        }
        let Ok((mode, was, wipe)) = options_of(&spec.view) else { return false };
        let again = {
            let st = self.lock();
            let same = st.was == was || st.compared.as_ref().is_some_and(|c| c.before.starts_with(&was));
            !same
        };
        {
            let mut picture = self.layer.picture();
            picture.mode = mode;
            picture.wipe = wipe;
            picture.flipped = false;
        }
        *self.view.lock().unwrap_or_else(|e| e.into_inner()) = stripped(&spec.view);
        if again {
            self.lock().was = was;
            self.compare();
        } else if !self.refresh_if_changed() {
            self.show(true);
        }
        self.tell();
        true
    }

    fn command(&self, command: &Value) -> Option<Result<Value>> {
        let done = |r: Result<()>| Some(r.map(|()| self.report()));
        match command["do"].as_str()? {
            "compare.report" => Some(Ok(self.report())),
            "progress" => Some(Ok(json!({ "ready": self.ready() }))),
            "compare.mode" => done(command["mode"].as_str().ok_or_else(|| anyhow!("compare.mode needs mode")).and_then(Mode::parse).map(|m| self.set_mode(m))),
            "compare.wipe" => done(command["at"].as_f64().ok_or_else(|| anyhow!("compare.wipe needs at, from 0 to 1")).and_then(|at| self.set_wipe(at))),
            "compare.flip" => done(command["before"].as_bool().ok_or_else(|| anyhow!("compare.flip needs before, true or false")).map(|b| self.set_flipped(b))),
            _ => None,
        }
    }

    fn state(&self) -> Map<String, Value> {
        let picture = self.layer.picture().clone();
        let st = self.lock();
        let mut out = Map::new();
        out.insert("compare".into(), json!(picture.mode.name()));
        let was = st.compared.as_ref().map_or(st.was.clone(), |c| c.before[..PREFIX].to_owned());
        if was != "previous" {
            out.insert("was".into(), json!(was));
        }
        if picture.mode == Mode::Wipe && picture.wipe != WIPE {
            out.insert("wipe".into(), json!((picture.wipe * 1000.0).round() / 1000.0));
        }
        out
    }
}

#[cfg(test)]
mod tests;
