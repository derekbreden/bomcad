use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use glam::{DMat3, DMat4, Vec3};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::types::{
    Aabb, AuthoredFeature, FaceSourceContributor, MaterialFinish, Scene, SolidMesh, body_name_of,
};

pub const DEFAULT_SOLID_COLOR: [f32; 4] = [0.72, 0.75, 0.79, 1.0];

const FINISH_MATCH_DIST_SQ: f64 = 1.6e-7;

#[derive(Debug, Clone, Deserialize)]
struct FinishFile {
    #[serde(default)]
    finishes: Vec<FinishEntry>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct FinishEntry {
    pub rgb: [f64; 3],
    pub roughness: f32,
    pub metalness: f32,
}

/// PBR roughness/metalness lookup table keyed by linear RGB stock color.
#[derive(Debug, Clone)]
pub struct FinishTable {
    primary: Vec<FinishEntry>,
    fallback: Vec<FinishEntry>,
}

impl Default for FinishTable {
    fn default() -> Self {
        Self::builtin()
    }
}

impl FinishTable {
    /// Built-in finish lookup for common linear RGB CAD stocks.
    pub fn builtin() -> Self {
        Self {
            primary: Vec::new(),
            fallback: vec![
                // Matte black / charcoal PET-GF
                FinishEntry {
                    rgb: [0.03310476616024971, 0.03310476616024971, 0.036306485533714294],
                    roughness: 0.85,
                    metalness: 0.0,
                },
                FinishEntry {
                    rgb: [0.0331, 0.0331, 0.0363],
                    roughness: 0.85,
                    metalness: 0.0,
                },
                // Matte white PET-GF
                FinishEntry {
                    rgb: [0.8307698965072632, 0.838798999786377, 0.8227857351303101],
                    roughness: 0.85,
                    metalness: 0.0,
                },
                FinishEntry {
                    rgb: [0.87, 0.87, 0.855],
                    roughness: 0.82,
                    metalness: 0.0,
                },
                // Satin/gloss white
                FinishEntry {
                    rgb: [0.9911020994186401, 0.9911020994186401, 0.9911020994186401],
                    roughness: 0.35,
                    metalness: 0.0,
                },
                FinishEntry {
                    rgb: [1.0, 1.0, 1.0],
                    roughness: 0.35,
                    metalness: 0.0,
                },
                // Brushed / machined stainless steel
                FinishEntry {
                    rgb: [0.5704815983772278, 0.5870163440704346, 0.6038273572921753],
                    roughness: 0.40,
                    metalness: 1.0,
                },
                FinishEntry {
                    rgb: [0.6038273572921753, 0.6209158897399902, 0.6559306979179382],
                    roughness: 0.30,
                    metalness: 1.0,
                },
                FinishEntry {
                    rgb: [0.78, 0.80, 0.82],
                    roughness: 0.22,
                    metalness: 0.92,
                },
                // Machined 6061 aluminum
                FinishEntry {
                    rgb: [0.5382355451583862, 0.5542217493057251, 0.5704815983772278],
                    roughness: 0.45,
                    metalness: 1.0,
                },
                FinishEntry {
                    rgb: [0.72, 0.75, 0.79],
                    roughness: 0.28,
                    metalness: 0.85,
                },
                // Black oxide steel / fasteners
                FinishEntry {
                    rgb: [0.03310476616024971, 0.03310476616024971, 0.04696420207619667],
                    roughness: 0.45,
                    metalness: 1.0,
                },
                FinishEntry {
                    rgb: [0.08, 0.09, 0.10],
                    roughness: 0.38,
                    metalness: 0.70,
                },
                // Brass / copper
                FinishEntry {
                    rgb: [0.4623613655567169, 0.27383843064308167, 0.0889815241098404],
                    roughness: 0.30,
                    metalness: 1.0,
                },
                FinishEntry {
                    rgb: [0.4793201684951782, 0.17144110798835754, 0.03310476616024971],
                    roughness: 0.30,
                    metalness: 1.0,
                },
                // Matte TPU / rubber
                FinishEntry {
                    rgb: [0.011645430698990822, 0.011645430698990822, 0.011645430698990822],
                    roughness: 0.95,
                    metalness: 0.0,
                },
            ],
        }
    }

    pub fn from_json_str(json: &str) -> Result<Self> {
        let parsed: FinishFile =
            serde_json::from_str(json).context("failed to parse finishes.json")?;
        let mut table = Self::builtin();
        table.primary = parsed.finishes;
        Ok(table)
    }

