//! Whether a sliced file is of its part's model as it is now, decided from what the files hold
//! rather than from their times, which a clone or an unzip sets anew.
//!
//! In order: the model a sliced `.3mf` carries, matched against the part's model by measures a
//! slicer's turning and arranging leave alone (volume, surface area, the sorted sizes of the
//! box), object by object; the toolpaths' height against the model's sizes (a mismatch proves the
//! slice stale, a match proves little); the files' times, only when they lie further apart than
//! a clone or an unzip leaves them. When none of these decides, the answer says so and why.
use bomcad_project::{Part, Project, Stamp, glob};
use bomcad_scene::Scene;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Each printable part once, direct prints first and then components in BOM order.
pub(crate) fn choices<'a>(project: &'a Project, root: &'a Part) -> Vec<&'a Part> {
    let mut parts = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![root];
    while let Some(part) = pending.pop() {
        if !seen.insert(&part.id) {
            continue;
        }
        if part.prints.first().is_some_and(|p| project.path(&p.file).is_file()) {
            parts.push(part);
        }
        pending.extend(part.bom.iter().rev().filter_map(|item| project.part(&item.part)));
    }
    parts
}

pub(crate) fn matches_solid(root: &Part, part: &Part, solid: &str) -> bool {
    root.bom.iter().any(|item| item.part == part.id && item.solids.iter().any(|pattern| glob(pattern, solid)))
        || part.models.iter().any(|model| {
            model.solids.iter().any(|pattern| glob(pattern, solid))
                || Path::new(&model.file).file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(solid))
        })
}

pub(crate) fn selected<'a>(project: &'a Project, root: &'a Part, view: &serde_json::Value) -> Result<&'a Part, crate::Failure> {
    let parts = choices(project, root);
    if let Some(id) = view["component"].as_str() {
        return parts.into_iter().find(|p| p.id == id).ok_or_else(|| crate::not_found(format!("{id} has no print in {}", root.name)));
    }
    if let Some(solid) = view["solid"].as_str() {
        if let Some(part) = parts.iter().find(|p| matches_solid(root, p, solid)) {
            return Ok(part);
        }
    }
    Ok(parts.first().copied().unwrap_or(root))
}

fn local_source(project: &Project, source: PathBuf) -> Option<PathBuf> {
    let file = source.canonicalize().ok()?;
    let ext = file.extension()?.to_str()?.to_lowercase();
    (file.is_file() && file.starts_with(project.root.canonicalize().ok()?)
        && matches!(ext.as_str(), "step" | "stp" | "stl" | "obj" | "3mf" | "amf")
        && !file.to_string_lossy().to_ascii_lowercase().ends_with(".gcode.3mf")).then_some(file)
}

/// Send the selected part's geometry or its complete slicer project to a slicer.
/// The triangle sidecar used by the viewer cannot be opened in the slicer.
pub(crate) fn sources(project: &Project, model: &bomcad_project::Model, print: Option<&bomcad_project::PrintRef>) -> (Option<PathBuf>, Option<PathBuf>) {
    let path = project.path(&model.file);
    let source = model.solids.is_empty().then(|| {
        local_source(project, path.with_extension("stl")).or_else(|| local_source(project, path.clone()))
    }).flatten();
    let job = print.and_then(|print| {
        let slice = print.more.get("slice").and_then(|v| v.as_str()).unwrap_or(&print.file);
        let name = Path::new(slice).file_name()?.to_str()?.strip_suffix(".gcode.3mf")?;
        local_source(project, path.with_file_name(format!("{name}.3mf")))
    });
    (source, job)
}

/// What the evidence says of a slice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Verdict {
    Current,
    Stale,
    Unknown,
}

/// A verdict and the sentence that gives its evidence.
pub(crate) struct Judged {
    pub verdict: Verdict,
    pub said: String,
    /// What to do about a stale slice: which model file to slice again, and where the slice goes.
    pub next: Option<String>,
}

impl Judged {
    fn new(verdict: Verdict, said: String) -> Judged {
        Judged { verdict, said, next: None }
    }

    pub fn unknown(said: &str) -> Judged {
        Judged::new(Verdict::Unknown, said.to_owned())
    }

