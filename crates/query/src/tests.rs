use super::*;
use bomcad_scene::{Format, Solid, Units, Up};

/// An axis-aligned cube with outward winding, two triangles per face, and a `top` feature.
fn cube(name: &str, size: f32, at: [f32; 3]) -> Solid {
    let h = size / 2.0;
    let positions: Vec<[f32; 3]> = (0..8)
        .map(|v| {
            let s = |bit: u32| if v & bit != 0 { h } else { -h };
            [at[0] + s(1), at[1] + s(2), at[2] + s(4)]
        })
        .collect();
    let indices = vec![
        0, 2, 3, 0, 3, 1, // -z
        4, 5, 7, 4, 7, 6, // +z
        0, 1, 5, 0, 5, 4, // -y
        2, 6, 7, 2, 7, 3, // +y
        0, 4, 6, 0, 6, 2, // -x
        1, 3, 7, 1, 7, 5, // +x
    ];
    Solid {
        name: name.into(),
        normals: positions.clone(),
        positions,
        indices,
        faces: (0..6).map(|f| [f * 2, f * 2 + 1]).collect(),
        features: vec![json!({"id": "top", "label": "Top face", "triangles": [[2, 3]]})],
        ..Solid::default()
    }
}

fn scene(solids: Vec<Solid>) -> Prepared {
    Prepared::new(Arc::new(Scene {
        digest: "0123abcd".into(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: Value::Null,
    }))
}

fn ask(prepared: &Prepared, query: Value) -> Result<Value> {
    answer(prepared, &serde_json::from_value(query)?)
}

fn near(a: &Value, b: f64) {
    let a = a.as_f64().unwrap_or_else(|| panic!("{a} is not a number"));
    assert!((a - b).abs() < 1e-6, "{a} != {b}");
}

#[test]
fn cubes_three_millimetres_apart() -> Result<()> {
    let p = scene(vec![
        cube("left", 2.0, [0.0; 3]),
        cube("right", 2.0, [5.0, 0.0, 0.0]),
    ]);
    let r = ask(&p, json!({"op": "gap", "a": "left", "b": "right"}))?;
    assert_eq!(r["digest"], "0123abcd");
    let g = &r["data"]["gap"];
    near(&g["surface_distance_mm"], 3.0);
    near(&g["clearance_mm"], 3.0);
    near(&g["intersection_volume_mm3"], 0.0);
    near(&g["point_a"][0], 1.0);
    near(&g["point_b"][0], 4.0);
    assert_eq!(g["unknown"], json!([]));
    assert_eq!(r["data"]["a"], json!({"id": "#0", "name": "left"}));
    Ok(())
}

#[test]
fn overlapping_cubes_share_a_known_volume() -> Result<()> {
    let p = scene(vec![
        cube("a", 2.0, [0.0; 3]),
        cube("b", 2.0, [1.0, 0.0, 0.0]),
    ]);
    let r = ask(&p, json!({"op": "overlap", "a": "a", "b": "b"}))?;
    near(&r["data"]["volume_mm3"], 4.0);
    let g = ask(&p, json!({"op": "gap", "a": "a", "b": "b"}))?;
    near(&g["data"]["gap"]["clearance_mm"], 0.0);
    Ok(())
}

#[test]
fn a_contained_cube_has_surface_distance_but_no_clearance() -> Result<()> {
    let p = scene(vec![
        cube("outer", 10.0, [0.0; 3]),
        cube("inner", 2.0, [0.0; 3]),
    ]);
    let g = &ask(&p, json!({"op": "gap", "a": "outer", "b": "inner"}))?["data"]["gap"];
    near(&g["surface_distance_mm"], 4.0);
    near(&g["clearance_mm"], 0.0);
    near(&g["intersection_volume_mm3"], 8.0);
    Ok(())
}

#[test]
fn a_ray_names_the_face_and_feature_it_hits() -> Result<()> {
    let p = scene(vec![
        cube("box", 2.0, [0.0; 3]),
        cube("far", 2.0, [0.0, 0.0, -10.0]),
    ]);
    let r = ask(
        &p,
        json!({"op": "ray", "origin": [0.2, 0.3, 10.0], "direction": [0.0, 0.0, -2.0]}),
    )?;
    let c = &r["data"]["closest"];
    assert_eq!(c["part"]["name"], "box");
    near(&c["hit"]["distance_mm"], 9.0);
    near(&c["hit"]["point"][2], 1.0);
    near(&c["hit"]["normal"][2], 1.0);
    assert_eq!(c["hit"]["face"], 1);
    assert_eq!(c["hit"]["features"], json!(["box::top"]));
    let miss = ask(
        &p,
        json!({"op": "ray", "origin": [5.0, 0.0, 10.0], "direction": [0.0, 0.0, -1.0]}),
    )?;
    assert!(miss["data"]["closest"].is_null());
    let only = ask(
        &p,
        json!({"op": "ray", "part": "far", "origin": [0.0, 0.0, 10.0], "direction": [0.0, 0.0, -1.0]}),
    )?;
    near(&only["data"]["closest"]["hit"]["distance_mm"], 19.0);
    assert!(
        ask(
            &p,
            json!({"op": "ray", "origin": [0.0, 0.0, 0.0], "direction": [0.0, 0.0, 0.0]})
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn a_section_through_a_cube_crosses_its_eight_side_triangles() -> Result<()> {
    let p = scene(vec![cube("box", 2.0, [0.0; 3])]);
    let r = ask(
        &p,
        json!({"op": "section", "part": "box", "normal": [0.0, 0.0, 2.0], "offset": 0.0}),
    )?;
    let segments = r["data"]["section"]["segments"].as_array().unwrap();
    assert_eq!(segments.len(), 8);
    let length: f64 = segments
        .iter()
        .map(|s| {
            let (a, b) = (&s["points"][0], &s["points"][1]);
            (0..3)
                .map(|k| (a[k].as_f64().unwrap() - b[k].as_f64().unwrap()).powi(2))
                .sum::<f64>()
                .sqrt()
        })
        .sum();
    assert!((length - 8.0).abs() < 1e-9);
    let top = ask(
        &p,
        json!({"op": "section", "part": "box", "normal": [0.0, 0.0, 1.0], "offset": 1.0}),
    )?;
    assert_eq!(top["data"]["section"]["coplanar_triangles"], json!([2, 3]));
    assert!(
        ask(
            &p,
            json!({"op": "section", "part": "box", "normal": [0.0, 0.0, 0.0], "offset": 0.0})
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn a_move_reports_the_interference_it_would_create() -> Result<()> {
    let p = scene(vec![
        cube("a", 2.0, [0.0; 3]),
        cube("b", 2.0, [5.0, 0.0, 0.0]),
        cube("c", 2.0, [0.0, 50.0, 0.0]),
    ]);
    let r = ask(
        &p,
        json!({"op": "move", "part": "a", "by": [4.0, 0.0, 0.0]}),
    )?;
    let d = &r["data"];
    assert_eq!(d["overlaps"].as_array().unwrap().len(), 1);
    assert_eq!(d["overlaps"][0]["part"]["name"], "b");
    near(&d["overlaps"][0]["volume_mm3"], 4.0);
    assert_eq!(d["complete"], true);
    near(&d["bounds_mm"][0][0], 3.0);
    let clear = ask(
        &p,
        json!({"op": "move", "part": "a", "by": [0.0, 0.0, 9.0], "against": "b"}),
    )?;
    assert!(clear["data"]["overlaps"].as_array().unwrap().is_empty());
    let small = ask(
        &p,
        json!({"op": "move", "part": "a", "by": [4.0, 0.0, 0.0], "min_volume": 5.0}),
    )?;
    assert!(small["data"]["overlaps"].as_array().unwrap().is_empty());
    assert_eq!(small["data"]["min_volume_mm3"], 5.0);
    // The scene is unchanged by a trial move.
    near(
        &ask(&p, json!({"op": "gap", "a": "a", "b": "b"}))?["data"]["gap"]["surface_distance_mm"],
        3.0,
    );
    Ok(())
}

#[test]
fn selectors_prefer_exact_names_and_explain_ambiguity() -> Result<()> {
    let p = scene(vec![
        cube("pump", 1.0, [0.0; 3]),
        cube("Pump-A", 1.0, [3.0, 0.0, 0.0]),
        cube("pump-b", 1.0, [6.0, 0.0, 0.0]),
    ]);
    let s = p.scene();
    assert_eq!(one(s, "PUMP")?, 0);
    assert_eq!(one(s, "pump-a")?, 1);
    assert_eq!(one(s, "#2")?, 2);
    let e = one(s, "pump-").unwrap_err().to_string();
    assert!(e.contains("matches 2 solids: #1 Pump-A, #2 pump-b"), "{e}");
    assert!(
        one(s, "#3")
            .unwrap_err()
            .to_string()
            .contains("no solid matches")
    );
    assert!(one(s, "valve").is_err());
    let w = ask(&p, json!({"op": "where", "pattern": "pump"}))?;
    assert_eq!(w["data"]["parts"].as_array().unwrap().len(), 1);
    assert!(w["data"]["scene_triangles"].is_null());
    let all = ask(&p, json!({"op": "where"}))?;
    assert_eq!(all["data"]["parts"].as_array().unwrap().len(), 3);
    assert_eq!(all["data"]["scene_triangles"], 36);
    near(&all["data"]["parts"][1]["min_mm"][0], 2.5);
    near(&all["data"]["parts"][1]["size_mm"][1], 1.0);
    let e = ask(&p, json!({"op": "gap", "a": "pump-", "b": "pump"}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("#1 Pump-A, #2 pump-b"), "{e}");
    Ok(())
}

#[test]
fn an_open_surface_has_no_solid_clearance() -> Result<()> {
    let open = Solid {
        name: "sheet".into(),
        positions: vec![[-0.3, -0.3, 0.5], [0.3, -0.3, 0.5], [0.0, 0.3, 0.5]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        indices: vec![0, 1, 2],
        ..Solid::default()
    };
    let p = scene(vec![open, cube("box", 2.0, [0.0, 0.0, 0.5])]);
    let g = &ask(&p, json!({"op": "gap", "a": "sheet", "b": "box"}))?["data"]["gap"];
    assert!(g["clearance_mm"].is_null());
    assert!(g["intersection_volume_mm3"].is_null());
    assert_eq!(
        g["unknown"],
        json!(["intersection_volume_mm3", "clearance_mm"])
    );
    assert!(
        g["volume_error"]
            .as_str()
            .unwrap()
            .contains("not a closed solid")
    );
    let o = &ask(&p, json!({"op": "overlap", "a": "sheet", "b": "box"}))?["data"];
    assert!(o["volume_mm3"].is_null());
    assert_eq!(o["unknown"], json!(["volume_mm3"]));
    let m = &ask(
        &p,
        json!({"op": "move", "part": "box", "by": [0.0, 0.0, 0.1]}),
    )?["data"];
    assert_eq!(m["complete"], false);
    assert_eq!(m["unknown"][0]["part"]["name"], "sheet");
    Ok(())
}

#[test]
fn features_are_surfaces_without_volume() -> Result<()> {
    let p = scene(vec![
        cube("box", 2.0, [0.0; 3]),
        cube("lid", 2.0, [0.0, 0.0, 5.0]),
    ]);
    let f = ask(&p, json!({"op": "features", "pattern": "box"}))?;
    let list = f["data"]["features"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "box::top");
    near(&list[0]["min_mm"][2], 1.0);
    assert_eq!(list[0]["triangle_count"], 2);
    let w = ask(&p, json!({"op": "where", "pattern": "lid::TOP"}))?;
    assert_eq!(w["data"]["features"][0]["name"], "lid::top");
    let g = ask(&p, json!({"op": "gap", "a": "box::top", "b": "lid"}))?;
    assert_eq!(g["data"]["gap"]["surface_only"], true);
    near(&g["data"]["gap"]["surface_distance_mm"], 3.0);
    assert_eq!(g["data"]["a"]["body_id"], "#0");
    assert!(
        ask(
            &p,
            json!({"op": "move", "part": "box::top", "by": [0.0, 0.0, 1.0], "against": "lid"})
        )?["data"]["unknown"][0]["error"]
            .as_str()
            .unwrap()
            .contains("no volume")
    );
    assert!(
        ask(&p, json!({"op": "gap", "a": "box::nope", "b": "lid"}))
            .unwrap_err()
            .to_string()
            .contains("no feature")
    );
    Ok(())
}

#[test]
fn around_ranks_neighbours_by_clearance() -> Result<()> {
    let p = scene(vec![
        cube("hub", 2.0, [0.0; 3]),
        cube("near", 2.0, [4.0, 0.0, 0.0]),
        cube("far", 2.0, [40.0, 0.0, 0.0]),
    ]);
    let r = ask(&p, json!({"op": "around", "part": "hub", "within": 5.0}))?;
    let n = r["data"]["neighbors"].as_array().unwrap();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0]["name"], "near");
    near(&n[0]["distance_mm"], 2.0);
    assert_eq!(r["data"]["candidate_solids"], 1);
    assert!(ask(&p, json!({"op": "around", "part": "hub", "within": -1.0})).is_err());
    Ok(())
}

#[test]
fn queries_parse_strictly_and_fill_defaults() {
    let q: Query =
        serde_json::from_value(json!({"op": "move", "part": "a", "by": [1, 2, 3]})).unwrap();
    assert!(matches!(q, Query::Move { min_volume, against: None, .. } if min_volume == 1e-6));
    let q: Query =
        serde_json::from_value(json!({"op": "ray", "origin": [0, 0, 0], "direction": [0, 0, 1]}))
            .unwrap();
    assert!(matches!(q, Query::Ray { max_distance, part: None, .. } if max_distance == 1e6));
    assert!(
        serde_json::from_value::<Query>(json!({"op": "gap", "a": "x", "b": "y", "c": "z"}))
            .is_err()
    );
    assert!(serde_json::from_value::<Query>(json!({"op": "teleport"})).is_err());
}

#[test]
fn memory_grows_as_meshes_and_solids_are_built() -> Result<()> {
    let p = scene(vec![
        cube("a", 2.0, [0.0; 3]),
        cube("b", 2.0, [1.0, 0.0, 0.0]),
    ]);
    let cold = p.memory_estimate();
    ask(&p, json!({"op": "where"}))?;
    assert_eq!(p.memory_estimate(), cold);
    ask(&p, json!({"op": "overlap", "a": "a", "b": "b"}))?;
    assert!(p.memory_estimate() > cold);
    Ok(())
}

#[test]
fn a_partial_scene_names_solids_by_their_place_in_the_file() -> Result<()> {
    let names: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
    let scene = Arc::new(Scene {
        digest: "0123abcd".into(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids: vec![cube("c", 2.0, [5.0, 0.0, 0.0]), cube("a", 2.0, [0.0; 3])],
        meta: Value::Null,
    });
    let p = Prepared::partial(scene.clone(), &[2, 0], names.clone())?;
    assert!(!p.is_whole());
    let g = ask(&p, json!({"op": "gap", "a": "#2", "b": "a"}))?;
    assert_eq!(g["data"]["a"], json!({"id": "#2", "name": "c"}));
    assert_eq!(g["data"]["b"], json!({"id": "#0", "name": "a"}));
    near(&g["data"]["gap"]["clearance_mm"], 3.0);
    let w = ask(&p, json!({"op": "where", "pattern": "c"}))?;
    assert_eq!(w["data"]["parts"][0]["id"], "#2");
    assert_eq!(w["data"]["scene_solids"], 3);
    assert!(w["data"]["scene_triangles"].is_null());
    assert!(
        ask(&p, json!({"op": "gap", "a": "b", "b": "a"}))
            .unwrap_err()
            .to_string()
            .contains("#1 was not read")
    );
    assert!(
        ask(&p, json!({"op": "around", "part": "a", "within": 9.0}))
            .unwrap_err()
            .to_string()
            .contains("every solid")
    );
    assert!(
        ask(
            &p,
            json!({"op": "ray", "origin": [0, 0, 9], "direction": [0, 0, -1]})
        )
        .is_err()
    );
    assert!(Prepared::partial(scene, &[1, 0], names).is_err());
    Ok(())
}

#[test]
fn overlap_over_globs_lists_every_pair_that_cuts_in_worst_first() -> Result<()> {
    let p = scene(vec![
        cube("plate", 4.0, [0.0; 3]),
        cube("pin_1", 2.0, [2.0, 0.0, 0.0]),
        cube("pin_2", 2.0, [-1.5, 0.0, 0.0]),
        cube("far", 2.0, [50.0, 0.0, 0.0]),
    ]);
    let d = &ask(&p, json!({"op": "overlap", "a": "*", "b": "*"}))?["data"];
    assert_eq!(d["pairs_named"], 6);
    assert_eq!(d["pairs_measured"], 2);
    let found = d["overlaps"].as_array().unwrap();
    assert_eq!(found.len(), 2, "{d}");
    assert_eq!((found[0]["a"]["name"].as_str(), found[0]["b"]["name"].as_str()), (Some("plate"), Some("pin_2")));
    near(&found[0]["volume_mm3"], 6.0);
    near(&found[1]["volume_mm3"], 4.0);
    let one_side = &ask(&p, json!({"op": "overlap", "a": "pin_?", "b": "plate"}))?["data"];
    assert_eq!(one_side["pairs_named"], 2);
    let none = ask(&p, json!({"op": "overlap", "a": "bolt*", "b": "*"})).unwrap_err();
    assert!(format!("{none:#}").contains("no solid matches \"bolt*\"; use bomcad where"), "{none:#}");
    Ok(())
}

#[test]
fn gap_over_globs_finds_the_least_clearance_and_its_pair() -> Result<()> {
    let p = scene(vec![
        cube("base", 2.0, [0.0; 3]),
        cube("near", 2.0, [0.0, 0.0, 2.5]),
        cube("nearer", 2.0, [2.25, 0.0, 0.0]),
        cube("far", 2.0, [40.0, 0.0, 0.0]),
    ]);
    let d = &ask(&p, json!({"op": "gap", "a": "base", "b": "*"}))?["data"];
    assert_eq!(d["pairs_named"], 3);
    assert_eq!(d["b"]["name"], "nearer");
    near(&d["gap"]["clearance_mm"], 0.25);
    assert_eq!(d["pairs_at_least"], 1);
    Ok(())
}

#[test]
fn touching_solids_say_where_and_which_way_the_faces_meet() -> Result<()> {
    let p = scene(vec![cube("lid", 2.0, [0.0, 0.0, 2.0]), cube("box", 2.0, [0.5, 0.0, 0.0])]);
    let g = &ask(&p, json!({"op": "gap", "a": "lid", "b": "box"}))?["data"]["gap"];
    near(&g["clearance_mm"], 0.0);
    near(&g["intersection_volume_mm3"], 0.0);
    let (a, b) = (g["point_a"].as_array().unwrap(), g["point_b"].as_array().unwrap());
    near(&a[2], 1.0);
    near(&b[2], 1.0);
    assert!(a[0].as_f64().unwrap() >= -0.5 - 1e-9 && a[0].as_f64().unwrap() <= 1.0 + 1e-9, "{g}");
    assert_eq!(g["normal_a"], json!([0.0, 0.0, -1.0]));
    Ok(())
}

#[test]
fn a_ray_from_inside_a_solid_leaves_through_a_face_whose_outward_normal_it_names() -> Result<()> {
    let p = scene(vec![cube("lid", 2.0, [0.0; 3])]);
    let c = &ask(&p, json!({"op": "ray", "origin": [0.0, 0.0, 0.5], "direction": [0.0, 0.0, -1.0]}))?["data"]["closest"];
    near(&c["hit"]["distance_mm"], 1.5);
    assert_eq!(c["hit"]["normal"], json!([0.0, 0.0, -1.0]));
    assert_eq!(c["hit"]["leaving"], true);
    let from_above = &ask(&p, json!({"op": "ray", "origin": [0.0, 0.0, 5.0], "direction": [0.0, 0.0, -1.0]}))?["data"]["closest"];
    assert_eq!(from_above["hit"]["normal"], json!([0.0, 0.0, 1.0]));
    assert_eq!(from_above["hit"]["leaving"], false);
    Ok(())
}

#[test]
fn cnc_analysis_query_and_dual_display_units_report_imperial_metrics() -> Result<()> {
    let p = scene(vec![cube("block", 25.4, [0.0; 3])]);
    let cnc = ask(&p, json!({"op": "cnc_analysis", "units": "dual"}))?;
    let solid = &cnc["data"]["solids"][0];
    near(&solid["volume_in3"], 1.0);
    near(&solid["obb_in"][0], 1.0);
    assert!(solid["recommended_bar_stock_in"]["billet_volume_in3"].as_f64().unwrap() > 1.0);
    assert!(solid["mrr_pct"].as_f64().unwrap() > 0.0);
    assert!(solid["estimated_setups"].as_u64().unwrap() >= 1);
    assert!(solid["alloy_mass_lb"]["6061-T6"].as_f64().unwrap() > 0.09);
    assert!(solid["alloy_mass_lb"]["304 SS"].as_f64().unwrap() > 0.28);
    assert!(solid["alloy_mass_lb"]["1018 Steel"].as_f64().unwrap() > 0.27);
    assert!(solid["alloy_mass_lb"]["Delrin"].as_f64().unwrap() > 0.04);

    let where_dual = answer_with_units(
        &p,
        &Query::Where { pattern: String::new() },
        DisplayUnits::Dual,
    )?;
    assert_eq!(where_dual["display_units"], "dual");
    let part = &where_dual["data"]["parts"][0];
    near(&part["size_in"][0], 1.0);
    near(&part["volume_in3"], 1.0);
    assert!(part["alloy_mass_lb"]["6061-T6"].as_f64().unwrap() > 0.09);
    Ok(())
}
