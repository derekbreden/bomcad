//! glTF 2.0, binary (`.glb`) and text (`.gltf`), read and written.
use crate::{Frame, IDENTITY, LoadOptions, area_normals, compose, place, unique_names, world_frame};
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde_json::{Map, Value, json};
use std::{borrow::Cow, path::Path};

const MAGIC: &[u8; 4] = b"glTF";
const JSON_CHUNK: u32 = 0x4E4F_534A;
const BIN_CHUNK: u32 = 0x004E_4942;
const FLOAT: u64 = 5126;
const UNSIGNED_BYTE: u64 = 5121;
const UNSIGNED_SHORT: u64 = 5123;
const UNSIGNED_INT: u64 = 5125;
const TRIANGLES: u64 = 4;

/// Required extensions that only change materials or lights, never geometry.
fn harmless(extension: &str) -> bool {
    extension.starts_with("KHR_materials_") || matches!(extension, "KHR_texture_transform" | "KHR_lights_punctual")
}

// ---------------------------------------------------------------------------------------------
// Writing

/// Rotation of -90 degrees about X: the scene's +Z becomes glTF's +Y.
const Z_UP_TO_Y_UP: [f64; 4] = [-std::f64::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f64::consts::FRAC_1_SQRT_2];

pub fn write(scene: &Scene) -> Result<Vec<u8>> {
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut materials = Vec::new();
    let mut meshes = Vec::new();
    let mut nodes = vec![Value::Null];
    let mut accessor = |bin: &mut Vec<u8>, bytes: Vec<u8>, target: u64, mut desc: Value| -> u64 {
        let at = bin.len();
        bin.extend_from_slice(&bytes);
        views.push(json!({"buffer": 0, "byteOffset": at, "byteLength": bytes.len(), "target": target}));
        desc["bufferView"] = json!(views.len() - 1);
        accessors.push(desc);
        accessors.len() as u64 - 1
    };
    for solid in &scene.solids {
        crate::check(solid)?;
        let count = solid.positions.len();
        let le3 = |v: &[[f32; 3]]| v.iter().flatten().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let [lo, hi] = solid.bounds().context("solid has no vertices")?;
        let min: Vec<f32> = lo.iter().map(|&v| v as f32).collect();
        let max: Vec<f32> = hi.iter().map(|&v| v as f32).collect();
        let mut attributes = Map::new();
        let position = accessor(
            &mut bin,
            le3(&solid.positions),
            34962,
            json!({"componentType": FLOAT, "count": count, "type": "VEC3", "min": min, "max": max}),
        );
        attributes.insert("POSITION".into(), json!(position));
        let normal = accessor(&mut bin, le3(&solid.normals), 34962, json!({"componentType": FLOAT, "count": count, "type": "VEC3"}));
        attributes.insert("NORMAL".into(), json!(normal));
        if let Some(colors) = &solid.colors {
            let i = accessor(&mut bin, le3(colors), 34962, json!({"componentType": FLOAT, "count": count, "type": "VEC3"}));
            attributes.insert("COLOR_0".into(), json!(i));
        }
        if let Some(uv) = &solid.uv {
            let bytes = uv.iter().flatten().flat_map(|x| x.to_le_bytes()).collect();
            let i = accessor(&mut bin, bytes, 34962, json!({"componentType": FLOAT, "count": count, "type": "VEC2"}));
            attributes.insert("TEXCOORD_0".into(), json!(i));
        }
        let bytes = solid.indices.iter().flat_map(|x| x.to_le_bytes()).collect();
        let indices = accessor(
            &mut bin,
            bytes,
            34963,
            json!({"componentType": UNSIGNED_INT, "count": solid.indices.len(), "type": "SCALAR"}),
        );
        let mut primitive = json!({
            "attributes": attributes,
            "indices": indices,
            "mode": TRIANGLES,
            "extras": {"bomcad": {"faces": solid.faces, "face_sources": solid.face_sources, "features": solid.features}},
        });
        if let Some([r, g, b]) = solid.color {
            materials.push(json!({
                "name": solid.name,
                "pbrMetallicRoughness": {"baseColorFactor": [r, g, b, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.6},
            }));
            primitive["material"] = json!(materials.len() - 1);
        }
        meshes.push(json!({"name": solid.name, "primitives": [primitive]}));
        nodes.push(json!({"name": solid.name, "mesh": meshes.len() - 1}));
    }
    let children: Vec<usize> = (1..nodes.len()).collect();
    let mut root = json!({"name": "bomcad", "rotation": Z_UP_TO_Y_UP, "scale": [0.001, 0.001, 0.001]});
    if !children.is_empty() {
        root["children"] = json!(children);
    }
    nodes[0] = root;
    let mut doc = json!({
        "asset": {
            "version": "2.0",
            "generator": "bomcad",
            "extras": {"bomcad": {"version": 1, "units": "mm", "up": "+Z", "digest": scene.digest, "meta": scene.meta}},
        },
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": nodes,
    });
    if !meshes.is_empty() {
        doc["meshes"] = json!(meshes);
        doc["accessors"] = json!(accessors);
        doc["bufferViews"] = json!(views);
        doc["buffers"] = json!([{"byteLength": bin.len()}]);
    }
    if !materials.is_empty() {
        doc["materials"] = json!(materials);
    }
    let mut text = serde_json::to_vec(&doc)?;
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let total = 12 + 8 + text.len() + if bin.is_empty() { 0 } else { 8 + bin.len() };
    let total = u32::try_from(total).context("GLB larger than 4 GiB")?;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(&JSON_CHUNK.to_le_bytes());
    out.extend_from_slice(&text);
    if !bin.is_empty() {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&BIN_CHUNK.to_le_bytes());
        out.extend_from_slice(&bin);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Reading

struct Document<'a> {
    json: Value,
    buffers: Vec<Cow<'a, [u8]>>,
}

fn container(bytes: &[u8]) -> Result<(Value, Option<&[u8]>)> {
    if bytes.len() < 4 || &bytes[..4] != MAGIC {
        let json = serde_json::from_slice(bytes).context("not a GLB (no `glTF` magic) and not glTF JSON")?;
        return Ok((json, None));
    }
    ensure!(bytes.len() >= 20, "truncated GLB header");
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    ensure!(word(4) == 2, "GLB container version {} (bomcad reads version 2)", word(4));
    let total = word(8) as usize;
    ensure!(total <= bytes.len(), "GLB states {total} bytes but the file holds {}", bytes.len());
    let mut at = 12;
    let mut json = None;
    let mut bin = None;
    while at + 8 <= total {
        let len = word(at) as usize;
        let kind = word(at + 4);
        let body = bytes.get(at + 8..at + 8 + len).context("GLB chunk runs past the end of the file")?;
        match kind {
            JSON_CHUNK if json.is_none() => json = Some(serde_json::from_slice(body).context("GLB JSON chunk")?),
            BIN_CHUNK if bin.is_none() => bin = Some(body),
            _ => {}
        }
        at += 8 + len;
    }
    Ok((json.context("GLB has no JSON chunk")?, bin))
}

fn base64(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' => continue,
            _ => bail!("invalid base64 in a data URI"),
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

fn percent_decode(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn load_buffers<'a>(json: &Value, bin: Option<&'a [u8]>, origin: Option<&Path>) -> Result<Vec<Cow<'a, [u8]>>> {
    let mut out = Vec::new();
    for (i, buffer) in json["buffers"].as_array().map(Vec::as_slice).unwrap_or_default().iter().enumerate() {
        let length = buffer["byteLength"].as_u64().with_context(|| format!("buffer {i} has no byteLength"))? as usize;
        let data: Cow<[u8]> = match buffer["uri"].as_str() {
            None => Cow::Borrowed(bin.with_context(|| format!("buffer {i} has no uri and the file has no binary chunk"))?),
            Some(uri) if uri.starts_with("data:") => {
                let (_, payload) = uri.split_once(";base64,").with_context(|| format!("buffer {i}: data URI is not base64"))?;
                Cow::Owned(base64(payload)?)
            }
            Some(uri) if uri.contains("://") => bail!("buffer {i} refers to {uri}; bomcad reads only local files"),
            Some(uri) => {
                let dir = origin
                    .and_then(Path::parent)
                    .with_context(|| format!("buffer {i} is the external file {uri}, but the glTF's own location is unknown"))?;
                let path = dir.join(percent_decode(uri));
                Cow::Owned(std::fs::read(&path).with_context(|| format!("buffer {i}: cannot read {}", path.display()))?)
            }
        };
        ensure!(data.len() >= length, "buffer {i} holds {} bytes but states {length}", data.len());
        out.push(data);
    }
    Ok(out)
}

/// One accessor's elements, each `width` numbers, as f64.
struct Read {
    component: u64,
    normalized: bool,
    width: usize,
    values: Vec<f64>,
}

impl Document<'_> {
    fn accessor(&self, index: &Value, what: &str) -> Result<Read> {
        let i = index.as_u64().with_context(|| format!("{what}: accessor index is not a number"))? as usize;
        let a = self.json["accessors"].get(i).with_context(|| format!("{what}: accessor {i} does not exist"))?;
        ensure!(a.get("sparse").is_none(), "{what}: sparse accessors are not supported");
        let width = match a["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            other => bail!("{what}: accessor type {other:?} is not supported"),
        };
        let component = a["componentType"].as_u64().context("accessor componentType")?;
        let size = match component {
            UNSIGNED_BYTE | 5120 => 1,
            UNSIGNED_SHORT | 5122 => 2,
            UNSIGNED_INT | FLOAT => 4,
            other => bail!("{what}: component type {other} is not supported"),
        };
        let count = a["count"].as_u64().context("accessor count")? as usize;
        let view_index = a["bufferView"].as_u64().with_context(|| format!("{what}: accessor {i} has no bufferView"))? as usize;
        let view = self.json["bufferViews"].get(view_index).with_context(|| format!("{what}: bufferView {view_index} does not exist"))?;
        if let Some(ext) = view["extensions"].as_object() {
            if let Some(name) = ext.keys().next() {
                bail!("{what}: bufferView {view_index} uses {name} (compressed buffers are not supported)");
            }
        }
        let buffer_index = view["buffer"].as_u64().context("bufferView buffer")? as usize;
        let buffer = self.buffers.get(buffer_index).with_context(|| format!("{what}: buffer {buffer_index} does not exist"))?;
        let view_offset = view["byteOffset"].as_u64().unwrap_or(0) as usize;
        let view_length = view["byteLength"].as_u64().context("bufferView byteLength")? as usize;
        let view_bytes = view_offset
            .checked_add(view_length)
            .and_then(|end| buffer.get(view_offset..end))
            .with_context(|| format!("{what}: bufferView {view_index} runs past the end of its buffer"))?;
        let element = size * width;
        let stride = view["byteStride"].as_u64().map_or(element, |s| s as usize);
        ensure!(stride >= element, "{what}: byteStride {stride} is smaller than an element");
        let offset = a["byteOffset"].as_u64().unwrap_or(0) as usize;
        if count > 0 {
            let last = offset + (count - 1) * stride + element;
            ensure!(last <= view_bytes.len(), "{what}: accessor {i} runs past the end of its bufferView");
        }
        let mut values = Vec::with_capacity(count * width);
        for e in 0..count {
            let at = offset + e * stride;
            for k in 0..width {
                let b = &view_bytes[at + k * size..at + (k + 1) * size];
                values.push(match component {
                    FLOAT => f32::from_le_bytes(b.try_into().unwrap()) as f64,
                    UNSIGNED_INT => u32::from_le_bytes(b.try_into().unwrap()) as f64,
                    UNSIGNED_SHORT => u16::from_le_bytes(b.try_into().unwrap()) as f64,
                    5122 => i16::from_le_bytes(b.try_into().unwrap()) as f64,
                    UNSIGNED_BYTE => b[0] as f64,
                    _ => b[0] as i8 as f64,
                });
            }
        }
        Ok(Read { component, normalized: a["normalized"].as_bool().unwrap_or(false), width, values })
    }

    /// An attribute that must be plain floats of `width`.
    fn floats(&self, index: &Value, width: usize, what: &str) -> Result<Vec<f64>> {
        let read = self.accessor(index, what)?;
        ensure!(
            read.component == FLOAT && !read.normalized,
            "{what} is quantized (KHR_mesh_quantization); bomcad reads float {what}"
        );
        ensure!(read.width == width, "{what} has {} components, expected {width}", read.width);
        Ok(read.values)
    }

    /// A colour or texture coordinate: floats, or normalized unsigned bytes or shorts.
    fn unit_values(&self, index: &Value, widths: &[usize], what: &str) -> Result<(usize, Vec<f64>)> {
        let read = self.accessor(index, what)?;
        ensure!(widths.contains(&read.width), "{what} has {} components", read.width);
        let scale = match (read.component, read.normalized) {
            (FLOAT, false) => 1.0,
            (UNSIGNED_BYTE, true) => 1.0 / 255.0,
            (UNSIGNED_SHORT, true) => 1.0 / 65535.0,
            _ => bail!("{what} uses component type {} (normalized {})", read.component, read.normalized),
        };
        Ok((read.width, read.values.into_iter().map(|v| v * scale).collect()))
    }
}

