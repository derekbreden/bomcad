use super::payload_files::temp_dir;
use super::*;
use std::io::Write;

fn corners(solid: &Solid) -> Vec<[f32; 3]> {
    (0..solid.triangle_count()).flat_map(|t| solid.triangle(t)).collect()
}

fn binary_stl(header: &[u8; 80], corners: &[[f32; 3]]) -> Vec<u8> {
    let mut out = header.to_vec();
    out.extend_from_slice(&((corners.len() / 3) as u32).to_le_bytes());
    for tri in corners.chunks(3) {
        out.extend_from_slice(&[0; 12]);
        for p in tri {
            for v in p {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&[0; 2]);
    }
    out
}

#[test]
fn binary_stl_is_welded_and_named_by_its_stem() {
    let cube = cube("c", [0.0; 3], 2.0);
    let mut header = [b' '; 80];
    header[..5].copy_from_slice(b"solid");
    let bytes = binary_stl(&header, &corners(&cube));
    let s = decode(&bytes, Format::Stl, &LoadOptions::default(), Some(Path::new("parts/bracket v2.stl"))).unwrap();
    assert_eq!(s.solids.len(), 1);
    assert_eq!(s.solids[0].name, "bracket v2");
    assert_eq!(s.solids[0].positions.len(), 8, "a closed cube welds to 8 corners");
    assert_eq!(corners(&s.solids[0]), corners(&cube));
    let inch = decode(&bytes, Format::Stl, &LoadOptions { units: Some(Units::Inch), up: None }, None).unwrap();
    assert_eq!(inch.solids[0].bounds().unwrap()[1], [50.8f32 as f64; 3]);
    let short = format!("{:#}", decode(&bytes[..bytes.len() - 10], Format::Stl, &LoadOptions::default(), None).unwrap_err());
    assert!(short.contains("triangles"), "{short}");
}

#[test]
fn ascii_stl_is_read() {
    let cube = cube("c", [0.0; 3], 1.0);
    let mut text = String::from("solid part\n");
    for tri in corners(&cube).chunks(3) {
        text.push_str("  facet normal 0 0 0\n    outer loop\n");
        for p in tri {
            text.push_str(&format!("      vertex {} {} {}\n", p[0], p[1], p[2]));
        }
        text.push_str("    endloop\n  endfacet\n");
    }
    text.push_str("endsolid part\n");
    let s = decode(text.as_bytes(), Format::Stl, &LoadOptions { units: None, up: Some(Up::Y) }, None).unwrap();
    assert_eq!(s.solids[0].positions.len(), 8);
    assert_eq!(s.solids[0].bounds().unwrap(), [[0.0, -1.0, 0.0], [1.0, 0.0, 1.0]]);
    let bad = text.replacen("      vertex 0 0 0\n", "", 1);
    assert!(decode(bad.as_bytes(), Format::Stl, &LoadOptions::default(), None).is_err());
}

fn zip(parts: &[(&str, String)]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in parts {
        out.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(text.as_bytes()).unwrap();
    }
    out.finish().unwrap().into_inner()
}

fn mesh_xml(solid: &Solid) -> String {
    let mut s = String::from("<mesh><vertices>");
    for p in &solid.positions {
        s.push_str(&format!("<vertex x=\"{}\" y=\"{}\" z=\"{}\"/>", p[0], p[1], p[2]));
    }
    s.push_str("</vertices><triangles>");
    for t in solid.indices.chunks(3) {
        s.push_str(&format!("<triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>", t[0], t[1], t[2]));
    }
    s + "</triangles></mesh>"
}

const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#;

#[test]
fn threemf_places_build_items_in_its_unit() {
    let model = format!(
        r##"<?xml version="1.0"?><model unit="centimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
        <metadata name="Title">bracket</metadata>
        <resources><basematerials id="1"><base name="red" displaycolor="#FF0000"/></basematerials>
        <object id="2" type="model" name="block" pid="1" pindex="0">{}</object></resources>
        <build><item objectid="2" transform="1 0 0 0 1 0 0 0 1 10 0 0"/><item objectid="2"/></build></model>"##,
        mesh_xml(&cube("c", [0.0; 3], 1.0))
    );
    let bytes = zip(&[("_rels/.rels", RELS.into()), ("3D/3dmodel.model", model)]);
    let s = decode(&bytes, Format::ThreeMf, &LoadOptions { units: Some(Units::Inch), up: None }, None).unwrap();
    assert_eq!(s.units, Units::Centimetre, "the file's unit wins over the default");
    let names: Vec<_> = s.solids.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["block/1", "block/2"]);
    assert_eq!(s.solids[0].bounds().unwrap(), [[100.0, 0.0, 0.0], [110.0, 10.0, 10.0]]);
    assert_eq!(s.solids[1].bounds().unwrap(), [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]]);
    assert_eq!(s.solids[0].color, Some([1.0, 0.0, 0.0]));
    assert_eq!(s.meta["metadata"]["Title"], "bracket");
}

