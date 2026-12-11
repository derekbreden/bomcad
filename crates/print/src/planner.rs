//! The motion planner: trapezoid velocity profiles with junction limits, run as a stream. A move
//! leaves the planner as soon as no later move can change its speeds, so the planner holds a short
//! window of moves, never the print.
use crate::store::{ArcMove, Grid, Move};
use anyhow::Result;
use serde::Serialize;
use std::collections::VecDeque;

/// The machine's limits for X, Y, Z and E, and its accelerations by kind of move.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Limits {
    /// Maximum acceleration per axis, mm/s² (`M201`).
    pub acceleration: [f64; 4],
    /// Maximum speed per axis, mm/s (`M203`).
    pub speed: [f64; 4],
    /// Largest instantaneous speed change per axis at a corner, mm/s (`M205`).
    pub jerk: [f64; 4],
    /// Acceleration for moves that extrude, mm/s² (`M204 P`, or `S`).
    pub extruding: f64,
    /// Acceleration for moves that do not extrude, mm/s² (`M204 T`, or `S`).
    pub travel: f64,
    /// Acceleration for extruder-only moves, mm/s² (`M204 R`).
    pub retracting: f64,
}

impl Limits {
    /// The limits used for any value a file does not state: a modest desktop printer's.
    pub const NEUTRAL: Limits = Limits {
        acceleration: [3000.0, 3000.0, 200.0, 5000.0],
        speed: [500.0, 500.0, 20.0, 100.0],
        jerk: [10.0, 10.0, 0.4, 5.0],
        extruding: 3000.0,
        travel: 3000.0,
        retracting: 3000.0,
    };
}

/// One move handed to the planner.
pub(crate) struct Segment {
    /// The record to store; the planner fills in its time.
    pub record: Move,
    pub end: [f64; 3],
    /// Path length in mm (the extruder's travel for an extruder-only move).
    pub length: f64,
    /// Highest speed the move may reach, mm/s.
    pub cruise: f64,
    pub acceleration: f64,
    /// Direction at the start and end, X, Y, Z and E per mm of path.
    pub unit_in: [f64; 4],
    pub unit_out: [f64; 4],
    /// Length of the move's projection onto the bed, mm.
    pub length_xy: f64,
    /// For a move that stands still: how long it takes.
    pub dwell: Option<f64>,
    pub arc: Option<([f64; 2], f64)>,
}

struct Pending {
    segment: Segment,
    /// Highest speed allowed at the junction before this move.
    cap: f64,
}

struct Previous {
    unit_out: [f64; 4],
    cruise: f64,
    acceleration: f64,
    length_xy: f64,
    stops: bool,
}

/// What the planner has produced: the moves in time order, arcs, and the clock.
pub(crate) struct Timeline {
    pub moves: Vec<Move>,
    pub arcs: Vec<ArcMove>,
    pub grid: Grid,
    pub clock: f64,
}

pub(crate) struct Planner {
    pub limits: Limits,
    pending: VecDeque<Pending>,
    entry: f64,
    previous: Option<Previous>,
    stop_next: bool,
    threshold: usize,
}

const WINDOW: usize = 4096;
const EPSILON: f64 = 1e-12;

impl Planner {
    pub fn new(limits: Limits) -> Planner {
        Planner { limits, pending: VecDeque::new(), entry: 0.0, previous: None, stop_next: false, threshold: WINDOW }
    }

    /// The next junction is a full stop (`M400`, homing, a dwell, a tool change).
    pub fn stop(&mut self) {
        self.stop_next = true;
    }

    pub fn push(&mut self, segment: Segment, out: &mut Timeline) -> Result<()> {
        let still = segment.dwell.is_some();
        let cap = match &self.previous {
            Some(p) if !(p.stops || self.stop_next || still) => junction(p, &segment, &self.limits),
            _ => 0.0,
        };
        self.stop_next = still;
        self.previous = Some(Previous {
            unit_out: segment.unit_out,
            cruise: segment.cruise,
            acceleration: segment.acceleration,
            length_xy: segment.length_xy,
            stops: still,
        });
        self.pending.push_back(Pending { segment, cap });
        if self.pending.len() >= self.threshold {
            self.flush(false, out)?;
        }
        Ok(())
    }

