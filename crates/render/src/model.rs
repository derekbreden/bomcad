//! Models for live stages: one file's solids on the GPU, uploaded as worker threads read them, and
//! shared by every view that shows the file read the same way. A model is keyed by the file's
//! digest and the units and up axis it is read with; its solids by their index in the file. Nothing of a solid's triangles stays on the CPU once it is
//! uploaded: a pick reads the one solid it needs back from the file.

use crate::camera::Extent;
use crate::gpu::{Gpu, SolidArrays, SolidBuffers};
use crate::probe::Probe;
use crate::scene::{Aabb, Body, EdgeWork, Mesh, Scene, VertexAux, feature_edges_into};
use anyhow::{Context, Result, bail};
use bomcad_io::{LoadOptions, Stream};
use bomcad_scene::{Solid, body_name};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::Instant;

/// How many threads read and upload one model's solids.
const WORKERS: usize = 2;
/// What models no view shows may keep on the GPU, so a tab shown again is drawn at once, before
/// the least recently shown is let go. A large model is let go as soon as no view shows it.
const IDLE_BUDGET: u64 = 64 << 20;
/// Solids read back for picks, kept for the next pick on the same solid.
const READ_BACK_KEPT: usize = 4;
/// The most triangles a solid may have for a load worker to keep its storage for the next one.
const SCRATCH_KEPT: usize = 65_536;

/// The process's GPU, made on a thread of its own so nothing waits on it until it must draw.
pub struct Stage {
    gpu: Arc<(Mutex<Option<std::result::Result<Arc<Gpu>, String>>>, Condvar)>,
    models: Mutex<Vec<(Arc<Model>, u64)>>,
    tick: AtomicUsize,
}

impl Stage {
    pub fn new() -> Arc<Stage> {
        let gpu: Arc<(Mutex<Option<std::result::Result<Arc<Gpu>, String>>>, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
        let making = gpu.clone();
        std::thread::Builder::new()
            .name("bomcad gpu".into())
            .spawn(move || {
                let made = Gpu::new().map(Arc::new).map_err(|e| format!("{e:#}"));
                *making.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(made);
                making.1.notify_all();
            })
            .expect("a thread to make the GPU device");
        Arc::new(Stage { gpu, models: Mutex::new(Vec::new()), tick: AtomicUsize::new(0) })
    }

    /// The device, waiting for it to be made.
    pub fn gpu(&self) -> Result<Arc<Gpu>> {
        let (lock, ready) = &*self.gpu;
        let mut made = lock.lock().unwrap_or_else(|e| e.into_inner());
        while made.is_none() {
            made = ready.wait(made).unwrap_or_else(|e| e.into_inner());
        }
        match made.as_ref().expect("made above") {
            Ok(gpu) => Ok(gpu.clone()),
            Err(e) => bail!("the GPU could not be started: {e}"),
        }
    }

    /// The device, if it is already made.
    pub fn gpu_now(&self) -> Option<Arc<Gpu>> {
        self.gpu.0.lock().ok()?.as_ref()?.as_ref().ok().cloned()
    }

    /// The model of `path` read with `options`, loading on worker threads if no view has shown
    /// that file's bytes read that way yet. Reads the file once to digest it; returns before any
    /// solid is read.
    pub fn model(self: &Arc<Stage>, path: &Path, options: LoadOptions) -> Result<Arc<Model>> {
        let stream = bomcad_io::stream(path, &options)?;
        let digest = stream.digest().to_owned();
        let tick = self.tick.fetch_add(1, Ordering::Relaxed) as u64;
        let mut models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = models.iter_mut().find(|(m, _)| m.digest == digest && m.options == options && !m.failed()) {
            entry.1 = tick;
            return Ok(entry.0.clone());
        }
        let model = Model::open(self.clone(), stream, options)?;
        models.push((model.clone(), tick));
        Stage::evict(&mut models, None);
        Ok(model)
    }

    /// Lets models no view shows go, least recently shown first, past the idle budget. `leaving`
    /// is a model whose last view is letting it go and still holds it.
    fn evict(models: &mut Vec<(Arc<Model>, u64)>, leaving: Option<&Model>) {
        let idle = |m: &Arc<Model>| {
            let count = Arc::strong_count(m);
            count == 1 || (count == 2 && leaving.is_some_and(|l| std::ptr::eq(l, &**m)) && m.unwatched())
        };
        models.retain(|(m, _)| !m.failed() || !idle(m));
        loop {
            let held: u64 = models.iter().filter(|(m, _)| idle(m)).map(|(m, _)| m.bytes()).sum();
            if held <= IDLE_BUDGET {
                return;
            }
            let Some(oldest) = (0..models.len()).filter(|&i| idle(&models[i].0)).min_by_key(|&i| models[i].1) else {
                return;
            };
            models[oldest].0.cancel.store(true, Ordering::Relaxed);
            models.remove(oldest);
        }
    }

    /// Lets go of `model`, held by a picture rather than by a view, and of any model no view
    /// shows past the idle budget.
    pub fn release(&self, model: Arc<Model>) {
        let mut models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        drop(model);
        Stage::evict(&mut models, None);
    }

    /// What the stage holds: each model, its solids and its bytes on the GPU.
    pub fn status(&self) -> Value {
        let models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "adapter": self.gpu_now().map(|g| g.adapter.clone()),
            "models": models.iter().map(|(m, _)| serde_json::json!({
                "digest": m.digest,
                "path": m.path.display().to_string(),
                "solids": m.solid_count(),
                "loaded": m.loaded_count(),
                "bytes": m.bytes(),
                "views": Arc::strong_count(m) - 1,
            })).collect::<Vec<_>>(),
        })
    }
}

