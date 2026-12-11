//! What a print draws, arranged once so that any moment of it is a handful of ranges.
//!
//! Every extruding move is a bead. The straight beads are listed block by block (`BLOCK` layers
//! a block) and, within a block, by the layer that buries them, latest first: a bead inside the
//! part (an inner wall, infill) is buried once a later layer lays solid plastic over it and
//! around it, and from then on nothing outside the part can see it. A moment's frame draws, for
//! each block below the one printing, the listed beads not yet buried (a prefix of the block),
//! and for the block printing every move up to the moment, in order. Arcs and travel have lists
//! of their own, in move order, drawn as prefixes. Nothing is rebuilt while scrubbing or playing.

use bomcad_print::{Feature, Toolpath, flags};
use std::ops::Range;

/// Layers per block.
pub const BLOCK: u32 = 16;
/// A bead that nothing buries.
pub const NEVER: u16 = u16::MAX;
/// The side of a cell of the grid burial is worked out on, mm.
const CELL: f64 = 0.5;
/// How far around a bead the plastic above must reach for the bead to count as buried, mm: a
/// view slanting in under the edge of a solid layer meets the walls before it gets this far.
const MARGIN: f64 = 1.0;
/// How far past its half width a solid bead counts as covering a cell's centre, mm: neighbouring
/// lines of a solid layer meet at most half a line width from either.
const REACH: f64 = 0.05;
/// Sparse infill further than this below the layer printing is not drawn, mm: it is seen only
/// down the open cells of the infill above it, and from no ordinary view that far down.
const DEEP: f32 = 10.0;
/// An arc is drawn in pieces of at most this many degrees.
const ARC_STEP_DEG: f64 = 7.5;

/// Features a later layer can bury: those that lie inside the part's outer walls.
fn buriable(f: Feature) -> bool {
    matches!(
        f,
        Feature::InnerWall | Feature::Infill | Feature::SolidInfill
    )
}

/// Features that bury what lies under them: the part's solid plastic.
fn solid(f: Feature) -> bool {
    matches!(
        f,
        Feature::OuterWall
            | Feature::InnerWall
            | Feature::SolidInfill
            | Feature::TopSurface
            | Feature::BottomSurface
    )
}

/// One block of listed beads.
#[derive(Clone, Debug)]
pub struct Block {
    /// The block's beads in `Plan::listed`: its other beads, then from `infill` its sparse infill.
    pub listed: Range<u32>,
    pub infill: u32,
    /// The top of the block's last layer, mm.
    pub top: f32,
    /// The block's first move.
    pub first_move: u32,
}

/// The draw lists of one plate and what is needed to pick a moment's ranges out of them.
pub struct Plan {
    /// Straight bead moves, block by block, latest burial first; taken when they are uploaded.
    pub listed: Vec<u32>,
    /// The layer that buries each listed bead (`NEVER` for none): one for each listed bead.
    pub buried_by: Vec<u16>,
    pub blocks: Vec<Block>,
    /// The arcs: their move, centre and sweep, as the shader reads them.
    pub arcs: Vec<[u32; 4]>,
    /// Each arc's first piece in `pieces`, and the total last.
    pub arc_pieces: Vec<u32>,
    /// Arc pieces in move order: the arc, and the piece's number and the arc's count of pieces.
    pub pieces: Vec<[u32; 2]>,
    /// Moves that travel (move the nozzle without depositing), in order.
    pub travels: Vec<u32>,
    /// Each move's end time, seconds.
    pub times: Vec<f32>,
    /// Each layer's first move; layer `n` is `layer_first[n - 1]`.
    pub layer_first: Vec<u32>,
    /// Each layer's top, mm.
    pub layer_z: Vec<f32>,
    /// Where the extruding moves lie, mm.
    pub low: [f64; 3],
    pub high: [f64; 3],
    /// Where the extruding moves of the print itself lie, the printer's own purge and prime
    /// lines (custom moves) left out, mm; empty when there are none.
    pub printed_low: [f64; 3],
    pub printed_high: [f64; 3],
    /// The speeds the beads mostly move at, slowest and fastest, mm/s.
    pub speeds: [f32; 2],
    /// Which groups have any move.
    pub groups: u32,
}

/// What one frame draws: ranges of the lists, and the move drawn in part.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawn {
    /// Ranges of `Plan::listed`.
    pub listed: Vec<Range<u32>>,
    /// Moves drawn as they are, in order (the block printing).
    pub direct: Range<u32>,
    /// A prefix of `Plan::pieces`.
    pub pieces: u32,
    /// A prefix of `Plan::travels`.
    pub travels: u32,
    /// The move in progress and how much of it is drawn, 0 to 1.
    pub partial: Option<(u32, f32)>,
    /// The layer the moment is in: 0 before the first.
    pub layer: u32,
}

