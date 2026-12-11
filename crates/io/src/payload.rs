//! The flat scene file: a u32 little-endian header length, a JSON header, then little-endian
//! f32/u32 arrays addressed by byte offset and element count.
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::Path;

/// Versions of the flat layout this reader decodes. Version 4 is the shared scene (`shared.rs`).
pub const VERSIONS: [u64; 2] = [2, 3];
pub const WRITE_VERSION: u64 = 3;

#[derive(Deserialize)]
struct Entry {
    name: String,
    color: Option<Vec<f64>>,
    pos: [usize; 2],
    nrm: [usize; 2],
    idx: [usize; 2],
    fac: [usize; 2],
    col: Option<[usize; 2]>,
    uv: Option<[usize; 2]>,
    face_sources: Option<Value>,
    #[serde(default)]
    features: Vec<Value>,
}

/// The JSON header and the offset where the arrays begin.
pub fn header(bytes: &[u8]) -> Result<(Value, usize)> {
    ensure!(bytes.len() >= 4, "truncated header: the file is shorter than its 4-byte length");
    let size = u32::from_le_bytes(bytes[..4].try_into()?) as usize;
    let end = size.checked_add(4).context("header length overflow")?;
    let text = bytes.get(4..end).with_context(|| {
        format!("truncated header: it states {size} bytes but the file holds {}", bytes.len() - 4)
    })?;
    let head: Value = serde_json::from_slice(text).context("header is not JSON")?;
    ensure!(head.is_object(), "header is not a JSON object");
    ensure!(end % 4 == 0, "header length {size} is not a multiple of 4");
    Ok((head, end))
}

pub fn decode(bytes: &[u8], origin: Option<&Path>) -> Result<Scene> {
    decode_selected(bytes, origin, None)
}

fn version(head: &Value) -> Result<u64> {
    let version = head["v"].as_u64().context("header has no version `v`")?;
    ensure!(version == 4 || VERSIONS.contains(&version), "unsupported version {version}; this reader knows 2, 3 and 4");
    Ok(version)
}

/// Solid names and the header's other keys, from the header alone.
pub fn outline(bytes: &[u8]) -> Result<(Vec<String>, Value)> {
    let (head, _) = header(bytes)?;
    let names = if version(&head)? == 4 {
        crate::shared::names(&head)?
    } else {
        let rows = head["meshes"].as_array().context("header has no `meshes`")?;
        rows.iter()
            .enumerate()
            .map(|(i, r)| r["name"].as_str().map(str::to_string).with_context(|| format!("mesh {i} has no name")))
            .collect::<Result<_>>()?
    };
    let Value::Object(mut meta) = head else { unreachable!() };
    meta.remove("v");
    meta.remove("meshes");
    Ok((names, Value::Object(meta)))
}

