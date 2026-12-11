//! The scene questions: `where`, `around`, `features`, `gap`, `overlap`, `move`, `section`,
//! `ray`, `info`, `render`, `list` and `check`, answered from the scene store.
use crate::{rules, store};
use anyhow::{Context, Result, anyhow, ensure};
use bomcad_query::{Prepared, Query};
use bomcad_scene::{Format, Scene};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};

/// Every op answered here.
pub const OPS: [&str; 12] = ["where", "around", "features", "gap", "overlap", "move", "section", "ray", "info", "render", "list", "check"];

/// How many solids are read at a time to find the boxes of a file's solids: few enough that a
/// large file is never held whole.
const BOXES_READ_TOGETHER: usize = 64;

/// What a scene request reads besides its question.
const SCENE_FIELDS: [&str; 3] = ["scene", "units", "up"];

/// The scene store and the renderer, shared by every caller.
///
/// Files are read with no lock held but their own: two callers of one file wait for one read,
/// and a caller of another file is never held up by it. The store's lock is held only to file
/// and find scenes, and the renderer's only to draw.
pub struct Scenes {
    store: Mutex<store::Store>,
    turns: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>,
    renderer: Mutex<Option<bomcad_render::Renderer>>,
}

fn stopped<T>(_: T) -> anyhow::Error {
    anyhow!("the scene store stopped after a failure")
}

impl Scenes {
    pub fn new(cache_mb: u64) -> Result<Scenes> {
        Ok(Scenes { store: Mutex::new(store::Store::new(cache_mb)?), turns: Mutex::new(BTreeMap::new()), renderer: Mutex::new(None) })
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
        let renderer = renderer.get_or_insert_with(bomcad_render::Renderer::new);
        if list { renderer.list(scene, job) } else { renderer.render(scene, job) }
    }
}