    /// `stale` as `print.summary` gives it: true, false, or null when it could not tell.
    pub fn stale(&self) -> serde_json::Value {
        match self.verdict {
            Verdict::Current => serde_json::json!(false),
            Verdict::Stale => serde_json::json!(true),
            Verdict::Unknown => serde_json::Value::Null,
        }
    }

    pub fn state(&self) -> &'static str {
        match self.verdict {
            Verdict::Current => "current",
            Verdict::Stale => "stale",
            Verdict::Unknown => "unknown",
        }
    }
}

/// How far apart, in seconds, a clone or an unzip may leave the times of two files written
/// together, so that their order says nothing.
const SETTLED: f64 = 600.0;

/// The share two measures of one model may differ by after a slicer reads and writes it.
const SAME: f64 = 0.005;

/// What a slicer's turning and arranging leave alone.
#[derive(Clone, Copy, Debug, Default)]
struct Measures {
    volume: f64,
    area: f64,
    lo: [f64; 3],
    hi: [f64; 3],
}

impl Measures {
    fn add(&mut self, other: &Measures) {
        self.volume += other.volume;
        self.area += other.area;
        for i in 0..3 {
            self.lo[i] = self.lo[i].min(other.lo[i]);
            self.hi[i] = self.hi[i].max(other.hi[i]);
        }
    }

    /// The box's sizes, smallest first.
    fn sizes(&self) -> [f64; 3] {
        let mut s = [0, 1, 2].map(|i| self.hi[i] - self.lo[i]);
        s.sort_by(f64::total_cmp);
        s
    }

    fn same(&self, other: &Measures) -> bool {
        let near = |a: f64, b: f64, floor: f64| (a - b).abs() <= (SAME * a.abs().max(b.abs())).max(floor);
        let closed = self.volume.abs() > 1e-6 && other.volume.abs() > 1e-6;
        let sizes = self.sizes().iter().zip(other.sizes()).all(|(a, b)| near(*a, b, 0.05));
        (!closed || near(self.volume.abs(), other.volume.abs(), 0.01)) && near(self.area, other.area, 0.01) && (closed || sizes)
    }

    fn words(&self) -> String {
        let [a, b, c] = self.sizes();
        format!("{} mm³, {} mm², {} × {} × {} mm", n(self.volume.abs()), n(self.area), n(a), n(b), n(c))
    }
}

