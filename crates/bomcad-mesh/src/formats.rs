use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use glam::{DMat3, DMat4, DQuat, DVec3, DVec4, Vec3};
use rayon::prelude::*;
use serde::Deserialize;
use zip::ZipArchive;

use crate::step_mesh::{
    DEFAULT_SOLID_COLOR, FinishTable, ensure_unique_solid_ids, load_step_mesh, model_key_from_path,
    sha256_hex,
};
use crate::step_npz::load_step_npz;
use crate::types::{Aabb, MaterialFinish, Scene, SolidMesh, body_name_of};

const DEFAULT_CREASE_DEG: f32 = 35.0;

/// Compute lowercase 64-char SHA-256 hex digest of raw bytes.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

/// Compute lowercase 64-char SHA-256 hex digest of a file on disk.
pub fn sha256_file(path: &Path) -> Result<String> {
    let bytes =
        fs::read(path).with_context(|| format!("failed to read {} for SHA-256", path.display()))?;
    Ok(sha256_hex(&bytes))
}

/// Unified CAD / 3D mesh loader dispatching by file extension.
///
/// Supported formats:
/// - `.step.mesh`, `.glb.mesh`, `.mesh` (BOMCAD binary mesh v2/v3/v4)
/// - `.step.npz`, `.scene.npz`, `.npz` (NumPy ZIP mesh archive)
/// - `.stl` (binary & ASCII STL)
/// - `.obj` (Wavefront OBJ)
/// - `.glb`, `.gltf` (glTF 2.0 binary & JSON)
/// - `.3mf` (3MF including Bambu/Orca production extension external models)
/// - `.step`, `.stp` (sibling `.step.mesh` fast path + pure-Rust ISO-10303-21 fallback)
pub fn load_scene(path: &Path, project_root: Option<&Path>) -> Result<Scene> {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow!("invalid file path '{}'", path.display()))?;
    let lower = fname.to_ascii_lowercase();

    if lower.ends_with(".step.mesh") || lower.ends_with(".glb.mesh") || lower.ends_with(".mesh") {
        return load_step_mesh(path, project_root);
    }
    if lower.ends_with(".step.npz") || lower.ends_with(".scene.npz") || lower.ends_with(".npz") {
        return load_step_npz(path, project_root);
    }
    if lower.ends_with(".stl") {
        let bytes =
            fs::read(path).with_context(|| format!("failed to read STL {}", path.display()))?;
        return parse_stl_bytes(&bytes, &model_key_from_path(path));
    }
    if lower.ends_with(".obj") {
        let bytes =
            fs::read(path).with_context(|| format!("failed to read OBJ {}", path.display()))?;
        return parse_obj_bytes(&bytes, &model_key_from_path(path));
    }
    if lower.ends_with(".glb") || lower.ends_with(".gltf") {
        let bytes =
            fs::read(path).with_context(|| format!("failed to read glTF {}", path.display()))?;
        return parse_gltf_bytes(&bytes, &model_key_from_path(path), path.parent());
    }
    if lower.ends_with(".3mf") {
        let bytes =
            fs::read(path).with_context(|| format!("failed to read 3MF {}", path.display()))?;
        return parse_3mf_bytes(&bytes, &model_key_from_path(path));
    }
    if lower.ends_with(".step") || lower.ends_with(".stp") {
        return load_step(path, project_root);
    }

    bail!(
        "unsupported 3D file extension for '{}' (supported: .step.mesh, .glb.mesh, .step.npz, .scene.npz, .stl, .obj, .glb, .gltf, .3mf, .step, .stp)",
        path.display()
    )
}

// ============================================================================
// Shared normal & color helpers
// ============================================================================

fn srgb_channel_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn parse_hex_color_linear(hex: &str) -> Option<[f32; 4]> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 && s.len() != 8 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()? as f32 / 255.0;
    let g = u8::from_str_radix(&s[2..4], 16).ok()? as f32 / 255.0;
    let b = u8::from_str_radix(&s[4..6], 16).ok()? as f32 / 255.0;
    let a = if s.len() == 8 {
        u8::from_str_radix(&s[6..8], 16).ok()? as f32 / 255.0
    } else {
        1.0
    };
    Some([
        srgb_channel_to_linear(r),
        srgb_channel_to_linear(g),
        srgb_channel_to_linear(b),
        a,
    ])
}

/// Weld near-identical vertices (1e-4 mm grid) and compute creased smooth normals.
fn build_creased_mesh(
    raw_positions: &[[f32; 3]],
    raw_indices: &[u32],
    crease_angle_deg: f32,
) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>) {
    let tri_count = raw_indices.len() / 3;
    if raw_positions.is_empty() || tri_count == 0 {
        return (Vec::new(), Vec::new(), Vec::new());
    }

    // Weld vertices on a 1e-4 mm grid so STL/faceted meshes share corners cleanly.
    let mut weld_map: HashMap<[i64; 3], u32> = HashMap::with_capacity(raw_positions.len());
    let mut welded_pos: Vec<[f32; 3]> = Vec::with_capacity(raw_positions.len());
    let mut remap = vec![0u32; raw_positions.len()];
    for (i, &p) in raw_positions.iter().enumerate() {
        let key = [
            (p[0] as f64 * 10_000.0).round() as i64,
            (p[1] as f64 * 10_000.0).round() as i64,
            (p[2] as f64 * 10_000.0).round() as i64,
        ];
        let id = *weld_map.entry(key).or_insert_with(|| {
            let next = welded_pos.len() as u32;
            welded_pos.push(p);
            next
        });
        remap[i] = id;
    }

    let mut welded_tris: Vec<[u32; 3]> = Vec::with_capacity(tri_count);
    let mut tri_normals: Vec<Vec3> = Vec::with_capacity(tri_count);
    let mut tri_areas: Vec<Vec3> = Vec::with_capacity(tri_count);

    for tri in raw_indices.chunks_exact(3) {
        let a = remap[tri[0] as usize];
        let b = remap[tri[1] as usize];
        let c = remap[tri[2] as usize];
        if a == b || b == c || c == a {
            continue;
        }
        let pa = Vec3::from_array(welded_pos[a as usize]);
        let pb = Vec3::from_array(welded_pos[b as usize]);
        let pc = Vec3::from_array(welded_pos[c as usize]);
        let cross = (pb - pa).cross(pc - pa);
        let len = cross.length();
        let unit = if len > 1e-12 { cross / len } else { Vec3::Z };
        welded_tris.push([a, b, c]);
        tri_normals.push(unit);
        tri_areas.push(cross);
    }

    if welded_tris.is_empty() {
        return (Vec::new(), Vec::new(), Vec::new());
    }

    // Fast smooth path for ultra-dense meshes (>250k tris).
    if welded_tris.len() > 250_000 {
        let mut accum = vec![Vec3::ZERO; welded_pos.len()];
        let mut out_idx = Vec::with_capacity(welded_tris.len() * 3);
        for (ti, &[a, b, c]) in welded_tris.iter().enumerate() {
            let area_n = tri_areas[ti];
            accum[a as usize] += area_n;
            accum[b as usize] += area_n;
            accum[c as usize] += area_n;
            out_idx.push(a);
            out_idx.push(b);
            out_idx.push(c);
        }
        let normals = accum
            .into_iter()
            .map(|n| {
                let l = n.length();
                if l > 1e-12 {
                    (n / l).to_array()
                } else {
                    [0.0, 0.0, 1.0]
                }
            })
            .collect();
        return (welded_pos, normals, out_idx);
    }

    // Build vertex -> incident triangle list.
    let mut vert_tris: Vec<Vec<u32>> = vec![Vec::new(); welded_pos.len()];
    for (ti, &[a, b, c]) in welded_tris.iter().enumerate() {
        vert_tris[a as usize].push(ti as u32);
        vert_tris[b as usize].push(ti as u32);
        vert_tris[c as usize].push(ti as u32);
    }

    let cos_thresh = crease_angle_deg.clamp(0.0, 180.0).to_radians().cos();
    let mut out_pos: Vec<[f32; 3]> = Vec::with_capacity(welded_pos.len() * 2);
    let mut out_nrm: Vec<[f32; 3]> = Vec::with_capacity(welded_pos.len() * 2);
    let mut out_idx: Vec<u32> = Vec::with_capacity(welded_tris.len() * 3);
    let mut corner_map: HashMap<(u32, [i32; 3]), u32> = HashMap::with_capacity(welded_pos.len() * 2);

    for (ti, &tri) in welded_tris.iter().enumerate() {
        let ref_n = tri_normals[ti];
        for v in tri {
            let mut sum = Vec3::ZERO;
            for &other_ti in &vert_tris[v as usize] {
                let other_n = tri_normals[other_ti as usize];
                if ref_n.dot(other_n) >= cos_thresh - 1e-5 {
                    sum += tri_areas[other_ti as usize];
                }
            }
            let len = sum.length();
            let final_n = if len > 1e-12 { sum / len } else { ref_n };
            let qn = [
                (final_n.x * 1000.0).round() as i32,
                (final_n.y * 1000.0).round() as i32,
                (final_n.z * 1000.0).round() as i32,
            ];
            let new_idx = *corner_map.entry((v, qn)).or_insert_with(|| {
                let id = out_pos.len() as u32;
                out_pos.push(welded_pos[v as usize]);
                out_nrm.push(final_n.to_array());
                id
            });
            out_idx.push(new_idx);
        }
    }

    (out_pos, out_nrm, out_idx)
}

fn finalize_scene(model_key: &str, sha256: String, mut solids: Vec<SolidMesh>) -> Scene {
    ensure_unique_solid_ids(&mut solids);
    solids.par_iter_mut().for_each(SolidMesh::compute_world_bounds);
    let mut scene = Scene {
        model_key: model_key.to_string(),
        sha256,
        solids,
        bounds: Aabb::empty(),
    };
    scene.recompute_bounds();
    scene
}

// ============================================================================
// STL (Binary & ASCII)
// ============================================================================

/// Parse binary or ASCII STL bytes into a `Scene`.
pub fn parse_stl_bytes(bytes: &[u8], model_key: &str) -> Result<Scene> {
    let sha256 = sha256_hex(bytes);
    if bytes.is_empty() {
        bail!("empty STL file");
    }

    // Auto-detect binary STL via exact size match: 84 + 50 * tri_count == file_len.
    let binary_exact = if bytes.len() >= 84 {
        let tri_count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        let expected = tri_count.checked_mul(50).and_then(|n| n.checked_add(84));
        expected == Some(bytes.len())
            && !(tri_count == 0
                && bytes
                    .windows(8)
                    .any(|w| w.eq_ignore_ascii_case(b"endsolid")))
    } else {
        false
    };

    let solids = if binary_exact {
        parse_binary_stl(bytes, model_key)?
    } else if looks_like_ascii_stl(bytes) {
        parse_ascii_stl(bytes, model_key)?
    } else if bytes.len() >= 84 {
        // Fallback: binary STL with trailing padding bytes
        parse_binary_stl(bytes, model_key)?
    } else {
        bail!("unrecognized or truncated STL file ({} bytes)", bytes.len());
    };

    if solids.is_empty() {
        bail!("STL file contains no triangles");
    }

    Ok(finalize_scene(model_key, sha256, solids))
}

fn looks_like_ascii_stl(bytes: &[u8]) -> bool {
    let trimmed = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|i| &bytes[i..])
        .unwrap_or(&[]);
    if !trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"solid"))
    {
        return false;
    }
    let sample = &trimmed[..trimmed.len().min(4096)];
    sample.windows(5).any(|w| w.eq_ignore_ascii_case(b"facet"))
        || sample
            .windows(8)
            .any(|w| w.eq_ignore_ascii_case(b"endsolid"))
}