/// The moment a frame shows: everything up to `moves` moves (and part of the next), or
/// through the end of layer `n`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Moment {
    Seconds(f64),
    Layer(u32),
    End,
}

impl Plan {
    pub fn new(tp: &Toolpath) -> Plan {
        let moves = &tp.moves;
        let point = |i: usize| -> [f64; 3] { if i == 0 { tp.start } else { tp.point(i - 1) } };
        let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let (mut printed_low, mut printed_high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let mut groups = 0u32;
        let mut speeds: Vec<f32> = Vec::new();
        let mut travels = Vec::new();
        for (i, m) in moves.iter().enumerate() {
            let group = crate::palette::Group::of(m.feature());
            if bead(m) {
                groups |= group.bit();
                let (a, b) = (point(i), tp.point(i));
                for axis in 0..3 {
                    low[axis] = low[axis].min(a[axis]).min(b[axis]);
                    high[axis] = high[axis].max(a[axis]).max(b[axis]);
                }
                if m.feature() != Feature::Custom {
                    for axis in 0..3 {
                        printed_low[axis] = printed_low[axis].min(a[axis]).min(b[axis]);
                        printed_high[axis] = printed_high[axis].max(a[axis]).max(b[axis]);
                    }
                }
                if i % 7 == 0 {
                    let seconds = m.time - if i == 0 { 0.0 } else { moves[i - 1].time };
                    let length =
                        ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2))
                            .sqrt();
                    if seconds > 0.0 && length > 0.0 {
                        speeds.push((length / seconds as f64) as f32);
                    }
                }
            } else if travel(m) {
                let (a, b) = (point(i), tp.point(i));
                if a[0] != b[0] || a[1] != b[1] || a[2] != b[2] {
                    groups |= crate::palette::Group::Travel.bit();
                    travels.push(i as u32);
                }
            }
        }
        speeds.sort_by(f32::total_cmp);
        let speeds = match speeds.len() {
            0 => [0.0, 1.0],
            n => [
                speeds[n / 50],
                speeds[n - 1 - n / 50].max(speeds[n / 50] + 1.0),
            ],
        };

        let buried = burials(tp, low, high);
        let block_count = (tp.layers.len() as u32 / BLOCK + 1) as usize;
        let listable = |m: &bomcad_print::Move| bead(m) && m.flags & flags::ARC == 0;
        let mut starts = vec![0u32; block_count + 1];
        for m in moves.iter().filter(|m| listable(m)) {
            starts[(m.layer as u32 / BLOCK) as usize + 1] += 1;
        }
        for b in 0..block_count {
            starts[b + 1] += starts[b];
        }
        let mut listed = vec![0u32; starts[block_count] as usize];
        let mut next = starts.clone();
        for (i, m) in moves.iter().enumerate().filter(|(_, m)| listable(m)) {
            let b = (m.layer as u32 / BLOCK) as usize;
            listed[next[b] as usize] = i as u32;
            next[b] += 1;
        }
        let mut blocks = Vec::with_capacity(block_count);
        for b in 0..block_count {
            let range = starts[b]..starts[b + 1];
            let slice = &mut listed[range.start as usize..range.end as usize];
            let sparse = |i: u32| moves[i as usize].feature() == Feature::Infill;
            slice.sort_by_key(|&i| (sparse(i), std::cmp::Reverse(buried[i as usize])));
            let infill = range.start + slice.partition_point(|&i| !sparse(i)) as u32;
            let last_layer = ((b as u32 + 1) * BLOCK).min(tp.layers.len() as u32);
            let top = last_layer
                .checked_sub(1)
                .and_then(|l| tp.layers.get(l as usize))
                .map_or(0.0, |l| l.z);
            let first_layer = b as u32 * BLOCK;
            let first_move = if first_layer == 0 {
                0
            } else {
                tp.layers
                    .get(first_layer as usize - 1)
                    .map_or(moves.len() as u32, |l| l.first)
            };
            blocks.push(Block {
                listed: range,
                infill,
                top,
                first_move,
            });
        }
        let buried_by = listed.iter().map(|&i| buried[i as usize]).collect();
        drop(buried);

