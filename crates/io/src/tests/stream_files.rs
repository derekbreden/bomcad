use super::payload_files::{temp_dir, two_cubes};
use super::*;

/// Every field of two solids agrees bit for bit.
fn assert_identical(a: &Solid, b: &Solid) {
    let bits3 = |v: &[[f32; 3]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
    let bits2 = |v: &[[f32; 2]]| v.iter().flatten().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(a.name, b.name);
    assert_eq!(a.color.map(|c| c.map(f64::to_bits)), b.color.map(|c| c.map(f64::to_bits)), "{}", a.name);
    assert_eq!(bits3(&a.positions), bits3(&b.positions), "{}", a.name);
    assert_eq!(bits3(&a.normals), bits3(&b.normals), "{}", a.name);
    assert_eq!(a.colors.as_deref().map(bits3), b.colors.as_deref().map(bits3), "{}", a.name);
    assert_eq!(a.uv.as_deref().map(bits2), b.uv.as_deref().map(bits2), "{}", a.name);
    assert_eq!(a.indices, b.indices, "{}", a.name);
    assert_eq!(a.faces, b.faces, "{}", a.name);
    assert_eq!(a.face_sources, b.face_sources, "{}", a.name);
    assert_eq!(a.features, b.features, "{}", a.name);
}

/// Streams every solid of `path` through one reused scratch solid, group by group, and checks
/// each against the whole-file loader; then reads them again in reverse, one at a time.
fn assert_streams_as_loaded(path: &Path) {
    let options = LoadOptions::default();
    let whole = load(path, &options).unwrap();
    let stream = stream(path, &options).unwrap();
    assert_eq!(stream.digest(), whole.digest, "{}", path.display());
    let outline = stream.outline().unwrap();
    assert_eq!(outline.names, whole.solids.iter().map(|s| s.name.clone()).collect::<Vec<_>>());
    assert_eq!(outline.meta, whole.meta);
    let groups = stream.groups().unwrap();
    assert_eq!(groups.iter().flat_map(|g| g.clone()).collect::<Vec<_>>(), (0..whole.solids.len()).collect::<Vec<_>>());
    let mut scratch = Solid::default();
    let mut seen = 0;
    for group in groups {
        stream
            .read_many(group, &mut scratch, &mut |i, solid| {
                assert_identical(solid, &whole.solids[i]);
                seen += 1;
                Ok(())
            })
            .unwrap();
    }
    assert_eq!(seen, whole.solids.len(), "{}", path.display());
    for i in (0..whole.solids.len()).rev() {
        assert_identical(&stream.read(i).unwrap(), &whole.solids[i]);
    }
    let picked: Vec<usize> = (0..whole.solids.len()).rev().chain([0]).collect();
    let selected = load_selected(path, &options, &picked).unwrap();
    for (solid, &i) in selected.solids.iter().zip(&picked) {
        assert_identical(solid, &whole.solids[i]);
    }
    let boxes = bounds_selected(path, &options, &picked).unwrap();
    assert_eq!(boxes, picked.iter().map(|&i| whole.solids[i].bounds().unwrap()).collect::<Vec<_>>());
}

fn model_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            model_files(&path, out);
        } else if format_of(&path).is_some_and(|f| f != Format::Step) {
            out.push(path);
        }
    }
}

#[test]
fn every_example_streams_as_it_loads() {
    let mut files = Vec::new();
    model_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples"), &mut files);
    let formats: std::collections::BTreeSet<&str> = files.iter().map(|f| format_of(f).unwrap().name()).collect();
    assert!(formats.len() >= 4, "{formats:?}");
    for file in &files {
        assert_streams_as_loaded(file);
    }
}

