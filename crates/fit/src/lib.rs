//! How two parts meet: clearances, interference and contact.
//!
//! [`measure`] answers one question completely for two sides of a fit (`a`, the part that moves,
//! and `b`, what it sits in or against), each a set of solids of one scene: the least clearance,
//! signed; the interference volume; the direction `a` leaves `b` and how far it can travel; the
//! patch of each surface where they meet, measured at every vertex; where to cut a section; a
//! histogram of clearance over the meeting area; the seated and apart poses; and a verdict
//! against what is meant. Everything is measured from the triangles every time. `FIT.md` beside
//! this crate says what each number is and how it is found.
mod pull;
mod region;
mod side;
mod sweep;

pub use pull::Source;
pub use region::{Histogram, Patch};

use anyhow::{Result, ensure};
use bomcad_query::Prepared;
use bomcad_query::words::fixed;
use parry3d_f64::math::{Point, Vector};
use serde::{Deserialize, Serialize};
use side::Side;
use side::Bounds;
use sweep::Moving;

/// A boolean leaves a residue of either sign at a contact, smaller than this. It is not overlap.
pub const CONTACT_RESIDUE_MM3: f64 = bomcad_query::geometry::CONTACT_RESIDUE_MM3;

/// Surfaces closer than this are touching, not cutting in: the rounding of a position stored as
/// a 32-bit float a few hundred millimetres from the origin.
pub const TOUCH_MM: f64 = 1e-4;

/// How two parts are meant to meet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Located, not moving: 0.05 to 0.30 mm.
    Fixed,
    /// Moves along the pull: 0.15 to 0.50 mm.
    Sliding,
    /// Held by interference: -0.20 to -0.01 mm.
    Press,
    /// Must not touch: 0.5 mm and up.
    #[default]
    Clear,
}

impl Kind {
    pub fn parse(text: &str) -> Option<Kind> {
        Some(match text.trim().to_ascii_lowercase().as_str() {
            "fixed" => Kind::Fixed,
            "sliding" => Kind::Sliding,
            "press" => Kind::Press,
            "clear" => Kind::Clear,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Fixed => "fixed",
            Kind::Sliding => "sliding",
            Kind::Press => "press",
            Kind::Clear => "clear",
        }
    }

    /// The clearance this kind means when none is stated, least and most, mm.
    pub fn gap(self) -> [f64; 2] {
        match self {
            Kind::Fixed => [0.05, 0.30],
            Kind::Sliding => [0.15, 0.50],
            Kind::Press => [-0.20, -0.01],
            Kind::Clear => [0.5, f64::INFINITY],
        }
    }
}

/// What is meant: the project's `[[fit]]` entry, less the names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meant {
    pub kind: Kind,
    /// The clearance meant, least and most, mm; negative is interference. `None` takes the
    /// kind's range.
    pub gap: Option<[f64; 2]>,
    /// The direction `a` leaves `b`. `None` finds it from the geometry.
    pub pull: Option<[f64; 3]>,
    /// How far `a` must be able to move along the pull without cutting into anything, mm.
    pub travel: Option<f64>,
}

impl Meant {
    /// The clearance range meant, least and most, mm.
    pub fn range(&self) -> [f64; 2] {
        self.gap.unwrap_or(self.kind.gap())
    }

    /// The default band: three times the most clearance meant (the least, when the range has no
    /// upper end), and at least 2 mm.
    pub fn band(&self) -> f64 {
        let [lo, hi] = self.range();
        let end = if hi.is_finite() { hi } else { lo };
        (3.0 * end).max(2.0)
    }
}

/// How finely and how far to measure.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// How far from the other side a surface counts as meeting it, mm. `None` takes
    /// [`Meant::band`].
    pub band_mm: Option<f64>,
    /// The longest edge in the meeting patches, mm.
    pub max_edge_mm: f64,
    /// The most triangles in both meeting patches together. The edge grows past `max_edge_mm`
    /// to stay within it.
    pub budget: usize,
    /// How far to follow `a` along the pull, mm. `None` takes 100 mm, or the travel meant when
    /// that is longer.
    pub travel_limit_mm: Option<f64>,
}

impl Default for Options {
    fn default() -> Options {
        Options { band_mm: None, max_edge_mm: 1.0, budget: 200_000, travel_limit_mm: None }
    }
}