/// Where a model's loading stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Loading,
    Loaded { ms: f64 },
    Failed(String),
}

/// What a model tells the views that show it.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// The first solid is on the GPU. Later solids are not told one by one: a frame drawn while
    /// solids are still being uploaded costs the GPU driver memory for every buffer made after
    /// it, so a loading model is drawn when its first solid arrives and again when it is whole.
    Solid,
    Loaded,
    Failed(String),
}

type Watcher = Arc<dyn Fn(&News) + Send + Sync>;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

/// What a load worker reuses from solid to solid: the solid decoded, and the tables and segments
/// its edges are found with.
#[derive(Default)]
struct Scratch {
    solid: Solid,
    edges: Edges,
}

#[derive(Default)]
struct Edges {
    work: EdgeWork,
    segments: Vec<[[f32; 3]; 2]>,
}

/// One file's solids on the GPU, as they arrive.
pub struct Model {
    pub digest: String,
    /// How the file is read: the units and up axis it does not state.
    pub options: LoadOptions,
    pub path: PathBuf,
    stage: Weak<Stage>,
    /// The file, read a solid at a time.
    stream: Stream,
    /// The scene's solids and bodies, their boxes filled in as each arrives; no arrays.
    meta: RwLock<Scene>,
    /// The file's own facts beside its solids (its title, its source), as its outline gives them.
    about: RwLock<Value>,
    /// How far each solid reaches seen from the thumbnail camera, filled in as each arrives.
    seen: RwLock<Vec<Extent>>,
    solids: RwLock<Vec<Option<Arc<SolidBuffers>>>>,
    progress: Mutex<Progress>,
    ended: Condvar,
    watchers: Mutex<Vec<(u64, Watcher)>>,
    cancel: AtomicBool,
    bytes: AtomicUsize,
    triangles: AtomicUsize,
    loaded: AtomicUsize,
    read_back: Mutex<Vec<(usize, Arc<Probe>)>>,
}

