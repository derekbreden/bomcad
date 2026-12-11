//! Models for live stages: one file's solids on the GPU, uploaded as worker threads read them, and
//! shared by every view that shows the file. A model is keyed by the file's digest; its solids
//! by their index in the file. Nothing of a solid's triangles stays on the CPU once it is
//! uploaded: a pick reads the one solid it needs back from the file.

use crate::gpu::{Gpu, SolidArrays, SolidBuffers};
use crate::probe::Probe;
use crate::scene::{Aabb, Body, EdgeWork, Mesh, Scene, VertexAux, feature_edges_into};
use anyhow::{Context, Result, bail, ensure};
use bomcad_io::LoadOptions;
use bomcad_scene::{Solid, body_name};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::Instant;

/// How many threads read and upload one model's solids.
const WORKERS: usize = 2;
/// What models no view shows may keep on the GPU before the least recently shown is let go.
const IDLE_BUDGET: u64 = 256 << 20;
/// Solids read back for picks, kept for the next pick on the same solid.
const READ_BACK_KEPT: usize = 4;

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

    /// The model of `path`, loading on worker threads if no view has shown that file's bytes
    /// yet. Reads the file once to digest it; returns before any solid is read.
    pub fn model(self: &Arc<Stage>, path: &Path, options: LoadOptions) -> Result<Arc<Model>> {
        let digest = digest_file(path)?;
        let tick = self.tick.fetch_add(1, Ordering::Relaxed) as u64;
        let mut models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = models.iter_mut().find(|(m, _)| m.digest == digest && !m.failed()) {
            entry.1 = tick;
            return Ok(entry.0.clone());
        }
        let model = Model::open(self.clone(), path, options, digest)?;
        models.push((model.clone(), tick));
        self.evict(&mut models);
        Ok(model)
    }

    /// Lets models no view shows go, least recently shown first, past the idle budget.
    fn evict(&self, models: &mut Vec<(Arc<Model>, u64)>) {
        models.retain(|(m, _)| !m.failed() || Arc::strong_count(m) > 1);
        loop {
            let idle: u64 = models.iter().filter(|(m, _)| Arc::strong_count(m) == 1).map(|(m, _)| m.bytes()).sum();
            if idle <= IDLE_BUDGET {
                return;
            }
            let Some(oldest) = (0..models.len()).filter(|&i| Arc::strong_count(&models[i].0) == 1).min_by_key(|&i| models[i].1) else {
                return;
            };
            models[oldest].0.cancel.store(true, Ordering::Relaxed);
            models.remove(oldest);
        }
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

/// The SHA-256 of a file's bytes, read a megabyte at a time.
pub fn digest_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("{}: cannot read", path.display()))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer).with_context(|| format!("{}: cannot read", path.display()))?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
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
    /// One more solid is on the GPU.
    Solid,
    Loaded,
    Failed(String),
}

type Watcher = Box<dyn Fn(&News) + Send + Sync>;

/// One row of a flat scene file's header.
#[derive(Deserialize)]
struct Entry {
    name: String,
    color: Option<Vec<f64>>,
    pos: [usize; 2],
    nrm: [usize; 2],
    idx: [usize; 2],
    fac: [usize; 2],
    col: Option<[usize; 2]>,
    uv: Option<[usize; 2]>,
    face_sources: Option<Value>,
}

/// How a model's solids are read from its file.
enum Reader {
    /// A flat scene file (version 2 or 3): each solid's arrays read where the header says.
    Flat { data: u64, rows: Vec<Entry> },
    /// A shared scene (version 4): each instance's asset read and placed, one instance a job.
    Shared { instances: Vec<Instance>, dirs: Vec<PathBuf> },
    /// Any other format: read whole through `bomcad-io`, then handed out a solid at a time.
    Whole,
}

/// One instance of a shared scene: a mesh asset placed by a transform, and the solids it gives.
struct Instance {
    asset: String,
    /// Row-major 3x4: rotation and scale, then translation.
    transform: Option<[[f64; 4]; 3]>,
    /// Its entries' indices among the scene's solids.
    solids: std::ops::Range<usize>,
}

