use glam::Vec3;
use rayon::prelude::*;

use crate::types::SolidMesh;

const DENSE_TRI_THRESHOLD: usize = 250_000;
const PAR_SORT_THRESHOLD: usize = 32_000;
const MAX_DENSE_SEGMENTS: usize = 180_000;

#[inline]
fn quantize_pos(p: [f32; 3]) -> [i64; 3] {
    [
        (p[0] as f64 * 1000.0).round() as i64,
        (p[1] as f64 * 1000.0).round() as i64,
        (p[2] as f64 * 1000.0).round() as i64,
    ]
}

#[derive(Clone, Copy)]
struct HalfEdge {
    key: u64,
    tri: u32,
    face: u32,
}

/// Extract feature / crease / B-rep seam / boundary edges in local solid coordinates.
/// Returns a flat line-list `[a0, b0, a1, b1, ...]`.
pub fn extract_feature_edges(solid: &SolidMesh, crease_angle_deg: f32) -> Vec<[f32; 3]> {
    let vert_count = solid.positions.len();
    let tri_count = solid.indices.len() / 3;
    if vert_count == 0 || tri_count == 0 {
        return Vec::new();
    }

    // 1. Quantize positions to 1e-3 mm so duplicated per-B-rep-face vertices weld across seams.
    let mut quantized: Vec<([i64; 3], u32)> = solid
        .positions
        .iter()
        .enumerate()
        .map(|(i, &p)| (quantize_pos(p), i as u32))
        .collect();

    if quantized.len() >= PAR_SORT_THRESHOLD {
        quantized.par_sort_unstable_by_key(|item| item.0);
    } else {
        quantized.sort_unstable_by_key(|item| item.0);
    }

    let mut qvid = vec![0u32; vert_count];
    let mut qpos: Vec<[f32; 3]> = Vec::with_capacity(vert_count);
    let mut prev_key: Option<[i64; 3]> = None;
    let mut cur_id: u32 = 0;

    for (key, orig_idx) in quantized {
        if prev_key != Some(key) {
            cur_id = qpos.len() as u32;
            qpos.push(solid.positions[orig_idx as usize]);
            prev_key = Some(key);
        }
        qvid[orig_idx as usize] = cur_id;
    }

    // 2. Precompute per-triangle B-rep face index in O(tri_count).
    let mut tri_face = vec![u32::MAX; tri_count];
    for (fi, range) in solid.faces.iter().enumerate() {
        let start = (range[0] as usize).min(tri_count);
        let end = (range[1] as usize).saturating_add(1).min(tri_count);
        if start < end {
            tri_face[start..end].fill(fi as u32);
        }
    }

    // 3. Emit undirected half-edges keyed by packed (min_qvid, max_qvid).
    let mut half_edges: Vec<HalfEdge> = Vec::with_capacity(tri_count * 3);
    for t in 0..tri_count {
        let base = t * 3;
        let i0 = solid.indices[base] as usize;
        let i1 = solid.indices[base + 1] as usize;
        let i2 = solid.indices[base + 2] as usize;
        if i0 >= vert_count || i1 >= vert_count || i2 >= vert_count {
            continue;
        }
        let q0 = qvid[i0];
        let q1 = qvid[i1];
        let q2 = qvid[i2];
        if q0 == q1 || q1 == q2 || q2 == q0 {
            continue;
        }
        let face = tri_face[t];
        let tri = t as u32;
        for (a, b) in [(q0, q1), (q1, q2), (q2, q0)] {
            let (lo, hi) = if a < b { (a, b) } else { (b, a) };
            let key = ((lo as u64) << 32) | (hi as u64);
            half_edges.push(HalfEdge { key, tri, face });
        }
    }

    if half_edges.is_empty() {
        return Vec::new();
    }

    if half_edges.len() >= PAR_SORT_THRESHOLD {
        half_edges.par_sort_unstable_by_key(|e| e.key);
    } else {
        half_edges.sort_unstable_by_key(|e| e.key);
    }

    let is_dense = tri_count > DENSE_TRI_THRESHOLD;
    let effective_angle = if is_dense && !solid.faces.is_empty() {
        crease_angle_deg.clamp(0.0, 180.0).max(40.0)
    } else {
        crease_angle_deg.clamp(0.0, 180.0)
    };
    let cos_thresh = effective_angle.to_radians().cos();

    let tri_normal = |tri_idx: u32| -> Option<Vec3> {
        let base = (tri_idx as usize) * 3;
        let p0 = Vec3::from_array(solid.positions[solid.indices[base] as usize]);
        let p1 = Vec3::from_array(solid.positions[solid.indices[base + 1] as usize]);
        let p2 = Vec3::from_array(solid.positions[solid.indices[base + 2] as usize]);
        let n = (p1 - p0).cross(p2 - p0);
        let len_sq = n.length_squared();
        if len_sq > 1e-16 {
            Some(n / len_sq.sqrt())
        } else {
            None
        }
    };

    let mut primary_out: Vec<[f32; 3]> = Vec::new();
    let mut secondary_crease: Vec<[f32; 3]> = Vec::new();

    let mut idx = 0usize;
    let total = half_edges.len();
    while idx < total {
        let key = half_edges[idx].key;
        let mut end = idx + 1;
        while end < total && half_edges[end].key == key {
            end += 1;
        }
        let group = &half_edges[idx..end];
        idx = end;

        let qa = (key >> 32) as usize;
        let qb = (key & 0xFFFF_FFFF) as usize;
        let pa = qpos[qa];
        let pb = qpos[qb];

        if group.len() == 1 || group.len() > 2 {
            primary_out.push(pa);
            primary_out.push(pb);
            if is_dense && primary_out.len() / 2 >= MAX_DENSE_SEGMENTS {
                break;
            }
            continue;
        }

        let e0 = group[0];
        let e1 = group[1];
        let is_brep_seam = e0.face != e1.face && e0.face != u32::MAX && e1.face != u32::MAX;
        if is_brep_seam {
            primary_out.push(pa);
            primary_out.push(pb);
            if is_dense && primary_out.len() / 2 >= MAX_DENSE_SEGMENTS {
                break;
            }
            continue;
        }

        if let (Some(n0), Some(n1)) = (tri_normal(e0.tri), tri_normal(e1.tri)) {
            if n0.dot(n1) <= cos_thresh + 1e-5 {
                if is_dense {
                    if secondary_crease.len() / 2 < MAX_DENSE_SEGMENTS {
                        secondary_crease.push(pa);
                        secondary_crease.push(pb);
                    }
                } else {
                    primary_out.push(pa);
                    primary_out.push(pb);
                }
            }
        }
    }

    if is_dense {
        let remaining = MAX_DENSE_SEGMENTS.saturating_sub(primary_out.len() / 2);
        let take_verts = (remaining * 2).min(secondary_crease.len());
        primary_out.extend_from_slice(&secondary_crease[..take_verts]);
    }

    primary_out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Aabb, MaterialFinish};
    use glam::DMat4;

    fn solid_from_raw(
        positions: Vec<[f32; 3]>,
        indices: Vec<u32>,
        faces: Vec<[u32; 2]>,
    ) -> SolidMesh {
        let normals = vec![[0.0, 0.0, 1.0]; positions.len()];
        SolidMesh {
            id: "test".into(),
            name: "test".into(),
            body_name: "test".into(),
            material_id: None,
            color: [0.5, 0.5, 0.5, 1.0],
            finish: MaterialFinish::default(),
            transform: DMat4::IDENTITY,
            positions,
            normals,
            indices,
            faces,
            face_sources: None,
            features: Vec::new(),
            bounds: Aabb::empty(),
            source_file: None,
        }
    }

    #[test]
    fn cube_with_duplicated_face_vertices_has_exactly_12_edges() {
        // 6 faces * 4 vertices = 24 duplicated vertices across seams.
        let mut pos = Vec::new();
        let mut idx = Vec::new();
        let mut faces = Vec::new();
        let quads: [[[f32; 3]; 4]; 6] = [
            [[0.0, 0.0, 0.0], [0.0, 10.0, 0.0], [10.0, 10.0, 0.0], [10.0, 0.0, 0.0]],
            [[0.0, 0.0, 10.0], [10.0, 0.0, 10.0], [10.0, 10.0, 10.0], [0.0, 10.0, 10.0]],
            [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 0.0, 10.0], [0.0, 0.0, 10.0]],
            [[10.0, 10.0, 0.0], [0.0, 10.0, 0.0], [0.0, 10.0, 10.0], [10.0, 10.0, 10.0]],
            [[0.0, 10.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 10.0], [0.0, 10.0, 10.0]],
            [[10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [10.0, 10.0, 10.0], [10.0, 0.0, 10.0]],
        ];
        for (fi, q) in quads.iter().enumerate() {
            let base = pos.len() as u32;
            pos.extend_from_slice(q);
            idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            let t0 = (fi * 2) as u32;
            faces.push([t0, t0 + 1]);
        }

        let solid = solid_from_raw(pos, idx, faces);
        let edges = extract_feature_edges(&solid, 30.0);
        // 12 edges = 24 line-list endpoints (no face diagonals!).
        assert_eq!(edges.len(), 24);
    }

    #[test]
    fn emits_coplanar_brep_seam_and_boundary_skips_flat_diagonal() {
        // Two coplanar triangles forming a square, assigned to DIFFERENT B-rep faces.
        let pos = vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ];
        let idx = vec![0, 1, 2, 0, 2, 3];

        // Same face: only 4 boundary edges (8 endpoints).
        let same_face = solid_from_raw(pos.clone(), idx.clone(), vec![[0, 1]]);
        assert_eq!(extract_feature_edges(&same_face, 30.0).len(), 8);

        // Different faces: 4 boundary edges + 1 B-rep seam diagonal = 5 edges (10 endpoints).
        let split_face = solid_from_raw(pos, idx, vec![[0, 0], [1, 1]]);
        assert_eq!(extract_feature_edges(&split_face, 30.0).len(), 10);
    }
}
