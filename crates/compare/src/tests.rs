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

/// A cylinder about +Z of `radius` and `height`, with `sides` facets: the wall's vertices shared
/// and facing out radially, each cap's its own, as a CAD exporter writes one.
fn cylinder(name: &str, radius: f32, height: f32, sides: u32) -> Solid {
    let mut s = Solid { name: name.into(), ..Solid::default() };
    let at = |k: u32| {
        let a = k as f32 / sides as f32 * std::f32::consts::TAU;
        (a.cos(), a.sin())
    };
    for k in 0..sides {
        let (c, n) = at(k);
        for z in [0.0, height] {
            s.positions.push([radius * c, radius * n, z]);
            s.normals.push([c, n, 0.0]);
        }
    }
    for k in 0..sides {
        let (a, b) = (2 * k, 2 * ((k + 1) % sides));
        s.indices.extend([a, b, b + 1, a, b + 1, a + 1]);
    }
    for (z, up) in [(0.0f32, -1.0f32), (height, 1.0)] {
        let center = s.positions.len() as u32;
        s.positions.push([0.0, 0.0, z]);
        s.normals.push([0.0, 0.0, up]);
        for k in 0..sides {
            let (c, n) = at(k);
            s.positions.push([radius * c, radius * n, z]);
            s.normals.push([0.0, 0.0, up]);
        }
        for k in 0..sides {
            let (a, b) = (center + 1 + k, center + 1 + (k + 1) % sides);
            s.indices.extend(if up > 0.0 { [center, a, b] } else { [center, b, a] });
        }
    }
    s
}

/// A boolean's result as a solid, each triangle with corners and a normal of its own.
fn from_manifold(name: &str, m: &Manifold) -> Solid {
    let (vertices, stride, indices) = m.to_mesh_f32();
    let p = |i: u32| {
        let v = &vertices[i as usize * stride..];
        [v[0], v[1], v[2]]
    };
    let mut s = Solid { name: name.into(), ..Solid::default() };
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [p(t[0]), p(t[1]), p(t[2])];
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        for q in [a, b, c] {
            s.positions.push(q);
            s.normals.push(n.map(|v| v / l));
            s.indices.push(s.indices.len() as u32);
        }
    }
    s
}

/// The colour each vertex of a solid is drawn in: its vertex colour times the solid's.
fn shown(solid: &Solid) -> Vec<[f32; 3]> {
    let own = solid.color.unwrap_or([1.0; 3]).map(|v| v as f32);
    solid.colors.as_ref().unwrap().iter().map(|c| std::array::from_fn(|k| c[k] * own[k])).collect()
}

