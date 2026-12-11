use super::*;

/// Every field of two solids agrees exactly.
pub fn assert_same(a: &Solid, b: &Solid) {
    assert_eq!(a.name, b.name);
    assert_eq!(a.color, b.color, "{}", a.name);
    assert_eq!(a.positions, b.positions, "{}", a.name);
    assert_eq!(a.normals, b.normals, "{}", a.name);
    assert_eq!(a.colors, b.colors, "{}", a.name);
    assert_eq!(a.uv, b.uv, "{}", a.name);
    assert_eq!(a.indices, b.indices, "{}", a.name);
    assert_eq!(a.faces, b.faces, "{}", a.name);
    assert_eq!(a.face_sources, b.face_sources, "{}", a.name);
    assert_eq!(a.features, b.features, "{}", a.name);
}

pub fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bomcad-io-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn error(bytes: &[u8]) -> String {
    format!("{:#}", decode(bytes, Format::Payload, &LoadOptions::default(), None).unwrap_err())
}

pub fn two_cubes() -> Scene {
    let mut s = scene(vec![faced_cube(), cube("spacer", [20.0, 0.0, 0.0], 5.0)]);
    let mut uv_cube = cube("printed", [0.0, 20.0, 0.0], 2.0);
    uv_cube.colors = Some((0..8).map(|i| [0.1, 0.2, i as f32 / 8.0]).collect());
    uv_cube.uv = Some((0..8).map(|i| [i as f32, 0.5]).collect());
    s.solids.push(uv_cube);
    s.meta = json!({"src": "abc", "cut": {"axis": "z"}});
    s
}

#[test]
fn payload_round_trips() {
    let original = two_cubes();
    let bytes = write_payload(&original).unwrap();
    assert_eq!(bytes, write_payload(&original).unwrap());
    let back = decode(&bytes, Format::Payload, &LoadOptions::default(), None).unwrap();
    assert_eq!(back.digest, digest(&bytes));
    assert_eq!(back.meta, json!({"src": "abc", "cut": {"axis": "z"}}));
    assert_eq!(back.solids.len(), 3);
    for (a, b) in original.solids.iter().zip(&back.solids) {
        assert_same(a, b);
    }
    let (_, start) = payload::header(&bytes).unwrap();
    assert_eq!(start % 4, 0);
}

#[test]
fn example_scenes_load() {
    for (file, solids) in [("tube-collar.mesh", 2), ("reed-bridge.mesh", 1)] {
        let path = examples().join(file);
        let s = load(&path, &LoadOptions::default()).unwrap();
        assert_eq!(s.solids.len(), solids, "{file}");
        assert_eq!(s.digest, digest(&std::fs::read(&path).unwrap()));
        assert!(s.meta["src"].is_string());
        for solid in &s.solids {
            assert!(solid.triangle_count() > 0);
            assert!(!solid.faces.is_empty());
            assert_eq!(solid.face_sources.as_ref().unwrap().len(), solid.faces.len());
        }
        let again = decode(&write_payload(&s).unwrap(), Format::Payload, &LoadOptions::default(), None).unwrap();
        for (a, b) in s.solids.iter().zip(&again.solids) {
            assert_same(a, b);
        }
    }
}

fn patched(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let bytes = write_payload(&scene(vec![cube("c", [0.0; 3], 1.0)])).unwrap();
    let (mut head, start) = payload::header(&bytes).unwrap();
    edit(&mut head);
    payload::encode(&head, &bytes[start..]).unwrap()
}

#[test]
fn truncated_header_is_refused() {
    assert!(error(&[1, 0]).contains("truncated header"));
    let bytes = write_payload(&scene(vec![cube("c", [0.0; 3], 1.0)])).unwrap();
    assert!(error(&bytes[..20]).contains("truncated header"));
}

#[test]
fn array_past_the_end_is_refused() {
    let bytes = patched(|h| h["meshes"][0]["idx"][1] = json!(3000));
    assert!(error(&bytes).contains("past the end"), "{}", error(&bytes));
}

#[test]
fn index_out_of_range_is_refused() {
    let mut bytes = write_payload(&scene(vec![cube("c", [0.0; 3], 1.0)])).unwrap();
    let (head, start) = payload::header(&bytes).unwrap();
    let at = start + head["meshes"][0]["idx"][0].as_u64().unwrap() as usize;
    bytes[at..at + 4].copy_from_slice(&8u32.to_le_bytes());
    assert!(error(&bytes).contains("vertex index out of range"), "{}", error(&bytes));
}

#[test]
fn non_finite_coordinate_is_refused() {
    let mut bytes = write_payload(&scene(vec![cube("c", [0.0; 3], 1.0)])).unwrap();
    let (_, start) = payload::header(&bytes).unwrap();
    bytes[start + 4..start + 8].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(error(&bytes).contains("non-finite coordinate"), "{}", error(&bytes));
}

#[test]
fn unknown_version_is_refused() {
    let bytes = patched(|h| h["v"] = json!(9));
    assert!(error(&bytes).contains("unsupported version 9"));
}

#[test]
fn misaligned_face_sources_are_refused() {
    let mut s = scene(vec![faced_cube()]);
    s.solids[0].face_sources.as_mut().unwrap().pop();
    assert!(write_payload(&s).is_err());
    let bytes = patched(|h| {
        h["meshes"][0]["fac"] = json!([0, 0]);
        h["meshes"][0]["face_sources"] = json!([[]]);
    });
    assert!(error(&bytes).contains("face source groups"), "{}", error(&bytes));
}