/// The solids at `keep` (in that order), or every solid. Only the kept rows' arrays are read, and
/// for a shared scene only the assets they come from.
pub fn decode_selected(bytes: &[u8], origin: Option<&Path>, keep: Option<&[usize]>) -> Result<Scene> {
    let (head, _) = header(bytes)?;
    let version = version(&head)?;
    let flat;
    let mut order: Option<Vec<usize>> = keep.map(<[usize]>::to_vec);
    let bytes = if version == 4 {
        match keep {
            None => flat = crate::shared::flatten(bytes, origin)?,
            Some(keep) => {
                let count = crate::shared::names(&head)?.len();
                if let Some(&bad) = keep.iter().find(|&&k| k >= count) {
                    bail!("solid index {bad} is out of range ({count} solids)");
                }
                let mut sorted = keep.to_vec();
                sorted.sort_unstable();
                sorted.dedup();
                flat = crate::shared::flatten_selected(bytes, origin, &sorted)?;
                order = Some(keep.iter().map(|k| sorted.binary_search(k).unwrap()).collect());
            }
        }
        &flat[..]
    } else {
        bytes
    };
    let (head, start) = header(bytes)?;
    let blob = &bytes[start..];
    let Value::Object(mut head) = head else { unreachable!() };
    let rows = head.remove("meshes").context("header has no `meshes`")?;
    head.remove("v");
    let Value::Array(rows) = rows else { bail!("header `meshes` is not a list") };
    let picked: Vec<(usize, &Value)> = match &order {
        None => rows.iter().enumerate().collect(),
        Some(order) => order
            .iter()
            .map(|&i| rows.get(i).map(|r| (i, r)).with_context(|| format!("solid index {i} is out of range ({} solids)", rows.len())))
            .collect::<Result<_>>()?,
    };
    let solids = picked
        .into_iter()
        .map(|(i, row)| {
            let entry: Entry = Entry::deserialize(row).with_context(|| format!("mesh {i}"))?;
            solid(blob, entry).with_context(|| format!("mesh {i}"))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Scene { digest: String::new(), format: Format::Payload, units: Units::Millimetre, up: Up::Z, solids, meta: Value::Object(head) })
}

/// World bounds of the solids at `keep`, scanning only their position arrays.
pub fn bounds(bytes: &[u8], origin: Option<&Path>, keep: &[usize]) -> Result<Vec<[[f64; 3]; 2]>> {
    let (head, start) = header(bytes)?;
    if version(&head)? == 4 {
        return crate::shared::bounds(bytes, origin, keep);
    }
    let rows = head["meshes"].as_array().context("header has no `meshes`")?;
    keep.iter()
        .map(|&k| {
            let row = rows.get(k).with_context(|| format!("solid index {k} is out of range ({} solids)", rows.len()))?;
            let range: [usize; 2] = serde_json::from_value(row["pos"].clone()).with_context(|| format!("mesh {k}: `pos`"))?;
            let positions = words(&bytes[start..], range, "pos")?;
            ensure!(!positions.is_empty() && range[1] % 3 == 0, "mesh {k}: invalid position count");
            let mut out = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
            for (i, v) in f32s(positions).enumerate() {
                ensure!(v.is_finite(), "mesh {k}: non-finite coordinate");
                let r = i % 3;
                out[0][r] = out[0][r].min(v as f64);
                out[1][r] = out[1][r].max(v as f64);
            }
            Ok(out)
        })
        .collect()
}

fn words<'a>(blob: &'a [u8], [offset, count]: [usize; 2], what: &str) -> Result<&'a [u8]> {
    ensure!(offset % 4 == 0, "array `{what}` starts at byte {offset}, not a multiple of 4");
    let end = count.checked_mul(4).and_then(|n| offset.checked_add(n)).context("array length overflow")?;
    blob.get(offset..end).with_context(|| {
        format!("array `{what}` ends at byte {end} past the end of the data ({} bytes)", blob.len())
    })
}

