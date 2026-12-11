//! The summary a person reads beside the plate: layers, time, filament, printer, and where the
//! time and filament went.
use crate::container::Plate;
use crate::gcode::{Dialect, Pass};
use crate::store::{Feature, Layer, Move, dequantise};
use serde::Serialize;

/// Density used when a file states none, g/cm³ (PLA's).
pub const DEFAULT_DENSITY: f64 = 1.24;
/// Filament diameter used when a file states none, mm.
pub const DEFAULT_DIAMETER: f64 = 1.75;

/// Where the total time comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeSource {
    /// A sampled preview saved alongside the project's print catalog.
    Recording,
    /// The container's own figure for the plate (what the slicer shows for it).
    Plate,
    /// The G-code header's total.
    Header,
    /// The slicer's progress marks, with no stated total.
    Marks,
    /// bomcad's planner alone: an estimate.
    Planner,
}

/// Where a filament figure comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The slicer states it.
    Stated,
    /// Computed from the extruder's moves and the filament's diameter and density.
    Computed,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Filament {
    pub tool: u8,
    pub material: Option<String>,
    pub grams: f64,
    pub metres: f64,
    pub color: Option<String>,
    pub source: Source,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FeatureTotal {
    #[serde(rename = "type")]
    pub feature: Feature,
    pub seconds: f64,
    pub grams: f64,
}

/// A stated total the toolpath does not bear out.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TimeDisagreement {
    /// What the slicer's container states.
    pub stated_seconds: f64,
    /// What the planner makes of the moves.
    pub toolpath_seconds: f64,
}

/// The printable area, mm.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Bed {
    pub min: [f64; 2],
    pub max: [f64; 2],
    pub height: Option<f64>,
}

/// A box, mm.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Summary {
    pub plate: u32,
    pub plates: u32,
    pub dialect: Dialect,
    pub slicer: Option<String>,
    pub layers: u32,
    /// The layer count the file's header states, when it states one.
    pub stated_layers: Option<u32>,
    /// The total a person sees: the slicer's when the file states one.
    pub seconds: f64,
    pub seconds_source: TimeSource,
    /// The length of the playback timeline: where the last move ends.
    pub playback_seconds: f64,
    /// The planner's own total, before calibration to the slicer's marks.
    pub planner_seconds: f64,
    /// The slicer's progress marks in the file.
    pub marks: usize,
    /// The container's total for the plate disagrees with the G-code header's, which the marks
    /// follow: the G-code was changed after the slicer wrote its marks, and they do not drive
    /// playback.
    pub stale_marks: bool,
    /// With stale marks, the one factor the planner's timeline was scaled by to end at `seconds`
    /// (the planner was within 10 % of it).
    pub time_scale: Option<f64>,
    /// With stale marks, the stated total and the toolpath's own disagree by more than 10 %:
    /// playback runs on the planner's times, and `seconds` is still the stated total.
    pub time_disagreement: Option<TimeDisagreement>,
    pub first_layer_seconds: f64,
    pub filament: Vec<Filament>,
    /// Total filament, grams: the slicer's when stated.
    pub grams: f64,
    pub printer: Option<String>,
    pub nozzle: Option<f64>,
    pub bed: Option<Bed>,
    pub sliced_at: Option<String>,
    pub features: Vec<FeatureTotal>,
    /// The box the extruding moves span.
    pub build_volume: Option<Bounds>,
    pub moves: usize,
}

fn grams_per_mm(pass: &Pass, tool: usize) -> f64 {
    let h = &pass.header;
    let pick = |v: &[f64], default: f64| v.get(tool).or(v.first()).copied().filter(|x| *x > 0.0).unwrap_or(default);
    let (density, diameter) = (pick(&h.density, DEFAULT_DENSITY), pick(&h.diameter, DEFAULT_DIAMETER));
    std::f64::consts::PI * diameter * diameter / 4.0 * density / 1000.0
}

pub(crate) struct Times {
    pub seconds: f64,
    pub source: TimeSource,
    pub planner: f64,
    pub marks: usize,
    pub stale_marks: bool,
    pub time_scale: Option<f64>,
    pub time_disagreement: Option<TimeDisagreement>,
}