/// A shared scene placing one two-solid asset twice, the second mirrored and moved.
fn shared(dir: &Path) -> (Vec<u8>, String) {
    let asset = write_payload(&scene(vec![faced_cube(), cube("pin", [0.0; 3], 1.0)])).unwrap();
    let hash = digest(&asset);
    let assets = dir.join(".cache/meshes/scene-assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join(format!("{hash}.mesh")), &asset).unwrap();
    let head = json!({"v": 4, "src": "shared", "meshes": [
        {"name": "a", "asset": hash, "entries": [{"name": "a/1", "color": [1, 0, 0, 1]}, {"name": "a/2", "color": null}]},
        {"name": "b", "asset": hash, "transform": [[-1, 0, 0, 100], [0, 1, 0, 0], [0, 0, 1, 0]],
         "entries": [{"name": "b/1", "color": null}, {"name": "b/2", "color": null}]},
    ]});
    (payload::encode(&head, &[]).unwrap(), hash)
}

#[test]
fn shared_scene_places_its_assets() {
    let dir = temp_dir("shared");
    let (bytes, _) = shared(&dir);
    let path = dir.join("deep/down/assembly.step.mesh");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let s = load(&path, &LoadOptions::default()).unwrap();
    assert_eq!(s.digest, digest(&bytes));
    assert_eq!(s.meta["src"], "shared");
    let names: Vec<_> = s.solids.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["a/1", "a/2", "b/1", "b/2"]);
    assert_eq!(s.solids[0].color, Some([1.0, 0.0, 0.0]));
    assert_eq!(s.solids[0].face_sources, faced_cube().face_sources);
    let [lo, hi] = s.solids[2].bounds().unwrap();
    assert_eq!((lo[0], hi[0]), (89.0, 99.0));
    // Mirrored winding still faces out: the +x corner normal points along +x of the image.
    let tri = s.solids[2].triangle(10);
    let n = {
        let u: Vec<f32> = (0..3).map(|k| tri[1][k] - tri[0][k]).collect();
        let v: Vec<f32> = (0..3).map(|k| tri[2][k] - tri[0][k]).collect();
        u[1] * v[2] - u[2] * v[1]
    };
    assert!(n < 0.0, "the original +x side now faces -x");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn missing_asset_is_refused_by_name() {
    let dir = temp_dir("missing");
    let (bytes, hash) = shared(&dir);
    std::fs::remove_dir_all(dir.join(".cache")).unwrap();
    let path = dir.join("assembly.step.mesh");
    std::fs::write(&path, &bytes).unwrap();
    let message = format!("{:#}", load(&path, &LoadOptions::default()).unwrap_err());
    assert!(message.contains(&format!("mesh asset {hash}.mesh is missing")), "{message}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn selected_solids_read_only_their_assets() {
    let dir = temp_dir("selected");
    let (bytes, _) = shared(&dir);
    let (mut head, _) = payload::header(&bytes).unwrap();
    // A third instance whose asset is absent: reading the others must not open it.
    head["meshes"].as_array_mut().unwrap().push(json!({"name": "ghost", "asset": "ab".repeat(32), "entries": [{"name": "ghost", "color": null}]}));
    let bytes = payload::encode(&head, &[]).unwrap();
    let path = dir.join("assembly.step.mesh");
    std::fs::write(&path, &bytes).unwrap();
    let options = LoadOptions::default();

    let outline = outline(&path, &options).unwrap();
    assert_eq!(outline.names, ["a/1", "a/2", "b/1", "b/2", "ghost"]);
    assert_eq!(outline.digest, digest(&bytes));
    assert_eq!(outline.meta["src"], "shared");

    let picked = load_selected(&path, &options, &[3, 0]).unwrap();
    let names: Vec<_> = picked.solids.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["b/2", "a/1"]);
    assert_eq!(picked.digest, digest(&bytes));
    assert_same(&picked.solids[1], &{
        let mut s = faced_cube();
        s.name = "a/1".into();
        s.color = Some([1.0, 0.0, 0.0]);
        s
    });

    let boxes = bounds_selected(&path, &options, &[3, 0, 2]).unwrap();
    let full = load_selected(&path, &options, &[3, 0, 2]).unwrap();
    let want: Vec<_> = full.solids.iter().map(|s| s.bounds().unwrap()).collect();
    assert_eq!(boxes, want);

    let ghost = format!("{:#}", load_selected(&path, &options, &[4]).unwrap_err());
    assert!(ghost.contains(&format!("mesh asset {}.mesh is missing", "ab".repeat(32))), "{ghost}");
    assert!(format!("{:#}", load_selected(&path, &options, &[5]).unwrap_err()).contains("out of range"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn selected_solids_of_a_flat_file() {
    let path = examples().join("tube-collar.mesh");
    let options = LoadOptions::default();
    let all = load(&path, &options).unwrap();
    let outline = outline(&path, &options).unwrap();
    assert_eq!(outline.names, all.solids.iter().map(|s| s.name.clone()).collect::<Vec<_>>());
    let picked = load_selected(&path, &options, &[1, 0]).unwrap();
    assert_same(&picked.solids[0], &all.solids[1]);
    assert_same(&picked.solids[1], &all.solids[0]);
    assert_eq!(picked.digest, all.digest);
    let boxes = bounds_selected(&path, &options, &[1]).unwrap();
    assert_eq!(boxes, vec![all.solids[1].bounds().unwrap()]);
    assert!(bounds_selected(&path, &options, &[2]).is_err());
}
