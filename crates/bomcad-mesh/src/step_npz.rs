use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use glam::{DMat4, DVec3};
use rayon::prelude::*;
use serde::Deserialize;
use zip::ZipArchive;

use crate::step_mesh::{
    DEFAULT_SOLID_COLOR, FinishTable, ensure_unique_solid_ids, model_key_from_path, sha256_hex,
};
use crate::types::{
    Aabb, FaceSourceContributor, Scene, SolidMesh, body_name_of,
};

#[derive(Debug, Clone)]
struct NpyHeader {
    descr: String,
    fortran_order: bool,
    shape: Vec<usize>,
}

#[derive(Debug, Clone, Deserialize)]
struct NpzFaceRecord {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    n: Option<[f64; 3]>,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    src: Option<String>,
    #[serde(default)]
    via: Option<serde_json::Value>,
    #[serde(default)]
    contributors: Option<Vec<Option<FaceSourceContributor>>>,
}

/// Load a `.step.npz` or `.scene.npz` archive from disk.
pub fn load_step_npz(path: &Path, project_root: Option<&Path>) -> Result<Scene> {
    let bytes =
        fs::read(path).with_context(|| format!("failed to read npz file {}", path.display()))?;
    let model_key = model_key_from_path(path);
    let finishes = FinishTable::load_for_project(Some(path), project_root);
    load_step_npz_bytes(&bytes, &model_key, &finishes)
}

