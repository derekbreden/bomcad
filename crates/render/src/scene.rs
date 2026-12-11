//! A scene as the renderer holds it: every solid's triangles in one vertex and index array,
//! its feature edges, its box, and the body name a role or a label addresses it by.

use anyhow::{Result, ensure};
use bytemuck::{Pod, Zeroable};
use bomcad_scene::body_name;
use std::{
    collections::HashMap,
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Aabb {
    pub const EMPTY: Aabb = Aabb {
        min: [f64::INFINITY; 3],
        max: [f64::NEG_INFINITY; 3],
    };

    pub fn is_empty(&self) -> bool {
        (0..3).any(|a| self.min[a] > self.max[a])
    }

    pub fn add_point(&mut self, p: [f64; 3]) {
        for a in 0..3 {
            self.min[a] = self.min[a].min(p[a]);
            self.max[a] = self.max[a].max(p[a]);
        }
    }

    pub fn union(&mut self, other: &Aabb) {
        if other.is_empty() {
            return;
        }
        self.add_point(other.min);
        self.add_point(other.max);
    }

    pub fn center(&self) -> [f64; 3] {
        std::array::from_fn(|a| (self.min[a] + self.max[a]) / 2.0)
    }

    pub fn size(&self) -> [f64; 3] {
        std::array::from_fn(|a| self.max[a] - self.min[a])
    }

    pub fn max_dim(&self) -> f64 {
        let s = self.size();
        s[0].max(s[1]).max(s[2])
    }

    /// Half the diagonal: the radius of the box's bounding sphere.
    pub fn radius(&self) -> f64 {
        let s = self.size();
        (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt() / 2.0
    }
}

/// One feature-edge segment, as the line shader reads it.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Segment {
    pub a: [f32; 3],
    pub mesh: u32,
    pub b: [f32; 3],
    pub pad: u32,
}

/// One solid of the scene: one draw.
pub struct Mesh {
    pub name: String,
    pub body: usize,
    /// Linear RGB, or none when the file states no colour.
    pub color: Option<[f64; 3]>,
    pub has_colors: bool,
    pub has_uv: bool,
    pub vertices: Range<u32>,
    pub indices: Range<u32>,
    pub segments: Range<u32>,
    pub bbox: Aabb,
    /// Inclusive local triangle ranges and their optional complete contributor groups.
    pub faces: Vec<[u32; 2]>,
    pub face_sources: Option<Vec<Vec<serde_json::Value>>>,
}

impl Mesh {
    pub fn face(&self, triangle: u32) -> Option<usize> {
        let i = self.faces.partition_point(|range| range[1] < triangle);
        self.faces.get(i).filter(|range| range[0] <= triangle).map(|_| i)
    }

    pub fn sources(&self, face: Option<usize>) -> Option<&[serde_json::Value]> {
        self.face_sources.as_ref()?.get(face?).map(Vec::as_slice)
    }
}

/// A body is what a role, a label or a pick names: the solids `<body>/<n>` share one body.
pub struct Body {
    pub name: String,
    pub meshes: Vec<usize>,
    pub bbox: Aabb,
}

/// Optional render-only vertex data. A scene with no vertex colours or UVs allocates none.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct VertexAux {
    pub color: [f32; 4],
    pub uv: [f32; 4],
}

pub struct Scene {
    /// The source scene's digest: what the GPU-side cache is keyed by.
    pub digest: String,
    /// Conservative cache estimate for the retained face tables and JSON metadata.
    pub metadata_bytes: u64,
    pub meshes: Vec<Mesh>,
    pub bodies: Vec<Body>,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub attributes: Vec<VertexAux>,
    pub indices: Vec<u32>,
    pub segments: Vec<Segment>,
    pub bbox: Aabb,
}