fn node_frame(node: &Value, n: usize) -> Result<Frame> {
    let num = |v: &Value, what: &str| -> Result<f64> {
        let x = v.as_f64().with_context(|| format!("node {n}: {what} is not a number"))?;
        ensure!(x.is_finite(), "node {n}: non-finite {what}");
        Ok(x)
    };
    if let Some(m) = node.get("matrix") {
        let m = m.as_array().filter(|m| m.len() == 16).with_context(|| format!("node {n}: matrix is not 16 numbers"))?;
        let m: Vec<f64> = m.iter().map(|v| num(v, "matrix")).collect::<Result<_>>()?;
        return Ok(std::array::from_fn(|r| std::array::from_fn(|c| m[c * 4 + r])));
    }
    let vec = |key: &str, default: &[f64]| -> Result<Vec<f64>> {
        match node.get(key) {
            None => Ok(default.to_vec()),
            Some(v) => {
                let v = v.as_array().filter(|v| v.len() == default.len()).with_context(|| format!("node {n}: {key} has the wrong length"))?;
                v.iter().map(|x| num(x, key)).collect()
            }
        }
    };
    let t = vec("translation", &[0.0; 3])?;
    let q = vec("rotation", &[0.0, 0.0, 0.0, 1.0])?;
    let s = vec("scale", &[1.0; 3])?;
    let len = (q.iter().map(|v| v * v).sum::<f64>()).sqrt();
    ensure!(len > 0.0, "node {n}: zero rotation quaternion");
    let [x, y, z, w] = [q[0] / len, q[1] / len, q[2] / len, q[3] / len];
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    Ok(std::array::from_fn(|row| std::array::from_fn(|c| if c == 3 { t[row] } else { r[row][c] * s[c] })))
}