/// The renderer's scene for these solids with no arrays: names, colours and bodies now, boxes as
/// each solid arrives.
fn outline(digest: &str, names: &[String], colors: &[Option<[f64; 3]>]) -> Scene {
    let mut scene = Scene {
        digest: digest.to_owned(),
        metadata_bytes: 0,
        meshes: Vec::with_capacity(names.len()),
        bodies: Vec::new(),
        positions: Vec::new(),
        normals: Vec::new(),
        attributes: Vec::new(),
        indices: Vec::new(),
        segments: Vec::new(),
        bbox: Aabb::EMPTY,
    };
    let mut body_of: HashMap<String, usize> = HashMap::new();
    for (i, name) in names.iter().enumerate() {
        let body = body_name(name).to_owned();
        let next = scene.bodies.len();
        let b = *body_of.entry(body.clone()).or_insert(next);
        if b == next {
            scene.bodies.push(Body { name: body, meshes: Vec::new(), bbox: Aabb::EMPTY });
        }
        scene.bodies[b].meshes.push(i);
        scene.meshes.push(Mesh {
            name: name.clone(),
            body: b,
            color: colors.get(i).copied().flatten(),
            has_colors: false,
            has_uv: false,
            vertices: 0..0,
            indices: 0..0,
            segments: 0..0,
            bbox: Aabb::EMPTY,
            faces: Vec::new(),
            face_sources: None,
        });
    }
    scene
}

impl Model {
    fn open(stage: Arc<Stage>, stream: Stream, options: LoadOptions) -> Result<Arc<Model>> {
        let model = Arc::new(Model {
            meta: RwLock::new(outline(stream.digest(), &[], &[])),
            about: RwLock::new(Value::Null),
            seen: RwLock::new(Vec::new()),
            solids: RwLock::new(Vec::new()),
            digest: stream.digest().to_owned(),
            options,
            path: stream.path().to_owned(),
            stage: Arc::downgrade(&stage),
            stream,
            progress: Mutex::new(Progress::Loading),
            ended: Condvar::new(),
            watchers: Mutex::new(Vec::new()),
            cancel: AtomicBool::new(false),
            bytes: AtomicUsize::new(0),
            triangles: AtomicUsize::new(0),
            loaded: AtomicUsize::new(0),
            read_back: Mutex::new(Vec::new()),
        });
        let loading = model.clone();
        std::thread::Builder::new()
            .name("bomcad model".into())
            .spawn(move || loading.load())
            .context("a thread to load the model")?;
        Ok(model)
    }

    pub fn failed(&self) -> bool {
        matches!(*self.progress.lock().unwrap_or_else(|e| e.into_inner()), Progress::Failed(_))
    }