fn near3(a: [f32; 3], b: [f32; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-4)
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

fn run(before: Vec<Solid>, after: Vec<Solid>) -> Comparison {
    compare(&scene("a", before), &scene("b", after), &Options::default()).unwrap()
}

#[test]
fn a_block_that_gains_a_hole_loses_the_holes_volume() {
    let block = Manifold::cube(40.0, 30.0, 10.0, false);
    let holed = block.difference(&Manifold::cube(6.0, 6.0, 20.0, false).translate(17.0, 12.0, -5.0));
    let c = run(vec![from_manifold("bracket", &block)], vec![from_manifold("bracket", &holed)]);
    let s = &c.summary;
    assert_eq!((s.same, s.changed, s.added, s.removed), (0, 1, 0, 0));
    assert!(s.shape_changed);
    assert!(near(s.removed_mm3.unwrap(), 360.0, 1e-3), "{s:?}");
    assert!(near(s.added_mm3.unwrap(), 0.0, 1e-3), "{s:?}");
    // The hole's walls reach 5 mm from the block's top and bottom faces, at mid-height.
    assert!(near(s.moved_mm, 5.0, 1e-4), "{}", s.moved_mm);
    assert_eq!(s.size_before, s.size_after);
    assert_eq!(names(&c)[..3], ["bracket", "was:bracket", "tinted:bracket"]);
    let tinted = &c.scene.solids[2];
    let orange = rgb(srgb_linear(colors::REMOVED));
    assert!(shown(tinted).iter().any(|c| near3(*c, orange)), "the hole's walls are tinted as removed");
    assert!(s.words.starts_with("1 solid changed shape (bracket): 0.0 mm³ added, 360.0 mm³ removed."), "{}", s.words);
}

#[test]
fn a_wall_thickened_by_a_millimetre_adds_its_slab() {
    let c = run(vec![boxed("wall", [0.0; 3], [40.0, 30.0, 10.0])], vec![boxed("wall", [0.0; 3], [41.0, 30.0, 10.0])]);
    let s = &c.summary;
    assert!(near(s.added_mm3.unwrap(), 300.0, 1e-3), "{s:?}");
    assert!(near(s.removed_mm3.unwrap(), 0.0, 1e-3), "{s:?}");
    assert!(near(s.moved_mm, 1.0, 1e-5), "{}", s.moved_mm);
    assert_eq!(s.size_after, Some([41.0, 30.0, 10.0]));
    assert!(s.solids[0].moved_by.is_none());
    assert!(s.words.contains("Size 41 × 30 × 10 mm, was 40 × 30 × 10 mm."), "{}", s.words);
    let tinted = c.scene.solids.iter().find(|s| s.name == "tinted:wall").unwrap();
    let blue = rgb(srgb_linear(colors::ADDED));
    let colors = shown(tinted);
    for (p, c) in tinted.positions.iter().zip(&colors) {
        if near3(*c, blue) {
            assert!(p[0] > 39.999, "only the moved end is blue, not {p:?}");
        }
    }
    assert!(colors.iter().any(|c| near3(*c, blue)));
}

#[test]
fn a_part_moved_without_changing_shape_says_how_far() {
    let c = run(vec![boxed("cap", [0.0; 3], [10.0, 10.0, 10.0])], vec![boxed("cap", [3.0, 0.0, 0.0], [13.0, 10.0, 10.0])]);
    let s = &c.summary;
    assert_eq!(s.solids[0].moved_by, Some([3.0, 0.0, 0.0]));
    assert_eq!((s.changed, s.moved), (0, 1));
    assert_eq!(s.solids[0].change, Change::Moved);
    assert_eq!((s.solids[0].added_mm3, s.solids[0].removed_mm3), (None, None), "a move adds and removes nothing");
    assert!(near(s.solids[0].moved_mm.unwrap(), 3.0, 1e-5));
    assert!(s.shape_changed);
    assert_eq!(s.words, "1 solid moved (cap). cap moved 3 mm without changing shape. Size 10 × 10 × 10 mm, as before.");
    assert_eq!(names(&c), ["cap", "was:cap"], "a move is shown by wipe and flip, nothing tinted");
}

#[test]
fn a_flat_face_moved_two_hundredths_shows_and_says_so() {
    let c = run(vec![boxed("plate", [0.0; 3], [10.0, 10.0, 10.0])], vec![boxed("plate", [0.0; 3], [10.0, 10.0, 10.02])]);
    let s = &c.summary;
    assert!(s.shape_changed);
    assert_eq!(s.changed, 1);
    assert!(near(s.moved_mm, 0.02, 1e-5), "{}", s.moved_mm);
    assert!(near(s.added_mm3.unwrap(), 2.0, 1e-3), "{s:?}");
    assert!(s.words.contains("Surfaces moved up to 0.02 mm."), "{}", s.words);
}

#[test]
fn a_cylinder_re_meshed_from_32_to_64_sides_is_unchanged() {
    let c = run(vec![cylinder("pin", 10.0, 20.0, 32)], vec![cylinder("pin", 10.0, 20.0, 64)]);
    let s = &c.summary;
    assert!(!s.shape_changed, "{s:?}");
    assert_eq!((s.remeshed, s.changed), (1, 0));
    assert_eq!(s.solids[0].change, Change::Remeshed);
    // The 32-sided mesh sits up to its sagitta, 10 (1 - cos π/32) = 0.048 mm, inside the circle.
    assert!(near(s.mesh_mm, 10.0 * (1.0 - (std::f64::consts::PI / 32.0).cos()), 2e-3), "{}", s.mesh_mm);
    assert_eq!((s.added_mm3, s.removed_mm3), (Some(0.0), Some(0.0)));
    assert!(s.words.starts_with("The file was re-meshed: the shape is unchanged."), "{}", s.words);
    assert_eq!(names(&c), ["pin", "was:pin"], "nothing is tinted");
}

#[test]
fn a_cylinder_grown_by_five_hundredths_with_a_finer_mesh_is_changed_by_that() {
    let c = run(vec![cylinder("pin", 10.0, 20.0, 64)], vec![cylinder("pin", 10.05, 20.0, 128)]);
    let s = &c.summary;
    assert!(s.shape_changed, "{s:?}");
    assert_eq!(s.changed, 1);
    // 0.05 mm, plus at most the 64-sided mesh's sagitta of 0.012 mm.
    assert!(s.moved_mm >= 0.049 && s.moved_mm <= 0.063, "{}", s.moved_mm);
    assert!(s.added_mm3.is_some_and(|v| v > 0.0) || s.words.contains("too small to measure"), "{s:?}");
}

#[test]
fn an_assembly_measures_only_the_solid_that_changed() {
    let base = boxed("base", [0.0; 3], [50.0, 50.0, 5.0]);
    let post = boxed("post", [20.0, 20.0, 5.0], [30.0, 30.0, 25.0]);
    let taller = boxed("post", [20.0, 20.0, 5.0], [30.0, 30.0, 27.0]);
    let screw = boxed("screw", [0.0, 0.0, 5.0], [2.0, 2.0, 9.0]);
    let c = run(vec![base.clone(), post], vec![base, taller, screw]);
    let s = &c.summary;
    assert_eq!((s.same, s.changed, s.added, s.removed), (1, 1, 1, 0));
    assert_eq!(c.computed, 1);
    assert_eq!(s.names(Change::Added), ["screw"]);
    assert_eq!(s.names(Change::Changed), ["post"]);
    // The post grew 2 mm (200 mm³); the screw is 2 × 2 × 4 mm (16 mm³), wholly added.
    assert!(near(s.added_mm3.unwrap(), 216.0, 1e-3), "{s:?}");
    assert_eq!(names(&c), ["base", "post", "was:post", "tinted:post", "screw"]);
    assert!(s.words.starts_with("1 solid changed shape (post), 1 added (screw):"), "{}", s.words);
}

#[test]
fn a_thicker_foot_with_its_screws_raised_is_one_change_of_shape_and_two_moves() {
    let foot = boxed("foot", [0.0; 3], [40.0, 40.0, 4.0]);
    let thicker = boxed("foot", [0.0; 3], [40.0, 40.0, 5.0]);
    let screw = |name: &str, x: f32, z: f32| boxed(name, [x, 10.0, z], [x + 4.0, 14.0, z + 3.0]);
    let c = run(vec![foot, screw("screw-1", 5.0, 4.0), screw("screw-2", 25.0, 4.0)], vec![thicker, screw("screw-1", 5.0, 5.0), screw("screw-2", 25.0, 5.0)]);
    let s = &c.summary;
    assert_eq!((s.changed, s.moved), (1, 2));
    assert_eq!(s.names(Change::Moved), ["screw-1", "screw-2"]);
    // Only the foot adds volume: 40 × 40 × 1 mm.
    assert!(near(s.added_mm3.unwrap(), 1600.0, 1e-3) && near(s.removed_mm3.unwrap(), 0.0, 1e-3), "{s:?}");
    assert!(s.words.starts_with("1 solid changed shape (foot), 2 moved (screw-1, screw-2): 1,600.0 mm³ added, 0.0 mm³ removed."), "{}", s.words);
    assert!(s.words.contains("screw-1 and screw-2 moved 1 mm without changing shape."), "{}", s.words);
}

#[test]
fn identical_files_compute_nothing_and_tint_nothing() {
    let solids = vec![boxed("a", [0.0; 3], [1.0; 3]), boxed("b", [2.0; 3], [3.0; 3])];
    let c = compare(&scene("same", solids.clone()), &scene("same", solids), &Options::default()).unwrap();
    assert_eq!(c.computed, 0);
    assert_eq!(c.summary.same, 2);
    assert!(c.summary.solids.is_empty() && !c.summary.shape_changed);
    assert_eq!(names(&c), ["a", "b"]);
    assert_eq!(c.summary.words, "Nothing changed: every solid is the same.");
}

#[test]
fn an_open_mesh_is_tinted_where_it_moved_and_its_volume_is_not_measured() {
    let sheet = |lift: f32| Solid {
        name: "sheet".into(),
        positions: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, lift], [0.0, 10.0, 0.0]],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
        ..Solid::default()
    };
    let c = run(vec![sheet(0.0)], vec![sheet(0.5)]);
    let s = &c.summary;
    assert!(!s.solids[0].closed);
    assert_eq!((s.added_mm3, s.removed_mm3), (None, None));
    assert!(near(s.moved_mm, 0.5, 1e-6), "{}", s.moved_mm);
    assert!(s.words.contains("the volume could not be measured"), "{}", s.words);
    let tinted = c.scene.solids.iter().find(|s| s.name == "tinted:sheet").unwrap();
    let colors = shown(tinted);
    let base = rgb(Options::default().base);
    let at = |p: [f32; 3]| tinted.positions.iter().zip(colors.clone()).filter(move |(q, _)| **q == p).map(|(_, c)| c);
    assert!(at([0.0, 0.0, 0.0]).all(|c| near3(c, base)), "a corner that did not move keeps the plain colour");
    assert!(at([10.0, 10.0, 0.5]).any(|c| !near3(c, base)), "the corner that moved is tinted");
}