        let mut arcs = Vec::with_capacity(tp.arcs.len());
        let mut arc_pieces = Vec::with_capacity(tp.arcs.len() + 1);
        let mut pieces = Vec::new();
        for arc in tp.arcs.iter().filter(|a| bead(&moves[a.index as usize])) {
            let n = ((arc.sweep.abs() as f64).to_degrees() / ARC_STEP_DEG)
                .ceil()
                .clamp(1.0, 96.0) as u32;
            arc_pieces.push(pieces.len() as u32);
            let slot = arcs.len() as u32;
            arcs.push([
                arc.index,
                arc.centre[0].to_bits(),
                arc.centre[1].to_bits(),
                arc.sweep.to_bits(),
            ]);
            pieces.extend((0..n).map(|j| [slot, j | n << 16]));
        }
        arc_pieces.push(pieces.len() as u32);

        Plan {
            listed,
            buried_by,
            blocks,
            arcs,
            arc_pieces,
            pieces,
            travels,
            times: moves.iter().map(|m| m.time).collect(),
            layer_first: tp.layers.iter().map(|l| l.first).collect(),
            layer_z: tp.layers.iter().map(|l| l.z).collect(),
            low,
            high,
            printed_low,
            printed_high,
            speeds,
            groups,
        }
    }

    /// The moves `moment` has finished, the move in progress with how much of it is done, and
    /// the layers finished.
    fn place(&self, moment: Moment) -> (u32, Option<(u32, f32)>, u32) {
        let count = self.times.len() as u32;
        match moment {
            Moment::End => (count, None, self.layer_first.len() as u32),
            Moment::Layer(n) => {
                let n = n.min(self.layer_first.len() as u32);
                let end = self.layer_first.get(n as usize).map_or(count, |&f| f);
                (end, None, n)
            }
            Moment::Seconds(t) => {
                let done = self.times.partition_point(|&m| (m as f64) <= t) as u32;
                if done >= count {
                    return (count, None, self.layer_first.len() as u32);
                }
                let begun = if done == 0 {
                    0.0
                } else {
                    self.times[done as usize - 1] as f64
                };
                let span = self.times[done as usize] as f64 - begun;
                let fraction = if span > 0.0 {
                    ((t - begun) / span).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                let layer = self.layer_of(done);
                (done, Some((done, fraction)), layer.saturating_sub(1))
            }
        }
    }

    /// The layer move `index` belongs to: 0 before the first.
    pub fn layer_of(&self, index: u32) -> u32 {
        self.layer_first.partition_point(|&f| f <= index) as u32
    }

    /// The layer `moment` shows printing, or the last layer it shows whole.
    pub fn layer_at(&self, moment: Moment) -> u32 {
        match self.place(moment) {
            (_, Some((index, _)), _) => self.layer_of(index),
            (_, None, finished) => finished,
        }
    }

    /// When the print reaches `moment`, seconds.
    pub fn seconds_at(&self, moment: Moment) -> f64 {
        match moment {
            Moment::Seconds(t) => t.clamp(0.0, self.end()),
            _ => match self.place(moment).0 {
                0 => 0.0,
                done => self.times[done as usize - 1] as f64,
            },
        }
    }

    /// When the last move ends, seconds.
    pub fn end(&self) -> f64 {
        self.times.last().map_or(0.0, |&t| t as f64)
    }

    /// The layers in the print.
    pub fn layers(&self) -> u32 {
        self.layer_first.len() as u32
    }

    /// What a frame at `moment` draws. With `everything`, no bead is left out for being buried.
    pub fn drawn(&self, moment: Moment, everything: bool) -> Drawn {
        let (done, partial, finished) = self.place(moment);
        let upto = partial.map_or(done, |(i, _)| i + 1);
        let printing = partial.map_or(finished, |(i, _)| self.layer_of(i));
        let current = (printing / BLOCK).min(self.blocks.len() as u32 - 1);
        let mut listed = Vec::new();
        let deep = self
            .layer_z
            .get(printing.saturating_sub(1) as usize)
            .map_or(f32::NEG_INFINITY, |z| z - DEEP);
        for block in &self.blocks[..current as usize] {
            let mut part = |range: Range<u32>| {
                let alive = if everything {
                    range.len()
                } else {
                    self.buried_by[range.start as usize..range.end as usize]
                        .partition_point(|&c| c as u32 > finished)
                };
                if alive > 0 {
                    listed.push(range.start..range.start + alive as u32);
                }
            };
            part(block.listed.start..block.infill);
            if everything || block.top >= deep {
                part(block.infill..block.listed.end);
            }
        }
        let direct = self.blocks[current as usize].first_move.min(upto)..upto;
        let arcs_before = self.arcs.partition_point(|a| a[0] < upto);
        let pieces = self.arc_pieces[arcs_before];
        let travels = self.travels.partition_point(|&i| i < upto) as u32;
        Drawn {
            listed,
            direct,
            pieces,
            travels,
            partial,
            layer: printing,
        }
    }
}

