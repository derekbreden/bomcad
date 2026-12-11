//! A fit on a stage: the two parts in their colours with everything else faint, the clearance
//! map over the surfaces where they meet, seated and apart, a section through the tightest point,
//! and the readout the app shows beside it.
//!
//! [`open`] returns at once. The parts appear as the model loads; the measurement runs on a
//! thread of its own and the clearance colours follow. Commands and `fit.report` are in
//! [`Fit::command`]; the View keys it reads and writes are `pose`, `map` and `section`.

mod layer;
mod readout;

use anyhow::{Context, Result, anyhow, bail};
use bomcad_fit::{FitReport, Options};
use bomcad_render::job::Section;
use bomcad_render::scene::Aabb;
use bomcad_render::viewport::{Show, Viewport};
use bomcad_service::{Companion, FitInputs, FitSides, SceneFile, Service, StageSpec, meant_of};
use glam::DVec3;
use layer::{FitLayer, Patch, Picture, Slide};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime};

/// The colours of a fit (`app/DESIGN.md`, "Colour and type"), as `0xRRGGBB` in sRGB.
pub mod colors {
    /// Side `a`, the part that moves.
    pub const A: u32 = 0x4c9aff;
    /// Side `b`, what it sits in or against.
    pub const B: u32 = 0xf25fae;
    /// Clearance: cutting in, tighter than meant, as meant, looser than meant.
    pub const CUTS: u32 = 0xe5484d;
    pub const TIGHT: u32 = 0xf5a524;
    pub const MEANT: u32 = 0x30a46c;
    pub const LOOSE: u32 = 0x8da4ef;
}

/// The keys of a View that place the camera.
const CAMERA_KEYS: [&str; 6] = ["camera", "cam", "up", "target", "distance", "span"];
/// How often the model file is looked at for a change.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// The tag at the tightest point, in points high.
const TAG_PT: f64 = 20.0;
/// The meeting region is framed at least this share of both parts' size across.
const LEAST_FRAME_SHARE: f64 = 0.6;
/// The clearance map reaches this share of the band the meeting region was gathered in.
const MAP_SHARE: f64 = 0.8;
/// Apart draws the meeting surfaces at least this share of their width apart.
const APART_SHARE: f64 = 0.5;
/// What the tightest point is framed with, at least, in mm.
const TIGHTEST_FRAME_MM: f64 = 8.0;

/// Seated as modelled, or side `a` drawn apart along the pull.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pose {
    Seated,
    Apart,
}

impl Pose {
    fn parse(text: &str) -> Result<Pose> {
        match text {
            "seated" => Ok(Pose::Seated),
            "apart" => Ok(Pose::Apart),
            other => bail!("a pose is seated or apart, not {other:?}"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Pose::Seated => "seated",
            Pose::Apart => "apart",
        }
    }
}

/// Where the stage is cut.
#[derive(Clone, Debug, PartialEq)]
enum Cut {
    Off,
    /// The report's first or second section plane, through the tightest point.
    First,
    Second,
    /// A plane a link named that is neither of the report's.
    Plane(Section),
}

/// How far the measurement has got.
#[derive(Clone, Debug, PartialEq)]
enum Status {
    /// Under way: what it is doing, in plain words.
    Measuring(&'static str),
    /// Could not be measured: the engine's reason.
    Failed(String),
    Measured,
}

/// A measurement and what the stage draws from it.
struct Measured {
    report: FitReport,
    /// Every solid's name, by file index.
    names: Vec<String>,
    a_box: Aabb,
    b_box: Aabb,
    /// The meeting patches' boxes, on `a` (seated) and on `b`.
    region_a: Aabb,
    region_b: Aabb,
    /// How long the measurement took, from the first read of the model, in ms.
    ms: f64,
}

impl Measured {
    fn new(report: FitReport, inputs: &FitInputs, ms: f64) -> Measured {
        let names: Vec<String> = inputs.prepared.scene().solids.iter().map(|s| s.name.clone()).collect();
        let boxed = |solids: &[usize]| {
            let mut b = Aabb::EMPTY;
            for &i in solids {
                if let Some([lo, hi]) = inputs.prepared.bounds(i) {
                    b.add_point(lo);
                    b.add_point(hi);
                }
            }
            b
        };
        let region = |positions: &[[f32; 3]]| {
            let mut b = Aabb::EMPTY;
            for p in positions {
                b.add_point(p.map(f64::from));
            }
            b
        };
        Measured {
            a_box: boxed(&inputs.a),
            b_box: boxed(&inputs.b),
            region_a: region(&report.meeting_a.positions),
            region_b: region(&report.meeting_b.positions),
            report,
            names,
            ms,
        }
    }

