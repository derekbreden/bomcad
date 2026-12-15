//! Sliced print files: toolpaths, layers, time and filament.
//!
//! Open a `.gcode.3mf` (Bambu Studio, OrcaSlicer) or a plain `.gcode` (those two, PrusaSlicer,
//! Cura) with [`PrintFile::open`], list its plates, and read one into a [`Toolpath`]: every move
//! in time order in a compact store, the index of each layer's first move, and a [`Summary`].
//! A plate is read in one streaming pass straight out of the zip.
//!
//! ```no_run
//! # use bomcad_print::PrintFile;
//! # fn main() -> anyhow::Result<()> {
//! # let (path, seconds) = (std::path::Path::new("print.gcode.3mf"), 600.0);
//! let file = PrintFile::open(path)?;          // lists plates; reads no G-code
//! let toolpath = file.read(1)?;               // one streaming pass over plate 1
//! let drawn = toolpath.moves_until(seconds);  // moves[..drawn] have finished
//! let layer = toolpath.layer_moves(240);      // moves of layer 240
//! # let _ = (drawn, layer);
//! # Ok(())
//! # }
//! ```
//!
//! `PRINT.md` beside this crate describes the formats and the timing; `src/store.rs` describes
//! the store's layout for a renderer.
use anyhow::{Context, Result};
use std::{io::BufRead, ops::Range};

mod container;
mod gcode;
pub mod nc_gcode;
mod planner;
mod recording;
mod store;
mod summary;
mod thumbnail;
mod time;

pub use container::{Member, Plate, PrintFile, SlicedFrom, SourceObject, StatedFilament};
pub use gcode::Dialect;
pub use nc_gcode::{
    CadStalenessCheck, CadStalenessStatus, NcAnalysisOptions, NcProgramAnalysis, NcProgramKind,
    NcToolInfo, NcUnits, is_nc_extension, parse_nc_file, parse_nc_reader, parse_nc_str,
};
pub use planner::{Limits, trapezoid};
pub use recording::read_playback;
pub use store::{ArcMove, Feature, Layer, Move, UNITS_PER_MM, dequantise, flags};
pub use summary::{
    Bed, Bounds, DEFAULT_DENSITY, DEFAULT_DIAMETER, FeatureTotal, Filament, Source, Summary, TimeDisagreement,
    TimeSource,
};
pub use time::Mark;

/// How far a container's stated total may differ from the G-code header's before the marks are
/// stale: written for G-code that was changed after slicing.
const STALE: f64 = 0.01;

/// How far the planner's total may be from a stated total for playback to be scaled onto it
/// when the marks are stale.
const CORRECTION: f64 = 0.10;

/// A plate's toolpath, ready to play back.
#[derive(Debug)]
pub struct Toolpath {
    /// Every move in time order; "everything up to time t" is a prefix.
    pub moves: Vec<Move>,
    /// The arc moves' shapes, in move order.
    pub arcs: Vec<ArcMove>,
    /// Layer `n` (from 1) is `layers[n - 1]`. Moves before the first layer's are layer 0.
    pub layers: Vec<Layer>,
    /// The point move coordinates count from, mm.
    pub origin: [f64; 3],
    /// Where the first move starts, mm.
    pub start: [f64; 3],
    /// The slicer's progress marks (and its total, as the last), with the planner's time at each.
    pub marks: Vec<Mark>,
    /// The points playback is pinned to, from the start of the print: the marks, or when the
    /// marks are stale, the stated total alone (one factor), or nothing (the planner's times).
    pub pins: Vec<Mark>,
    /// The machine limits the planner used (the file's, else `Limits::NEUTRAL`).
    pub limits: Limits,
    pub summary: Summary,
}

impl PrintFile {
    /// Reads plate `number` (from 1) into a toolpath.
    pub fn read(&self, number: u32) -> Result<Toolpath> {
        self.read_watched(number, &mut |_| {})
    }