/// Parse a `.step.npz` or `.scene.npz` archive from memory.
pub fn load_step_npz_bytes(
    bytes: &[u8],
    model_key: &str,
    finishes: &FinishTable,
) -> Result<Scene> {
    let sha256 = sha256_hex(bytes);
    let cursor = Cursor::new(bytes);
    let mut archive =
        ZipArchive::new(cursor).context("failed to open .step.npz as ZIP archive")?;

    let entry_names: Vec<String> = archive
        .file_names()
        .filter_map(|res| res.ok().map(|cow| cow.into_owned()))
        .collect();

    let mut solid_indices: Vec<usize> = Vec::new();
    for name in &entry_names {
        if let Some(stem) = name.strip_prefix('V').and_then(|s| s.strip_suffix(".npy")) {
            if let Ok(idx) = stem.parse::<usize>() {
                let t_name = format!("T{idx}.npy");
                if entry_names.iter().any(|n| n == &t_name) {
                    solid_indices.push(idx);
                }
            }
        }
    }
    solid_indices.sort_unstable();
    solid_indices.dedup();

    if solid_indices.is_empty() {
        bail!("no V<i>.npy / T<i>.npy mesh arrays found in .step.npz archive");
    }

    let names = read_optional_entry(&mut archive, "names.npy")?
        .map(|b| parse_names_npy(&b))
        .transpose()?
        .unwrap_or_default();

    let colors = read_optional_entry(&mut archive, "colors.npy")?
        .map(|b| parse_colors_npy(&b))
        .transpose()?
        .unwrap_or_default();

    let records = read_optional_entry(&mut archive, "records.npy")?
        .map(|b| parse_records_npy(&b))
        .transpose()?
        .unwrap_or_default();

    // Disambiguate repeated names (e.g. multiple "relay-1" -> "relay-1/1", "relay-1/2").
    let mut base_name_totals: HashMap<String, usize> = HashMap::new();
    let raw_names: Vec<String> = solid_indices
        .iter()
        .map(|&idx| {
            let n = names
                .get(idx)
                .cloned()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("solid-{idx}"));
            *base_name_totals.entry(n.clone()).or_insert(0) += 1;
            n
        })
        .collect();

    let mut base_name_seen: HashMap<String, usize> = HashMap::new();
    let resolved_names: Vec<String> = raw_names
        .into_iter()
        .map(|n| {
            let total = base_name_totals.get(&n).copied().unwrap_or(1);
            if total > 1 {
                let k = base_name_seen.entry(n.clone()).or_insert(0);
                *k += 1;
                format!("{n}/{k}")
            } else {
                n
            }
        })
        .collect();

    // Read raw per-solid entry bytes sequentially from the ZipArchive, then decode in parallel.
    struct RawSolidArrays {
        idx: usize,
        name: String,
        color: [f32; 4],
        v_bytes: Vec<u8>,
        t_bytes: Vec<u8>,
        f_bytes: Option<Vec<u8>>,
        face_records: Option<Vec<NpzFaceRecord>>,
    }

    let mut raw_solids = Vec::with_capacity(solid_indices.len());
    for (slot, &idx) in solid_indices.iter().enumerate() {
        let v_bytes = read_required_entry(&mut archive, &format!("V{idx}.npy"))?;
        let t_bytes = read_required_entry(&mut archive, &format!("T{idx}.npy"))?;
        let f_bytes = read_optional_entry(&mut archive, &format!("F{idx}.npy"))?;
        let color = colors
            .get(idx)
            .and_then(|c| *c)
            .unwrap_or(DEFAULT_SOLID_COLOR);
        let face_records = records.get(idx).cloned();
        raw_solids.push(RawSolidArrays {
            idx,
            name: resolved_names[slot].clone(),
            color,
            v_bytes,
            t_bytes,
            f_bytes,
            face_records,
        });
    }

    let decoded: Result<Vec<SolidMesh>> = raw_solids
        .into_par_iter()
        .map(|item| {
            let verts = parse_npy_vec3_f64(&item.v_bytes)
                .with_context(|| format!("failed to parse V{}.npy", item.idx))?;
            let tris = parse_npy_tri_u32(&item.t_bytes, verts.len())
                .with_context(|| format!("failed to parse T{}.npy", item.idx))?;
            let face_ids = item
                .f_bytes
                .as_deref()
                .map(|fb| parse_npy_1d_u32(fb))
                .transpose()
                .with_context(|| format!("failed to parse F{}.npy", item.idx))?;

            let (positions, normals, indices, faces, face_sources) = build_mesh_with_face_normals(
                &verts,
                &tris,
                face_ids.as_deref(),
                item.face_records.as_deref(),
            )?;

            let finish = finishes.lookup([item.color[0], item.color[1], item.color[2]]);
            let body_name = body_name_of(&item.name).to_string();
            let mut solid = SolidMesh {
                id: item.name.clone(),
                name: item.name,
                body_name,
                material_id: None,
                color: item.color,
                finish,
                transform: DMat4::IDENTITY,
                positions,
                normals,
                indices,
                faces,
                face_sources,
                features: Vec::new(),
                bounds: Aabb::empty(),
                source_file: None,
            };
            solid.compute_world_bounds();
            Ok(solid)
        })
        .collect();

    let mut solids = decoded?;
    ensure_unique_solid_ids(&mut solids);

    let mut scene = Scene {
        model_key: model_key.to_string(),
        sha256,
        solids,
        bounds: Aabb::empty(),
    };
    scene.recompute_bounds();
    Ok(scene)
}

fn read_required_entry<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Vec<u8>> {
    let mut file = archive
        .by_name(name)
        .with_context(|| format!("missing required entry '{name}' in .step.npz"))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .with_context(|| format!("failed to decompress '{name}' from .step.npz"))?;
    Ok(buf)
}

fn read_optional_entry<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Option<Vec<u8>>> {
    match archive.by_name(name) {
        Ok(mut file) => {
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)
                .with_context(|| format!("failed to decompress '{name}' from .step.npz"))?;
            Ok(Some(buf))
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(err) => Err(anyhow!("failed reading '{name}' from .step.npz: {err}")),
    }
}

