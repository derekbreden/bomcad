//! Shared scenes (version 4): a header of instances, each placing a mesh asset (a flat scene file
//! named by its SHA-256) with a 3x4 transform and naming and colouring its entries. Flattening
//! resolves every asset and writes one version 3 flat scene file.
use crate::payload::{encode, header};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const ARRAYS: [&str; 6] = ["pos", "nrm", "idx", "fac", "col", "uv"];

/// Where assets are looked for: each directory in `BOMCAD_ASSETS` (colon-separated), then
/// `.cache/meshes/scene-assets` in the scene file's directory and each directory above it.
pub fn asset_dirs(origin: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("BOMCAD_ASSETS")
        .unwrap_or_default()
        .split(':')
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .collect();
    if let Some(origin) = origin {
        let start = std::path::absolute(origin).unwrap_or_else(|_| origin.to_path_buf());
        for dir in start.ancestors().skip(1) {
            let candidate = dir.join(".cache/meshes/scene-assets");
            if candidate.is_dir() {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

fn load_asset(hash: &str, dirs: &[PathBuf]) -> Result<Vec<u8>> {
    ensure!(
        hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
        "mesh asset reference `{hash}` is not a SHA-256 digest"
    );
    for dir in dirs {
        if let Ok(bytes) = std::fs::read(dir.join(format!("{hash}.mesh"))) {
            ensure!(crate::digest(&bytes) == hash, "mesh asset {hash} in {} does not match its digest", dir.display());
            return Ok(bytes);
        }
    }
    let searched = if dirs.is_empty() {
        "no asset directory was found".to_string()
    } else {
        format!("searched {}", dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", "))
    };
    bail!(
        "mesh asset {hash}.mesh is missing ({searched}); put the assets in .cache/meshes/scene-assets \
         beside or above the scene file, or list their directory in BOMCAD_ASSETS"
    )
}

fn span<'a>(blob: &'a [u8], row: &Value, key: &str) -> Result<&'a [u8]> {
    let at = row[key][0].as_u64().with_context(|| format!("array `{key}` offset"))? as usize;
    let len = row[key][1].as_u64().with_context(|| format!("array `{key}` count"))? as usize;
    let end = len.checked_mul(4).and_then(|n| at.checked_add(n)).context("array length overflow")?;
    ensure!(at % 4 == 0, "array `{key}` starts at byte {at}, not a multiple of 4");
    blob.get(at..end).with_context(|| format!("array `{key}` ends past the end of the asset"))
}

/// Applies a row-major 3x4 placement to one array: points for `pos`, the inverse transpose for
/// `nrm`, and reversed winding for `idx` when the placement mirrors.
fn carry(bytes: &mut [u8], key: &str, frame: &Value) -> Result<()> {
    let m = frame.as_array().context("placement is not a list of rows")?;
    ensure!(
        m.len() >= 3 && m[..3].iter().all(|r| r.as_array().is_some_and(|r| r.len() == 4)),
        "placement is not 3 rows of 4 numbers"
    );
    let mut a = [[0.; 4]; 3];
    for r in 0..3 {
        for c in 0..4 {
            a[r][c] = m[r][c].as_f64().context("placement number")?;
            ensure!(a[r][c].is_finite(), "non-finite placement number");
        }
    }
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    ensure!(det.abs() > 1e-15, "singular placement");
    let co = [
        [a[1][1] * a[2][2] - a[1][2] * a[2][1], a[1][2] * a[2][0] - a[1][0] * a[2][2], a[1][0] * a[2][1] - a[1][1] * a[2][0]],
        [a[0][2] * a[2][1] - a[0][1] * a[2][2], a[0][0] * a[2][2] - a[0][2] * a[2][0], a[0][1] * a[2][0] - a[0][0] * a[2][1]],
        [a[0][1] * a[1][2] - a[0][2] * a[1][1], a[0][2] * a[1][0] - a[0][0] * a[1][2], a[0][0] * a[1][1] - a[0][1] * a[1][0]],
    ];
    if key == "idx" {
        if det < 0. {
            for tri in bytes.chunks_exact_mut(12) {
                for c in 0..4 {
                    tri.swap(4 + c, 8 + c);
                }
            }
        }
        return Ok(());
    }
    for xyz in bytes.chunks_exact_mut(12) {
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
    Ok(())
}

/// The version 3 flat scene file a shared scene describes, keeping the header's other keys.
pub fn flatten(bytes: &[u8], origin: Option<&Path>) -> Result<Vec<u8>> {
    let dirs = asset_dirs(origin);
    flatten_with(bytes, None, |hash| load_asset(hash, &dirs))
}

/// Only the entries at `selected` (indices over every instance's entries, in scene order), in
/// scene order. Instances with no selected entry are not opened.
pub fn flatten_selected(bytes: &[u8], origin: Option<&Path>, selected: &[usize]) -> Result<Vec<u8>> {
    let dirs = asset_dirs(origin);
    flatten_with(bytes, Some(selected), |hash| load_asset(hash, &dirs))
}

/// Every entry's name, in scene order, from the header alone.
pub fn names(head: &Value) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (n, node) in head["meshes"].as_array().context("shared scene has no `meshes` list")?.iter().enumerate() {
        for entry in node["entries"].as_array().with_context(|| format!("instance {n} has no `entries`"))? {
            out.push(entry["name"].as_str().with_context(|| format!("instance {n}: an entry has no name"))?.to_string());
        }
    }
    Ok(out)
}

/// World bounds of the entries at `keep`, in that order, scanning only their position arrays.
pub fn bounds(bytes: &[u8], origin: Option<&Path>, keep: &[usize]) -> Result<Vec<[[f64; 3]; 2]>> {
    let (head, _) = header(bytes)?;
    let dirs = asset_dirs(origin);
    let mut owner = Vec::new();
    for (n, node) in head["meshes"].as_array().context("shared scene has no `meshes` list")?.iter().enumerate() {
        let count = node["entries"].as_array().with_context(|| format!("instance {n} has no `entries`"))?.len();
        owner.extend((0..count).map(|e| (n, e)));
    }
    let mut held: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    keep.iter()
        .map(|&k| {
            let &(n, e) = owner.get(k).with_context(|| format!("solid index {k} is out of range ({} solids)", owner.len()))?;
            let node = &head["meshes"][n];
            let hash = node["asset"].as_str().with_context(|| format!("instance {n} has no `asset`"))?;
            if !held.contains_key(hash) {
                held.insert(hash.into(), load_asset(hash, &dirs)?);
            }
            let data = &held[hash];
            let (object, start) = header(data)?;
            let row = object["meshes"].get(e).with_context(|| format!("mesh asset {hash} has no entry {e}"))?;
            let positions = span(&data[start..], row, "pos")?;
            ensure!(!positions.is_empty() && positions.len() % 12 == 0, "mesh asset {hash} entry {e}: invalid position count");
            let transform = &node["transform"];
            let mut frame = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]];
            if !transform.is_null() {
                for r in 0..3 {
                    for c in 0..4 {
                        frame[r][c] = transform[r][c].as_f64().context("placement number")?;
                    }
                }
            }
            let mut out = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
            for xyz in positions.chunks_exact(12) {
                let p: [f64; 3] = std::array::from_fn(|i| f32::from_le_bytes(xyz[i * 4..i * 4 + 4].try_into().unwrap()) as f64);
                for r in 0..3 {
                    let v = if transform.is_null() { p[r] } else { (frame[r][3] + (0..3).map(|c| frame[r][c] * p[c]).sum::<f64>()) as f32 as f64 };
                    ensure!(v.is_finite(), "non-finite coordinate in mesh asset {hash}");
                    out[0][r] = out[0][r].min(v);
                    out[1][r] = out[1][r].max(v);
                }
            }
            Ok(out)
        })
        .collect()
}