/// The verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The least clearance lies in the range meant, and the travel meant is free.
    Fits,
    /// Less clearance (or more interference) than meant.
    Tight,
    /// More clearance (or less interference) than meant.
    Loose,
    /// The parts cut into each other where the range meant does not allow it, or `a` cuts into
    /// something within the travel meant.
    Cuts,
    /// Could not be measured; `reasons` says why.
    Unmeasured,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Fits => "fits",
            State::Tight => "tight",
            State::Loose => "loose",
            State::Cuts => "cuts",
            State::Unmeasured => "unmeasured",
        }
    }
}

/// How the least clearance was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LeastFrom {
    /// The least distance between the two surfaces, triangle against triangle. Used when the
    /// parts do not cut into each other.
    Surface,
    /// The deepest point of either surface inside the other, measured to the other's surface
    /// (along its local normal there). Used when the parts cut into each other.
    Normal,
    /// How far `a` must move along the pull to stop cutting in. Used when the parts cut into
    /// each other but no measured point lies inside the other part.
    Pull,
    /// The least distance between the surfaces, unsigned, because a side is not a closed
    /// solid and whether they cut into each other cannot be told.
    Unsigned,
}

/// The least clearance and where it is.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Least {
    /// mm; negative is interference depth.
    pub mm: f64,
    /// The point on `a`.
    pub on_a: [f64; 3],
    /// The point on `b`.
    pub on_b: [f64; 3],
    pub from: LeastFrom,
}

/// A direction tried for the pull.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Candidate {
    pub direction: [f64; 3],
    pub source: Source,
    /// How far `a` moves along it before nothing of `b` lies ahead of it or beside it (within
    /// the band), mm.
    pub clear_mm: f64,
    /// Whether `a` moves `clear_mm` without cutting into `b`; `None` when not tried, because a
    /// direction with less travel already frees it.
    pub frees: Option<bool>,
}

/// The direction `a` leaves `b`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Pull {
    /// Unit direction; `None` when none was given and no candidate frees `a`.
    pub direction: Option<[f64; 3]>,
    pub source: Option<Source>,
    /// Whether `a` leaves `b` along it without cutting in.
    pub frees: bool,
    /// How far `a` moves along it before nothing of `b` lies ahead of it or beside it (within
    /// the band), mm.
    pub clear_mm: Option<f64>,
    /// Every direction tried, nearest first by `clear_mm` once tested.
    pub candidates: Vec<Candidate>,
}

/// How far `a` moves along the pull before it cuts into anything.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Travel {
    /// mm; equal to `limit_mm` when nothing was met.
    pub free_mm: f64,
    pub limit_mm: f64,
    /// The file index of the solid met first, when one was met.
    pub blocked_by: Option<usize>,
    /// The name of the solid met first, when one was met.
    pub meets: Option<String>,
    /// The travel meant, mm.
    pub meant_mm: Option<f64>,
}

/// A section plane: the points `p` with `normal · p = offset_mm`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Section {
    pub normal: [f64; 3],
    pub offset_mm: f64,
    /// The tightest point, on the plane.
    pub point: [f64; 3],
    /// The pull, in the plane: up on the drawn section.
    pub along: [f64; 3],
    /// Across the gap, in the plane: right on the drawn section.
    pub across: [f64; 3],
}

/// A placement of `a`: translation, and the same as a column-major 4×4 matrix.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Pose {
    pub translation: [f64; 3],
    pub matrix: [f64; 16],
}

impl Pose {
    pub fn translation(by: [f64; 3]) -> Pose {
        let mut matrix = [0.0; 16];
        for k in 0..4 {
            matrix[k * 5] = 1.0;
        }
        matrix[12..15].copy_from_slice(&by);
        Pose { translation: by, matrix }
    }
}

/// Where to draw `a`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Poses {
    /// As modelled.
    pub seated: Pose,
    /// Along the pull, past the clear distance by a margin. When nothing frees `a`, along the
    /// candidate with the least clear distance, through `b`.
    pub apart: Option<Pose>,
    /// Whether `a` can really reach `apart` without cutting into `b`.
    pub apart_frees: bool,
}

