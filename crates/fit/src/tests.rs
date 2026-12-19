use super::*;
use bomcad_manifold::Manifold;
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use std::{f64::consts::PI, sync::Arc};

/// Segments round every pin and bore.
const N: usize = 128;

/// A regular `n`-gon prism of circumradius `r` about the vertical line through (`x`, 0), from
/// `z0` to `z1`, wound outward; with its end caps when `capped`.
fn prism(r: f64, n: usize, x: f64, z0: f64, z1: f64, capped: bool) -> (Vec<f64>, Vec<u64>) {
    let mut v = Vec::new();
    for z in [z0, z1] {
        for i in 0..n {
            let a = 2.0 * PI * i as f64 / n as f64;
            v.extend([x + r * a.cos(), r * a.sin(), z]);
        }
    }
    let n64 = n as u64;
    let mut t = Vec::new();
    for i in 0..n64 {
        let j = (i + 1) % n64;
        t.extend([i, j, n64 + j, i, n64 + j, n64 + i]);
    }
    if capped {
        for k in 1..n64 - 1 {
            t.extend([0, k + 1, k]);
            t.extend([n64, n64 + k, n64 + k + 1]);
        }
    }
    (v, t)
}

fn manifold(mesh: (Vec<f64>, Vec<u64>)) -> Manifold {
    Manifold::from_mesh_f64(&mesh.0, 3, &mesh.1).expect("a closed prism")
}

fn solid_of(name: &str, mesh: (Vec<f64>, Vec<u64>)) -> Solid {
    let positions: Vec<[f32; 3]> = mesh.0.chunks_exact(3).map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();
    Solid {
        name: name.into(),
        normals: vec![[0.0, 0.0, 1.0]; positions.len()],
        positions,
        indices: mesh.1.iter().map(|&i| i as u32).collect(),
        ..Solid::default()
    }
}

fn solid(name: &str, m: &Manifold) -> Solid {
    let (v, stride, idx) = m.to_mesh_f64();
    let v = v.chunks_exact(stride).flat_map(|p| [p[0], p[1], p[2]]).collect();
    solid_of(name, (v, idx))
}

