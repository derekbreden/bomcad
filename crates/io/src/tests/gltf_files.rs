use super::payload_files::{assert_same, temp_dir, two_cubes};
use super::*;

fn read(bytes: &[u8], format: Format) -> Result<Scene> {
    decode(bytes, format, &LoadOptions::default(), None)
}

#[test]
fn glb_round_trips_exactly() {
    let original = two_cubes();
    let bytes = write_glb(&original).unwrap();
    assert_eq!(bytes, write_glb(&original).unwrap(), "same scene, same bytes");
    assert_eq!(&bytes[..4], b"glTF");
    let back = read(&bytes, Format::Glb).unwrap();
    assert_eq!(back.format, Format::Glb);
    assert_eq!(back.digest, digest(&bytes));
    assert_eq!(back.meta, original.meta);
    assert_eq!(back.solids.len(), original.solids.len());
    for (a, b) in original.solids.iter().zip(&back.solids) {
        assert_same(a, b);
    }
}

#[test]
fn glb_written_under_the_legacy_calipers_name_reads_the_same() {
    let original = two_cubes();
    let bytes = write_glb(&original).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let mut text = String::from_utf8(bytes[20..20 + len].to_vec()).unwrap();
    assert!(text.contains("\"extras\":{\"bomcad\""));
    text = text.replace("\"extras\":{\"bomcad\"", "\"extras\":{\"calipers\"");
    let mut text = text.trim_end().as_bytes().to_vec();
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let mut glb = bytes[..12].to_vec();
    glb.extend_from_slice(&(text.len() as u32).to_le_bytes());
    glb.extend_from_slice(&bytes[16..20]);
    glb.extend_from_slice(&text);
    glb.extend_from_slice(&bytes[20 + len..]);
    let total = glb.len() as u32;
    glb[8..12].copy_from_slice(&total.to_le_bytes());
    let back = read(&glb, Format::Glb).unwrap();
    assert_eq!(back.units, Units::Millimetre);
    assert_eq!(back.up, Up::Z);
    assert_eq!(back.meta, original.meta);
    for (a, b) in original.solids.iter().zip(&back.solids) {
        assert_same(a, b);
    }
}

#[test]
fn example_scenes_round_trip_through_glb() {
    for file in ["tube-collar.mesh", "reed-bridge.mesh"] {
        let s = load(&examples().join(file), &LoadOptions::default()).unwrap();
        let back = read(&write_glb(&s).unwrap(), Format::Glb).unwrap();
        for (a, b) in s.solids.iter().zip(&back.solids) {
            assert_same(a, b);
        }
    }
}

#[test]
fn glb_stands_upright_in_metres_for_other_viewers() {
    let bytes = write_glb(&scene(vec![cube("c", [0.0, 0.0, 0.0], 10.0)])).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let doc: Value = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
    assert_eq!(doc["nodes"][0]["scale"], json!([0.001, 0.001, 0.001]));
    assert_eq!(doc["nodes"][1]["name"], "c");
    assert_eq!(doc["meshes"][0]["name"], "c");
    assert_eq!(doc["asset"]["extras"]["bomcad"]["units"], "mm");
    assert_eq!(doc["asset"]["extras"]["bomcad"]["up"], "+Z");
    assert_eq!(doc["asset"]["extras"]["bomcad"]["version"], 1);
    // The same file without the bomcad stamp is read as any viewer reads it: metres, +Y up.
    let mut plain = doc.clone();
    plain["asset"].as_object_mut().unwrap().remove("extras");
    let mut text = serde_json::to_vec(&plain).unwrap();
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let mut glb = bytes[..12].to_vec();
    glb.extend_from_slice(&(text.len() as u32).to_le_bytes());
    glb.extend_from_slice(&bytes[16..20]);
    glb.extend_from_slice(&text);
    glb.extend_from_slice(&bytes[20 + len..]);
    let total = glb.len() as u32;
    glb[8..12].copy_from_slice(&total.to_le_bytes());
    let s = read(&glb, Format::Glb).unwrap();
    assert_eq!(s.units, Units::Metre);
    assert_eq!(s.up, Up::Y);
    let [lo, hi] = s.bounds().unwrap();
    for k in 0..3 {
        assert!((lo[k] - 0.0).abs() < 1e-4 && (hi[k] - 10.0).abs() < 1e-4, "{lo:?} {hi:?}");
    }
}