#[test]
fn threemf_follows_production_paths() {
    let root = r#"<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"
        xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06" requiredextensions="p">
        <resources><object id="5" type="model" name="Plate part"><components>
        <component p:path="/3D/Objects/object_1.model" objectid="1" transform="1 0 0 0 1 0 0 0 1 0 0 5"/>
        <component p:path="/3D/Objects/object_1.model" objectid="2"/>
        </components></object></resources>
        <build><item objectid="5" transform="0 1 0 -1 0 0 0 0 1 0 0 0"/></build></model>"#;
    let part = format!(
        r#"<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
        <resources><object id="1" type="model">{}</object><object id="2" type="model">{}</object></resources><build/></model>"#,
        mesh_xml(&cube("a", [0.0; 3], 1.0)),
        mesh_xml(&cube("b", [3.0, 0.0, 0.0], 1.0))
    );
    let bytes = zip(&[("_rels/.rels", RELS.into()), ("3D/3dmodel.model", root.into()), ("3D/Objects/object_1.model", part)]);
    let s = decode(&bytes, Format::ThreeMf, &LoadOptions::default(), None).unwrap();
    let names: Vec<_> = s.solids.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Plate part/1", "Plate part/2"]);
    // The item turns +X to +Y: the second cube, at x 3..4, lands at y 3..4.
    assert_eq!(s.solids[1].bounds().unwrap(), [[-1.0, 3.0, 0.0], [0.0, 4.0, 1.0]]);
    assert_eq!(s.solids[0].bounds().unwrap(), [[-1.0, 0.0, 5.0], [0.0, 1.0, 6.0]]);
    let missing = zip(&[("_rels/.rels", RELS.into()), ("3D/3dmodel.model", root.into())]);
    let message = format!("{:#}", decode(&missing, Format::ThreeMf, &LoadOptions::default(), None).unwrap_err());
    assert!(message.contains("3D/Objects/object_1.model"), "{message}");
}

#[test]
fn threemf_without_a_model_part_is_refused() {
    let bytes = zip(&[("_rels/.rels", RELS.into()), ("Metadata/thumbnail.png", String::new())]);
    let message = format!("{:#}", decode(&bytes, Format::ThreeMf, &LoadOptions::default(), None).unwrap_err());
    assert!(message.contains("no model part"), "{message}");
    let not_zip = format!("{:#}", decode(b"hello", Format::ThreeMf, &LoadOptions::default(), None).unwrap_err());
    assert!(not_zip.contains("not a zip"), "{not_zip}");
}

#[test]
fn threemf_beam_lattice_is_refused() {
    let model = r#"<?xml version="1.0"?><model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"
        xmlns:b="http://schemas.microsoft.com/3dmanufacturing/beamlattice/2017/02" requiredextensions="b"><resources/><build/></model>"#;
    let bytes = zip(&[("3D/3dmodel.model", model.into())]);
    let message = format!("{:#}", decode(&bytes, Format::ThreeMf, &LoadOptions::default(), None).unwrap_err());
    assert!(message.contains("beamlattice"), "{message}");
}

#[test]
fn obj_groups_become_solids() {
    let text = "# two parts\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\ng default\no plate\nf 1 2 3 4\n\
                o tab\nv 5 0 0\nv 6 0 0\nv 6 0 1\nf -3/1/1 -2/2/2 -1/3/3\nusemtl red\ns off\n";
    let s = decode(text.as_bytes(), Format::Obj, &LoadOptions::default(), Some(Path::new("x.obj"))).unwrap();
    let names: Vec<_> = s.solids.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["plate", "tab"]);
    assert_eq!(s.solids[0].indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(s.solids[0].normals[0], [0.0, 0.0, 1.0]);
    assert_eq!(s.solids[1].positions, vec![[5.0, 0.0, 0.0], [6.0, 0.0, 0.0], [6.0, 0.0, 1.0]]);
    let bad = decode(b"v 0 0 0\nf 1 2 3\n", Format::Obj, &LoadOptions::default(), None).unwrap_err();
    assert!(format!("{bad:#}").contains("out of range"));
    let curve = decode(b"cstype bspline\n", Format::Obj, &LoadOptions::default(), None).unwrap_err();
    assert!(format!("{curve:#}").contains("cstype"));
}

#[test]
fn step_without_its_helper_says_what_is_missing() {
    let dir = temp_dir("step");
    let path = dir.join("part.step");
    std::fs::write(&path, b"ISO-10303-21;").unwrap();
    // SAFETY: no other test reads or writes BOMCAD_STEP_HELPER.
    unsafe { std::env::set_var("BOMCAD_STEP_HELPER", dir.join("absent.mjs")) };
    let message = format!("{:#}", load(&path, &LoadOptions::default()).unwrap_err());
    unsafe { std::env::remove_var("BOMCAD_STEP_HELPER") };
    assert!(message.contains("BOMCAD_STEP_HELPER") && message.contains("absent.mjs"), "{message}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bracket_3mf_and_stl_match_the_scene_file() {
    let bracket = examples().join("../bracket");
    let s = load(&bracket.join("bracket.3mf"), &LoadOptions::default()).unwrap();
    super::gltf_files::assert_matches_bracket_mesh(&s);
    let motor = load(&bracket.join("stl/motor.stl"), &LoadOptions::default()).unwrap();
    assert_eq!(motor.solids[0].name, "motor");
    let reference = load(&bracket.join("bracket.mesh"), &LoadOptions::default()).unwrap();
    let want = reference.solids.iter().find(|s| s.name == "motor").unwrap();
    assert_eq!(motor.solids[0].bounds(), want.bounds());
    assert_eq!(motor.triangle_count(), want.triangle_count());
}