#[test]
fn a_solid_that_goes_is_wholly_removed() {
    let s = run(vec![boxed("a", [0.0; 3], [2.0; 3]), boxed("b", [5.0; 3], [6.0; 3])], vec![boxed("a", [0.0; 3], [2.0; 3])]).summary;
    assert_eq!(s.names(Change::Removed), ["b"]);
    assert!(near(s.removed_mm3.unwrap(), 1.0, 1e-6));
    assert_eq!(s.words, "1 solid removed (b): 0.0 mm³ added, 1.0 mm³ removed. Size 2 × 2 × 2 mm, was 6 × 6 × 6 mm.");
}

#[test]
fn a_file_comparison_writes_a_scene_the_reader_reads_back() {
    let dir = std::env::temp_dir().join(format!("bomcad-compare-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, solids: Vec<Solid>| {
        let path = dir.join(name);
        std::fs::write(&path, bomcad_io::write_payload(&scene("", solids)).unwrap()).unwrap();
        path
    };
    let before = write("before.mesh", vec![boxed("wall", [0.0; 3], [40.0, 30.0, 10.0]), boxed("gone", [50.0; 3], [51.0; 3])]);
    let after = write("after.mesh", vec![boxed("wall", [0.0; 3], [41.0, 30.0, 10.0])]);
    let out = dir.join("compare.mesh");
    let mut seen = Vec::new();
    let made = compare_files(&before, &after, &Default::default(), &out, &Options::default(), &mut |done, total| {
        seen.push((done, total));
        true
    })
    .unwrap();
    assert_eq!(made.summary.changed, 1);
    assert_eq!(seen.last(), Some(&(2, 2)));
    let read = bomcad_io::load(&out, &Default::default()).unwrap();
    let got: Vec<&str> = read.solids.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(got, ["wall", "was:wall", "tinted:wall", "was:gone"]);
    assert!(read.solids[2].colors.is_some());
    let stopped = compare_files(&before, &after, &Default::default(), &dir.join("stopped.mesh"), &Options::default(), &mut |_, _| false);
    assert!(stopped.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn volumes_are_stated_only_as_finely_as_the_meshes_allow() {
    assert_eq!(to_precision(216.0, 0.0), Some(216.0));
    assert_eq!(to_precision(104.5, 40.0), Some(100.0));
    assert_eq!(to_precision(3.0, 40.0), None);
    assert_eq!(to_precision(720.0, 356.0), Some(700.0));
    assert_eq!(mm3(1234567.04), "1,234,567.0 mm³");
    assert_eq!(mm(0.02), "0.02");
    assert_eq!(mm(40.0), "40");
}

#[test]
fn fallback_matches_renamed_single_solid_rev_a_to_rev_b_without_false_delete_add() {
    let rev_a = Manifold::cube(50.0, 40.0, 12.0, false);
    // Rev B adds a 10 × 10 × 6 mm boss (+600 mm³ added, 0 mm³ removed)
    let boss = Manifold::cube(10.0, 10.0, 6.0, false).translate(20.0, 15.0, 12.0);
    let rev_b = rev_a.union(&boss);

    let before = scene("revA", vec![from_manifold("Bracket_RevA", &rev_a)]);
    let after = scene("revB", vec![from_manifold("Bracket_RevB", &rev_b)]);

    // Strict name-only compare falsely reports 1 removed + 1 added
    let strict = compare(&before, &after, &Options::default()).unwrap();
    assert_eq!((strict.summary.changed, strict.summary.added, strict.summary.removed), (0, 1, 1));

    // Fallback compare pairs Bracket_RevA <-> Bracket_RevB and computes exact +600 mm³ delta
    let c = compare_scenes_with_fallback(&before, &after).unwrap();
    let s = &c.summary;
    assert_eq!((s.same, s.changed, s.added, s.removed), (0, 1, 0, 0));
    assert!(s.shape_changed);
    assert!(near(s.added_mm3.unwrap(), 600.0, 1.0), "added_mm3 = {:?}", s.added_mm3);
    assert!(s.removed_mm3.unwrap_or(0.0) <= 1.0, "removed_mm3 = {:?}", s.removed_mm3);
    assert_eq!(s.solids[0].name, "Bracket_RevB");
    assert_eq!(s.solids[0].matched_from_name.as_deref(), Some("Bracket_RevA"));
}

#[test]
fn fallback_matches_renamed_solid_inside_multi_solid_assembly() {
    let plate = Manifold::cube(100.0, 80.0, 8.0, false);
    let rev_a = Manifold::cube(40.0, 30.0, 10.0, false).translate(10.0, 10.0, 8.0);
    // Rev B removes a 6×6×10 pocket (-360 mm³) and renames Bracket_RevA -> Bracket_RevB
    let rev_b = rev_a.difference(&Manifold::cube(6.0, 6.0, 20.0, false).translate(25.0, 20.0, 5.0));
    let new_pin = Manifold::cube(4.0, 4.0, 20.0, false).translate(85.0, 65.0, 8.0);

    let before = scene(
        "asmA",
        vec![from_manifold("BasePlate", &plate), from_manifold("Bracket_RevA", &rev_a)],
    );
    let after = scene(
        "asmB",
        vec![
            from_manifold("BasePlate", &plate),
            from_manifold("Bracket_RevB", &rev_b),
            from_manifold("DowelPin", &new_pin),
        ],
    );

    let c = compare_scenes_with_fallback(&before, &after).unwrap();
    let s = &c.summary;
    assert_eq!((s.same, s.changed, s.added, s.removed), (1, 1, 1, 0));
    let changed = s.solids.iter().find(|x| x.change == Change::Changed).unwrap();
    assert_eq!(changed.name, "Bracket_RevB");
    assert_eq!(changed.matched_from_name.as_deref(), Some("Bracket_RevA"));
    assert!(near(changed.removed_mm3.unwrap(), 360.0, 1.0));
    assert!(changed.added_mm3.unwrap_or(0.0) <= 1.0);
}