fn build_mesh_with_face_normals(
    verts: &[[f64; 3]],
    tris: &[[u32; 3]],
    face_ids: Option<&[u32]>,
    records: Option<&[NpzFaceRecord]>,
) -> Result<(
    Vec<[f32; 3]>,
    Vec<[f32; 3]>,
    Vec<u32>,
    Vec<[u32; 2]>,
    Option<Vec<Vec<Option<FaceSourceContributor>>>>,
)> {
    let Some(fids) = face_ids else {
        // No per-triangle face IDs: compute smooth area-weighted vertex normals directly.
        let positions: Vec<[f32; 3]> = verts
            .iter()
            .map(|v| [v[0] as f32, v[1] as f32, v[2] as f32])
            .collect();
        let mut accum = vec![DVec3::ZERO; verts.len()];
        let mut indices = Vec::with_capacity(tris.len() * 3);
        for &[i0, i1, i2] in tris {
            let v0 = DVec3::from_array(verts[i0 as usize]);
            let v1 = DVec3::from_array(verts[i1 as usize]);
            let v2 = DVec3::from_array(verts[i2 as usize]);
            let n = (v1 - v0).cross(v2 - v0);
            accum[i0 as usize] += n;
            accum[i1 as usize] += n;
            accum[i2 as usize] += n;
            indices.push(i0);
            indices.push(i1);
            indices.push(i2);
        }
        let normals = accum
            .into_iter()
            .map(|n| {
                let len = n.length();
                if len > 1e-12 {
                    [(n.x / len) as f32, (n.y / len) as f32, (n.z / len) as f32]
                } else {
                    [0.0, 0.0, 1.0]
                }
            })
            .collect();
        return Ok((positions, normals, indices, Vec::new(), None));
    };

    if fids.len() != tris.len() {
        bail!(
            "F<i>.npy length {} does not match T<i>.npy triangle count {}",
            fids.len(),
            tris.len()
        );
    }

    // Group triangles by B-rep face id in ascending order so `faces` ranges are contiguous & sorted.
    let mut by_face: BTreeMap<u32, Vec<[u32; 3]>> = BTreeMap::new();
    for (&tri, &fid) in tris.iter().zip(fids.iter()) {
        by_face.entry(fid).or_default().push(tri);
    }

    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(verts.len());
    let mut normals: Vec<[f32; 3]> = Vec::with_capacity(verts.len());
    let mut indices: Vec<u32> = Vec::with_capacity(tris.len() * 3);
    let mut faces: Vec<[u32; 2]> = Vec::with_capacity(by_face.len());
    let mut face_sources_vec: Vec<Vec<Option<FaceSourceContributor>>> =
        Vec::with_capacity(by_face.len());
    let mut has_any_source = false;

    for (fid, face_tris) in by_face {
        if face_tris.is_empty() {
            continue;
        }
        let first_tri = (indices.len() / 3) as u32;
        let rec = records.and_then(|r| r.get(fid as usize));
        let is_planar = rec
            .and_then(|r| r.kind.as_deref())
            .is_some_and(|k| k.eq_ignore_ascii_case("PLANE"));
        let record_plane_normal = rec.and_then(|r| r.n).map(DVec3::from_array);

        // Local vertex deduplication strictly within this B-rep face so normals never bleed across seams.
        let mut local_map: HashMap<u32, usize> = HashMap::with_capacity(face_tris.len());
        let base_vert = positions.len();
        let mut local_accum: Vec<DVec3> = Vec::new();

        for &[i0, i1, i2] in &face_tris {
            let v0 = DVec3::from_array(verts[i0 as usize]);
            let v1 = DVec3::from_array(verts[i1 as usize]);
            let v2 = DVec3::from_array(verts[i2 as usize]);
            let mut tri_n = (v1 - v0).cross(v2 - v0);

            if is_planar {
                if let Some(pn) = record_plane_normal {
                    let plen = pn.length();
                    if plen > 1e-12 {
                        let unit_pn = pn / plen;
                        // Align planar normal with geometric triangle winding.
                        tri_n = if tri_n.dot(unit_pn) < 0.0 {
                            -unit_pn
                        } else {
                            unit_pn
                        };
                    }
                }
            }

            for orig_v in [i0, i1, i2] {
                let local_slot = match local_map.get(&orig_v) {
                    Some(&slot) => slot,
                    None => {
                        let slot = local_accum.len();
                        local_map.insert(orig_v, slot);
                        let p = verts[orig_v as usize];
                        positions.push([p[0] as f32, p[1] as f32, p[2] as f32]);
                        local_accum.push(DVec3::ZERO);
                        slot
                    }
                };
                local_accum[local_slot] += tri_n;
                indices.push((base_vert + local_slot) as u32);
            }
        }

        for n in local_accum {
            let len = n.length();
            if len > 1e-12 {
                normals.push([(n.x / len) as f32, (n.y / len) as f32, (n.z / len) as f32]);
            } else {
                normals.push([0.0, 0.0, 1.0]);
            }
        }

        let last_tri = (indices.len() / 3 - 1) as u32;
        faces.push([first_tri, last_tri]);

        let mut contribs: Vec<Option<FaceSourceContributor>> = Vec::new();
        if let Some(r) = rec {
            if let Some(list) = &r.contributors {
                if !list.is_empty() {
                    has_any_source = true;
                    contribs.extend(list.iter().cloned());
                }
            } else if r.src.is_some() || r.op.is_some() {
                has_any_source = true;
                contribs.push(Some(FaceSourceContributor {
                    op: r.op.clone(),
                    src: r.src.clone(),
                    via: r.via.clone(),
                }));
            }
        }
        face_sources_vec.push(contribs);
    }

    let face_sources = if has_any_source {
        Some(face_sources_vec)
    } else {
        None
    };

    Ok((positions, normals, indices, faces, face_sources))
}

