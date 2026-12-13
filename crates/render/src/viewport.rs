//! A live stage: one view's camera, roles, cuts and marks over a model the GPU holds, drawn into
//! a window's `CAMetalLayer` or, with no layer, off screen. A stage's picture is `bomcad
//! render`'s picture of the same job: the plan, the draws and the GPU code are the same.
//!
//! Every method returns at once except `pick`, `command`, `png` and `draw`: loading, reading a
//! solid back for a hover, and resolving a project's view run on threads of their own. What a
//! stage reports by itself (`view.changed`, `view.loaded`, `view.failed`) goes to its `Emit`.

use crate::camera::Camera;
use crate::gpu::{COLOR, Gpu, IdDraw, Layer, SolidArrays, SolidBuffers, Targets};
use crate::image::Image;
use crate::job::{Framing, Job, Vec3, any_glob, glob, preset};
use crate::model::{Model, News, Progress, Stage};
use crate::plan::{self, Marks, Plan, Role};
use crate::probe::{self, EdgeKind, Probe};
use crate::scene::{Aabb, Scene};
use crate::view;
use anyhow::{Context, Result, bail, ensure};
use bomcad_io::LoadOptions;
use bomcad_pick::{Compose, Pick};
use glam::{DVec3, DVec4};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

/// How a stage reports by itself: one JSON event at a time, from any thread.
pub type Emit = Arc<dyn Fn(Value) + Send + Sync>;

/// A named view or a frame turns the camera over this long.
const TURN: Duration = Duration::from_millis(200);
/// A drag turns the camera this far per point.
const DEGREES_PER_POINT: f64 = 0.3;
/// Elevation stops short of the poles, so +Z stays up.
const MAX_ELEVATION_DEG: f64 = 89.5;
/// An edge pick takes the edge within this many points of the pointer.
const EDGE_REACH_PT: f64 = 6.0;
/// How much past the picked geometry a pick's framing reaches at the least, as a share of its size.
const PICK_MARGIN: f64 = 1.5;
/// While a model loads, the solids that arrived are shown this often: each frame drawn during a
/// load leaves the GPU driver holding memory until the load ends.
const ARRIVALS_EVERY: Duration = Duration::from_millis(250);
/// The largest frame `png` draws: its multisampled colour and depth come to half a gigabyte.
const MAX_PIXELS: u64 = 4096 * 4096;
/// A framed box reaches this share of the frame's half-width or half-height, whichever binds:
/// what is framed is seen whole, with a tenth of the frame clear on each side.
const FILL: f64 = 0.8;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// What a pick is taken as: a whole solid, one CAD face, or one edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Part,
    Face,
    Edge,
}

impl Mode {
    pub fn parse(text: &str) -> Result<Mode> {
        Ok(match text {
            "part" => Mode::Part,
            "face" => Mode::Face,
            "edge" => Mode::Edge,
            other => bail!("pick mode {other:?}: want part, face or edge"),
        })
    }
}

/// What to show: one file and a View of it.
#[derive(Clone, Debug)]
pub struct Show {
    pub path: PathBuf,
    pub options: LoadOptions,
    /// The View, as a link's object; its model keys are the stage's job.
    pub view: Value,
    /// The solids that are the thing viewed, as globs; the rest are dropped. Empty for all.
    pub solids: Vec<String>,
    pub keep_camera: bool,
    /// How pick text names the file.
    pub label: String,
}

/// A camera as a stage moves it: where it looks from and at.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    /// Unit vector from the target toward the camera.
    dir: DVec3,
    up: DVec3,
    target: DVec3,
    distance: f64,
    /// Orthographic half-height, for an orthographic camera.
    span: Option<f64>,
}

impl Pose {
    fn of(camera: &Camera) -> Pose {
        Pose {
            dir: camera.back(),
            up: camera.up.normalize_or(DVec3::Z),
            target: camera.target,
            distance: camera.eye.distance(camera.target),
            span: camera.ortho.then_some(camera.half),
        }
    }

    fn write(&self, job: &mut Job) {
        job.view = None;
        job.cam = Some(Vec3(self.dir.to_array()));
        job.up = Some(Vec3(self.up.to_array()));
        job.target = Some(Vec3(self.target.to_array()));
        job.distance = Some(self.distance);
        job.span = self.span;
    }

    fn between(a: &Pose, b: &Pose, t: f64) -> Pose {
        let t = t * t * (3.0 - 2.0 * t);
        let turn = |p: DVec3, q: DVec3| {
            let dot = p.dot(q).clamp(-1.0, 1.0);
            if dot > 0.9995 {
                return p.lerp(q, t).normalize();
            }
            let theta = dot.acos();
            // Opposite directions turn through any axis square to them.
            let axis = p.cross(q);
            let ortho = if axis.length_squared() < 1e-12 { p.any_orthonormal_vector() } else { (q - p * dot).normalize() };
            p * (theta * t).cos() + ortho * (theta * t).sin()
        };
        let geo = |x: f64, y: f64| x * (y / x).powf(t);
        Pose {
            dir: turn(a.dir, b.dir),
            up: turn(a.up, b.up),
            target: a.target.lerp(b.target, t),
            distance: geo(a.distance, b.distance),
            span: match (a.span, b.span) {
                (Some(x), Some(y)) => Some(geo(x, y)),
                (_, s) => s,
            },
        }
    }
}

struct Turn {
    from: Pose,
    to: Pose,
    start: Instant,
}

/// What a pick found.
#[derive(Clone, Debug)]
pub struct Found {
    pub mesh: usize,
    pub solid: String,
    pub point: DVec3,
    pub text: String,
    pub label: String,
    pub face: Option<usize>,
    marks: Marks,
    path: Vec<[[f32; 3]; 2]>,
}

/// The model a stage shows and what it was asked to show of it.
struct Shown {
    model: Arc<Model>,
    show: Show,
    generation: u64,
    started: Instant,
    loaded_said: bool,
}

/// The first framing responds to window size. A turn keeps its original pivot, adjusted only
/// at the frame edges. A pan, zoom, explicit camera or other manual framing ends both.
enum Automatic {
    Opening(Job),
    Orbit { home: Pose, boxes: Vec<Aabb>, whole: Aabb },
}

struct State {
    width: u32,
    height: u32,
    scale: f64,
    shown: Option<Shown>,
    /// The failure of the last show, if it failed before a model was found.
    generation: u64,
    /// The View's model keys and, once the camera is set, the camera.
    job: Job,
    /// The camera is the job's own: set by the View, moved by the person, or set when loading ended.
    pinned: bool,
    turn: Option<Turn>,
    picks: Vec<String>,
    pick_marks: Marks,
    pick_paths: Vec<Arc<SolidBuffers>>,
    /// Bodies a pick names whole, drawn as a selection is.
    pick_bodies: Vec<usize>,
    /// The picks that carry a label or words, with where each is pinned: what the host tags.
    pick_tags: Vec<Value>,
    hover: Option<(f64, f64, Mode)>,
    hover_found: Option<Found>,
    hover_paths: Vec<Arc<SolidBuffers>>,
    layers: Vec<Arc<dyn Layer>>,
    dirty: bool,
    /// Solids arrived since the last frame, and when arrivals were last drawn.
    arrived: bool,
    shown_arrivals: Option<Instant>,
    /// The box a stage that shows its layers alone draws in, mm: what its depth and fog reach.
    bounds: Aabb,
    /// What such a stage's camera frames, within `bounds`.
    framed: Aabb,
    auto: Option<Automatic>,
    /// Where the frame sits in the backdrop it continues, in pixels: its top-left corner's
    /// offset and the backdrop's size. Zero size: the frame is the whole backdrop.
    backdrop: [f32; 4],
    /// Window appearance is local to this viewport and never travels in the model's link.
    dark: bool,
    /// The print summary, layer rail and transport occupy these fractions of the frame.
    insets: [f64; 4],
}

/// Where a stage with a layer draws: the layer's surface and the targets a frame of its size
/// needs.
struct Screen {
    surface: wgpu::Surface<'static>,
    size: (u32, u32),
    targets: Option<Targets>,
}

/// A `CAMetalLayer *`, retained by wgpu once a surface is made from it.
#[derive(Clone, Copy)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct LayerPtr(*mut std::ffi::c_void);
// The layer is only handed to wgpu, which may use it from any thread.
unsafe impl Send for LayerPtr {}
unsafe impl Sync for LayerPtr {}

pub struct Viewport {
    pub id: u64,
    stage: Arc<Stage>,
    emit: Emit,
    layer: Option<LayerPtr>,
    state: Mutex<State>,
    screen: Mutex<Option<Screen>>,
    /// With no layer: the targets a frame is drawn into off screen, kept while the size holds.
    offscreen: Mutex<Option<Targets>>,
    hovering: Arc<(Mutex<Option<(u64, f64, f64, Mode)>>, Condvar)>,
    hover_asks: AtomicU64,
    me: Weak<Viewport>,
}