impl Scene {
    /// The renderer's arrays for `source`: one vertex and index array, each solid's ranges in
    /// them, its feature edges, and the bodies its solids group into.
    pub fn build(source: &bomcad_scene::Scene) -> Result<Scene> {
        let solids = &source.solids;
        for m in solids {
            let n = m.positions.len();
            ensure!(m.indices.len() % 3 == 0, "solid {:?}: {} indices is not a whole number of triangles", m.name, m.indices.len());
            ensure!(m.indices.iter().all(|&i| (i as usize) < n), "solid {:?}: a triangle names a vertex past its {n}", m.name);
            ensure!(m.positions.iter().flatten().all(|v| v.is_finite()), "solid {:?}: a vertex is not a finite number", m.name);
            ensure!(m.colors.as_ref().is_none_or(|c| c.len() == n), "solid {:?}: vertex colours do not match its vertices", m.name);
            ensure!(m.uv.as_ref().is_none_or(|c| c.len() == n), "solid {:?}: UVs do not match its vertices", m.name);
            ensure!(u32::try_from(n).is_ok(), "solid {:?}: more vertices than one draw holds", m.name);
        }
        let edges = edges_of_all(solids);
        let attributes = solids.iter().any(|m| m.colors.is_some() || m.uv.is_some());
        let mut scene = Scene {
            digest: source.digest.clone(),
            metadata_bytes: 0,
            meshes: Vec::with_capacity(solids.len()),
            bodies: Vec::new(),
            positions: Vec::new(),
            normals: Vec::new(),
            attributes: Vec::new(),
            indices: Vec::new(),
            segments: Vec::new(),
            bbox: Aabb::EMPTY,
        };
        let mut body_of: HashMap<String, usize> = HashMap::new();
        for (i, (m, segs)) in solids.iter().zip(edges).enumerate() {
            let v0 = scene.positions.len() as u32;
            let i0 = scene.indices.len() as u32;
            let s0 = scene.segments.len() as u32;
            let mut bbox = Aabb::EMPTY;
            for p in &m.positions {
                bbox.add_point([p[0] as f64, p[1] as f64, p[2] as f64]);
            }
            scene.positions.extend_from_slice(&m.positions);
            if m.normals.len() == m.positions.len() {
                scene.normals.extend_from_slice(&m.normals);
            } else {
                scene.normals.extend(flat_normals(&m.positions, &m.indices));
            }
            if attributes {
                scene.attributes.extend((0..m.positions.len()).map(|i| {
                    let [r, g, b] = m.colors.as_ref().and_then(|c| c.get(i).copied()).unwrap_or([1.0; 3]);
                    let [u, v] = m.uv.as_ref().and_then(|uv| uv.get(i).copied()).unwrap_or([0.0; 2]);
                    VertexAux { color: [r, g, b, 1.0], uv: [u, v, 0.0, 0.0] }
                }));
            }
            scene.indices.extend_from_slice(&m.indices);
            scene.segments.extend(segs.into_iter().map(|[a, b]| Segment {
                a,
                mesh: i as u32,
                b,
                pad: 0,
            }));
            let body = body_name(&m.name).to_owned();
            let next = scene.bodies.len();
            let b = *body_of.entry(body.clone()).or_insert(next);
            if b == next {
                scene.bodies.push(Body {
                    name: body,
                    meshes: Vec::new(),
                    bbox: Aabb::EMPTY,
                });
            }
            scene.bodies[b].meshes.push(i);
            scene.bodies[b].bbox.union(&bbox);
            scene.bbox.union(&bbox);
            // Face ranges that are out of order or past the solid name no face: the edges fall
            // back to the crease, and a hit reports no face.
            let ntri = m.indices.len() / 3;
            let valid_faces = m.faces.iter().all(|r| r[0] <= r[1] && (r[1] as usize) < ntri)
                && m.faces.windows(2).all(|pair| pair[0][1] < pair[1][0]);
            let faces = if valid_faces { m.faces.clone() } else { Vec::new() };
            let face_sources = if valid_faces {
                m.face_sources.clone().filter(|s| s.len() == faces.len())
            } else {
                None
            };
            scene.metadata_bytes += faces.len() as u64 * 8
                + face_sources.as_ref().map_or(0, |s| serde_json::to_string(s).map_or(0, |t| t.len() as u64));
            scene.meshes.push(Mesh {
                name: m.name.clone(),
                body: b,
                color: m.color,
                has_colors: m.colors.is_some(),
                has_uv: m.uv.is_some(),
                vertices: v0..scene.positions.len() as u32,
                indices: i0..scene.indices.len() as u32,
                segments: s0..scene.segments.len() as u32,
                bbox,
                faces,
                face_sources,
            });
        }
        Ok(scene)
    }

    /// How many feature-edge segments the scene draws, kept once the segments are on the GPU.
    pub fn segment_count(&self) -> u32 {
        self.meshes.last().map_or(0, |m| m.segments.end)
    }

    /// The triangle corners of one mesh, in world coordinates.
    pub fn triangles(&self, mesh: usize) -> impl Iterator<Item = [[f32; 3]; 3]> + '_ {
        let m = &self.meshes[mesh];
        let base = m.vertices.start as usize;
        self.indices[m.indices.start as usize..m.indices.end as usize]
            .chunks_exact(3)
            .map(move |t| std::array::from_fn(|k| self.positions[base + t[k] as usize]))
    }
}

/// Area-weighted vertex normals, for a solid whose normals do not match its positions.
fn flat_normals(pos: &[[f32; 3]], idx: &[u32]) -> Vec<[f32; 3]> {
    let mut n = vec![[0f32; 3]; pos.len()];
    for t in idx.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|k| pos[t[k] as usize]);
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let f = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        for &i in t {
            for k in 0..3 {
                n[i as usize][k] += f[k];
            }
        }
    }
    for v in &mut n {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        *v = if l > 0.0 { v.map(|x| x / l) } else { [0.0, 0.0, 1.0] };
    }
    n
}

/// Feature edges for every mesh, several meshes at once.
fn edges_of_all(raw: &[bomcad_scene::Solid]) -> Vec<Vec<[[f32; 3]; 2]>> {
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 4);
    let mut out: Vec<Vec<[[f32; 3]; 2]>> = (0..raw.len()).map(|_| Vec::new()).collect();
    let done: Vec<Vec<(usize, Vec<[[f32; 3]; 2]>)>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(m) = raw.get(i) else { break };
                        mine.push((i, feature_edges(&m.positions, &m.indices, &m.faces)));
                    }
                    mine
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for (i, segs) in done.into_iter().flatten() {
        out[i] = segs;
    }
    out
}

