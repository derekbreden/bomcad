//! The scene questions: `where`, `around`, `features`, `gap`, `overlap`, `move`, `section`,
//! `ray`, `info`, `render`, `list` and `check`, answered from the scene store.
use crate::{rules, store};
use anyhow::{Context, Result, anyhow, bail, ensure};
use bomcad_query::{Prepared, Query};
use bomcad_render::model::{Progress, Stage};
use bomcad_scene::{Format, Scene};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Instant,
};

/// Every op answered here.
pub const OPS: [&str; 12] = ["where", "around", "features", "gap", "overlap", "move", "section", "ray", "info", "render", "list", "check"];

/// How many solids are read at a time to find the boxes of a file's solids: few enough that a
/// large file is never held whole.
const BOXES_READ_TOGETHER: usize = 64;

/// What a scene request reads besides its question.
const SCENE_FIELDS: [&str; 3] = ["scene", "units", "up"];

/// The scene store, the stage and the renderer, shared by every caller.
///
/// Files are read with no lock held but their own: two callers of one file wait for one read,
/// and a caller of another file is never held up by it. The store's lock is held only to file
/// and find scenes, and the renderer's only to draw.
///
/// The stage is the process's one GPU device and the models on it, made on first use: the app's
/// views, the agent's pictures, thumbnails and `render` all draw a file from the one model of it.
pub struct Scenes {
    store: Mutex<store::Store>,
    turns: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>,
    stage: OnceLock<Arc<Stage>>,
    renderer: Mutex<Option<bomcad_render::Renderer>>,
}

fn stopped<T>(_: T) -> anyhow::Error {
    anyhow!("the scene store stopped after a failure")
}

impl Scenes {
    pub fn new(cache_mb: u64) -> Result<Scenes> {
        Ok(Scenes {
            store: Mutex::new(store::Store::new(cache_mb)?),
            turns: Mutex::new(BTreeMap::new()),
            stage: OnceLock::new(),
            renderer: Mutex::new(None),
        })
    }

    /// The process's stage, made (and its GPU device started) on the first call.
    pub fn stage(&self) -> Arc<Stage> {
        self.stage.get_or_init(Stage::new).clone()
    }