fn round3(p: DVec3) -> [f64; 3] {
    p.to_array().map(|v| {
        let r = (v * 1000.0).round() / 1000.0;
        if r == 0.0 { 0.0 } else { r }
    })
}

/// The scene of a stage that shows its layers alone: no solids.
fn no_model() -> &'static Scene {
    static EMPTY: std::sync::OnceLock<Scene> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| {
        Scene::build(&bomcad_scene::Scene {
            digest: String::new(),
            format: bomcad_scene::Format::Payload,
            units: bomcad_scene::Units::Millimetre,
            up: bomcad_scene::Up::Z,
            solids: Vec::new(),
            meta: Value::Null,
        })
        .expect("a scene with no solids builds")
    })
}

/// A box of at least `least` mm about `points`.
fn box_about(points: &[DVec3], least: f64) -> Aabb {
    let mut b = Aabb::EMPTY;
    for p in points {
        b.add_point(p.to_array());
    }
    if !b.is_empty() {
        let c = b.center();
        for a in 0..3 {
            b.min[a] = b.min[a].min(c[a] - least / 2.0);
            b.max[a] = b.max[a].max(c[a] + least / 2.0);
        }
    }
    b
}

impl Viewport {
    /// A stage over `stage`'s GPU, drawing into `layer` (a `CAMetalLayer *`) or, with none, off
    /// screen.
    pub fn new(stage: Arc<Stage>, layer: Option<*mut std::ffi::c_void>, emit: Emit) -> Arc<Viewport> {
        Arc::new_cyclic(|me| Viewport {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            stage,
            emit,
            layer: layer.filter(|p| !p.is_null()).map(LayerPtr),
            state: Mutex::new(State {
                width: 0,
                height: 0,
                scale: 1.0,
                shown: None,
                generation: 0,
                job: Job { stage: true, ..Job::default() },
                pinned: false,
                turn: None,
                picks: Vec::new(),
                pick_marks: Marks::default(),
                pick_paths: Vec::new(),
                pick_bodies: Vec::new(),
                pick_tags: Vec::new(),
                hover: None,
                hover_found: None,
                hover_paths: Vec::new(),
                layers: Vec::new(),
                dirty: true,
                arrived: false,
                shown_arrivals: None,
                bounds: Aabb::EMPTY,
                framed: Aabb::EMPTY,
                auto: None,
                backdrop: [0.0; 4],
                dark: false,
                insets: [0.0; 4],
            }),
            screen: Mutex::new(None),
            offscreen: Mutex::new(None),
            hovering: Arc::new((Mutex::new(None), Condvar::new())),
            hover_asks: AtomicU64::new(0),
            me: me.clone(),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Something new to draw: says so once, until it is drawn.
    fn changed(&self, st: &mut State) {
        if !st.dirty {
            st.dirty = true;
            (self.emit)(json!({"event": "view.changed", "view": self.id}));
        }
    }

    fn failed(&self, code: &str, message: &str) {
        (self.emit)(json!({"event": "view.failed", "view": self.id, "error": {"code": code, "message": message}}));
    }

    /// The layer's drawable size in pixels, and pixels per point. A camera still at the stage's
    /// first framing is framed again for the new size.
    pub fn resize(&self, width: u32, height: u32, scale: f64) {
        let mut st = self.state();
        let changed = (st.width, st.height) != (width, height);
        st.width = width;
        st.height = height;
        st.scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        st.dirty = true;
        if changed
            && width > 0
            && height > 0
            && let Some(Automatic::Opening(base)) = &st.auto
            && let Some(shown) = &st.shown
        {
            let camera = self.camera_with(&st, base, &shown.model.meta(), width, height);
            Pose::of(&camera).write(&mut st.job);
        }
    }

    /// Where the frame sits in the backdrop it continues (the window's whole content area, when
    /// the frame is the part of it left clear): `x`, `y` the frame's top-left corner in the
    /// backdrop, `width`, `height` the backdrop's size, all in pixels.
    pub fn set_backdrop(&self, x: f64, y: f64, width: f64, height: f64) {
        self.place_backdrop([x, y, width, height], None, None);
    }

    fn place_backdrop(&self, [x, y, width, height]: [f64; 4], dark: Option<bool>, insets: Option<[f64; 4]>) {
        let mut st = self.state();
        if let Some(dark) = dark {
            st.dark = dark;
        }
        if let Some(insets) = insets {
            st.insets = insets;
        }
        st.backdrop = if width >= 1.0 && height >= 1.0 && x.is_finite() && y.is_finite() {
            [x as f32, y as f32, width as f32, height as f32]
        } else {
            [0.0; 4]
        };
        self.changed(&mut st);
    }

    /// Layers drawn with the model (a print's toolpaths, a fit's clearances), in order.
    pub fn set_layers(&self, layers: Vec<Arc<dyn Layer>>) {
        let mut st = self.state();
        st.layers = layers;
        self.changed(&mut st);
    }

    /// Shows `show`: the file's model (loaded on worker threads unless another view already holds
    /// it) and the View's camera, roles and cuts. Returns at once.
    pub fn show(&self, show: Show) {
        let generation = {
            let mut st = self.state();
            st.generation += 1;
            st.generation
        };
        let Some(me) = self.me.upgrade() else { return };
        let spawned = std::thread::Builder::new().name("bomcad show".into()).spawn(move || {
            if let Err(e) = me.show_now(show, generation) {
                me.failed("show_failed", &format!("{e:#}"));
            }
        });
        if let Err(e) = spawned {
            self.failed("internal", &format!("no thread to show on: {e}"));
        }
    }

    /// A show whose View could not be resolved.
    pub fn show_failed(&self, code: &str, message: &str) {
        self.state().generation += 1;
        self.failed(code, message);
    }

    fn show_now(&self, show: Show, generation: u64) -> Result<()> {
        let job = view::job_of(&show.view)?;
        let picks = view::picks_of(&show.view);
        let model = self.stage.model(&show.path, show.options)?;
        let mut st = self.state();
        if st.generation != generation {
            return Ok(());
        }
        // The same file read again after it changed on disk keeps its camera too.
        let same = st.shown.as_ref().is_some_and(|s| Arc::ptr_eq(&s.model, &model) || s.show.path == show.path);
        if let Some(old) = st.shown.take()
            && !Arc::ptr_eq(&old.model, &model)
        {
            old.model.unwatch(self.id);
        }
        let camera_given = job.cam.is_some() || job.target.is_some() || job.distance.is_some() || job.view.is_some() || job.span.is_some();
        let keep = show.keep_camera && same && st.pinned;
        let mut next = Job { stage: true, ..job };
        if keep {
            for (k, v) in [(&mut next.cam, st.job.cam), (&mut next.up, st.job.up), (&mut next.target, st.job.target)] {
                *k = v;
            }
            next.distance = st.job.distance;
            next.span = st.job.span;
            next.view = None;
        }
        st.job = next;
        st.pinned = keep || camera_given;
        st.turn = None;
        st.picks = picks;
        st.pick_marks = Marks::default();
        st.pick_paths.clear();
        st.pick_bodies.clear();
        st.pick_tags.clear();
        st.hover_found = None;
        st.hover_paths.clear();
        st.arrived = false;
        st.shown_arrivals = None;
        st.bounds = Aabb::EMPTY;
        st.framed = Aabb::EMPTY;
        st.auto = None;
        st.shown = Some(Shown { model: model.clone(), show, generation, started: Instant::now(), loaded_said: false });
        st.dirty = false;
        self.changed(&mut st);
        drop(st);
        let me = self.me.clone();
        model.watch(self.id, move |news| {
            if let Some(v) = me.upgrade() {
                v.hear(news, generation);
            }
        });
        Ok(())
    }

    /// What the model says about its loading.
    fn hear(&self, news: &News, generation: u64) {
        let mut st = self.state();
        let Some(shown) = st.shown.as_ref().filter(|s| s.generation == generation) else { return };
        let model = shown.model.clone();
        match news {
            News::Solid => {
                if !st.arrived {
                    st.arrived = true;
                    (self.emit)(json!({"event": "view.changed", "view": self.id}));
                }
            }
            News::Loaded => {
                if shown.loaded_said {
                    return;
                }
                let ms = (shown.started.elapsed().as_secs_f64() * 1e5).round() / 100.0;
                let unmatched = {
                    let meta = model.meta();
                    Plan::new(&meta, &st.job).unmatched
                };
                if let Some(s) = st.shown.as_mut() {
                    s.loaded_said = true;
                }
                if !st.pinned {
                    let (w, h) = (st.width.max(1), st.height.max(1));
                    let camera = self.camera_of(&st, &model.meta(), w, h);
                    st.auto = Some(Automatic::Opening(st.job.clone()));
                    Pose::of(&camera).write(&mut st.job);
                    st.pinned = true;
                }
                self.changed(&mut st);
                let pending = !st.picks.is_empty();
                let ground = self.draw_job(&st).ground();
                drop(st);
                // Warm the contact shadow off the drawing thread, when the frame draws one.
                if ground {
                    let meta = model.meta();
                    let size = meta.bbox.size();
                    if size[0] > 0.0 && size[1] > 0.0 {
                        crate::shadow::falloff(size[1] / size[0]);
                    }
                }
                if pending {
                    self.light_now(true);
                }
                (self.emit)(json!({
                    "event": "view.loaded",
                    "view": self.id,
                    "digest": model.digest,
                    "solids": model.solid_count(),
                    "triangles": model.triangles(),
                    "bytes": model.bytes(),
                    "ms": ms,
                    "unmatched": unmatched,
                }));
            }
            News::Failed(message) => {
                drop(st);
                self.failed("load_failed", message);
            }
        }
    }

    /// The job a frame draws: the stage's, with the solids a project names as the thing viewed,
    /// no contact shadow until the model's footprint is known, and what the layers change.
    fn draw_job(&self, st: &State) -> Job {
        self.draw_job_from(st, &st.job)
    }

    /// `draw_job` with `base` in place of the stage's job.
    fn draw_job_from(&self, st: &State, base: &Job) -> Job {
        let mut job = base.clone();
        if let Some(shown) = &st.shown {
            if !shown.show.solids.is_empty() && job.only.is_empty() {
                job.only = shown.show.solids.clone();
                job.context = Some("drop".into());
            }
            if !matches!(shown.model.progress(), Progress::Loaded { .. }) {
                job.no_ground = true;
            }
        }
        for layer in &st.layers {
            layer.adjust(&mut job);
        }
        job
    }

    /// The camera for a frame of `w × h`: the job's, or turning toward it, or framed on what has
    /// arrived so far.
    fn camera_of(&self, st: &State, meta: &Scene, w: u32, h: u32) -> Camera {
        self.camera_with(st, &st.job, meta, w, h)
    }

    /// `camera_of` with `base` in place of the stage's job.
    fn camera_with(&self, st: &State, base: &Job, meta: &Scene, w: u32, h: u32) -> Camera {
        let mut job = self.draw_job_from(st, base);
        if let Some(turn) = &st.turn {
            let t = (turn.start.elapsed().as_secs_f64() / TURN.as_secs_f64()).min(1.0);
            Pose::between(&turn.from, &turn.to, t).write(&mut job);
        }
        let plan = Plan::new(meta, &job);
        if !plan.whole.is_empty() && job.framing() == Framing::Posed && job.moved.is_none()
            && job.cam.is_none() && job.view.is_none() && job.target.is_none() && job.up.is_none()
            && job.distance.is_none() && !job.is_ortho()
        {
            let boxes = meta.bodies.iter().zip(&plan.roles)
                .filter(|(_, role)| **role != Role::Dropped)
                .map(|(body, _)| &body.bbox);
            return Camera::opening(boxes, &plan.whole, w, h);
        }
        let unit = Aabb { min: [-50.0; 3], max: [50.0; 3] };
        let (subject, whole) = match (plan.whole.is_empty(), st.bounds.is_empty()) {
            (false, _) => (plan.subject, plan.whole),
            (true, false) => (st.framed, st.bounds),
            (true, true) => (unit, unit),
        };
        Self::fit(st, job, &subject, &whole, w, h)
    }

    /// Leave the print controls clear on first load and Fit All. Once the camera has been
    /// placed by a link or by hand it is independent of the overlay's size.
    fn fit(st: &State, job: Job, subject: &Aabb, whole: &Aabb, w: u32, h: u32) -> Camera {
        if st.shown.is_none() && st.insets != [0.0; 4] && job.target.is_none() && job.distance.is_none() && job.span.is_none() {
            Camera::fit_inside(job, std::iter::once(subject), subject, whole, [w, h], st.insets.map(|v| v.max(0.08)))
        } else {
            Camera::fit(&job, subject, whole, whole, w, h, FILL)
        }
    }

    /// The camera for a frame of `w × h` through the model, or with no model through the layers'
    /// bounds; `None` when the stage has neither.
    fn camera_now(&self, st: &State, w: u32, h: u32) -> Option<Camera> {
        match &st.shown {
            Some(shown) => Some(self.camera_of(st, &shown.model.meta(), w, h)),
            None if !st.bounds.is_empty() => Some(self.camera_of(st, no_model(), w, h)),
            None => None,
        }
    }

    /// The camera as it stands, the turn finished: the pose the person's next move starts from.
    fn pose(&self, st: &State) -> Option<Pose> {
        if let Some(turn) = &st.turn {
            return Some(turn.to);
        }
        let camera = self.camera_now(st, st.width.max(1), st.height.max(1))?;
        Some(Pose::of(&camera))
    }

    /// Ends any turn and makes the camera the job's own.
    fn pin(&self, st: &mut State) -> Option<(Pose, Camera)> {
        let pose = self.pose(st)?;
        pose.write(&mut st.job);
        st.turn = None;
        st.pinned = true;
        st.auto = None;
        let camera = self.camera_now(st, st.width.max(1), st.height.max(1))?;
        Some((pose, camera))
    }

    /// Turntable orbit about +Z through the target: `dx` turns, `dy` tilts.
    pub fn orbit(&self, dx: f64, dy: f64) {
        let mut st = self.state();
        let scale = st.scale;
        let auto = st.auto.take();
        let Some((mut pose, camera)) = self.pin(&mut st) else { return };
        st.auto = match auto {
            Some(Automatic::Opening(_)) if st.layers.is_empty() && !camera.ortho => st.shown.as_ref().map(|shown| {
                let meta = shown.model.meta();
                let plan = Plan::new(&meta, &self.draw_job(&st));
                let boxes = if meta.bodies.len() <= 512 {
                    meta.bodies.iter().zip(&plan.roles).filter(|(_, r)| **r != Role::Dropped).map(|(b, _)| b.bbox).collect()
                } else {
                    vec![plan.whole]
                };
                Automatic::Orbit { home: pose, boxes, whole: plan.whole }
            }),
            Some(a @ Automatic::Orbit { .. }) => Some(a),
            _ => None,
        };
        let d = pose.dir;
        let (mut az, mut el) = if d.z.abs() < 0.999 {
            (d.y.atan2(d.x), d.z.asin())
        } else {
            // Looking straight down or up: the frame's up says which way the turntable faces.
            let s = camera.screen_up();
            (if d.z > 0.0 { (-s.y).atan2(-s.x) } else { s.y.atan2(s.x) }, d.z.signum() * MAX_ELEVATION_DEG.to_radians())
        };
        az -= (dx / scale * DEGREES_PER_POINT).to_radians();
        el = (el + (dy / scale * DEGREES_PER_POINT).to_radians()).clamp(-MAX_ELEVATION_DEG.to_radians(), MAX_ELEVATION_DEG.to_radians());
        pose.dir = DVec3::new(el.cos() * az.cos(), el.cos() * az.sin(), el.sin());
        pose.up = DVec3::Z;
        if let Some(Automatic::Orbit { home, boxes, whole }) = &st.auto {
            let mut job = Job::default();
            Pose { dir: pose.dir, up: pose.up, ..*home }.write(&mut job);
            let camera = Camera::fit_inside(job, boxes.iter(), whole, whole, [camera.width, camera.height], [0.04, 0.04, 0.04, 0.08]);
            pose = Pose::of(&camera);
        }
        pose.write(&mut st.job);
        st.dirty = true;
    }

    /// Moves the camera and its target across the frame, so the model follows the pointer.
    pub fn pan(&self, dx: f64, dy: f64) {
        let mut st = self.state();
        let Some((mut pose, camera)) = self.pin(&mut st) else { return };
        let mm = camera.mm_per_px();
        let right = camera.screen_up().cross(camera.back()).normalize_or_zero();
        pose.target += (-right * dx + camera.screen_up() * dy) * mm;
        pose.write(&mut st.job);
        st.dirty = true;
    }

    /// `factor` above 1 moves closer; the point under `(x, y)` at the target's depth stays under it.
    pub fn zoom(&self, factor: f64, x: f64, y: f64) {
        if !(factor.is_finite() && factor > 0.0) {
            return;
        }
        let mut st = self.state();
        let Some((mut pose, camera)) = self.pin(&mut st) else { return };
        let (w, h) = (camera.width as f64, camera.height as f64);
        let at = camera.unproject(x / w * 2.0 - 1.0, 1.0 - y / h * 2.0, camera.target_depth());
        let size = st.shown.as_ref().map_or(st.bounds.max_dim(), |s| s.model.meta().bbox.max_dim()).max(1.0);
        let factor = match pose.span {
            Some(span) => factor.min(span / (size * 1e-5)).max(span / (size * 1e3)),
            None => factor.min(pose.distance / (size * 1e-4)).max(pose.distance / (size * 1e3)),
        };
        pose.target = at + (pose.target - at) / factor;
        match &mut pose.span {
            Some(span) => *span /= factor,
            None => pose.distance /= factor,
        }
        pose.write(&mut st.job);
        st.dirty = true;
    }

    /// Turns the camera to `to` over a fifth of a second.
    fn turn_to(&self, st: &mut State, to: Pose) {
        let Some(from) = self.pose(st) else { return };
        to.write(&mut st.job);
        st.pinned = true;
        st.auto = None;
        st.turn = Some(Turn { from, to, start: Instant::now() });
        st.dirty = true;
    }

    /// The pose that frames `subject` from the current direction.
    fn framing(&self, st: &State, subject: &Aabb) -> Option<Pose> {
        self.framing_from(st, subject, None)
    }

    /// The pose that frames `subject` looking from `from` (toward the camera, and up), or from
    /// the current direction.
    fn framing_from(&self, st: &State, subject: &Aabb, from: Option<(DVec3, DVec3)>) -> Option<Pose> {
        let mut now = self.pose(st)?;
        if let Some((dir, up)) = from {
            now.dir = dir.normalize_or(now.dir);
            now.up = up.normalize_or(DVec3::Z);
        }
        let model = st.shown.as_ref().map(|s| s.model.meta());
        let meta = model.as_deref().unwrap_or(no_model());
        let mut job = self.draw_job(st);
        job.cam = Some(Vec3(now.dir.to_array()));
        job.up = Some(Vec3(now.up.to_array()));
        job.view = None;
        job.target = None;
        job.distance = None;
        job.ortho = now.span.is_some();
        job.span = None;
        job.frame = Some(Framing::Look);
        let mut whole = Plan::new(meta, &job).whole;
        whole.union(&st.bounds);
        let camera = Self::fit(st, job, subject, &whole, st.width.max(1), st.height.max(1));
        Some(Pose::of(&camera))
    }

    /// Frames everything shown, or the solids `pattern` names.
    pub fn frame(&self, pattern: Option<&str>) -> Result<()> {
        let mut st = self.state();
        if st.shown.is_none() && pattern.is_none() && !st.bounds.is_empty() {
            let to = self.framing(&st, &st.framed).context("nothing is shown")?;
            self.turn_to(&mut st, to);
            return Ok(());
        }
        let shown = st.shown.as_ref().context("nothing is shown")?;
        let subject = {
            let meta = shown.model.meta();
            match pattern {
                Some(p) => {
                    let mut b = Aabb::EMPTY;
                    for body in meta.bodies.iter().filter(|b| crate::job::split_names(p).iter().any(|g| glob(g, &b.name))) {
                        b.union(&body.bbox);
                    }
                    ensure!(!b.is_empty(), "{p} names no solid that is shown");
                    b
                }
                None => {
                    let plan = Plan::new(&meta, &self.draw_job(&st));
                    let mut b = Aabb::EMPTY;
                    for (i, body) in meta.bodies.iter().enumerate() {
                        if !matches!(plan.roles[i], Role::Hidden | Role::Dropped) {
                            b.union(&body.bbox);
                        }
                    }
                    ensure!(!b.is_empty(), "nothing shown has arrived yet");
                    b
                }
            }
        };
        let to = self.framing(&st, &subject).context("nothing is shown")?;
        self.turn_to(&mut st, to);
        Ok(())
    }

    /// Turns to frame `subject` (a box in mm), looking from `from` (the direction toward the
    /// camera, and up) or from where the camera looks now.
    pub fn frame_box(&self, subject: Aabb, from: Option<(DVec3, DVec3)>) -> Result<()> {
        ensure!(!subject.is_empty(), "an empty box cannot be framed");
        let mut st = self.state();
        let to = self.framing_from(&st, &subject, from).context("nothing is shown")?;
        self.turn_to(&mut st, to);
        Ok(())
    }

    /// Pixels per point of the layer drawn into.
    pub fn scale(&self) -> f64 {
        self.state().scale
    }

    /// Reports `event` (a JSON object) as this stage's own, with its `view` id, to the stage's
    /// `Emit`.
    pub fn tell(&self, mut event: Value) {
        event["view"] = json!(self.id);
        (self.emit)(event);
    }

    /// Asks for a frame: what a layer draws has changed.
    pub fn redraw(&self) {
        let mut st = self.state();
        self.changed(&mut st);
    }

    /// Shows the stage's layers with no model (a print's toolpaths on its plate), through the
    /// View's camera. A View that places no camera keeps the camera as it stands when
    /// `keep_camera`, else frames the box `set_bounds` gives. Returns at once.
    pub fn show_layers(&self, view: &Value, keep_camera: bool) -> Result<()> {
        let job = view::job_of(view)?;
        let mut st = self.state();
        st.generation += 1;
        if let Some(old) = st.shown.take() {
            old.model.unwatch(self.id);
        }
        let given = job.cam.is_some() || job.target.is_some() || job.distance.is_some() || job.view.is_some() || job.span.is_some();
        let keep = keep_camera && !given && st.pinned;
        let mut next = Job { stage: true, ..job };
        if keep {
            (next.cam, next.up, next.target, next.distance, next.span) = (st.job.cam, st.job.up, st.job.target, st.job.distance, st.job.span);
        }
        st.job = next;
        st.pinned = keep || given;
        st.auto = None;
        st.turn = None;
        st.picks.clear();
        st.pick_marks = Marks::default();
        st.pick_paths.clear();
        st.pick_bodies.clear();
        st.pick_tags.clear();
        st.hover_found = None;
        st.hover_paths.clear();
        st.arrived = false;
        self.changed(&mut st);
        Ok(())
    }

    /// What a stage that shows its layers alone frames, and the box it fits its depth and fog to
    /// (`framed` and more), mm. An empty `framed` frames the whole box.
    pub fn set_bounds(&self, framed: Aabb, bounds: Aabb) {
        let mut st = self.state();
        st.framed = if framed.is_empty() { bounds } else { framed };
        st.bounds = bounds;
        self.changed(&mut st);
    }

    /// The stage's GPU, for a layer to upload what it draws to.
    pub fn gpu(&self) -> Result<Arc<Gpu>> {
        self.stage.gpu()
    }

    /// Frames what lies under `(x, y)`, or everything when nothing does.
    pub fn frame_at(&self, x: f64, y: f64) -> Result<()> {
        match self.find(x, y, Mode::Part)? {
            Some(found) => self.frame(Some(&found.solid)),
            None => self.frame(None),
        }
    }

    /// Turns to a named camera, keeping the target and distance.
    pub fn look(&self, name: &str) -> Result<()> {
        let (cam, up) = preset(name).with_context(|| format!("unknown view {name} (have {})", crate::job::PRESETS))?;
        let mut st = self.state();
        let mut to = self.pose(&st).context("nothing is shown")?;
        to.dir = DVec3::from(cam).normalize();
        to.up = DVec3::from(up);
        self.turn_to(&mut st, to);
        Ok(())
    }

    /// Turns to look from `dir` (target toward camera), +Z up, keeping the target and distance.
    pub fn look_along(&self, dir: DVec3) -> Result<()> {
        ensure!(dir.is_finite() && dir.length_squared() > 1e-12, "a look's direction is not 0,0,0");
        let dir = dir.normalize();
        let mut st = self.state();
        let mut to = self.pose(&st).context("nothing is shown")?;
        to.dir = dir;
        // Straight down or up, the front (-Y) is at the top of the frame, as `top` has it.
        to.up = if dir.z.abs() > 0.999 { DVec3::new(0.0, -dir.z.signum(), 0.0) } else { DVec3::Z };
        self.turn_to(&mut st, to);
        Ok(())
    }

    /// Selects the solids `pattern` names and the picks given; nothing clears the selection.
    pub fn select(&self, solids: Option<&str>, picks: Vec<String>) {
        let mut st = self.state();
        st.job.select = solids.map(crate::job::split_names).unwrap_or_default();
        st.picks = picks;
        st.pick_marks = Marks::default();
        st.pick_paths.clear();
        st.pick_bodies.clear();
        st.pick_tags.clear();
        let pending = !st.picks.is_empty();
        self.changed(&mut st);
        drop(st);
        if pending {
            self.light_picks(false);
        }
    }

    /// Moves the section's plane along its normal by a drag of `(dx, dy)` pixels.
    pub fn drag_section(&self, dx: f64, dy: f64) -> Result<()> {
        let mut st = self.state();
        let shown = st.shown.as_ref().context("nothing is shown")?;
        let camera = self.camera_of(&st, &shown.model.meta(), st.width.max(1), st.height.max(1));
        let section = st.job.section.as_mut().context("no section is shown")?;
        let at = DVec3::from(section.at);
        let n = DVec3::from(section.normal).normalize_or(DVec3::X);
        let (a, b) = (camera.to_screen(at), camera.to_screen(at + n));
        let along = (b.0 - a.0, b.1 - a.1);
        let px2 = along.0 * along.0 + along.1 * along.1;
        let mm = if px2 > 1.0 { (dx * along.0 + dy * along.1) / px2 } else { -dy * camera.mm_per_px() };
        section.at = (at + n * mm).to_array();
        st.dirty = true;
        Ok(())
    }

    /// Any other thing a view can be told, as `{"do": ...}`.
    pub fn command(&self, command: &Value) -> Result<Value> {
        let what = command["do"].as_str().context("a command is {\"do\": ...}")?;
        let text = |key: &str| command.get(key).and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Array(a) => Some(a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")),
            _ => None,
        });
        match what {
            "frame" => match (command["x_px"].as_f64(), command["y_px"].as_f64()) {
                (Some(x), Some(y)) => self.frame_at(x, y)?,
                _ => self.frame(text("solids").as_deref())?,
            },
            "look" => match command.get("dir").and_then(Value::as_array) {
                Some(d) => {
                    let v: Vec<f64> = d.iter().filter_map(Value::as_f64).collect();
                    ensure!(v.len() == 3, "a look's \"dir\" is [x, y, z]");
                    self.look_along(DVec3::new(v[0], v[1], v[2]))?
                }
                None => self.look(command["view"].as_str().context("look needs a \"view\" or a \"dir\"")?)?,
            },
            "select" => {
                let picks = match command.get("picks") {
                    Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                    Some(Value::String(s)) => vec![s.clone()],
                    _ => Vec::new(),
                };
                for p in &picks {
                    bomcad_pick::parse(p)?;
                }
                self.select(text("solids").as_deref(), picks);
            }
            "backdrop" => {
                let frame = serde_json::from_value(command["frame"].clone())
                    .context("a backdrop's \"frame\" is [x, y, width, height] in pixels")?;
                let insets = serde_json::from_value(command["insets"].clone())
                    .context("the frame's \"insets\" are [left, top, right, bottom] as fractions")?;
                self.place_backdrop(frame, command["dark"].as_bool(), insets);
            }
            "section.drag" => self.drag_section(command["dx_px"].as_f64().unwrap_or(0.0), command["dy_px"].as_f64().unwrap_or(0.0))?,
            "camera" => return self.camera_info(),
            "solids" => return self.solids(),
            "play" | "pause" | "pose" => bail!("`{what}` is for a print or fit stage, and this one shows a model"),
            other => bail!("no command {other:?} (frame, look, select, backdrop, section.drag, camera, solids)"),
        }
        Ok(json!(true))
    }

    /// The camera a frame is drawn through now, the box of what is shown and the section, for
    /// marks a host draws over the stage: `view_proj` (column-major, world to wgpu clip space),
    /// `width` and `height` in pixels, `dir` (target to camera), `up` (the frame's up), `ortho`,
    /// `box` (`{"min", "max"}` in mm, or null) and `section` (`{"at", "normal"}`, or null).
    pub fn camera_info(&self) -> Result<Value> {
        let st = self.state();
        let camera = self.camera_now(&st, st.width.max(1), st.height.max(1)).context("nothing is shown")?;
        let mut b = st.bounds;
        if let Some(shown) = &st.shown {
            let meta = shown.model.meta();
            let plan = Plan::new(&meta, &self.draw_job(&st));
            for (i, body) in meta.bodies.iter().enumerate() {
                if !matches!(plan.roles[i], Role::Hidden | Role::Dropped) {
                    b.union(&body.bbox);
                }
            }
        }
        Ok(json!({
            "view_proj": camera.view_proj().to_cols_array(),
            "width": camera.width,
            "height": camera.height,
            "dir": camera.back().to_array(),
            "up": camera.screen_up().to_array(),
            "ortho": camera.ortho,
            "box": if b.is_empty() { Value::Null } else { json!({"min": b.min, "max": b.max}) },
            "section": st.job.section.as_ref().map(|s| json!({"at": s.at, "normal": s.normal})),
            "picks": st.pick_tags,
        }))
    }

    /// Every solid of the model in name order, as selections and globs name them, with whether
    /// it is drawn: `{"solids": [{"name", "shown"}]}`.
    pub fn solids(&self) -> Result<Value> {
        let st = self.state();
        let shown = st.shown.as_ref().context("nothing is shown")?;
        let meta = shown.model.meta();
        let plan = Plan::new(&meta, &self.draw_job(&st));
        let mut list: Vec<(String, bool)> = meta
            .bodies
            .iter()
            .enumerate()
            .filter(|(i, _)| plan.roles[*i] != Role::Dropped)
            .map(|(i, body)| (body.name.clone(), plan.roles[i] != Role::Hidden))
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(json!({"solids": list.into_iter().map(|(name, shown)| json!({"name": name, "shown": shown})).collect::<Vec<_>>()}))
    }

    /// The view as it stands: the View that Copy Link writes and a relaunch restores.
    pub fn view_state(&self) -> Value {
        let st = self.state();
        let mut job = st.job.clone();
        if let Some(pose) = self.pose(&st) {
            pose.write(&mut job);
        }
        let base = st.shown.as_ref().map_or(Value::Object(Default::default()), |s| s.show.view.clone());
        view::view_of(&base, &job, &st.picks)
    }

    /// The camera a frame of the layer's size is drawn through now.
    pub fn camera(&self) -> Option<Camera> {
        let st = self.state();
        self.camera_now(&st, st.width.max(1), st.height.max(1))
    }

    /// What is under `(x, y)`, the hover's outline replaced by it. A negative `x` clears it.
    /// Returns at once; the outline follows on a thread of its own.
    pub fn hover(&self, x: f64, y: f64, mode: Mode) {
        let ask = self.hover_asks.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut st = self.state();
            if x < 0.0 {
                st.hover = None;
                if st.hover_found.take().is_some() {
                    st.hover_paths.clear();
                    st.dirty = true;
                }
                return;
            }
            st.hover = Some((x, y, mode));
        }
        let (slot, wake) = &*self.hovering;
        let mut pending = slot.lock().unwrap_or_else(|e| e.into_inner());
        let start = ask == 1;
        *pending = Some((ask, x, y, mode));
        wake.notify_one();
        drop(pending);
        if start {
            let me = self.me.clone();
            let hovering = self.hovering.clone();
            let _ = std::thread::Builder::new().name("bomcad hover".into()).spawn(move || {
                loop {
                    let (slot, wake) = &*hovering;
                    let mut pending = slot.lock().unwrap_or_else(|e| e.into_inner());
                    while pending.is_none() {
                        let (next, timeout) = wake.wait_timeout(pending, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner());
                        pending = next;
                        if timeout.timed_out() && me.strong_count() == 0 {
                            return;
                        }
                    }
                    let (ask, x, y, mode) = pending.take().expect("waited for");
                    drop(pending);
                    let Some(view) = me.upgrade() else { return };
                    view.hover_now(ask, x, y, mode);
                }
            });
        }
    }

    fn hover_now(&self, ask: u64, x: f64, y: f64, mode: Mode) {
        let found = self.find(x, y, mode).ok().flatten();
        let gpu = self.stage.gpu_now();
        let mut st = self.state();
        if self.hover_asks.load(Ordering::Relaxed) != ask || st.hover.is_none() {
            return;
        }
        let same = match (&found, &st.hover_found) {
            (Some(a), Some(b)) => a.marks == b.marks && a.path == b.path,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        st.hover_paths.clear();
        if let (Some(f), Some(gpu)) = (&found, gpu)
            && !f.path.is_empty()
        {
            st.hover_paths.push(Arc::new(gpu.upload(&path_arrays(&f.path))));
        }
        st.hover_found = found;
        self.changed(&mut st);
    }

    /// The label of what is outlined under the pointer, if anything is.
    pub fn hover_label(&self) -> Option<String> {
        self.state().hover_found.as_ref().map(|f| f.label.clone())
    }

    /// What is under `(x, y)`: the solid, the world point and the pick text, as `bc_view_pick`
    /// replies.
    pub fn pick(&self, x: f64, y: f64, mode: Mode) -> Result<Value> {
        Ok(match self.find(x, y, mode)? {
            None => json!({"hit": false}),
            Some(f) => {
                let mut reply = json!({
                    "hit": true,
                    "solid": f.solid,
                    "point": round3(f.point),
                    "pick": f.text,
                    "label": f.label,
                    "mode": match mode { Mode::Part => "part", Mode::Face => "face", Mode::Edge => "edge" },
                });
                if let Some(face) = f.face {
                    reply["face"] = json!(face);
                }
                reply
            }
        })
    }

    /// The pick under `(x, y)`: a one-pixel pass names the solid, the solid read back from its
    /// file gives the exact point, its CAD face and its edges.
    pub fn find(&self, x: f64, y: f64, mode: Mode) -> Result<Option<Found>> {
        let (model, job, camera, label, scale) = {
            let st = self.state();
            let Some(shown) = st.shown.as_ref() else { return Ok(None) };
            let (w, h) = (st.width.max(1), st.height.max(1));
            let camera = self.camera_of(&st, &shown.model.meta(), w, h);
            (shown.model.clone(), self.draw_job(&st), camera, shown.show.label.clone(), st.scale)
        };
        let gpu = self.stage.gpu()?;
        let (from, dir) = crate::pick::pixel_ray(&camera, x, y);
        let (view, draws, names) = {
            let meta = model.meta();
            let plan = Plan::new(&meta, &job);
            let view = plan::pixel_view(&camera, &job, &plan, x, y)?;
            let draws: Vec<IdDraw> = meta
                .meshes
                .iter()
                .enumerate()
                .filter(|(_, m)| matches!(plan.roles[m.body], Role::Solid | Role::Xray | Role::Shell | Role::Highlight))
                .filter(|(_, m)| crate::pick::through(&m.bbox, from, dir).is_some())
                .map(|(mesh, _)| IdDraw { mesh })
                .collect();
            let names: Vec<String> = meta.meshes.iter().map(|m| m.name.clone()).collect();
            (view, draws, names)
        };
        let buffers = model.buffers();
        let solids: Vec<Option<&SolidBuffers>> = buffers.iter().map(|b| b.as_deref()).collect();
        let Some(hit) = gpu.pick(&view, &draws, &solids, job.section.is_some())? else { return Ok(None) };
        let clips = plan::clip_planes(&job)?;
        let probe = model.probe(hit.mesh)?;
        let gpu_point = DVec3::new(hit.point[0] as f64, hit.point[1] as f64, hit.point[2] as f64);
        let (point, triangle) = if hit.back {
            // The inside of a cut solid: the click is on the section's cap.
            let s = job.section.as_ref().expect("back faces are hit only through a section");
            let (at, n) = (DVec3::from(s.at), DVec3::from(s.normal));
            let t = (at - from).dot(n) / dir.dot(n);
            (if t.is_finite() { from + dir * t } else { gpu_point }, None)
        } else {
            match probe.cast_kept(from, dir, |p| plan::kept(&clips, p)) {
                Some(h) if h.point.distance(gpu_point) < 1.0_f64.max(camera.mm_per_px() * 4.0) => (h.point, Some(h.triangle)),
                _ => (gpu_point, probe.nearest(gpu_point).map(|(t, _)| t)),
            }
        };
        let solid = names[hit.mesh].clone();
        let mut picks = vec![Pick::Solid { name: solid.clone() }];
        let click = Pick::Click { point: point.to_array(), text: None };
        let mut found = Found {
            mesh: hit.mesh,
            solid: solid.clone(),
            point,
            text: String::new(),
            label: solid.clone(),
            face: None,
            marks: Marks { hover_mesh: Some(hit.mesh), ..Marks::default() },
            path: Vec::new(),
        };
        let face = triangle.and_then(|t| probe.face(t));
        let edge = if mode == Mode::Edge { nearest_edge(&probe, &camera, x, y, EDGE_REACH_PT * scale, point) } else { None };
        if let Some((kind, points, at)) = edge {
            picks.push(probe::edge_pick(&kind, at));
            if !matches!(kind, EdgeKind::Curve { .. }) {
                picks.push(Pick::Click { point: at.to_array(), text: None });
            }
            found.label = format!("{solid} · {}", probe::edge_words(&kind));
            found.point = at;
            found.marks = Marks::default();
            found.path = points.windows(2).map(|w| [w[0].as_vec3().to_array(), w[1].as_vec3().to_array()]).collect();
        } else if mode != Mode::Part && let Some((f, range)) = face {
            let kind = probe.face_kind(range);
            picks.push(probe::face_pick(&kind));
            if let Some(records) = probe.solid.sources(Some(f)) {
                let records = records.iter().map(|r| serde_json::from_value(r.clone()).ok()).collect();
                picks.push(Pick::Sources { records });
            }
            picks.push(click);
            found.label = format!("{solid} · {}", probe::face_words(&kind));
            found.face = Some(f);
            found.marks = Marks { faces: vec![(hit.mesh, range[0], range[1] - range[0] + 1, true)], ..Marks::default() };
        } else if mode == Mode::Face
            && probe.solid.faces.is_empty()
            && let Some(t) = triangle
        {
            // A solid that states no faces: the face-like region under the click.
            let region = probe.region(t);
            let kind = match probe.region_kind(&region) {
                probe::FaceKind::Plane { n, .. } => probe::FaceKind::Plane { n, thru: point },
                probe::FaceKind::Curved { .. } => probe::FaceKind::Curved { near: point },
                other => other,
            };
            picks.push(probe::face_pick(&kind));
            picks.push(click);
            found.label = format!("{solid} · {}", probe::face_words(&kind));
            found.marks = Marks { faces: runs(hit.mesh, &region, true), ..Marks::default() };
        } else {
            picks.push(click);
        }
        let file = (!label.is_empty()).then_some(label);
        found.text = bomcad_pick::compose(&Compose { file: file.clone(), picks: picks.clone() })
            .or_else(|_| bomcad_pick::compose(&Compose { file, picks: picks.into_iter().filter(|p| !matches!(p, Pick::Sources { .. })).collect() }))?;
        Ok(Some(found))
    }

    /// Lights the View's picks: the faces they name, and their edges drawn as paths. With
    /// `frame`, the picks a View was shown with, framed on them when the View gave no camera.
    /// Runs on a thread of its own.
    fn light_picks(&self, frame: bool) {
        let me = self.me.clone();
        let _ = std::thread::Builder::new().name("bomcad picks".into()).spawn(move || {
            if let Some(view) = me.upgrade() {
                view.light_now(frame);
            }
        });
    }

    /// Lights the View's picks as [`Self::light_picks`] does, on this thread: a View shown with
    /// picks says it has loaded only once they are lit and framed, so a picture drawn then
    /// shows them as the stage does.
    fn light_now(&self, frame: bool) {
        {
            let view = self;
            let (model, picks, pinned_by_view) = {
                let st = view.state();
                let Some(shown) = st.shown.as_ref() else { return };
                let given = shown.show.view.get("cam").is_some() || shown.show.view.get("target").is_some();
                (shown.model.clone(), st.picks.clone(), given)
            };
            if !matches!(model.progress(), Progress::Loaded { .. }) {
                return;
            }
            let Some(gpu) = view.stage.gpu_now() else { return };
            let (marks, paths, subject, bodies, tags) = light(&model, &picks);
            let mut st = view.state();
            if st.picks != picks {
                return;
            }
            st.pick_marks = marks;
            st.pick_bodies = bodies;
            st.pick_tags = tags;
            st.pick_paths = paths.iter().map(|p| Arc::new(gpu.upload(&path_arrays(p)))).collect();
            if frame && !pinned_by_view && !subject.is_empty() {
                if let Some(to) = view.framing(&st, &subject) {
                    view.turn_to(&mut st, to);
                }
            }
            view.changed(&mut st);
        }
    }

    /// Draws one frame if anything changed since the last, and presents it. Returns whether an
    /// animation or a load is still under way.
    pub fn draw(&self) -> Result<bool> {
        let (w, h) = {
            let st = self.state();
            (st.width, st.height)
        };
        if w == 0 || h == 0 {
            // Nothing can be drawn until the layer has a size; the resize says when.
            return Ok(false);
        }
        let gpu = self.stage.gpu()?;
        let mut screen = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        if screen.is_none()
            && let Some(layer) = self.layer
        {
            #[cfg(target_os = "macos")]
            {
                // The layer is the app's, alive while this view is: bc_view_new's promise.
                let surface = unsafe { gpu.instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer.0)) }
                    .context("no surface on the layer")?;
                *screen = Some(Screen { surface, size: (0, 0), targets: None });
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (layer, &gpu);
                anyhow::bail!("CoreAnimationLayer viewport surface requires macOS");
            }
        }
        let ready = {
            let mut st = self.state();
            let animating = st.turn.as_ref().is_some_and(|t| t.start.elapsed() < TURN + Duration::from_millis(20))
                || st.layers.iter().any(|l| l.animating());
            let arrivals = st.arrived && st.shown_arrivals.is_none_or(|t| t.elapsed() >= ARRIVALS_EVERY);
            let wanted = std::mem::replace(&mut st.dirty, false) || animating || arrivals;
            if wanted && st.arrived {
                st.arrived = false;
                st.shown_arrivals = Some(Instant::now());
            }
            if !wanted {
                drop(st);
                return Ok(self.busy());
            }
            if st.turn.as_ref().is_some_and(|t| t.start.elapsed() >= TURN) {
                st.turn = None;
            }
            self.frame_parts(&st, w, h, true)?
        };
        match screen.as_mut() {
            Some(screen) => {
                if screen.size != (w, h) {
                    screen.surface.configure(&gpu.device, &wgpu::SurfaceConfiguration {
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                        format: COLOR,
                        color_space: Default::default(),
                        width: w,
                        height: h,
                        present_mode: wgpu::PresentMode::Fifo,
                        desired_maximum_frame_latency: 2,
                        alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                        view_formats: vec![],
                    });
                    screen.size = (w, h);
                    screen.targets = None;
                }
                let texture = match screen.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
                    wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                        screen.size = (0, 0);
                        self.state().dirty = true;
                        return Ok(true);
                    }
                    _ => {
                        self.state().dirty = true;
                        return Ok(self.busy());
                    }
                };
                let heavy = ready.heavy();
                if screen.targets.as_ref().is_some_and(|t| t.is_stored() != heavy) {
                    screen.targets = None;
                }
                let targets = screen.targets.get_or_insert_with(|| Targets::with(&gpu, w, h, false, heavy));
                let view = texture.texture.create_view(&Default::default());
                ready.draw(&gpu, targets, Some(&view))?;
                gpu.queue.present(texture);
            }
            None => {
                let mut kept = self.offscreen.lock().unwrap_or_else(|e| e.into_inner());
                let heavy = ready.heavy();
                if !kept.as_ref().is_some_and(|t| t.size() == (w, h) && t.is_stored() == heavy) {
                    *kept = None;
                    *kept = Some(Targets::with(&gpu, w, h, false, heavy));
                }
                ready.draw(&gpu, kept.as_ref().expect("made above"), None)?;
            }
        }
        Ok(self.busy())
    }

    /// Whether the camera is still the stage's own first framing: nobody has moved it.
    pub fn untouched(&self) -> bool {
        self.state().auto.is_some()
    }

    /// The model shown, if any.
    pub fn model(&self) -> Option<Arc<Model>> {
        self.state().shown.as_ref().map(|s| s.model.clone())
    }

    /// Whether the model shown is still loading.
    pub fn loading(&self) -> bool {
        self.state().shown.as_ref().is_some_and(|s| matches!(s.model.progress(), Progress::Loading))
    }

    /// Whether the display link should keep running: a turn, a load or a playing layer.
    fn busy(&self) -> bool {
        let st = self.state();
        st.dirty
            || st.arrived
            || st.turn.is_some()
            || st.layers.iter().any(|l| l.animating())
            || st.shown.as_ref().is_some_and(|s| matches!(s.model.progress(), Progress::Loading))
    }

    /// Everything one frame of `w × h` needs, gathered under the state's lock; `in_backdrop`,
    /// the backdrop continued from the one around the frame.
    fn frame_parts(&self, st: &State, w: u32, h: u32, in_backdrop: bool) -> Result<Ready> {
        let job = self.draw_job(st);
        let preset = plan::Preset::for_appearance(&job, st.dark);
        let (mut built, buffers) = match st.shown.as_ref() {
            Some(shown) => {
                let meta = shown.model.meta();
                let camera = self.camera_of(st, &meta, w, h);
                let plan = Plan::new(&meta, &job);
                let lit: Vec<bool> = meta
                    .bodies
                    .iter()
                    .enumerate()
                    .map(|(b, body)| (any_glob(&job.select, &body.name) || st.pick_bodies.contains(&b)) && !matches!(plan.roles[b], Role::Hidden | Role::Dropped))
                    .collect();
                let mut marks = st.pick_marks.clone();
                let base = st.pick_paths.len();
                marks.paths = (0..base).map(|p| (p, false)).collect();
                if let Some(found) = &st.hover_found {
                    marks.hover_mesh = found.marks.hover_mesh;
                    marks.faces.extend(found.marks.faces.iter().copied());
                    marks.paths.extend((0..st.hover_paths.len()).map(|p| (base + p, true)));
                }
                (plan::build_with(&meta, &job, &plan, &camera, &lit, &marks, preset)?, shown.model.buffers())
            }
            None => {
                let empty = no_model();
                let camera = self.camera_now(st, w, h).unwrap_or_else(|| {
                    let unit = Aabb { min: [-1.0; 3], max: [1.0; 3] };
                    Camera::frame(&job, &unit, &unit, &unit, w, h)
                });
                let plan = Plan::new(empty, &job);
                (plan::build_with(empty, &job, &plan, &camera, &[], &Marks::default(), preset)?, Vec::new())
            }
        };
        if in_backdrop && st.backdrop[2] > 0.0 {
            built.view.backdrop_frame = st.backdrop;
        }
        Ok(Ready {
            built,
            buffers,
            paths: st.pick_paths.iter().chain(st.hover_paths.iter()).cloned().collect(),
            layers: st.layers.clone(),
            width: w,
            height: h,
            transparent: job.transparent,
        })
    }

    /// The stage as a PNG of `width × height`, drawn off screen with the view as it stands.
    pub fn png(&self, width: u32, height: u32) -> Result<Vec<u8>> {
        ensure!((16..=8192).contains(&width) && (16..=8192).contains(&height), "a picture is 16 to 8192 pixels a side, not {width}x{height}");
        ensure!(width as u64 * height as u64 <= MAX_PIXELS, "a {width}x{height} picture is past the {MAX_PIXELS}-pixel ceiling");
        let gpu = self.stage.gpu()?;
        let (rgba, transparent) = {
            let st = self.state();
            let ready = self.frame_parts(&st, width, height, false)?;
            let targets = Targets::with(&gpu, width, height, true, ready.heavy());
            (ready.read(&gpu, &targets)?, ready.transparent)
        };
        Image::from_frame(rgba, width, height, transparent).png()
    }

    /// The model's digest and loading, and the GPU's name, for a status line.
    pub fn status(&self) -> Value {
        let st = self.state();
        json!({
            "view": self.id,
            "size": [st.width, st.height],
            "model": st.shown.as_ref().map(|s| json!({
                "digest": s.model.digest,
                "solids": s.model.solid_count(),
                "loaded": s.model.loaded_count(),
                "triangles": s.model.triangles(),
                "bytes": s.model.bytes(),
            })),
            "stage": self.stage.status(),
        })
    }
}