/// A glTF document over one buffer, as JSON text with the buffer inline or as an external file.
fn gltf(mut doc: Value, buffer: &[u8], uri: Option<&str>) -> Vec<u8> {
    let encoded = {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for chunk in buffer.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |acc, (i, &b)| acc | (b as u32) << (16 - 8 * i));
            for i in 0..4 {
                s.push(if i <= chunk.len() { A[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
            }
        }
        s
    };
    let uri = uri.map_or_else(|| format!("data:application/octet-stream;base64,{encoded}"), str::to_string);
    doc["buffers"] = json!([{"byteLength": buffer.len(), "uri": uri}]);
    doc["asset"] = json!({"version": "2.0"});
    serde_json::to_vec(&doc).unwrap()
}

/// One quad in the glTF's XY plane, 2 m by 1 m, with u8 indices and no normals, placed twice
/// by name, and a non-indexed triangle under an unnamed node.
fn quad_doc() -> (Value, Vec<u8>) {
    let mut buffer = Vec::new();
    for p in [[0f32, 0., 0.], [2., 0., 0.], [2., 1., 0.], [0., 1., 0.]] {
        for v in p {
            buffer.extend_from_slice(&v.to_le_bytes());
        }
    }
    buffer.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    let doc = json!({
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [{"name": "panel", "mesh": 0, "translation": [0, 0, 5]}, {"mesh": 0, "children": [2]}, {"name": "panel", "mesh": 1}],
        "meshes": [
            {"name": "quad", "primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]},
            {"primitives": [{"attributes": {"POSITION": 2}}]},
        ],
        "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 48}, {"buffer": 0, "byteOffset": 48, "byteLength": 6}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5121, "count": 6, "type": "SCALAR"},
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"},
        ],
    });
    (doc, buffer)
}

#[test]
fn gltf_text_with_inline_buffer_is_read_in_millimetres_z_up() {
    let (doc, buffer) = quad_doc();
    let s = read(&gltf(doc, &buffer, None), Format::Gltf).unwrap();
    let names: Vec<_> = s.solids.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["panel/1", "quad", "panel/2"]);
    // Node 0 is lifted 5 m along glTF +Z, which is bomcad -Y; glTF +Y becomes bomcad +Z.
    let [lo, hi] = s.solids[0].bounds().unwrap();
    assert_eq!(lo, [0.0, -5000.0, 0.0]);
    assert_eq!(hi, [2000.0, -5000.0, 1000.0]);
    // Normals were computed: the quad faces glTF +Z, bomcad -Y.
    assert_eq!(s.solids[0].normals[0], [0.0, -1.0, 0.0]);
    // The non-indexed mesh is one triangle over its three positions.
    assert_eq!(s.solids[2].triangle_count(), 1);
}