    /// Plans every move still waiting, the last one ending at rest.
    pub fn finish(&mut self, out: &mut Timeline) -> Result<()> {
        self.flush(true, out)
    }

    fn flush(&mut self, end: bool, out: &mut Timeline) -> Result<()> {
        let n = self.pending.len();
        if n == 0 {
            return Ok(());
        }
        let mut speed = vec![0.0; n + 1];
        speed[0] = self.entry;
        let mut settled = if end { n } else { 0 };
        for i in (1..n).rev() {
            let s = &self.pending[i].segment;
            let reach = (speed[i + 1] * speed[i + 1] + 2.0 * s.acceleration * s.length).sqrt();
            let cap = self.pending[i].cap;
            if cap <= reach {
                speed[i] = cap;
                if settled == 0 {
                    settled = i;
                }
            } else {
                speed[i] = reach;
            }
        }
        if settled == 0 {
            self.threshold = n * 2;
            return Ok(());
        }
        for i in 0..settled {
            let s = &self.pending[i].segment;
            let reach = (speed[i] * speed[i] + 2.0 * s.acceleration * s.length).sqrt();
            speed[i + 1] = speed[i + 1].min(reach);
        }
        for (i, pending) in self.pending.drain(..settled).enumerate() {
            let s = pending.segment;
            out.clock += match s.dwell {
                Some(seconds) => seconds,
                None => trapezoid(s.length, speed[i], speed[i + 1], s.cruise, s.acceleration),
            };
            let mut record = s.record;
            record.time = out.clock as f32;
            record.end = out.grid.quantise(s.end, &mut out.moves)?;
            if let Some((centre, sweep)) = s.arc {
                out.arcs.push(ArcMove {
                    index: out.moves.len() as u32,
                    centre: [centre[0] as f32, centre[1] as f32],
                    sweep: sweep as f32,
                });
            }
            out.moves.push(record);
        }
        self.entry = speed[settled];
        self.threshold = WINDOW.max(self.pending.len() + WINDOW);
        Ok(())
    }
}

/// The highest speed through the corner between two moves: no faster than either move's cruise,
/// each axis's speed changing by no more than its jerk limit, and on a shallow corner of a curve
/// drawn as short lines, no faster than the acceleration allows around the curve those lines
/// follow.
fn junction(previous: &Previous, next: &Segment, limits: &Limits) -> f64 {
    let mut cap = previous.cruise.min(next.cruise);
    for axis in 0..4 {
        let change = (next.unit_in[axis] - previous.unit_out[axis]).abs();
        if change > EPSILON {
            cap = cap.min(limits.jerk[axis] / change);
        }
    }
    let (a, b) = (previous.unit_out, next.unit_in);
    let (a_xy, b_xy) = (a[0].hypot(a[1]), b[0].hypot(b[1]));
    if a_xy > 1e-9 && b_xy > 1e-9 {
        let cosine = ((a[0] * b[0] + a[1] * b[1]) / (a_xy * b_xy)).clamp(-1.0, 1.0);
        let sine_half = ((1.0 - cosine) / 2.0).max(0.0).sqrt();
        if sine_half > 1e-5 && sine_half < 0.25 {
            let radius = previous.length_xy.min(next.length_xy) / (2.0 * sine_half);
            cap = cap.min((previous.acceleration.min(next.acceleration) * radius).sqrt());
        }
    }
    cap
}

/// Seconds to cover `length` mm entering at `entry`, leaving at `exit`, accelerating and braking
/// at `acceleration` up to at most `cruise`.
pub fn trapezoid(length: f64, entry: f64, exit: f64, cruise: f64, acceleration: f64) -> f64 {
    if length <= 0.0 {
        return 0.0;
    }
    let peak = cruise.min((acceleration * length + (entry * entry + exit * exit) / 2.0).sqrt()).max(entry.max(exit));
    let accelerating = (peak * peak - entry * entry) / (2.0 * acceleration);
    let braking = (peak * peak - exit * exit) / (2.0 * acceleration);
    (peak - entry) / acceleration + (peak - exit) / acceleration + (length - accelerating - braking).max(0.0) / peak
}