/// Entries within rounding of a whole number become that number, so axis swaps and unit
/// scales compose to exact frames and a written file reads back to the same coordinates.
fn snap(frame: Frame) -> Frame {
    frame.map(|row| {
        row.map(|v| {
            let r = v.round();
            if (v - r).abs() <= 1e-12 * r.abs().max(1.0) { r } else { v }
        })
    })
}

pub fn decode(bytes: &[u8], format: Format, options: &LoadOptions, origin: Option<&Path>) -> Result<Scene> {
    let (json, bin) = container(bytes)?;
    if format == Format::Glb {
        ensure!(bin.is_some() || bytes.starts_with(MAGIC), "not a GLB: no `glTF` magic");
    }
    let version = json["asset"]["version"].as_str().context("glTF has no asset.version")?;
    ensure!(version.starts_with("2."), "glTF version {version} (bomcad reads 2.x)");
    for ext in json["extensionsRequired"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let ext = ext.as_str().unwrap_or("?");
        ensure!(harmless(ext), "the file requires the extension {ext}, which bomcad does not read");
    }
    let buffers = load_buffers(&json, bin, origin)?;
    let doc = Document { json, buffers };
    let stamp = ours(&doc.json["asset"]["extras"]);
    let (units, up, meta) = if stamp.is_object() {
        ensure!(stamp["units"] == "mm" && stamp["up"] == "+Z", "asset.extras.bomcad states units {} and up {}; bomcad writes mm and +Z", stamp["units"], stamp["up"]);
        (Units::Millimetre, Up::Z, stamp.get("meta").cloned().unwrap_or(json!({})))
    } else {
        let (units, up) = crate::defaults(options, Units::Metre, Up::Y);
        let mut meta = Map::new();
        for key in ["generator", "copyright"] {
            if let Some(v) = doc.json["asset"].get(key) {
                meta.insert(key.into(), v.clone());
            }
        }
        (units, up, Value::Object(meta))
    };
    let world = if stamp.is_object() { world_frame(Units::Metre, Up::Y) } else { world_frame(units, up) };

    let nodes = doc.json["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let roots: Vec<usize> = match doc.json["scenes"].as_array().filter(|s| !s.is_empty()) {
        Some(scenes) => {
            let pick = doc.json["scene"].as_u64().unwrap_or(0) as usize;
            let scene = scenes.get(pick).with_context(|| format!("scene {pick} does not exist"))?;
            scene["nodes"].as_array().map(Vec::as_slice).unwrap_or_default().iter().map(|v| v.as_u64().unwrap_or(u64::MAX) as usize).collect()
        }
        None => {
            let mut child = vec![false; nodes.len()];
            for node in nodes {
                for c in node["children"].as_array().map(Vec::as_slice).unwrap_or_default() {
                    if let Some(slot) = c.as_u64().and_then(|c| child.get_mut(c as usize)) {
                        *slot = true;
                    }
                }
            }
            (0..nodes.len()).filter(|&i| !child[i]).collect()
        }
    };
    let mut solids = Vec::new();
    let mut names = Vec::new();
    let mut stack: Vec<(usize, Frame, usize)> = roots.into_iter().rev().map(|n| (n, IDENTITY, 0)).collect();
    while let Some((n, parent, depth)) = stack.pop() {
        ensure!(depth < 256, "node hierarchy deeper than 256 levels (a cycle?)");
        let node = nodes.get(n).with_context(|| format!("node {n} does not exist"))?;
        ensure!(node.get("skin").is_none(), "node {n} is skinned; skins are not supported");
        if let Some(ext) = node["extensions"].as_object().and_then(|e| e.keys().next()) {
            bail!("node {n} uses {ext}, which bomcad does not read");
        }
        let frame = compose(&parent, &node_frame(node, n)?);
        if let Some(m) = node["mesh"].as_u64() {
            let mesh = doc.json["meshes"].get(m as usize).with_context(|| format!("node {n}: mesh {m} does not exist"))?;
            let mesh_name = mesh["name"].as_str().map_or_else(|| format!("mesh {m}"), |s| format!("mesh {m} ({s})"));
            let base = node["name"].as_str().or(mesh["name"].as_str()).filter(|s| !s.is_empty()).map_or_else(|| format!("node-{n}"), str::to_string);
            let placed = snap(compose(&world, &frame));
            let mut parts = Vec::new();
            for (p, primitive) in mesh["primitives"].as_array().map(Vec::as_slice).unwrap_or_default().iter().enumerate() {
                let what = format!("{mesh_name} primitive {p}");
                let mut part = read_primitive(&doc, primitive, &what)?;
                place(&mut part, &placed).with_context(|| what.clone())?;
                parts.push(part);
            }
            ensure!(!parts.is_empty(), "{mesh_name} has no primitives");
            let mut solid = merge(parts, &mesh_name)?;
            if ours(&mesh["extras"]).is_object() {
                bomcad_extras(&mut solid, ours(&mesh["extras"]), &mesh_name)?;
            }
            if solid.normals.is_empty() {
                solid.normals = area_normals(&solid.positions, &solid.indices)?;
            }
            solid.name = base.clone();
            names.push(base);
            solids.push(solid);
        }
        for c in node["children"].as_array().map(Vec::as_slice).unwrap_or_default().iter().rev() {
            let c = c.as_u64().with_context(|| format!("node {n}: child is not an index"))? as usize;
            stack.push((c, frame, depth + 1));
        }
    }
    for (solid, name) in solids.iter_mut().zip(unique_names(names)) {
        solid.name = name;
    }
    Ok(Scene { digest: String::new(), format, units, up, solids, meta })
}