fn parse_npy(bytes: &[u8]) -> Result<(NpyHeader, &[u8])> {
    if bytes.len() < 10 || &bytes[0..6] != b"\x93NUMPY" {
        bail!("invalid .npy magic header");
    }
    let major = bytes[6];
    let (hdr_start, hdr_len) = match major {
        1 => (10usize, u16::from_le_bytes([bytes[8], bytes[9]]) as usize),
        2 | 3 => {
            if bytes.len() < 12 {
                bail!("truncated .npy v{major} header");
            }
            (
                12usize,
                u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize,
            )
        }
        other => bail!("unsupported .npy version {other}"),
    };
    let data_start = hdr_start
        .checked_add(hdr_len)
        .ok_or_else(|| anyhow!(".npy header length overflow"))?;
    if data_start > bytes.len() {
        bail!(
            ".npy header extends past EOF ({data_start} > {})",
            bytes.len()
        );
    }
    let hdr_text = std::str::from_utf8(&bytes[hdr_start..data_start])
        .context(".npy header is not valid UTF-8")?;
    let header = parse_npy_header_dict(hdr_text)?;
    Ok((header, &bytes[data_start..]))
}

fn parse_npy_header_dict(text: &str) -> Result<NpyHeader> {
    let descr = extract_quoted_field(text, "descr")
        .ok_or_else(|| anyhow!("missing 'descr' in .npy header"))?;
    let fortran_order = extract_bool_field(text, "fortran_order").unwrap_or(false);
    let shape = extract_shape_field(text)
        .ok_or_else(|| anyhow!("missing 'shape' in .npy header"))?;
    Ok(NpyHeader {
        descr,
        fortran_order,
        shape,
    })
}

fn extract_quoted_field(text: &str, key: &str) -> Option<String> {
    for quote in ['\'', '"'] {
        let needle = format!("{quote}{key}{quote}");
        if let Some(pos) = text.find(&needle) {
            let rest = &text[pos + needle.len()..];
            let colon = rest.find(':')?;
            let after_colon = rest[colon + 1..].trim_start();
            let val_quote = after_colon.chars().next()?;
            if val_quote == '\'' || val_quote == '"' {
                let inner = &after_colon[1..];
                let end = inner.find(val_quote)?;
                return Some(inner[..end].to_string());
            }
        }
    }
    None
}

fn extract_bool_field(text: &str, key: &str) -> Option<bool> {
    for quote in ['\'', '"'] {
        let needle = format!("{quote}{key}{quote}");
        if let Some(pos) = text.find(&needle) {
            let rest = &text[pos + needle.len()..];
            let colon = rest.find(':')?;
            let val = rest[colon + 1..].trim_start();
            if val.starts_with("True") {
                return Some(true);
            }
            if val.starts_with("False") {
                return Some(false);
            }
        }
    }
    None
}