fn scene(solids: Vec<Solid>) -> Prepared {
    Prepared::new(Arc::new(Scene {
        digest: "fit".into(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: serde_json::Value::Null,
    }))
}

/// A 20 × 20 × 10 block standing on z = 0 with a through bore of circumradius `r`.
fn bored_block(r: f64) -> Manifold {
    Manifold::cube(20.0, 20.0, 10.0, false).translate(-10.0, -10.0, 0.0).difference(&manifold(prism(r, N, 0.0, -1.0, 11.0, true)))
}

fn sliding() -> Meant {
    Meant { kind: Kind::Sliding, ..Meant::default() }
}

fn measure_ab(p: &Prepared, meant: &Meant) -> FitReport {
    measure(p, &[0], &[1], &[], meant, &Options::default()).expect("measured")
}

fn near(value: f64, want: f64, within: f64) {
    assert!((value - want).abs() <= within, "{value} is not within {within} of {want}");
}

/// The area of `patch` whose triangles' mean clearance lies in `[lo, hi]`.
fn area_between(patch: &Patch, lo: f64, hi: f64) -> f64 {
    patch
        .indices
        .chunks_exact(3)
        .zip(patch.triangle_areas())
        .filter(|(t, _)| {
            let c = t.iter().map(|&v| patch.clearance[v as usize] as f64).sum::<f64>() / 3.0;
            (lo..=hi).contains(&c)
        })
        .map(|(_, area)| area)
        .sum()
}

#[test]
fn a_pin_in_a_bore_has_its_clearance_all_round() {
    let facet = (PI / N as f64).cos();
    let p = scene(vec![solid_of("pin", prism(5.0, N, 0.0, 0.0, 30.0, true)), solid("block", &bored_block(5.2))]);
    let r = measure_ab(&p, &sliding());
    let least = r.least.as_ref().unwrap();
    // Parallel facets of the two 128-gons stand 0.2 cos(π/128) apart; their corners 0.2.
    near(least.mm, 0.2 * facet, 1e-4);
    assert_eq!(least.from, LeastFrom::Surface);
    assert_eq!(r.interference_mm3, Some(0.0));
    let pull = Vector::from(r.pull.direction.unwrap());
    near(pull.z, 1.0, 1e-6);
    assert_eq!(r.pull.source, Some(Source::CylinderAxis));
    // The pin's foot is level with the block's underside: it is clear after the bore's depth.
    near(r.pull.clear_mm.unwrap(), 10.0, 1e-4);
    let travel = r.travel.as_ref().unwrap();
    assert!(travel.free_mm >= travel.limit_mm && travel.blocked_by.is_none(), "{travel:?}");
    // The pin's wall in the bore, 2π·5·10 mm², is all at 0.2; the rest of the patch is the
    // pin's foot and its wall above the block, farther away.
    let in_bore = area_between(&r.meeting_a, 0.19, 0.21);
    let wall = 2.0 * PI * 5.0 * facet * 10.0;
    assert!(in_bore > 0.9 * wall && in_bore < wall + 2.0, "{in_bore} of {wall} mm²");
    let (mode, _) = r.meeting_a.histogram.mode().unwrap();
    assert!(mode[0] <= 0.2 + 1e-6 && mode[1] >= 0.2 * facet - 1e-6, "{mode:?}");
    assert_eq!(r.state, State::Fits, "{}", r.summary());
    assert_eq!(r.sections.len(), 1, "a round, even fit needs one section");
    let s = &r.sections[0];
    near(Vector::from(s.normal).dot(&Vector::z()), 0.0, 1e-9);
    let apart = r.poses.apart.as_ref().unwrap();
    assert!(r.poses.apart_frees && apart.translation[2] > 10.0, "{apart:?}");
    assert!(r.meeting_a.triangles + r.meeting_b.triangles <= Options::default().budget);
}

#[test]
fn a_pin_moved_sideways_is_tight_on_one_side_and_loose_on_the_other() {
    let facet = (PI / N as f64).cos();
    let p = scene(vec![solid_of("pin", prism(5.0, N, 0.15, 0.0, 30.0, true)), solid("block", &bored_block(5.2))]);
    let r = measure_ab(&p, &sliding());
    let least = r.least.as_ref().unwrap();
    near(least.mm, 0.05 * facet, 1e-4);
    assert!(least.on_a[0] > 5.0, "the tight side is +x: {least:?}");
    // Opposite, the wall in the bore stands 0.35 away.
    let far_side = r
        .meeting_a
        .positions
        .iter()
        .zip(&r.meeting_a.clearance)
        .filter(|(q, _)| q[0] < -4.8 && q[2] > 1.0 && q[2] < 9.0)
        .map(|(_, &c)| c as f64)
        .fold(f64::INFINITY, f64::min);
    near(far_side, 0.35 * facet, 2e-3);
    // The section contains the axis and the offset direction.
    let s = &r.sections[0];
    let n = Vector::from(s.normal);
    near(n.dot(&Vector::z()), 0.0, 1e-9);
    assert!(n.dot(&Vector::x()).abs() <= (2.0 * PI / N as f64).sin(), "{n:?}");
    let from_axis = n.dot(&Vector::new(0.15, 0.0, 0.0)) - s.offset_mm;
    assert!(from_axis.abs() <= 5.0 * (PI / N as f64).sin() + 1e-3, "{from_axis}");
    assert_eq!(r.sections.len(), 2, "an uneven fit needs a second section");
    near(Vector::from(r.sections[1].normal).dot(&n), 0.0, 1e-9);
    assert_eq!(r.state, State::Tight, "{}", r.summary());
}

/// Area of a regular `n`-gon of circumradius `r`.
fn polygon_area(r: f64) -> f64 {
    N as f64 / 2.0 * r * r * (2.0 * PI / N as f64).sin()
}

#[test]
fn a_press_fit_cuts_in_by_its_interference() {
    let p = scene(vec![solid_of("pin", prism(5.05, N, 0.0, 0.0, 30.0, true)), solid("block", &bored_block(5.0))]);
    let press = Meant { kind: Kind::Press, gap: Some([-0.1, -0.01]), ..Meant::default() };
    let r = measure_ab(&p, &press);
    let least = r.least.as_ref().unwrap();
    near(least.mm, -0.05, 1e-4);
    assert_eq!(least.from, LeastFrom::Normal);
    let analytic = (polygon_area(5.05) - polygon_area(5.0)) * 10.0;
    near(r.interference_mm3.unwrap(), analytic, analytic * 1e-3);
    near(Vector::from(r.pull.direction.unwrap()).z, 1.0, 1e-6);
    // The pin's foot must rise the block's full depth to stop cutting in.
    near(r.depth_along_pull_mm.unwrap(), 10.0, 1e-3);
    assert_eq!(r.state, State::Fits, "{}", r.summary());
    let r = measure_ab(&p, &sliding());
    assert_eq!(r.state, State::Cuts, "{}", r.summary());
}

#[test]
fn a_box_resting_in_a_slot_touches_the_floor_without_overlap() {
    let channel = Manifold::cube(20.0, 40.0, 15.0, false)
        .translate(-10.0, -20.0, 0.0)
        .difference(&Manifold::cube(10.3, 50.0, 20.0, false).translate(-5.15, -25.0, 5.0));
    let block = Manifold::cube(10.0, 10.0, 8.0, false).translate(-5.0, -5.0, 5.0);
    let p = scene(vec![solid("box", &block), solid("channel", &channel)]);
    let r = measure_ab(&p, &sliding());
    let least = r.least.as_ref().unwrap();
    near(least.mm, 0.0, 1e-9);
    near(least.on_a[2], 5.0, 1e-6);
    assert_eq!(r.interference_mm3, Some(0.0), "touching is not overlap");
    let sides = r
        .meeting_a
        .positions
        .iter()
        .zip(&r.meeting_a.clearance)
        .filter(|(q, _)| (q[0].abs() - 5.0).abs() < 1e-4 && q[2] > 6.0)
        .map(|(_, &c)| c as f64)
        .fold(f64::INFINITY, f64::min);
    near(sides, 0.15, 1e-4);
    let pull = Vector::from(r.pull.direction.unwrap());
    near(pull.z, 1.0, 1e-6);
    // Up and out over the walls: 15 − 5.
    near(r.pull.clear_mm.unwrap(), 10.0, 1e-4);
    assert_eq!(r.state, State::Tight, "{}", r.summary());
    assert_eq!(r.sections.len(), 2);
}

#[test]
fn parts_nowhere_near_each_other_are_not_measured() {
    let a = Manifold::cube(10.0, 10.0, 10.0, false);
    let b = a.translate(60.0, 0.0, 0.0);
    let p = scene(vec![solid("a", &a), solid("b", &b)]);
    let r = measure_ab(&p, &sliding());
    assert_eq!(r.state, State::Unmeasured);
    near(r.least.as_ref().unwrap().mm, 50.0, 1e-9);
    assert!(r.reasons[0].contains("do not meet"), "{:?}", r.reasons);
    assert_eq!(r.meeting_a.triangles, 0);
}

#[test]
fn an_open_mesh_is_measured_by_distance_only() {
    let facet = (PI / N as f64).cos();
    let p = scene(vec![solid_of("tube", prism(5.0, N, 0.0, 0.0, 30.0, false)), solid("block", &bored_block(5.2))]);
    let r = measure_ab(&p, &sliding());
    let least = r.least.as_ref().unwrap();
    near(least.mm, 0.2 * facet, 1e-4);
    assert_eq!(least.from, LeastFrom::Unsigned);
    assert_eq!(r.interference_mm3, None);
    assert!(r.volume_error.as_ref().unwrap().contains("a is not a closed solid"), "{:?}", r.volume_error);
    assert_eq!(r.state, State::Unmeasured);
    assert!(r.reasons.iter().any(|s| s.contains("cannot be told")), "{:?}", r.reasons);
    assert!(r.meeting_a.triangles > 0 && r.meeting_b.triangles > 0);
}

#[test]
fn a_ball_in_a_closed_cage_has_no_way_out() {
    let cage = Manifold::cube(20.0, 20.0, 20.0, true).difference(&Manifold::cube(14.0, 14.0, 14.0, true));
    let ball = Manifold::sphere(6.0, 48);
    let p = scene(vec![solid("ball", &ball), solid("cage", &cage)]);
    let r = measure_ab(&p, &Meant::default());
    assert_eq!(r.pull.direction, None);
    assert!(!r.pull.frees && !r.poses.apart_frees);
    assert!(r.pull.candidates.len() >= 6 && r.pull.candidates.iter().all(|c| c.frees == Some(false)), "{:?}", r.pull.candidates);
    assert!(r.reasons.iter().any(|s| s.contains("captive")), "{:?}", r.reasons);
    let named = r.reasons_of("ball", "cage");
    assert!(named.iter().any(|s| s.contains("frees ball from cage: it is captive")), "{named:?}");
    assert!(r.summary_of("ball", "cage").contains("frees ball from cage"));
    assert_eq!(r.interference_mm3, Some(0.0));
}

#[test]
fn a_stated_pull_is_followed_into_the_surroundings() {
    let shelf = Manifold::cube(20.0, 20.0, 2.0, false).translate(-10.0, -10.0, 34.0);
    let p = scene(vec![
        solid_of("pin", prism(5.0, N, 0.0, 0.0, 30.0, true)),
        solid("block", &bored_block(5.2)),
        solid("shelf", &shelf),
    ]);
    let meant = Meant { kind: Kind::Sliding, pull: Some([0.0, 0.0, 2.0]), travel: Some(6.0), ..Meant::default() };
    let r = measure(&p, &[0], &[1], &[2], &meant, &Options::default()).unwrap();
    assert_eq!(r.pull.source, Some(Source::Given));
    let travel = r.travel.as_ref().unwrap();
    near(travel.free_mm, 4.0, 1e-6);
    assert_eq!(travel.blocked_by, Some(2));
    assert_eq!(travel.meets.as_deref(), Some("shelf"));
    assert_eq!(r.state, State::Cuts, "{}", r.summary());
    let said = r.summary_of("pin", "block");
    assert!(said.contains("Pulled up (+Z), pin moves 4.00 mm, then meets shelf."), "{said}");
    assert!(!said.contains("-0.0") && !said.contains('['), "{said}");
}

#[test]
fn a_free_pull_says_nothing_is_in_the_way_and_never_minus_zero() {
    let p = scene(vec![solid_of("pin", prism(5.0, N, 0.0, 0.0, 30.0, true)), solid("block", &bored_block(5.2))]);
    let mut r = measure_ab(&p, &sliding());
    let said = r.summary_of("pin", "block");
    assert!(said.contains("Pulled up (+Z), pin moves at least 100.00 mm with nothing in the way, as far as it was tested."), "{said}");
    // A direction a hair off an axis, as measured meshes give, reads as the axis, never as -0.000.
    r.pull.direction = Some([0.0, -0.0, -1.0]);
    let travel = r.travel.as_mut().unwrap();
    (travel.free_mm, travel.blocked_by, travel.meets) = (1.5, Some(1), Some("block".into()));
    r.least.as_mut().unwrap().mm = -0.0;
    let said = r.summary_of("pin", "block");
    assert!(said.contains("Pulled down (-Z), pin moves 1.50 mm, then meets block."), "{said}");
    assert!(said.contains("Least clearance 0.000 mm") && !said.contains("-0.0"), "{said}");
}

#[test]
#[ignore = "timing; run in release"]
fn typical_printed_parts_measure_within_a_second() {
    let ball = Manifold::sphere(20.0, 448);
    let cup = Manifold::cube(50.0, 50.0, 25.0, false).translate(-25.0, -25.0, -25.0).difference(&Manifold::sphere(20.25, 448));
    let p = scene(vec![solid("ball", &ball), solid("cup", &cup)]);
    let counts = (p.scene().solids[0].triangle_count(), p.scene().solids[1].triangle_count());
    let start = std::time::Instant::now();
    let r = measure(&p, &[0], &[1], &[], &Meant { kind: Kind::Fixed, ..Meant::default() }, &Options::default()).unwrap();
    let seconds = start.elapsed().as_secs_f64();
    eprintln!("{counts:?} triangles: {seconds:.3} s; {}", r.summary());
    assert!(seconds < 1.0, "{seconds} s");
}

#[test]
fn clearance_interval_bounds_and_verdict_monotonicity() {
    use crate::clearance::{
        box_chebyshev_gap, classify_clearance, interval_gap, intervals_disjoint,
    };

    assert_eq!(interval_gap(0, 10, 15, 25), 5);
    assert_eq!(interval_gap(15, 25, 0, 10), 5);
    assert_eq!(interval_gap(0, 10, 10, 20), 0);
    assert_eq!(interval_gap(0, 10, 5, 15), 0);
    assert_eq!(interval_gap(i64::MIN, -10, 10, i64::MAX), 20);

    assert!(intervals_disjoint(15_i64.cmp(&10), 0_i64.cmp(&25)));
    assert!(!intervals_disjoint(5_i64.cmp(&10), 0_i64.cmp(&15)));

    assert_eq!(
        box_chebyshev_gap([0, 0, 0], [10, 10, 10], [13, 5, -2], [20, 12, 8]),
        3
    );
    assert_eq!(
        box_chebyshev_gap([0, 0, 0], [10, 10, 10], [10, 5, 5], [20, 12, 8]),
        0
    );

    assert_eq!(classify_clearance(-50, 50, Some(300), true), State::Cuts);
    assert_eq!(classify_clearance(20, 50, Some(300), true), State::Tight);
    assert_eq!(classify_clearance(50, 50, Some(300), true), State::Fits);
    assert_eq!(classify_clearance(300, 50, Some(300), true), State::Fits);
    assert_eq!(classify_clearance(301, 50, Some(300), true), State::Loose);
    assert_eq!(classify_clearance(500, 500, None, true), State::Fits);
    assert_eq!(classify_clearance(-100, -200, Some(-10), true), State::Fits);
    assert_eq!(classify_clearance(-250, -200, Some(-10), true), State::Tight);
    assert_eq!(classify_clearance(10, -200, Some(-10), true), State::Loose);
    assert_eq!(classify_clearance(100, 50, Some(300), false), State::Unmeasured);
}