#[test]
fn gltf_external_buffer_and_options() {
    let dir = temp_dir("gltf");
    let (doc, buffer) = quad_doc();
    std::fs::write(dir.join("quad data.bin"), &buffer).unwrap();
    let path = dir.join("quad.gltf");
    std::fs::write(&path, gltf(doc, &buffer, Some("quad%20data.bin"))).unwrap();
    let options = LoadOptions { units: Some(Units::Millimetre), up: Some(Up::Z) };
    let s = load(&path, &options).unwrap();
    assert_eq!(s.units, Units::Millimetre);
    let [lo, hi] = s.solids[0].bounds().unwrap();
    assert_eq!(lo, [0.0, 0.0, 5.0]);
    assert_eq!(hi, [2.0, 1.0, 5.0]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn u16_indices_and_strided_positions_are_read() {
    let mut buffer = Vec::new();
    for p in [[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]] {
        for v in p {
            buffer.extend_from_slice(&v.to_le_bytes());
        }
        buffer.extend_from_slice(&[0; 4]);
    }
    for i in [0u16, 1, 2, 0] {
        buffer.extend_from_slice(&i.to_le_bytes());
    }
    let doc = json!({
        "nodes": [{"name": "tri", "mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]}],
        "bufferViews": [{"buffer": 0, "byteLength": 48, "byteStride": 16}, {"buffer": 0, "byteOffset": 48, "byteLength": 8}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"},
        ],
    });
    let options = LoadOptions { units: Some(Units::Millimetre), up: Some(Up::Z) };
    let s = decode(&gltf(doc, &buffer, None), Format::Gltf, &options, None).unwrap();
    assert_eq!(s.solids[0].positions, vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    assert_eq!(s.solids[0].indices, vec![0, 1, 2]);
}

fn refusal(edit: impl FnOnce(&mut Value)) -> String {
    let (mut doc, buffer) = quad_doc();
    edit(&mut doc);
    format!("{:#}", read(&gltf(doc, &buffer, None), Format::Gltf).unwrap_err())
}

#[test]
fn unsupported_gltf_features_are_refused_by_name() {
    let draco = refusal(|d| d["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]));
    assert!(draco.contains("KHR_draco_mesh_compression"), "{draco}");
    let lines = refusal(|d| d["meshes"][0]["primitives"][0]["mode"] = json!(1));
    assert!(lines.contains("mesh 0 (quad)") && lines.contains("mode 1"), "{lines}");
    let quantized = refusal(|d| d["accessors"][0]["normalized"] = json!(true));
    assert!(quantized.contains("quantized"), "{quantized}");
    let sparse = refusal(|d| d["accessors"][0]["sparse"] = json!({"count": 1}));
    assert!(sparse.contains("sparse"), "{sparse}");
    let meshopt = refusal(|d| d["bufferViews"][0]["extensions"] = json!({"EXT_meshopt_compression": {}}));
    assert!(meshopt.contains("EXT_meshopt_compression"), "{meshopt}");
    let draco_primitive = refusal(|d| d["meshes"][0]["primitives"][0]["extensions"] = json!({"KHR_draco_mesh_compression": {}}));
    assert!(draco_primitive.contains("mesh 0 (quad)") && draco_primitive.contains("KHR_draco"), "{draco_primitive}");
    let past = refusal(|d| d["accessors"][0]["count"] = json!(40));
    assert!(past.contains("past the end"), "{past}");
}

/// Each solid's bounds, by name.
pub fn bounds_by_name(s: &Scene) -> std::collections::BTreeMap<String, [[f64; 3]; 2]> {
    s.solids.iter().map(|solid| (solid.name.clone(), solid.bounds().unwrap())).collect()
}

/// The same ten parts with the same extents, to float rounding, as the flat scene file.
pub fn assert_matches_bracket_mesh(s: &Scene) {
    let reference = load(&examples().join("../bracket/bracket.mesh"), &LoadOptions::default()).unwrap();
    let want = bounds_by_name(&reference);
    let got = bounds_by_name(s);
    assert_eq!(got.keys().collect::<Vec<_>>(), want.keys().collect::<Vec<_>>());
    for (name, [lo, hi]) in &want {
        let [glo, ghi] = got[name];
        for k in 0..3 {
            assert!((lo[k] - glo[k]).abs() < 1e-3 && (hi[k] - ghi[k]).abs() < 1e-3, "{name}: {glo:?} {ghi:?} vs {lo:?} {hi:?}");
        }
    }
    assert_eq!(s.triangle_count(), reference.triangle_count());
    let plate = got["base_plate"];
    assert!((plate[1][0] - 120.0).abs() < 1e-4 && (plate[1][1] - 80.0).abs() < 1e-4 && (plate[1][2] - 6.0).abs() < 1e-4);
    assert!(plate[0].iter().all(|v| v.abs() < 1e-4));
    // The motor's top and the cover's underside are flat and overlap in plan: 2 mm apart.
    let gap = got["cover"][0][2] - got["motor"][1][2];
    assert!((gap - 2.0).abs() < 1e-4, "motor to cover {gap}");
}

#[test]
fn cadquery_glb_reads_one_solid_per_part_in_millimetres() {
    let path = examples().join("../bracket/bracket.glb");
    let s = load(&path, &LoadOptions { units: Some(Units::Millimetre), up: None }).unwrap();
    assert_matches_bracket_mesh(&s);
    let motor = s.solids.iter().find(|s| s.name == "motor").unwrap();
    assert_eq!(motor.faces.len(), 12, "one face per glTF primitive");
    // Welded across faces: every edge of the closed motor body is shared by exactly two triangles.
    let mut edges = std::collections::HashMap::new();
    for t in motor.indices.chunks(3) {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    assert!(edges.values().all(|&n| n == 2), "the motor is a closed shell");
    // By the standard the same file is metres: a 120 m plate.
    let metres = load(&path, &LoadOptions::default()).unwrap();
    assert!((bounds_by_name(&metres)["base_plate"][1][0] - 120_000.0).abs() < 1.0);
}

#[test]
fn an_unstated_gltf_extent_is_read_from_its_json_alone() {
    let path = examples().join("../bracket/bracket.glb");
    let extent = unstated_gltf_extent(&path).unwrap().unwrap();
    assert!((extent - 120.0).abs() < 1e-3, "the plate's 120 along x, in the file's own numbers: {extent}");
    let dir = temp_dir("gltf-extent");
    let ours = dir.join("ours.glb");
    std::fs::write(&ours, write_glb(&two_cubes()).unwrap()).unwrap();
    assert_eq!(unstated_gltf_extent(&ours).unwrap(), None, "a file bomcad wrote states millimetres");
    assert_eq!(unstated_gltf_extent(&examples().join("../bracket/stl/motor.stl")).unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}
