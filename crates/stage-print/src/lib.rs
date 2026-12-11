//! A sliced print on a stage: the plate, the toolpaths and their playback.
//!
//! [`open`] puts a print on a stage and returns at once; the plate is read and laid out for
//! drawing on a worker thread, once for every stage that shows it, and the stage tells the app
//! how far it has got (`print.loading`), then `view.loaded`, or `view.failed` in plain words.
//! The companion it returns plays, pauses, seeks and colours the print, and while it plays tells
//! the app the time and layer about ten times a second (`print.time`). `plan` says what is
//! drawn of a moment, and why that is the same picture as drawing every bead.

mod layer;
pub mod palette;
pub mod plan;

use anyhow::{Context, Result, bail, ensure};
use bomcad_print::{PrintFile, Summary, Toolpath};
use bomcad_render::gpu::Gpu;
use bomcad_render::scene::Aabb;
use bomcad_render::viewport::Viewport;
use bomcad_service::{Companion, Service, StageSpec};
use layer::{Fixed, Look, PrintLayer, Uploaded};
use palette::{Coloring, Group};
use plan::{Moment, Plan};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant, SystemTime};

/// Playback speeds offered, in seconds of printing per second.
pub const SPEEDS: [f64; 8] = [1.0, 10.0, 60.0, 300.0, 600.0, 1800.0, 3600.0, 7200.0];
/// A print plays through in about this long at its default speed, seconds.
const PLAY_THROUGH: f64 = 90.0;
/// How often a playing print tells the app where it is.
const TICK: Duration = Duration::from_millis(100);
/// The direction a print is first seen from: the front, a little to the right, from above.
const FRONT_RIGHT: [f64; 3] = [0.5, -1.0, 0.7];
/// The keys of a view that place the camera.
const CAMERA_KEYS: [&str; 6] = ["camera", "cam", "up", "target", "distance", "span"];
/// The keys of a view this crate writes.
const OWN_KEYS: [&str; 7] = [
    "time", "layer", "color", "speed", "playing", "hidden", "travel",
];

/// A plate read and laid out for drawing, shared by every stage that shows it.
pub struct Prepared {
    pub plan: Plan,
    pub summary: Summary,
    uploaded: Arc<Uploaded>,
    /// The bed: low x, low y, high x, high y, mm.
    pub bed: [f64; 4],
    /// What the stage draws in: the bed and the print.
    pub bounds: Aabb,
    /// What the camera frames by default: every bead of the print itself at once, so scrubbing
    /// never moves it; the bed runs on out of frame around a small print.
    pub printed: Aabb,
    /// The plate's default playback speed.
    pub speed: f64,
    /// How long reading and laying out took, ms.
    pub ms: f64,
}

impl Prepared {
    /// What the plate's lists take on the GPU, bytes.
    pub fn gpu_bytes(&self) -> u64 {
        self.uploaded.bytes
    }
}

/// How far a plate's reading has got.
#[derive(Clone)]
enum Progress {
    Reading(f64),
    Ready(Arc<Prepared>),
    Failed(String),
}

/// One plate of one file, read once however many stages on one GPU show it.
struct Load {
    /// The file, the plate, the file's time and length, and the GPU it is uploaded to.
    key: (PathBuf, u32, Option<SystemTime>, u64, usize),
    state: Mutex<(Progress, Vec<Weak<Shared>>)>,
}