/// Everything [`measure`] found.
#[derive(Clone, Debug, Serialize)]
pub struct FitReport {
    pub state: State,
    /// Why the state is what it is, one sentence each.
    pub reasons: Vec<String>,
    pub kind: Kind,
    /// The clearance range meant, mm.
    pub meant: [f64; 2],
    pub least: Option<Least>,
    /// When the parts cut into each other: how far `a` must move along the pull to stop.
    pub depth_along_pull_mm: Option<f64>,
    /// Volume shared by both sides, mm³; zero for touching. `None` when a side is not closed.
    pub interference_mm3: Option<f64>,
    /// Why the volume could not be measured.
    pub volume_error: Option<String>,
    pub pull: Pull,
    pub travel: Option<Travel>,
    /// How far from the other side a surface counts as meeting it, mm.
    pub band_mm: f64,
    /// The longest edge in the meeting patches, mm; `None` when the source triangles alone
    /// exceeded the budget and only the nearest were kept, unrefined.
    pub edge_mm: Option<f64>,
    /// The meeting patch on `a`, measured against `b`.
    pub meeting_a: Patch,
    /// The meeting patch on `b`, measured against `a`.
    pub meeting_b: Patch,
    /// One or two planes that show the fit best.
    pub sections: Vec<Section>,
    pub poses: Poses,
}

impl FitReport {
    /// One paragraph a person can read: the verdict, the least clearance, how the clearance is
    /// spread, and the pull, with the sides called `a` and `b`.
    pub fn summary(&self) -> String {
        self.summary_of("a", "b")
    }