fn extract_shape_field(text: &str) -> Option<Vec<usize>> {
    for quote in ['\'', '"'] {
        let needle = format!("{quote}shape{quote}");
        if let Some(pos) = text.find(&needle) {
            let rest = &text[pos + needle.len()..];
            let open = rest.find('(')?;
            let close = rest[open + 1..].find(')')?;
            let inner = rest[open + 1..open + 1 + close].trim();
            if inner.is_empty() {
                return Some(Vec::new());
            }
            let mut dims = Vec::new();
            for part in inner.split(',') {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    continue;
                }
                dims.push(trimmed.parse::<usize>().ok()?);
            }
            return Some(dims);
        }
    }
    None
}

fn parse_npy_vec3_f64(bytes: &[u8]) -> Result<Vec<[f64; 3]>> {
    let (hdr, payload) = parse_npy(bytes)?;
    if hdr.shape.is_empty() || hdr.shape[0] == 0 {
        return Ok(Vec::new());
    }
    if hdr.shape.len() != 2 || hdr.shape[1] != 3 {
        bail!("expected vertex array shape (N, 3), got {:?}", hdr.shape);
    }
    let n = hdr.shape[0];
    let (elem_size, is_f64, big_endian) = match hdr.descr.as_str() {
        "<f8" | "=f8" | "|f8" => (8usize, true, false),
        ">f8" => (8usize, true, true),
        "<f4" | "=f4" | "|f4" => (4usize, false, false),
        ">f4" => (4usize, false, true),
        other => bail!("unsupported vertex dtype '{other}'"),
    };
    let needed = n
        .checked_mul(3)
        .and_then(|c| c.checked_mul(elem_size))
        .ok_or_else(|| anyhow!("vertex array size overflow"))?;
    if payload.len() < needed {
        bail!("truncated vertex payload ({} < {needed})", payload.len());
    }

    let read_val = |idx: usize| -> Result<f64> {
        let off = idx * elem_size;
        let v = if is_f64 {
            let b: [u8; 8] = payload[off..off + 8].try_into().unwrap();
            if big_endian {
                f64::from_be_bytes(b)
            } else {
                f64::from_le_bytes(b)
            }
        } else {
            let b: [u8; 4] = payload[off..off + 4].try_into().unwrap();
            (if big_endian {
                f32::from_be_bytes(b)
            } else {
                f32::from_le_bytes(b)
            }) as f64
        };
        if !v.is_finite() {
            bail!("non-finite vertex coordinate in .npy");
        }
        Ok(v)
    };

    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (x, y, z) = if hdr.fortran_order {
            (read_val(i)?, read_val(n + i)?, read_val(2 * n + i)?)
        } else {
            (
                read_val(i * 3)?,
                read_val(i * 3 + 1)?,
                read_val(i * 3 + 2)?,
            )
        };
        out.push([x, y, z]);
    }
    Ok(out)
}

fn parse_npy_tri_u32(bytes: &[u8], vertex_count: usize) -> Result<Vec<[u32; 3]>> {
    let (hdr, payload) = parse_npy(bytes)?;
    if hdr.shape.is_empty() || hdr.shape[0] == 0 {
        return Ok(Vec::new());
    }
    if hdr.shape.len() != 2 || hdr.shape[1] != 3 {
        bail!("expected triangle array shape (M, 3), got {:?}", hdr.shape);
    }
    let m = hdr.shape[0];
    let flat = decode_u32_slice(&hdr.descr, payload, m * 3)?;
    let mut out = Vec::with_capacity(m);
    for i in 0..m {
        let (i0, i1, i2) = if hdr.fortran_order {
            (flat[i], flat[m + i], flat[2 * m + i])
        } else {
            (flat[i * 3], flat[i * 3 + 1], flat[i * 3 + 2])
        };
        if (i0 as usize) >= vertex_count
            || (i1 as usize) >= vertex_count
            || (i2 as usize) >= vertex_count
        {
            bail!(
                "triangle index ({i0}, {i1}, {i2}) out of bounds for vertex count {vertex_count}"
            );
        }
        out.push([i0, i1, i2]);
    }
    Ok(out)
}