fn parse_binary_stl(bytes: &[u8], default_name: &str) -> Result<Vec<SolidMesh>> {
    if bytes.len() < 84 {
        bail!("truncated binary STL header ({} bytes)", bytes.len());
    }
    let tri_count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
    let needed = tri_count
        .checked_mul(50)
        .and_then(|n| n.checked_add(84))
        .ok_or_else(|| anyhow!("binary STL triangle count overflow"))?;
    if needed > bytes.len() {
        bail!(
            "binary STL truncated: header declares {tri_count} triangles ({needed} bytes), file has {} bytes",
            bytes.len()
        );
    }

    let mut raw_pos = Vec::with_capacity(tri_count * 3);
    let mut raw_idx = Vec::with_capacity(tri_count * 3);
    for t in 0..tri_count {
        let base = 84 + t * 50 + 12; // skip 12-byte stored normal
        for v in 0..3 {
            let off = base + v * 12;
            let x = f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            let y = f32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
            let z = f32::from_le_bytes(bytes[off + 8..off + 12].try_into().unwrap());
            if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                bail!("binary STL triangle {t} contains non-finite vertex coordinate");
            }
            raw_idx.push(raw_pos.len() as u32);
            raw_pos.push([x, y, z]);
        }
    }

    let (positions, normals, indices) =
        build_creased_mesh(&raw_pos, &raw_idx, DEFAULT_CREASE_DEG);
    if indices.is_empty() {
        return Ok(Vec::new());
    }

    let name = default_name.to_string();
    Ok(vec![SolidMesh {
        id: name.clone(),
        body_name: body_name_of(&name).to_string(),
        name,
        material_id: None,
        color: DEFAULT_SOLID_COLOR,
        finish: FinishTable::builtin().lookup([
            DEFAULT_SOLID_COLOR[0],
            DEFAULT_SOLID_COLOR[1],
            DEFAULT_SOLID_COLOR[2],
        ]),
        transform: DMat4::IDENTITY,
        positions,
        normals,
        indices,
        faces: Vec::new(),
        face_sources: None,
        features: Vec::new(),
        bounds: Aabb::empty(),
        source_file: None,
    }])
}

fn parse_ascii_stl(bytes: &[u8], default_name: &str) -> Result<Vec<SolidMesh>> {
    let text = String::from_utf8_lossy(bytes);
    let mut solids = Vec::new();
    let mut current_name = default_name.to_string();
    let mut raw_pos: Vec<[f32; 3]> = Vec::new();
    let mut raw_idx: Vec<u32> = Vec::new();
    let mut facet_verts: Vec<[f32; 3]> = Vec::new();
    let finishes = FinishTable::builtin();

    let flush_solid = |solids: &mut Vec<SolidMesh>,
                       name: &str,
                       raw_pos: &mut Vec<[f32; 3]>,
                       raw_idx: &mut Vec<u32>| {
        if raw_idx.is_empty() {
            raw_pos.clear();
            return;
        }
        let (positions, normals, indices) =
            build_creased_mesh(raw_pos, raw_idx, DEFAULT_CREASE_DEG);
        raw_pos.clear();
        raw_idx.clear();
        if indices.is_empty() {
            return;
        }
        let sname = if name.is_empty() {
            format!("solid-{}", solids.len())
        } else {
            name.to_string()
        };
        solids.push(SolidMesh {
            id: sname.clone(),
            body_name: body_name_of(&sname).to_string(),
            name: sname,
            material_id: None,
            color: DEFAULT_SOLID_COLOR,
            finish: finishes.lookup([
                DEFAULT_SOLID_COLOR[0],
                DEFAULT_SOLID_COLOR[1],
                DEFAULT_SOLID_COLOR[2],
            ]),
            transform: DMat4::IDENTITY,
            positions,
            normals,
            indices,
            faces: Vec::new(),
            face_sources: None,
            features: Vec::new(),
            bounds: Aabb::empty(),
            source_file: None,
        });
    };

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(kw) = parts.next() else {
            continue;
        };
        if kw.eq_ignore_ascii_case("solid") {
            flush_solid(&mut solids, &current_name, &mut raw_pos, &mut raw_idx);
            let rest = trimmed[kw.len()..].trim();
            current_name = if rest.is_empty() {
                if solids.is_empty() {
                    default_name.to_string()
                } else {
                    format!("{default_name}-{}", solids.len() + 1)
                }
            } else {
                rest.to_string()
            };
        } else if kw.eq_ignore_ascii_case("endsolid") {
            flush_solid(&mut solids, &current_name, &mut raw_pos, &mut raw_idx);
        } else if kw.eq_ignore_ascii_case("vertex") {
            let x: f32 = parts
                .next()
                .ok_or_else(|| anyhow!("missing STL vertex X"))?
                .parse()
                .context("invalid STL vertex X")?;
            let y: f32 = parts
                .next()
                .ok_or_else(|| anyhow!("missing STL vertex Y"))?
                .parse()
                .context("invalid STL vertex Y")?;
            let z: f32 = parts
                .next()
                .ok_or_else(|| anyhow!("missing STL vertex Z"))?
                .parse()
                .context("invalid STL vertex Z")?;
            if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                bail!("non-finite vertex in ASCII STL");
            }
            facet_verts.push([x, y, z]);
        } else if kw.eq_ignore_ascii_case("endfacet") || kw.eq_ignore_ascii_case("endloop") {
            if facet_verts.len() >= 3 {
                let v0 = facet_verts[0];
                for i in 1..(facet_verts.len() - 1) {
                    let base = raw_pos.len() as u32;
                    raw_pos.push(v0);
                    raw_pos.push(facet_verts[i]);
                    raw_pos.push(facet_verts[i + 1]);
                    raw_idx.extend_from_slice(&[base, base + 1, base + 2]);
                }
            }
            facet_verts.clear();
        }
    }
    flush_solid(&mut solids, &current_name, &mut raw_pos, &mut raw_idx);
    Ok(solids)
}

// ============================================================================
// Wavefront OBJ
// ============================================================================

/// Parse Wavefront OBJ bytes into a `Scene`.
pub fn parse_obj_bytes(bytes: &[u8], model_key: &str) -> Result<Scene> {
    let sha256 = sha256_hex(bytes);
    let text = String::from_utf8_lossy(bytes);

    struct ObjGroup {
        name: String,
        tris: Vec<[(usize, Option<usize>); 3]>,
    }

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut groups: Vec<ObjGroup> = Vec::new();
    let mut group_index: HashMap<String, usize> = HashMap::new();
    let mut current_name = model_key.to_string();

    let resolve_index = |raw: &str, len: usize, label: &str| -> Result<usize> {
        let idx: isize = raw
            .parse()
            .with_context(|| format!("invalid OBJ {label} index '{raw}'"))?;
        let resolved = if idx > 0 {
            (idx - 1) as isize
        } else if idx < 0 {
            (len as isize) + idx
        } else {
            bail!("OBJ {label} index 0 is invalid");
        };
        if resolved < 0 || (resolved as usize) >= len {
            bail!(
                "OBJ {label} index {idx} out of bounds for count {len}"
            );
        }
        Ok(resolved as usize)
    };

    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(tag) = parts.next() else {
            continue;
        };
        match tag {
            "v" => {
                let x: f32 = parts
                    .next()
                    .ok_or_else(|| anyhow!("OBJ v missing X"))?
                    .parse()
                    .context("invalid OBJ v X")?;
                let y: f32 = parts
                    .next()
                    .ok_or_else(|| anyhow!("OBJ v missing Y"))?
                    .parse()
                    .context("invalid OBJ v Y")?;
                let z: f32 = parts
                    .next()
                    .ok_or_else(|| anyhow!("OBJ v missing Z"))?
                    .parse()
                    .context("invalid OBJ v Z")?;
                if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                    bail!("non-finite vertex in OBJ");
                }
                positions.push([x, y, z]);
            }
            "vn" => {
                let x: f32 = parts
                    .next()
                    .ok_or_else(|| anyhow!("OBJ vn missing X"))?
                    .parse()
                    .context("invalid OBJ vn X")?;
                let y: f32 = parts
                    .next()
                    .ok_or_else(|| anyhow!("OBJ vn missing Y"))?
                    .parse()
                    .context("invalid OBJ vn Y")?;
                let z: f32 = parts
                    .next()
                    .ok_or_else(|| anyhow!("OBJ vn missing Z"))?
                    .parse()
                    .context("invalid OBJ vn Z")?;
                if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                    bail!("non-finite normal in OBJ");
                }
                normals.push([x, y, z]);
            }
            "o" | "g" => {
                let rest = line[tag.len()..].trim();
                if !rest.is_empty() {
                    current_name = rest.to_string();
                }
            }
            "f" => {
                let mut poly: Vec<(usize, Option<usize>)> = Vec::new();
                for token in parts {
                    let mut segs = token.split('/');
                    let v_str = segs.next().unwrap_or("");
                    if v_str.is_empty() {
                        continue;
                    }
                    let vi = resolve_index(v_str, positions.len(), "vertex")?;
                    let _vt = segs.next();
                    let vn = match segs.next() {
                        Some(n_str) if !n_str.is_empty() => {
                            Some(resolve_index(n_str, normals.len(), "normal")?)
                        }
                        _ => None,
                    };
                    poly.push((vi, vn));
                }
                if poly.len() < 3 {
                    continue;
                }
                let gidx = *group_index.entry(current_name.clone()).or_insert_with(|| {
                    let id = groups.len();
                    groups.push(ObjGroup {
                        name: current_name.clone(),
                        tris: Vec::new(),
                    });
                    id
                });
                let grp = &mut groups[gidx];
                // Fan triangulate convex/simple N-gons.
                for i in 1..(poly.len() - 1) {
                    grp.tris.push([poly[0], poly[i], poly[i + 1]]);
                }
            }
            _ => {}
        }
    }

    let finishes = FinishTable::builtin();
    let mut solids = Vec::with_capacity(groups.len());

    for grp in groups {
        if grp.tris.is_empty() {
            continue;
        }
        let all_have_normals = grp
            .tris
            .iter()
            .all(|tri| tri.iter().all(|(_, vn)| vn.is_some()));

        let (out_pos, out_nrm, out_idx) = if all_have_normals {
            let mut vmap: HashMap<(usize, usize), u32> = HashMap::new();
            let mut pos = Vec::new();
            let mut nrm = Vec::new();
            let mut idx = Vec::with_capacity(grp.tris.len() * 3);
            for tri in &grp.tris {
                for &(vi, vn) in tri {
                    let ni = vn.unwrap();
                    let out_i = *vmap.entry((vi, ni)).or_insert_with(|| {
                        let id = pos.len() as u32;
                        pos.push(positions[vi]);
                        let nv = Vec3::from_array(normals[ni]);
                        let nl = nv.length();
                        nrm.push(if nl > 1e-12 {
                            (nv / nl).to_array()
                        } else {
                            [0.0, 0.0, 1.0]
                        });
                        id
                    });
                    idx.push(out_i);
                }
            }
            (pos, nrm, idx)
        } else {
            let mut vmap: HashMap<usize, u32> = HashMap::new();
            let mut raw_pos = Vec::new();
            let mut raw_idx = Vec::with_capacity(grp.tris.len() * 3);
            for tri in &grp.tris {
                for &(vi, _) in tri {
                    let id = *vmap.entry(vi).or_insert_with(|| {
                        let next = raw_pos.len() as u32;
                        raw_pos.push(positions[vi]);
                        next
                    });
                    raw_idx.push(id);
                }
            }
            build_creased_mesh(&raw_pos, &raw_idx, DEFAULT_CREASE_DEG)
        };

        if out_idx.is_empty() {
            continue;
        }
        let name = grp.name;
        solids.push(SolidMesh {
            id: name.clone(),
            body_name: body_name_of(&name).to_string(),
            name,
            material_id: None,
            color: DEFAULT_SOLID_COLOR,
            finish: finishes.lookup([
                DEFAULT_SOLID_COLOR[0],
                DEFAULT_SOLID_COLOR[1],
                DEFAULT_SOLID_COLOR[2],
            ]),
            transform: DMat4::IDENTITY,
            positions: out_pos,
            normals: out_nrm,
            indices: out_idx,
            faces: Vec::new(),
            face_sources: None,
            features: Vec::new(),
            bounds: Aabb::empty(),
            source_file: None,
        });
    }

    if solids.is_empty() {
        bail!("OBJ file contains no renderable triangles");
    }

    Ok(finalize_scene(model_key, sha256, solids))
}

// ============================================================================
// Pure-Rust glTF 2.0 / GLB
// ============================================================================

#[derive(Debug, Deserialize)]
struct GltfRoot {
    #[serde(default)]
    asset: Option<GltfAsset>,
    #[serde(default)]
    scene: Option<usize>,
    #[serde(default)]
    scenes: Vec<GltfScene>,
    #[serde(default)]
    nodes: Vec<GltfNode>,
    #[serde(default)]
    meshes: Vec<GltfMesh>,
    #[serde(default)]
    materials: Vec<GltfMaterial>,
    #[serde(default)]
    accessors: Vec<GltfAccessor>,
    #[serde(default, rename = "bufferViews")]
    buffer_views: Vec<GltfBufferView>,
    #[serde(default)]
    buffers: Vec<GltfBuffer>,
}

