use bomcad_pick::read::{Measured, Options, read};
use bomcad_pick::{Compose, Pick, compose, parse};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
struct Case {
    name: String,
    request: Compose,
    text: String,
}

#[derive(Deserialize)]
struct Refusal {
    name: String,
    text: String,
    line: usize,
}

fn cases() -> Vec<Case> {
    serde_json::from_str(bomcad_pick::FIXTURE).unwrap()
}

#[test]
fn the_fixture_composes_byte_for_byte() {
    for case in cases() {
        assert_eq!(compose(&case.request).unwrap(), case.text, "{}", case.name);
    }
}

#[test]
fn the_fixture_parses_back_to_its_own_text() {
    for case in cases() {
        let parsed = parse(&case.text).unwrap_or_else(|e| panic!("{}: {e:#}", case.name));
        assert_eq!(compose(&parsed).unwrap(), case.text, "{}", case.name);
        assert_eq!(parsed.picks.len(), case.request.picks.len(), "{}", case.name);
        for (got, want) in parsed.picks.iter().zip(&case.request.picks) {
            assert_eq!(got.kind(), want.kind(), "{}", case.name);
        }
    }
}

#[test]
fn the_fixture_covers_every_kind() {
    let mut kinds: Vec<&str> = cases().iter().flat_map(|c| c.request.picks.iter().map(Pick::kind).collect::<Vec<_>>()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(
        kinds,
        ["arc", "box", "circle", "click", "curved", "cylinder", "face", "plane", "solid", "sources", "straight", "view"]
    );
}

#[test]
fn exact_numbers_parse_to_the_request() {
    for name in ["straight edge with a label and words", "plane", "box", "sources records", "several picks combine"] {
        let case = cases().into_iter().find(|c| c.name == name).unwrap();
        assert_eq!(parse(&case.text).unwrap(), case.request, "{name}");
    }
}

#[test]
fn refusals_name_their_line() {
    let refusals: Vec<Refusal> = serde_json::from_str(include_str!("../fixtures/refused.json")).unwrap();
    assert!(refusals.len() >= 10);
    for r in refusals {
        let error = format!("{:#}", parse(&r.text).expect_err(&r.name));
        assert!(error.starts_with(&format!("line {}:", r.line)), "{}: {error}", r.name);
        let bad = r.text.split('\n').nth(r.line - 1).unwrap().trim();
        assert!(error.ends_with(bad), "{}: {error}", r.name);
    }
}

#[test]
fn the_demo_is_the_fixture() {
    assert_eq!(bomcad_pick::cli::demo().unwrap(), cases()[0].text);
}

/// A 10 mm cube from the origin, one CAD face per side, two triangles each, with sources.
fn cube() -> Scene {
    let sides: [(V, V, V); 6] = [
        ([0., 0., 1.], [1., 0., 0.], [0., 1., 0.]),
        ([0., 0., -1.], [0., 1., 0.], [1., 0., 0.]),
        ([1., 0., 0.], [0., 1., 0.], [0., 0., 1.]),
        ([-1., 0., 0.], [0., 0., 1.], [0., 1., 0.]),
        ([0., 1., 0.], [0., 0., 1.], [1., 0., 0.]),
        ([0., -1., 0.], [1., 0., 0.], [0., 0., 1.]),
    ];
    type V = [f64; 3];
    let mut solid = Solid { name: "cube".into(), ..Solid::default() };
    let mut sources = Vec::new();
    for (i, (n, u, v)) in sides.iter().enumerate() {
        let center: V = std::array::from_fn(|k| 5. + 5. * n[k]);
        let base = solid.positions.len() as u32;
        for (su, sv) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
            let p: V = std::array::from_fn(|k| center[k] + 5. * su * u[k] + 5. * sv * v[k]);
            solid.positions.push(p.map(|x| x as f32));
            solid.normals.push(n.map(|x| x as f32));
        }
        solid.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        solid.faces.push([2 * i as u32, 2 * i as u32 + 1]);
        sources.push(vec![json!({"op": "extrude", "src": format!("cube.rs:{}", 10 + i)})]);
    }
    solid.face_sources = Some(sources);
    solid.features = vec![json!({"id": "lid", "label": "top", "triangles": [[0, 1]]})];
    Scene { digest: "0".repeat(64), format: Format::Payload, units: Units::Millimetre, up: Up::Z, solids: vec![solid], meta: Value::Null }
}