    /// Where side `a` is drawn apart, when it can be.
    /// Where side `a` is drawn apart, when it can be: along the pull by the clear distance and
    /// the report's margin, or by half the meeting region's width across the pull (its box's
    /// diagonal, less its part along the pull) when that is more, so the two meeting surfaces
    /// can be seen past each other.
    fn apart(&self) -> Option<[f64; 3]> {
        let pull = DVec3::from(self.report.pull.direction?);
        let report = DVec3::from(self.report.poses.apart.as_ref()?.translation).length();
        let clear = self.report.pull.clear_mm.unwrap_or(0.0);
        let mut region = self.region_a;
        region.union(&self.region_b);
        let size = DVec3::from(region.size());
        let across = if region.is_empty() { 0.0 } else { (size - pull * size.dot(pull)).length() };
        let margin = (report - clear).max(across * APART_SHARE);
        Some((pull * (clear + margin)).to_array())
    }

    fn section(&self, cut: &Cut) -> Option<Section> {
        let plane = |i: usize| self.report.sections.get(i).map(|s| Section { at: s.point, normal: s.normal });
        match cut {
            Cut::Off => None,
            Cut::First => plane(0),
            Cut::Second => plane(1),
            Cut::Plane(s) => Some(s.clone()),
        }
    }

    /// The report's own plane that `section` is, if it is one.
    fn which(&self, section: &Section) -> Cut {
        let same = |s: &bomcad_fit::Section| {
            let n = DVec3::from(s.normal).normalize_or_zero();
            let m = DVec3::from(section.normal).normalize_or_zero();
            n.dot(m) > 0.9999 && (n.dot(DVec3::from(section.at)) - s.offset_mm).abs() < 1e-3
        };
        match self.report.sections.iter().position(same) {
            Some(0) => Cut::First,
            Some(1) => Cut::Second,
            _ => Cut::Plane(section.clone()),
        }
    }
}

/// What the companion knows, behind one lock.
struct State {
    pose: Pose,
    map: bool,
    cut: Cut,
    status: Status,
    measured: Option<Arc<Measured>>,
    /// Counts measurements started; a result from an older one is dropped.
    run: u64,
    /// The model file as it was when the last measurement started.
    stamp: Option<(u64, SystemTime)>,
    /// The View placed the camera, or the person kept theirs: the measurement does not frame.
    camera_given: bool,
}

/// One fit on one stage.
pub struct Fit {
    viewport: Arc<Viewport>,
    service: Service,
    scene: SceneFile,
    sides: FitSides,
    /// The View as shown, without the keys this companion keeps itself.
    view: Mutex<Value>,
    layer: Arc<FitLayer>,
    state: Mutex<State>,
    me: Weak<Fit>,
}

/// The file's size and time, to tell when it changes.
fn stamp_of(path: &std::path::Path) -> Option<(u64, SystemTime)> {
    let meta = path.metadata().ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// `pose`, `map` and `section` from a View.
fn options_of(view: &Value) -> Result<(Pose, bool, Option<Section>)> {
    let pose = match view.get("pose") {
        Some(Value::String(p)) => Pose::parse(p)?,
        None | Some(Value::Null) => Pose::Seated,
        Some(other) => bail!("a pose is seated or apart, not {other}"),
    };
    let map = match view.get("map") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !matches!(s.as_str(), "0" | "false"),
        Some(other) => bail!("map is 1 or 0, not {other}"),
    };
    let section = match view.get("section") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.parse::<Section>()?),
        Some(other) => Some(serde_json::from_value::<Section>(other.clone()).context("the View's section")?),
    };
    Ok((pose, map, section))
}