/// For a glTF file that does not state its units: the longest side of what it holds, in the
/// file's own numbers, read from its JSON alone (each position accessor's `min` and `max`). glTF's
/// standard unit is the metre, so a value past a few metres usually means a file written in
/// millimetres. `None` for any other file, and for a glTF that states its units.
pub fn unstated_extent(path: &Path) -> Result<Option<f64>> {
    if !matches!(crate::format_of(path), Some(Format::Glb | Format::Gltf)) {
        return Ok(None);
    }
    Ok(extent(&json_of(path).with_context(|| format!("{}", path.display()))?))
}

/// The JSON of a `.glb` (read up to the end of its JSON chunk) or a `.gltf` file.
fn json_of(path: &Path) -> Result<Value> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).with_context(|| format!("{}: cannot read", path.display()))?;
    let mut head = [0u8; 20];
    let read = file.read(&mut head)?;
    if read < 4 || &head[..4] != MAGIC {
        let mut bytes = head[..read].to_vec();
        file.read_to_end(&mut bytes)?;
        return serde_json::from_slice(&bytes).context("not a GLB (no `glTF` magic) and not glTF JSON");
    }
    ensure!(read == 20, "truncated GLB header");
    let length = u32::from_le_bytes(head[12..16].try_into().unwrap()) as usize;
    ensure!(u32::from_le_bytes(head[16..20].try_into().unwrap()) == JSON_CHUNK, "the GLB's first chunk is not its JSON");
    let mut text = vec![0u8; length];
    file.read_exact(&mut text).context("the GLB's JSON chunk runs past the end of the file")?;
    serde_json::from_slice(&text).context("GLB JSON chunk")
}

