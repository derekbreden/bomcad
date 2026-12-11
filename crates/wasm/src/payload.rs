//! The flat scene file (versions 2 and 3): a u32 little-endian header length, a JSON header,
//! then little-endian f32/u32 arrays addressed by byte offset and element count.
//!
//! This follows `bomcad-io`'s reader of the same layout field for field and runs the same
//! invariant checks, so a file decodes to the same scene and the same digest in the browser as
//! on the command line. The browser build carries its own copy because `bomcad-io` links the
//! zip reader, whose browser build needs JavaScript glue this module does not have.
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Versions of the flat layout this reader decodes.
pub const VERSIONS: [u64; 2] = [2, 3];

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
fn header(bytes: &[u8]) -> Result<(Value, usize)> {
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

/// A scene from the bytes of a flat scene file, named by the SHA-256 of those bytes.
pub fn decode(bytes: &[u8]) -> Result<Scene> {
    let (head, start) = header(bytes)?;
    let version = head["v"].as_u64().context("header has no version `v`")?;
    ensure!(
        version != 4,
        "version 4 (a shared scene) places mesh assets kept in separate files, which a browser cannot \
         look up; flatten it to version 3 with `bomcad convert` first"
    );
    ensure!(VERSIONS.contains(&version), "unsupported version {version}; this reader knows 2 and 3");
    let blob = &bytes[start..];
    let Value::Object(mut head) = head else { unreachable!() };
    let rows = head.remove("meshes").context("header has no `meshes`")?;
    head.remove("v");
    let rows: Vec<Entry> = serde_json::from_value(rows).context("header `meshes`")?;
    let solids = rows
        .into_iter()
        .enumerate()
        .map(|(i, e)| solid(blob, e).with_context(|| format!("mesh {i}")))
        .collect::<Result<Vec<_>>>()?;
    for solid in &solids {
        check(solid)?;
    }
    Ok(Scene {
        digest: format!("{:x}", Sha256::digest(bytes)),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: Value::Object(head),
    })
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

/// Every invariant the scene type promises, checked on what the reader produced.
fn check(solid: &Solid) -> Result<()> {
    let name = &solid.name;
    ensure!(!solid.indices.is_empty(), "solid {name} has no triangles");
    ensure!(solid.indices.len() % 3 == 0, "solid {name}: index count is not a multiple of 3");
    let count = solid.positions.len();
    ensure!(solid.indices.iter().all(|&i| (i as usize) < count), "solid {name}: vertex index out of range");
    ensure!(solid.positions.iter().flatten().all(|v| v.is_finite()), "solid {name}: non-finite coordinate");
    ensure!(solid.normals.len() == count, "solid {name}: normal count differs from vertex count");
    ensure!(solid.normals.iter().flatten().all(|v| v.is_finite()), "solid {name}: non-finite normal");
    if let Some(colors) = &solid.colors {
        ensure!(colors.len() == count, "solid {name}: vertex colour count differs from vertex count");
    }
    if let Some(uv) = &solid.uv {
        ensure!(uv.len() == count, "solid {name}: UV count differs from vertex count");
    }
    let triangles = solid.triangle_count() as u32;
    ensure!(
        solid.faces.iter().all(|f| f[0] <= f[1] && f[1] < triangles),
        "solid {name}: face range outside its triangles"
    );
    ensure!(solid.faces.windows(2).all(|w| w[0][1] < w[1][0]), "solid {name}: face ranges overlap or are out of order");
    if let Some(sources) = &solid.face_sources {
        ensure!(
            sources.len() == solid.faces.len(),
            "solid {name}: {} face source groups for {} faces",
            sources.len(),
            solid.faces.len()
        );
    }
    Ok(())
}