/// The View with the keys the companion keeps taken out.
fn stripped(view: &Value) -> Value {
    let mut view = view.clone();
    if let Some(o) = view.as_object_mut() {
        for key in ["pose", "map", "section"] {
            o.remove(key);
        }
    }
    view
}

/// Puts `spec`'s fit on `viewport` and returns what poses and colours it. Returns at once.
pub fn open(viewport: &Arc<Viewport>, service: &Service, spec: &StageSpec, keep_camera: bool) -> Result<Arc<dyn Companion>> {
    Ok(Fit::open(viewport, service, spec, keep_camera)?)
}

impl Fit {
    /// [`open`], keeping the companion's own type.
    pub fn open(viewport: &Arc<Viewport>, service: &Service, spec: &StageSpec, keep_camera: bool) -> Result<Arc<Fit>> {
        let (Some(scene), Some(sides)) = (spec.scene.clone(), spec.fit.clone()) else {
            bail!("{} names no two parts to fit", spec.title)
        };
        let (pose, map, section) = options_of(&spec.view)?;
        let camera_given = keep_camera || CAMERA_KEYS.iter().any(|k| spec.view.get(*k).is_some_and(|v| !v.is_null()));
        let picture = Picture {
            map,
            section: section.clone(),
            slide: Slide::still([0.0; 3]),
            patches: None,
            stops: readout::stops(meant_of(&sides).range()),
            limit: 0.0,
            mark: None,
            scale: viewport.scale() as f32,
            generation: 0,
        };
        let layer = Arc::new(FitLayer::new(sides.a.clone(), sides.b.clone(), picture));
        let fit = Arc::new_cyclic(|me| Fit {
            viewport: viewport.clone(),
            service: service.clone(),
            scene,
            sides,
            view: Mutex::new(stripped(&spec.view)),
            layer: layer.clone(),
            state: Mutex::new(State {
                pose,
                map,
                cut: section.map_or(Cut::Off, Cut::Plane),
                status: Status::Measuring("Reading the model"),
                measured: None,
                run: 0,
                stamp: None,
                camera_given,
            }),
            me: me.clone(),
        });
        viewport.set_layers(vec![layer]);
        fit.show(keep_camera);
        fit.measure();
        fit.watch();
        Ok(fit)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shows the model on the stage with the View's camera and roles.
    fn show(&self, keep_camera: bool) {
        let view = self.view.lock().unwrap_or_else(|e| e.into_inner()).clone();
        self.viewport.show(Show {
            path: self.scene.path.clone(),
            options: bomcad_io::LoadOptions { units: self.scene.units, up: self.scene.up },
            view,
            solids: Vec::new(),
            keep_camera,
            label: self.scene.path.display().to_string(),
        });
    }

    /// Tells the stage's host that the readout changed.
    fn tell(&self) {
        self.viewport.tell(json!({ "event": "fit.changed" }));
        self.viewport.redraw();
    }

    /// Measures the fit on a thread of its own; the colours follow when it is done.
    fn measure(&self) {
        let run = {
            let mut st = self.lock();
            st.run += 1;
            st.status = Status::Measuring("Reading the model");
            st.stamp = stamp_of(&self.scene.path);
            st.run
        };
        self.tell();
        let (me, service, scene, sides) = (self.me.clone(), self.service.clone(), self.scene.clone(), self.sides.clone());
        let spawned = std::thread::Builder::new().name("bomcad fit".into()).spawn(move || {
            let started = std::time::Instant::now();
            let inputs = match service.fit_inputs(&scene, &sides) {
                Ok(inputs) => inputs,
                Err(failure) => {
                    if let Some(fit) = me.upgrade() {
                        fit.failed(run, failure.to_string());
                    }
                    return;
                }
            };
            match me.upgrade() {
                Some(fit) => fit.doing(run, "Measuring where the parts meet"),
                None => return,
            }
            let measured = bomcad_fit::measure(&inputs.prepared, &inputs.a, &inputs.b, &inputs.around, &meant_of(&sides), &Options::default())
                .map(|report| Measured::new(report, &inputs, started.elapsed().as_secs_f64() * 1000.0));
            drop(inputs);
            if let Some(fit) = me.upgrade() {
                match measured {
                    Ok(measured) => fit.arrived(run, measured),
                    Err(e) => fit.failed(run, format!("{e:#}")),
                }
            }
        });
        if let Err(e) = spawned {
            self.failed(run, format!("no thread to measure on: {e}"));
        }
    }

    fn doing(&self, run: u64, what: &'static str) {
        let mut st = self.lock();
        if st.run == run {
            st.status = Status::Measuring(what);
            drop(st);
            self.tell();
        }
    }

    fn failed(&self, run: u64, why: String) {
        let mut st = self.lock();
        if st.run == run {
            st.status = Status::Failed(why);
            st.measured = None;
            drop(st);
            self.sync(false);
            self.tell();
        }
    }

    /// A measurement is in: the colours, the mark, the section and the pose follow it.
    fn arrived(&self, run: u64, measured: Measured) {
        let frame = {
            let mut st = self.lock();
            if st.run != run {
                return;
            }
            if let Cut::Plane(s) = &st.cut {
                st.cut = measured.which(s);
            }
            let first = st.measured.is_none();
            st.status = Status::Measured;
            st.measured = Some(Arc::new(measured));
            first && !st.camera_given
        };
        let scale = self.viewport.scale() as f32;
        {
            let st = self.lock();
            let m = st.measured.as_ref().expect("set above");
            let mut picture = self.layer.picture();
            picture.patches = Some(Arc::new([
                Patch { positions: m.report.meeting_a.positions.clone(), clearance: m.report.meeting_a.clearance.clone(), indices: m.report.meeting_a.indices.clone() },
                Patch { positions: m.report.meeting_b.positions.clone(), clearance: m.report.meeting_b.clearance.clone(), indices: m.report.meeting_b.indices.clone() },
            ]));
            picture.stops = readout::stops(m.report.meant);
            picture.limit = (m.report.band_mm * MAP_SHARE) as f32;
            picture.scale = scale;
            picture.mark = m.report.least.as_ref().and_then(|least| {
                let tag = bomcad_render::tag(&readout::mm(least.mm), TAG_PT * f64::from(picture.scale)).ok()?;
                Some((least.on_b, Arc::new(tag)))
            });
            picture.generation += 1;
        }
        self.sync(false);
        if frame {
            self.frame_meeting();
        }
        self.tell();
    }

    /// Hands the layer the pose, map and section as they stand; `slide` moves side `a` there
    /// over the slide's time instead of at once.
    fn sync(&self, slide: bool) {
        let st = self.lock();
        let target = match (&st.measured, st.pose) {
            (Some(m), Pose::Apart) => m.apart().unwrap_or([0.0; 3]),
            _ => [0.0; 3],
        };
        let section = match &st.measured {
            Some(m) => m.section(&st.cut),
            None => match &st.cut {
                Cut::Plane(s) => Some(s.clone()),
                _ => None,
            },
        };
        let mut picture = self.layer.picture();
        picture.map = st.map;
        picture.section = section;
        if st.measured.is_none() {
            picture.patches = None;
            picture.mark = None;
        }
        let now = picture.slide.at();
        picture.slide = if slide { Slide { from: now, to: target, start: std::time::Instant::now() } } else { Slide::still(target) };
        drop(picture);
        drop(st);
        self.viewport.redraw();
    }

    /// Turns the camera to the meeting region, looking across the pull so the gap shows.
    fn frame_meeting(&self) {
        let Some(m) = self.lock().measured.clone() else { return };
        let mut region = m.region_a;
        region.union(&m.region_b);
        let mut parts = m.a_box;
        parts.union(&m.b_box);
        if region.is_empty() {
            region = parts;
        }
        let least = parts.max_dim() * LEAST_FRAME_SHARE;
        let grow = ((least - region.max_dim()) / 2.0).max(0.0);
        for k in 0..3 {
            region.min[k] -= grow;
            region.max[k] += grow;
        }
        let _ = self.viewport.frame_box(region, Some(across(&m.report)));
    }

    /// Moves the camera only if the meeting surfaces would leave the frame once `a` is at `by`.
    fn keep_in_frame(&self, m: &Measured, by: [f64; 3]) {
        let Some(camera) = self.viewport.camera() else { return };
        let mut seen = moved(&m.region_a, by);
        seen.union(&m.region_b);
        if seen.is_empty() {
            seen = moved(&m.a_box, by);
            seen.union(&m.b_box);
        }
        let inside = (0..8).all(|i| {
            let p = DVec3::from(std::array::from_fn(|k| if i >> k & 1 == 1 { seen.max[k] } else { seen.min[k] }));
            let (x, y, z) = camera.to_screen(p);
            (0.0..=camera.width as f64).contains(&x) && (0.0..=camera.height as f64).contains(&y) && (0.0..=1.0).contains(&z)
        });
        if !inside {
            let _ = self.viewport.frame_box(seen, None);
        }
    }

    fn set_pose(&self, pose: Pose) -> Result<()> {
        let measured = {
            let mut st = self.lock();
            if pose == Pose::Apart
                && let Some(m) = &st.measured
                && m.apart().is_none()
            {
                bail!("{}", readout::no_apart(&m.report));
            }
            st.pose = pose;
            st.measured.clone()
        };
        self.sync(true);
        if let Some(m) = measured {
            let by = if pose == Pose::Apart { m.apart().unwrap_or([0.0; 3]) } else { [0.0; 3] };
            self.keep_in_frame(&m, by);
        }
        Ok(())
    }

    fn set_cut(&self, which: &str) -> Result<()> {
        let mut st = self.lock();
        st.cut = match which {
            "off" => Cut::Off,
            "first" => Cut::First,
            "second" => {
                if let Some(m) = &st.measured
                    && m.report.sections.len() < 2
                {
                    bail!("this fit is the same all the way round: one section shows it");
                }
                Cut::Second
            }
            other => bail!("a section is off, first or second, not {other:?}"),
        };
        drop(st);
        self.sync(false);
        Ok(())
    }

    /// Frames the tightest point, or both parts as drawn.
    fn frame_on(&self, on: &str) -> Result<()> {
        let st = self.lock();
        let m = st.measured.clone().context("the fit is still being measured")?;
        let by = self.layer.picture().slide.to;
        drop(st);
        let subject = match on {
            "tightest" => {
                let least = m.report.least.as_ref().context("the parts do not meet, so there is no tightest point")?;
                let mut b = Aabb::EMPTY;
                b.add_point(least.on_b);
                b.add_point(std::array::from_fn(|k| least.on_a[k] + by[k]));
                let grow = ((TIGHTEST_FRAME_MM - b.max_dim()) / 2.0).max(0.0);
                for k in 0..3 {
                    b.min[k] -= grow;
                    b.max[k] += grow;
                }
                b
            }
            "parts" => {
                let mut b = moved(&m.a_box, by);
                b.union(&m.b_box);
                b
            }
            other => bail!("frame on tightest or parts, not {other:?}"),
        };
        self.viewport.frame_box(subject, None)
    }

    /// The model file changed since it was measured: show it again where it stands and measure.
    /// Says whether it had.
    fn refresh_if_changed(&self) -> bool {
        let now = stamp_of(&self.scene.path);
        let changed = {
            let st = self.lock();
            now.is_some() && st.stamp.is_some() && now != st.stamp
        };
        if changed {
            let state = self.viewport.view_state();
            *self.view.lock().unwrap_or_else(|e| e.into_inner()) = stripped(&state);
            self.show(true);
            self.measure();
        }
        changed
    }

    /// Looks at the model file once a second while the fit is shown.
    fn watch(&self) {
        let me = self.me.clone();
        let _ = std::thread::Builder::new().name("bomcad fit watch".into()).spawn(move || {
            loop {
                std::thread::sleep(WATCH_EVERY);
                let Some(fit) = me.upgrade() else { return };
                fit.refresh_if_changed();
            }
        });
    }

    /// The readout, as `fit.report` answers it.
    pub fn report(&self) -> Value {
        let st = self.lock();
        let picture = self.layer.picture();
        readout::report(&readout::Shown {
            status: &st.status,
            measured: st.measured.as_deref(),
            sides: &self.sides,
            pose: st.pose,
            map: st.map,
            cut: &st.cut,
            drawn: picture.slide.at(),
        })
    }
}

/// `b` moved by `by`.
fn moved(b: &Aabb, by: [f64; 3]) -> Aabb {
    if b.is_empty() {
        return *b;
    }
    Aabb { min: std::array::from_fn(|k| b.min[k] + by[k]), max: std::array::from_fn(|k| b.max[k] + by[k]) }
}

/// The direction to look from (toward the camera) and the up that show the gap: along the first
/// section's normal, so the camera sees the cut face on, lifted a little when that is level.
fn across(report: &FitReport) -> (DVec3, DVec3) {
    let pull = report.pull.direction.map(DVec3::from);
    let normal = report.sections.first().map(|s| DVec3::from(s.normal)).or_else(|| pull.map(|p| p.any_orthonormal_vector()));
    let Some(n) = normal.map(|n| n.normalize_or(DVec3::new(1.0, -1.0, 1.0).normalize())) else {
        return (DVec3::new(1.0, -1.0, 1.0).normalize(), DVec3::Z);
    };
    if n.z.abs() < 0.8 {
        ((n + DVec3::Z * 0.35).normalize(), DVec3::Z)
    } else {
        let up = pull.filter(|p| p.cross(n).length() > 0.1).unwrap_or(DVec3::Y);
        (n, up)
    }
}

impl Companion for Fit {
    fn retarget(&self, spec: &StageSpec) -> bool {
        if spec.scene.as_ref() != Some(&self.scene) || spec.fit.as_ref() != Some(&self.sides) {
            return false;
        }
        let Ok((pose, map, section)) = options_of(&spec.view) else { return false };
        {
            let mut st = self.lock();
            st.map = map;
            st.cut = match (section, &st.measured) {
                (None, _) => Cut::Off,
                (Some(s), Some(m)) => m.which(&s),
                (Some(s), None) => Cut::Plane(s),
            };
        }
        *self.view.lock().unwrap_or_else(|e| e.into_inner()) = stripped(&spec.view);
        if self.set_pose(pose).is_err() {
            self.lock().pose = Pose::Seated;
            self.sync(false);
        }
        if !self.refresh_if_changed() {
            self.show(true);
        }
        self.tell();
        true
    }