/// The longest side of the box a glTF's meshes fill, in the file's own numbers (metres, by the
/// standard), from each position accessor's `min` and `max` placed by its nodes; `None` when
/// the file states its units in bomcad's own extras or holds no positions.
fn extent(json: &Value) -> Option<f64> {
    if ours(&json["asset"]["extras"]).is_object() {
        return None;
    }
    let nodes = json["nodes"].as_array()?;
    let mut child = vec![false; nodes.len()];
    for node in nodes {
        for c in node["children"].as_array().map(Vec::as_slice).unwrap_or_default() {
            if let Some(slot) = c.as_u64().and_then(|c| child.get_mut(c as usize)) {
                *slot = true;
            }
        }
    }
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    let mut stack: Vec<(usize, Frame, usize)> = (0..nodes.len()).filter(|&i| !child[i]).map(|n| (n, IDENTITY, 0)).collect();
    while let Some((n, parent, depth)) = stack.pop() {
        let Some(node) = nodes.get(n).filter(|_| depth < 256) else { continue };
        let frame = compose(&parent, &node_frame(node, n).ok()?);
        let mesh = node["mesh"].as_u64().and_then(|m| json["meshes"].get(m as usize));
        for primitive in mesh.and_then(|m| m["primitives"].as_array()).map(Vec::as_slice).unwrap_or_default() {
            let Some(accessor) = primitive["attributes"]["POSITION"].as_u64().and_then(|a| json["accessors"].get(a as usize)) else { continue };
            let corner = |key: &str| -> Option<[f64; 3]> {
                let v = accessor[key].as_array().filter(|v| v.len() == 3)?;
                Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?])
            };
            let (Some(a), Some(b)) = (corner("min"), corner("max")) else { continue };
            for k in 0..8 {
                let p = [if k & 1 == 0 { a[0] } else { b[0] }, if k & 2 == 0 { a[1] } else { b[1] }, if k & 4 == 0 { a[2] } else { b[2] }];
                for r in 0..3 {
                    let v = frame[r][3] + (0..3).map(|c| frame[r][c] * p[c]).sum::<f64>();
                    lo[r] = lo[r].min(v);
                    hi[r] = hi[r].max(v);
                }
            }
        }
        for c in node["children"].as_array().map(Vec::as_slice).unwrap_or_default() {
            if let Some(c) = c.as_u64() {
                stack.push((c as usize, frame, depth + 1));
            }
        }
    }
    (lo[0] <= hi[0]).then(|| (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max))
}