/// The box spanned by the extruding moves of the layers, leaving out the slicer's custom G-code
/// (purge lines, nozzle wipes) and anything before the first layer.
pub(crate) fn build_volume(moves: &[Move], origin: [f64; 3], start: [f64; 3]) -> Option<Bounds> {
    let mut bounds: Option<Bounds> = None;
    let mut from = start;
    for m in moves {
        let to = dequantise(origin, m.end);
        if m.extrudes() && m.layer > 0 && m.feature() != Feature::Custom {
            let b = bounds.get_or_insert(Bounds { min: to, max: to });
            for p in [from, to] {
                for a in 0..3 {
                    b.min[a] = b.min[a].min(p[a]);
                    b.max[a] = b.max[a].max(p[a]);
                }
            }
        }
        from = to;
    }
    bounds
}

pub(crate) fn build(
    pass: &Pass,
    moves: &[Move],
    layers: &[Layer],
    plate: &Plate,
    plates: u32,
    times: Times,
) -> Summary {
    let (origin, start) = (pass.timeline.grid.origin_mm(), pass.start);
    let h = &pass.header;
    let mut seconds = [0.0f64; 16];
    let mut previous = 0.0f64;
    for m in moves {
        seconds[m.feature() as usize] += m.time as f64 - previous;
        previous = m.time as f64;
    }
    let playback = previous;
    let mut feature_grams = [0.0f64; 16];
    let mut tool_mm = [0.0f64; 16];
    for (tool, features) in pass.extruded.iter().enumerate() {
        let rate = grams_per_mm(pass, tool);
        for (feature, mm) in features.iter().enumerate() {
            feature_grams[feature] += mm * rate;
            tool_mm[tool] += mm;
        }
    }
    let mut filament = Vec::new();
    for tool in 0..16u8 {
        let t = tool as usize;
        let stated = plate.filaments.iter().find(|f| f.tool == tool);
        if tool_mm[t] <= 0.0 && stated.is_none() {
            continue;
        }
        let computed_grams = tool_mm[t] * grams_per_mm(pass, t);
        let header_grams = h.tool_grams.get(t).copied();
        let header_metres = h.tool_millimetres.get(t).map(|mm| mm / 1000.0);
        let grams = stated.and_then(|s| s.grams).or(header_grams);
        let metres = stated.and_then(|s| s.metres).or(header_metres);
        filament.push(Filament {
            tool,
            material: stated
                .and_then(|s| s.material.clone())
                .or_else(|| h.material.get(t).cloned())
                .filter(|s| !s.is_empty()),
            grams: grams.unwrap_or(computed_grams),
            metres: metres.unwrap_or(tool_mm[t] / 1000.0),
            color: stated.and_then(|s| s.color.clone()).or_else(|| h.colour.get(t).cloned()).filter(|s| !s.is_empty()),
            source: if grams.is_some() { Source::Stated } else { Source::Computed },
        });
    }
    let grams = plate.grams.or(h.grams).unwrap_or_else(|| filament.iter().map(|f| f.grams).sum());
    let first_layer_seconds = layers.first().map_or(0.0, |first| {
        let begin = first.first as usize;
        let end = layers.get(1).map_or(moves.len(), |l| l.first as usize);
        let at = |i: usize| if i == 0 { 0.0 } else { moves[i - 1].time as f64 };
        at(end) - at(begin)
    });
    let features = Feature::ALL
        .iter()
        .map(|f| FeatureTotal { feature: *f, seconds: seconds[*f as usize], grams: feature_grams[*f as usize] })
        .filter(|f| f.seconds > 0.0 || f.grams > 0.0)
        .collect();
    Summary {
        plate: plate.number,
        plates,
        dialect: pass.dialect,
        slicer: h.slicer.clone(),
        layers: layers.len() as u32,
        stated_layers: h.layers,
        seconds: times.seconds,
        seconds_source: times.source,
        playback_seconds: playback,
        planner_seconds: times.planner,
        marks: times.marks,
        stale_marks: times.stale_marks,
        time_scale: times.time_scale,
        time_disagreement: times.time_disagreement,
        first_layer_seconds,
        filament,
        grams,
        printer: h.printer.clone().or_else(|| h.printer_preset.clone()),
        nozzle: h.nozzle.first().copied(),
        bed: h.bed.map(|b| Bed { min: [b[0], b[1]], max: [b[2], b[3]], height: h.max_height }),
        sliced_at: plate.sliced_at.clone().or_else(|| h.sliced_at.clone()),
        features,
        build_volume: build_volume(moves, origin, start),
        moves: moves.len(),
    }
}
