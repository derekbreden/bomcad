//! The move store's layout and its 0.01 mm quantisation.
use bomcad_print::{Move, Toolpath};

fn read(text: &str) -> Toolpath {
    Toolpath::from_gcode(text.as_bytes()).unwrap()
}

#[test]
fn a_move_is_sixteen_bytes() {
    assert_eq!(std::mem::size_of::<Move>(), 16);
    assert_eq!(std::mem::align_of::<Move>(), 4);
}

#[test]
fn quantisation_round_trips_to_the_hundredth() {
    let points = [[123.456, -5.004, 0.2], [0.004, 250.0, 0.44], [-12.345, 0.0, 10.0], [99.999, 99.995, 0.478824]];
    let text: String = std::iter::once("G21\n".to_string())
        .chain(points.iter().map(|p| format!("G1 X{} Y{} Z{} F6000\n", p[0], p[1], p[2])))
        .collect();
    let t = read(&text);
    for (i, p) in points.iter().enumerate() {
        let expected = p.map(|v: f64| (v * 100.0).round() / 100.0);
        let got = t.point(i);
        for axis in 0..3 {
            assert!((got[axis] - expected[axis]).abs() < 1e-9, "point {i}: {got:?} vs {expected:?}");
        }
    }
}

#[test]
fn the_grid_moves_when_the_toolpath_outgrows_it() {
    let t = read("G1 X1 Y1 F6000\nG1 X600 Y-50\nG1 X-40 Y590\n");
    assert_eq!(t.point(0), [1.0, 1.0, 0.0]);
    assert_eq!(t.point(1), [600.0, -50.0, 0.0]);
    assert_eq!(t.point(2), [-40.0, 590.0, 0.0]);
}

#[test]
fn a_toolpath_wider_than_the_store_is_refused() {
    let error = Toolpath::from_gcode("G1 X1 F6000\nG1 X701\n".as_bytes()).unwrap_err();
    assert!(format!("{error:#}").contains("spans 700.00 mm along X"), "{error:#}");
}