fn read_primitive(doc: &Document, primitive: &Value, what: &str) -> Result<Solid> {
    let mode = primitive["mode"].as_u64().unwrap_or(TRIANGLES);
    ensure!(mode == TRIANGLES, "{what}: primitive mode {mode} (bomcad reads triangles, mode 4)");
    if let Some(ext) = primitive["extensions"].as_object().and_then(|e| e.keys().next()) {
        bail!("{what} uses {ext}, which bomcad does not read");
    }
    ensure!(
        primitive["targets"].as_array().is_none_or(Vec::is_empty),
        "{what} has morph targets, which bomcad does not read"
    );
    let attributes = &primitive["attributes"];
    let flat = doc.floats(attributes.get("POSITION").with_context(|| format!("{what} has no POSITION"))?, 3, &format!("{what} positions"))?;
    let positions: Vec<[f32; 3]> = flat.chunks_exact(3).map(|c| [c[0] as f32, c[1] as f32, c[2] as f32]).collect();
    let count = positions.len();
    let normals = match attributes.get("NORMAL") {
        Some(i) => {
            let flat = doc.floats(i, 3, &format!("{what} normals"))?;
            ensure!(flat.len() == count * 3, "{what}: normal count differs from position count");
            flat.chunks_exact(3).map(|c| [c[0] as f32, c[1] as f32, c[2] as f32]).collect()
        }
        None => Vec::new(),
    };
    let colors = match attributes.get("COLOR_0") {
        Some(i) => {
            let (width, flat) = doc.unit_values(i, &[3, 4], &format!("{what} COLOR_0"))?;
            ensure!(flat.len() == count * width, "{what}: colour count differs from position count");
            Some(flat.chunks_exact(width).map(|c| [c[0] as f32, c[1] as f32, c[2] as f32]).collect())
        }
        None => None,
    };
    let uv = match attributes.get("TEXCOORD_0") {
        Some(i) => {
            let (_, flat) = doc.unit_values(i, &[2], &format!("{what} TEXCOORD_0"))?;
            ensure!(flat.len() == count * 2, "{what}: texture coordinate count differs from position count");
            Some(flat.chunks_exact(2).map(|c| [c[0] as f32, c[1] as f32]).collect())
        }
        None => None,
    };
    let indices: Vec<u32> = match primitive.get("indices") {
        Some(i) => {
            let read = doc.accessor(i, &format!("{what} indices"))?;
            ensure!(
                matches!(read.component, UNSIGNED_BYTE | UNSIGNED_SHORT | UNSIGNED_INT) && read.width == 1,
                "{what}: indices must be unsigned scalars"
            );
            read.values.into_iter().map(|v| v as u32).collect()
        }
        None => (0..count as u32).collect(),
    };
    ensure!(indices.len() % 3 == 0, "{what}: index count is not a multiple of 3");
    ensure!(indices.iter().all(|&i| (i as usize) < count), "{what}: vertex index out of range");
    let mut solid = Solid { positions, normals, colors, uv, indices, ..Solid::default() };
    if let Some(m) = primitive["material"].as_u64() {
        let material = doc.json["materials"].get(m as usize).with_context(|| format!("{what}: material {m} does not exist"))?;
        if let Some(c) = material["pbrMetallicRoughness"]["baseColorFactor"].as_array() {
            let c: Vec<f64> = c.iter().filter_map(Value::as_f64).collect();
            ensure!(c.len() == 4, "{what}: baseColorFactor is not 4 numbers");
            solid.color = Some([c[0], c[1], c[2]]);
        } else {
            solid.color = Some([1.0, 1.0, 1.0]);
        }
    }
    let extras = ours(&primitive["extras"]);
    if extras.is_object() {
        bomcad_extras(&mut solid, extras, what)?;
    }
    Ok(solid)
}