fn flatten_with(bytes: &[u8], selected: Option<&[usize]>, mut load: impl FnMut(&str) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let (mut head, _) = header(bytes)?;
    ensure!(head["v"] == 4, "not a shared scene");
    let mut output = Vec::new();
    let mut rows = Vec::new();
    let mut held: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut first = 0;
    for (n, node) in head["meshes"].as_array().context("shared scene has no `meshes` list")?.iter().enumerate() {
        let label = node["name"].as_str().map_or_else(|| format!("instance {n}"), |s| format!("instance {n} ({s})"));
        let entries = node["entries"].as_array().with_context(|| format!("{label} has no `entries`"))?;
        let base = first;
        first += entries.len();
        if selected.is_some_and(|selected| !(base..first).any(|i| selected.contains(&i))) {
            continue;
        }
        let hash = node["asset"].as_str().with_context(|| format!("{label} has no `asset`"))?;
        if !held.contains_key(hash) {
            held.insert(hash.into(), load(hash).with_context(|| label.clone())?);
        }
        let data = &held[hash];
        let (object, start) = header(data).with_context(|| format!("mesh asset {hash}"))?;
        ensure!(
            matches!(object["v"].as_u64(), Some(2 | 3)),
            "mesh asset {hash} has version {}; assets are flat scene files of version 2 or 3",
            object["v"]
        );
        let object_rows = object["meshes"].as_array().with_context(|| format!("mesh asset {hash} has no `meshes`"))?;
        ensure!(
            object_rows.len() == entries.len(),
            "{label} names {} entries but mesh asset {hash} holds {}",
            entries.len(),
            object_rows.len()
        );
        for (index, original) in object_rows.iter().enumerate() {
            if selected.is_some_and(|selected| !selected.contains(&(base + index))) {
                continue;
            }
            let mut row = original.clone();
            let instance = &entries[index];
            row["name"] = instance["name"].clone();
            row["color"] = match instance["color"].as_array() {
                Some(c) if c.len() > 3 => json!(&c[..3]),
                _ => instance["color"].clone(),
            };
            for key in ARRAYS {
                if original.get(key).is_some_and(|v| !v.is_null()) {
                    let mut array = span(&data[start..], original, key).with_context(|| format!("mesh asset {hash}"))?.to_vec();
                    if matches!(key, "pos" | "nrm" | "idx") && !node["transform"].is_null() {
                        carry(&mut array, key, &node["transform"]).with_context(|| label.clone())?;
                    }
                    row[key] = json!([output.len(), array.len() / 4]);
                    output.extend(array);
                }
            }
            rows.push(row);
        }
    }
    head["v"] = json!(3);
    head["meshes"] = json!(rows);
    encode(&head, &output)
}
