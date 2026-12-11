//! Calibration: the planner times every move; the slicer's progress marks say when the print
//! passes each of them. Between two marks the planner's times are mapped onto the slicer's, so
//! playback agrees with the slicer at every mark and keeps the planner's proportions in between.
use crate::store::{Move, flags};
use serde::Serialize;

/// A point where the slicer says how far into the print it is.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Mark {
    /// The number of moves before the mark: the mark sits just before move `first`.
    pub first: u32,
    /// Seconds into the print by the planner alone.
    pub planner: f64,
    /// Seconds into the print by the slicer.
    pub slicer: f64,
}

/// A progress mark as the G-code states it, before the print's total is known.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Stated {
    /// `M73 P<percent> R<minutes remaining>`; either may be absent.
    Progress { first: u32, percent: Option<f64>, remaining: Option<f64> },
    /// Seconds elapsed, as Cura's `;TIME_ELAPSED:` states it.
    Elapsed { first: u32, seconds: f64 },
}

/// The seconds into the print each stated mark stands for, in order, strictly increasing.
///
/// `M73` percentages and remaining minutes are whole numbers rounded down, so a change of
/// `P` to `p` happens when `p` percent of `total` has elapsed, and a change of `R` to `r` when
/// `r + 1` minutes remain. A mark that changes both happens at the later of the two.
pub(crate) fn resolve(stated: &[Stated], total: Option<f64>) -> Vec<(u32, f64)> {
    let mut anchors: Vec<(u32, f64)> = Vec::new();
    let (mut last_percent, mut last_remaining) = (None, None);
    for mark in stated {
        let (first, seconds) = match *mark {
            Stated::Elapsed { first, seconds } => (first, Some(seconds)),
            Stated::Progress { first, percent, remaining } => {
                let Some(total) = total else { continue };
                let mut at: Option<f64> = None;
                if let Some(p) = percent.filter(|p| Some(*p) != last_percent) {
                    at = Some(at.unwrap_or(0.0).max(p / 100.0 * total));
                    last_percent = Some(p);
                }
                if let Some(r) = remaining.filter(|r| Some(*r) != last_remaining) {
                    at = Some(at.unwrap_or(0.0).max(total - (r + 1.0) * 60.0));
                    last_remaining = Some(r);
                }
                (first, at.map(|t| t.clamp(0.0, total)))
            }
        };
        if let Some(seconds) = seconds
            && anchors.last().is_none_or(|&(index, last)| first > index && seconds > last)
        {
            anchors.push((first, seconds));
        }
    }
    anchors
}

/// The anchors as marks, with the planner's time at each; read before calibration.
pub(crate) fn marks(moves: &[Move], anchors: &[(u32, f64)]) -> Vec<Mark> {
    anchors
        .iter()
        .filter(|&&(i, _)| i as usize <= moves.len())
        .map(|&(first, slicer)| {
            let planner = (first as usize).checked_sub(1).map_or(0.0, |i| moves[i].time as f64);
            Mark { first, planner, slicer }
        })
        .collect()
}

/// Rewrites each move's planner time to calibrated time, mark to mark, and returns the marks
/// with both clocks. Moves after the last mark keep the planner's durations.
///
/// Between two marks: when the slicer allows more time than the planner and the stretch holds
/// waits (dwells, heating, homing, tool changes), the moves keep the planner's durations and the
/// waits take the rest; otherwise every move is scaled by the same factor. A stretch the planner
/// gives no time shares the slicer's time equally among its moves.
pub(crate) fn calibrate(moves: &mut [Move], anchors: &[(u32, f64)]) -> Vec<Mark> {
    let marks = marks(moves, anchors);
    let mut from = (0usize, 0.0f64, 0.0f64);
    for mark in &marks {
        let (index, planner_end, slicer) = (mark.first as usize, mark.planner, mark.slicer);
        let (start, planner_start, slicer_start) = from;
        let stretch = &mut moves[start..index];
        let (dp, ds) = (planner_end - planner_start, slicer - slicer_start);
        let waits = stretch.iter().filter(|m| m.flags & flags::WAIT != 0).count();
        if ds >= dp && waits > 0 {
            let extra = (ds - dp) / waits as f64;
            let mut seen = 0usize;
            for m in stretch.iter_mut() {
                if m.flags & flags::WAIT != 0 {
                    seen += 1;
                }
                m.time = (slicer_start + (m.time as f64 - planner_start) + extra * seen as f64) as f32;
            }
        } else if dp > 1e-6 {
            let scale = ds / dp;
            for m in stretch.iter_mut() {
                m.time = (slicer_start + (m.time as f64 - planner_start) * scale) as f32;
            }
        } else if !stretch.is_empty() {
            let count = stretch.len() as f64;
            for (j, m) in stretch.iter_mut().enumerate() {
                m.time = (slicer_start + ds * (j + 1) as f64 / count) as f32;
            }
        }
        from = (index, planner_end, slicer);
    }
    let (start, planner_start, slicer_start) = from;
    for m in &mut moves[start..] {
        m.time = (slicer_start + (m.time as f64 - planner_start)) as f32;
    }
    marks
}