#[derive(Debug, Deserialize)]
struct GltfAsset {
    #[serde(default)]
    extras: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct GltfScene {
    #[serde(default)]
    nodes: Vec<usize>,
}

#[derive(Debug, Deserialize)]
struct GltfNode {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    mesh: Option<usize>,
    #[serde(default)]
    children: Vec<usize>,
    #[serde(default)]
    matrix: Option<[f64; 16]>,
    #[serde(default)]
    translation: Option<[f64; 3]>,
    #[serde(default)]
    rotation: Option<[f64; 4]>,
    #[serde(default)]
    scale: Option<[f64; 3]>,
}

#[derive(Debug, Deserialize)]
struct GltfMesh {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    primitives: Vec<GltfPrimitive>,
}

#[derive(Debug, Deserialize)]
struct GltfPrimitive {
    #[serde(default)]
    attributes: HashMap<String, usize>,
    #[serde(default)]
    indices: Option<usize>,
    #[serde(default)]
    material: Option<usize>,
    #[serde(default)]
    mode: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct GltfMaterial {
    #[serde(default, rename = "pbrMetallicRoughness")]
    pbr_metallic_roughness: Option<GltfPbr>,
}

#[derive(Debug, Deserialize)]
struct GltfPbr {
    #[serde(default, rename = "baseColorFactor")]
    base_color_factor: Option<[f32; 4]>,
    #[serde(default, rename = "metallicFactor")]
    metallic_factor: Option<f32>,
    #[serde(default, rename = "roughnessFactor")]
    roughness_factor: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct GltfAccessor {
    #[serde(default, rename = "bufferView")]
    buffer_view: Option<usize>,
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(rename = "componentType")]
    component_type: u32,
    count: usize,
    #[serde(rename = "type")]
    accessor_type: String,
}

#[derive(Debug, Deserialize)]
struct GltfBufferView {
    buffer: usize,
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(rename = "byteLength")]
    byte_length: usize,
    #[serde(default, rename = "byteStride")]
    byte_stride: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct GltfBuffer {
    #[serde(rename = "byteLength")]
    byte_length: usize,
    #[serde(default)]
    uri: Option<String>,
}

/// Parse glTF 2.0 (`.glb` binary or `.gltf` JSON) into BOMCAD `+Z` up, millimeter `Scene`.
///
/// Coordinate & unit conversion:
/// - Converts glTF right-handed `+Y` up (`+Z` front) to BOMCAD right-handed `+Z` up (`-Y` front)
///   via the pure +90° X rotation `(x, y, z) -> (x, -z, y)` (`det = +1`).
/// - Unit scaling heuristic: honors `asset.extras.units` / `asset.extras.unit` when present
///   (`"mm"` -> 1.0, `"cm"` -> 10.0, `"in"` -> 25.4, `"m"` -> 1000.0); otherwise converts glTF's
///   spec-default meters to millimeters (`× 1000.0`) whenever the unscaled scene span is `< 5.0`.
pub fn parse_gltf_bytes(
    bytes: &[u8],
    model_key: &str,
    base_dir: Option<&Path>,
) -> Result<Scene> {
    let sha256 = sha256_hex(bytes);

    let (json_slice, bin_chunk): (&[u8], Option<&[u8]>) =
        if bytes.len() >= 12 && &bytes[0..4] == b"glTF" {
            let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            if version != 2 {
                bail!("unsupported GLB version {version} (expected 2)");
            }
            let total_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
            if total_len < 12 || total_len > bytes.len() {
                bail!(
                    "GLB declared length {total_len} invalid for buffer size {}",
                    bytes.len()
                );
            }
            let mut off = 12usize;
            let mut json_part: Option<&[u8]> = None;
            let mut bin_part: Option<&[u8]> = None;
            while off + 8 <= total_len {
                let chunk_len = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
                let chunk_type = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
                off += 8;
                let end = off
                    .checked_add(chunk_len)
                    .ok_or_else(|| anyhow!("GLB chunk length overflow"))?;
                if end > total_len {
                    bail!("GLB chunk extends past declared length");
                }
                match chunk_type {
                    0x4E4F534A => json_part = Some(&bytes[off..end]), // JSON
                    0x004E4942 => bin_part = Some(&bytes[off..end]),  // BIN\0
                    _ => {}
                }
                off = end;
            }
            let json = json_part.ok_or_else(|| anyhow!("GLB missing JSON chunk"))?;
            (json, bin_part)
        } else {
            (bytes, None)
        };

    let root: GltfRoot =
        serde_json::from_slice(json_slice).context("failed to parse glTF 2.0 JSON")?;

    // Resolve all buffers (GLB BIN chunk, data: base64 URI, or external file).
    let mut buffers: Vec<Vec<u8>> = Vec::with_capacity(root.buffers.len());
    for (i, buf) in root.buffers.iter().enumerate() {
        let data = if let Some(uri) = &buf.uri {
            if let Some(rest) = uri.strip_prefix("data:") {
                let comma = rest
                    .find(',')
                    .ok_or_else(|| anyhow!("malformed data URI in glTF buffer {i}"))?;
                let payload = &rest[comma + 1..];
                base64::engine::general_purpose::STANDARD
                    .decode(payload.trim())
                    .with_context(|| format!("invalid base64 in glTF buffer {i}"))?
            } else if let Some(dir) = base_dir {
                if uri.contains("..") || uri.starts_with('/') {
                    bail!("unsafe external glTF buffer URI '{uri}'");
                }
                fs::read(dir.join(uri))
                    .with_context(|| format!("failed to read external glTF buffer '{uri}'"))?
            } else {
                bail!("external glTF buffer '{uri}' cannot be resolved without base directory");
            }
        } else if i == 0 {
            bin_chunk
                .ok_or_else(|| anyhow!("glTF buffer 0 has no URI and no GLB BIN chunk"))?
                .to_vec()
        } else {
            bail!("glTF buffer {i} missing URI");
        };
        if data.len() < buf.byte_length {
            bail!(
                "glTF buffer {i} shorter than declared byteLength ({} < {})",
                data.len(),
                buf.byte_length
            );
        }
        buffers.push(data);
    }

    // Pure +90° X rotation: (x, y, z) -> (x, -z, y), det = +1.
    let y_up_to_z_up = DMat4::from_rows_array(&[
        1.0,  0.0,  0.0, 0.0,
        0.0,  0.0, -1.0, 0.0,
        0.0,  1.0,  0.0, 0.0,
        0.0,  0.0,  0.0, 1.0,
    ]);

    // Determine root node indices.
    let root_nodes: Vec<usize> = if !root.scenes.is_empty() {
        let idx = root.scene.unwrap_or(0).min(root.scenes.len() - 1);
        root.scenes[idx].nodes.clone()
    } else {
        let mut children: HashSet<usize> = HashSet::new();
        for n in &root.nodes {
            for &c in &n.children {
                children.insert(c);
            }
        }
        (0..root.nodes.len())
            .filter(|i| !children.contains(i))
            .collect()
    };

    let mut solids: Vec<SolidMesh> = Vec::new();
    let mut visited: Vec<usize> = Vec::new();
    for &root_idx in &root_nodes {
        traverse_gltf_node(
            &root,
            &buffers,
            root_idx,
            DMat4::IDENTITY,
            &mut visited,
            &mut solids,
            model_key,
        )?;
    }

    if solids.is_empty() {
        bail!("glTF contains no renderable triangle primitives");
    }

    // Compute unscaled Z-up bounds to evaluate meters-to-mm heuristic.
    let mut raw_bounds = Aabb::empty();
    for s in &mut solids {
        let xform = y_up_to_z_up * s.transform;
        s.transform = xform;
        s.compute_world_bounds();
        raw_bounds.merge(&s.bounds);
    }

    let unit_scale = gltf_unit_scale(root.asset.as_ref(), &raw_bounds);
    if (unit_scale - 1.0).abs() > 1e-9 {
        let scale_mat = DMat4::from_scale(DVec3::splat(unit_scale));
        for s in &mut solids {
            s.transform = scale_mat * s.transform;
        }
    }

    // Flip winding on any negatively scaled / reflected nodes.
    for s in &mut solids {
        if DMat3::from_mat4(s.transform).determinant() < 0.0 {
            for tri in s.indices.chunks_exact_mut(3) {
                tri.swap(1, 2);
            }
        }
    }

    Ok(finalize_scene(model_key, sha256, solids))
}

fn gltf_unit_scale(asset: Option<&GltfAsset>, unscaled_bounds: &Aabb) -> f64 {
    if let Some(extras) = asset.and_then(|a| a.extras.as_ref()) {
        let unit_val = extras
            .get("units")
            .or_else(|| extras.get("unit"))
            .and_then(|v| v.as_str());
        if let Some(u) = unit_val {
            let ul = u.trim().to_ascii_lowercase();
            if matches!(ul.as_str(), "mm" | "millimeter" | "millimeters") {
                return 1.0;
            }
            if matches!(ul.as_str(), "cm" | "centimeter" | "centimeters") {
                return 10.0;
            }
            if matches!(ul.as_str(), "in" | "inch" | "inches") {
                return 25.4;
            }
            if matches!(ul.as_str(), "m" | "meter" | "meters") {
                return 1000.0;
            }
        }
    }
    let size = unscaled_bounds.size();
    let span = size[0].max(size[1]).max(size[2]);
    if span > 1e-9 && span < 5.0 {
        1000.0
    } else {
        1.0
    }
}

fn gltf_node_matrix(node: &GltfNode) -> Result<DMat4> {
    if let Some(m) = node.matrix {
        if !m.iter().all(|v| v.is_finite()) {
            bail!("glTF node matrix contains non-finite value");
        }
        return Ok(DMat4::from_cols_array(&m));
    }
    let t = node.translation.unwrap_or([0.0, 0.0, 0.0]);
    let r = node.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let s = node.scale.unwrap_or([1.0, 1.0, 1.0]);
    if !t.iter().chain(r.iter()).chain(s.iter()).all(|v| v.is_finite()) {
        bail!("glTF node TRS contains non-finite value");
    }
    let q = DQuat::from_xyzw(r[0], r[1], r[2], r[3]);
    let q = if q.length_squared() > 1e-12 {
        q.normalize()
    } else {
        DQuat::IDENTITY
    };
    Ok(DMat4::from_scale_rotation_translation(
        DVec3::from_array(s),
        q,
        DVec3::from_array(t),
    ))
}

fn traverse_gltf_node(
    root: &GltfRoot,
    buffers: &[Vec<u8>],
    node_idx: usize,
    parent_xform: DMat4,
    stack: &mut Vec<usize>,
    solids: &mut Vec<SolidMesh>,
    default_name: &str,
) -> Result<()> {
    if stack.contains(&node_idx) {
        bail!("cycle detected in glTF node hierarchy at node {node_idx}");
    }
    let node = root
        .nodes
        .get(node_idx)
        .ok_or_else(|| anyhow!("glTF node index {node_idx} out of bounds"))?;

    let local = gltf_node_matrix(node)?;
    let world = parent_xform * local;

    stack.push(node_idx);

    if let Some(mesh_idx) = node.mesh {
        let mesh = root
            .meshes
            .get(mesh_idx)
            .ok_or_else(|| anyhow!("glTF mesh index {mesh_idx} out of bounds"))?;
        let base_name = node
            .name
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| mesh.name.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or(default_name);

        let prim_count = mesh.primitives.len();
        for (pi, prim) in mesh.primitives.iter().enumerate() {
            let mode = prim.mode.unwrap_or(4);
            if mode != 4 && mode != 5 && mode != 6 {
                continue;
            }
            let Some(&pos_acc) = prim.attributes.get("POSITION") else {
                continue;
            };
            let positions = read_gltf_vec3_f32(root, buffers, pos_acc)?;
            if positions.is_empty() {
                continue;
            }

            let raw_indices: Vec<u32> = match prim.indices {
                Some(idx_acc) => read_gltf_indices(root, buffers, idx_acc, positions.len())?,
                None => (0..positions.len() as u32).collect(),
            };
            let indices = convert_gltf_primitive_indices(&raw_indices, mode);
            if indices.is_empty() {
                continue;
            }

            let (final_pos, final_nrm, final_idx) =
                if let Some(&nrm_acc) = prim.attributes.get("NORMAL") {
                    let n = read_gltf_vec3_f32(root, buffers, nrm_acc)?;
                    if n.len() == positions.len() {
                        (positions, n, indices)
                    } else {
                        build_creased_mesh(&positions, &indices, DEFAULT_CREASE_DEG)
                    }
                } else {
                    build_creased_mesh(&positions, &indices, DEFAULT_CREASE_DEG)
                };

            let (color, finish) = match prim.material.and_then(|mi| root.materials.get(mi)) {
                Some(mat) => {
                    let pbr = mat.pbr_metallic_roughness.as_ref();
                    let rgba = pbr
                        .and_then(|p| p.base_color_factor)
                        .unwrap_or([1.0, 1.0, 1.0, 1.0]);
                    let roughness = pbr.and_then(|p| p.roughness_factor).unwrap_or(0.6);
                    let metalness = pbr.and_then(|p| p.metallic_factor).unwrap_or(0.1);
                    (
                        [
                            rgba[0].clamp(0.0, 1.0),
                            rgba[1].clamp(0.0, 1.0),
                            rgba[2].clamp(0.0, 1.0),
                            rgba[3].clamp(0.0, 1.0),
                        ],
                        MaterialFinish {
                            roughness: roughness.clamp(0.0, 1.0),
                            metalness: metalness.clamp(0.0, 1.0),
                        },
                    )
                }
                None => (DEFAULT_SOLID_COLOR, MaterialFinish::default()),
            };

            let name = if prim_count > 1 {
                format!("{base_name}/{}", pi + 1)
            } else {
                base_name.to_string()
            };

            solids.push(SolidMesh {
                id: name.clone(),
                body_name: body_name_of(&name).to_string(),
                name,
                material_id: None,
                color,
                finish,
                transform: world,
                positions: final_pos,
                normals: final_nrm,
                indices: final_idx,
                faces: Vec::new(),
                face_sources: None,
                features: Vec::new(),
                bounds: Aabb::empty(),
                source_file: None,
            });
        }
    }

    for &child in &node.children {
        traverse_gltf_node(root, buffers, child, world, stack, solids, default_name)?;
    }

    stack.pop();
    Ok(())
}

fn convert_gltf_primitive_indices(raw: &[u32], mode: u32) -> Vec<u32> {
    match mode {
        4 => {
            let n = (raw.len() / 3) * 3;
            raw[..n].to_vec()
        }
        5 => {
            if raw.len() < 3 {
                return Vec::new();
            }
            let mut out = Vec::with_capacity((raw.len() - 2) * 3);
            for i in 0..(raw.len() - 2) {
                if i % 2 == 0 {
                    out.extend_from_slice(&[raw[i], raw[i + 1], raw[i + 2]]);
                } else {
                    out.extend_from_slice(&[raw[i + 1], raw[i], raw[i + 2]]);
                }
            }
            out
        }
        6 => {
            if raw.len() < 3 {
                return Vec::new();
            }
            let mut out = Vec::with_capacity((raw.len() - 2) * 3);
            for i in 1..(raw.len() - 1) {
                out.extend_from_slice(&[raw[0], raw[i], raw[i + 1]]);
            }
            out
        }
        _ => Vec::new(),
    }
}

fn gltf_accessor_slice<'a>(
    root: &GltfRoot,
    buffers: &'a [Vec<u8>],
    acc_idx: usize,
    elem_bytes: usize,
) -> Result<(&'a [u8], usize, usize)> {
    let acc = root
        .accessors
        .get(acc_idx)
        .ok_or_else(|| anyhow!("glTF accessor {acc_idx} out of bounds"))?;
    let bv_idx = acc
        .buffer_view
        .ok_or_else(|| anyhow!("glTF accessor {acc_idx} has no bufferView"))?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| anyhow!("glTF bufferView {bv_idx} out of bounds"))?;
    let buf = buffers
        .get(bv.buffer)
        .ok_or_else(|| anyhow!("glTF buffer {} out of bounds", bv.buffer))?;
    let stride = bv.byte_stride.filter(|&s| s > 0).unwrap_or(elem_bytes);
    if stride < elem_bytes {
        bail!("glTF bufferView stride {stride} smaller than element size {elem_bytes}");
    }
    let start = bv
        .byte_offset
        .checked_add(acc.byte_offset)
        .ok_or_else(|| anyhow!("glTF accessor offset overflow"))?;
    let view_end = bv
        .byte_offset
        .checked_add(bv.byte_length)
        .ok_or_else(|| anyhow!("glTF bufferView length overflow"))?;
    if view_end > buf.len() {
        bail!("glTF bufferView exceeds buffer size");
    }
    if acc.count > 0 {
        let last_end = start
            .checked_add(
                (acc.count - 1)
                    .checked_mul(stride)
                    .and_then(|v| v.checked_add(elem_bytes))
                    .ok_or_else(|| anyhow!("glTF accessor size overflow"))?,
            )
            .ok_or_else(|| anyhow!("glTF accessor range overflow"))?;
        if last_end > view_end {
            bail!("glTF accessor {acc_idx} exceeds bufferView bounds");
        }
    }
    Ok((&buf[start..view_end], stride, acc.count))
}