fn parse_npy_1d_u32(bytes: &[u8]) -> Result<Vec<u32>> {
    let (hdr, payload) = parse_npy(bytes)?;
    if hdr.shape.is_empty() {
        return Ok(Vec::new());
    }
    let count: usize = hdr.shape.iter().product();
    decode_u32_slice(&hdr.descr, payload, count)
}

fn decode_u32_slice(descr: &str, payload: &[u8], count: usize) -> Result<Vec<u32>> {
    let (elem_size, signed, big_endian) = match descr {
        "<u4" | "=u4" | "|u4" => (4usize, false, false),
        ">u4" => (4usize, false, true),
        "<i4" | "=i4" | "|i4" => (4usize, true, false),
        ">i4" => (4usize, true, true),
        "<u8" | "=u8" | "|u8" => (8usize, false, false),
        ">u8" => (8usize, false, true),
        "<i8" | "=i8" | "|i8" => (8usize, true, false),
        ">i8" => (8usize, true, true),
        other => bail!("unsupported integer dtype '{other}'"),
    };
    let needed = count
        .checked_mul(elem_size)
        .ok_or_else(|| anyhow!("integer array size overflow"))?;
    if payload.len() < needed {
        bail!("truncated integer payload ({} < {needed})", payload.len());
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = i * elem_size;
        let val = match (elem_size, signed, big_endian) {
            (4, false, false) => u32::from_le_bytes(payload[off..off + 4].try_into().unwrap()),
            (4, false, true) => u32::from_be_bytes(payload[off..off + 4].try_into().unwrap()),
            (4, true, false) => {
                let v = i32::from_le_bytes(payload[off..off + 4].try_into().unwrap());
                u32::try_from(v).map_err(|_| anyhow!("negative index {v} in .npy"))?
            }
            (4, true, true) => {
                let v = i32::from_be_bytes(payload[off..off + 4].try_into().unwrap());
                u32::try_from(v).map_err(|_| anyhow!("negative index {v} in .npy"))?
            }
            (8, false, false) => {
                let v = u64::from_le_bytes(payload[off..off + 8].try_into().unwrap());
                u32::try_from(v).map_err(|_| anyhow!("u64 index {v} overflows u32"))?
            }
            (8, false, true) => {
                let v = u64::from_be_bytes(payload[off..off + 8].try_into().unwrap());
                u32::try_from(v).map_err(|_| anyhow!("u64 index {v} overflows u32"))?
            }
            (8, true, false) => {
                let v = i64::from_le_bytes(payload[off..off + 8].try_into().unwrap());
                u32::try_from(v).map_err(|_| anyhow!("i64 index {v} out of u32 range"))?
            }
            (8, true, true) => {
                let v = i64::from_be_bytes(payload[off..off + 8].try_into().unwrap());
                u32::try_from(v).map_err(|_| anyhow!("i64 index {v} out of u32 range"))?
            }
            _ => unreachable!(),
        };
        out.push(val);
    }
    Ok(out)
}

