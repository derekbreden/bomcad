//! The compact move store: one 16-byte record per move in time order, arcs beside it, and the
//! index of each layer's first move, laid out for a renderer to upload as they are.
//!
//! `Toolpath::moves` is a `Vec<Move>` in time order: everything up to time `t` is the prefix
//! `moves[..toolpath.moves_until(t)]`, found by binary search on `time`.
//!
//! One move is 16 bytes, `repr(C)`, little-endian, 4-byte aligned:
//!
//! | Offset | Size | Field | Meaning |
//! | --- | --- | --- | --- |
//! | 0 | 4 | `time: f32` | Seconds from the start of the print at which the move ends. Non-decreasing. |
//! | 4 | 6 | `end: [u16; 3]` | End point, X Y Z, in hundredths of a millimetre from `Toolpath::origin`. |
//! | 10 | 2 | `layer: u16` | 0 before the first layer, then 1, 2, ... |
//! | 12 | 1 | `width: u8` | Bead width, hundredths of a millimetre (up to 2.55 mm); 0 if the move deposits nothing. |
//! | 13 | 1 | `height: u8` | Bead height, hundredths of a millimetre; 0 if the move deposits nothing. |
//! | 14 | 1 | `kind: u8` | Low four bits: the feature (table below). High four bits: the tool, 0 to 15. |
//! | 15 | 1 | `flags: u8` | Bits below. |
//!
//! A move starts where the previous one ends; the first starts at `Toolpath::start` (mm). A point
//! in millimetres is `origin + end / 100` (`dequantise`); `origin` is a whole number of hundredths,
//! so the round trip is exact to 0.01 mm. The span along each axis is 655.35 mm; a toolpath wider
//! than that is refused.
//!
//! Feature values: 0 `outer_wall`, 1 `inner_wall`, 2 `infill`, 3 `solid_infill`, 4 `top_surface`,
//! 5 `bottom_surface`, 6 `bridge`, 7 `overhang`, 8 `support`, 9 `support_interface`,
//! 10 `skirt_brim`, 11 `prime_tower`, 12 `ironing`, 13 `travel`, 14 `wipe`, 15 `custom`.
//!
//! Flags: 1 `EXTRUDE` (deposits filament), 2 `ARC`, 4 `RETRACT`, 8 `UNRETRACT`, 16 `WAIT` (stands
//! still for its duration), 32 `TOOL_CHANGE` (the first move on a new tool).
//!
//! **Arcs.** An arc stays one move. `Toolpath::arcs` holds, in move order, 16 bytes per arc:
//! `index: u32` (the move), `centre: [f32; 2]` (mm, absolute, not quantised), `sweep: f32`
//! (radians, counter-clockwise positive; ±2π·n for full turns). The arc runs from the move's start
//! to its end around the centre through the sweep, with Z rising linearly. Quantising the ends can
//! leave the start and end radii a few micrometres apart; interpolate the radius along the sweep.
//!
//! **Layers.** `Toolpath::layers[n - 1]` is layer `n`: `first: u32` (its first move), `z: f32` (its
//! top, mm), `height: f32` (its thickness, mm). Layer `n`'s moves run to the next layer's `first`.
//! `layer_moves(n)`, `layer_at(t)` and `layer_seconds(n)` look these up.
//!
//! # Drawing it
//!
//! - Upload `moves` as one instance buffer; draw instance `i` as a segment from instance `i - 1`'s
//!   end (or `start`) to its own end. Moves with `width == 0` are travel, retraction or waits:
//!   thin lines or nothing.
//! - For playback at time `t`, draw instances `0..moves_until(t)` whole, and the next one partly:
//!   the fraction `(t - time[i-1]) / (time[i] - time[i-1])` of its length.
//! - A layer slider at layer `n` draws instances `0..layer_moves(n).end`.
//! - Colour by feature or tool from `kind`; by height from `layer` or Z; by speed as the move's
//!   length over its duration (the average speed the head moved at, including acceleration; the
//!   commanded feed is not stored); by filament from the tool.
//! - Flagged `ARC` instances take their shape from `arcs`, looked up by `index` (both are in move
//!   order).
use anyhow::{Result, bail};
use serde::Serialize;

/// Hundredths of a millimetre per quantised coordinate unit.
pub const UNITS_PER_MM: f64 = 100.0;