fn read_gltf_vec3_f32(
    root: &GltfRoot,
    buffers: &[Vec<u8>],
    acc_idx: usize,
) -> Result<Vec<[f32; 3]>> {
    let acc = root
        .accessors
        .get(acc_idx)
        .ok_or_else(|| anyhow!("glTF accessor {acc_idx} out of bounds"))?;
    if acc.accessor_type != "VEC3" || acc.component_type != 5126 {
        bail!(
            "expected VEC3 f32 (5126) accessor, got {} ({})",
            acc.accessor_type,
            acc.component_type
        );
    }
    if acc.buffer_view.is_none() {
        return Ok(vec![[0.0; 3]; acc.count]);
    }
    let (slice, stride, count) = gltf_accessor_slice(root, buffers, acc_idx, 12)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = i * stride;
        let x = f32::from_le_bytes(slice[o..o + 4].try_into().unwrap());
        let y = f32::from_le_bytes(slice[o + 4..o + 8].try_into().unwrap());
        let z = f32::from_le_bytes(slice[o + 8..o + 12].try_into().unwrap());
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            bail!("non-finite float in glTF VEC3 accessor {acc_idx}");
        }
        out.push([x, y, z]);
    }
    Ok(out)
}

fn read_gltf_indices(
    root: &GltfRoot,
    buffers: &[Vec<u8>],
    acc_idx: usize,
    vertex_count: usize,
) -> Result<Vec<u32>> {
    let acc = root
        .accessors
        .get(acc_idx)
        .ok_or_else(|| anyhow!("glTF index accessor {acc_idx} out of bounds"))?;
    if acc.accessor_type != "SCALAR" {
        bail!("expected SCALAR index accessor, got {}", acc.accessor_type);
    }
    let elem_bytes = match acc.component_type {
        5121 => 1usize,
        5123 => 2usize,
        5125 => 4usize,
        other => bail!("unsupported glTF index componentType {other}"),
    };
    let (slice, stride, count) = gltf_accessor_slice(root, buffers, acc_idx, elem_bytes)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = i * stride;
        let idx = match acc.component_type {
            5121 => slice[o] as u32,
            5123 => u16::from_le_bytes([slice[o], slice[o + 1]]) as u32,
            5125 => u32::from_le_bytes(slice[o..o + 4].try_into().unwrap()),
            _ => unreachable!(),
        };
        if (idx as usize) >= vertex_count {
            bail!(
                "glTF triangle index {idx} out of bounds for {vertex_count} vertices"
            );
        }
        out.push(idx);
    }
    Ok(out)
}

// ============================================================================
// 3MF (Core + Materials + Bambu/Orca Production Extension)
// ============================================================================

#[derive(Clone)]
struct ThreeMfMeshData {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    color: Option<[f32; 4]>,
}

#[derive(Clone)]
struct ThreeMfComponentRef {
    object_id: u32,
    external_path: Option<String>,
    transform: DMat4,
}

#[derive(Clone)]
enum ThreeMfObjectKind {
    Mesh(ThreeMfMeshData),
    Components(Vec<ThreeMfComponentRef>),
}

#[derive(Clone)]
struct ThreeMfObject {
    id: u32,
    name: Option<String>,
    kind: ThreeMfObjectKind,
}

struct ThreeMfModelFile {
    unit_scale: f64,
    objects: HashMap<u32, ThreeMfObject>,
    build_items: Vec<ThreeMfComponentRef>,
}

/// Parse `.3mf` archive bytes (including Bambu/Orca `p:path` production external `.model` files).
pub fn parse_3mf_bytes(bytes: &[u8], model_key: &str) -> Result<Scene> {
    let sha256 = sha256_hex(bytes);
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).context("failed to open .3mf as ZIP archive")?;

    // Build case-insensitive map of normalized ZIP paths -> exact archive entry names.
    let mut zip_entries: HashMap<String, String> = HashMap::new();
    for res in archive.file_names() {
        if let Ok(cow) = res {
            let exact = cow.into_owned();
            let norm = normalize_3mf_path(&exact);
            zip_entries.insert(norm, exact);
        }
    }

    let root_norm = if zip_entries.contains_key("3d/3dmodel.model") {
        "3d/3dmodel.model".to_string()
    } else {
        zip_entries
            .keys()
            .find(|k| k.ends_with(".model"))
            .cloned()
            .ok_or_else(|| anyhow!("no .model XML file found inside .3mf archive"))?
    };

    let mut model_cache: HashMap<String, ThreeMfModelFile> = HashMap::new();
    load_3mf_model_file(&mut archive, &zip_entries, &root_norm, &mut model_cache)?;

    let root_model = model_cache
        .get(&root_norm)
        .ok_or_else(|| anyhow!("failed to load root 3MF model"))?;
    let unit_scale = root_model.unit_scale;
    let items: Vec<ThreeMfComponentRef> = if !root_model.build_items.is_empty() {
        root_model.build_items.clone()
    } else {
        let mut fallback: Vec<ThreeMfComponentRef> = root_model
            .objects
            .keys()
            .copied()
            .map(|id| ThreeMfComponentRef {
                object_id: id,
                external_path: None,
                transform: DMat4::IDENTITY,
            })
            .collect();
        fallback.sort_by_key(|c| c.object_id);
        fallback
    };

    let finishes = FinishTable::builtin();
    let mut solids: Vec<SolidMesh> = Vec::new();
    let scale_mat = DMat4::from_scale(DVec3::splat(unit_scale));

    for item in items {
        let target_path = item
            .external_path
            .as_deref()
            .map(normalize_3mf_path)
            .unwrap_or_else(|| root_norm.clone());
        resolve_3mf_object(
            &mut archive,
            &zip_entries,
            &mut model_cache,
            &target_path,
            item.object_id,
            scale_mat * item.transform,
            None,
            0,
            &finishes,
            &mut solids,
        )?;
    }

    if solids.is_empty() {
        bail!("3MF file contains no renderable mesh objects");
    }

    Ok(finalize_scene(model_key, sha256, solids))
}

fn normalize_3mf_path(p: &str) -> String {
    p.trim().trim_start_matches('/').to_ascii_lowercase()
}