    /// [`Self::reasons`] with the sides called by their names, such as their solids.
    pub fn reasons_of(&self, a: &str, b: &str) -> Vec<String> {
        self.reasons
            .iter()
            .map(|reason| {
                reason
                    .split(' ')
                    .map(|word| {
                        let bare = word.trim_end_matches([',', ':', '.']);
                        match bare {
                            "a" => format!("{a}{}", &word[1..]),
                            "b" => format!("{b}{}", &word[1..]),
                            _ => word.to_owned(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .map(|reason| capital(&reason))
            .collect()
    }

    /// [`Self::summary`] with the sides called by their names, such as their solids.
    pub fn summary_of(&self, a: &str, b: &str) -> String {
        let mut out = format!("{}.", capital(self.state.name()));
        if let Some(least) = &self.least {
            out += &format!(" Least clearance {} mm", fixed(least.mm, 3));
            let [lo, hi] = self.meant;
            out += &if hi.is_finite() {
                format!(" (meant {} to {}).", fixed(lo, 2), fixed(hi, 2))
            } else {
                format!(" (meant {} and up).", fixed(lo, 2))
            };
        }
        let h = &self.meeting_a.histogram;
        if let (Some((mode, area)), Some((low, low_area))) = (h.mode(), h.lowest()) {
            out += &format!(
                " Mostly {} to {} mm over {:.0} of {:.0} mm² of {a}; the least {} to {} mm over {:.1} mm².",
                fixed(mode[0], 3),
                fixed(mode[1], 3),
                area,
                self.meeting_a.area_mm2,
                fixed(low[0], 3),
                fixed(low[1], 3),
                low_area
            );
        }
        if let Some(d) = self.pull.direction {
            out += &format!(" {}", self.pulled(d, a));
        } else if !self.pull.candidates.is_empty() {
            out += &format!(" No direction frees {a}.");
        }
        for reason in self.reasons_of(a, b) {
            out += " ";
            out += &reason;
        }
        out
    }

    /// Which way `a` is pulled, how far it moves, and what it meets first, as a sentence.
    fn pulled(&self, d: [f64; 3], a: &str) -> String {
        let way = bomcad_query::words::direction(d).unwrap_or_default();
        let way = if way.starts_with("up") || way.starts_with("down") { way } else { format!("along {way}") };
        let mm = |v: f64| fixed(v, 2);
        match &self.travel {
            None => format!("Pulled {way}, {a} comes away."),
            Some(t) if t.blocked_by.is_none() && t.free_mm >= t.limit_mm => {
                format!("Pulled {way}, {a} moves at least {} mm with nothing in the way, as far as it was tested.", mm(t.free_mm))
            }
            Some(t) => {
                let met = t.meets.clone().unwrap_or_else(|| "another solid".to_owned());
                format!("Pulled {way}, {a} moves {} mm, then meets {met}.", mm(t.free_mm))
            }
        }
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Runs `f` on every item across the machine's cores.
pub(crate) fn parallel<T: Sync>(items: &[T], f: impl Fn(&T) + Sync) {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(items.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    f(item);
                }
            });
        }
    });
}

/// `f` of every item, in order, across the machine's cores.
pub(crate) fn parallel_map<T: Sync, R: Send + Default + Clone>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let chunk = 2048;
    let ranges: Vec<std::ops::Range<usize>> = (0..items.len().div_ceil(chunk)).map(|i| i * chunk..((i + 1) * chunk).min(items.len())).collect();
    let out = std::sync::Mutex::new(vec![R::default(); items.len()]);
    parallel(&ranges, |range| {
        let values: Vec<R> = items[range.clone()].iter().map(&f).collect();
        let mut held = out.lock().unwrap_or_else(|e| e.into_inner());
        for (k, v) in values.into_iter().enumerate() {
            held[range.start + k] = v;
        }
    });
    out.into_inner().unwrap_or_else(|e| e.into_inner())
}

fn xyz(v: &Vector<f64>) -> [f64; 3] {
    [v.x, v.y, v.z]
}

fn point(p: &Point<f64>) -> [f64; 3] {
    [p.x, p.y, p.z]
}

fn unit(v: [f64; 3]) -> Option<Vector<f64>> {
    let v = Vector::from(v);
    let n = v.norm();
    (n.is_finite() && n > 0.0).then(|| v / n)
}

/// Measures how side `a` meets side `b` in `prepared`. `a`, `b` and `around` are file indices of
/// solids: `a` is the part that moves; `around` are other solids `a` must not run into when it
/// travels along the pull.
///
/// An error means the question was malformed (an empty side, a solid on both sides, a solid
/// that was not read); anything about the geometry that could not be measured is in the report.
pub fn measure(prepared: &Prepared, a: &[usize], b: &[usize], around: &[usize], meant: &Meant, options: &Options) -> Result<FitReport> {
    ensure!(!a.is_empty() && !b.is_empty(), "a fit needs at least one solid on each side");
    ensure!(!a.iter().any(|i| b.contains(i)), "a solid cannot be on both sides of a fit");
    if let Some([lo, hi]) = meant.gap {
        ensure!(lo.is_finite() && !hi.is_nan() && lo <= hi, "the clearance meant must be two numbers, least first");
    }
    if let Some(t) = meant.travel {
        ensure!(t.is_finite() && t >= 0.0, "the travel meant must be a finite distance of zero or more");
    }
    ensure!(options.max_edge_mm > 0.0 && options.budget > 0, "the patch edge and budget must be positive");
    let given = match meant.pull {
        Some(p) => Some(unit(p).ok_or_else(|| anyhow::anyhow!("the pull must be a finite nonzero direction"))?),
        None => None,
    };
    let range = meant.range();
    let band = options.band_mm.unwrap_or(meant.band());
    let near = meeting_box(prepared, a, b, 2.0 * band + 5.0)?;
    let side_a = Side::new(prepared, a, near)?;
    let side_b = Side::new(prepared, b, near)?;
    let mut reasons = Vec::new();
    let volume_error = side_a
        .volume
        .as_ref()
        .err()
        .map(|e| format!("a is not a closed solid: {e}"))
        .or_else(|| side_b.volume.as_ref().err().map(|e| format!("b is not a closed solid: {e}")));
    let mut report = FitReport {
        state: State::Unmeasured,
        reasons: vec![],
        kind: meant.kind,
        meant: range,
        least: None,
        depth_along_pull_mm: None,
        interference_mm3: None,
        volume_error: volume_error.clone(),
        pull: Pull { direction: given.map(|g| xyz(&g)), source: given.map(|_| Source::Given), frees: false, clear_mm: None, candidates: vec![] },
        travel: None,
        band_mm: band,
        edge_mm: None,
        meeting_a: Patch::default(),
        meeting_b: Patch::default(),
        sections: vec![],
        poses: Poses { seated: Pose::translation([0.0; 3]), apart: None, apart_frees: false },
    };
    let near_a = region::gather(&side_a, &side_b, band);
    let near_b = region::gather(&side_b, &side_a, band);
    let edge = region::edge_for(&[&near_a.triangles, &near_b.triangles], options.max_edge_mm, options.budget);
    let (near_a, near_b) = if edge.is_some() {
        (near_a, near_b)
    } else {
        let total = (near_a.triangles.len() + near_b.triangles.len()) as f64;
        let share_a = ((options.budget as f64) * near_a.triangles.len() as f64 / total) as usize;
        (region::nearest(near_a, &side_b, share_a), region::nearest(near_b, &side_a, options.budget - share_a))
    };
    let refine = edge.unwrap_or(f64::INFINITY);
    report.edge_mm = edge;
    report.meeting_a = region::patch(&side_a, &near_a, &side_b, band, refine);
    report.meeting_b = region::patch(&side_b, &near_b, &side_a, band, refine);

    let seed = report
        .meeting_a
        .clearance
        .iter()
        .chain(&report.meeting_b.clearance)
        .map(|c| (*c as f64).abs())
        .reduce(f64::min)
        .map(|c| c + TOUCH_MM);
    let surface = match (seed, &side_a.surface, &side_b.surface) {
        (Some(seed), Some(sa), Some(sb)) => side::closest_within(sa, sb, seed).or_else(|| side::closest(sa, sb)),
        _ => side::closest_sides(&side_a, &side_b),
    };
    let Some((distance, pa, pb)) = surface else {
        report.reasons.push("The two sides have no triangles to measure.".into());
        return Ok(report);
    };
    if distance > band {
        report.meeting_a = Patch::default();
        report.meeting_b = Patch::default();
        report.edge_mm = None;
        report.least = Some(Least {
            mm: distance,
            on_a: point(&pa),
            on_b: point(&pb),
            from: if volume_error.is_some() { LeastFrom::Unsigned } else { LeastFrom::Surface },
        });
        let inside = match (&side_a.volume, &side_b.volume) {
            (Ok(va), Ok(vb)) => va.intersection(vb).volume(),
            _ => 0.0,
        };
        if inside > CONTACT_RESIDUE_MM3 {
            report.interference_mm3 = Some(inside);
            report.state = State::Cuts;
            report.reasons.push(format!(
                "One part lies inside the other: they share {inside:.3} mm³ while their surfaces are {distance:.3} mm apart."
            ));
        } else {
            report.interference_mm3 = side_a.closed().then_some(0.0).filter(|_| side_b.closed());
            report.reasons.push(format!(
                "The parts are {distance:.3} mm apart at their closest, beyond the {band:.2} mm band: they do not meet."
            ));
        }
        return Ok(report);
    }

    // Interference volume, with touching faces as zero.
    let touching: f64 = touching_area(&report.meeting_a);
    let interference = match (&side_a.volume, &side_b.volume) {
        (Ok(va), Ok(vb)) => {
            let shared = va.intersection(vb);
            match shared.status() {
                Ok(()) => {
                    let v = shared.volume();
                    let floor = CONTACT_RESIDUE_MM3.max(touching * TOUCH_MM);
                    Some(if v > floor { v } else { 0.0 })
                }
                Err(e) => {
                    report.volume_error = Some(format!("the intersection failed: {e}"));
                    None
                }
            }
        }
        _ => None,
    };
    report.interference_mm3 = interference;

    // The deepest point of either surface inside the other.
    let deepest = deepest(&report.meeting_a, &side_b, &report.meeting_b, &side_a);
    let cuts = match interference {
        Some(v) => v > 0.0,
        None => deepest.as_ref().is_some_and(|d| d.depth > TOUCH_MM),
    };

    // The pull.
    let mover_points: Vec<Point<f64>> = side_a
        .vertices()
        .copied()
        .chain(report.meeting_a.positions.iter().map(|p| Point::from(p.map(f64::from))))
        .collect();
    let b_points: Vec<Point<f64>> = side_b
        .vertices()
        .copied()
        .chain(report.meeting_b.positions.iter().map(|p| Point::from(p.map(f64::from))))
        .collect();
    let mover = Moving { side: &side_a, points: mover_points };
    let against_b = [Moving { side: &side_b, points: b_points }];
    let mut chosen: Option<(Vector<f64>, Source, f64, bool)> = None;
    if let Some(g) = given {
        let clear = sweep::clear(&side_a, &side_b, &g, band);
        let frees = sweep::contact(&mover, &against_b, &g, clear, true).is_none();
        report.pull.candidates.push(Candidate { direction: xyz(&g), source: Source::Given, clear_mm: clear, frees: Some(frees) });
        chosen = Some((g, Source::Given, clear, frees));
    } else {
        let mut tried: Vec<(Vector<f64>, Source, f64)> = pull::candidates(&report.meeting_a, &report.meeting_b)
            .into_iter()
            .map(|(d, s)| (d, s, sweep::clear(&side_a, &side_b, &d, band)))
            .collect();
        tried.sort_by(|x, y| x.2.total_cmp(&y.2));
        for (d, s, clear) in tried {
            let frees = if chosen.as_ref().is_some_and(|c| c.3) {
                None
            } else {
                Some(sweep::contact(&mover, &against_b, &d, clear, true).is_none())
            };
            if frees == Some(true) {
                chosen = Some((d, s, clear, true));
            } else if chosen.is_none() {
                chosen = Some((d, s, clear, false));
            }
            report.pull.candidates.push(Candidate { direction: xyz(&d), source: s, clear_mm: clear, frees });
        }
    }
    let path = chosen.as_ref().map(|c| c.0);
    if let Some((d, source, clear, frees)) = chosen {
        report.pull.frees = frees;
        report.pull.clear_mm = Some(clear);
        if frees || given.is_some() {
            report.pull.direction = Some(xyz(&d));
            report.pull.source = Some(source);
        }
        let extent = side_a.vertices().map(|p| p.coords.dot(&d)).fold([f64::INFINITY, f64::NEG_INFINITY], |m, x| [m[0].min(x), m[1].max(x)]);
        let margin = (0.1 * (extent[1] - extent[0])).max(2.0);
        report.poses.apart = Some(Pose::translation(xyz(&(d * (clear + margin)))));
        report.poses.apart_frees = frees;
        if !frees && given.is_none() {
            reasons.push("No direction tried frees a from b: it is captive.".to_string());
        }
    }

    // Travel along the pull, against b and the surroundings.
    if let Some(d) = report.pull.direction.and_then(unit) {
        let limit = options.travel_limit_mm.unwrap_or(100.0_f64.max(meant.travel.unwrap_or(0.0)));
        let swept = swept_box(&side_a, &d, limit);
        let mut ids = vec![usize::MAX];
        let mut nearby = Vec::new();
        for &i in around.iter().filter(|i| !a.contains(i) && !b.contains(i)) {
            let Some([lo, hi]) = prepared.bounds(i) else { continue };
            if (0..3).any(|k| lo[k] > swept[1][k] || hi[k] < swept[0][k]) {
                continue;
            }
            nearby.push(Side::surroundings(prepared, i)?);
            ids.push(i);
        }
        let mut obstacles = against_b.into_iter().collect::<Vec<_>>();
        for side in &nearby {
            let points = side.vertices().filter(|p| (0..3).all(|k| p[k] >= swept[0][k] && p[k] <= swept[1][k])).copied().collect();
            obstacles.push(Moving { side, points });
        }
        let met = sweep::contact(&mover, &obstacles, &d, limit, false);
        let blocked_by = met.map(|(_, k, at)| if k == 0 { nearest_solid(&side_b, &at) } else { ids[k] });
        let meets = blocked_by.and_then(|i| prepared.names().get(i).cloned());
        report.travel = Some(Travel { free_mm: met.map_or(limit, |m| m.0), limit_mm: limit, blocked_by, meets, meant_mm: meant.travel });
        if given.is_some() && !report.pull.frees {
            reasons.push(format!(
                "Along the pull given, a cuts into b after {:.3} mm, before it is clear of b at {:.3} mm.",
                met.map_or(limit, |m| m.0),
                report.pull.clear_mm.unwrap_or(0.0)
            ));
        }
        if cuts {
            report.depth_along_pull_mm = depth_along(&report.meeting_a, &side_b, &report.meeting_b, &side_a, &d);
        }
    }

    // The least clearance.
    let signed = volume_error.is_none() || cuts;
    report.least = Some(if !signed {
        Least { mm: distance, on_a: point(&pa), on_b: point(&pb), from: LeastFrom::Unsigned }
    } else if !cuts {
        Least { mm: distance, on_a: point(&pa), on_b: point(&pb), from: LeastFrom::Surface }
    } else {
        match (&deepest, report.depth_along_pull_mm) {
            (Some(d), _) if d.depth > TOUCH_MM => Least { mm: -d.depth, on_a: d.on_a, on_b: d.on_b, from: LeastFrom::Normal },
            (_, Some(along)) => Least { mm: -along, on_a: point(&pa), on_b: point(&pb), from: LeastFrom::Pull },
            _ => Least { mm: 0.0, on_a: point(&pa), on_b: point(&pb), from: LeastFrom::Surface },
        }
    });

    // Where to cut.
    let least = report.least.clone().expect("set above");
    report.sections = sections(&least, path.or(given), &report.meeting_a);

    // The verdict.
    let [lo, hi] = range;
    let l = least.mm;
    report.state = if !signed {
        reasons.push(format!(
            "{} The surfaces are {} mm apart, but whether the parts cut into each other cannot be told.",
            volume_error.clone().unwrap_or_default(),
            fixed(l, 3)
        ));
        State::Unmeasured
    } else if l < 0.0 && lo >= 0.0 {
        reasons.push(format!("The parts cut into each other {:.3} mm deep, and the range meant allows no interference.", -l));
        State::Cuts
    } else if l < lo {
        reasons.push(format!("{} mm is below the least meant, {} mm.", fixed(l, 3), fixed(lo, 3)));
        State::Tight
    } else if l > hi {
        reasons.push(format!("{} mm is above the most meant, {} mm.", fixed(l, 3), fixed(hi, 3)));
        State::Loose
    } else {
        State::Fits
    };
    if let (Some(want), true) = (meant.travel, matches!(report.state, State::Fits | State::Tight | State::Loose)) {
        match &report.travel {
            Some(t) if t.free_mm + 1e-9 < want => {
                reasons.push(format!("a cuts into another solid after {:.3} mm of the {want:.3} mm travel meant.", t.free_mm));
                report.state = State::Cuts;
            }
            None => {
                reasons.push(format!("No direction frees a, so the {want:.3} mm travel meant is not free."));
                report.state = State::Cuts;
            }
            _ => (),
        }
    }
    if let Some(e) = &report.volume_error
        && signed
    {
        reasons.push(format!("The interference volume could not be measured: {e}."));
    }
    report.reasons = reasons;
    Ok(report)
}

/// The solid of `side` nearest `p`.
fn nearest_solid(side: &Side, p: &Point<f64>) -> usize {
    use parry3d_f64::query::PointQuery;
    let distances = side.meshes.iter().map(|m| m.shape.distance_to_local_point(p, false));
    let k = distances.enumerate().min_by(|x, y| x.1.total_cmp(&y.1)).map_or(0, |(k, _)| k);
    side.solids[k]
}

/// Area of `patch` whose vertices all lie within [`TOUCH_MM`] of the other side.
fn touching_area(patch: &Patch) -> f64 {
    patch
        .indices
        .chunks_exact(3)
        .zip(patch.triangle_areas())
        .filter(|(t, _)| t.iter().all(|&v| patch.clearance[v as usize].abs() as f64 <= TOUCH_MM))
        .map(|(_, area)| area)
        .sum()
}

struct Deepest {
    depth: f64,
    on_a: [f64; 3],
    on_b: [f64; 3],
}

/// The vertex of either patch lying deepest inside the other side, and the nearest point of the
/// other side's surface to it.
fn deepest(patch_a: &Patch, side_b: &Side, patch_b: &Patch, side_a: &Side) -> Option<Deepest> {
    let lowest = |p: &Patch| {
        p.clearance.iter().enumerate().min_by(|x, y| x.1.total_cmp(y.1)).map(|(i, &c)| (c as f64, Point::from(p.positions[i].map(f64::from))))
    };
    let mut best: Option<Deepest> = None;
    if let Some((c, p)) = lowest(patch_a)
        && c < 0.0
    {
        let (s, q) = side_b.signed(&p);
        best = Some(Deepest { depth: -s.min(0.0), on_a: point(&p), on_b: point(&q) });
    }
    if let Some((c, p)) = lowest(patch_b)
        && c < 0.0
    {
        let (s, q) = side_a.signed(&p);
        if best.as_ref().is_none_or(|b| -s > b.depth) {
            best = Some(Deepest { depth: -s.min(0.0), on_a: point(&q), on_b: point(&p) });
        }
    }
    best
}

/// How far `a` must move along `d` before no measured point of either patch lies inside the
/// other side: the farthest exit, along `d` for points of `a` inside `b` and against `d` for
/// points of `b` inside `a`.
fn depth_along(patch_a: &Patch, side_b: &Side, patch_b: &Patch, side_a: &Side, d: &Vector<f64>) -> Option<f64> {
    let exits = |p: &Patch, other: &Side, dir: Vector<f64>| -> Option<f64> {
        let inside: Vec<Point<f64>> = p
            .clearance
            .iter()
            .zip(&p.positions)
            .filter(|(c, _)| (**c as f64) < -TOUCH_MM)
            .map(|(_, q)| Point::from(q.map(f64::from)))
            .collect();
        parallel_map(&inside, |q| sweep::exit(other, q, &dir).unwrap_or(0.0))
            .into_iter()
            .reduce(f64::max)
    };
    match (exits(patch_a, side_b, *d), exits(patch_b, side_a, -d)) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    }
}

/// The box where the two sides may meet: where their boxes overlap, grown by `margin`.
fn meeting_box(prepared: &Prepared, a: &[usize], b: &[usize], margin: f64) -> Result<Bounds> {
    let bounds = |ids: &[usize]| -> Result<Bounds> {
        let mut out = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
        for &i in ids {
            let [lo, hi] = prepared.bounds(i).ok_or_else(|| anyhow::anyhow!("solid #{i} has no positions"))?;
            for k in 0..3 {
                out[0][k] = out[0][k].min(lo[k]);
                out[1][k] = out[1][k].max(hi[k]);
            }
        }
        Ok(out)
    };
    let (ba, bb) = (bounds(a)?, bounds(b)?);
    Ok([
        [0, 1, 2].map(|k| ba[0][k].max(bb[0][k]) - margin),
        [0, 1, 2].map(|k| ba[1][k].min(bb[1][k]) + margin),
    ])
}

/// The box `side` sweeps moving `limit` along `d`.
fn swept_box(side: &Side, d: &Vector<f64>, limit: f64) -> [[f64; 3]; 2] {
    let [lo, hi] = side.bounds();
    let mut out = [lo, hi];
    for k in 0..3 {
        let shift = d[k] * limit;
        out[0][k] = lo[k].min(lo[k] + shift);
        out[1][k] = hi[k].max(hi[k] + shift);
    }
    out
}

/// The section through the tightest point containing the pull and the direction across the gap;
/// and a second at right angles, containing the pull, when the meeting region is not the same
/// all the way round the pull.
fn sections(least: &Least, pull: Option<Vector<f64>>, patch: &Patch) -> Vec<Section> {
    let along = pull.unwrap_or(Vector::z());
    let p = (Vector::from(least.on_a) + Vector::from(least.on_b)) / 2.0;
    let flat = |v: Vector<f64>| v - along * along.dot(&v);
    // The spread of the patch normals across the pull, area weighted.
    let mut spread = parry3d_f64::na::Matrix2::<f64>::zeros();
    let (u, w) = sweep::across(&along);
    for (n, area) in patch.normals.iter().zip(patch.triangle_areas()) {
        let f = parry3d_f64::na::Vector2::new(n.dot(&u), n.dot(&w));
        spread += f * f.transpose() * area;
    }
    let eigen = parry3d_f64::na::SymmetricEigen::new(spread);
    let major = if eigen.eigenvalues[0] >= eigen.eigenvalues[1] { 0 } else { 1 };
    let dominant = (u * eigen.eigenvectors[(0, major)] + w * eigen.eigenvectors[(1, major)]).normalize();
    let gap = flat(Vector::from(least.on_b) - Vector::from(least.on_a));
    let across = if gap.norm() > 1e-9 { gap.normalize() } else if dominant.norm() > 0.5 { dominant } else { u };
    let normal = along.cross(&across).normalize();
    let section = |normal: Vector<f64>, across: Vector<f64>| Section {
        normal: xyz(&normal),
        offset_mm: normal.dot(&p),
        point: xyz(&p),
        along: xyz(&along),
        across: xyz(&across),
    };
    let mut out = vec![section(normal, across)];
    // The same all the way round: eight sectors of the patch, by which way its normal faces
    // across the pull, holding like areas and like least clearances.
    let mut area = [0.0; 8];
    let mut lowest = [f64::INFINITY; 8];
    for ((t, n), a) in patch.indices.chunks_exact(3).zip(&patch.normals).zip(patch.triangle_areas()) {
        let (x, y) = (n.dot(&u), n.dot(&w));
        if x.hypot(y) < 0.5 {
            continue;
        }
        let k = (((y.atan2(x) + std::f64::consts::PI) / std::f64::consts::TAU * 8.0) as usize).min(7);
        let c = t.iter().map(|&v| patch.clearance[v as usize] as f64).sum::<f64>() / 3.0;
        area[k] += a;
        lowest[k] = lowest[k].min(c);
    }
    let mean = area.iter().sum::<f64>() / 8.0;
    let round = mean > 0.0 && area.iter().all(|&a| a >= 0.5 * mean);
    let (lo, hi) = lowest.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &c| (l.min(c), h.max(c)));
    let even = round && hi - lo <= 0.02_f64.max(0.1 * lo.abs());
    if !(round && even) {
        out.push(section(across, -normal));
    }
    out
}

#[cfg(test)]
mod tests;