    pub fn progress(&self) -> Progress {
        self.progress.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed) as u64
    }

    pub fn triangles(&self) -> usize {
        self.triangles.load(Ordering::Relaxed)
    }

    pub fn solid_count(&self) -> usize {
        self.solids.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn loaded_count(&self) -> usize {
        self.loaded.load(Ordering::Relaxed)
    }

    /// The scene's solids and bodies as far as they have arrived.
    pub fn meta(&self) -> std::sync::RwLockReadGuard<'_, Scene> {
        self.meta.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Each solid's buffers, or none while it is on its way.
    pub fn buffers(&self) -> Vec<Option<Arc<SolidBuffers>>> {
        self.solids.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The file's own facts beside its solids, as its outline gives them; null until it is read.
    pub fn about(&self) -> Value {
        self.about.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// How far the solids whose names `keep` takes reach along `thumb::axes()`, every vertex
    /// counted: what `camera::ortho_fit` over their points would see.
    pub fn seen(&self, keep: impl Fn(&str) -> bool) -> Extent {
        let meta = self.meta();
        let seen = self.seen.read().unwrap_or_else(|e| e.into_inner());
        let mut extent = Extent::EMPTY;
        for (mesh, e) in meta.meshes.iter().zip(seen.iter()) {
            if keep(&mesh.name) {
                extent.union(e);
            }
        }
        extent
    }

    /// Waits until loading ends, and says how.
    pub fn wait(&self) -> Progress {
        let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        while *progress == Progress::Loading {
            progress = self.ended.wait(progress).unwrap_or_else(|e| e.into_inner());
        }
        progress.clone()
    }

    /// `watcher` hears every solid that arrives and how loading ends, until `unwatch(id)`. A
    /// model that has already ended tells it at once.
    pub fn watch(&self, id: u64, watcher: impl Fn(&News) + Send + Sync + 'static) {
        let progress = self.progress.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match progress {
            Progress::Loaded { .. } => watcher(&News::Loaded),
            Progress::Failed(e) => watcher(&News::Failed(e)),
            Progress::Loading => {}
        }
        let mut watchers = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
        watchers.retain(|(w, _)| *w != id);
        watchers.push((id, Arc::new(watcher)));
    }

    /// Stops telling `id`. When no view is left watching, the stage lets the model go if the
    /// models no view shows hold more than the idle budget.
    pub fn unwatch(&self, id: u64) {
        self.watchers.lock().unwrap_or_else(|e| e.into_inner()).retain(|(w, _)| *w != id);
        if self.unwatched()
            && let Some(stage) = self.stage.upgrade()
        {
            Stage::evict(&mut stage.models.lock().unwrap_or_else(|e| e.into_inner()), Some(self));
        }
    }

    fn unwatched(&self) -> bool {
        self.watchers.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Tells every watcher, none of them called under the watchers' lock.
    fn tell(&self, news: &News) {
        let watchers: Vec<Watcher> = self.watchers.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, w)| w.clone()).collect();
        for w in watchers {
            w(news);
        }
    }

    fn load(self: Arc<Self>) {
        let start = Instant::now();
        let outcome = (|| -> Result<()> {
            let gpu = self.stage.upgrade().context("the engine stopped")?.gpu()?;
            let gpu = &gpu;
            let listed = self.stream.outline()?;
            *self.meta.write().unwrap_or_else(|e| e.into_inner()) = outline(&self.digest, &listed.names, &listed.colors);
            *self.about.write().unwrap_or_else(|e| e.into_inner()) = listed.meta;
            *self.seen.write().unwrap_or_else(|e| e.into_inner()) = vec![Extent::EMPTY; listed.names.len()];
            *self.solids.write().unwrap_or_else(|e| e.into_inner()) = vec![None; listed.names.len()];
            let groups = self.stream.groups()?;
            self.each(groups.len(), |g, Scratch { solid, edges }| {
                self.stream.read_many(groups[g].clone(), solid, &mut |i, solid| self.arrive(gpu, i, solid, edges))
            })
        })();
        let news = match outcome {
            Ok(()) => {
                let ms = (start.elapsed().as_secs_f64() * 1e5).round() / 100.0;
                *self.progress.lock().unwrap_or_else(|e| e.into_inner()) = Progress::Loaded { ms };
                News::Loaded
            }
            Err(e) => {
                let message = format!("{e:#}");
                *self.progress.lock().unwrap_or_else(|e| e.into_inner()) = Progress::Failed(message.clone());
                News::Failed(message)
            }
        };
        self.ended.notify_all();
        self.tell(&news);
    }

    /// Runs `job` for each of `jobs` on the worker threads, each worker with one scratch it
    /// reuses from solid to solid.
    fn each(&self, jobs: usize, job: impl Fn(usize, &mut Scratch) -> Result<()> + Sync) -> Result<()> {
        let next = AtomicUsize::new(0);
        let failure: Mutex<Option<anyhow::Error>> = Mutex::new(None);
        std::thread::scope(|s| {
            for _ in 0..WORKERS.min(jobs.max(1)) {
                s.spawn(|| {
                    let mut scratch = Scratch::default();
                    loop {
                        if self.cancel.load(Ordering::Relaxed) || failure.lock().map(|f| f.is_some()).unwrap_or(true) {
                            return;
                        }
                        let n = next.fetch_add(1, Ordering::Relaxed);
                        if n >= jobs {
                            return;
                        }
                        if let Err(e) = job(n, &mut scratch) {
                            *failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                            return;
                        }
                    }
                });
            }
        });
        if self.cancel.load(Ordering::Relaxed) {
            bail!("loading stopped: no view shows the model");
        }
        match failure.into_inner().unwrap_or_else(|e| e.into_inner()) {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// One solid read: its edges found, its arrays uploaded, its box noted.
    fn arrive(&self, gpu: &Gpu, i: usize, solid: &mut Solid, edges: &mut Edges) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            bail!("loading stopped: no view shows the model");
        }
        let ntri = solid.indices.len() / 3;
        feature_edges_into(&solid.positions, &solid.indices, &solid.faces, &mut edges.work, &mut edges.segments);
        let aux: Option<Vec<VertexAux>> = (solid.colors.is_some() || solid.uv.is_some()).then(|| {
            (0..solid.positions.len())
                .map(|v| {
                    let [r, g, b] = solid.colors.as_ref().and_then(|c| c.get(v).copied()).unwrap_or([1.0; 3]);
                    let [u, w] = solid.uv.as_ref().and_then(|uv| uv.get(v).copied()).unwrap_or([0.0; 2]);
                    VertexAux { color: [r, g, b, 1.0], uv: [u, w, 0.0, 0.0] }
                })
                .collect()
        });
        let buffers = gpu.upload(&SolidArrays {
            positions: &solid.positions,
            normals: &solid.normals,
            indices: &solid.indices,
            segments: &edges.segments,
            aux: aux.as_deref(),
        });
        let mut bbox = Aabb::EMPTY;
        let mut seen = Extent::EMPTY;
        let axes = crate::thumb::axes();
        for p in &solid.positions {
            let p = p.map(f64::from);
            bbox.add_point(p);
            seen.add(axes.project(p));
        }
        if let Some(e) = self.seen.write().unwrap_or_else(|e| e.into_inner()).get_mut(i) {
            *e = seen;
        }
        {
            let mut meta = self.meta.write().unwrap_or_else(|e| e.into_inner());
            let mesh = meta.meshes.get_mut(i).with_context(|| format!("solid {i} is not in the file's list"))?;
            mesh.bbox = bbox;
            mesh.has_colors = solid.colors.is_some();
            mesh.has_uv = solid.uv.is_some();
            mesh.color = solid.color;
            mesh.vertices = 0..solid.positions.len() as u32;
            mesh.indices = 0..solid.indices.len() as u32;
            mesh.segments = 0..edges.segments.len() as u32;
            let body = mesh.body;
            meta.bodies[body].bbox.union(&bbox);
            meta.bbox.union(&bbox);
        }
        self.bytes.fetch_add(buffers.bytes as usize, Ordering::Relaxed);
        self.triangles.fetch_add(ntri, Ordering::Relaxed);
        self.solids.write().unwrap_or_else(|e| e.into_inner())[i] = Some(Arc::new(buffers));
        if ntri > SCRATCH_KEPT {
            *solid = Solid::default();
            *edges = Edges::default();
            // The storage of a solid this large is let go rather than kept, and the allocator asked
            // to hand it back, so two workers on two large solids do not hold both at once.
            #[cfg(target_os = "macos")]
            unsafe {
                malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
            }
        }
        if self.loaded.fetch_add(1, Ordering::Relaxed) == 0 {
            self.tell(&News::Solid);
        }
        Ok(())
    }

    /// Solid `i` read back from the file, for a pick: the one solid, its triangles on the CPU.
    pub fn probe(&self, i: usize) -> Result<Arc<Probe>> {
        {
            let kept = self.read_back.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, s)) = kept.iter().find(|(k, _)| *k == i) {
                return Ok(s.clone());
            }
        }
        let solid = Arc::new(Probe::new(Arc::new(self.stream.read(i)?)));
        let mut kept = self.read_back.lock().unwrap_or_else(|e| e.into_inner());
        kept.insert(0, (i, solid.clone()));
        kept.truncate(READ_BACK_KEPT);
        Ok(solid)
    }
}