#[test]
fn written_files_of_every_format_stream_as_they_load() {
    let dir = temp_dir("stream-formats");
    let scene = two_cubes();
    let mut files = Vec::new();
    let mut write = |name: &str, bytes: Vec<u8>| {
        files.push(dir.join(name));
        std::fs::write(dir.join(name), bytes).unwrap();
    };
    write("cubes.mesh", write_payload(&scene).unwrap());
    write("cubes.glb", write_glb(&scene).unwrap());
    write("cube.stl", {
        let solid = &scene.solids[1];
        let mut bytes = vec![0u8; 80];
        bytes.extend((solid.triangle_count() as u32).to_le_bytes());
        for t in 0..solid.triangle_count() {
            bytes.extend([0u8; 12]);
            bytes.extend(solid.triangle(t).iter().flatten().flat_map(|v| v.to_le_bytes()));
            bytes.extend([0u8; 2]);
        }
        bytes
    });
    write("cubes.obj", {
        let mut text = String::new();
        let mut base = 1;
        for solid in &scene.solids {
            text += &format!("o {}\n", solid.name);
            for p in &solid.positions {
                text += &format!("v {} {} {}\n", p[0], p[1], p[2]);
            }
            for t in solid.indices.chunks_exact(3) {
                text += &format!("f {} {} {}\n", t[0] as usize + base, t[1] as usize + base, t[2] as usize + base);
            }
            base += solid.positions.len();
        }
        text.into_bytes()
    });
    write("quad.gltf", {
        let positions: Vec<u8> = [[0f32, 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]].iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        let indices: Vec<u8> = [0u32, 1, 2, 0, 2, 3].iter().flat_map(|v| v.to_le_bytes()).collect();
        let data = [positions, indices].concat();
        let base64 = {
            const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            data.chunks(3)
                .flat_map(|c| {
                    let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
                    (0..4).map(move |k| if k <= c.len() { ABC[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' })
                })
                .collect::<String>()
        };
        serde_json::to_vec(&json!({
            "asset": {"version": "2.0"},
            "scene": 0, "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "quad", "mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]}],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0]},
                {"bufferView": 1, "componentType": 5125, "count": 6, "type": "SCALAR"}
            ],
            "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 48}, {"buffer": 0, "byteOffset": 48, "byteLength": 24}],
            "buffers": [{"byteLength": 72, "uri": format!("data:application/octet-stream;base64,{base64}")}]
        }))
        .unwrap()
    });
    let threemf = examples().join("../bracket/bracket.3mf");
    files.push(threemf);
    let formats: std::collections::BTreeSet<&str> = files.iter().map(|f| format_of(f).unwrap().name()).collect();
    assert_eq!(formats.len(), 6, "{formats:?}");
    for file in &files {
        assert_streams_as_loaded(file);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A version 4 scene placing one asset three times: as is, turned by an angle whose sine and
/// cosine round, and mirrored and moved.
fn placed_scene(dir: &Path) -> (PathBuf, Vec<u8>) {
    let asset = write_payload(&two_cubes()).unwrap();
    let hash = digest(&asset);
    let assets = dir.join(".cache/meshes/scene-assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join(format!("{hash}.mesh")), &asset).unwrap();
    let (s, c) = 0.3f64.sin_cos();
    let entries = |tag: &str| json!([{"name": format!("{tag}/1"), "color": [0.2, 0.4, 0.6, 1.0]}, {"name": format!("{tag}/2"), "color": null}, {"name": format!("{tag}/3"), "color": [1, 1, 1]}]);
    let head = json!({"v": 4, "src": "placed", "meshes": [
        {"name": "a", "asset": hash, "entries": entries("a")},
        {"name": "b", "asset": hash, "transform": [[c, -s, 0.0, 12.5], [s, c, 0.0, -3.25], [0, 0, 1, 7.1]], "entries": entries("b")},
        {"name": "c", "asset": hash, "transform": [[-1, 0, 0, 100], [0, 0.5, 0, 0], [0, 0, 2, 0.3]], "entries": entries("c")},
    ]});
    let path = dir.join("placed.step.mesh");
    let bytes = payload::encode(&head, &[]).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    (path, asset)
}

/// A shared scene flattened into one version 3 file the way the loader did before it read
/// solids one at a time: each array copied and placed as bytes.
fn flattened(head: &Value, asset: &[u8]) -> Vec<u8> {
    let (object, start) = payload::header(asset).unwrap();
    let mut out = Vec::new();
    let mut rows = Vec::new();
    for node in head["meshes"].as_array().unwrap() {
        let t = &node["transform"];
        for (k, original) in object["meshes"].as_array().unwrap().iter().enumerate() {
            let mut row = original.clone();
            row["name"] = node["entries"][k]["name"].clone();
            row["color"] = match node["entries"][k]["color"].as_array() {
                Some(c) if c.len() > 3 => json!(&c[..3]),
                _ => node["entries"][k]["color"].clone(),
            };
            for key in ["pos", "nrm", "idx", "fac", "col", "uv"] {
                if original.get(key).is_none_or(Value::is_null) {
                    continue;
                }
                let [at, n] = [0, 1].map(|j| original[key][j].as_u64().unwrap() as usize);
                let mut bytes = asset[start + at..start + at + 4 * n].to_vec();
                if !t.is_null() && matches!(key, "pos" | "nrm" | "idx") {
                    let a: Vec<Vec<f64>> = (0..3).map(|r| (0..4).map(|c| t[r][c].as_f64().unwrap()).collect()).collect();
                    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
                        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
                    let co = [
                        [a[1][1] * a[2][2] - a[1][2] * a[2][1], a[1][2] * a[2][0] - a[1][0] * a[2][2], a[1][0] * a[2][1] - a[1][1] * a[2][0]],
                        [a[0][2] * a[2][1] - a[0][1] * a[2][2], a[0][0] * a[2][2] - a[0][2] * a[2][0], a[0][1] * a[2][0] - a[0][0] * a[2][1]],
                        [a[0][1] * a[1][2] - a[0][2] * a[1][1], a[0][2] * a[1][0] - a[0][0] * a[1][2], a[0][0] * a[1][1] - a[0][1] * a[1][0]],
                    ];
                    for xyz in bytes.chunks_exact_mut(12) {
                        if key == "idx" {
                            if det < 0. {
                                for c in 0..4 {
                                    xyz.swap(4 + c, 8 + c);
                                }
                            }
                            continue;
                        }
                        let p: [f64; 3] = std::array::from_fn(|i| f32::from_le_bytes(xyz[i * 4..i * 4 + 4].try_into().unwrap()) as f64);
                        let mut values = [0.; 3];
                        for r in 0..3 {
                            let mut n = if key == "pos" { a[r][3] } else { 0. };
                            for c in 0..3 {
                                n += if key == "pos" { a[r][c] * p[c] } else { co[r][c] * p[c] / det };
                            }
                            values[r] = n;
                        }
                        let norm = if key == "nrm" { values.iter().map(|v| v * v).sum::<f64>().sqrt().max(f64::MIN_POSITIVE) } else { 1. };
                        for r in 0..3 {
                            xyz[r * 4..r * 4 + 4].copy_from_slice(&((values[r] / norm) as f32).to_le_bytes());
                        }
                    }
                }
                row[key] = json!([out.len(), n]);
                out.extend(bytes);
            }
            rows.push(row);
        }
    }
    let mut flat = head.clone();
    flat["v"] = json!(3);
    flat["meshes"] = json!(rows);
    payload::encode(&flat, &out).unwrap()
}

#[test]
fn a_shared_scene_streams_as_the_byte_placing_loader_placed_it() {
    let dir = temp_dir("stream-placed");
    let (path, asset) = placed_scene(&dir);
    let (head, _) = payload::header(&std::fs::read(&path).unwrap()).unwrap();
    let reference = decode(&flattened(&head, &asset), Format::Payload, &LoadOptions::default(), None).unwrap();
    let stream = stream(&path, &LoadOptions::default()).unwrap();
    assert_eq!(stream.groups().unwrap(), vec![0..3, 3..6, 6..9]);
    let mut scratch = Solid::default();
    let mut seen = 0;
    stream
        .read_many(0..9, &mut scratch, &mut |i, solid| {
            assert_identical(solid, &reference.solids[i]);
            seen += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(seen, 9);
    assert_eq!(stream.read(5).unwrap().name, "b/3");
    assert_eq!(stream.outline().unwrap().colors[0], Some([0.2, 0.4, 0.6]));
    assert_streams_as_loaded(&path);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_asset_that_does_not_match_its_name_is_refused_when_streamed() {
    let dir = temp_dir("stream-tampered");
    let (path, asset) = placed_scene(&dir);
    let hash = digest(&asset);
    let mut tampered = asset.clone();
    *tampered.last_mut().unwrap() ^= 1;
    std::fs::write(dir.join(format!(".cache/meshes/scene-assets/{hash}.mesh")), tampered).unwrap();
    let stream = stream(&path, &LoadOptions::default()).unwrap();
    assert_eq!(stream.outline().unwrap().names.len(), 9, "the header alone opens no asset");
    let message = format!("{:#}", stream.read(0).unwrap_err());
    assert!(message.contains("does not match its digest"), "{message}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_whole_read_format_hands_each_solid_out_once_then_reads_again() {
    let dir = temp_dir("stream-whole");
    let path = dir.join("cubes.glb");
    std::fs::write(&path, write_glb(&two_cubes()).unwrap()).unwrap();
    let whole = load(&path, &LoadOptions::default()).unwrap();
    let stream = stream(&path, &LoadOptions::default()).unwrap();
    let mut scratch = Solid::default();
    stream.read_many([0, 2], &mut scratch, &mut |_, _| Ok(())).unwrap();
    assert_identical(&stream.read(2).unwrap(), &whole.solids[2]);
    assert_identical(&stream.read(1).unwrap(), &whole.solids[1]);
    assert!(format!("{:#}", stream.read(3).unwrap_err()).contains("out of range"));
    std::fs::remove_dir_all(dir).unwrap();
}