fn parse_names_npy(bytes: &[u8]) -> Result<Vec<String>> {
    let (hdr, payload) = parse_npy(bytes)?;
    let count: usize = hdr.shape.iter().product();
    if matches!(hdr.descr.as_str(), "|u1" | "<u1" | ">u1" | "=u1" | "u1") {
        let len = count.min(payload.len());
        let text = std::str::from_utf8(&payload[..len])
            .context("names.npy byte payload is not valid UTF-8")?;
        let parsed: Vec<String> =
            serde_json::from_str(text).context("failed to parse JSON inside names.npy")?;
        return Ok(parsed);
    }
    if let Some(width_str) = hdr
        .descr
        .strip_prefix("|S")
        .or_else(|| hdr.descr.strip_prefix('S'))
    {
        let width: usize = width_str.parse().context("invalid |S width in names.npy")?;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let start = i * width;
            let end = (start + width).min(payload.len());
            if start >= end {
                break;
            }
            let slice = &payload[start..end];
            let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
            out.push(String::from_utf8_lossy(&slice[..nul]).into_owned());
        }
        return Ok(out);
    }
    if let Some(width_str) = hdr
        .descr
        .strip_prefix("<U")
        .or_else(|| hdr.descr.strip_prefix("=U"))
    {
        let chars: usize = width_str.parse().context("invalid <U width in names.npy")?;
        let stride = chars * 4;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let start = i * stride;
            let end = (start + stride).min(payload.len());
            if start >= end {
                break;
            }
            let mut s = String::new();
            for chunk in payload[start..end].chunks_exact(4) {
                let cp = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if cp == 0 {
                    break;
                }
                if let Some(ch) = char::from_u32(cp) {
                    s.push(ch);
                }
            }
            out.push(s);
        }
        return Ok(out);
    }
    bail!("unsupported names.npy dtype '{}'", hdr.descr);
}

fn parse_colors_npy(bytes: &[u8]) -> Result<Vec<Option<[f32; 4]>>> {
    let (hdr, payload) = parse_npy(bytes)?;
    if matches!(hdr.descr.as_str(), "|u1" | "<u1" | ">u1" | "=u1" | "u1") {
        let count: usize = hdr.shape.iter().product();
        let len = count.min(payload.len());
        let text = std::str::from_utf8(&payload[..len])
            .context("colors.npy byte payload is not valid UTF-8")?;
        let raw: Vec<Option<Vec<f64>>> =
            serde_json::from_str(text).context("failed to parse JSON inside colors.npy")?;
        let mut out = Vec::with_capacity(raw.len());
        for entry in raw {
            match entry {
                Some(vals) if vals.len() >= 3 => {
                    let a = if vals.len() >= 4 { vals[3] } else { 1.0 };
                    out.push(Some([
                        (vals[0] as f32).clamp(0.0, 1.0),
                        (vals[1] as f32).clamp(0.0, 1.0),
                        (vals[2] as f32).clamp(0.0, 1.0),
                        (a as f32).clamp(0.0, 1.0),
                    ]));
                }
                _ => out.push(None),
            }
        }
        return Ok(out);
    }
    if hdr.shape.len() == 2 && (hdr.shape[1] == 3 || hdr.shape[1] == 4) {
        let rows = hdr.shape[0];
        let cols = hdr.shape[1];
        let (elem_size, is_f64) = match hdr.descr.as_str() {
            "<f8" | "=f8" => (8usize, true),
            "<f4" | "=f4" => (4usize, false),
            other => bail!("unsupported colors.npy dtype '{other}'"),
        };
        let mut out = Vec::with_capacity(rows);
        for r in 0..rows {
            let mut rgba = [0.0f32, 0.0, 0.0, 1.0];
            for c in 0..cols {
                let idx = if hdr.fortran_order {
                    c * rows + r
                } else {
                    r * cols + c
                };
                let off = idx * elem_size;
                if off + elem_size > payload.len() {
                    bail!("truncated colors.npy payload");
                }
                let val = if is_f64 {
                    f64::from_le_bytes(payload[off..off + 8].try_into().unwrap()) as f32
                } else {
                    f32::from_le_bytes(payload[off..off + 4].try_into().unwrap())
                };
                rgba[c] = val.clamp(0.0, 1.0);
            }
            out.push(Some(rgba));
        }
        return Ok(out);
    }
    Ok(Vec::new())
}

