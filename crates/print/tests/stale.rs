//! A container whose stated total no longer matches the G-code's marks: the marks stop driving
//! playback, and the planner's timeline is scaled onto the stated total only when it is close.
use bomcad_print::{PrintFile, TimeDisagreement, TimeSource};
use std::io::Write;
use zip::write::SimpleFileOptions;

const LIMITS: &str =
    "M201 X1000 Y1000 Z100 E1000\nM203 X500 Y500 Z10 E100\nM204 P1000 T1000 R1000\nM205 X10 Y10 Z.4 E5\n";

/// 100 moves of 100 mm, each from rest to rest: 1.1 s apiece by the trapezoid formulas, 110 s in
/// all. The header and its marks say 300 s.
fn gcode() -> String {
    let mut text = format!(
        "; HEADER_BLOCK_START\n; BambuStudio 02.08.02.61\n; model printing time: 5m 0s; total estimated time: 5m 0s\n; HEADER_BLOCK_END\n{LIMITS}M73 P0 R5\n"
    );
    for i in 0..100 {
        if i == 50 {
            text.push_str("M73 P50 R2\n");
        }
        text.push_str(if i % 2 == 0 { "G1 X100 F6000\nM400\n" } else { "G1 X0 F6000\nM400\n" });
    }
    text.push_str("M73 P100 R0\n");
    text
}

fn container(name: &str, prediction: f64) -> PrintFile {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("Metadata/plate_1.gcode", options).unwrap();
    zip.write_all(gcode().as_bytes()).unwrap();
    zip.start_file("Metadata/slice_info.config", options).unwrap();
    let info = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n  <plate>\n    <metadata key=\"index\" value=\"1\"/>\n    <metadata key=\"prediction\" value=\"{prediction}\"/>\n  </plate>\n</config>\n"
    );
    zip.write_all(info.as_bytes()).unwrap();
    zip.finish().unwrap();
    PrintFile::open(&path).unwrap()
}

#[test]
fn marks_that_agree_with_the_stated_total_drive_playback() {
    let t = container("agree.gcode.3mf", 300.0).read(1).unwrap();
    assert!(!t.summary.stale_marks);
    assert_eq!((t.summary.time_scale, t.summary.time_disagreement.clone()), (None, None));
    assert!((t.seconds_before(50) - 150.0).abs() < 1e-3, "P50 at half of 300 s");
    assert!((t.summary.playback_seconds - 300.0).abs() < 1e-3);
}

#[test]
fn a_stated_total_three_percent_off_scales_the_planner() {
    let stated = 110.0 * 1.03;
    let t = container("close.gcode.3mf", stated).read(1).unwrap();
    let s = &t.summary;
    assert!(s.stale_marks);
    assert_eq!((s.seconds, s.seconds_source), (stated, TimeSource::Plate));
    assert!((s.planner_seconds - 110.0).abs() < 1e-3);
    let factor = s.time_scale.unwrap();
    assert!((factor - 1.03).abs() < 1e-5);
    assert_eq!(s.time_disagreement, None);
    assert!((s.playback_seconds - stated).abs() < 1e-4, "playback ends at the stated total");
    for i in [0, 49, 50, 98] {
        let expected = (i + 1) as f64 * 1.1 * factor;
        assert!((t.moves[i].time as f64 - expected).abs() < 1e-3, "move {i}: {} vs {expected}", t.moves[i].time);
    }
    assert!((t.planner_seconds_before(50) - 55.0).abs() < 1e-3);
}

#[test]
fn a_stated_total_thirty_percent_off_is_reported_not_stretched() {
    let stated = 110.0 * 1.3;
    let t = container("far.gcode.3mf", stated).read(1).unwrap();
    let s = &t.summary;
    assert!(s.stale_marks);
    assert_eq!(s.seconds, stated);
    assert_eq!(s.time_scale, None);
    let TimeDisagreement { stated_seconds, toolpath_seconds } = s.time_disagreement.clone().unwrap();
    assert_eq!(stated_seconds, stated);
    assert!((toolpath_seconds - 110.0).abs() < 1e-3);
    assert!((s.playback_seconds - 110.0).abs() < 1e-3, "playback runs on the planner's times");
    assert!((t.moves[49].time as f64 - 55.0).abs() < 1e-3);
    assert_eq!(t.marks.last().map(|m| m.slicer), Some(300.0), "the stale marks are still listed");
}