/// What a move lays down, one enum for every slicer's feature names. The discriminant is the
/// value stored in a move's `kind` byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Feature {
    OuterWall = 0,
    InnerWall = 1,
    Infill = 2,
    SolidInfill = 3,
    TopSurface = 4,
    BottomSurface = 5,
    Bridge = 6,
    Overhang = 7,
    Support = 8,
    SupportInterface = 9,
    SkirtBrim = 10,
    PrimeTower = 11,
    Ironing = 12,
    Travel = 13,
    Wipe = 14,
    Custom = 15,
}

impl Feature {
    /// Every feature, in discriminant order.
    pub const ALL: [Feature; 16] = [
        Feature::OuterWall,
        Feature::InnerWall,
        Feature::Infill,
        Feature::SolidInfill,
        Feature::TopSurface,
        Feature::BottomSurface,
        Feature::Bridge,
        Feature::Overhang,
        Feature::Support,
        Feature::SupportInterface,
        Feature::SkirtBrim,
        Feature::PrimeTower,
        Feature::Ironing,
        Feature::Travel,
        Feature::Wipe,
        Feature::Custom,
    ];

    /// The feature a slicer's feature comment names (Bambu Studio and OrcaSlicer `Outer wall`,
    /// PrusaSlicer `External perimeter`, Cura `WALL-OUTER`, ...); anything else is `Custom`.
    pub fn named(name: &str) -> Feature {
        let name = name.trim().to_ascii_lowercase();
        match name.as_str() {
            "outer wall" | "external perimeter" | "wall-outer" => Feature::OuterWall,
            "inner wall" | "perimeter" | "wall-inner" => Feature::InnerWall,
            "sparse infill" | "internal infill" | "fill" => Feature::Infill,
            "internal solid infill"
            | "solid infill"
            | "gap infill"
            | "gap fill"
            | "floating vertical shell"
            | "skin" => Feature::SolidInfill,
            "top surface" | "top solid infill" => Feature::TopSurface,
            "bottom surface" | "bottom solid infill" => Feature::BottomSurface,
            "bridge" | "internal bridge" | "bridge infill" | "internal bridge infill" => Feature::Bridge,
            "overhang wall" | "overhang perimeter" => Feature::Overhang,
            "support" | "support material" | "support transition" | "support-infill" => Feature::Support,
            "support interface"
            | "support material interface"
            | "support-interface"
            | "support-roof"
            | "support-bottom" => Feature::SupportInterface,
            "skirt" | "brim" | "skirt/brim" => Feature::SkirtBrim,
            "prime tower" | "wipe tower" | "prime-tower" => Feature::PrimeTower,
            "ironing" => Feature::Ironing,
            _ => Feature::Custom,
        }
    }

    pub fn from_index(index: u8) -> Feature {
        Feature::ALL[(index & 0x0f) as usize]
    }
}

/// Move flags, bits of `Move::flags`.
pub mod flags {
    /// The move deposits filament: it advances the extruder while the nozzle moves.
    pub const EXTRUDE: u8 = 1;
    /// The move is an arc; its centre and sweep are in `Toolpath::arcs`.
    pub const ARC: u8 = 2;
    /// The extruder pulls filament back (a negative extruder move, or firmware `G10`).
    pub const RETRACT: u8 = 4;
    /// The extruder pushes filament back after a retraction, without moving the nozzle.
    pub const UNRETRACT: u8 = 8;
    /// The nozzle stands still: a dwell, homing, a heating wait or time the slicer counts with no
    /// motion here.
    pub const WAIT: u8 = 16;
    /// The first record after a tool change; its tool is the new tool.
    pub const TOOL_CHANGE: u8 = 32;
}

/// One move: 16 bytes, `repr(C)`, little-endian on every platform bomcad builds for.
///
/// A move starts where the previous one ended (`Toolpath::start` for the first) and ends at
/// `end`, quantised to 0.01 mm from `Toolpath::origin`. It ends `time` seconds into the print.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Move {
    /// Seconds from the start of the print at which this move ends.
    pub time: f32,
    /// End point in hundredths of a millimetre from `Toolpath::origin`.
    pub end: [u16; 3],
    /// Layer number: 0 before the first layer, then 1, 2, ...
    pub layer: u16,
    /// Bead width in hundredths of a millimetre; 0 for a move that deposits nothing.
    pub width: u8,
    /// Bead height in hundredths of a millimetre; 0 for a move that deposits nothing.
    pub height: u8,
    /// Low four bits: the `Feature`. High four bits: the tool (0 to 15).
    pub kind: u8,
    /// `flags` bits.
    pub flags: u8,
}

