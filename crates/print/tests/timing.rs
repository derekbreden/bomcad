//! The planner against the trapezoid formulas, calibration against the slicer's marks, and
//! lookups by time and by layer.
use bomcad_print::{TimeSource, Toolpath, flags};

fn read(text: &str) -> Toolpath {
    Toolpath::from_gcode(text.as_bytes()).unwrap()
}

/// X and Y: 1000 mm/s² everywhere, 500 mm/s top speed, 10 mm/s jerk.
const LIMITS: &str =
    "M201 X1000 Y1000 Z100 E1000\nM203 X500 Y500 Z10 E100\nM204 P1000 T1000 R1000\nM205 X10 Y10 Z.4 E5\n";

/// Seconds to cover `length` from `entry` to `exit`, accelerating at `a` up to `cruise`.
fn trapezoid(length: f64, entry: f64, exit: f64, cruise: f64, a: f64) -> f64 {
    let peak = cruise.min((a * length + (entry * entry + exit * exit) / 2.0).sqrt());
    let accelerating = (peak * peak - entry * entry) / (2.0 * a);
    let braking = (peak * peak - exit * exit) / (2.0 * a);
    (peak - entry) / a + (peak - exit) / a + (length - accelerating - braking) / peak
}

#[test]
fn a_long_move_accelerates_cruises_and_brakes() {
    let t = read(&format!("{LIMITS}G1 X100 F6000\n"));
    let expected = 0.1 + 0.1 + 90.0 / 100.0;
    assert!((expected - trapezoid(100.0, 0.0, 0.0, 100.0, 1000.0)).abs() < 1e-12);
    assert!((t.moves[0].time as f64 - expected).abs() < 1e-6, "{}", t.moves[0].time);
    assert_eq!(t.summary.seconds_source, TimeSource::Planner);
    assert!((t.summary.seconds - expected).abs() < 1e-6);
}

#[test]
fn a_right_angle_corner_slows_to_the_jerk_limit() {
    let t = read(&format!("{LIMITS}G1 X50 F6000\nG1 Y50\n"));
    let corner = 10.0;
    let first = trapezoid(50.0, 0.0, corner, 100.0, 1000.0);
    let second = trapezoid(50.0, corner, 0.0, 100.0, 1000.0);
    assert!((t.moves[0].time as f64 - first).abs() < 1e-6);
    assert!((t.moves[1].time as f64 - (first + second)).abs() < 1e-6);
}

#[test]
fn a_move_too_short_to_cruise_peaks_where_its_ramps_meet() {
    let t = read(&format!("{LIMITS}G1 X2 F6000\n"));
    let peak = (1000.0f64 * 2.0).sqrt();
    assert!((t.moves[0].time as f64 - 2.0 * peak / 1000.0).abs() < 1e-6);
}

const MARKED: &str = "\
; BambuStudio 02.08.02.61
; model printing time: 3m 0s; total estimated time: 3m 0s
M73 P0 R3
G1 X100 F6000
M73 P50 R1
G1 X0
G1 X100
M73 P83 R0
G1 X0
";

#[test]
fn calibration_reproduces_the_progress_marks() {
    let t = read(&format!("{LIMITS}{MARKED}"));
    let slicer: Vec<f64> = t.marks.iter().map(|m| m.slicer).collect();
    // P50 R1: half of 180 s has passed (90), and fewer than two minutes remain (after 60).
    // P83 R0: 83 % (149.4) and under a minute left (after 120). The total ends the print.
    assert_eq!(slicer, [0.0, 90.0, 149.4, 180.0]);
    for mark in &t.marks {
        assert!((t.seconds_before(mark.first as usize) - mark.slicer).abs() < 1e-3, "{mark:?}");
    }
    // Moves 1 and 2 are alike (100 mm, 5 mm/s at each reversal), so move 1 ends halfway
    // between the marks around them.
    let reversal = trapezoid(100.0, 5.0, 5.0, 100.0, 1000.0);
    assert!((t.marks[2].planner - t.marks[1].planner - 2.0 * reversal).abs() < 1e-4);
    assert!((t.moves[1].time as f64 - (90.0 + 149.4) / 2.0).abs() < 1e-3);
    assert!((t.summary.planner_seconds - t.marks[3].planner).abs() < 1e-6);
    assert!(!t.summary.stale_marks);
}

#[test]
fn time_the_slicer_gives_a_stretch_with_a_wait_goes_to_the_wait() {
    let t = read(&format!(
        "{LIMITS}; total estimated time: 1m 0s\nM73 P0 R1\nM109 S220\nG1 X100 F6000\nM73 P50 R0\nG1 X0\n"
    ));
    assert_ne!(t.moves[0].flags & flags::WAIT, 0);
    let travel = trapezoid(100.0, 0.0, 5.0, 100.0, 1000.0);
    assert!((t.moves[0].time as f64 - (30.0 - travel)).abs() < 1e-3, "the heating wait takes 30 s less the move's");
    assert!((t.moves[1].time - 30.0).abs() < 1e-3);
    assert!((t.moves[2].time - 60.0).abs() < 1e-3);
}

#[test]
fn prefix_lookups_by_time_and_by_layer() {
    let t = read(&format!(
        "{LIMITS}M83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\nG1 Z.2 F600\nG1 X100 E1 F6000\n; CHANGE_LAYER\n; Z_HEIGHT: 0.4\nG1 Z.4 F600\nG1 X0 E1 F6000\n"
    ));
    let ends: Vec<f64> = t.moves.iter().map(|m| m.time as f64).collect();
    assert_eq!(t.moves_until(0.0), 0);
    assert_eq!(t.moves_until(ends[0]), 1);
    assert_eq!(t.moves_until((ends[1] + ends[2]) / 2.0), 2);
    assert_eq!(t.moves_until(ends[3] + 1.0), 4);
    assert_eq!(t.layer_moves(1), Some(0..2));
    assert_eq!(t.layer_moves(2), Some(2..4));
    assert_eq!(t.layer_moves(3), None);
    assert_eq!(t.layer_at(ends[0] / 2.0), 1);
    assert_eq!(t.layer_at(ends[2] + 0.01), 2);
    assert_eq!(t.layer_seconds(2), Some(ends[1]));
    assert!((t.summary.first_layer_seconds - ends[1]).abs() < 1e-6);
}

#[test]
fn the_end_gcode_after_the_last_mark_ends_at_the_total() {
    let t = read(&format!("{LIMITS}{MARKED}M73 P100 R0\nG1 X50\nG1 Y50\n"));
    assert_eq!(t.marks.last().map(|m| (m.first, m.slicer)), Some((6, 180.0)));
    assert!((t.summary.playback_seconds - 180.0).abs() < 1e-3);
    assert!((t.moves[3].time as f64 - 180.0).abs() > 1.0, "the last marked stretch takes in the end G-code");
}
