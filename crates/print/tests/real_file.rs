//! A real Bambu Studio slice, checked against the slicer's own metadata inside it.
//!
//! `data/limit_switch.gcode.3mf` is a real Bambu Studio 02.08.02.61 slice of
//! `examples/bracket/stl/limit_switch.stl` on a Bambu Lab A1 mini with the stock profiles
//! `Bambu Lab A1 mini 0.4 nozzle`, `0.20mm Standard @BBL A1M` and `Bambu PLA Basic @BBL A1M`.
//! The command line does not follow a preset's `inherits` chain (a filament loaded by path comes
//! out with no density), so each stock preset was first merged with its parents, from the
//! application's `Resources/profiles/BBL` folder, into one JSON file (child keys win, `inherits`
//! dropped). Then, with an empty data folder:
//!
//! ```sh
//! BambuStudio --datadir "$PWD/data" \
//!   --load-settings "machine.json;process.json" --load-filaments "filament.json" \
//!   --arrange 1 --orient 0 --ensure-on-bed --slice 0 \
//!   --outputdir "$PWD/out" --export-3mf limit_switch.gcode.3mf limit_switch.stl
//! ```
//!
//! The folders are absolute: with a relative `--outputdir` the slice is written but the 3MF is not.
//!
//! (`BambuStudio` is `BambuStudio.app/Contents/MacOS/BambuStudio` on a Mac; it opens no window and
//! takes about a second.)
use bomcad_print::{Dialect, Feature, PrintFile, Source, TimeSource};
use std::path::Path;

fn file() -> PrintFile {
    PrintFile::open(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/limit_switch.gcode.3mf")).unwrap()
}

#[test]
fn plates_are_listed_without_reading_gcode() {
    let file = file();
    assert!(file.is_archive());
    let plates = file.plates();
    assert_eq!(plates.len(), 1);
    let plate = &plates[0];
    assert_eq!((plate.number, plate.member.as_str(), plate.bytes), (1, "Metadata/plate_1.gcode", 97069));
    assert_eq!(plate.seconds, Some(286.0));
    assert_eq!(plate.grams, Some(0.65));
    assert_eq!(plate.objects, ["limit_switch.stl"]);
    assert_eq!(plate.filaments[0].material.as_deref(), Some("PLA"));
    assert_eq!(plate.gcode_md5.as_deref(), Some("4162B5BAE3BB33E555E642B6AEA590B7"));
    let png = file.thumbnail(1).unwrap().unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(file.read(2).is_err());
}

#[test]
fn sliced_from_names_the_model() {
    let file = file();
    let from = file.sliced_from();
    assert_eq!(from.application.as_deref(), Some("BambuStudio-02.08.02.61"));
    assert_eq!(from.objects[0].name, "limit_switch.stl");
    assert_eq!(from.objects[0].source_file.as_deref(), Some("limit_switch.stl"));
    assert!(from.meshes.iter().any(|m| m.name == "3D/Objects/object_1.model" && m.bytes == 1348 && m.crc32 != 0));
    assert!(from.created.is_some());
}

#[test]
fn the_summary_agrees_with_the_slicer() {
    let t = file().read(1).unwrap();
    let s = &t.summary;
    assert_eq!(s.dialect, Dialect::BambuStudio);
    assert_eq!(s.layers, 40);
    assert_eq!(s.stated_layers, Some(40));
    assert_eq!((s.seconds, s.seconds_source), (286.0, TimeSource::Plate));
    assert!(!s.stale_marks);
    assert!((s.playback_seconds - 286.0).abs() < 0.01, "the header's 4m 46s ends playback");
    for mark in &t.marks {
        assert!((t.seconds_before(mark.first as usize) - mark.slicer).abs() < 0.01, "{mark:?}");
    }
    assert!((s.planner_seconds - 286.0).abs() / 286.0 < 0.05, "planner {}", s.planner_seconds);
    assert_eq!(s.grams, 0.65);
    let filament = &s.filament[0];
    assert_eq!((filament.material.as_deref(), filament.color.as_deref()), (Some("PLA"), Some("#00AE42")));
    assert_eq!((filament.grams, filament.metres, filament.source), (0.65, 0.21, Source::Stated));
    let computed: f64 = s.features.iter().map(|f| f.grams).sum();
    assert!((computed - 0.65).abs() < 0.01, "grams from the extruder's moves: {computed}");
    assert_eq!(s.printer.as_deref(), Some("Bambu Lab A1 mini"));
    assert_eq!(s.nozzle, Some(0.4));
    assert_eq!(s.bed.as_ref().map(|b| b.max), Some([180.0, 180.0]));
    let volume = s.build_volume.clone().unwrap();
    let size: Vec<f64> = (0..3).map(|a| volume.max[a] - volume.min[a]).collect();
    assert!((size[2] - 7.8).abs() < 0.01, "first layer at 0.2 mm to the top at 8 mm: {size:?}");
    assert!(size[0] < 12.0 && size[1] < 12.0, "the 10 mm block and its skirt: {size:?}");
    let seconds: f64 = s.features.iter().map(|f| f.seconds).sum();
    assert!((seconds - s.playback_seconds).abs() < 0.01);
    assert!(s.features.iter().any(|f| f.feature == Feature::OuterWall && f.grams > 0.0));
    assert_eq!(t.layers.last().map(|l| l.z), Some(8.0));
}