    /// Load `<project_root>/web/public/finishes.json` if present, searching ancestors of `mesh_path`
    /// when `project_root` is `None`. Always falls back to the built-in table.
    pub fn load_for_project(mesh_path: Option<&Path>, project_root: Option<&Path>) -> Self {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(root) = project_root {
            candidates.push(root.join("web/public/finishes.json"));
        }
        if let Some(path) = mesh_path {
            for anc in path.ancestors() {
                let candidate = anc.join("web/public/finishes.json");
                if !candidates.contains(&candidate) {
                    candidates.push(candidate);
                }
            }
        }
        for path in candidates {
            if path.is_file() {
                if let Ok(text) = fs::read_to_string(&path) {
                    if let Ok(table) = Self::from_json_str(&text) {
                        return table;
                    }
                }
            }
        }
        Self::builtin()
    }

    /// Look up PBR finish using squared Euclidean RGB distance `d² <= 1.6e-7`.
    pub fn lookup(&self, rgb: [f32; 3]) -> MaterialFinish {
        if let Some(f) = Self::find_best(&self.primary, rgb) {
            return f;
        }
        if let Some(f) = Self::find_best(&self.fallback, rgb) {
            return f;
        }
        MaterialFinish::default()
    }

    fn find_best(entries: &[FinishEntry], rgb: [f32; 3]) -> Option<MaterialFinish> {
        let r = rgb[0] as f64;
        let g = rgb[1] as f64;
        let b = rgb[2] as f64;
        let mut best_d2 = FINISH_MATCH_DIST_SQ;
        let mut best: Option<MaterialFinish> = None;
        for e in entries {
            let dr = r - e.rgb[0];
            let dg = g - e.rgb[1];
            let db = b - e.rgb[2];
            let d2 = dr * dr + dg * dg + db * db;
            if d2 <= best_d2 {
                best_d2 = d2;
                best = Some(MaterialFinish {
                    roughness: e.roughness.clamp(0.0, 1.0),
                    metalness: e.metalness.clamp(0.0, 1.0),
                });
            }
        }
        best
    }
}

#[derive(Debug, Deserialize)]
struct VersionProbe {
    v: Option<u32>,
    version: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct FlatHeader {
    #[serde(default)]
    meshes: Vec<FlatMeshDesc>,
    #[serde(default)]
    src: Option<String>,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FlatMeshDesc {
    #[serde(default)]
    name: String,
    #[serde(default)]
    color: Option<Vec<f64>>,
    #[serde(default)]
    material_id: Option<String>,
    #[serde(default)]
    source: Option<String>,
    pos: [usize; 2],
    #[serde(default)]
    nrm: Option<[usize; 2]>,
    idx: [usize; 2],
    #[serde(default)]
    fac: Option<[usize; 2]>,
    #[serde(default)]
    face_sources: Option<Vec<Option<Vec<Option<FaceSourceContributor>>>>>,
    #[serde(default)]
    features: Vec<RawAuthoredFeature>,
}

#[derive(Debug, Deserialize)]
struct RawAuthoredFeature {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    related: Vec<String>,
    #[serde(default)]
    triangles: Vec<[u32; 2]>,
}

#[derive(Debug, Deserialize)]
struct V4Header {
    #[serde(default)]
    meshes: Vec<V4NodeDesc>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Transform3x4 {
    Rows([[f64; 4]; 3]),
    Flat([f64; 12]),
}

impl Transform3x4 {
    fn to_dmat4(&self) -> Result<DMat4> {
        let vals: [f64; 12] = match self {
            Self::Rows(r) => [
                r[0][0], r[0][1], r[0][2], r[0][3],
                r[1][0], r[1][1], r[1][2], r[1][3],
                r[2][0], r[2][1], r[2][2], r[2][3],
            ],
            Self::Flat(f) => *f,
        };
        if !vals.iter().all(|v| v.is_finite()) {
            bail!("v4 node transform contains non-finite value");
        }
        Ok(DMat4::from_rows_array(&[
            vals[0], vals[1], vals[2], vals[3],
            vals[4], vals[5], vals[6], vals[7],
            vals[8], vals[9], vals[10], vals[11],
            0.0,     0.0,     0.0,     1.0,
        ]))
    }
}

#[derive(Debug, Deserialize)]
struct V4NodeDesc {
    #[serde(default)]
    name: String,
    asset: String,
    #[serde(default)]
    transform: Option<Transform3x4>,
    #[serde(default)]
    entries: Vec<V4EntryDesc>,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
struct V4EntryDesc {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    color: Option<Vec<f64>>,
    #[serde(default)]
    material_id: Option<String>,
}

/// Load a `.step.mesh` or `.glb.mesh` file (versions v2, v3, or v4).
pub fn load_step_mesh(path: &Path, project_root: Option<&Path>) -> Result<Scene> {
    let bytes =
        fs::read(path).with_context(|| format!("failed to read mesh file {}", path.display()))?;
    let model_key = model_key_from_path(path);
    let finishes = FinishTable::load_for_project(Some(path), project_root);
    let asset_dir = resolve_scene_assets_dir(Some(path), project_root);
    load_step_mesh_bytes(&bytes, &model_key, asset_dir.as_deref(), &finishes)
}

/// Parse `.step.mesh` / `.glb.mesh` binary data from memory.
pub fn load_step_mesh_bytes(
    bytes: &[u8],
    model_key: &str,
    asset_dir: Option<&Path>,
    finishes: &FinishTable,
) -> Result<Scene> {
    let (header_str, blob) = parse_envelope(bytes)?;
    let probe: VersionProbe =
        serde_json::from_str(header_str).context("failed to parse .step.mesh JSON header")?;
    let version = probe
        .v
        .or(probe.version)
        .ok_or_else(|| anyhow!("missing 'v' version field in .step.mesh header"))?;

    let sha256 = sha256_hex(bytes);

    let mut solids = match version {
        2 | 3 => parse_flat_meshes(header_str, blob, finishes)?,
        4 => parse_v4_manifest(header_str, asset_dir, finishes)?,
        other => {
            bail!("unsupported .step.mesh version {other} (supported versions: 2, 3, 4)");
        }
    };

    ensure_unique_solid_ids(&mut solids);
    solids.par_iter_mut().for_each(SolidMesh::compute_world_bounds);

    let mut scene = Scene {
        model_key: model_key.to_string(),
        sha256,
        solids,
        bounds: Aabb::empty(),
    };
    scene.recompute_bounds();
    Ok(scene)
}

fn parse_envelope(bytes: &[u8]) -> Result<(&str, &[u8])> {
    if bytes.len() < 4 {
        bail!(
            "truncated .step.mesh buffer ({} bytes, need at least 4)",
            bytes.len()
        );
    }
    let head_len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if head_len == 0 {
        bail!("invalid .step.mesh header length 0");
    }
    if head_len % 4 != 0 {
        bail!("invalid .step.mesh header length {head_len} (must be a multiple of 4)");
    }
    let body_start = 4usize
        .checked_add(head_len)
        .ok_or_else(|| anyhow!("header length overflow"))?;
    if body_start > bytes.len() {
        bail!(
            ".step.mesh header length {} exceeds file size {}",
            body_start,
            bytes.len()
        );
    }
    let header_str = std::str::from_utf8(&bytes[4..body_start])
        .context(".step.mesh JSON header is not valid UTF-8")?;
    Ok((header_str, &bytes[body_start..]))
}

fn parse_flat_meshes(
    header_str: &str,
    blob: &[u8],
    finishes: &FinishTable,
) -> Result<Vec<SolidMesh>> {
    let header: FlatHeader =
        serde_json::from_str(header_str).context("failed to parse v2/v3 .step.mesh header")?;
    let default_src = header.source.or(header.src);

    let mut solids = Vec::with_capacity(header.meshes.len());
    for (mesh_idx, desc) in header.meshes.into_iter().enumerate() {
        let positions = read_vec3_f32(blob, desc.pos[0], desc.pos[1], "pos")?;
        let vertex_count = positions.len();
        let indices = read_u32_tri_indices(blob, desc.idx[0], desc.idx[1], vertex_count)?;
        let tri_count = indices.len() / 3;

        let normals = match desc.nrm {
            Some([off, count]) if count > 0 => {
                let n = read_vec3_f32(blob, off, count, "nrm")?;
                if n.len() != vertex_count {
                    bail!(
                        "mesh '{}' normal count {} does not match vertex count {}",
                        desc.name,
                        n.len(),
                        vertex_count
                    );
                }
                n
            }
            _ => compute_fallback_normals(&positions, &indices),
        };

        let faces = match desc.fac {
            Some([off, count]) if count > 0 => read_face_ranges(blob, off, count, tri_count)?,
            _ => Vec::new(),
        };

        let face_sources = desc.face_sources.map(|outer| {
            outer
                .into_iter()
                .map(|opt_list| opt_list.unwrap_or_default())
                .collect::<Vec<Vec<Option<FaceSourceContributor>>>>()
        });

        let features = desc
            .features
            .into_iter()
            .map(|f| AuthoredFeature {
                id: f.id,
                label: f.label,
                source: f.source,
                parent: f.parent,
                related: f.related,
                triangles: f.triangles,
            })
            .collect();

        let color = parse_color_opt(desc.color.as_deref())?.unwrap_or(DEFAULT_SOLID_COLOR);
        let finish = finishes.lookup([color[0], color[1], color[2]]);

        let name = if desc.name.is_empty() {
            format!("solid-{mesh_idx}")
        } else {
            desc.name
        };
        let body_name = body_name_of(&name).to_string();

        solids.push(SolidMesh {
            id: name.clone(),
            name,
            body_name,
            material_id: desc.material_id,
            color,
            finish,
            transform: DMat4::IDENTITY,
            positions,
            normals,
            indices,
            faces,
            face_sources,
            features,
            bounds: Aabb::empty(),
            source_file: desc.source.or_else(|| default_src.clone()),
        });
    }

    Ok(solids)
}

fn parse_v4_manifest(
    header_str: &str,
    asset_dir: Option<&Path>,
    finishes: &FinishTable,
) -> Result<Vec<SolidMesh>> {
    let header: V4Header =
        serde_json::from_str(header_str).context("failed to parse v4 .step.mesh manifest")?;

    if header.meshes.is_empty() {
        return Ok(Vec::new());
    }

    let assets_root = asset_dir.ok_or_else(|| {
        anyhow!(
            "v4 .step.mesh manifest references shared assets, but no .cache/meshes/scene-assets directory was found"
        )
    })?;

    // Collect and validate unique asset hashes so each asset file is decoded exactly once.
    let mut unique_hashes: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for node in &header.meshes {
        validate_asset_hash(&node.asset)?;
        let hash_lower = node.asset.to_ascii_lowercase();
        if seen.insert(hash_lower.clone()) {
            unique_hashes.push(hash_lower);
        }
    }

    // Decode all unique v3 assets in parallel.
    let decoded_pairs: Result<Vec<(String, Vec<SolidMesh>)>> = unique_hashes
        .par_iter()
        .map(|hash| {
            let asset_path = assets_root.join(format!("{hash}.mesh"));
            let data = fs::read(&asset_path).with_context(|| {
                format!(
                    "failed to read v4 scene asset {} at {}",
                    hash,
                    asset_path.display()
                )
            })?;
            let (ahdr, ablob) = parse_envelope(&data)
                .with_context(|| format!("invalid envelope in scene asset {hash}"))?;
            let probe: VersionProbe = serde_json::from_str(ahdr)
                .with_context(|| format!("invalid JSON header in scene asset {hash}"))?;
            let ver = probe.v.or(probe.version).unwrap_or(0);
            if ver != 2 && ver != 3 {
                bail!("scene asset {hash} has unsupported version {ver} (expected 2 or 3)");
            }
            let asset_solids = parse_flat_meshes(ahdr, ablob, finishes)
                .with_context(|| format!("failed to decode scene asset {hash}"))?;
            Ok((hash.clone(), asset_solids))
        })
        .collect();

    let asset_cache: HashMap<String, Vec<SolidMesh>> = decoded_pairs?.into_iter().collect();

    let mut out_solids = Vec::with_capacity(header.meshes.len());
    for (node_idx, node) in header.meshes.into_iter().enumerate() {
        let hash_lower = node.asset.to_ascii_lowercase();
        let template_list = asset_cache
            .get(&hash_lower)
            .ok_or_else(|| anyhow!("missing cached asset {hash_lower}"))?;

        let transform = match &node.transform {
            Some(t) => t.to_dmat4()?,
            None => DMat4::IDENTITY,
        };
        let det = DMat3::from_mat4(transform).determinant();
        let reflected = det < 0.0;

        let node_name = if node.name.is_empty() {
            format!("node-{node_idx}")
        } else {
            node.name
        };

        for (sub_idx, template) in template_list.iter().enumerate() {
            let entry = node
                .entries
                .get(sub_idx)
                .or_else(|| if node.entries.len() == 1 { node.entries.first() } else { None });

            let solid_name = match entry.and_then(|e| e.name.as_deref()) {
                Some(n) if !n.is_empty() => {
                    if node.entries.len() == 1 && template_list.len() > 1 {
                        format!("{n}/{}", sub_idx + 1)
                    } else {
                        n.to_string()
                    }
                }
                _ => {
                    if template_list.len() == 1 {
                        node_name.clone()
                    } else {
                        format!("{node_name}/{}", sub_idx + 1)
                    }
                }
            };

            let color = match entry.and_then(|e| e.color.as_deref()) {
                Some(raw) => parse_color_opt(Some(raw))?.unwrap_or(template.color),
                None => template.color,
            };
            let finish = finishes.lookup([color[0], color[1], color[2]]);

            let mut solid = template.clone();
            solid.id = solid_name.clone();
            solid.body_name = body_name_of(&solid_name).to_string();
            solid.name = solid_name;
            solid.color = color;
            solid.finish = finish;
            solid.transform = transform;
            if let Some(mid) = entry.and_then(|e| e.material_id.clone()) {
                solid.material_id = Some(mid);
            }
            if node.source.is_some() {
                solid.source_file = node.source.clone();
            }

            // Reflected transforms invert triangle orientation; flip (i1, i2) so winding stays CCW.
            if reflected {
                for tri in solid.indices.chunks_exact_mut(3) {
                    tri.swap(1, 2);
                }
            }

            out_solids.push(solid);
        }
    }

    Ok(out_solids)
}

fn validate_asset_hash(hash: &str) -> Result<()> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!(
            "invalid v4 asset SHA-256 '{}' (expected 64 hexadecimal characters)",
            hash
        );
    }
    Ok(())
}

fn parse_color_opt(raw: Option<&[f64]>) -> Result<Option<[f32; 4]>> {
    let Some(vals) = raw else {
        return Ok(None);
    };
    if vals.len() != 3 && vals.len() != 4 {
        bail!(
            "invalid mesh color length {} (expected 3 or 4 components)",
            vals.len()
        );
    }
    for &c in vals {
        if !c.is_finite() {
            bail!("mesh color contains non-finite component");
        }
    }
    let a = if vals.len() == 4 { vals[3] } else { 1.0 };
    Ok(Some([
        (vals[0] as f32).clamp(0.0, 1.0),
        (vals[1] as f32).clamp(0.0, 1.0),
        (vals[2] as f32).clamp(0.0, 1.0),
        (a as f32).clamp(0.0, 1.0),
    ]))
}

fn read_vec3_f32(blob: &[u8], off: usize, f32_count: usize, label: &str) -> Result<Vec<[f32; 3]>> {
    if off % 4 != 0 {
        bail!("{label} byte offset {off} is not 4-byte aligned");
    }
    if f32_count % 3 != 0 {
        bail!("{label} float count {f32_count} is not a multiple of 3");
    }
    let byte_len = f32_count
        .checked_mul(4)
        .ok_or_else(|| anyhow!("{label} byte length overflow"))?;
    let end = off
        .checked_add(byte_len)
        .ok_or_else(|| anyhow!("{label} byte range overflow"))?;
    if end > blob.len() {
        bail!(
            "{label} slice [{off}..{end}] exceeds blob size {}",
            blob.len()
        );
    }
    let mut out = Vec::with_capacity(f32_count / 3);
    for chunk in blob[off..end].chunks_exact(12) {
        let x = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let y = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let z = f32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            bail!("{label} contains non-finite float");
        }
        out.push([x, y, z]);
    }
    Ok(out)
}

fn read_u32_tri_indices(
    blob: &[u8],
    off: usize,
    u32_count: usize,
    vertex_count: usize,
) -> Result<Vec<u32>> {
    if off % 4 != 0 {
        bail!("idx byte offset {off} is not 4-byte aligned");
    }
    if u32_count % 3 != 0 {
        bail!("idx count {u32_count} is not a multiple of 3");
    }
    let byte_len = u32_count
        .checked_mul(4)
        .ok_or_else(|| anyhow!("idx byte length overflow"))?;
    let end = off
        .checked_add(byte_len)
        .ok_or_else(|| anyhow!("idx byte range overflow"))?;
    if end > blob.len() {
        bail!("idx slice [{off}..{end}] exceeds blob size {}", blob.len());
    }
    let mut out = Vec::with_capacity(u32_count);
    for chunk in blob[off..end].chunks_exact(4) {
        let idx = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if (idx as usize) >= vertex_count {
            bail!(
                "triangle vertex index {idx} out of bounds for vertex count {vertex_count}"
            );
        }
        out.push(idx);
    }
    Ok(out)
}

fn read_face_ranges(
    blob: &[u8],
    off: usize,
    u32_count: usize,
    tri_count: usize,
) -> Result<Vec<[u32; 2]>> {
    if off % 4 != 0 {
        bail!("fac byte offset {off} is not 4-byte aligned");
    }
    if u32_count % 2 != 0 {
        bail!("fac count {u32_count} is not a multiple of 2");
    }
    let byte_len = u32_count
        .checked_mul(4)
        .ok_or_else(|| anyhow!("fac byte length overflow"))?;
    let end = off
        .checked_add(byte_len)
        .ok_or_else(|| anyhow!("fac byte range overflow"))?;
    if end > blob.len() {
        bail!("fac slice [{off}..{end}] exceeds blob size {}", blob.len());
    }
    let mut out = Vec::with_capacity(u32_count / 2);
    for chunk in blob[off..end].chunks_exact(8) {
        let first = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let last = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        if first > last || (last as usize) >= tri_count {
            bail!(
                "face triangle range [{first}, {last}] out of bounds for {tri_count} triangles"
            );
        }
        out.push([first, last]);
    }
    Ok(out)
}

fn compute_fallback_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut accum = vec![Vec3::ZERO; positions.len()];
    for tri in indices.chunks_exact(3) {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let v0 = Vec3::from_array(positions[i0]);
        let v1 = Vec3::from_array(positions[i1]);
        let v2 = Vec3::from_array(positions[i2]);
        let n = (v1 - v0).cross(v2 - v0);
        accum[i0] += n;
        accum[i1] += n;
        accum[i2] += n;
    }
    accum
        .into_iter()
        .map(|n| {
            let len = n.length();
            if len > 1e-12 {
                (n / len).to_array()
            } else {
                [0.0, 0.0, 1.0]
            }
        })
        .collect()
}

pub(crate) fn resolve_scene_assets_dir(
    mesh_path: Option<&Path>,
    project_root: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(root) = project_root {
        let candidate = root.join(".cache/meshes/scene-assets");
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    if let Some(path) = mesh_path {
        for anc in path.ancestors() {
            let candidate = anc.join(".cache/meshes/scene-assets");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
        if let Some(parent) = path.parent() {
            let sibling = parent.join("scene-assets");
            if sibling.is_dir() {
                return Some(sibling);
            }
        }
    }
    None
}

pub(crate) fn ensure_unique_solid_ids(solids: &mut [SolidMesh]) {
    let mut counts: HashMap<String, usize> = HashMap::with_capacity(solids.len());
    for solid in solids.iter_mut() {
        let base = if solid.id.is_empty() {
            solid.name.clone()
        } else {
            solid.id.clone()
        };
        let entry = counts.entry(base.clone()).or_insert(0);
        *entry += 1;
        if *entry > 1 {
            solid.id = format!("{base}#{}", *entry);
        }
    }
}

pub(crate) fn model_key_from_path(path: &Path) -> String {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let lower = fname.to_ascii_lowercase();
    for suffix in [".step.mesh", ".glb.mesh", ".step.npz", ".scene.npz"] {
        if lower.ends_with(suffix) && fname.len() > suffix.len() {
            return fname[..fname.len() - suffix.len()].to_string();
        }
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model")
        .to_string()
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[derive(Serialize)]
struct V3WriteHeader<'a> {
    v: u32,
    meshes: Vec<V3WriteMesh<'a>>,
}

#[derive(Serialize)]
struct V3WriteMesh<'a> {
    name: &'a str,
    color: [f64; 4],
    #[serde(skip_serializing_if = "Option::is_none")]
    material_id: Option<&'a str>,
    pos: [usize; 2],
    nrm: [usize; 2],
    idx: [usize; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    fac: Option<[usize; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    face_sources: Option<&'a Vec<Vec<Option<FaceSourceContributor>>>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    features: &'a Vec<AuthoredFeature>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a str>,
}

/// Serialize solids into the binary `.step.mesh` v3 format.
pub fn write_step_mesh_v3(solids: &[SolidMesh]) -> Result<Vec<u8>> {
    let mut blob: Vec<u8> = Vec::new();
    let mut descs: Vec<V3WriteMesh<'_>> = Vec::with_capacity(solids.len());

    for solid in solids {
        if solid.normals.len() != solid.positions.len() {
            bail!(
                "solid '{}' has {} normals for {} positions",
                solid.name,
                solid.normals.len(),
                solid.positions.len()
            );
        }
        let pos_off = blob.len();
        for p in &solid.positions {
            for c in p {
                blob.extend_from_slice(&c.to_le_bytes());
            }
        }
        let nrm_off = blob.len();
        for n in &solid.normals {
            for c in n {
                blob.extend_from_slice(&c.to_le_bytes());
            }
        }
        let idx_off = blob.len();
        for &idx in &solid.indices {
            blob.extend_from_slice(&idx.to_le_bytes());
        }
        let fac = if solid.faces.is_empty() {
            None
        } else {
            let fac_off = blob.len();
            for range in &solid.faces {
                blob.extend_from_slice(&range[0].to_le_bytes());
                blob.extend_from_slice(&range[1].to_le_bytes());
            }
            Some([fac_off, solid.faces.len() * 2])
        };

        descs.push(V3WriteMesh {
            name: &solid.name,
            color: [
                solid.color[0] as f64,
                solid.color[1] as f64,
                solid.color[2] as f64,
                solid.color[3] as f64,
            ],
            material_id: solid.material_id.as_deref(),
            pos: [pos_off, solid.positions.len() * 3],
            nrm: [nrm_off, solid.normals.len() * 3],
            idx: [idx_off, solid.indices.len()],
            fac,
            face_sources: solid.face_sources.as_ref(),
            features: &solid.features,
            source: solid.source_file.as_deref(),
        });
    }

    let hdr = V3WriteHeader {
        v: 3,
        meshes: descs,
    };
    let mut header_bytes = serde_json::to_vec(&hdr).context("failed to serialize v3 header")?;
    while header_bytes.len() % 4 != 0 {
        header_bytes.push(b' ');
    }
    let head_len = u32::try_from(header_bytes.len()).context("v3 header exceeds u32 length")?;

    let mut out = Vec::with_capacity(4 + header_bytes.len() + blob.len());
    out.extend_from_slice(&head_len.to_le_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&blob);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spatial::where_solid;

    fn make_unit_cube(name: &str, color: [f32; 4]) -> SolidMesh {
        let positions = vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
            [0.0, 0.0, 10.0],
            [10.0, 0.0, 10.0],
            [10.0, 10.0, 10.0],
            [0.0, 10.0, 10.0],
        ];
        let indices = vec![
            0, 2, 1, 0, 3, 2, // -Z
            4, 5, 6, 4, 6, 7, // +Z
            0, 1, 5, 0, 5, 4, // -Y
            2, 3, 7, 2, 7, 6, // +Y
            0, 4, 7, 0, 7, 3, // -X
            1, 2, 6, 1, 6, 5, // +X
        ];
        let normals = compute_fallback_normals(&positions, &indices);
        let faces = vec![[0, 1], [2, 3], [4, 5], [6, 7], [8, 9], [10, 11]];
        let face_sources = Some(vec![
            vec![Some(FaceSourceContributor {
                op: Some("box".into()),
                src: Some("cube.rs:10".into()),
                via: None,
            })];
            6
        ]);
        let features = vec![AuthoredFeature {
            id: "top-face".into(),
            label: "Top Face".into(),
            source: Some("cube.rs:12".into()),
            parent: None,
            related: vec![],
            triangles: vec![[2, 3]],
        }];
        let mut s = SolidMesh {
            id: name.into(),
            name: name.into(),
            body_name: body_name_of(name).into(),
            material_id: Some("MAT-1".into()),
            color,
            finish: MaterialFinish::default(),
            transform: DMat4::IDENTITY,
            positions,
            normals,
            indices,
            faces,
            face_sources,
            features,
            bounds: Aabb::empty(),
            source_file: Some("cube.rs".into()),
        };
        s.compute_world_bounds();
        s
    }

    #[test]
    fn roundtrip_v3_and_finish_lookup() {
        let cube = make_unit_cube("bracket", [0.0331, 0.0331, 0.0363, 1.0]);
        let bytes = write_step_mesh_v3(&[cube]).unwrap();
        let finishes = FinishTable::builtin();
        let scene = load_step_mesh_bytes(&bytes, "test", None, &finishes).unwrap();
        assert_eq!(scene.solids.len(), 1);
        let s = &scene.solids[0];
        assert_eq!(s.name, "bracket");
        assert_eq!(s.triangle_count(), 12);
        assert_eq!(s.faces.len(), 6);
        assert_eq!(s.source_for_face(0).as_deref(), Some("cube.rs:10"));
        assert_eq!(s.features.len(), 1);
        assert_eq!(s.features[0].id, "top-face");
        assert!((s.finish.roughness - 0.85).abs() < 1e-5);
        assert!((s.finish.metalness - 0.0).abs() < 1e-5);
        assert_eq!(s.bounds.min, [0.0, 0.0, 0.0]);
        assert_eq!(s.bounds.max, [10.0, 10.0, 10.0]);
    }

    #[test]
    fn v4_manifest_shared_asset_and_reflection() {
        let tmp = std::env::temp_dir().join(format!(
            "bomcad_mesh_v4_test_{}",
            std::process::id()
        ));
        let assets_dir = tmp.join(".cache/meshes/scene-assets");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&assets_dir).unwrap();

        let cube = make_unit_cube("0", [0.5, 0.5, 0.5, 1.0]);
        let asset_bytes = write_step_mesh_v3(&[cube]).unwrap();
        let asset_hash = sha256_hex(&asset_bytes);
        fs::write(assets_dir.join(format!("{asset_hash}.mesh")), &asset_bytes).unwrap();

        let manifest_json = format!(
            r#"{{
                "v": 4,
                "meshes": [
                    {{
                        "name": "left-block",
                        "asset": "{asset_hash}",
                        "entries": [{{"name": "left-block", "color": [0.72, 0.75, 0.79]}}],
                        "transform": [[1, 0, 0, 20], [0, 1, 0, 0], [0, 0, 1, 0]]
                    }},
                    {{
                        "name": "mirrored-block",
                        "asset": "{asset_hash}",
                        "entries": [{{"name": "mirrored-block", "color": [0.78, 0.80, 0.82]}}],
                        "transform": [[-1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0]]
                    }}
                ]
            }}"#
        );
        let mut hdr = manifest_json.into_bytes();
        while hdr.len() % 4 != 0 {
            hdr.push(b' ');
        }
        let mut manifest_bytes = Vec::new();
        manifest_bytes.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        manifest_bytes.extend_from_slice(&hdr);

        let manifest_path = tmp.join("asm.step.mesh");
        fs::write(&manifest_path, &manifest_bytes).unwrap();

        let scene = load_step_mesh(&manifest_path, None).unwrap();
        assert_eq!(scene.solids.len(), 2);
        assert_eq!(scene.solids[0].bounds.min, [20.0, 0.0, 0.0]);
        assert_eq!(scene.solids[0].bounds.max, [30.0, 10.0, 10.0]);
        assert_eq!(scene.solids[1].bounds.min, [-10.0, 0.0, 0.0]);
        assert_eq!(scene.solids[1].bounds.max, [0.0, 10.0, 10.0]);

        // Reflected solid must still have positive volume (1000 mm^3) after winding flip.
        let w_reflected = where_solid(&scene, "mirrored-block").unwrap();
        assert!((w_reflected.volume_mm3 - 1000.0).abs() < 1e-3);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_v1_and_malformed_inputs_without_panicking() {
        let finishes = FinishTable::builtin();
        // v1 rejected
        let mut h = br#"{"v":1,"meshes":[]}"#.to_vec();
        while h.len() % 4 != 0 {
            h.push(b' ');
        }
        let mut buf = (h.len() as u32).to_le_bytes().to_vec();
        buf.extend_from_slice(&h);
        assert!(load_step_mesh_bytes(&buf, "v1", None, &finishes).is_err());

        // Truncated
        assert!(load_step_mesh_bytes(&[1, 2], "short", None, &finishes).is_err());

        // Unaligned header length
        let bad_align = [5u8, 0, 0, 0, b'{', b'}', b' ', b' ', b' '];
        assert!(load_step_mesh_bytes(&bad_align, "align", None, &finishes).is_err());

        // Path traversal asset hash rejected
        let mut h4 = br#"{"v":4,"meshes":[{"name":"x","asset":"../../../etc/passwd"}]}"#.to_vec();
        while h4.len() % 4 != 0 {
            h4.push(b' ');
        }
        let mut buf4 = (h4.len() as u32).to_le_bytes().to_vec();
        buf4.extend_from_slice(&h4);
        assert!(
            load_step_mesh_bytes(&buf4, "badhash", Some(Path::new("/tmp")), &finishes).is_err()
        );
    }
}