#[test]
fn a_plane_on_the_cube_top_names_its_face_and_source() {
    let scene = cube();
    let report = read(&scene, None, "face: plane · n x=0 y=0 z=1 · thru x=5 y=5 z=10", &Options::default()).unwrap();
    let pick = &report.picks[0];
    let on = pick.drawn.probes[0].on.as_ref().expect("on the top");
    assert_eq!((on.solid.as_str(), on.face), ("cube", Some(0)));
    assert!(on.distance.abs() < 1e-9);
    assert_eq!(on.sources.as_ref().unwrap()[0]["src"], "cube.rs:10");
    assert_eq!(pick.drawn.probes[0].features[0]["id"], "lid");
    match &pick.drawn.measured {
        Measured::Plane { normal, flatness, angle, offset, region, .. } => {
            assert!((normal[2] - 1.).abs() < 1e-9 && flatness.abs() < 1e-9 && angle.abs() < 1e-6 && offset.abs() < 1e-9);
            assert_eq!(region.triangles, 2);
            assert!((region.area - 100.).abs() < 1e-6);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_point_five_millimetres_off_is_not_on_a_surface() {
    let scene = cube();
    let report = read(&scene, None, "click: x=5 y=5 z=15", &Options::default()).unwrap();
    let probe = &report.picks[0].drawn.probes[0];
    assert!(probe.on.is_none());
    assert!((probe.nearest.as_ref().unwrap().distance - 5.).abs() < 1e-9);
    assert!(matches!(report.picks[0].drawn.measured, Measured::Nothing { .. }));
    let text = bomcad_pick::read::print(&report);
    assert!(text.contains("not on a surface within 1.000 mm"), "{text}");
    let wide = read(&scene, None, "click: x=5 y=5 z=15", &Options { radius: 6. }).unwrap();
    assert!(wide.picks[0].drawn.probes[0].on.is_some());
}

#[test]
fn a_straight_edge_on_the_cube_runs_between_two_faces() {
    let scene = cube();
    let report = read(
        &scene,
        None,
        "edge: x=0 y=0 z=10 → x=10 y=0 z=10 · len 10.000 · straight · dir x=1.000 y=0.000 z=0.000",
        &Options::default(),
    )
    .unwrap();
    match &report.picks[0].drawn.measured {
        Measured::Straight { length, deviation, faces, .. } => {
            assert!((length - 10.).abs() < 1e-6 && deviation.abs() < 1e-6);
            let mut held: Vec<Option<usize>> = faces.iter().map(|h| h.face).collect();
            held.sort();
            assert_eq!(held, [Some(0), Some(5)]);
        }
        other => panic!("{other:?}"),
    }
    let off = read(&scene, None, "edge: x=0 y=3 z=10 → x=10 y=3 z=10 · len 10.000 · straight · dir x=1.000 y=0.000 z=0.000", &Options::default()).unwrap();
    assert!(matches!(off.picks[0].drawn.measured, Measured::Nothing { .. }));
}

#[test]
fn a_box_and_a_solid_line_select_what_they_name() {
    let scene = cube();
    let report = read(&scene, None, "solid: cube\nbox: x=-1 y=-1 z=9 to x=11 y=11 z=11", &Options::default()).unwrap();
    match &report.picks[0].drawn.measured {
        Measured::Box { faces } => assert_eq!(faces.len(), 5),
        other => panic!("{other:?}"),
    }
    let error = read(&scene, None, "solid: lid\nclick: x=5 y=5 z=10", &Options::default()).unwrap_err();
    assert!(error.to_string().contains("solid: lid names no solid"), "{error}");
}

fn tube_collar() -> Scene {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/scenes/tube-collar.mesh");
    bomcad_io::load(&path, &bomcad_io::LoadOptions::default()).unwrap()
}

#[test]
fn the_tube_collar_bore_reads_as_its_cylinder() {
    let scene = tube_collar();
    let text = compose(&Compose {
        file: Some("examples/scenes/tube-collar.mesh".into()),
        picks: vec![
            Pick::Solid { name: "tube-collar-water".into() },
            Pick::Cylinder { r: 3.34, axis: [0., 0., 0.], dir: [0., 1., 0.], label: Some("bore".into()), text: None },
            Pick::Face { point: [3.34, 15., 0.], text: Some("bore wall".into()) },
            Pick::Circle { center: [0., 0., 0.], d: 6.68, axis: [0., 1., 0.], circumference: 20.987, label: None, text: None },
        ],
    })
    .unwrap();
    let report = read(&scene, None, &text, &Options::default()).unwrap();
    let from_bore = |sources: &Option<Vec<Value>>| {
        let record = &sources.as_ref().unwrap()[0];
        record["src"].as_str().unwrap().ends_with("tube_collar.rs:64") && record["op"] == "cylinder"
    };
    match &report.picks[0].drawn.measured {
        Measured::Cylinder { r, dir, extent, faces, .. } => {
            assert!((r - 3.34).abs() < 1e-3, "r {r}");
            assert!((dir[1] - 1.).abs() < 1e-9);
            assert!(extent[0].abs() < 1e-3 && (extent[1] - 30.).abs() < 1e-3, "{extent:?}");
            assert_eq!(faces[0].face, Some(12));
            assert!(from_bore(&faces[0].sources));
        }
        other => panic!("{other:?}"),
    }
    let probe = &report.picks[1].drawn.probes[0];
    let on = probe.on.as_ref().expect("the bore wall");
    assert_eq!(on.face, Some(12));
    assert!(on.distance < 0.01, "{}", on.distance);
    assert!(from_bore(&on.sources));
    match &report.picks[2].drawn.measured {
        Measured::Circle { d, center, roundness, closed, faces, .. } => {
            assert!((d - 6.68).abs() < 1e-3, "d {d}");
            assert!(center.iter().all(|c| c.abs() < 1e-3), "{center:?}");
            assert!(*roundness < 1e-3 && *closed);
            assert!(faces.iter().any(|h| h.face == Some(12)));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_cut_of_every_fixture_line_reads_or_refuses_without_panicking() {
    for case in cases() {
        for line in case.text.split('\n') {
            for (i, _) in line.char_indices() {
                let _ = parse(&line[..i]);
                let _ = parse(&line[i..]);
                let _ = parse(&format!("{}\"{}", &line[..i], &line[i..]));
            }
        }
    }
}

#[test]
fn the_command_surface_runs() {
    use bomcad_pick::cli::{PickArgs, PickCommand, run};
    let unlinked = |_: &bomcad_pick::parse::Parsed| -> anyhow::Result<String> { anyhow::bail!("no link was asked for") };
    let demo = run(None, &PickArgs { command: PickCommand::Demo }, &unlinked).unwrap();
    assert_eq!(demo, Value::String(cases()[0].text.clone()));
    let dir = std::env::temp_dir().join(format!("bomcad-pick-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let text = dir.join("pick.txt");
    std::fs::write(&text, "face: plane · n x=0 y=0 z=1 · thru x=5 y=5 z=10\n").unwrap();
    let scene = std::sync::Arc::new(cube());
    let read = PickCommand::Read { text: text.clone(), radius: 1., printed: None, json: true };
    let reply = run(Some(&scene), &PickArgs { command: read.clone() }, &unlinked).unwrap();
    assert_eq!(reply["picks"][0]["drawn"]["probes"][0]["on"]["face"], 0);
    assert!(run(None, &PickArgs { command: read }, &unlinked).is_err());
    let link = PickCommand::Link { text };
    let linked = run(None, &PickArgs { command: link }, &|parsed| Ok(format!("{} pick", parsed.lines.len()))).unwrap();
    assert_eq!(linked, Value::String("1 pick".into()), "the text is checked and handed to the link writer");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_printed_stl_is_read_beside_the_drawn_scene() {
    let drawn = cube();
    let mut bytes = vec![0u8; 80];
    let solid = &drawn.solids[0];
    bytes.extend((solid.triangle_count() as u32).to_le_bytes());
    for t in 0..solid.triangle_count() {
        bytes.extend([0f32; 3].iter().flat_map(|v| v.to_le_bytes()));
        for corner in solid.triangle(t) {
            // The print stands 0.2 mm taller than the drawing.
            let lifted = [corner[0], corner[1], if corner[2] > 5. { corner[2] + 0.2 } else { corner[2] }];
            bytes.extend(lifted.iter().flat_map(|v| v.to_le_bytes()));
        }
        bytes.extend([0u8; 2]);
    }
    let path = std::env::temp_dir().join(format!("bomcad-pick-printed-{}.stl", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let printed = bomcad_io::load(&path, &bomcad_io::LoadOptions::default()).unwrap();
    std::fs::remove_file(&path).unwrap();
    let report = read(&drawn, Some(("cube.stl", &printed)), "face: plane · n x=0 y=0 z=1 · thru x=5 y=5 z=10", &Options::default()).unwrap();
    let pick = &report.picks[0];
    assert_eq!(report.surfaces[1].surface, "printed");
    let on = pick.printed.as_ref().unwrap().probes[0].on.as_ref().unwrap();
    assert!((on.distance - 0.2).abs() < 1e-5, "{}", on.distance);
    assert_eq!(on.face, None);
    match &pick.printed.as_ref().unwrap().measured {
        Measured::Plane { offset, region, flatness, .. } => {
            assert!((offset + 0.2).abs() < 1e-5, "{offset}");
            assert_eq!(region.kind, "flat region");
            assert_eq!(region.triangles, 2);
            assert!(flatness.abs() < 1e-5);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_quarter_of_the_bore_rim_reads_as_an_arc_either_way_round() {
    let scene = tube_collar();
    let quarter = std::f64::consts::FRAC_PI_2 * 3.34;
    for (b, other) in [([0., 0., -3.34], [0., 0., 3.34]), ([0., 0., 3.34], [0., 0., -3.34])] {
        let arc = Pick::Arc { a: [3.34, 0., 0.], b, center: [0.; 3], axis: [0., 1., 0.], r: 3.34, length: quarter, label: None, text: None };
        let text = compose(&Compose { file: None, picks: vec![arc] }).unwrap();
        let report = read(&scene, None, &text, &Options::default()).unwrap();
        match &report.picks[0].drawn.measured {
            Measured::Arc { r, length, a: ma, b: mb, .. } => {
                assert!((r - 3.34).abs() < 1e-3, "r {r}");
                assert!((length - quarter).abs() < 0.01, "length {length}");
                let near = |p: &[f64; 3], q: [f64; 3]| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-3);
                assert!(near(ma, [3.34, 0., 0.]) && near(mb, b), "{ma:?} {mb:?}");
                assert!(!near(mb, other));
            }
            other => panic!("{other:?}"),
        }
    }
}