/// A number to three decimals at most, without trailing zeros.
fn n(v: f64) -> String {
    let text = format!("{v:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn measures(solid: &bomcad_scene::Solid) -> Measures {
    let mut m = Measures { lo: [f64::INFINITY; 3], hi: [f64::NEG_INFINITY; 3], ..Measures::default() };
    for t in 0..solid.triangle_count() {
        let [a, b, c] = solid.triangle(t).map(|p| p.map(f64::from));
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cross = [ab[1] * ac[2] - ab[2] * ac[1], ab[2] * ac[0] - ab[0] * ac[2], ab[0] * ac[1] - ab[1] * ac[0]];
        m.area += (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt() / 2.0;
        m.volume += (a[0] * (b[1] * c[2] - b[2] * c[1]) + a[1] * (b[2] * c[0] - b[0] * c[2]) + a[2] * (b[0] * c[1] - b[1] * c[0])) / 6.0;
        for p in [a, b, c] {
            for i in 0..3 {
                m.lo[i] = m.lo[i].min(p[i]);
                m.hi[i] = m.hi[i].max(p[i]);
            }
        }
    }
    m
}

/// The measures of the solids of `scene` that `globs` name (all of them when there are none).
fn of_solids(scene: &Scene, globs: &[String]) -> Option<Measures> {
    let mut whole: Option<Measures> = None;
    for solid in scene.solids.iter().filter(|s| globs.is_empty() || globs.iter().any(|g| glob(g, &s.name))) {
        let m = measures(solid);
        match &mut whole {
            None => whole = Some(m),
            Some(w) => w.add(&m),
        }
    }
    whole
}

/// Each object on a sliced file's plates: each solid, and each body of several solids whole.
fn objects(scene: &Scene) -> Vec<(String, Measures)> {
    let mut bodies: BTreeMap<String, (Measures, usize)> = BTreeMap::new();
    let mut out = Vec::new();
    for solid in &scene.solids {
        let m = measures(solid);
        out.push((solid.name.clone(), m));
        let body = solid.name.split('/').next().unwrap_or(&solid.name).to_owned();
        let entry = bodies.entry(body).or_insert((m, 0));
        if entry.1 > 0 {
            entry.0.add(&m);
        }
        entry.1 += 1;
    }
    out.extend(bodies.into_iter().filter(|(_, (_, count))| *count > 1).map(|(name, (m, _))| (name, m)));
    out
}

/// Whether `part`'s print is of its model as it is now. `extents` reads the box the print's
/// toolpaths span; it is called only when the file carries no model to compare.
pub(crate) fn judge(project: &Project, part: &Part, extents: impl FnOnce() -> Option<([f64; 3], [f64; 3])>) -> Judged {
    if part.prints.first().is_some_and(|p| p.file.ends_with(".json.gz")) {
        return Judged::unknown("Recorded preview only. Open the model in a slicer to prepare a print.");
    }
    let mut judged = evidence(project, part, extents);
    if let (Verdict::Stale, Some(print), Some(model)) = (judged.verdict, part.prints.first(), part.models.first()) {
        let again = if project.path(&print.file).is_file() { "again " } else { "" };
        judged.next = Some(format!("slice {} {again}and save the slice as {}", model.file, print.file));
    }
    judged
}

fn evidence(project: &Project, part: &Part, extents: impl FnOnce() -> Option<([f64; 3], [f64; 3])>) -> Judged {
    let (Some(print), Some(model)) = (part.prints.first(), part.models.first()) else {
        return Judged::new(Verdict::Unknown, "the part has no print or no model".into());
    };
    let sliced = project.path(&print.file);
    if !sliced.is_file() {
        return Judged::new(Verdict::Stale, format!("{} does not exist", print.file));
    }
    if !project.path(&model.read).is_file() {
        return Judged::new(Verdict::Unknown, format!("could not tell: {} does not exist", model.read));
    }
    let options = bomcad_io::LoadOptions { units: model.units, up: model.up };
    let scene = match bomcad_io::load(&project.path(&model.read), &options) {
        Ok(scene) => scene,
        Err(e) => return Judged::new(Verdict::Unknown, format!("could not tell: {} cannot be read ({})", model.read, first_line(&format!("{e:#}"), &project.root))),
    };
    let (Some(drawn), bodies) = (of_solids(&scene, &model.solids), bodies(&scene, &model.solids)) else {
        return Judged::new(Verdict::Unknown, format!("could not tell: {} holds none of the part's solids", model.read));
    };
    let carried = if print.file.to_ascii_lowercase().ends_with(".3mf") { bomcad_io::load(&sliced, &bomcad_io::LoadOptions::default()).ok() } else { None };
    if let Some(carried) = carried.filter(|s| !s.solids.is_empty()) {
        let found = objects(&carried);
        let on_plate = |m: &Measures| found.iter().find(|(_, f)| f.same(m));
        if let Some((name, m)) = on_plate(&drawn) {
            let which = if found.len() > 1 { format!(" as {name}") } else { String::new() };
            return Judged::new(Verdict::Current, format!("matching geometry{which} · {}", m.words()));
        }
        let missing: Vec<&(String, Measures)> = bodies.iter().filter(|(_, m)| on_plate(m).is_none()).collect();
        if bodies.len() > 1 && missing.is_empty() {
            return Judged::new(Verdict::Current, format!("geometry matches all {} model objects", bodies.len()));
        }
        let nearest = |m: &Measures| {
            found.iter().min_by(|a, b| (a.1.volume.abs() - m.volume.abs()).abs().total_cmp(&(b.1.volume.abs() - m.volume.abs()).abs())).map(|(_, f)| f.words()).unwrap_or_default()
        };
        if missing.len() < bodies.len() {
            let names: Vec<&str> = missing.iter().map(|(n, _)| n.as_str()).collect();
            return Judged::new(
                Verdict::Unknown,
                format!(
                    "could not tell: the slice carries {} of the model's {} objects as they are now, but not {}, which changed since or was left off this plate",
                    bodies.len() - missing.len(),
                    bodies.len(),
                    names.join(", ")
                ),
            );
        }
        let said = match (found.len(), bodies.len()) {
            (1, 1) => format!("the slice carries a model of {}; the model is now {}", nearest(&drawn), drawn.words()),
            (_, 1) => format!("none of the {} objects the slice carries is the model as it is now ({}); the nearest holds {}", found.len(), drawn.words(), nearest(&drawn)),
            _ => format!("none of the model's {} objects is on the plate as it is now; the slice carries {} objects, none of them the model's", bodies.len(), found.len()),
        };
        return Judged::new(Verdict::Stale, said);
    }
    let extents = extents();
    if let Some((_, hi)) = extents {
        // Other objects on the plate may stand taller, so only a plate lower than the model's
        // thinnest side proves the slice is of another model.
        let [thin, _, _] = drawn.sizes();
        if hi[2] < thin - 1.0_f64.max(0.05 * thin) {
            return Judged::new(Verdict::Stale, format!("the toolpaths stand {} mm tall, lower than the model's thinnest side, {} mm", n(hi[2]), n(thin)));
        }
    }
    let times = (Stamp::of(&sliced), [&model.file, &model.read].iter().filter_map(|f| Stamp::of(&project.path(f))).map(|s| s.modified).reduce(f64::max));
    match times {
        (Some(s), Some(m)) if m - s.modified > SETTLED => {
            Judged::new(Verdict::Stale, format!("sliced {:.0} minutes before the model last changed, and the slice carries no model to compare", (m - s.modified) / 60.0))
        }
        (Some(s), Some(m)) if s.modified - m > SETTLED => {
            Judged::new(Verdict::Current, format!("sliced {:.0} minutes after the model last changed; the slice carries no model to compare", (s.modified - m) / 60.0))
        }
        _ => Judged::new(
            Verdict::Unknown,
            format!(
                "could not tell: the slice carries no model to compare, {}and the two files' times lie within {} minutes of each other, as a clone or an unzip leaves them",
                if extents.is_some() { "its toolpaths stand no lower than the model, " } else { "" },
                SETTLED as u64 / 60
            ),
        ),
    }
}

/// The first line of an error, with paths inside `root` written from it.
fn first_line(error: &str, root: &std::path::Path) -> String {
    let line = error.lines().next().unwrap_or_default();
    line.replace(&format!("{}/", root.display()), "")
}

/// The measures of each body of `scene` (its solids named `body` or `body/n`) that `globs` name.
fn bodies(scene: &Scene, globs: &[String]) -> Vec<(String, Measures)> {
    let mut out: BTreeMap<String, Measures> = BTreeMap::new();
    for solid in scene.solids.iter().filter(|s| globs.is_empty() || globs.iter().any(|g| glob(g, &s.name))) {
        let m = measures(solid);
        let body = solid.name.split('/').next().unwrap_or(&solid.name).to_owned();
        match out.get_mut(&body) {
            Some(whole) => whole.add(&m),
            None => {
                out.insert(body, m);
            }
        }
    }
    out.into_iter().collect()
}

impl crate::Service {
    /// What the open projects say of the sliced file at `path`, plate `plate`: `{ "state", "said",
    /// "next" }` as `print.summary`'s `slice`, judged for the part whose print it is, or `None`
    /// when no open project has a part printed from it. `extents` reads the box the toolpaths
    /// span.
    pub fn slice_verdict(&self, path: &std::path::Path, plate: u32, extents: impl FnOnce() -> Option<([f64; 3], [f64; 3])>) -> Option<serde_json::Value> {
        let projects: Vec<std::sync::Arc<Project>> = self.inner.projects.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|o| o.project.clone()).collect();
        for project in projects {
            let owner = project.parts.iter().find(|p| p.models.first().is_some() && p.prints.first().is_some_and(|r| project.path(&r.file) == path && r.plate == plate));
            if let Some(part) = owner {
                let judged = judge(&project, part, extents);
                return Some(serde_json::json!({ "state": judged.state(), "said": judged.said, "next": judged.next }));
            }
        }
        None
    }
}