fn load_3mf_model_file<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    zip_entries: &HashMap<String, String>,
    norm_path: &str,
    cache: &mut HashMap<String, ThreeMfModelFile>,
) -> Result<()> {
    if cache.contains_key(norm_path) {
        return Ok(());
    }
    let exact_name = zip_entries
        .get(norm_path)
        .ok_or_else(|| anyhow!("referenced 3MF model '{norm_path}' not found in archive"))?;
    let mut entry = archive
        .by_name(exact_name)
        .with_context(|| format!("failed to open '{exact_name}' in 3MF archive"))?;
    let mut xml_text = String::new();
    entry
        .read_to_string(&mut xml_text)
        .with_context(|| format!("failed to read UTF-8 XML from '{exact_name}'"))?;

    let doc = roxmltree::Document::parse(&xml_text)
        .with_context(|| format!("invalid XML in 3MF entry '{exact_name}'"))?;
    let root = doc.root_element();

    let unit_scale = match root
        .attribute("unit")
        .unwrap_or("millimeter")
        .to_ascii_lowercase()
        .as_str()
    {
        "micron" => 0.001,
        "millimeter" => 1.0,
        "centimeter" => 10.0,
        "meter" => 1000.0,
        "inch" => 25.4,
        "foot" => 304.8,
        _ => 1.0,
    };

    // Parse material / color palettes (<basematerials> and <colorgroup>).
    let mut palettes: HashMap<u32, Vec<[f32; 4]>> = HashMap::new();
    let mut objects: HashMap<u32, ThreeMfObject> = HashMap::new();
    let mut build_items: Vec<ThreeMfComponentRef> = Vec::new();

    for node in root.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "basematerials" => {
                if let Some(pid) = node.attribute("id").and_then(|s| s.parse::<u32>().ok()) {
                    let mut list = Vec::new();
                    for child in node.children().filter(|c| c.is_element()) {
                        if child.tag_name().name() == "base" {
                            let c = child
                                .attribute("displaycolor")
                                .and_then(parse_hex_color_linear)
                                .unwrap_or(DEFAULT_SOLID_COLOR);
                            list.push(c);
                        }
                    }
                    palettes.insert(pid, list);
                }
            }
            "colorgroup" => {
                if let Some(pid) = node.attribute("id").and_then(|s| s.parse::<u32>().ok()) {
                    let mut list = Vec::new();
                    for child in node.children().filter(|c| c.is_element()) {
                        if child.tag_name().name() == "color" {
                            let c = child
                                .attribute("color")
                                .and_then(parse_hex_color_linear)
                                .unwrap_or(DEFAULT_SOLID_COLOR);
                            list.push(c);
                        }
                    }
                    palettes.insert(pid, list);
                }
            }
            _ => {}
        }
    }

    for node in root.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "object" => {
                let Some(id) = node.attribute("id").and_then(|s| s.parse::<u32>().ok()) else {
                    continue;
                };
                let name = node
                    .attribute("name")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let obj_pid = node.attribute("pid").and_then(|s| s.parse::<u32>().ok());
                let obj_pindex = node
                    .attribute("pindex")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                let obj_color = obj_pid
                    .and_then(|pid| palettes.get(&pid))
                    .and_then(|pal| pal.get(obj_pindex))
                    .copied();

                if let Some(mesh_node) = node
                    .children()
                    .find(|c| c.is_element() && c.tag_name().name() == "mesh")
                {
                    let mut positions = Vec::new();
                    let mut indices = Vec::new();
                    let mut tri_color: Option<[f32; 4]> = obj_color;

                    if let Some(verts_node) = mesh_node
                        .children()
                        .find(|c| c.is_element() && c.tag_name().name() == "vertices")
                    {
                        for v in verts_node
                            .children()
                            .filter(|c| c.is_element() && c.tag_name().name() == "vertex")
                        {
                            let x: f32 = v
                                .attribute("x")
                                .ok_or_else(|| anyhow!("3MF vertex missing x"))?
                                .parse()
                                .context("invalid 3MF vertex x")?;
                            let y: f32 = v
                                .attribute("y")
                                .ok_or_else(|| anyhow!("3MF vertex missing y"))?
                                .parse()
                                .context("invalid 3MF vertex y")?;
                            let z: f32 = v
                                .attribute("z")
                                .ok_or_else(|| anyhow!("3MF vertex missing z"))?
                                .parse()
                                .context("invalid 3MF vertex z")?;
                            if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                                bail!("non-finite 3MF vertex coordinate");
                            }
                            positions.push([x, y, z]);
                        }
                    }

                    if let Some(tris_node) = mesh_node
                        .children()
                        .find(|c| c.is_element() && c.tag_name().name() == "triangles")
                    {
                        for t in tris_node
                            .children()
                            .filter(|c| c.is_element() && c.tag_name().name() == "triangle")
                        {
                            let v1: u32 = t
                                .attribute("v1")
                                .ok_or_else(|| anyhow!("3MF triangle missing v1"))?
                                .parse()
                                .context("invalid 3MF v1")?;
                            let v2: u32 = t
                                .attribute("v2")
                                .ok_or_else(|| anyhow!("3MF triangle missing v2"))?
                                .parse()
                                .context("invalid 3MF v2")?;
                            let v3: u32 = t
                                .attribute("v3")
                                .ok_or_else(|| anyhow!("3MF triangle missing v3"))?
                                .parse()
                                .context("invalid 3MF v3")?;
                            if (v1 as usize) >= positions.len()
                                || (v2 as usize) >= positions.len()
                                || (v3 as usize) >= positions.len()
                            {
                                bail!(
                                    "3MF triangle ({v1}, {v2}, {v3}) out of bounds for {} vertices",
                                    positions.len()
                                );
                            }
                            indices.extend_from_slice(&[v1, v2, v3]);

                            if tri_color.is_none() {
                                let pid = t
                                    .attribute("pid")
                                    .and_then(|s| s.parse::<u32>().ok())
                                    .or(obj_pid);
                                let p1 = t
                                    .attribute("p1")
                                    .and_then(|s| s.parse::<usize>().ok())
                                    .unwrap_or(0);
                                if let Some(c) = pid
                                    .and_then(|p| palettes.get(&p))
                                    .and_then(|pal| pal.get(p1))
                                    .copied()
                                {
                                    tri_color = Some(c);
                                }
                            }
                        }
                    }

                    objects.insert(
                        id,
                        ThreeMfObject {
                            id,
                            name,
                            kind: ThreeMfObjectKind::Mesh(ThreeMfMeshData {
                                positions,
                                indices,
                                color: tri_color,
                            }),
                        },
                    );
                } else if let Some(comps_node) = node
                    .children()
                    .find(|c| c.is_element() && c.tag_name().name() == "components")
                {
                    let mut comps = Vec::new();
                    for c in comps_node
                        .children()
                        .filter(|n| n.is_element() && n.tag_name().name() == "component")
                    {
                        let Some(cid) = c.attribute("objectid").and_then(|s| s.parse::<u32>().ok())
                        else {
                            continue;
                        };
                        let ext_path = find_3mf_path_attr(&c);
                        let transform = match c.attribute("transform") {
                            Some(ts) => parse_3mf_transform(ts)?,
                            None => DMat4::IDENTITY,
                        };
                        comps.push(ThreeMfComponentRef {
                            object_id: cid,
                            external_path: ext_path,
                            transform,
                        });
                    }
                    objects.insert(
                        id,
                        ThreeMfObject {
                            id,
                            name,
                            kind: ThreeMfObjectKind::Components(comps),
                        },
                    );
                }
            }
            "build" => {
                for item in node
                    .children()
                    .filter(|c| c.is_element() && c.tag_name().name() == "item")
                {
                    let Some(oid) = item
                        .attribute("objectid")
                        .and_then(|s| s.parse::<u32>().ok())
                    else {
                        continue;
                    };
                    let ext_path = find_3mf_path_attr(&item);
                    let transform = match item.attribute("transform") {
                        Some(ts) => parse_3mf_transform(ts)?,
                        None => DMat4::IDENTITY,
                    };
                    build_items.push(ThreeMfComponentRef {
                        object_id: oid,
                        external_path: ext_path,
                        transform,
                    });
                }
            }
            _ => {}
        }
    }

    cache.insert(
        norm_path.to_string(),
        ThreeMfModelFile {
            unit_scale,
            objects,
            build_items,
        },
    );
    Ok(())
}

fn find_3mf_path_attr(node: &roxmltree::Node<'_, '_>) -> Option<String> {
    if let Some(p) = node.attribute((
        "http://schemas.microsoft.com/3dmanufacturing/production/2015/06",
        "path",
    )) {
        return Some(p.to_string());
    }
    for attr in node.attributes() {
        if attr.name() == "path" {
            return Some(attr.value().to_string());
        }
    }
    None
}

/// Parse 3MF 12-float affine matrix (row-vector convention `[x y z 1] * M`) into column-vector `DMat4`.
fn parse_3mf_transform(text: &str) -> Result<DMat4> {
    let vals: Vec<f64> = text
        .split_whitespace()
        .map(|s| s.parse::<f64>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("invalid 3MF transform '{text}'"))?;
    if vals.len() != 12 {
        bail!(
            "3MF transform must have 12 numbers, got {}",
            vals.len()
        );
    }
    if !vals.iter().all(|v| v.is_finite()) {
        bail!("3MF transform contains non-finite value");
    }
    Ok(DMat4::from_cols(
        DVec4::new(vals[0], vals[1], vals[2], 0.0),
        DVec4::new(vals[3], vals[4], vals[5], 0.0),
        DVec4::new(vals[6], vals[7], vals[8], 0.0),
        DVec4::new(vals[9], vals[10], vals[11], 1.0),
    ))
}

#[allow(clippy::too_many_arguments)]
fn resolve_3mf_object<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    zip_entries: &HashMap<String, String>,
    model_cache: &mut HashMap<String, ThreeMfModelFile>,
    model_path: &str,
    object_id: u32,
    world_xform: DMat4,
    parent_name: Option<&str>,
    depth: usize,
    finishes: &FinishTable,
    out_solids: &mut Vec<SolidMesh>,
) -> Result<()> {
    if depth > 64 {
        bail!("3MF component nesting exceeded maximum depth (possible cycle)");
    }
    load_3mf_model_file(archive, zip_entries, model_path, model_cache)?;
    let obj = model_cache
        .get(model_path)
        .and_then(|m| m.objects.get(&object_id))
        .cloned()
        .ok_or_else(|| anyhow!("3MF object id {object_id} not found in '{model_path}'"))?;

    let effective_name = obj
        .name
        .as_deref()
        .or(parent_name)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("object-{}", obj.id));

    match obj.kind {
        ThreeMfObjectKind::Mesh(mesh) => {
            if mesh.indices.is_empty() {
                return Ok(());
            }
            let (positions, normals, mut indices) =
                build_creased_mesh(&mesh.positions, &mesh.indices, DEFAULT_CREASE_DEG);
            if indices.is_empty() {
                return Ok(());
            }
            if DMat3::from_mat4(world_xform).determinant() < 0.0 {
                for tri in indices.chunks_exact_mut(3) {
                    tri.swap(1, 2);
                }
            }
            let color = mesh.color.unwrap_or(DEFAULT_SOLID_COLOR);
            let finish = finishes.lookup([color[0], color[1], color[2]]);
            out_solids.push(SolidMesh {
                id: effective_name.clone(),
                body_name: body_name_of(&effective_name).to_string(),
                name: effective_name,
                material_id: None,
                color,
                finish,
                transform: world_xform,
                positions,
                normals,
                indices,
                faces: Vec::new(),
                face_sources: None,
                features: Vec::new(),
                bounds: Aabb::empty(),
                source_file: None,
            });
        }
        ThreeMfObjectKind::Components(comps) => {
            for comp in comps {
                let next_path = comp
                    .external_path
                    .as_deref()
                    .map(normalize_3mf_path)
                    .unwrap_or_else(|| model_path.to_string());
                resolve_3mf_object(
                    archive,
                    zip_entries,
                    model_cache,
                    &next_path,
                    comp.object_id,
                    world_xform * comp.transform,
                    Some(&effective_name),
                    depth + 1,
                    finishes,
                    out_solids,
                )?;
            }
        }
    }
    Ok(())
}

// ============================================================================
// STEP / STP (Sibling `.step.mesh` fast path + Pure-Rust ISO-10303-21 fallback)
// ============================================================================

fn load_step(path: &Path, project_root: Option<&Path>) -> Result<Scene> {
    // Fast path: if a sibling `<stem>.step.mesh` exists, load it directly for full B-rep fidelity!
    if let (Some(parent), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) {
        let sibling = parent.join(format!("{stem}.step.mesh"));
        if sibling.is_file() {
            return load_step_mesh(&sibling, project_root);
        }
    }
    let bytes =
        fs::read(path).with_context(|| format!("failed to read STEP file {}", path.display()))?;
    parse_step_ascii(&bytes, &model_key_from_path(path))
}

#[derive(Debug, Clone)]
enum StepVal {
    Ref(u64),
    Num(f64),
    Str(String),
    Enum(String),
    List(Vec<StepVal>),
    Null,
}