    /// Reads plate `number` as `read` does, telling `progress` the share of its G-code read so
    /// far, from 0 to 1, after each megabyte.
    pub fn read_watched(&self, number: u32, progress: &mut dyn FnMut(f64)) -> Result<Toolpath> {
        let plate = self.plate(number)?.clone();
        let pass = self.with_gcode(number, |reader, size| {
            gcode::read(Watched { inner: reader, read: 0, told: 0, size, progress }, size)
        })?;
        Toolpath::assemble(pass, &plate, self.plates().len() as u32)
    }
}

/// A G-code stream that counts what is read of it.
struct Watched<'a> {
    inner: &'a mut dyn BufRead,
    read: u64,
    told: u64,
    size: u64,
    progress: &'a mut dyn FnMut(f64),
}

impl std::io::Read for Watched<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(out)?;
        self.consume_counted(n);
        Ok(n)
    }
}

impl BufRead for Watched<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, n: usize) {
        self.inner.consume(n);
        self.consume_counted(n);
    }
}

impl Watched<'_> {
    fn consume_counted(&mut self, n: usize) {
        self.read += n as u64;
        if self.size > 0 && self.read >= self.told + (1 << 20) {
            self.told = self.read;
            (self.progress)((self.read as f64 / self.size as f64).min(1.0));
        }
    }
}

impl Toolpath {
    /// Reads a G-code stream that has no container around it.
    pub fn from_gcode(reader: impl BufRead) -> Result<Toolpath> {
        let pass = gcode::read(reader, 0)?;
        Toolpath::assemble(pass, &Plate { number: 1, ..Plate::default() }, 1)
    }

    fn assemble(mut pass: gcode::Pass, plate: &Plate, plates: u32) -> Result<Toolpath> {
        let origin = pass.timeline.grid.origin_mm();
        let mut moves = std::mem::take(&mut pass.timeline.moves);
        let layers = if pass.marked_layers {
            complete_layers(std::mem::take(&mut pass.layers), &moves, origin)
        } else {
            layers_by_height(&mut moves, origin)?
        };
        let planner = moves.last().map_or(0.0, |m| m.time as f64);
        let first_remaining = pass.marks.iter().find_map(|m| match m {
            time::Stated::Progress { remaining: Some(r), .. } => Some(r * 60.0 + 30.0),
            _ => None,
        });
        let marks_total = pass.header.total_seconds.or(plate.seconds).or(first_remaining);
        let mut anchors = time::resolve(&pass.marks, marks_total);
        if let Some(total) = marks_total
            && !moves.is_empty()
        {
            anchors.retain(|&(_, seconds)| seconds < total);
            anchors.push((moves.len() as u32, total));
        }
        let stale_marks = match (plate.seconds, pass.header.total_seconds) {
            (Some(plate), Some(header)) => (plate - header).abs() > 60.0f64.max(plate * STALE),
            _ => false,
        };
        let marks = time::marks(&moves, &anchors);
        let (mut time_scale, mut time_disagreement) = (None, None);
        let pins = match plate.seconds {
            Some(stated) if stale_marks => {
                if planner > 0.0 && (stated - planner).abs() <= stated * CORRECTION {
                    let factor = stated / planner;
                    for m in &mut moves {
                        m.time = (m.time as f64 * factor) as f32;
                    }
                    if let Some(last) = moves.last_mut() {
                        last.time = stated as f32;
                    }
                    time_scale = Some(factor);
                    vec![Mark { first: moves.len() as u32, planner, slicer: stated }]
                } else {
                    time_disagreement = Some(TimeDisagreement { stated_seconds: stated, toolpath_seconds: planner });
                    Vec::new()
                }
            }
            _ => time::calibrate(&mut moves, &anchors),
        };
        let playback = moves.last().map_or(0.0, |m| m.time as f64);
        let (seconds, source) = match (plate.seconds, pass.header.total_seconds) {
            (Some(s), _) => (s, TimeSource::Plate),
            (None, Some(s)) => (s, TimeSource::Header),
            (None, None) if !marks.is_empty() => (playback, TimeSource::Marks),
            (None, None) => (planner, TimeSource::Planner),
        };
        let times =
            summary::Times { seconds, source, planner, marks: marks.len(), stale_marks, time_scale, time_disagreement };
        let summary = summary::build(&pass, &moves, &layers, plate, plates, times);
        Ok(Toolpath {
            arcs: std::mem::take(&mut pass.timeline.arcs),
            moves,
            layers,
            origin,
            start: pass.start,
            marks,
            pins,
            limits: pass.limits,
            summary,
        })
    }