/// Every plate being read or shown, so a second stage of the same plate shares the first's.
static LOADS: Mutex<Vec<Weak<Load>>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Load {
    /// The load of `path`'s plate `plate`, started on a worker thread if no stage holds it, with
    /// `shared` told what it says.
    fn join(path: &Path, plate: u32, gpu: Arc<Gpu>, shared: &Arc<Shared>) -> Arc<Load> {
        let meta = std::fs::metadata(path).ok();
        let key = (
            path.to_path_buf(),
            plate,
            meta.as_ref().and_then(|m| m.modified().ok()),
            meta.map_or(0, |m| m.len()),
            Arc::as_ptr(&gpu) as usize,
        );
        let mut loads = lock(&LOADS);
        loads.retain(|l| l.strong_count() > 0);
        if let Some(load) = loads
            .iter()
            .filter_map(Weak::upgrade)
            .find(|l| l.key == key)
        {
            drop(loads);
            let progress = {
                let mut state = lock(&load.state);
                state.1.push(Arc::downgrade(shared));
                state.0.clone()
            };
            shared.hear(&progress);
            return load;
        }
        let load = Arc::new(Load {
            key,
            state: Mutex::new((Progress::Reading(0.0), vec![Arc::downgrade(shared)])),
        });
        loads.push(Arc::downgrade(&load));
        drop(loads);
        let worker = load.clone();
        let spawned = std::thread::Builder::new()
            .name("bomcad print".into())
            .spawn(move || {
                let outcome = match worker.prepare(&gpu) {
                    Ok(prepared) => Progress::Ready(Arc::new(prepared)),
                    Err(e) => Progress::Failed(format!("{e:#}")),
                };
                worker.tell(outcome);
            });
        if spawned.is_err() {
            load.tell(Progress::Failed(
                "there was no thread to read the plate on".into(),
            ));
        }
        load
    }

    /// Records `progress` and tells every stage still showing the plate.
    fn tell(&self, progress: Progress) {
        let watchers: Vec<Arc<Shared>> = {
            let mut state = lock(&self.state);
            state.0 = progress.clone();
            state.1.retain(|w| w.strong_count() > 0);
            state.1.iter().filter_map(Weak::upgrade).collect()
        };
        for shared in watchers {
            shared.hear(&progress);
        }
    }

    fn prepare(&self, gpu: &Gpu) -> Result<Prepared> {
        let started = Instant::now();
        let (path, plate) = (&self.key.0, self.key.1);
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let file = PrintFile::open(path)
            .with_context(|| format!("{name} could not be opened as a sliced file"))?;
        let plates = file.plates().len() as u32;
        ensure!(
            plate >= 1 && plate <= plates,
            "{name} has {plates} plate{}; there is no plate {plate}",
            if plates == 1 { "" } else { "s" }
        );
        let mut told = 0.0;
        let mut toolpath = file
            .read_watched(plate, &mut |share| {
                if share - told >= 0.02 {
                    told = share;
                    self.tell(Progress::Reading(share * 0.8));
                }
            })
            .with_context(|| format!("plate {plate} of {name} could not be read"))?;
        self.tell(Progress::Reading(0.85));
        let mut plan = Plan::new(&toolpath);
        let fixed = fixed(&toolpath, &plan);
        let moves = std::mem::take(&mut toolpath.moves);
        let uploaded = Arc::new(Uploaded::new(gpu, moves, &mut plan, &fixed));
        let bed = [
            fixed.bed[0] as f64,
            fixed.bed[1] as f64,
            fixed.bed[2] as f64,
            fixed.bed[3] as f64,
        ];
        let mut bounds = Aabb {
            min: [bed[0], bed[1], 0.0],
            max: [bed[2], bed[3], 0.0],
        };
        if plan.low[0] <= plan.high[0] {
            bounds.union(&Aabb {
                min: plan.low,
                max: plan.high,
            });
        }
        let printed = if plan.printed_low[0] <= plan.printed_high[0] {
            Aabb {
                min: plan.printed_low,
                max: plan.printed_high,
            }
        } else {
            Aabb::EMPTY
        };
        let end = plan.end();
        let speed = SPEEDS
            .iter()
            .copied()
            .find(|s| end / s <= PLAY_THROUGH)
            .unwrap_or(SPEEDS[SPEEDS.len() - 1]);
        Ok(Prepared {
            plan,
            summary: toolpath.summary,
            uploaded,
            bed,
            bounds,
            printed,
            speed,
            ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

/// The values the shaders hold for a whole plate.
fn fixed(tp: &Toolpath, plan: &Plan) -> Fixed {
    let bed = match &tp.summary.bed {
        Some(b) if b.max[0] > b.min[0] && b.max[1] > b.min[1] => {
            [b.min[0], b.min[1], b.max[0], b.max[1]]
        }
        _ if plan.low[0] <= plan.high[0] => {
            let pad = 10.0;
            [
                plan.low[0] - pad,
                plan.low[1] - pad,
                plan.high[0] + pad,
                plan.high[1] + pad,
            ]
        }
        _ => [0.0, 0.0, 100.0, 100.0],
    };
    let mut tools = [palette::linear(palette::NO_FILAMENT_COLOR); 16];
    for f in &tp.summary.filament {
        if let Some(c) = f.color.as_deref().and_then(palette::parse_hex) {
            tools[(f.tool & 15) as usize] = palette::linear(c);
        }
    }
    let f = |v: [f64; 3]| v.map(|x| x as f32);
    Fixed {
        origin: f(tp.origin),
        start: f(tp.start),
        bed: bed.map(|x| x as f32),
        heights: [plan.low[2].min(plan.high[2]) as f32, plan.high[2] as f32],
        speeds: plan.speeds,
        tools,
    }
}

/// What the person has set: the moment, playback, the colouring and the hidden groups.
#[derive(Clone, Debug, PartialEq)]
struct Clock {
    moment: Moment,
    /// While playing: the seconds playback started from, and when.
    playing: Option<(f64, Instant)>,
    /// Seconds of printing per second; `None` for the plate's default.
    speed: Option<f64>,
    coloring: Coloring,
    hidden: u32,
    /// Draw every bead, buried or not.
    everything: bool,
}

impl Clock {
    fn new() -> Clock {
        Clock {
            moment: Moment::End,
            playing: None,
            speed: None,
            coloring: Coloring::Type,
            hidden: Group::Travel.bit(),
            everything: false,
        }
    }

    fn speed(&self, prepared: Option<&Prepared>) -> f64 {
        self.speed
            .or(prepared.map(|p| p.speed))
            .unwrap_or(SPEEDS[2])
    }

    /// The moment shown now: while playing, where playback has got to.
    fn now(&self, prepared: Option<&Prepared>) -> Moment {
        match (self.playing, prepared) {
            (Some((from, since)), Some(p)) => Moment::Seconds(
                (from + since.elapsed().as_secs_f64() * self.speed(Some(p))).min(p.plan.end()),
            ),
            _ => self.moment,
        }
    }
}

/// What a print stage and its layer share.
struct Shared {
    viewport: Weak<Viewport>,
    clock: Mutex<Clock>,
    /// The plate once it is ready, and whether this stage was let go.
    ready: Mutex<(Option<Arc<Prepared>>, bool)>,
    /// A thread is telling the app where playback is.
    ticking: Mutex<bool>,
    /// How far the plate's reading has got, 0 to 1.
    read: Mutex<f64>,
}

impl Shared {
    fn prepared(&self) -> Option<Arc<Prepared>> {
        lock(&self.ready).0.clone()
    }

    fn hear(self: &Arc<Self>, progress: &Progress) {
        let Some(viewport) = self.viewport.upgrade() else {
            return;
        };
        let mut ready = lock(&self.ready);
        if ready.1 || ready.0.is_some() {
            return;
        }
        match progress {
            Progress::Reading(share) => {
                *lock(&self.read) = *share;
                viewport.tell(json!({"event": "print.loading", "fraction": round3(*share)}));
            }
            Progress::Failed(message) => viewport.show_failed("unreadable", message),
            Progress::Ready(prepared) => {
                ready.0 = Some(prepared.clone());
                let me = self.clone();
                let uploaded = prepared.uploaded.clone();
                let plate = prepared.clone();
                let look = move || {
                    let clock = lock(&me.clock);
                    let moment = clock.now(Some(&plate));
                    let look = Look {
                        drawn: plate.plan.drawn(moment, clock.everything),
                        coloring: clock.coloring,
                        hidden: clock.hidden,
                    };
                    (look, clock.playing.is_some())
                };
                viewport.set_bounds(prepared.printed, prepared.bounds);
                viewport.set_layers(vec![Arc::new(PrintLayer {
                    uploaded,
                    look: Box::new(look),
                })]);
                drop(ready);
                let playing = {
                    let mut clock = lock(&self.clock);
                    if let Some((from, _)) = clock.playing {
                        clock.playing = Some((from, Instant::now()));
                    }
                    clock.playing.is_some()
                };
                viewport.tell(json!({
                    "event": "view.loaded",
                    "layers": prepared.plan.layers(),
                    "seconds": prepared.plan.end(),
                    "moves": prepared.summary.moves,
                    "bytes": prepared.uploaded.bytes,
                    "ms": prepared.ms.round(),
                }));
                if playing {
                    self.tick();
                }
            }
        }
    }

    /// Starts telling the app where playback is, until it stops.
    fn tick(self: &Arc<Self>) {
        {
            let mut ticking = lock(&self.ticking);
            if *ticking {
                return;
            }
            *ticking = true;
        }
        let me = self.clone();
        let spawned = std::thread::Builder::new()
            .name("bomcad print playback".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(TICK);
                    let Some(viewport) = me.viewport.upgrade() else {
                        break;
                    };
                    let Some(prepared) = me.prepared() else { break };
                    let let_go = lock(&me.ready).1;
                    let mut clock = lock(&me.clock);
                    if let_go || clock.playing.is_none() {
                        break;
                    }
                    let moment = clock.now(Some(&prepared));
                    let seconds = prepared.plan.seconds_at(moment);
                    let finished = seconds >= prepared.plan.end();
                    if finished {
                        clock.playing = None;
                        clock.moment = Moment::End;
                    }
                    drop(clock);
                    viewport.tell(json!({
                    "event": "print.time",
                    "time": round3(seconds),
                    "layer": prepared.plan.layer_at(if finished { Moment::End } else { moment }),
                    "playing": !finished,
                }));
                    if finished {
                        viewport.redraw();
                        break;
                    }
                }
                *lock(&me.ticking) = false;
            });
        if spawned.is_err() {
            *lock(&self.ticking) = false;
        }
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// A print on one stage: what the app's commands reach first.
pub struct PrintStage {
    shared: Arc<Shared>,
    service: Service,
    print: bomcad_service::PrintFile,
    /// The view as resolved, without the camera; the person's changes are in the clock.
    view: Mutex<Value>,
    _load: Arc<Load>,
}

impl Drop for PrintStage {
    fn drop(&mut self) {
        lock(&self.shared.ready).1 = true;
    }
}

/// Puts `spec`'s print on `viewport` and returns what plays it.
pub fn open(
    viewport: &Arc<Viewport>,
    service: &Service,
    spec: &StageSpec,
    keep_camera: bool,
) -> Result<Arc<dyn Companion>> {
    Ok(open_stage(viewport, service, spec, keep_camera)?)
}

/// `open`, as the print stage itself.
pub fn open_stage(
    viewport: &Arc<Viewport>,
    service: &Service,
    spec: &StageSpec,
    keep_camera: bool,
) -> Result<Arc<PrintStage>> {
    let print = spec
        .print
        .clone()
        .with_context(|| format!("{} has no sliced file", spec.title))?;
    let gpu = viewport.gpu()?;
    let mut clock = Clock::new();
    apply(&mut clock, &spec.view)?;
    let mut view = spec.view.clone();
    let placed = CAMERA_KEYS
        .iter()
        .any(|k| view.get(*k).is_some_and(|v| !v.is_null()));
    if !placed && !keep_camera {
        view["cam"] = json!(FRONT_RIGHT);
    }
    viewport.set_layers(Vec::new());
    viewport.show_layers(&view, keep_camera)?;
    let shared = Arc::new(Shared {
        viewport: Arc::downgrade(viewport),
        clock: Mutex::new(clock),
        ready: Mutex::new((None, false)),
        ticking: Mutex::new(false),
        read: Mutex::new(0.0),
    });
    let load = Load::join(&print.path, print.plate, gpu, &shared);
    Ok(Arc::new(PrintStage {
        shared,
        service: service.clone(),
        print,
        view: Mutex::new(without(&spec.view, &CAMERA_KEYS)),
        _load: load,
    }))
}

/// `view` without `keys`.
fn without(view: &Value, keys: &[&str]) -> Value {
    let mut v = view.clone();
    if let Some(o) = v.as_object_mut() {
        o.retain(|k, _| !keys.contains(&k.as_str()));
    }
    v
}

/// A number, or the plain decimal text of one.
fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn on(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        other => number(other).is_some_and(|n| n != 0.0),
    }
}

fn groups_of(v: &Value) -> Result<u32> {
    let names: Vec<&str> = match v {
        Value::String(s) => s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect(),
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        Value::Null => Vec::new(),
        other => bail!("groups are named in text or a list, not {other}"),
    };
    let mut bits = 0;
    for name in names {
        let group = Group::parse(name).with_context(|| {
            format!("no group {name:?} (part, support, interface, bridge, skirt, tower, travel)")
        })?;
        bits |= group.bit();
    }
    Ok(bits)
}

/// Takes a view's print options into the clock.
fn apply(clock: &mut Clock, view: &Value) -> Result<()> {
    let (time, layer) = (
        view.get("time").and_then(number),
        view.get("layer").and_then(number),
    );
    clock.moment = match (time, layer) {
        (Some(t), _) => {
            ensure!(t >= 0.0, "time is 0 or more seconds");
            Moment::Seconds(t)
        }
        (None, Some(n)) => {
            ensure!(n >= 1.0, "layer counts from 1");
            Moment::Layer(n as u32)
        }
        _ => Moment::End,
    };
    if let Some(c) = view.get("color").and_then(Value::as_str) {
        clock.coloring = Coloring::parse(c)
            .with_context(|| format!("color is type, height, speed or filament, not {c:?}"))?;
    }
    clock.speed = match view.get("speed").and_then(number) {
        Some(s) if s > 0.0 => Some(s),
        Some(_) => bail!("speed is above 0 seconds per second"),
        None => None,
    };
    let travel = view.get("travel").is_some_and(on);
    let hidden = groups_of(view.get("hidden").unwrap_or(&Value::Null))? & !Group::Travel.bit();
    clock.hidden = hidden | if travel { 0 } else { Group::Travel.bit() };
    let seconds = match clock.moment {
        Moment::Seconds(t) => t,
        _ => 0.0,
    };
    clock.playing = view
        .get("playing")
        .is_some_and(on)
        .then(|| (seconds, Instant::now()));
    Ok(())
}

impl PrintStage {
    fn viewport(&self) -> Result<Arc<Viewport>> {
        self.shared.viewport.upgrade().context("the stage is gone")
    }

    /// The plate, once it is ready.
    pub fn prepared(&self) -> Option<Arc<Prepared>> {
        self.shared.prepared()
    }

    /// Draws every bead, buried or not: the full drawing the stage's own is checked against.
    pub fn draw_everything(&self, everything: bool) {
        lock(&self.shared.clock).everything = everything;
        self.redraw();
    }

    fn redraw(&self) {
        if let Some(v) = self.shared.viewport.upgrade() {
            v.redraw();
        }
    }

    /// Changes the clock, starting or stopping the playback thread as it says.
    fn change(
        &self,
        edit: impl FnOnce(&mut Clock, Option<&Prepared>) -> Result<()>,
    ) -> Result<Value> {
        let prepared = self.prepared();
        let playing = {
            let mut clock = lock(&self.shared.clock);
            edit(&mut clock, prepared.as_deref())?;
            clock.playing.is_some()
        };
        if playing && prepared.is_some() {
            self.shared.tick();
        }
        self.redraw();
        Ok(Value::Object(self.state()))
    }

    /// What the app shows beside the stage: the summary, the legend, the ramps and the speeds.
    fn summary(&self) -> Result<Value> {
        let p = self.prepared().context("the plate is still being read")?;
        let mut legend = Vec::new();
        for group in Group::ALL {
            if p.plan.groups & group.bit() == 0 {
                continue;
            }
            let (mut seconds, mut grams) = (0.0, 0.0);
            for f in p
                .summary
                .features
                .iter()
                .filter(|f| Group::of(f.feature) == group)
            {
                seconds += f.seconds;
                grams += f.grams;
            }
            legend.push(json!({"group": group.key(), "title": group.title(), "color": palette::hex(group.color()), "seconds": round3(seconds), "grams": round3(grams)}));
        }
        let extents = || p.summary.build_volume.as_ref().map(|b| (b.min, b.max));
        let slice = self.service.slice_verdict(&self.print.path, self.print.plate, extents).unwrap_or_else(|| {
            json!({ "state": "unknown", "said": "could not tell: this plate is no part's print, so there is no model to compare", "next": null })
        });
        let stale = match slice["state"].as_str() {
            Some("stale") => json!(true),
            Some("current") => json!(false),
            _ => Value::Null,
        };
        let ramp = |stops: &[[u8; 3]; 4], low: f64, high: f64| json!({"colors": stops.iter().map(|c| palette::hex(*c)).collect::<Vec<_>>(), "low": round3(low), "high": round3(high)});
        let filaments: Vec<Value> = p
            .summary
            .filament
            .iter()
            .map(|f| {
                let color = f.color.as_deref().and_then(palette::parse_hex).unwrap_or(palette::NO_FILAMENT_COLOR);
                json!({"tool": f.tool, "material": f.material, "grams": round3(f.grams), "metres": round3(f.metres), "color": palette::hex(color)})
            })
            .collect();
        Ok(json!({
            "file": self.print.path,
            "plate": self.print.plate,
            "summary": p.summary,
            "stale": stale,
            "slice": slice,
            "seconds": round3(p.plan.end()),
            "layers": p.plan.layers(),
            "legend": legend,
            "ramps": {
                "height": ramp(&palette::HEIGHT_RAMP, p.plan.low[2].min(p.plan.high[2]), p.plan.high[2]),
                "speed": ramp(&palette::SPEED_RAMP, p.plan.speeds[0] as f64, p.plan.speeds[1] as f64),
            },
            "filaments": filaments,
            "speed": p.speed,
            "speeds": SPEEDS,
            "layer_starts": (1..=p.plan.layers()).map(|n| round3(p.plan.seconds_at(Moment::Layer(n - 1)))).collect::<Vec<_>>(),
        }))
    }
}

impl Companion for PrintStage {
    fn retarget(&self, spec: &StageSpec) -> bool {
        if spec.print.as_ref() != Some(&self.print) {
            return false;
        }
        let mut clock = lock(&self.shared.clock).clone();
        if apply(&mut clock, &spec.view).is_err() {
            return false;
        }
        let placed = CAMERA_KEYS
            .iter()
            .any(|k| spec.view.get(*k).is_some_and(|v| !v.is_null()));
        if placed && let Ok(viewport) = self.viewport() {
            let _ = viewport.show_layers(&spec.view, true);
            if let Some(p) = self.prepared() {
                viewport.set_bounds(p.printed, p.bounds);
            }
        }
        *lock(&self.view) = without(&spec.view, &CAMERA_KEYS);
        let everything = lock(&self.shared.clock).everything;
        let _ = self.change(|c, _| {
            *c = Clock {
                everything,
                ..clock
            };
            Ok(())
        });
        true
    }

    fn command(&self, command: &Value) -> Option<Result<Value>> {
        let what = command["do"].as_str()?;
        let end_of = |p: Option<&Prepared>| p.map_or(f64::INFINITY, |p| p.plan.end());
        Some(match what {
            "play" => self.change(|c, p| {
                if let Some(s) = command.get("speed").and_then(number) {
                    ensure!(s > 0.0, "speed is above 0 seconds per second");
                    c.speed = Some(s);
                }
                if c.playing.is_none() {
                    let seconds = p.map_or(0.0, |p| p.plan.seconds_at(c.moment));
                    let from = if c.moment == Moment::End || seconds >= end_of(p) {
                        0.0
                    } else {
                        seconds
                    };
                    c.playing = Some((from, Instant::now()));
                }
                Ok(())
            }),
            "pause" => self.change(|c, p| {
                if c.playing.is_some() {
                    c.moment = c.now(p);
                    c.playing = None;
                }
                Ok(())
            }),
            "seek" => self.change(|c, p| {
                let moment = match (
                    command.get("time").and_then(number),
                    command.get("layer").and_then(number),
                ) {
                    (Some(t), _) => {
                        ensure!(t >= 0.0, "time is 0 or more seconds");
                        if t >= end_of(p) {
                            Moment::End
                        } else {
                            Moment::Seconds(t)
                        }
                    }
                    (None, Some(n)) => {
                        ensure!(n >= 1.0, "layer counts from 1");
                        Moment::Layer(n as u32)
                    }
                    _ if command.get("end").is_some_and(on) => Moment::End,
                    _ => bail!("seek takes a \"time\" in seconds, a \"layer\", or \"end\": true"),
                };
                c.moment = moment;
                if c.playing.is_some() {
                    let from = p.map_or(0.0, |p| p.plan.seconds_at(moment));
                    c.playing = (from < end_of(p)).then(|| (from, Instant::now()));
                }
                Ok(())
            }),
            "step" => self.change(|c, p| {
                let p = p.context("the plate is still being read")?;
                let by = command.get("layers").and_then(number).unwrap_or(1.0) as i64;
                let now = c.now(Some(p));
                let layer = p.plan.layer_at(now) as i64;
                let whole = !matches!(now, Moment::Seconds(_));
                let to = if by > 0 && !whole {
                    layer + by - 1
                } else {
                    layer + by
                };
                c.moment = Moment::Layer(to.clamp(1, p.plan.layers().max(1) as i64) as u32);
                c.playing = None;
                Ok(())
            }),
            "color" => self.change(|c, _| {
                let by = command
                    .get("by")
                    .and_then(Value::as_str)
                    .context("color takes \"by\": type, height, speed or filament")?;
                c.coloring = Coloring::parse(by).with_context(|| {
                    format!("color is type, height, speed or filament, not {by:?}")
                })?;
                Ok(())
            }),
            "hide" | "show" => self.change(|c, _| {
                let groups = groups_of(
                    command
                        .get("groups")
                        .or(command.get("group"))
                        .unwrap_or(&Value::Null),
                )?;
                ensure!(groups != 0, "{what} takes \"group\" or \"groups\"");
                c.hidden = if what == "hide" {
                    c.hidden | groups
                } else {
                    c.hidden & !groups
                };
                Ok(())
            }),
            "travel" => self.change(|c, _| {
                let shown = command.get("on").is_some_and(on);
                c.hidden = if shown {
                    c.hidden & !Group::Travel.bit()
                } else {
                    c.hidden | Group::Travel.bit()
                };
                Ok(())
            }),
            "speed" => self.change(|c, p| {
                let s = command
                    .get("speed")
                    .and_then(number)
                    .context("speed takes \"speed\" in seconds of printing per second")?;
                ensure!(s > 0.0, "speed is above 0 seconds per second");
                if c.playing.is_some() {
                    let at = p.map_or(0.0, |p| p.plan.seconds_at(c.now(Some(p))));
                    c.playing = Some((at, Instant::now()));
                }
                c.speed = Some(s);
                Ok(())
            }),
            "summary" => self.summary(),
            "progress" => Ok(match self.prepared() {
                Some(_) => json!({"fraction": 1, "ready": true}),
                None => json!({"fraction": round3(*lock(&self.shared.read)), "ready": false}),
            }),
            _ => return None,
        })
    }

    fn state(&self) -> Map<String, Value> {
        let mut out = match without(&lock(&self.view), &OWN_KEYS) {
            Value::Object(o) => o,
            _ => Map::new(),
        };
        let prepared = self.prepared();
        let clock = lock(&self.shared.clock).clone();
        match clock.now(prepared.as_deref()) {
            Moment::Seconds(t) if prepared.as_ref().is_none_or(|p| t < p.plan.end()) => {
                out.insert("time".into(), json!(round3(t)));
            }
            Moment::Layer(n) => {
                out.insert("layer".into(), json!(n));
            }
            _ => {}
        }
        out.insert("color".into(), json!(clock.coloring.key()));
        if let Some(s) = clock
            .speed
            .filter(|&s| prepared.as_ref().is_none_or(|p| s != p.speed))
        {
            out.insert("speed".into(), json!(format_speed(s)));
        }
        if clock.playing.is_some() {
            out.insert("playing".into(), json!("1"));
        }
        let hidden: Vec<&str> = Group::ALL
            .iter()
            .filter(|g| **g != Group::Travel && clock.hidden & g.bit() != 0)
            .map(|g| g.key())
            .collect();
        if !hidden.is_empty() {
            out.insert("hidden".into(), json!(hidden.join(",")));
        }
        if clock.hidden & Group::Travel.bit() == 0 {
            out.insert("travel".into(), json!("1"));
        }
        out
    }
}

/// A speed as a link writes it: a plain decimal.
fn format_speed(s: f64) -> String {
    let r = round3(s);
    if r.fract() == 0.0 {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}