/// The `bomcad` block of an `extras` object, or its legacy name `calipers`.
fn ours(extras: &Value) -> &Value {
    if extras["bomcad"].is_object() {
        &extras["bomcad"]
    } else {
        &extras["calipers"]
    }
}

/// Faces, face sources and features from an `extras.bomcad` block.
fn bomcad_extras(solid: &mut Solid, extras: &Value, what: &str) -> Result<()> {
    solid.faces = serde_json::from_value(extras.get("faces").cloned().unwrap_or(json!([])))
        .with_context(|| format!("{what}: extras.bomcad.faces is not a list of [first, last]"))?;
    solid.face_sources = match extras.get("face_sources") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).with_context(|| format!("{what}: extras.bomcad.face_sources is not a list of lists"))?),
    };
    solid.features = serde_json::from_value(extras.get("features").cloned().unwrap_or(json!([])))
        .with_context(|| format!("{what}: extras.bomcad.features is not a list"))?;
    Ok(())
}

/// One solid from all primitives of a mesh under one node. A single primitive is kept as it is.
/// Several primitives become one face each, in order, with exactly equal positions welded and
/// normals recomputed; their colour is the first primitive's, with per-vertex colours when the
/// primitives differ.
fn merge(mut parts: Vec<Solid>, what: &str) -> Result<Solid> {
    if parts.len() == 1 {
        return Ok(parts.pop().unwrap());
    }
    ensure!(
        parts.iter().all(|p| p.faces.is_empty() && p.face_sources.is_none() && p.features.is_empty()),
        "{what}: extras.bomcad on one of several primitives; put it on the mesh instead"
    );
    let first_color = parts[0].color;
    let vary = parts.iter().any(|p| p.colors.is_some() || p.color != first_color);
    let has_uv = parts.iter().all(|p| p.uv.is_some());
    let mut positions = Vec::new();
    let mut colors = Vec::new();
    let mut uv = Vec::new();
    let mut indices = Vec::new();
    let mut faces = Vec::new();
    for part in &parts {
        let base = positions.len() as u32;
        let first = (indices.len() / 3) as u32;
        positions.extend_from_slice(&part.positions);
        let fill = part.color.map_or([1.0; 3], |c| c.map(|v| v as f32));
        match &part.colors {
            Some(c) => colors.extend_from_slice(c),
            None => colors.extend(std::iter::repeat_n(fill, part.positions.len())),
        }
        if let Some(u) = &part.uv {
            uv.extend_from_slice(u);
        }
        indices.extend(part.indices.iter().map(|i| i + base));
        let last = (indices.len() / 3) as u32;
        if last > first {
            faces.push([first, last - 1]);
        }
    }
    let (welded, remap) = crate::weld(&positions);
    let mut keep_colors = vec![[0f32; 3]; welded.len()];
    let mut keep_uv = vec![[0f32; 2]; welded.len()];
    for (old, &new) in remap.iter().enumerate().rev() {
        keep_colors[new as usize] = colors[old];
        if has_uv {
            keep_uv[new as usize] = uv[old];
        }
    }
    let indices: Vec<u32> = indices.iter().map(|&i| remap[i as usize]).collect();
    let normals = area_normals(&welded, &indices)?;
    Ok(Solid {
        name: String::new(),
        color: first_color,
        positions: welded,
        normals,
        colors: vary.then_some(keep_colors),
        uv: has_uv.then_some(keep_uv),
        indices,
        faces,
        face_sources: None,
        features: Vec::new(),
    })
}