    /// How many moves have finished `seconds` into the print: the prefix to draw.
    pub fn moves_until(&self, seconds: f64) -> usize {
        self.moves.partition_point(|m| (m.time as f64) <= seconds)
    }

    /// The moves of layer `n` (from 1).
    pub fn layer_moves(&self, n: u32) -> Option<Range<usize>> {
        let i = (n as usize).checked_sub(1)?;
        let layer = self.layers.get(i)?;
        let end = self.layers.get(i + 1).map_or(self.moves.len(), |l| l.first as usize);
        Some(layer.first as usize..end)
    }

    /// The layer being printed `seconds` into the print: 0 before the first layer starts.
    pub fn layer_at(&self, seconds: f64) -> u32 {
        let next = self.moves_until(seconds).min(self.moves.len().saturating_sub(1));
        self.layers.partition_point(|l| l.first as usize <= next) as u32
    }

    /// When playback reaches layer `n` (from 1): the time its first move starts.
    pub fn layer_seconds(&self, n: u32) -> Option<f64> {
        let range = self.layer_moves(n)?;
        Some(self.seconds_before(range.start))
    }

    /// When move `index` starts.
    pub fn seconds_before(&self, index: usize) -> f64 {
        index.checked_sub(1).and_then(|i| self.moves.get(i)).map_or(0.0, |m| m.time as f64)
    }

    /// When move `index` starts by the planner alone, before calibration.
    pub fn planner_seconds_before(&self, index: usize) -> f64 {
        let seconds = self.seconds_before(index);
        let origin = Mark { first: 0, planner: 0.0, slicer: 0.0 };
        let after = self.pins.partition_point(|m| (m.first as usize) <= index);
        let from = after.checked_sub(1).map_or(origin, |i| self.pins[i]);
        match self.pins.get(after) {
            Some(to) if to.slicer > from.slicer => {
                from.planner + (seconds - from.slicer) * (to.planner - from.planner) / (to.slicer - from.slicer)
            }
            _ => from.planner + (seconds - from.slicer),
        }
    }

    /// Where move `index` ends, mm.
    pub fn point(&self, index: usize) -> [f64; 3] {
        dequantise(self.origin, self.moves[index].end)
    }
}

/// Fills in a marked layer's height or thickness where the file's comments did not state them.
fn complete_layers(mut layers: Vec<Layer>, moves: &[Move], origin: [f64; 3]) -> Vec<Layer> {
    let mut below = 0.0f32;
    for i in 0..layers.len() {
        if layers[i].z.is_nan() {
            let end = layers.get(i + 1).map_or(moves.len(), |l| l.first as usize);
            let top = moves[(layers[i].first as usize).min(end)..end]
                .iter()
                .filter(|m| m.extrudes())
                .map(|m| dequantise(origin, m.end)[2] as f32)
                .fold(f32::NAN, f32::max);
            layers[i].z = if top.is_nan() { below } else { top };
        }
        if layers[i].height.is_nan() {
            layers[i].height = layers[i].z - below;
        }
        below = layers[i].z;
    }
    layers
}

/// Layers for a file with no layer comments: a layer starts at each extruding move that ends
/// higher than any extrusion before it.
fn layers_by_height(moves: &mut [Move], origin: [f64; 3]) -> Result<Vec<Layer>> {
    let mut layers: Vec<Layer> = Vec::new();
    let mut top: Option<u16> = None;
    for (i, m) in moves.iter_mut().enumerate() {
        if m.extrudes() && top.is_none_or(|z| m.end[2] > z) {
            top = Some(m.end[2]);
            let z = dequantise(origin, m.end)[2] as f32;
            let below = layers.last().map_or(0.0, |l| l.z);
            layers.push(Layer { first: i as u32, z, height: z - below });
        }
        m.layer =
            u16::try_from(layers.len()).context("more than 65 535 layers; the move store numbers layers in 16 bits")?;
    }
    Ok(layers)
}