/// The cosine of the 30° crease drawn where a solid states no faces.
const CREASE_COS: f32 = 0.866_025_4;

/// LINE ART ALONG FACE BOUNDARIES. A solid may state which B-rep face each triangle came from, so
/// an edge between two faces is drawn and an edge inside one is not, however coarsely the face
/// was tessellated; an edge with one triangle is the rim of an open shell and is drawn too. A
/// mesh that states no faces falls back to a 30° crease. Corners are welded on a 1e-4 lattice,
/// since each face carries its own copy of the vertices along its boundary.
pub fn feature_edges(pos: &[[f32; 3]], idx: &[u32], faces: &[[u32; 2]]) -> Vec<[[f32; 3]; 2]> {
    let mut out = Vec::new();
    feature_edges_into(pos, idx, faces, &mut EdgeWork::default(), &mut out);
    out
}

/// The tables `feature_edges` builds, kept to be reused for the next solid.
#[derive(Default)]
pub struct EdgeWork {
    weld: HashMap<[i64; 3], u32>,
    welded: Vec<u32>,
    face_of: Vec<u32>,
    /// Each triangle edge: its welded key, its triangle, and which of the triangle's edges it is.
    half: Vec<(u64, u32, u32)>,
}

/// `feature_edges` into `out`, building its tables in `work`.
pub fn feature_edges_into(pos: &[[f32; 3]], idx: &[u32], faces: &[[u32; 2]], work: &mut EdgeWork, out: &mut Vec<[[f32; 3]; 2]>) {
    let EdgeWork { weld, welded, face_of, half } = work;
    weld.clear();
    welded.clear();
    welded.extend(pos.iter().map(|p| {
        let key = [0, 1, 2].map(|a| (p[a] as f64 * 1e4).round() as i64);
        let next = weld.len() as u32;
        *weld.entry(key).or_insert(next)
    }));
    let ntri = idx.len() / 3;
    face_of.clear();
    face_of.resize(ntri, u32::MAX);
    for (f, &[a, b]) in faces.iter().enumerate() {
        for t in a as usize..=(b as usize).min(ntri.saturating_sub(1)) {
            face_of[t] = f as u32;
        }
    }
    let crease = faces.is_empty();
    let normal = |t: usize| -> [f32; 3] {
        let [a, b, c] = [0, 1, 2].map(|k| pos[idx[3 * t + k] as usize]);
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if l > 0.0 { n.map(|x| x / l) } else { n }
    };
    half.clear();
    for t in 0..ntri {
        let v = [0, 1, 2].map(|k| idx[3 * t + k]);
        let w = v.map(|i| welded[i as usize]);
        if w[0] == w[1] || w[1] == w[2] || w[2] == w[0] {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (w[k], w[(k + 1) % 3]);
            let key = ((a.min(b) as u64) << 32) | a.max(b) as u64;
            half.push((key, t as u32, k as u32));
        }
    }
    half.sort_unstable_by_key(|h| (h.0, h.1));
    out.clear();
    let mut i = 0;
    while i < half.len() {
        let mut j = i + 1;
        while j < half.len() && half[j].0 == half[i].0 {
            j += 1;
        }
        let group = &half[i..j];
        let drawn = if group.len() == 1 {
            true
        } else if crease {
            let n0 = normal(group[0].1 as usize);
            group[1..].iter().any(|h| {
                let n = normal(h.1 as usize);
                n0[0] * n[0] + n0[1] * n[1] + n0[2] * n[2] <= CREASE_COS
            })
        } else {
            let f0 = face_of[group[0].1 as usize];
            f0 == u32::MAX || group[1..].iter().any(|h| face_of[h.1 as usize] != f0)
        };
        if drawn {
            let (_, t, k) = group[0];
            let (t, k) = (t as usize, k as usize);
            out.push([pos[idx[3 * t + k] as usize], pos[idx[3 * t + (k + 1) % 3] as usize]]);
        }
        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cube_of_two_triangle_faces_has_twelve_edges() {
        // Each face its own four vertices, as a B-rep tessellation writes them.
        let mut pos = Vec::new();
        let mut idx = Vec::new();
        let mut faces = Vec::new();
        for axis in 0..3 {
            for side in [0.0f32, 1.0] {
                let base = pos.len() as u32;
                for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                    let mut p = [0.0f32; 3];
                    p[axis] = side;
                    p[(axis + 1) % 3] = u;
                    p[(axis + 2) % 3] = v;
                    pos.push(p);
                }
                let t = (idx.len() / 3) as u32;
                idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                faces.push([t, t + 1]);
            }
        }
        assert_eq!(feature_edges(&pos, &idx, &faces).len(), 12);
        // Without faces, the 30° crease finds the same twelve and not the diagonals.
        assert_eq!(feature_edges(&pos, &idx, &[]).len(), 12);
    }
}