/// Where a shared scene's assets are looked for, as `bomcad-io` looks: each directory in
/// `BOMCAD_ASSETS`, then `.cache/meshes/scene-assets` beside the scene file and above it.
fn asset_dirs(scene: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        std::env::var("BOMCAD_ASSETS").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    let start = std::path::absolute(scene).unwrap_or_else(|_| scene.to_path_buf());
    for dir in start.ancestors().skip(1) {
        let candidate = dir.join(".cache/meshes/scene-assets");
        if candidate.is_dir() {
            dirs.push(candidate);
        }
    }
    dirs
}

/// What a load worker reuses from solid to solid: the asset it read, the solid decoded, and the
/// tables and segments its edges are found with.
#[derive(Default)]
struct Scratch {
    solid: Solid,
    edges: Edges,
}

/// A file mapped read-only into memory: its pages are the file's, read as they are touched and
/// never copied into the heap.
struct Mapped {
    at: *mut std::ffi::c_void,
    len: usize,
}

unsafe extern "C" {
    fn mmap(addr: *mut std::ffi::c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut std::ffi::c_void;
    fn munmap(addr: *mut std::ffi::c_void, len: usize) -> i32;
}

impl Mapped {
    fn open(path: &Path) -> Result<Mapped> {
        use std::os::fd::AsRawFd;
        const PROT_READ: i32 = 1;
        const MAP_PRIVATE: i32 = 2;
        let file = File::open(path).with_context(|| format!("{}: cannot read", path.display()))?;
        let len = file.metadata().with_context(|| format!("{}: cannot read", path.display()))?.len() as usize;
        ensure!(len > 0, "{}: the file is empty", path.display());
        let at = unsafe { mmap(std::ptr::null_mut(), len, PROT_READ, MAP_PRIVATE, file.as_raw_fd(), 0) };
        ensure!(at as isize != -1, "{}: cannot map the file", path.display());
        Ok(Mapped { at, len })
    }

    fn bytes(&self) -> &[u8] {
        // The mapping lives, read-only, until this is dropped.
        unsafe { std::slice::from_raw_parts(self.at as *const u8, self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        unsafe { munmap(self.at, self.len) };
    }
}

#[derive(Default)]
struct Edges {
    work: EdgeWork,
    segments: Vec<[[f32; 3]; 2]>,
}

/// `dst` resized to the `[offset, count]` array's `count / per` items and filled by `read` with
/// its bytes.
fn fill<T: bytemuck::Pod>(dst: &mut Vec<T>, [_, count]: [usize; 2], per: usize, read: impl FnOnce(&mut [u8]) -> Result<()>) -> Result<()> {
    ensure!(count % per == 0, "an array of {count} words is not whole items of {per}");
    dst.clear();
    dst.resize(count / per, T::zeroed());
    read(bytemuck::cast_slice_mut(dst))
}

/// `fill` for an array a solid may lack.
fn fill_some<T: bytemuck::Pod>(dst: &mut Option<Vec<T>>, range: Option<[usize; 2]>, per: usize, read: impl FnOnce(&mut [u8], [usize; 2]) -> Result<()>) -> Result<()> {
    match range {
        None => *dst = None,
        Some(r) => fill(dst.get_or_insert_with(Vec::new), r, per, |o| read(o, r))?,
    }
    Ok(())
}

/// One file's solids on the GPU, as they arrive.
pub struct Model {
    pub digest: String,
    pub path: PathBuf,
    options: LoadOptions,
    stage: Weak<Stage>,
    reader: Reader,
    /// The scene's solids and bodies, their boxes filled in as each arrives; no arrays.
    meta: RwLock<Scene>,
    solids: RwLock<Vec<Option<Arc<SolidBuffers>>>>,
    progress: Mutex<Progress>,
    watchers: Mutex<Vec<(u64, Watcher)>>,
    cancel: AtomicBool,
    bytes: AtomicUsize,
    triangles: AtomicUsize,
    loaded: AtomicUsize,
    read_back: Mutex<Vec<(usize, Arc<Probe>)>>,
    /// The file's header facts (`src` and the like).
    pub meta_json: Value,
}

fn color_of(c: &Option<Vec<f64>>) -> Option<[f64; 3]> {
    c.as_ref().filter(|c| c.len() >= 3 && c[..3].iter().all(|v| v.is_finite())).map(|c| [c[0], c[1], c[2]])
}

/// The renderer's scene for these solids with no arrays: names, colours and bodies now, boxes as
/// each solid arrives.
fn outline(digest: &str, solids: &[(String, Option<[f64; 3]>)]) -> Scene {
    let mut scene = Scene {
        digest: digest.to_owned(),
        metadata_bytes: 0,
        meshes: Vec::with_capacity(solids.len()),
        bodies: Vec::new(),
        positions: Vec::new(),
        normals: Vec::new(),
        attributes: Vec::new(),
        indices: Vec::new(),
        segments: Vec::new(),
        bbox: Aabb::EMPTY,
    };
    let mut body_of: HashMap<String, usize> = HashMap::new();
    for (i, (name, color)) in solids.iter().enumerate() {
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
            color: *color,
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

fn header(file: &File, path: &Path) -> Result<(Value, u64)> {
    let mut len = [0u8; 4];
    file.read_exact_at(&mut len, 0).with_context(|| format!("{}: truncated header", path.display()))?;
    let size = u32::from_le_bytes(len) as usize;
    let mut text = vec![0u8; size];
    file.read_exact_at(&mut text, 4).with_context(|| format!("{}: the header states {size} bytes the file does not hold", path.display()))?;
    let head: Value = serde_json::from_slice(&text).with_context(|| format!("{}: the header is not JSON", path.display()))?;
    Ok((head, 4 + size as u64))
}

impl Model {
    fn open(stage: Arc<Stage>, path: &Path, options: LoadOptions, digest: String) -> Result<Arc<Model>> {
        let format = bomcad_io::format_of(path).with_context(|| {
            format!("{}: bomcad reads .mesh, .step.mesh, .glb, .gltf, .stl, .3mf, .obj, .step and .stp files", path.display())
        })?;
        let (reader, solids, meta_json) = if format == bomcad_scene::Format::Payload {
            let file = File::open(path).with_context(|| format!("{}: cannot read", path.display()))?;
            let (head, data) = header(&file, path)?;
            match head["v"].as_u64() {
                Some(2 | 3) => {
                    let rows: Vec<Entry> = serde_json::from_value(head["meshes"].clone())
                        .with_context(|| format!("{}: the header's `meshes` are not solids", path.display()))?;
                    let solids = rows.iter().map(|r| (r.name.clone(), color_of(&r.color))).collect::<Vec<_>>();
                    (Reader::Flat { data, rows }, solids, head)
                }
                Some(4) => {
                    let mut instances = Vec::new();
                    let mut solids = Vec::new();
                    for (n, node) in head["meshes"].as_array().context("a shared scene with no `meshes`")?.iter().enumerate() {
                        let entries = node["entries"].as_array().with_context(|| format!("{}: instance {n} has no `entries`", path.display()))?;
                        let first = solids.len();
                        for e in entries {
                            let name = e["name"].as_str().with_context(|| format!("{}: instance {n}: an entry has no name", path.display()))?;
                            let color = e["color"].as_array().map(|c| c.iter().filter_map(Value::as_f64).collect::<Vec<_>>());
                            solids.push((name.to_owned(), color_of(&color)));
                        }
                        let asset = node["asset"].as_str().with_context(|| format!("{}: instance {n} has no `asset`", path.display()))?;
                        ensure!(
                            asset.len() == 64 && asset.bytes().all(|c| c.is_ascii_hexdigit()),
                            "{}: instance {n}: mesh asset reference `{asset}` is not a SHA-256 digest",
                            path.display()
                        );
                        let transform = match &node["transform"] {
                            Value::Null => None,
                            t => Some(serde_json::from_value::<[[f64; 4]; 3]>(t.clone()).with_context(|| format!("{}: instance {n}: the placement is not 3 rows of 4 numbers", path.display()))?),
                        };
                        instances.push(Instance { asset: asset.to_owned(), transform, solids: first..solids.len() });
                    }
                    (Reader::Shared { instances, dirs: asset_dirs(path) }, solids, head)
                }
                v => bail!("{}: scene file version {v:?}; this reader knows 2, 3 and 4", path.display()),
            }
        } else {
            (Reader::Whole, Vec::new(), Value::Null)
        };
        let meta_json = match meta_json {
            Value::Object(mut o) => {
                o.remove("meshes");
                o.remove("v");
                Value::Object(o)
            }
            other => other,
        };
        let model = Arc::new(Model {
            meta: RwLock::new(outline(&digest, &solids)),
            solids: RwLock::new(vec![None; solids.len()]),
            digest,
            path: path.to_owned(),
            options,
            stage: Arc::downgrade(&stage),
            reader,
            progress: Mutex::new(Progress::Loading),
            watchers: Mutex::new(Vec::new()),
            cancel: AtomicBool::new(false),
            bytes: AtomicUsize::new(0),
            triangles: AtomicUsize::new(0),
            loaded: AtomicUsize::new(0),
            read_back: Mutex::new(Vec::new()),
            meta_json,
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
        watchers.push((id, Box::new(watcher)));
    }

    pub fn unwatch(&self, id: u64) {
        self.watchers.lock().unwrap_or_else(|e| e.into_inner()).retain(|(w, _)| *w != id);
    }

    fn tell(&self, news: &News) {
        for (_, w) in self.watchers.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            w(news);
        }
    }

    fn load(self: Arc<Self>) {
        let start = Instant::now();
        let outcome = (|| -> Result<()> {
            let gpu = self.stage.upgrade().context("the engine stopped")?.gpu()?;
            let gpu = &gpu;
            match &self.reader {
                Reader::Flat { rows, .. } => self.each(rows.len(), |i, sc| {
                    self.read_flat(i, &mut sc.solid)?;
                    self.arrive(gpu, i, &mut sc.solid, &mut sc.edges)
                }),
                Reader::Shared { instances, .. } => self.each(instances.len(), |n, sc| {
                    let edges = &mut sc.edges;
                    self.read_instance(n, None, &mut sc.solid, &mut |i, solid| self.arrive(gpu, i, solid, edges))
                }),
                Reader::Whole => {
                    let scene = bomcad_io::load(&self.path, &self.options)?;
                    let names: Vec<(String, Option<[f64; 3]>)> = scene.solids.iter().map(|s| (s.name.clone(), s.color)).collect();
                    *self.meta.write().unwrap_or_else(|e| e.into_inner()) = outline(&self.digest, &names);
                    *self.solids.write().unwrap_or_else(|e| e.into_inner()) = vec![None; names.len()];
                    let pending: Vec<Mutex<Option<Solid>>> = scene.solids.into_iter().map(|s| Mutex::new(Some(s))).collect();
                    self.each(pending.len(), |i, sc| {
                        sc.solid = pending[i].lock().unwrap_or_else(|e| e.into_inner()).take().context("a solid handed out twice")?;
                        self.arrive(gpu, i, &mut sc.solid, &mut sc.edges)
                    })
                }
            }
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

    /// One solid read: its edges found, its arrays uploaded, its box and faces noted.
    fn arrive(&self, gpu: &Gpu, i: usize, solid: &mut Solid, edges: &mut Edges) -> Result<()> {
        check(solid)?;
        let ntri = solid.indices.len() / 3;
        let valid_faces = solid.faces.iter().all(|r| r[0] <= r[1] && (r[1] as usize) < ntri)
            && solid.faces.windows(2).all(|pair| pair[0][1] < pair[1][0]);
        let faces: &[[u32; 2]] = if valid_faces { &solid.faces } else { &[] };
        feature_edges_into(&solid.positions, &solid.indices, faces, &mut edges.work, &mut edges.segments);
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
        for p in &solid.positions {
            bbox.add_point(p.map(f64::from));
        }
        {
            let mut meta = self.meta.write().unwrap_or_else(|e| e.into_inner());
            let mesh = meta.meshes.get_mut(i).with_context(|| format!("solid {i} is not in the file's list"))?;
            mesh.bbox = bbox;
            mesh.has_colors = solid.colors.is_some();
            mesh.has_uv = solid.uv.is_some();
            mesh.color = solid.color.or(mesh.color);
            mesh.vertices = 0..solid.positions.len() as u32;
            mesh.indices = 0..solid.indices.len() as u32;
            mesh.segments = 0..edges.segments.len() as u32;
            mesh.face_sources = if valid_faces { solid.face_sources.take().filter(|s| s.len() == solid.faces.len()) } else { None };
            mesh.faces = if valid_faces { solid.faces.clone() } else { Vec::new() };
            let body = mesh.body;
            meta.bodies[body].bbox.union(&bbox);
            meta.bbox.union(&bbox);
        }
        self.bytes.fetch_add(buffers.bytes as usize, Ordering::Relaxed);
        self.triangles.fetch_add(ntri, Ordering::Relaxed);
        self.solids.write().unwrap_or_else(|e| e.into_inner())[i] = Some(Arc::new(buffers));
        self.loaded.fetch_add(1, Ordering::Relaxed);
        self.tell(&News::Solid);
        Ok(())
    }

    /// The solids of shared-scene instance `n` (only `only`, if given), each handed to `each` in
    /// turn: the asset mapped, checked against its digest, each entry decoded into `solid` and
    /// placed by the instance's transform.
    fn read_instance(
        &self,
        n: usize,
        only: Option<usize>,
        solid: &mut Solid,
        each: &mut dyn FnMut(usize, &mut Solid) -> Result<()>,
    ) -> Result<()> {
        let Reader::Shared { instances, dirs } = &self.reader else { bail!("not a shared scene") };
        let instance = instances.get(n).with_context(|| format!("no instance {n}"))?;
        let names: Vec<(String, Option<[f64; 3]>)> = {
            let meta = self.meta();
            instance.solids.clone().map(|i| (meta.meshes[i].name.clone(), meta.meshes[i].color)).collect()
        };
        let found = dirs.iter().map(|d| d.join(format!("{}.mesh", instance.asset))).find(|p| p.is_file());
        let Some(file) = found else {
            bail!(
                "{}: mesh asset {}.mesh is missing (searched {}); put the assets in .cache/meshes/scene-assets beside or above the scene file, or list their directory in BOMCAD_ASSETS",
                self.path.display(),
                instance.asset,
                if dirs.is_empty() { "no asset directory was found".into() } else { dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ") }
            )
        };
        let mapped = Mapped::open(&file)?;
        let asset = mapped.bytes();
        ensure!(format!("{:x}", Sha256::digest(asset)) == instance.asset, "mesh asset {} does not match its digest", file.display());
        ensure!(asset.len() >= 4, "mesh asset {}: truncated header", file.display());
        let size = u32::from_le_bytes(asset[..4].try_into().expect("four bytes")) as usize;
        let head: Value = serde_json::from_slice(asset.get(4..4 + size).with_context(|| format!("mesh asset {}: truncated header", file.display()))?)
            .with_context(|| format!("mesh asset {}: the header is not JSON", file.display()))?;
        ensure!(matches!(head["v"].as_u64(), Some(2 | 3)), "mesh asset {} has version {}; assets are flat scene files of version 2 or 3", file.display(), head["v"]);
        let rows: Vec<Entry> = serde_json::from_value(head["meshes"].clone()).with_context(|| format!("mesh asset {}: `meshes`", file.display()))?;
        ensure!(rows.len() == names.len(), "instance {n} names {} entries but mesh asset {} holds {}", names.len(), instance.asset, rows.len());
        let blob = &asset[4 + size..];
        for (k, (row, (name, color))) in rows.into_iter().zip(names).enumerate() {
            let index = instance.solids.start + k;
            if only.is_some_and(|o| o != index) {
                continue;
            }
            let what = |key: &str| format!("mesh asset {} entry {k} `{key}`", instance.asset);
            ensure!(row.nrm[1] == row.pos[1], "{}: one normal per vertex", what("nrm"));
            let copy = |out: &mut [u8], [offset, count]: [usize; 2], key: &str| -> Result<()> {
                ensure!(offset % 4 == 0, "{}: not at a 4-byte offset", what(key));
                let bytes = count.checked_mul(4).and_then(|n| blob.get(offset..offset.checked_add(n)?)).with_context(|| format!("{}: ends past the end of the data", what(key)))?;
                out.copy_from_slice(bytes);
                Ok(())
            };
            solid.name = name;
            solid.color = color.or(color_of(&row.color));
            fill(&mut solid.positions, row.pos, 3, |o| copy(o, row.pos, "pos"))?;
            fill(&mut solid.normals, row.nrm, 3, |o| copy(o, row.nrm, "nrm"))?;
            fill(&mut solid.indices, row.idx, 1, |o| copy(o, row.idx, "idx"))?;
            fill(&mut solid.faces, row.fac, 2, |o| copy(o, row.fac, "fac"))?;
            fill_some(&mut solid.colors, row.col, 3, |o, r| copy(o, r, "col"))?;
            fill_some(&mut solid.uv, row.uv, 2, |o, r| copy(o, r, "uv"))?;
            solid.face_sources = match row.face_sources {
                Some(Value::Array(groups)) => Some(groups.into_iter().map(|g| match g { Value::Array(r) => r, _ => Vec::new() }).collect()),
                _ => None,
            };
            if let Some(t) = &instance.transform {
                place(solid, t).with_context(|| format!("instance {n}"))?;
            }
            each(index, solid)?;
        }
        Ok(())
    }

    /// Solid `i` of a flat scene file read into `solid`, its arrays read where the header says.
    fn read_flat(&self, i: usize, solid: &mut Solid) -> Result<()> {
        let Reader::Flat { data, rows } = &self.reader else { bail!("not a flat scene file") };
        let e = rows.get(i).with_context(|| format!("solid index {i} is out of range ({} solids)", rows.len()))?;
        let file = File::open(&self.path).with_context(|| format!("{}: cannot read", self.path.display()))?;
        let what = |key: &str| format!("{}: solid {} `{key}`", self.path.display(), e.name);
        let read = |out: &mut [u8], [offset, count]: [usize; 2], key: &str| -> Result<()> {
            ensure!(offset % 4 == 0 && out.len() == count * 4, "{}: not at a 4-byte offset", what(key));
            file.read_exact_at(out, data + offset as u64).with_context(|| format!("{}: ends past the end of the file", what(key)))
        };
        ensure!(e.nrm[1] == e.pos[1], "{}: not one normal per vertex", what("nrm"));
        solid.name = e.name.clone();
        solid.color = color_of(&e.color);
        fill(&mut solid.positions, e.pos, 3, |o| read(o, e.pos, "pos"))?;
        fill(&mut solid.normals, e.nrm, 3, |o| read(o, e.nrm, "nrm"))?;
        fill(&mut solid.indices, e.idx, 1, |o| read(o, e.idx, "idx"))?;
        fill(&mut solid.faces, e.fac, 2, |o| read(o, e.fac, "fac"))?;
        fill_some(&mut solid.colors, e.col, 3, |o, r| read(o, r, "col"))?;
        fill_some(&mut solid.uv, e.uv, 2, |o, r| read(o, r, "uv"))?;
        solid.face_sources = match &e.face_sources {
            Some(Value::Array(groups)) => Some(
                groups.iter().map(|g| g.as_array().cloned().with_context(|| format!("{}: a group is not a list", what("face_sources")))).collect::<Result<Vec<_>>>()?,
            ),
            _ => None,
        };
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
        let solid = Arc::new(Probe::new(Arc::new(match &self.reader {
            Reader::Flat { .. } => {
                let mut solid = Solid::default();
                self.read_flat(i, &mut solid)?;
                solid
            }
            Reader::Shared { instances, .. } => {
                let n = instances.iter().position(|inst| inst.solids.contains(&i)).with_context(|| format!("{}: no solid {i}", self.path.display()))?;
                let (mut solid, mut read) = (Solid::default(), None);
                self.read_instance(n, Some(i), &mut solid, &mut |_, s| {
                    read = Some(std::mem::take(s));
                    Ok(())
                })?;
                read.with_context(|| format!("{}: no solid {i}", self.path.display()))?
            }
            Reader::Whole => {
                let mut scene = bomcad_io::load(&self.path, &self.options)?;
                ensure!(i < scene.solids.len(), "{}: no solid {i}", self.path.display());
                scene.solids.swap_remove(i)
            }
        })));
        let mut kept = self.read_back.lock().unwrap_or_else(|e| e.into_inner());
        kept.insert(0, (i, solid.clone()));
        kept.truncate(READ_BACK_KEPT);
        Ok(solid)
    }
}

/// Places a solid by a row-major 3x4 transform, as `bomcad-io` places a shared scene's instance:
/// points through it, normals through its inverse transpose, and winding reversed by a mirror.
fn place(solid: &mut Solid, a: &[[f64; 4]; 3]) -> Result<()> {
    ensure!(a.iter().flatten().all(|v| v.is_finite()), "a placement number is not finite");
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    ensure!(det.abs() > 1e-15, "singular placement");
    let co = [
        [a[1][1] * a[2][2] - a[1][2] * a[2][1], a[1][2] * a[2][0] - a[1][0] * a[2][2], a[1][0] * a[2][1] - a[1][1] * a[2][0]],
        [a[0][2] * a[2][1] - a[0][1] * a[2][2], a[0][0] * a[2][2] - a[0][2] * a[2][0], a[0][1] * a[2][0] - a[0][0] * a[2][1]],
        [a[0][1] * a[1][2] - a[0][2] * a[1][1], a[0][2] * a[1][0] - a[0][0] * a[1][2], a[0][0] * a[1][1] - a[0][1] * a[1][0]],
    ];
    for p in &mut solid.positions {
        let q = p.map(f64::from);
        *p = std::array::from_fn(|r| (a[r][3] + (0..3).map(|c| a[r][c] * q[c]).sum::<f64>()) as f32);
    }
    for n in &mut solid.normals {
        let q = n.map(f64::from);
        let m: [f64; 3] = std::array::from_fn(|r| (0..3).map(|c| co[r][c] * q[c] / det).sum::<f64>());
        let len = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt().max(f64::MIN_POSITIVE);
        *n = m.map(|v| (v / len) as f32);
    }
    if det < 0.0 {
        for t in solid.indices.chunks_exact_mut(3) {
            t.swap(1, 2);
        }
    }
    Ok(())
}

/// What `bomcad-io` promises of a solid, checked on one read here.
fn check(solid: &Solid) -> Result<()> {
    let name = &solid.name;
    let n = solid.positions.len();
    ensure!(!solid.indices.is_empty() && solid.indices.len() % 3 == 0, "solid {name} has no whole triangles");
    ensure!(solid.indices.iter().all(|&i| (i as usize) < n), "solid {name}: a triangle names a vertex past its {n}");
    ensure!(solid.positions.iter().flatten().all(|v| v.is_finite()), "solid {name}: a vertex is not a finite number");
    ensure!(solid.normals.len() == n, "solid {name}: normal count differs from vertex count");
    ensure!(solid.colors.as_ref().is_none_or(|c| c.len() == n), "solid {name}: vertex colours do not match its vertices");
    ensure!(solid.uv.as_ref().is_none_or(|c| c.len() == n), "solid {name}: UVs do not match its vertices");
    Ok(())
}