fn f32s(bytes: &[u8]) -> impl Iterator<Item = f32> + '_ {
    bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u32s(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn triples(bytes: &[u8]) -> Vec<[f32; 3]> {
    let flat: Vec<f32> = f32s(bytes).collect();
    flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()
}

fn solid(blob: &[u8], e: Entry) -> Result<Solid> {
    let name = e.name;
    let ctx = || format!("({name})");
    ensure!(e.pos[1] % 3 == 0, "`pos` count is not a multiple of 3 {}", ctx());
    ensure!(e.idx[1] % 3 == 0, "`idx` count is not a multiple of 3 {}", ctx());
    ensure!(e.fac[1] % 2 == 0, "`fac` count is not a multiple of 2 {}", ctx());
    ensure!(e.nrm[1] == e.pos[1], "`nrm` count differs from `pos` count {}", ctx());
    let positions = triples(words(blob, e.pos, "pos")?);
    let normals = triples(words(blob, e.nrm, "nrm")?);
    let colors = e
        .col
        .map(|range| -> Result<_> {
            ensure!(range[1] == e.pos[1], "`col` count differs from `pos` count {}", ctx());
            Ok(triples(words(blob, range, "col")?))
        })
        .transpose()?;
    let uv = e
        .uv
        .map(|range| -> Result<_> {
            ensure!(range[1] == positions.len() * 2, "`uv` count is not two per vertex {}", ctx());
            let flat: Vec<f32> = f32s(words(blob, range, "uv")?).collect();
            Ok(flat.chunks_exact(2).map(|p| [p[0], p[1]]).collect())
        })
        .transpose()?;
    let indices: Vec<u32> = u32s(words(blob, e.idx, "idx")?).collect();
    let faces: Vec<[u32; 2]> = u32s(words(blob, e.fac, "fac")?).collect::<Vec<_>>().chunks_exact(2).map(|c| [c[0], c[1]]).collect();
    let face_sources = match e.face_sources {
        None | Some(Value::Null) => None,
        Some(Value::Array(groups)) => Some(
            groups
                .into_iter()
                .enumerate()
                .map(|(f, group)| match group {
                    Value::Array(records) if records.iter().all(|r| r.is_null() || r.is_object()) => Ok(records),
                    _ => bail!("`face_sources[{f}]` is not a list of records {}", ctx()),
                })
                .collect::<Result<Vec<_>>>()?,
        ),
        Some(_) => bail!("`face_sources` is not a list {}", ctx()),
    };
    let color = match e.color {
        None => None,
        Some(c) if c.len() == 3 || c.len() == 4 => {
            ensure!(c.iter().all(|v| v.is_finite()), "non-finite `color` {}", ctx());
            Some([c[0], c[1], c[2]])
        }
        Some(c) => bail!("`color` has {} components {}", c.len(), ctx()),
    };
    Ok(Solid { name, color, positions, normals, colors, uv, indices, faces, face_sources, features: e.features })
}

/// Version 3: the scene's `meta` keys, then `v` and `meshes`; arrays in solid order, each solid's
/// `pos`, `nrm`, `idx`, `fac`, then `col` and `uv` when present.
pub fn write(scene: &Scene) -> Result<Vec<u8>> {
    let mut head = match &scene.meta {
        Value::Object(map) => map.clone(),
        Value::Null => Map::new(),
        _ => bail!("scene meta is not a JSON object"),
    };
    let mut blob: Vec<u8> = Vec::new();
    let mut rows = Vec::with_capacity(scene.solids.len());
    for solid in &scene.solids {
        crate::check(solid)?;
        let mut push = |values: &mut dyn Iterator<Item = [u8; 4]>| -> [usize; 2] {
            let at = blob.len();
            for v in values {
                blob.extend_from_slice(&v);
            }
            [at, (blob.len() - at) / 4]
        };
        let pos = push(&mut solid.positions.iter().flatten().map(|v| v.to_le_bytes()));
        let nrm = push(&mut solid.normals.iter().flatten().map(|v| v.to_le_bytes()));
        let idx = push(&mut solid.indices.iter().map(|v| v.to_le_bytes()));
        let fac = push(&mut solid.faces.iter().flatten().map(|v| v.to_le_bytes()));
        let mut row = json!({"name": solid.name, "color": solid.color, "pos": pos, "nrm": nrm, "idx": idx, "fac": fac});
        if let Some(colors) = &solid.colors {
            row["col"] = json!(push(&mut colors.iter().flatten().map(|v| v.to_le_bytes())));
        }
        if let Some(uv) = &solid.uv {
            row["uv"] = json!(push(&mut uv.iter().flatten().map(|v| v.to_le_bytes())));
        }
        if let Some(sources) = &solid.face_sources {
            row["face_sources"] = json!(sources);
        }
        if !solid.features.is_empty() {
            row["features"] = json!(solid.features);
        }
        rows.push(row);
    }
    head.insert("v".into(), json!(WRITE_VERSION));
    head.insert("meshes".into(), Value::Array(rows));
    encode(&Value::Object(head), &blob)
}

/// Header length, header padded with spaces to a multiple of 4, then the arrays.
pub fn encode(head: &Value, blob: &[u8]) -> Result<Vec<u8>> {
    let mut text = serde_json::to_vec(head)?;
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let size = u32::try_from(text.len()).context("header longer than 4 GiB")?;
    let mut out = Vec::with_capacity(4 + text.len() + blob.len());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend(text);
    out.extend_from_slice(blob);
    Ok(out)
}
