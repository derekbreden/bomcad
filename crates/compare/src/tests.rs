use super::*;

/// A box from `lo` to `hi` as a CAD exporter writes one: four vertices a face, so the faces'
/// normals stay sharp and the seams are split.
fn boxed(name: &str, lo: [f32; 3], hi: [f32; 3]) -> Solid {
    let corner = |i: usize| [if i & 1 == 1 { hi[0] } else { lo[0] }, if i & 2 == 2 { hi[1] } else { lo[1] }, if i & 4 == 4 { hi[2] } else { lo[2] }];
    let faces: [([usize; 4], [f32; 3]); 6] = [
        ([0, 2, 6, 4], [-1.0, 0.0, 0.0]),
        ([1, 5, 7, 3], [1.0, 0.0, 0.0]),
        ([0, 4, 5, 1], [0.0, -1.0, 0.0]),
        ([2, 3, 7, 6], [0.0, 1.0, 0.0]),
        ([0, 1, 3, 2], [0.0, 0.0, -1.0]),
        ([4, 6, 7, 5], [0.0, 0.0, 1.0]),
    ];
    let mut solid = Solid { name: name.into(), ..Solid::default() };
    for (quad, normal) in faces {
        let at = solid.positions.len() as u32;
        for c in quad {
            solid.positions.push(corner(c));
            solid.normals.push(normal);
        }
        solid.indices.extend([at, at + 2, at + 1, at, at + 3, at + 2]);
    }
    solid
}

fn from_manifold(name: &str, m: &Manifold) -> Solid {
    let (vertices, stride, indices) = m.to_mesh_f32();
    let positions = vertices.chunks_exact(stride).map(|v| [v[0], v[1], v[2]]).collect();
    let mut solid = normals::solid(name.into(), positions, indices);
    solid.name = name.into();
    solid
}

fn scene(digest: &str, solids: Vec<Solid>) -> Scene {
    Scene { digest: digest.into(), format: Format::Payload, units: Units::Millimetre, up: Up::Z, solids, meta: serde_json::Value::Null }
}

fn names(c: &Comparison) -> Vec<&str> {
    c.scene.solids.iter().map(|s| s.name.as_str()).collect()
}

fn near(a: f64, b: f64, within: f64) -> bool {
    (a - b).abs() <= within
}

#[test]
fn a_block_that_gains_a_hole_loses_the_holes_volume() {
    let block = Manifold::cube(40.0, 30.0, 10.0, false);
    let holed = block.difference(&Manifold::cube(6.0, 6.0, 20.0, false).translate(17.0, 12.0, -5.0));
    let before = scene("a", vec![from_manifold("bracket", &block)]);
    let after = scene("b", vec![from_manifold("bracket", &holed)]);
    let c = compare(&before, &after, &Options::default()).unwrap();
    let s = &c.summary;
    assert_eq!((s.same, s.changed, s.added, s.removed), (0, 1, 0, 0));
    assert!(s.solids[0].closed);
    assert!(near(s.removed_mm3.unwrap(), 6.0 * 6.0 * 10.0, 1e-3), "{s:?}");
    assert!(near(s.added_mm3.unwrap(), 0.0, 1e-3), "{s:?}");
    // Every vertex of a through hole lies on the block's top or bottom face, where the block
    // already had surface: no vertex moved.
    assert!(near(s.moved_mm, 0.0, 1e-6), "{}", s.moved_mm);
    assert_eq!(s.size_before, s.size_after);
    assert_eq!(names(&c), ["bracket", "was:bracket", "kept:bracket", "removed:bracket"]);
    assert_eq!(c.computed, 1);
    assert!(s.words.starts_with("1 solid changed: 0.0 mm³ added, 360.0 mm³ removed."), "{}", s.words);
}

#[test]
fn a_wall_thickened_by_a_millimetre_adds_its_slab() {
    let before = scene("a", vec![boxed("wall", [0.0; 3], [40.0, 30.0, 10.0])]);
    let after = scene("b", vec![boxed("wall", [0.0; 3], [41.0, 30.0, 10.0])]);
    let c = compare(&before, &after, &Options::default()).unwrap();
    let s = &c.summary;
    assert!(near(s.added_mm3.unwrap(), 300.0, 1e-3), "{s:?}");
    assert!(near(s.removed_mm3.unwrap(), 0.0, 1e-3), "{s:?}");
    assert!(near(s.moved_mm, 1.0, 1e-5), "{}", s.moved_mm);
    assert_eq!(s.size_after, Some([41.0, 30.0, 10.0]));
    assert!(s.solids[0].moved_by.is_none());
    let added = c.scene.solids.iter().find(|s| s.name == "added:wall").unwrap();
    let [lo, hi] = added.bounds().unwrap();
    assert!(near(lo[0], 40.0, 1e-4) && near(hi[0], 41.0, 1e-4), "{lo:?} {hi:?}");
    assert!(s.words.contains("Size 41 × 30 × 10 mm, was 40 × 30 × 10 mm."), "{}", s.words);
}