fn parse_records_npy(bytes: &[u8]) -> Result<Vec<Vec<NpzFaceRecord>>> {
    let (hdr, payload) = parse_npy(bytes)?;
    if !matches!(hdr.descr.as_str(), "|u1" | "<u1" | ">u1" | "=u1" | "u1") {
        return Ok(Vec::new());
    }
    let count: usize = hdr.shape.iter().product();
    let len = count.min(payload.len());
    let text = std::str::from_utf8(&payload[..len])
        .context("records.npy byte payload is not valid UTF-8")?;
    let parsed: Vec<Vec<NpzFaceRecord>> =
        serde_json::from_str(text).context("failed to parse JSON inside records.npy")?;
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn make_npy_v1(descr: &str, shape_str: &str, payload: &[u8]) -> Vec<u8> {
        let mut dict = format!("{{'descr': '{descr}', 'fortran_order': False, 'shape': {shape_str}, }}");
        while (10 + dict.len() + 1) % 64 != 0 {
            dict.push(' ');
        }
        dict.push('\n');
        let mut out = Vec::new();
        out.extend_from_slice(b"\x93NUMPY");
        out.push(1);
        out.push(0);
        out.extend_from_slice(&(dict.len() as u16).to_le_bytes());
        out.extend_from_slice(dict.as_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn loads_step_npz_with_face_records_and_normals() {
        let verts: [[f64; 3]; 4] = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 10.0, 0.0],
            [0.0, 0.0, 10.0],
        ];
        let tris: [[u32; 3]; 4] = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]];
        let fids: [u32; 4] = [0, 1, 2, 3];

        let mut v_pay = Vec::new();
        for v in verts {
            for c in v {
                v_pay.extend_from_slice(&c.to_le_bytes());
            }
        }
        let mut t_pay = Vec::new();
        for t in tris {
            for idx in t {
                t_pay.extend_from_slice(&idx.to_le_bytes());
            }
        }
        let mut f_pay = Vec::new();
        for f in fids {
            f_pay.extend_from_slice(&f.to_le_bytes());
        }

        let names_json = br#"["tetra-part"]"#;
        let colors_json = br#"[[0.72, 0.75, 0.79]]"#;
        let records_json = br#"[[{"kind":"PLANE","n":[0,0,-1],"op":"box","src":"tetra.rs:10"},{"kind":"PLANE","n":[0,-1,0],"op":"box","src":"tetra.rs:11"},{"kind":"PLANE","op":"box","src":"tetra.rs:12"},{"kind":"PLANE","n":[-1,0,0],"op":"box","src":"tetra.rs:13"}]]"#;

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zw.start_file("V0.npy", opts).unwrap();
            zw.write_all(&make_npy_v1("<f8", "(4, 3)", &v_pay)).unwrap();
            zw.start_file("T0.npy", opts).unwrap();
            zw.write_all(&make_npy_v1("<u4", "(4, 3)", &t_pay)).unwrap();
            zw.start_file("F0.npy", opts).unwrap();
            zw.write_all(&make_npy_v1("<u4", "(4,)", &f_pay)).unwrap();
            zw.start_file("names.npy", opts).unwrap();
            zw.write_all(&make_npy_v1("|u1", &format!("({},)", names_json.len()), names_json))
                .unwrap();
            zw.start_file("colors.npy", opts).unwrap();
            zw.write_all(&make_npy_v1("|u1", &format!("({},)", colors_json.len()), colors_json))
                .unwrap();
            zw.start_file("records.npy", opts).unwrap();
            zw.write_all(&make_npy_v1(
                "|u1",
                &format!("({},)", records_json.len()),
                records_json,
            ))
            .unwrap();
            zw.finish().unwrap();
        }

        let zip_bytes = cursor.into_inner();
        let scene = load_step_npz_bytes(&zip_bytes, "tetra", &FinishTable::builtin()).unwrap();
        assert_eq!(scene.solids.len(), 1);
        let s = &scene.solids[0];
        assert_eq!(s.name, "tetra-part");
        assert_eq!(s.triangle_count(), 4);
        assert_eq!(s.faces.len(), 4);
        assert_eq!(s.source_for_face(0).as_deref(), Some("tetra.rs:10"));
        assert_eq!(s.source_for_face(3).as_deref(), Some("tetra.rs:13"));
        assert_eq!(s.bounds.min, [0.0, 0.0, 0.0]);
        assert_eq!(s.bounds.max, [10.0, 10.0, 10.0]);
    }
}