impl StepVal {
    fn as_ref(&self) -> Option<u64> {
        match self {
            Self::Ref(id) => Some(*id),
            _ => None,
        }
    }
    fn as_num(&self) -> Option<f64> {
        match self {
            Self::Num(v) => Some(*v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Enum(s) => {
                if s.eq_ignore_ascii_case("T") {
                    Some(true)
                } else if s.eq_ignore_ascii_case("F") {
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
    fn as_list(&self) -> Option<&[StepVal]> {
        match self {
            Self::List(l) => Some(l.as_slice()),
            _ => None,
        }
    }
}

/// Pure-Rust ISO-10303-21 STEP ASCII parser supporting `TRIANGULATED_FACE`,
/// `POLY_LOOP` faceted B-reps, and `ADVANCED_FACE` (`EDGE_LOOP` / `CIRCLE` / `LINE`) B-reps.
pub fn parse_step_ascii(bytes: &[u8], model_key: &str) -> Result<Scene> {
    let sha256 = sha256_hex(bytes);
    let raw_text = String::from_utf8_lossy(bytes);
    let stripped = strip_step_comments(&raw_text);

    let data_section = if let Some(pos) = stripped.find("DATA;") {
        let rest = &stripped[pos + 5..];
        let end = rest.find("ENDSEC;").unwrap_or(rest.len());
        &rest[..end]
    } else {
        stripped.as_str()
    };

    let statements = split_step_statements(data_section);
    let mut unit_scale = 1.0f64; // mm default

    let mut points: HashMap<u64, DVec3> = HashMap::new();
    let mut directions: HashMap<u64, DVec3> = HashMap::new();
    let mut vertices: HashMap<u64, u64> = HashMap::new();
    let mut axis2s: HashMap<u64, (u64, Option<u64>, Option<u64>)> = HashMap::new();
    let mut circles: HashMap<u64, (u64, f64)> = HashMap::new();
    let mut edge_curves: HashMap<u64, (u64, u64, u64, bool)> = HashMap::new();
    let mut oriented_edges: HashMap<u64, (u64, bool)> = HashMap::new();
    let mut edge_loops: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut poly_loops: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut face_bounds: HashMap<u64, (u64, bool, bool)> = HashMap::new(); // (loop_id, orient, is_outer)
    let mut adv_faces: HashMap<u64, (Vec<u64>, bool)> = HashMap::new();
    let mut coord_lists: HashMap<u64, Vec<DVec3>> = HashMap::new();
    let mut tri_faces: HashMap<u64, (u64, Vec<[u32; 3]>)> = HashMap::new();
    let mut shells: HashMap<u64, (String, Vec<u64>)> = HashMap::new();
    let mut breps: Vec<(String, u64, u64)> = Vec::new(); // (name, shell_id, brep_entity_id)

    let mut colours: HashMap<u64, [f32; 4]> = HashMap::new();
    let mut fill_area_colours: HashMap<u64, u64> = HashMap::new();
    let mut surface_fills: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut surface_usages: HashMap<u64, u64> = HashMap::new();
    let mut style_assignments: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut styled_items: HashMap<u64, Vec<u64>> = HashMap::new();

    for stmt in statements {
        let s = stmt.trim();
        if !s.starts_with('#') {
            continue;
        }
        let Some(eq_pos) = s.find('=') else {
            continue;
        };
        let Ok(id) = s[1..eq_pos].trim().parse::<u64>() else {
            continue;
        };
        let rhs = s[eq_pos + 1..].trim();

        // Check length unit inside complex SI_UNIT / CONVERSION_BASED_UNIT declarations.
        if rhs.contains("SI_UNIT") && rhs.contains("METRE") {
            if rhs.contains(".MILLI.") {
                unit_scale = 1.0;
            } else if rhs.contains(".CENTI.") {
                unit_scale = 10.0;
            } else if rhs.contains(".MICRO.") {
                unit_scale = 0.001;
            } else {
                unit_scale = 1000.0;
            }
        } else if rhs.contains("CONVERSION_BASED_UNIT") && rhs.to_ascii_uppercase().contains("INCH")
        {
            unit_scale = 25.4;
        }

        let Some(open_paren) = rhs.find('(') else {
            continue;
        };
        let entity_name = rhs[..open_paren].trim().to_ascii_uppercase();
        if entity_name.is_empty() {
            continue;
        }
        let Some(close_paren) = rhs.rfind(')') else {
            continue;
        };
        if close_paren <= open_paren {
            continue;
        }
        let args = parse_step_args(&rhs[open_paren + 1..close_paren]);

        match entity_name.as_str() {
            "CARTESIAN_POINT" => {
                if let Some(coords) = args.get(1).and_then(StepVal::as_list) {
                    if coords.len() >= 3 {
                        if let (Some(x), Some(y), Some(z)) =
                            (coords[0].as_num(), coords[1].as_num(), coords[2].as_num())
                        {
                            if x.is_finite() && y.is_finite() && z.is_finite() {
                                points.insert(id, DVec3::new(x, y, z));
                            }
                        }
                    }
                }
            }
            "DIRECTION" => {
                if let Some(coords) = args.get(1).and_then(StepVal::as_list) {
                    if coords.len() >= 3 {
                        if let (Some(x), Some(y), Some(z)) =
                            (coords[0].as_num(), coords[1].as_num(), coords[2].as_num())
                        {
                            let v = DVec3::new(x, y, z);
                            let l = v.length();
                            if l > 1e-12 && v.is_finite() {
                                directions.insert(id, v / l);
                            }
                        }
                    }
                }
            }
            "VERTEX_POINT" => {
                if let Some(pt_id) = args.get(1).and_then(StepVal::as_ref) {
                    vertices.insert(id, pt_id);
                }
            }
            "AXIS2_PLACEMENT_3D" => {
                if let Some(orig) = args.get(1).and_then(StepVal::as_ref) {
                    let axis = args.get(2).and_then(StepVal::as_ref);
                    let ref_d = args.get(3).and_then(StepVal::as_ref);
                    axis2s.insert(id, (orig, axis, ref_d));
                }
            }
            "CIRCLE" => {
                if let (Some(ax), Some(r)) = (
                    args.get(1).and_then(StepVal::as_ref),
                    args.get(2).and_then(StepVal::as_num),
                ) {
                    if r.is_finite() && r > 0.0 {
                        circles.insert(id, (ax, r));
                    }
                }
            }
            "EDGE_CURVE" => {
                if let (Some(vs), Some(ve), Some(geom)) = (
                    args.get(1).and_then(StepVal::as_ref),
                    args.get(2).and_then(StepVal::as_ref),
                    args.get(3).and_then(StepVal::as_ref),
                ) {
                    let sense = args.get(4).and_then(StepVal::as_bool).unwrap_or(true);
                    edge_curves.insert(id, (vs, ve, geom, sense));
                }
            }
            "ORIENTED_EDGE" => {
                if let Some(ec) = args.get(3).and_then(StepVal::as_ref) {
                    let orient = args.get(4).and_then(StepVal::as_bool).unwrap_or(true);
                    oriented_edges.insert(id, (ec, orient));
                }
            }
            "EDGE_LOOP" => {
                if let Some(list) = args.get(1).and_then(StepVal::as_list) {
                    let refs: Vec<u64> = list.iter().filter_map(StepVal::as_ref).collect();
                    if !refs.is_empty() {
                        edge_loops.insert(id, refs);
                    }
                }
            }
            "POLY_LOOP" => {
                if let Some(list) = args.get(1).and_then(StepVal::as_list) {
                    let refs: Vec<u64> = list.iter().filter_map(StepVal::as_ref).collect();
                    if refs.len() >= 3 {
                        poly_loops.insert(id, refs);
                    }
                }
            }
            "FACE_OUTER_BOUND" | "FACE_BOUND" => {
                if let Some(loop_id) = args.get(1).and_then(StepVal::as_ref) {
                    let orient = args.get(2).and_then(StepVal::as_bool).unwrap_or(true);
                    let is_outer = entity_name == "FACE_OUTER_BOUND";
                    face_bounds.insert(id, (loop_id, orient, is_outer));
                }
            }
            "ADVANCED_FACE" | "FACE_SURFACE" => {
                if let Some(list) = args.get(1).and_then(StepVal::as_list) {
                    let refs: Vec<u64> = list.iter().filter_map(StepVal::as_ref).collect();
                    let sense = args.get(3).and_then(StepVal::as_bool).unwrap_or(true);
                    if !refs.is_empty() {
                        adv_faces.insert(id, (refs, sense));
                    }
                }
            }
            "COORDINATES_LIST" => {
                // COORDINATES_LIST(name, npoints, ((x,y,z), ...))
                if let Some(pts_list) = args
                    .get(2)
                    .or_else(|| args.get(1))
                    .and_then(StepVal::as_list)
                {
                    let mut list = Vec::with_capacity(pts_list.len());
                    for item in pts_list {
                        if let Some(c) = item.as_list() {
                            if c.len() >= 3 {
                                if let (Some(x), Some(y), Some(z)) =
                                    (c[0].as_num(), c[1].as_num(), c[2].as_num())
                                {
                                    if x.is_finite() && y.is_finite() && z.is_finite() {
                                        list.push(DVec3::new(x, y, z));
                                    }
                                }
                            }
                        }
                    }
                    if !list.is_empty() {
                        coord_lists.insert(id, list);
                    }
                }
            }
            "TRIANGULATED_FACE" => {
                // TRIANGULATED_FACE(name, #coord_list, pnmax, normals, geometric_link, pnindex, triangles)
                if let Some(coord_ref) = args.get(1).and_then(StepVal::as_ref) {
                    // Triangles list is typically the last list of 3-integer tuples.
                    let mut tris = Vec::new();
                    for arg in args.iter().rev() {
                        if let Some(list) = arg.as_list() {
                            let mut parsed = Vec::new();
                            for t in list {
                                if let Some(triple) = t.as_list() {
                                    if triple.len() == 3 {
                                        if let (Some(a), Some(b), Some(c)) = (
                                            triple[0].as_num(),
                                            triple[1].as_num(),
                                            triple[2].as_num(),
                                        ) {
                                            if a >= 1.0 && b >= 1.0 && c >= 1.0 {
                                                parsed.push([
                                                    (a as u32) - 1,
                                                    (b as u32) - 1,
                                                    (c as u32) - 1,
                                                ]);
                                            }
                                        }
                                    }
                                }
                            }
                            if !parsed.is_empty() {
                                tris = parsed;
                                break;
                            }
                        }
                    }
                    if !tris.is_empty() {
                        tri_faces.insert(id, (coord_ref, tris));
                    }
                }
            }
            "CLOSED_SHELL" | "OPEN_SHELL" => {
                let name = args
                    .first()
                    .and_then(StepVal::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(list) = args.get(1).and_then(StepVal::as_list) {
                    let refs: Vec<u64> = list.iter().filter_map(StepVal::as_ref).collect();
                    if !refs.is_empty() {
                        shells.insert(id, (name, refs));
                    }
                }
            }
            "MANIFOLD_SOLID_BREP" | "FACETED_BREP" | "BREP_WITH_VOIDS" => {
                let name = args
                    .first()
                    .and_then(StepVal::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(shell_id) = args.get(1).and_then(StepVal::as_ref) {
                    breps.push((name, shell_id, id));
                }
            }
            "COLOUR_RGB" => {
                if let (Some(r), Some(g), Some(b)) = (
                    args.get(1).and_then(StepVal::as_num),
                    args.get(2).and_then(StepVal::as_num),
                    args.get(3).and_then(StepVal::as_num),
                ) {
                    colours.insert(
                        id,
                        [
                            (r as f32).clamp(0.0, 1.0),
                            (g as f32).clamp(0.0, 1.0),
                            (b as f32).clamp(0.0, 1.0),
                            1.0,
                        ],
                    );
                }
            }
            "FILL_AREA_STYLE_COLOUR" => {
                if let Some(cid) = args.get(1).and_then(StepVal::as_ref) {
                    fill_area_colours.insert(id, cid);
                }
            }
            "FILL_AREA_STYLE" => {
                if let Some(list) = args.get(1).and_then(StepVal::as_list) {
                    surface_fills.insert(id, list.iter().filter_map(StepVal::as_ref).collect());
                }
            }
            "SURFACE_STYLE_FILL_AREA" => {
                if let Some(fid) = args.first().and_then(StepVal::as_ref) {
                    surface_fills.insert(id, vec![fid]);
                }
            }
            "SURFACE_SIDE_STYLE" => {
                if let Some(list) = args.get(1).and_then(StepVal::as_list) {
                    surface_fills.insert(id, list.iter().filter_map(StepVal::as_ref).collect());
                }
            }
            "SURFACE_STYLE_USAGE" => {
                if let Some(sid) = args.get(1).and_then(StepVal::as_ref) {
                    surface_usages.insert(id, sid);
                }
            }
            "PRESENTATION_STYLE_ASSIGNMENT" => {
                if let Some(list) = args.first().and_then(StepVal::as_list) {
                    style_assignments.insert(id, list.iter().filter_map(StepVal::as_ref).collect());
                }
            }
            "STYLED_ITEM" => {
                if let (Some(styles), Some(item_id)) = (
                    args.get(1).and_then(StepVal::as_list),
                    args.get(2).and_then(StepVal::as_ref),
                ) {
                    styled_items
                        .entry(item_id)
                        .or_default()
                        .extend(styles.iter().filter_map(StepVal::as_ref));
                }
            }
            _ => {}
        }
    }

    let resolve_item_color = |item_id: u64| -> Option<[f32; 4]> {
        let mut queue: Vec<u64> = styled_items.get(&item_id)?.clone();
        let mut seen: HashSet<u64> = HashSet::new();
        while let Some(cur) = queue.pop() {
            if !seen.insert(cur) {
                continue;
            }
            if let Some(&c) = colours.get(&cur) {
                return Some(c);
            }
            if let Some(&next) = fill_area_colours.get(&cur) {
                queue.push(next);
            }
            if let Some(&next) = surface_usages.get(&cur) {
                queue.push(next);
            }
            if let Some(list) = surface_fills.get(&cur) {
                queue.extend_from_slice(list);
            }
            if let Some(list) = style_assignments.get(&cur) {
                queue.extend_from_slice(list);
            }
        }
        None
    };

    let sample_loop = |loop_id: u64| -> Vec<DVec3> {
        if let Some(pt_ids) = poly_loops.get(&loop_id) {
            return pt_ids
                .iter()
                .filter_map(|pid| points.get(pid).copied())
                .map(|p| p * unit_scale)
                .collect();
        }
        let Some(oe_ids) = edge_loops.get(&loop_id) else {
            return Vec::new();
        };
        let mut poly: Vec<DVec3> = Vec::new();
        for &oe_id in oe_ids {
            let Some(&(ec_id, oe_orient)) = oriented_edges.get(&oe_id) else {
                continue;
            };
            let Some(&(vs_id, ve_id, geom_id, ec_sense)) = edge_curves.get(&ec_id) else {
                continue;
            };
            let Some(p_start) = vertices.get(&vs_id).and_then(|pid| points.get(pid)).copied()
            else {
                continue;
            };
            let Some(p_end) = vertices.get(&ve_id).and_then(|pid| points.get(pid)).copied() else {
                continue;
            };
            let forward = oe_orient == ec_sense;
            let (a, b) = if oe_orient {
                (p_start, p_end)
            } else {
                (p_end, p_start)
            };

            if let Some(&(ax_id, radius)) = circles.get(&geom_id) {
                if let Some(&(orig_id, axis_id, ref_id)) = axis2s.get(&ax_id) {
                    if let Some(&center) = points.get(&orig_id) {
                        let z_ax = axis_id
                            .and_then(|d| directions.get(&d).copied())
                            .unwrap_or(DVec3::Z);
                        let x_ax = ref_id
                            .and_then(|d| directions.get(&d).copied())
                            .unwrap_or_else(|| {
                                let helper = if z_ax.z.abs() < 0.9 {
                                    DVec3::Z
                                } else {
                                    DVec3::X
                                };
                                helper.cross(z_ax).normalize_or_zero()
                            });
                        let y_ax = z_ax.cross(x_ax).normalize_or_zero();
                        let va = a - center;
                        let vb = b - center;
                        let ang_a = va.dot(y_ax).atan2(va.dot(x_ax));
                        let ang_b = vb.dot(y_ax).atan2(vb.dot(x_ax));
                        let mut delta = ang_b - ang_a;
                        if (a - b).length_squared() < 1e-10 {
                            delta = if forward {
                                std::f64::consts::TAU
                            } else {
                                -std::f64::consts::TAU
                            };
                        } else if forward {
                            while delta <= 0.0 {
                                delta += std::f64::consts::TAU;
                            }
                        } else {
                            while delta >= 0.0 {
                                delta -= std::f64::consts::TAU;
                            }
                        }
                        let segs = ((delta.abs() / std::f64::consts::TAU) * 24.0)
                            .ceil()
                            .clamp(4.0, 24.0) as usize;
                        for s in 0..segs {
                            let t = s as f64 / segs as f64;
                            let ang = ang_a + delta * t;
                            let pt = (center + (x_ax * ang.cos() + y_ax * ang.sin()) * radius)
                                * unit_scale;
                            if poly
                                .last()
                                .is_none_or(|prev| (*prev - pt).length_squared() > 1e-10)
                            {
                                poly.push(pt);
                            }
                        }
                        continue;
                    }
                }
            }

            let pt = a * unit_scale;
            if poly
                .last()
                .is_none_or(|prev| (*prev - pt).length_squared() > 1e-10)
            {
                poly.push(pt);
            }
        }
        // Drop closing duplicate if equal to first point.
        if poly.len() > 2 && (poly[0] - *poly.last().unwrap()).length_squared() < 1e-10 {
            poly.pop();
        }
        poly
    };

    let build_solid_from_faces = |name: String, face_ids: &[u64], color: [f32; 4]| -> Option<SolidMesh> {
        let mut raw_pos: Vec<[f32; 3]> = Vec::new();
        let mut raw_nrm: Vec<[f32; 3]> = Vec::new();
        let mut raw_idx: Vec<u32> = Vec::new();
        let mut faces_ranges: Vec<[u32; 2]> = Vec::new();

        for &fid in face_ids {
            if let Some((coord_id, tris)) = tri_faces.get(&fid) {
                if let Some(coords) = coord_lists.get(coord_id) {
                    let first_tri = (raw_idx.len() / 3) as u32;
                    for &[a, b, c] in tris {
                        if (a as usize) >= coords.len()
                            || (b as usize) >= coords.len()
                            || (c as usize) >= coords.len()
                        {
                            continue;
                        }
                        let p0 = coords[a as usize] * unit_scale;
                        let p1 = coords[b as usize] * unit_scale;
                        let p2 = coords[c as usize] * unit_scale;
                        let n = (p1 - p0).cross(p2 - p0).normalize_or_zero();
                        let nf = [n.x as f32, n.y as f32, n.z as f32];
                        let base = raw_pos.len() as u32;
                        raw_pos.push([p0.x as f32, p0.y as f32, p0.z as f32]);
                        raw_pos.push([p1.x as f32, p1.y as f32, p1.z as f32]);
                        raw_pos.push([p2.x as f32, p2.y as f32, p2.z as f32]);
                        raw_nrm.extend_from_slice(&[nf, nf, nf]);
                        raw_idx.extend_from_slice(&[base, base + 1, base + 2]);
                    }
                    let new_tri_cnt = (raw_idx.len() / 3) as u32;
                    if new_tri_cnt > first_tri {
                        faces_ranges.push([first_tri, new_tri_cnt - 1]);
                    }
                }
                continue;
            }

            let Some((bound_ids, face_sense)) = adv_faces.get(&fid) else {
                continue;
            };
            // Prefer outer bound; fall back to first bound.
            let chosen_bound = bound_ids
                .iter()
                .filter_map(|bid| face_bounds.get(bid).map(|b| (*bid, *b)))
                .find(|(_, (_, _, is_outer))| *is_outer)
                .or_else(|| {
                    bound_ids
                        .iter()
                        .filter_map(|bid| face_bounds.get(bid).map(|b| (*bid, *b)))
                        .next()
                });
            let Some((_, (loop_id, bound_orient, _))) = chosen_bound else {
                continue;
            };
            let mut poly = sample_loop(loop_id);
            if poly.len() < 3 {
                continue;
            }
            if !bound_orient {
                poly.reverse();
            }
            let mut tris = ear_clip_polygon_3d(&poly);
            if !face_sense {
                for t in &mut tris {
                    t.swap(1, 2);
                }
            }
            if tris.is_empty() {
                continue;
            }
            let first_tri = (raw_idx.len() / 3) as u32;
            let n = newell_normal(&poly);
            let n = if *face_sense { n } else { -n };
            let nf = [n.x as f32, n.y as f32, n.z as f32];
            let base = raw_pos.len() as u32;
            for p in &poly {
                raw_pos.push([p.x as f32, p.y as f32, p.z as f32]);
                raw_nrm.push(nf);
            }
            for [a, b, c] in tris {
                raw_idx.extend_from_slice(&[base + a as u32, base + b as u32, base + c as u32]);
            }
            let new_tri_cnt = (raw_idx.len() / 3) as u32;
            if new_tri_cnt > first_tri {
                faces_ranges.push([first_tri, new_tri_cnt - 1]);
            }
        }

        if raw_idx.is_empty() {
            return None;
        }
        let finishes = FinishTable::builtin();
        Some(SolidMesh {
            id: name.clone(),
            body_name: body_name_of(&name).to_string(),
            name,
            material_id: None,
            color,
            finish: finishes.lookup([color[0], color[1], color[2]]),
            transform: DMat4::IDENTITY,
            positions: raw_pos,
            normals: raw_nrm,
            indices: raw_idx,
            faces: faces_ranges,
            face_sources: None,
            features: Vec::new(),
            bounds: Aabb::empty(),
            source_file: None,
        })
    };

    let mut solids: Vec<SolidMesh> = Vec::new();
    let mut used_faces: HashSet<u64> = HashSet::new();

    for (idx, (brep_name, shell_id, brep_id)) in breps.iter().enumerate() {
        if let Some((shell_name, face_ids)) = shells.get(shell_id) {
            for &fid in face_ids {
                used_faces.insert(fid);
            }
            let name = if !brep_name.is_empty() {
                brep_name.clone()
            } else if !shell_name.is_empty() {
                shell_name.clone()
            } else if breps.len() == 1 {
                model_key.to_string()
            } else {
                format!("{model_key}/{}", idx + 1)
            };
            let color = resolve_item_color(*brep_id)
                .or_else(|| resolve_item_color(*shell_id))
                .unwrap_or(DEFAULT_SOLID_COLOR);
            if let Some(s) = build_solid_from_faces(name, face_ids, color) {
                solids.push(s);
            }
        }
    }

    // Any remaining shells not referenced by a MANIFOLD_SOLID_BREP.
    let mut remaining_shell_ids: Vec<u64> = shells.keys().copied().collect();
    remaining_shell_ids.sort_unstable();
    for sid in remaining_shell_ids {
        let (shell_name, face_ids) = &shells[&sid];
        let unused: Vec<u64> = face_ids
            .iter()
            .copied()
            .filter(|fid| !used_faces.contains(fid))
            .collect();
        if unused.is_empty() {
            continue;
        }
        for &fid in &unused {
            used_faces.insert(fid);
        }
        let name = if !shell_name.is_empty() {
            shell_name.clone()
        } else {
            format!("{model_key}-shell-{sid}")
        };
        let color = resolve_item_color(sid).unwrap_or(DEFAULT_SOLID_COLOR);
        if let Some(s) = build_solid_from_faces(name, &unused, color) {
            solids.push(s);
        }
    }

    // Loose faces (TRIANGULATED_FACE or ADVANCED_FACE outside any shell).
    let mut loose_faces: Vec<u64> = tri_faces
        .keys()
        .chain(adv_faces.keys())
        .copied()
        .filter(|fid| !used_faces.contains(fid))
        .collect();
    loose_faces.sort_unstable();
    loose_faces.dedup();
    if !loose_faces.is_empty() {
        let color = loose_faces
            .iter()
            .find_map(|&fid| resolve_item_color(fid))
            .unwrap_or(DEFAULT_SOLID_COLOR);
        if let Some(s) = build_solid_from_faces(model_key.to_string(), &loose_faces, color) {
            solids.push(s);
        }
    }

    if solids.is_empty() {
        bail!(
            "STEP file '{}' contains no triangulatable faces (no sibling .step.mesh and no TRIANGULATED_FACE / POLY_LOOP / ADVANCED_FACE loops found)",
            model_key
        );
    }

    Ok(finalize_scene(model_key, sha256, solids))
}

fn strip_step_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;
    while i < bytes.len() {
        if !in_str && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        let ch = bytes[i] as char;
        if ch == '\'' {
            in_str = !in_str;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn split_step_statements(data: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut in_str = false;
    for (i, b) in data.bytes().enumerate() {
        if b == b'\'' {
            in_str = !in_str;
        } else if b == b';' && !in_str {
            let s = data[start..i].trim();
            if !s.is_empty() {
                out.push(s);
            }
            start = i + 1;
        }
    }
    out
}

fn parse_step_args(input: &str) -> Vec<StepVal> {
    let bytes = input.as_bytes();
    let mut pos = 0usize;
    parse_step_val_list(bytes, &mut pos, None)
}

fn parse_step_val_list(bytes: &[u8], pos: &mut usize, end_byte: Option<u8>) -> Vec<StepVal> {
    let mut out = Vec::new();
    while *pos < bytes.len() {
        while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos >= bytes.len() {
            break;
        }
        if Some(bytes[*pos]) == end_byte {
            *pos += 1;
            break;
        }
        if bytes[*pos] == b',' {
            *pos += 1;
            continue;
        }
        let val = parse_step_val(bytes, pos);
        out.push(val);
        while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos < bytes.len() && bytes[*pos] == b',' {
            *pos += 1;
        }
    }
    out
}

fn parse_step_val(bytes: &[u8], pos: &mut usize) -> StepVal {
    while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
    if *pos >= bytes.len() {
        return StepVal::Null;
    }
    match bytes[*pos] {
        b'(' => {
            *pos += 1;
            StepVal::List(parse_step_val_list(bytes, pos, Some(b')')))
        }
        b'\'' => {
            *pos += 1;
            let mut s = String::new();
            while *pos < bytes.len() {
                if bytes[*pos] == b'\'' {
                    if *pos + 1 < bytes.len() && bytes[*pos + 1] == b'\'' {
                        s.push('\'');
                        *pos += 2;
                    } else {
                        *pos += 1;
                        break;
                    }
                } else {
                    s.push(bytes[*pos] as char);
                    *pos += 1;
                }
            }
            StepVal::Str(s)
        }
        b'#' => {
            *pos += 1;
            let start = *pos;
            while *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
                *pos += 1;
            }
            std::str::from_utf8(&bytes[start..*pos])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .map(StepVal::Ref)
                .unwrap_or(StepVal::Null)
        }
        b'.' => {
            *pos += 1;
            let start = *pos;
            while *pos < bytes.len() && bytes[*pos] != b'.' && bytes[*pos] != b',' && bytes[*pos] != b')' {
                *pos += 1;
            }
            let name = String::from_utf8_lossy(&bytes[start..*pos]).into_owned();
            if *pos < bytes.len() && bytes[*pos] == b'.' {
                *pos += 1;
            }
            StepVal::Enum(name)
        }
        b'$' | b'*' => {
            *pos += 1;
            StepVal::Null
        }
        _ => {
            let start = *pos;
            let mut depth = 0usize;
            while *pos < bytes.len() {
                let b = bytes[*pos];
                if b == b'(' {
                    depth += 1;
                } else if b == b')' {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                } else if b == b',' && depth == 0 {
                    break;
                }
                *pos += 1;
            }
            let tok = String::from_utf8_lossy(&bytes[start..*pos]).trim().to_string();
            if let Ok(num) = tok.parse::<f64>() {
                StepVal::Num(num)
            } else {
                StepVal::Enum(tok)
            }
        }
    }
}

fn newell_normal(poly: &[DVec3]) -> DVec3 {
    let mut n = DVec3::ZERO;
    let len = poly.len();
    for i in 0..len {
        let c = poly[i];
        let next = poly[(i + 1) % len];
        n.x += (c.y - next.y) * (c.z + next.z);
        n.y += (c.z - next.z) * (c.x + next.x);
        n.z += (c.x - next.x) * (c.y + next.y);
    }
    let l = n.length();
    if l > 1e-12 { n / l } else { DVec3::Z }
}

fn ear_clip_polygon_3d(poly: &[DVec3]) -> Vec<[usize; 3]> {
    let n = poly.len();
    if n < 3 {
        return Vec::new();
    }
    if n == 3 {
        return vec![[0, 1, 2]];
    }

    let normal = newell_normal(poly);
    let ref_up = if normal.z.abs() < 0.9 {
        DVec3::Z
    } else {
        DVec3::X
    };
    let u_ax = ref_up.cross(normal).normalize_or_zero();
    let v_ax = normal.cross(u_ax).normalize_or_zero();
    let origin = poly[0];
    let pts2: Vec<[f64; 2]> = poly
        .iter()
        .map(|&p| {
            let d = p - origin;
            [d.dot(u_ax), d.dot(v_ax)]
        })
        .collect();

    // Signed 2D area to verify CCW in (u, v).
    let mut area2 = 0.0;
    for i in 0..n {
        let a = pts2[i];
        let b = pts2[(i + 1) % n];
        area2 += a[0] * b[1] - b[0] * a[1];
    }
    let ccw_sign = if area2 < 0.0 { -1.0 } else { 1.0 };

    let cross2 = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| -> f64 {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let point_in_tri = |p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]| -> bool {
        let c1 = cross2(a, b, p) * ccw_sign;
        let c2 = cross2(b, c, p) * ccw_sign;
        let c3 = cross2(c, a, p) * ccw_sign;
        c1 >= -1e-9 && c2 >= -1e-9 && c3 >= -1e-9
    };

    let mut remaining: Vec<usize> = (0..n).collect();
    let mut tris = Vec::with_capacity(n - 2);
    let mut guard = n * n;

    while remaining.len() > 3 && guard > 0 {
        guard -= 1;
        let m = remaining.len();
        let mut clipped = false;
        for i in 0..m {
            let prev = remaining[(i + m - 1) % m];
            let curr = remaining[i];
            let next = remaining[(i + 1) % m];
            let a = pts2[prev];
            let b = pts2[curr];
            let c = pts2[next];
            if cross2(a, b, c) * ccw_sign <= 1e-10 {
                continue;
            }
            let mut has_inside = false;
            for &other in &remaining {
                if other == prev || other == curr || other == next {
                    continue;
                }
                if point_in_tri(pts2[other], a, b, c) {
                    has_inside = true;
                    break;
                }
            }
            if !has_inside {
                tris.push([prev, curr, next]);
                remaining.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            break;
        }
    }

    if remaining.len() == 3 {
        tris.push([remaining[0], remaining[1], remaining[2]]);
    } else if remaining.len() > 3 {
        for i in 1..(remaining.len() - 1) {
            tris.push([remaining[0], remaining[i], remaining[i + 1]]);
        }
    }

    tris
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    #[test]
    fn parses_binary_and_ascii_stl() {
        // Binary STL with non-ASCII header and 2 triangles (10x10 square on Z=0).
        let mut bin = vec![0xFFu8; 80];
        bin.extend_from_slice(&2u32.to_le_bytes());
        let tris = [
            [[0.0f32, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]],
            [[0.0f32, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]],
        ];
        for t in tris {
            bin.extend_from_slice(&[0u8; 12]); // zero stored normal
            for v in t {
                for c in v {
                    bin.extend_from_slice(&c.to_le_bytes());
                }
            }
            bin.extend_from_slice(&0u16.to_le_bytes());
        }
        let s_bin = parse_stl_bytes(&bin, "plate").unwrap();
        assert_eq!(s_bin.solids.len(), 1);
        assert_eq!(s_bin.total_triangles(), 2);
        assert_eq!(s_bin.bounds.max, [10.0, 10.0, 0.0]);
        assert!((s_bin.solids[0].normals[0][2] - 1.0).abs() < 1e-4);

        // ASCII STL with 1 triangle.
        let ascii = br#"
solid wedge
  facet normal 0 0 1
    outer loop
      vertex 0 0 0
      vertex 5 0 0
      vertex 0 5 0
    endloop
  endfacet
endsolid wedge
"#;
        let s_asc = parse_stl_bytes(ascii, "wedge").unwrap();
        assert_eq!(s_asc.solids.len(), 1);
        assert_eq!(s_asc.solids[0].name, "wedge");
        assert_eq!(s_asc.total_triangles(), 1);
    }

    #[test]
    fn parses_obj_with_groups_quads_and_negative_indices() {
        let obj = br#"
o base-plate
v 0 0 0
v 20 0 0
v 20 10 0
v 0 10 0
f -4 -3 -2 -1

g top-fin
v 0 0 5
v 10 0 5
v 0 10 5
f 5 6 7
"#;
        let scene = parse_obj_bytes(obj, "part").unwrap();
        assert_eq!(scene.solids.len(), 2);
        assert_eq!(scene.solids[0].name, "base-plate");
        assert_eq!(scene.solids[0].triangle_count(), 2);
        assert_eq!(scene.solids[1].name, "top-fin");
        assert_eq!(scene.solids[1].triangle_count(), 1);
        assert_eq!(scene.bounds.max, [20.0, 10.0, 5.0]);
    }

    #[test]
    fn parses_glb_and_converts_y_up_meters_to_z_up_mm() {
        // 1 triangle in glTF meters: (0,0,0), (0.1,0,0), (0,0.2,0) -> +Y=0.2 m => +Z=200 mm!
        let mut bin = Vec::new();
        let verts: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.2, 0.0]];
        for v in verts {
            for c in v {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let idx_off = bin.len();
        for i in [0u16, 1, 2] {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while bin.len() % 4 != 0 {
            bin.push(0);
        }

        let json_str = format!(
            r#"{{
                "asset": {{"version": "2.0"}},
                "scene": 0,
                "scenes": [{{"nodes": [0]}}],
                "nodes": [{{"name": "panel", "mesh": 0}}],
                "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0}}, "indices": 1, "material": 0}}]}}],
                "materials": [{{"pbrMetallicRoughness": {{"baseColorFactor": [0.8, 0.2, 0.1, 1.0], "metallicFactor": 0.9, "roughnessFactor": 0.25}}}}],
                "buffers": [{{"byteLength": {}}}],
                "bufferViews": [
                    {{"buffer": 0, "byteOffset": 0, "byteLength": 36}},
                    {{"buffer": 0, "byteOffset": {idx_off}, "byteLength": 6}}
                ],
                "accessors": [
                    {{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}},
                    {{"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"}}
                ]
            }}"#,
            bin.len()
        );
        let mut json_bytes = json_str.into_bytes();
        while json_bytes.len() % 4 != 0 {
            json_bytes.push(b' ');
        }

        let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);

        let scene = parse_gltf_bytes(&glb, "panel_model", None).unwrap();
        assert_eq!(scene.solids.len(), 1);
        let s = &scene.solids[0];
        assert_eq!(s.name, "panel");
        assert!((s.bounds.max[0] - 100.0).abs() < 1e-3);
        assert!((s.bounds.max[2] - 200.0).abs() < 1e-3);
        assert!((s.finish.metalness - 0.9).abs() < 1e-4);
        assert!((s.finish.roughness - 0.25).abs() < 1e-4);
    }

    #[test]
    fn parses_3mf_with_production_external_object_and_transform() {
        let root_xml = r##"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06">
  <resources>
    <object id="2" name="bracket-asm" type="model">
      <components>
        <component p:path="/3D/Objects/part1.model" objectid="1" transform="1 0 0 0 1 0 0 0 1 50 0 0"/>
      </components>
    </object>
  </resources>
  <build>
    <item objectid="2" transform="1 0 0 0 1 0 0 0 1 0 25 0"/>
  </build>
</model>"##;

        let ext_xml = r##"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
  <resources>
    <basematerials id="10">
      <base name="Orange" displaycolor="#FF6600"/>
    </basematerials>
    <object id="1" name="clip" pid="10" pindex="0" type="model">
      <mesh>
        <vertices>
          <vertex x="0" y="0" z="0"/>
          <vertex x="10" y="0" z="0"/>
          <vertex x="0" y="10" z="0"/>
          <vertex x="0" y="0" z="10"/>
        </vertices>
        <triangles>
          <triangle v1="0" v2="2" v3="1"/>
          <triangle v1="0" v2="1" v3="3"/>
          <triangle v1="1" v2="2" v3="3"/>
          <triangle v1="2" v2="0" v3="3"/>
        </triangles>
      </mesh>
    </object>
  </resources>
</model>"##;

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zw.start_file("3D/3dmodel.model", opts).unwrap();
            zw.write_all(root_xml.as_bytes()).unwrap();
            zw.start_file("3D/Objects/part1.model", opts).unwrap();
            zw.write_all(ext_xml.as_bytes()).unwrap();
            zw.finish().unwrap();
        }
        let scene = parse_3mf_bytes(&cursor.into_inner(), "plate").unwrap();
        assert_eq!(scene.solids.len(), 1);
        let s = &scene.solids[0];
        assert_eq!(s.name, "clip");
        assert_eq!(s.triangle_count(), 4);
        assert!((s.bounds.min[0] - 50.0).abs() < 1e-4);
        assert!((s.bounds.min[1] - 25.0).abs() < 1e-4);
        assert!((s.bounds.max[0] - 60.0).abs() < 1e-4);
        assert!(s.color[0] > 0.9 && s.color[2] < 0.05);
    }

    #[test]
    fn parses_plain_step_poly_loop_brep() {
        let step = br#"ISO-10303-21;
HEADER;
ENDSEC;
DATA;
#1 = CARTESIAN_POINT('', (0.0, 0.0, 0.0));
#2 = CARTESIAN_POINT('', (10.0, 0.0, 0.0));
#3 = CARTESIAN_POINT('', (10.0, 10.0, 0.0));
#4 = CARTESIAN_POINT('', (0.0, 10.0, 0.0));
#5 = POLY_LOOP('', (#1, #2, #3, #4));
#6 = FACE_OUTER_BOUND('', #5, .T.);
#7 = ADVANCED_FACE('', (#6), $, .T.);
#8 = OPEN_SHELL('flat-quad', (#7));
#9 = MANIFOLD_SOLID_BREP('step-plate', #8);
ENDSEC;
END-ISO-10303-21;
"#;
        let scene = parse_step_ascii(step, "step-plate").unwrap();
        assert_eq!(scene.solids.len(), 1);
        assert_eq!(scene.solids[0].name, "step-plate");
        assert_eq!(scene.solids[0].triangle_count(), 2);
        assert_eq!(scene.bounds.max, [10.0, 10.0, 0.0]);
    }
}
