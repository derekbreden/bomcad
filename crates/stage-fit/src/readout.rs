//! What the app says beside a fit, from the measurement and nothing else: `fit.report`, the
//! clearance colours' steps and legend, and the tag at the tightest point.

use crate::{Cut, Measured, Pose, Status};
use bomcad_fit::FitReport;
use bomcad_render::job::Section;
use bomcad_service::FitSides;
use serde_json::{Value, json};

/// Where the clearance colours change: from cutting in to tighter than meant, to as meant, to
/// looser than meant, and the half-width of each smooth step, mm. A step that cannot happen
/// (cutting in where interference is meant, looser than a range with no most) lies far away.
pub(crate) fn stops(meant: [f64; 2]) -> [f32; 4] {
    let [lo, hi] = meant;
    let cuts = if lo >= 0.0 { 0.0 } else { -1e6 };
    let loose = if hi.is_finite() { hi } else { 1e6 };
    let half = if hi.is_finite() { ((hi - lo) * 0.08).clamp(0.005, 0.03) } else { 0.02 };
    [cuts as f32, lo as f32, loose as f32, half as f32]
}

/// The colour bands a legend lists, in order: `key` (`cuts`, `tight`, `meant`, `loose`), what
/// it is in words, and the clearances it runs from and to (`null` where it has no end).
pub(crate) fn legend(meant: [f64; 2]) -> Vec<Value> {
    let [lo, hi] = meant;
    let mut bands = Vec::new();
    if lo >= 0.0 {
        bands.push(json!({ "key": "cuts", "label": "Cuts in", "from": null, "to": 0.0 }));
        if lo > 0.0 {
            bands.push(json!({ "key": "tight", "label": "Tighter than meant", "from": 0.0, "to": lo }));
        }
    } else {
        bands.push(json!({ "key": "tight", "label": "Tighter than meant", "from": null, "to": lo }));
    }
    bands.push(json!({ "key": "meant", "label": "As meant", "from": lo, "to": if hi.is_finite() { json!(hi) } else { Value::Null } }));
    if hi.is_finite() {
        bands.push(json!({ "key": "loose", "label": "Looser than meant", "from": hi, "to": null }));
    }
    bands
}

/// A length as the tag shows it: two decimals, three below a tenth.
pub(crate) fn mm(v: f64) -> String {
    let places = if v.abs() < 0.1 { 3 } else { 2 };
    let text = format!("{v:.places$}");
    let text = if text.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') { text.trim_start_matches('-').to_owned() } else { text };
    format!("{text} mm")
}

/// `v` rounded to `places` decimals, as a link writes numbers.
fn round(v: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    let r = (v * f).round() / f;
    if r == 0.0 { 0.0 } else { r }
}

/// A section as a View holds it: `{"at": [x, y, z], "normal": [x, y, z]}`, rounded as a link
/// writes it.
pub(crate) fn plane(s: &Section) -> Value {
    json!({ "at": s.at.map(|v| round(v, 3)), "normal": s.normal.map(|v| round(v, 4)) })
}

/// Why side `a` cannot be drawn apart.
pub(crate) fn no_apart(report: &FitReport) -> String {
    if report.pull.candidates.is_empty() {
        "Apart needs a way out, and this fit was not measured far enough to find one.".into()
    } else {
        "Nothing lets this part out without cutting in: it is held captive, so it cannot be drawn apart.".into()
    }
}

/// What the stage shows now, for the readout.
pub(crate) struct Shown<'a> {
    pub status: &'a Status,
    pub measured: Option<&'a Measured>,
    pub sides: &'a FitSides,
    pub pose: Pose,
    pub map: bool,
    pub cut: &'a Cut,
    /// Where side `a` is drawn now.
    pub drawn: [f64; 3],
}

fn finite(v: f64) -> Value {
    if v.is_finite() { json!(v) } else { Value::Null }
}

/// `fit.report`: how far the measurement has got and, once measured, everything the readout
/// says, each number as the fit crate measured it.
pub(crate) fn report(shown: &Shown) -> Value {
    let meant = shown.measured.map_or_else(|| bomcad_service::meant_of(shown.sides).range(), |m| m.report.meant);
    let (status, doing, error) = match shown.status {
        Status::Measuring(what) => ("measuring", Some(*what), None),
        Status::Failed(why) => ("failed", None, Some(why.as_str())),
        Status::Measured => ("measured", None, None),
    };
    let section = match shown.cut {
        Cut::Off => "off",
        Cut::First => "first",
        Cut::Second => "second",
        Cut::Plane(_) => "plane",
    };
    let mut out = json!({
        "status": status,
        "doing": doing,
        "error": error,
        "a": shown.sides.a,
        "b": shown.sides.b,
        "kind": shown.measured.map(|m| m.report.kind.name().to_owned()).or_else(|| shown.sides.kind.clone()),
        "meant": [meant[0], finite(meant[1])],
        "legend": legend(meant),
        "stops": stops(meant),
        "pose": shown.pose.name(),
        "map": shown.map,
        "section": section,
        "drawn_mm": shown.drawn,
    });
    let Some(m) = shown.measured else { return out };
    let r = &m.report;
    let name = |i: usize| m.names.get(i).cloned();
    let histogram = if r.meeting_a.area_mm2 > 0.0 { &r.meeting_a.histogram } else { &r.meeting_b.histogram };
    let apart = m.apart();
    let (a, b) = (shown.sides.a.join(", "), shown.sides.b.join(", "));
    let extra = json!({
        "state": r.state.name(),
        "reasons": r.reasons_of(&a, &b),
        "summary": r.summary_of(&a, &b),
        "meets": r.meeting_a.triangles + r.meeting_b.triangles > 0,
        "least": r.least.as_ref().map(|l| json!({ "mm": l.mm, "on_a": l.on_a, "on_b": l.on_b, "from": l.from })),
        "interference_mm3": r.interference_mm3,
        "volume_error": r.volume_error,
        "depth_along_pull_mm": r.depth_along_pull_mm,
        "pull": { "direction": r.pull.direction, "frees": r.pull.frees, "clear_mm": r.pull.clear_mm, "source": r.pull.source },
        "travel": r.travel.as_ref().map(|t| json!({
            "free_mm": t.free_mm,
            "limit_mm": t.limit_mm,
            "meant_mm": t.meant_mm,
            "blocked_by": t.blocked_by.and_then(name),
        })),
        "histogram": histogram,
        "sections": r.sections.len(),
        "apart": {
            "available": apart.is_some(),
            "why": if apart.is_none() { Some(no_apart(r)) } else { None },
            "frees": r.poses.apart_frees,
            "mm": apart,
        },
        "measure_ms": m.ms,
    });
    if let (Value::Object(o), Value::Object(e)) = (&mut out, extra) {
        o.extend(e);
    }
    out
}