    pub fn store(&self) -> Result<MutexGuard<'_, store::Store>> {
        self.store.lock().map_err(stopped)
    }

    pub fn render_status(&self) -> Value {
        match self.renderer.lock().as_deref() {
            Ok(Some(renderer)) => renderer.status(),
            _ => json!({"warm": false}),
        }
    }

    /// The lock only readers of `path` take.
    fn turn(&self, path: &Path) -> Arc<Mutex<()>> {
        let mut turns = self.turns.lock().unwrap_or_else(|e| e.into_inner());
        turns.retain(|_, t| Arc::strong_count(t) > 1);
        turns.entry(path.to_path_buf()).or_default().clone()
    }

    /// The names in a flat scene file's header, read once while the file is unchanged.
    pub fn outline(&self, path: &Path, options: &bomcad_io::LoadOptions) -> Result<store::Names> {
        let reading = store::reading(options);
        let stamp = store::stamp_of(path)?;
        if let Some(found) = self.store()?.outline(path, &reading, stamp) {
            return Ok(found);
        }
        let names = store::read_outline(path, options)?;
        self.store()?.file_outline(path, &reading, names.clone());
        Ok(names)
    }

    /// The world box of every solid of a flat scene file, in file order, read a few solids at a
    /// time. Kept while the file is unchanged.
    pub fn boxes(&self, path: &Path, options: &bomcad_io::LoadOptions) -> Result<Arc<Vec<[[f64; 3]; 2]>>> {
        let turn = self.turn(path);
        let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
        let before = store::stamp_of(path)?;
        let mut outline = self.outline(path, options)?;
        if let Some(boxes) = &outline.boxes {
            return Ok(boxes.clone());
        }
        let all: Vec<usize> = (0..outline.names.len()).collect();
        let mut boxes = Vec::with_capacity(all.len());
        for some in all.chunks(BOXES_READ_TOGETHER) {
            let scene = bomcad_io::load_selected(path, options, some)?;
            boxes.extend(scene.solids.iter().map(|s| s.bounds().unwrap_or([[0.0; 3]; 2])));
        }
        let boxes = Arc::new(boxes);
        ensure!(before == store::stamp_of(path)?, "{} changed while it was read; ask again", path.display());
        outline.boxes = Some(boxes.clone());
        self.store()?.file_outline(path, &store::reading(options), outline);
        Ok(boxes)
    }

    /// The prepared scene at `path`, read once and kept while the file is unchanged. With a
    /// `need`, a flat scene file is read only for the solids the question names, unless the
    /// whole scene is already held. Answers the scene, the key it is filed under, and whether it
    /// was already held.
    pub fn load(&self, path: &Path, options: &bomcad_io::LoadOptions, need: Option<store::Need>) -> Result<(Arc<Prepared>, String, bool)> {
        let turn = self.turn(path);
        let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
        let reading = store::reading(options);
        let before = store::stamp_of(path)?;
        if let Some((prepared, key)) = self.store()?.found(path, &reading, before) {
            return Ok((prepared, key, true));
        }
        let selective = need.is_some() && bomcad_io::format_of(path) == Some(Format::Payload);
        if let (true, Some(need)) = (selective, need) {
            let outline = self.outline(path, options)?;
            let whole = format!("{}|{reading}", outline.digest);
            {
                let mut store = self.store()?;
                if let Some(prepared) = store.hold(&whole) {
                    store.note(path, &reading, before, &whole);
                    return Ok((prepared, whole, true));
                }
            }
            if let Some(mut keep) = need(&outline.names)? {
                keep.sort_unstable();
                keep.dedup();
                if keep.len() < outline.names.len() {
                    let key = format!("{whole}|{}", keep.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(","));
                    if let Some(prepared) = self.store()?.hold(&key) {
                        return Ok((prepared, key, true));
                    }
                    let scene = bomcad_io::load_selected(path, options, &keep)?;
                    ensure!(before == store::stamp_of(path)?, "{} changed while it was read; ask again", path.display());
                    ensure!(scene.digest == outline.digest, "{} changed while it was read; ask again", path.display());
                    let prepared = Arc::new(Prepared::partial(Arc::new(scene), &keep, outline.names.to_vec())?);
                    return Ok(self.store()?.keep(key, prepared));
                }
            }
        }
        let scene: Scene = bomcad_io::load(path, options)?;
        ensure!(before == store::stamp_of(path)?, "{} changed while it was read; ask again", path.display());
        let key = format!("{}|{reading}", scene.digest);
        let mut store = self.store()?;
        store.note(path, &reading, before, &key);
        if let Some(prepared) = store.hold(&key) {
            return Ok((prepared, key, true));
        }
        Ok(store.keep(key, Arc::new(Prepared::new(Arc::new(scene)))))
    }

    /// Answers one scene question whose `scene` is an absolute path.
    pub fn answer(&self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().context("a request needs an op")?;
        let started = Instant::now();
        let (path, options) = store::scene_of(request)?;
        if op == "render" && request.get("jobs").is_some() {
            ensure!(request.get("job").is_none(), "render takes job or jobs, not both");
            return self.draw_all(&path, options, request, started);
        }
        if matches!(op, "render" | "list") {
            let job: bomcad_render::job::Job = serde_json::from_value(request["job"].clone()).context("render job")?;
            if bomcad_render::streams(&job) {
                return self.streamed(op == "list", &path, options, &job, started);
            }
        }
        let (prepared, key, resident) = self.load(&path, &options, store::need(request))?;
        let load_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut result = match op {
            "info" => store::info(prepared.scene()),
            "check" => {
                let rules: Vec<bomcad_project::rules::Rule> = serde_json::from_value(request["rules"].clone()).context("check rules")?;
                rules::evaluate(&prepared, &rules)
            }
            "render" | "list" => self.render(op, prepared.scene(), request)?,
            _ => {
                let mut fields = request.as_object().cloned().context("a request is a JSON object")?;
                for key in SCENE_FIELDS {
                    fields.remove(key);
                }
                let query: Query = serde_json::from_value(Value::Object(fields)).map_err(|e| anyhow!("{op}: {e}"))?;
                bomcad_query::answer(&prepared, &query)?
            }
        };
        self.store()?.evict(Some(&key));
        if let Some(object) = result.as_object_mut() {
            object.insert("scene".into(), json!(path));
            object.insert("load_ms".into(), json!(load_ms));
            object.insert("resident".into(), json!(resident));
        }
        Ok(result)
    }

    fn render(&self, op: &str, scene: &Arc<Scene>, request: &Value) -> Result<Value> {
        let job: bomcad_render::job::Job = serde_json::from_value(request["job"].clone()).context("render job")?;
        self.draw(op == "list", scene, &job)
    }

    /// Draws one job, or lists the bodies it would draw.
    pub fn draw(&self, list: bool, scene: &Arc<Scene>, job: &bomcad_render::job::Job) -> Result<Value> {
        let mut renderer = self.renderer.lock().map_err(stopped)?;
        let renderer = renderer.get_or_insert_with(|| bomcad_render::Renderer::on(self.stage()));
        if list { renderer.list(scene, job) } else { renderer.render(scene, job) }
    }

    /// Draws every job of a `render` request's `jobs` from one reading of the file: the stage's
    /// model when every job can be drawn from it, else the scene read whole. A job that fails
    /// gives `{ "error" }` in its place.
    fn draw_all(&self, path: &Path, options: bomcad_io::LoadOptions, request: &Value, started: Instant) -> Result<Value> {
        let jobs: Vec<bomcad_render::job::Job> = serde_json::from_value(request["jobs"].clone()).context("render jobs")?;
        let each = |drawn: Result<Value>| drawn.unwrap_or_else(|e| json!({ "error": format!("{e:#}") }));
        let (reports, load_ms, resident) = if jobs.iter().all(bomcad_render::streams) {
            let stage = self.stage();
            let model = stage.model(path, options)?;
            let resident = matches!(model.progress(), Progress::Loaded { .. });
            let drawn = match model.wait() {
                Progress::Failed(e) => Err(anyhow!("{e}")),
                _ => {
                    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let mut renderer = self.renderer.lock().map_err(stopped)?;
                    let renderer = renderer.get_or_insert_with(|| bomcad_render::Renderer::on(stage.clone()));
                    Ok((jobs.iter().map(|job| each(renderer.render_model(&model, job))).collect::<Vec<_>>(), load_ms))
                }
            };
            stage.release(model);
            let (reports, load_ms) = drawn?;
            (reports, load_ms, resident)
        } else {
            let (prepared, key, resident) = self.load(path, &options, None)?;
            let load_ms = started.elapsed().as_secs_f64() * 1000.0;
            let reports = jobs.iter().map(|job| each(self.draw(false, prepared.scene(), job))).collect();
            self.store()?.evict(Some(&key));
            (reports, load_ms, resident)
        };
        Ok(json!({ "reports": reports, "scene": path, "load_ms": load_ms, "resident": resident }))
    }

    /// Draws one job, or lists its bodies, from the stage's model of the file: read a solid at a
    /// time onto the GPU, shared with any view that shows the file, and let go afterwards when no
    /// view shows it and it is past the stage's idle budget.
    fn streamed(&self, list: bool, path: &Path, options: bomcad_io::LoadOptions, job: &bomcad_render::job::Job, started: Instant) -> Result<Value> {
        let stage = self.stage();
        let model = stage.model(path, options)?;
        let resident = matches!(model.progress(), Progress::Loaded { .. });
        let drawn = match model.wait() {
            Progress::Failed(e) => Err(anyhow!("{e}")),
            _ => {
                let load_ms = started.elapsed().as_secs_f64() * 1000.0;
                let mut renderer = self.renderer.lock().map_err(stopped)?;
                let renderer = renderer.get_or_insert_with(|| bomcad_render::Renderer::on(stage.clone()));
                let report = if list { renderer.list_model(&model, job) } else { renderer.render_model(&model, job) };
                report.map(|r| (r, load_ms))
            }
        };
        stage.release(model);
        let (mut result, load_ms) = drawn?;
        let Some(object) = result.as_object_mut() else { bail!("the renderer answered {result}") };
        object.insert("scene".into(), json!(path));
        object.insert("load_ms".into(), json!(load_ms));
        object.insert("resident".into(), json!(resident));
        Ok(result)
    }
}