/// A move that lays down a bead.
pub fn bead(m: &bomcad_print::Move) -> bool {
    m.flags & flags::EXTRUDE != 0 && m.width > 0 && m.height > 0
}

/// A move that carries the nozzle without depositing.
fn travel(m: &bomcad_print::Move) -> bool {
    m.flags & (flags::EXTRUDE | flags::WAIT) == 0
}

/// The grid burial is worked out on: cells of `CELL` mm over the print's footprint.
struct Grid {
    x0: f64,
    y0: f64,
    nx: usize,
    ny: usize,
}

impl Grid {
    /// Calls `each` with every cell whose centre lies within `r` of the segment `a`–`b`.
    fn cells(&self, a: [f64; 2], b: [f64; 2], r: f64, mut each: impl FnMut(usize) -> bool) -> bool {
        let to = |v: f64, v0: f64| (v - v0) / CELL - 0.5;
        let (ax, ay, bx, by) = (
            to(a[0], self.x0),
            to(a[1], self.y0),
            to(b[0], self.x0),
            to(b[1], self.y0),
        );
        let r = r / CELL;
        let (dx, dy) = (bx - ax, by - ay);
        let l2 = dx * dx + dy * dy;
        let row_lo = (ay.min(by) - r).ceil().max(0.0) as i64;
        let row_hi = (ay.max(by) + r).floor().min(self.ny as f64 - 1.0) as i64;
        for row in row_lo..=row_hi {
            let y = row as f64;
            let (t0, t1) = if dy.abs() < 1e-12 {
                if (ay - y).abs() > r {
                    continue;
                } else {
                    (0.0, 1.0)
                }
            } else {
                let (u, v) = ((y - r - ay) / dy, (y + r - ay) / dy);
                (u.min(v).max(0.0), u.max(v).min(1.0))
            };
            if t0 > t1 {
                continue;
            }
            let (xa, xb) = (ax + dx * t0, ax + dx * t1);
            let col_lo = (xa.min(xb) - r).ceil().max(0.0) as i64;
            let col_hi = (xa.max(xb) + r).floor().min(self.nx as f64 - 1.0) as i64;
            for col in col_lo..=col_hi {
                let x = col as f64;
                let t = if l2 > 0.0 {
                    (((x - ax) * dx + (y - ay) * dy) / l2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (ex, ey) = (ax + dx * t - x, ay + dy * t - y);
                if ex * ex + ey * ey <= r * r && !each(row as usize * self.nx + col as usize) {
                    return false;
                }
            }
        }
        true
    }
}

/// The layer that buries each move (`NEVER` for a move that is not a buriable bead, or that no
/// layer buries): the first later layer whose solid plastic covers every cell within `MARGIN`
/// of the bead. Works down from the top layer, keeping for each cell the lowest solid layer
/// above so far.
fn burials(tp: &Toolpath, low: [f64; 3], high: [f64; 3]) -> Vec<u16> {
    let mut buried = vec![NEVER; tp.moves.len()];
    if low[0] > high[0] {
        return buried;
    }
    let pad = MARGIN + 2.0 * CELL;
    let grid = Grid {
        x0: low[0] - pad,
        y0: low[1] - pad,
        nx: ((high[0] - low[0] + 2.0 * pad) / CELL).ceil() as usize + 1,
        ny: ((high[1] - low[1] + 2.0 * pad) / CELL).ceil() as usize + 1,
    };
    let mut lid = vec![NEVER; grid.nx * grid.ny];
    let xy = |p: [f64; 3]| [p[0], p[1]];
    let start = |i: usize| if i == 0 { tp.start } else { tp.point(i - 1) };
    for n in (1..=tp.layers.len()).rev() {
        let range = tp.layer_moves(n as u32).expect("a layer of the toolpath");
        for i in range.clone() {
            let m = &tp.moves[i];
            if !bead(m) || m.flags & flags::ARC != 0 || !buriable(m.feature()) {
                continue;
            }
            let r = m.width as f64 / 200.0 + MARGIN;
            let mut by = 0u16;
            let covered = grid.cells(xy(start(i)), xy(tp.point(i)), r, |cell| {
                by = by.max(lid[cell]);
                lid[cell] != NEVER
            });
            if covered {
                buried[i] = by;
            }
        }
        for i in range {
            let m = &tp.moves[i];
            if !bead(m) || m.flags & flags::ARC != 0 || !solid(m.feature()) {
                continue;
            }
            grid.cells(
                xy(start(i)),
                xy(tp.point(i)),
                m.width as f64 / 200.0 + REACH,
                |cell| {
                    lid[cell] = n as u16;
                    true
                },
            );
        }
    }
    buried
}