#[test]
fn a_part_moved_without_changing_shape_says_how_far() {
    let before = scene("a", vec![boxed("cap", [0.0; 3], [10.0, 10.0, 10.0])]);
    let after = scene("b", vec![boxed("cap", [3.0, 0.0, 0.0], [13.0, 10.0, 10.0])]);
    let c = compare(&before, &after, &Options::default()).unwrap();
    let s = &c.summary;
    assert_eq!(s.solids[0].moved_by, Some([3.0, 0.0, 0.0]));
    assert!(near(s.added_mm3.unwrap(), 300.0, 1e-3) && near(s.removed_mm3.unwrap(), 300.0, 1e-3), "{s:?}");
    assert!(near(s.moved_mm, 3.0, 1e-5));
    assert!(s.words.contains("cap moved 3 mm without changing shape."), "{}", s.words);
}

#[test]
fn an_assembly_computes_only_the_solid_that_changed() {
    let base = boxed("base", [0.0; 3], [50.0, 50.0, 5.0]);
    let post = boxed("post", [20.0, 20.0, 5.0], [30.0, 30.0, 25.0]);
    let taller = boxed("post", [20.0, 20.0, 5.0], [30.0, 30.0, 27.0]);
    let screw = boxed("screw", [0.0, 0.0, 5.0], [2.0, 2.0, 9.0]);
    let before = scene("a", vec![base.clone(), post]);
    let after = scene("b", vec![base, taller, screw]);
    let c = compare(&before, &after, &Options::default()).unwrap();
    let s = &c.summary;
    assert_eq!((s.same, s.changed, s.added, s.removed), (1, 1, 1, 0));
    assert_eq!(c.computed, 1);
    assert_eq!(s.names(Change::Added), ["screw"]);
    assert_eq!(s.changed_names(), ["post"]);
    // The post grew 2 mm (200 mm³); the screw is 2 × 2 × 4 mm (16 mm³), wholly added.
    assert!(near(s.added_mm3.unwrap(), 216.0, 1e-3), "{s:?}");
    assert_eq!(names(&c), ["base", "post", "screw", "was:post", "kept:post", "added:post"]);
    assert!(s.words.starts_with("1 solid changed, 1 added:"), "{}", s.words);
}

#[test]
fn identical_files_compute_nothing_and_tint_nothing() {
    let solids = vec![boxed("a", [0.0; 3], [1.0; 3]), boxed("b", [2.0; 3], [3.0; 3])];
    let c = compare(&scene("same", solids.clone()), &scene("same", solids), &Options::default()).unwrap();
    assert_eq!(c.computed, 0);
    assert_eq!(c.summary.same, 2);
    assert!(c.summary.solids.is_empty());
    assert_eq!(names(&c), ["a", "b"]);
    assert_eq!(c.summary.words, "Nothing changed: every solid is the same.");
}

#[test]
fn an_open_mesh_is_coloured_by_distance_and_its_volume_is_not_measured() {
    let sheet = |lift: f32| Solid {
        name: "sheet".into(),
        positions: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, lift], [0.0, 10.0, 0.0]],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
        ..Solid::default()
    };
    let c = compare(&scene("a", vec![sheet(0.0)]), &scene("b", vec![sheet(0.5)]), &Options::default()).unwrap();
    let s = &c.summary;
    assert!(!s.solids[0].closed);
    assert_eq!((s.added_mm3, s.removed_mm3), (None, None));
    assert!(near(s.moved_mm, 0.5, 1e-6), "{}", s.moved_mm);
    assert!(s.words.contains("the volume could not be measured"), "{}", s.words);
    let kept = c.scene.solids.iter().find(|s| s.name == "kept:sheet").unwrap();
    let colors = kept.colors.as_ref().unwrap();
    let base = Options::default().base.map(|v| v as f32);
    assert_eq!(colors[0], base, "a corner that did not move keeps the plain colour");
    assert_ne!(colors[2], base, "the corner that moved is tinted");
    assert!(c.scene.solids.iter().any(|s| s.name == "removed:sheet"));
}

#[test]
fn a_solid_that_goes_is_wholly_removed() {
    let before = scene("a", vec![boxed("a", [0.0; 3], [2.0; 3]), boxed("b", [5.0; 3], [6.0; 3])]);
    let after = scene("b", vec![boxed("a", [0.0; 3], [2.0; 3])]);
    let s = compare(&before, &after, &Options::default()).unwrap().summary;
    assert_eq!(s.names(Change::Removed), ["b"]);
    assert!(near(s.removed_mm3.unwrap(), 1.0, 1e-6));
    assert_eq!(s.words, "1 solid removed: 0.0 mm³ added, 1.0 mm³ removed. Size 2 × 2 × 2 mm, was 6 × 6 × 6 mm.");
}

#[test]
fn numbers_read_plainly() {
    assert_eq!(mm3(1234567.04), "1,234,567.0 mm³");
    assert_eq!(mm3(12.0), "12.0 mm³");
    assert_eq!(mm(0.5), "0.5");
    assert_eq!(mm(40.0), "40");
}