const _: () = assert!(std::mem::size_of::<Move>() == 16);

impl Move {
    pub fn feature(&self) -> Feature {
        Feature::from_index(self.kind)
    }

    pub fn tool(&self) -> u8 {
        self.kind >> 4
    }

    pub fn extrudes(&self) -> bool {
        self.flags & flags::EXTRUDE != 0
    }
}

/// An arc move's shape: 16 bytes. The arc runs from the previous move's end to its own end
/// around `centre` (millimetres, not quantised) through `sweep` radians, counter-clockwise
/// positive, with Z rising linearly along it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ArcMove {
    /// Index of the move in `Toolpath::moves`.
    pub index: u32,
    pub centre: [f32; 2],
    pub sweep: f32,
}

/// Where a layer starts in the store.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Layer {
    /// Index of the layer's first move.
    pub first: u32,
    /// The height of the layer's top, mm.
    pub z: f32,
    /// The layer's thickness, mm.
    pub height: f32,
}

/// Quantises points onto the store's grid, moving the grid's origin when a point falls outside
/// the 655.35 mm a `u16` spans.
pub(crate) struct Grid {
    /// Origin in hundredths of a millimetre.
    pub origin: [i64; 3],
    low: [i64; 3],
    high: [i64; 3],
    started: bool,
}

const SPAN: i64 = u16::MAX as i64;
const MARGIN: i64 = 2_000;
const AXES: [char; 3] = ['X', 'Y', 'Z'];

impl Grid {
    pub fn new() -> Grid {
        Grid { origin: [0; 3], low: [i64::MAX; 3], high: [i64::MIN; 3], started: false }
    }

    pub fn origin_mm(&self) -> [f64; 3] {
        self.origin.map(|o| o as f64 / UNITS_PER_MM)
    }

    /// The point's grid coordinates. When it falls outside the current span, the origin moves and
    /// `moves` already stored are shifted to it.
    pub fn quantise(&mut self, point: [f64; 3], moves: &mut [Move]) -> Result<[u16; 3]> {
        let units = point.map(|v| (v * UNITS_PER_MM).round() as i64);
        if !self.started {
            self.started = true;
            self.origin = [units[0] - 10_000, units[1] - 10_000, units[2].min(0) - 1_000];
        }
        for axis in 0..3 {
            let u = units[axis];
            self.low[axis] = self.low[axis].min(u);
            self.high[axis] = self.high[axis].max(u);
            if u < self.origin[axis] || u > self.origin[axis] + SPAN {
                if self.high[axis] - self.low[axis] > SPAN {
                    bail!(
                        "the toolpath spans {:.2} mm along {}, more than the 655.35 mm the move store holds",
                        (self.high[axis] - self.low[axis]) as f64 / UNITS_PER_MM,
                        AXES[axis]
                    );
                }
                let origin = if u < self.origin[axis] {
                    (u - MARGIN).max(self.high[axis] - SPAN)
                } else {
                    (u + MARGIN - SPAN).min(self.low[axis])
                };
                let shift = self.origin[axis] - origin;
                for m in moves.iter_mut() {
                    m.end[axis] = (m.end[axis] as i64 + shift) as u16;
                }
                self.origin[axis] = origin;
            }
        }
        Ok(std::array::from_fn(|axis| (units[axis] - self.origin[axis]) as u16))
    }
}

/// A grid coordinate back in millimetres.
pub fn dequantise(origin: [f64; 3], end: [u16; 3]) -> [f64; 3] {
    std::array::from_fn(|axis| ((origin[axis] * UNITS_PER_MM).round() + end[axis] as f64) / UNITS_PER_MM)
}

/// A bead dimension in hundredths of a millimetre, clamped to what a byte holds.
pub(crate) fn bead(mm: f64) -> u8 {
    (mm * UNITS_PER_MM).round().clamp(0.0, 255.0) as u8
}