impl Drop for Viewport {
    fn drop(&mut self) {
        if let Ok(st) = self.state.get_mut()
            && let Some(shown) = st.shown.take()
        {
            shown.model.unwatch(self.id);
        }
    }
}

/// One frame gathered: its plan built, its buffers held, ready to encode.
struct Ready {
    built: plan::Built,
    buffers: Vec<Option<Arc<SolidBuffers>>>,
    /// The picked edges, then the hovered one.
    paths: Vec<Arc<SolidBuffers>>,
    layers: Vec<Arc<dyn Layer>>,
    width: u32,
    height: u32,
    /// The frame's job asks for a real alpha channel instead of a background.
    transparent: bool,
}

impl Ready {
    /// Whether a layer draws enough that the frame's targets must be kept in memory.
    fn heavy(&self) -> bool {
        self.layers.iter().any(|l| l.heavy())
    }

    fn with_frame<T>(&self, then: impl FnOnce(&crate::gpu::Frame) -> T) -> T {
        let solids: Vec<Option<&SolidBuffers>> = self.buffers.iter().map(|b| b.as_deref()).collect();
        let paths: Vec<&SolidBuffers> = self.paths.iter().map(|p| p.as_ref()).collect();
        let layers: Vec<&dyn Layer> = self.layers.iter().map(|l| l.as_ref()).collect();
        let c = self.built.clear;
        then(&crate::gpu::Frame {
            width: self.width,
            height: self.height,
            view: self.built.view,
            clear: if self.transparent { [0.0; 4] } else { [c[0], c[1], c[2], 1.0] },
            materials: &self.built.materials,
            textures: &[],
            draws: &self.built.draws,
            shadow: self.built.shadow.as_ref(),
            solids: &solids,
            paths: &paths,
            layers: &layers,
        })
    }