    fn command(&self, command: &Value) -> Option<Result<Value>> {
        let text = |key: &str| command.get(key).and_then(Value::as_str).ok_or_else(|| anyhow!("{} needs {key}", command["do"]));
        let done = |r: Result<()>| {
            self.tell();
            Some(r.map(|()| self.report()))
        };
        match command["do"].as_str()? {
            "fit.report" => Some(Ok(self.report())),
            "pose" => done(text("pose").and_then(Pose::parse).and_then(|p| self.set_pose(p))),
            "map" => {
                let on = command.get("on").and_then(Value::as_bool).unwrap_or(true);
                self.lock().map = on;
                self.sync(false);
                done(Ok(()))
            }
            "section" => done(text("section").and_then(|s| self.set_cut(s))),
            "frame" if command.get("on").is_some() => done(text("on").and_then(|on| self.frame_on(on))),
            _ => None,
        }
    }

    fn state(&self) -> Map<String, Value> {
        let st = self.lock();
        let mut out = Map::new();
        out.insert("pose".into(), json!(st.pose.name()));
        out.insert("map".into(), json!(st.map));
        let section = match &st.measured {
            Some(m) => m.section(&st.cut),
            None => match &st.cut {
                Cut::Plane(s) => Some(s.clone()),
                _ => None,
            },
        };
        if let Some(s) = section {
            out.insert("section".into(), json!(readout::plane(&s)));
        }
        out
    }
}

#[cfg(test)]
mod tests;