    /// Draws into `targets`, resolved into `resolve` (a drawable) or nowhere.
    fn draw(&self, gpu: &Gpu, targets: &Targets, resolve: Option<&wgpu::TextureView>) -> Result<()> {
        self.with_frame(|frame| match resolve {
            Some(view) => gpu.draw_to(frame, targets, view),
            None => {
                let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
                gpu.encode(&mut encoder, frame, targets, None);
                let index = gpu.queue.submit([encoder.finish()]);
                // Off screen there is no drawable to wait for: a frame waits for itself, so frames
                // never queue up faster than the GPU draws them.
                let _ = gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(index), timeout: None });
            }
        });
        Ok(())
    }

    /// Draws into readable `targets` and reads the frame back as RGBA.
    fn read(&self, gpu: &Gpu, targets: &Targets) -> Result<Vec<u8>> {
        self.with_frame(|frame| gpu.draw_into(frame, targets))
    }
}

/// A polyline's segments as a solid with nothing but edges.
fn path_arrays(path: &[[[f32; 3]; 2]]) -> SolidArrays<'_> {
    SolidArrays { positions: &[], normals: &[], indices: &[], segments: path, aux: None }
}

/// The feature-edge chain of `probe` nearest `(x, y)` within `reach` pixels that is not behind
/// the surface at `surface`: its kind, its points, and the point on it nearest the pointer.
fn nearest_edge(probe: &Probe, camera: &Camera, x: f64, y: f64, reach: f64, surface: DVec3) -> Option<(EdgeKind, Vec<DVec3>, DVec3)> {
    let eye_depth = |p: DVec3| (camera.view() * DVec4::new(p.x, p.y, p.z, 1.0)).z.abs();
    let limit = eye_depth(surface) * 1.01 + 0.05;
    let mut best: Option<(f64, usize, DVec3)> = None;
    for (c, chain) in probe.chains().iter().enumerate() {
        for w in chain.points.windows(2) {
            let (a, b) = (camera.to_screen(w[0]), camera.to_screen(w[1]));
            if !(0.0..=1.0).contains(&a.2) || !(0.0..=1.0).contains(&b.2) {
                continue;
            }
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 0.0 { (((x - a.0) * dx + (y - a.1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
            let d = ((x - a.0 - t * dx).powi(2) + (y - a.1 - t * dy).powi(2)).sqrt();
            let at = w[0].lerp(w[1], t);
            if d <= reach && eye_depth(at) <= limit && best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, c, at));
            }
        }
    }
    let (_, c, at) = best?;
    let points = probe.chains()[c].points.clone();
    Some((probe::edge_kind(&points), points, at))
}

/// What a View's picks light: faces as triangle runs, edges as paths, the box to frame, the
/// bodies named whole, and a tag for each pick line with a label or words
/// (`{"label", "words", "at"}`, pinned at the middle of what the line locates).
///
/// The box frames what is picked with its context: grown to a third of the size of the solids
/// it lies on, so the person can tell where on the part it is, and never less than the picked
/// geometry with a margin; a pick that names solids alone frames them.
#[allow(clippy::type_complexity)]
fn light(model: &Model, picks: &[String]) -> (Marks, Vec<Vec<[[f32; 3]; 2]>>, Aabb, Vec<usize>, Vec<Value>) {
    let mut marks = Marks::default();
    let mut paths: Vec<Vec<[[f32; 3]; 2]>> = Vec::new();
    let mut anchors = Vec::new();
    let mut subject = Aabb::EMPTY;
    let mut bodies = Vec::new();
    let mut tags = Vec::new();
    let names: Vec<(String, String, Aabb)> = {
        let meta = model.meta();
        meta.meshes.iter().map(|m| (m.name.clone(), meta.bodies[m.body].name.clone(), m.bbox)).collect()
    };
    for text in picks {
        let Ok(parsed) = bomcad_pick::parse(text) else { continue };
        let text_start = anchors.len();
        let solids: Vec<&String> = parsed.picks.iter().filter_map(|p| if let Pick::Solid { name } = p { Some(name) } else { None }).collect();
        let candidates: Vec<usize> = (0..names.len())
            .filter(|&i| solids.is_empty() || solids.iter().any(|s| names[i].0 == **s || names[i].1 == **s))
            .collect();
        let click = parsed.picks.iter().find_map(|p| match p {
            Pick::Click { point, .. } | Pick::Face { point, .. } => Some(DVec3::from(*point)),
            _ => None,
        });
        let face_at = |p: DVec3, marks: &mut Marks| {
            let near: Vec<usize> = candidates
                .iter()
                .copied()
                .filter(|&i| {
                    let b = &names[i].2;
                    (0..3).all(|a| p[a] >= b.min[a] - 1.0 && p[a] <= b.max[a] + 1.0)
                })
                .collect();
            let best = near
                .into_iter()
                .filter_map(|i| model.probe(i).ok().and_then(|probe| probe.nearest(p).map(|(t, d)| (i, probe, t, d))))
                .min_by(|a, b| a.3.total_cmp(&b.3));
            if let Some((i, probe, t, d)) = best
                && d <= 1.0
            {
                match probe.face(t) {
                    Some((_, range)) => marks.faces.push((i, range[0], range[1] - range[0] + 1, false)),
                    None if probe.solid.faces.is_empty() => marks.faces.extend(runs(i, &probe.region(t), false)),
                    None => marks.hover_mesh = marks.hover_mesh.or(Some(i)),
                }
            }
        };
        for pick in &parsed.picks {
            let f = |v: [f64; 3]| DVec3::from(v);
            let before = anchors.len();
            match pick {
                Pick::Straight { a, b, .. } => {
                    paths.push(vec![[f(*a).as_vec3().to_array(), f(*b).as_vec3().to_array()]]);
                    anchors.extend([f(*a), f(*b)]);
                }
                Pick::Arc { a, b, center, axis, r, length, .. } => {
                    let (c, n) = (f(*center), f(*axis).normalize_or(DVec3::Z));
                    let start = f(*a) - c;
                    let sweep = length / r;
                    // The way round that reaches `b`.
                    let turn = |angle: f64, sign: f64| c + start * angle.cos() + n.cross(start) * (sign * angle).sin() + n * n.dot(start) * (1.0 - angle.cos());
                    let sign = if turn(sweep, 1.0).distance(f(*b)) <= turn(sweep, -1.0).distance(f(*b)) { 1.0 } else { -1.0 };
                    let points: Vec<DVec3> = (0..=48).map(|i| turn(sweep * i as f64 / 48.0, sign)).collect();
                    paths.push(points.windows(2).map(|w| [w[0].as_vec3().to_array(), w[1].as_vec3().to_array()]).collect());
                    anchors.extend(points);
                }
                Pick::Circle { center, d, axis, .. } => {
                    let (c, n) = (f(*center), f(*axis).normalize_or(DVec3::Z));
                    let u = n.any_orthonormal_vector();
                    let v = n.cross(u);
                    let points: Vec<DVec3> = (0..=64).map(|i| {
                        let t = i as f64 / 64.0 * std::f64::consts::TAU;
                        c + (u * t.cos() + v * t.sin()) * (d / 2.0)
                    }).collect();
                    paths.push(points.windows(2).map(|w| [w[0].as_vec3().to_array(), w[1].as_vec3().to_array()]).collect());
                    anchors.extend(points);
                }
                Pick::Plane { thru, .. } => {
                    let p = click.unwrap_or(f(*thru));
                    face_at(p, &mut marks);
                    anchors.push(p);
                }
                Pick::Curved { near, .. } => {
                    let p = click.unwrap_or(f(*near));
                    face_at(p, &mut marks);
                    anchors.push(p);
                }
                Pick::Cylinder { .. } => {
                    if let Some(p) = click {
                        face_at(p, &mut marks);
                        anchors.push(p);
                    }
                }
                Pick::Face { point, .. } => {
                    face_at(f(*point), &mut marks);
                    anchors.push(f(*point));
                }
                Pick::Click { point, .. } => anchors.push(f(*point)),
                Pick::Box { lo, hi, .. } => anchors.extend([f(*lo), f(*hi)]),
                Pick::View { .. } | Pick::Solid { .. } | Pick::Sources { .. } => {}
            }
            if let Some(tag) = tag_of(pick, &anchors[before..]) {
                tags.push(tag);
            }
        }
        if marks.faces.is_empty() && paths.is_empty() && !solids.is_empty() {
            let meta = model.meta();
            for &i in &candidates {
                let body = meta.meshes[i].body;
                if !bodies.contains(&body) {
                    bodies.push(body);
                }
            }
        }
        let picked = box_about(&anchors[text_start..], 0.0);
        if picked.is_empty() {
            if !solids.is_empty() {
                for &i in &candidates {
                    subject.union(&names[i].2);
                }
            }
        } else {
            let mut on = Aabb::EMPTY;
            for &i in &candidates {
                let b = &names[i].2;
                if (0..3).all(|a| b.min[a] - 1.0 <= picked.max[a] && picked.min[a] <= b.max[a] + 1.0) {
                    on.union(b);
                }
            }
            let least = (on.max_dim() / 3.0).max(picked.max_dim() * PICK_MARGIN).max(1.0);
            subject.union(&box_about(&[DVec3::from(picked.min), DVec3::from(picked.max)], least));
        }
    }
    (marks, paths, subject, bodies, tags)
}

/// Sorted triangle indices of `mesh` as runs `(mesh, first, count, hover)`, as marks draw them.
fn runs(mesh: usize, triangles: &[u32], hover: bool) -> Vec<(usize, u32, u32, bool)> {
    let mut out: Vec<(usize, u32, u32, bool)> = Vec::new();
    for &t in triangles {
        match out.last_mut() {
            Some(run) if run.1 + run.2 == t => run.2 += 1,
            _ => out.push((mesh, t, 1, hover)),
        }
    }
    out
}

/// The tag a viewer pins beside a pick line that has a label or words: the label (the kind's
/// own when the line names none), the words, and the middle of the points it locates.
fn tag_of(pick: &Pick, points: &[DVec3]) -> Option<Value> {
    let value = serde_json::to_value(pick).ok()?;
    let words = value["text"].as_str().map(str::to_owned);
    let label = value["label"].as_str().map(str::to_owned);
    if (words.is_none() && label.is_none()) || points.is_empty() {
        return None;
    }
    let kind = match pick {
        Pick::Straight { .. } | Pick::Arc { .. } | Pick::Circle { .. } => "edge",
        Pick::Click { .. } => "click",
        Pick::Box { .. } => "box",
        _ => "face",
    };
    let at = points.iter().copied().sum::<DVec3>() / points.len() as f64;
    Some(json!({ "label": label.unwrap_or_else(|| kind.to_owned()), "words": words, "at": at.to_array() }))
}
