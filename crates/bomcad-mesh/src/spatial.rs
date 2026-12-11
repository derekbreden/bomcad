use std::cmp::Ordering;
use std::collections::BinaryHeap;

use anyhow::{Result, bail};
use glam::DVec3;
use rayon::prelude::*;

use crate::types::{
    Aabb, ComputedFitResult, GapResult, OverlapResult, RayHit, Scene, SectionResult,
    SectionSegment, SolidMesh, WhereResult,
};

const BVH_LEAF_SIZE: usize = 8;
const BVH_SAH_BINS: usize = 8;

// ============================================================================
// SolidBvh — Fast World-Space AABB Hierarchy BVH
// ============================================================================

#[derive(Debug, Clone)]
struct BvhNode {
    bounds: Aabb,
    /// For leaf (`tri_count > 0`): start index in `tri_indices`.
    /// For internal (`tri_count == 0`): left child index in `nodes`.
    first: u32,
    tri_count: u32,
    /// For internal node: right child index in `nodes`.
    right: u32,
}

/// Ray hit detail against a `SolidBvh`.
#[derive(Debug, Clone, Copy)]
pub struct BvhRayHit {
    pub triangle_index: u32,
    pub t: f64,
    pub u: f64,
    pub v: f64,
    pub point: DVec3,
    pub geometric_normal: DVec3,
}

/// Triangle intersection summary between two `SolidBvh`s.
#[derive(Debug, Clone)]
pub struct BvhOverlapInfo {
    pub intersecting_pairs: usize,
    pub sample_point: Option<DVec3>,
    pub sample_verts_a: Vec<DVec3>,
    pub sample_verts_b: Vec<DVec3>,
}

/// World-space AABB-hierarchy BVH for sub-millisecond raycast, exact distance, and overlap queries.
#[derive(Debug, Clone)]
pub struct SolidBvh {
    nodes: Vec<BvhNode>,
    tri_indices: Vec<u32>,
    world_verts: Vec<[f64; 3]>,
    indices: Vec<u32>,
}

#[derive(Clone)]
struct TriBuildInfo {
    tri_idx: u32,
    bounds: Aabb,
    centroid: [f64; 3],
}

impl SolidBvh {
    /// Build a world-space BVH for a single `SolidMesh`.
    pub fn build(solid: &SolidMesh) -> Self {
        Self::build_from_solids(&[solid])
    }

    /// Build a combined world-space BVH across one or more solids (e.g. a multi-solid body).
    pub fn build_from_solids(solids: &[&SolidMesh]) -> Self {
        let total_verts: usize = solids.iter().map(|s| s.positions.len()).sum();
        let total_indices: usize = solids.iter().map(|s| s.indices.len()).sum();
        let mut world_verts = Vec::with_capacity(total_verts);
        let mut indices = Vec::with_capacity(total_indices);

        for solid in solids {
            let base = world_verts.len() as u32;
            for &p in &solid.positions {
                let wp = solid.world_point(p);
                world_verts.push([wp.x, wp.y, wp.z]);
            }
            let vlen = solid.positions.len();
            for tri in solid.indices.chunks_exact(3) {
                let i0 = tri[0] as usize;
                let i1 = tri[1] as usize;
                let i2 = tri[2] as usize;
                if i0 < vlen && i1 < vlen && i2 < vlen {
                    indices.push(base + tri[0]);
                    indices.push(base + tri[1]);
                    indices.push(base + tri[2]);
                }
            }
        }

        let tri_count = indices.len() / 3;
        if tri_count == 0 {
            return Self {
                nodes: Vec::new(),
                tri_indices: Vec::new(),
                world_verts,
                indices,
            };
        }

        let mut infos: Vec<TriBuildInfo> = Vec::with_capacity(tri_count);
        for t in 0..tri_count {
            let b = t * 3;
            let p0 = world_verts[indices[b] as usize];
            let p1 = world_verts[indices[b + 1] as usize];
            let p2 = world_verts[indices[b + 2] as usize];
            let mut aabb = Aabb::empty();
            aabb.expand_point(p0);
            aabb.expand_point(p1);
            aabb.expand_point(p2);
            let centroid = [
                (p0[0] + p1[0] + p2[0]) / 3.0,
                (p0[1] + p1[1] + p2[1]) / 3.0,
                (p0[2] + p1[2] + p2[2]) / 3.0,
            ];
            infos.push(TriBuildInfo {
                tri_idx: t as u32,
                bounds: aabb,
                centroid,
            });
        }

        let mut nodes = Vec::with_capacity(tri_count / 2 + 16);
        build_recursive(&mut infos, 0, tri_count, &mut nodes);
        let tri_indices = infos.into_iter().map(|i| i.tri_idx).collect();

        Self {
            nodes,
            tri_indices,
            world_verts,
            indices,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn bounds(&self) -> Aabb {
        self.nodes
            .first()
            .map(|n| n.bounds.clone())
            .unwrap_or_else(Aabb::empty)
    }

    #[inline]
    fn triangle_verts(&self, tri_idx: u32) -> (DVec3, DVec3, DVec3) {
        let base = (tri_idx as usize) * 3;
        let a = DVec3::from_array(self.world_verts[self.indices[base] as usize]);
        let b = DVec3::from_array(self.world_verts[self.indices[base + 1] as usize]);
        let c = DVec3::from_array(self.world_verts[self.indices[base + 2] as usize]);
        (a, b, c)
    }

    #[inline]
    fn triangle_aabb(&self, tri_idx: u32) -> Aabb {
        let base = (tri_idx as usize) * 3;
        let p0 = self.world_verts[self.indices[base] as usize];
        let p1 = self.world_verts[self.indices[base + 1] as usize];
        let p2 = self.world_verts[self.indices[base + 2] as usize];
        let mut b = Aabb::empty();
        b.expand_point(p0);
        b.expand_point(p1);
        b.expand_point(p2);
        b
    }

    /// Möller–Trumbore raycast against BVH returning closest hit with `1e-6 < t < max_t`.
    pub fn raycast(&self, origin: [f64; 3], dir_norm: [f64; 3], max_t: f64) -> Option<BvhRayHit> {
        if self.nodes.is_empty() {
            return None;
        }
        let orig = DVec3::from_array(origin);
        let dir = DVec3::from_array(dir_norm);
        let mut best_t = max_t;
        let mut best: Option<BvhRayHit> = None;

        let mut stack: Vec<(u32, f64)> = Vec::with_capacity(64);
        if let Some(t_root) = self.nodes[0].bounds.intersect_ray(origin, dir_norm, 1e-6, best_t) {
            stack.push((0, t_root));
        }

        while let Some((node_idx, t_entry)) = stack.pop() {
            if t_entry >= best_t {
                continue;
            }
            let node = &self.nodes[node_idx as usize];
            if node.tri_count > 0 {
                let start = node.first as usize;
                let end = start + node.tri_count as usize;
                for &tri_idx in &self.tri_indices[start..end] {
                    let (v0, v1, v2) = self.triangle_verts(tri_idx);
                    if let Some((t, u, v, gn)) =
                        moller_trumbore(orig, dir, v0, v1, v2, 1e-6, best_t)
                    {
                        best_t = t;
                        best = Some(BvhRayHit {
                            triangle_index: tri_idx,
                            t,
                            u,
                            v,
                            point: orig + dir * t,
                            geometric_normal: gn,
                        });
                    }
                }
            } else {
                let l = node.first;
                let r = node.right;
                let tl = self.nodes[l as usize]
                    .bounds
                    .intersect_ray(origin, dir_norm, 1e-6, best_t);
                let tr = self.nodes[r as usize]
                    .bounds
                    .intersect_ray(origin, dir_norm, 1e-6, best_t);
                match (tl, tr) {
                    (Some(dl), Some(dr)) => {
                        // Push farther child first so nearer child is popped first.
                        if dl < dr {
                            stack.push((r, dr));
                            stack.push((l, dl));
                        } else {
                            stack.push((l, dl));
                            stack.push((r, dr));
                        }
                    }
                    (Some(dl), None) => stack.push((l, dl)),
                    (None, Some(dr)) => stack.push((r, dr)),
                    (None, None) => {}
                }
            }
        }
        best
    }

    /// Odd-even ray parity containment test for closed watertight solids.
    pub fn contains_point(&self, point: DVec3) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let p = point.to_array();
        if self.nodes[0].bounds.distance_sq_to_point(p) > 0.0 {
            return false;
        }
        // Skewed unit ray avoids hitting edges/vertices of axis-aligned CAD meshes.
        let dir_v = DVec3::new(0.9743700647852352, 0.17364817766693033, 0.1419822974587326)
            .normalize();
        let dir = dir_v.to_array();
        let mut hits = 0usize;
        let mut stack: Vec<u32> = Vec::with_capacity(64);
        if self.nodes[0]
            .bounds
            .intersect_ray(p, dir, 1e-7, f64::INFINITY)
            .is_some()
        {
            stack.push(0);
        }
        while let Some(node_idx) = stack.pop() {
            let node = &self.nodes[node_idx as usize];
            if node.tri_count > 0 {
                let start = node.first as usize;
                let end = start + node.tri_count as usize;
                for &tri_idx in &self.tri_indices[start..end] {
                    let (v0, v1, v2) = self.triangle_verts(tri_idx);
                    if moller_trumbore(point, dir_v, v0, v1, v2, 1e-7, f64::INFINITY).is_some() {
                        hits += 1;
                    }
                }
            } else {
                let l = node.first;
                let r = node.right;
                if self.nodes[l as usize]
                    .bounds
                    .intersect_ray(p, dir, 1e-7, f64::INFINITY)
                    .is_some()
                {
                    stack.push(l);
                }
                if self.nodes[r as usize]
                    .bounds
                    .intersect_ray(p, dir, 1e-7, f64::INFINITY)
                    .is_some()
                {
                    stack.push(r);
                }
            }
        }
        hits % 2 == 1
    }

    /// Exact closest point on the mesh surface to `query` via BVH branch-and-bound.
    pub fn closest_point(&self, query: DVec3) -> Option<(f64, DVec3)> {
        if self.nodes.is_empty() {
            return None;
        }
        let qp = query.to_array();
        let mut best_d2 = f64::INFINITY;
        let mut best_pt = DVec3::ZERO;
        let mut heap: BinaryHeap<HeapNode> = BinaryHeap::new();
        heap.push(HeapNode {
            dist_sq: self.nodes[0].bounds.distance_sq_to_point(qp),
            a: 0,
            b: 0,
        });

        while let Some(item) = heap.pop() {
            if item.dist_sq >= best_d2 {
                break;
            }
            let node = &self.nodes[item.a as usize];
            if node.tri_count > 0 {
                let start = node.first as usize;
                let end = start + node.tri_count as usize;
                for &tri_idx in &self.tri_indices[start..end] {
                    let (a, b, c) = self.triangle_verts(tri_idx);
                    let cp = closest_point_on_triangle(query, a, b, c);
                    let d2 = (cp - query).length_squared();
                    if d2 < best_d2 {
                        best_d2 = d2;
                        best_pt = cp;
                        if best_d2 <= 1e-24 {
                            return Some((0.0, best_pt));
                        }
                    }
                }
            } else {
                for child in [node.first, node.right] {
                    let d2 = self.nodes[child as usize].bounds.distance_sq_to_point(qp);
                    if d2 < best_d2 {
                        heap.push(HeapNode {
                            dist_sq: d2,
                            a: child,
                            b: 0,
                        });
                    }
                }
            }
        }
        if best_d2.is_finite() {
            Some((best_d2.sqrt(), best_pt))
        } else {
            None
        }
    }

    /// Exact minimum triangle-to-triangle distance between two BVHs via dual-tree branch-and-bound.
    pub fn min_distance_to(&self, other: &SolidBvh) -> Option<(f64, DVec3, DVec3)> {
        if self.nodes.is_empty() || other.nodes.is_empty() {
            return None;
        }

        let mut best_d2 = f64::INFINITY;
        let mut best_pa = DVec3::ZERO;
        let mut best_pb = DVec3::ZERO;

        let mut heap: BinaryHeap<HeapNode> = BinaryHeap::new();
        heap.push(HeapNode {
            dist_sq: self.nodes[0]
                .bounds
                .distance_sq_to_aabb(&other.nodes[0].bounds),
            a: 0,
            b: 0,
        });

        while let Some(pair) = heap.pop() {
            if pair.dist_sq >= best_d2 {
                break;
            }
            let na = &self.nodes[pair.a as usize];
            let nb = &other.nodes[pair.b as usize];

            let a_leaf = na.tri_count > 0;
            let b_leaf = nb.tri_count > 0;

            if a_leaf && b_leaf {
                let sa = na.first as usize;
                let ea = sa + na.tri_count as usize;
                let sb = nb.first as usize;
                let eb = sb + nb.tri_count as usize;
                for &ta in &self.tri_indices[sa..ea] {
                    let ta_box = self.triangle_aabb(ta);
                    if ta_box.distance_sq_to_aabb(&nb.bounds) >= best_d2 {
                        continue;
                    }
                    let (a0, a1, a2) = self.triangle_verts(ta);
                    for &tb in &other.tri_indices[sb..eb] {
                        let tb_box = other.triangle_aabb(tb);
                        if ta_box.distance_sq_to_aabb(&tb_box) >= best_d2 {
                            continue;
                        }
                        let (b0, b1, b2) = other.triangle_verts(tb);
                        let (d2, pa, pb) = tri_tri_distance_sq(a0, a1, a2, b0, b1, b2);
                        if d2 < best_d2 {
                            best_d2 = d2;
                            best_pa = pa;
                            best_pb = pb;
                            if best_d2 <= 1e-20 {
                                return Some((0.0, best_pa, best_pb));
                            }
                        }
                    }
                }
            } else if !a_leaf && (b_leaf || na.bounds.surface_area() >= nb.bounds.surface_area()) {
                for ca in [na.first, na.right] {
                    let d2 = self.nodes[ca as usize].bounds.distance_sq_to_aabb(&nb.bounds);
                    if d2 < best_d2 {
                        heap.push(HeapNode {
                            dist_sq: d2,
                            a: ca,
                            b: pair.b,
                        });
                    }
                }
            } else {
                for cb in [nb.first, nb.right] {
                    let d2 = na.bounds.distance_sq_to_aabb(&other.nodes[cb as usize].bounds);
                    if d2 < best_d2 {
                        heap.push(HeapNode {
                            dist_sq: d2,
                            a: pair.a,
                            b: cb,
                        });
                    }
                }
            }
        }

        if best_d2.is_finite() {
            Some((best_d2.sqrt(), best_pa, best_pb))
        } else {
            None
        }
    }

    /// Dual-tree overlapping BVH traversal counting strictly intersecting triangle pairs.
    pub fn count_intersections(&self, other: &SolidBvh) -> BvhOverlapInfo {
        let mut info = BvhOverlapInfo {
            intersecting_pairs: 0,
            sample_point: None,
            sample_verts_a: Vec::new(),
            sample_verts_b: Vec::new(),
        };
        if self.nodes.is_empty() || other.nodes.is_empty() {
            return info;
        }
        if !self.nodes[0].bounds.overlaps_eps(&other.nodes[0].bounds, 1e-6) {
            return info;
        }

        let mut stack: Vec<(u32, u32)> = Vec::with_capacity(128);
        stack.push((0, 0));

        while let Some((ia, ib)) = stack.pop() {
            let na = &self.nodes[ia as usize];
            let nb = &other.nodes[ib as usize];
            if !na.bounds.overlaps_eps(&nb.bounds, 1e-6) {
                continue;
            }
            let a_leaf = na.tri_count > 0;
            let b_leaf = nb.tri_count > 0;

            if a_leaf && b_leaf {
                let sa = na.first as usize;
                let ea = sa + na.tri_count as usize;
                let sb = nb.first as usize;
                let eb = sb + nb.tri_count as usize;
                for &ta in &self.tri_indices[sa..ea] {
                    let ta_box = self.triangle_aabb(ta);
                    if !ta_box.overlaps_eps(&nb.bounds, 1e-6) {
                        continue;
                    }
                    let (a0, a1, a2) = self.triangle_verts(ta);
                    for &tb in &other.tri_indices[sb..eb] {
                        let tb_box = other.triangle_aabb(tb);
                        if !ta_box.overlaps_eps(&tb_box, 1e-6) {
                            continue;
                        }
                        let (b0, b1, b2) = other.triangle_verts(tb);
                        if let Some(contact) = tri_tri_intersect(a0, a1, a2, b0, b1, b2, true) {
                            info.intersecting_pairs += 1;
                            if info.sample_point.is_none() {
                                info.sample_point = Some(contact);
                            }
                            if info.sample_verts_a.len() < 128 {
                                info.sample_verts_a.extend_from_slice(&[a0, a1, a2]);
                            }
                            if info.sample_verts_b.len() < 128 {
                                info.sample_verts_b.extend_from_slice(&[b0, b1, b2]);
                            }
                        }
                    }
                }
            } else if !a_leaf && (b_leaf || na.bounds.surface_area() >= nb.bounds.surface_area()) {
                stack.push((na.first, ib));
                stack.push((na.right, ib));
            } else {
                stack.push((ia, nb.first));
                stack.push((ia, nb.right));
            }
        }
        info
    }
}

#[derive(Clone, Copy)]
struct HeapNode {
    dist_sq: f64,
    a: u32,
    b: u32,
}

impl PartialEq for HeapNode {
    fn eq(&self, other: &Self) -> bool {
        self.dist_sq == other.dist_sq
    }
}

impl Eq for HeapNode {}

impl PartialOrd for HeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by `dist_sq`.
        other
            .dist_sq
            .partial_cmp(&self.dist_sq)
            .unwrap_or(Ordering::Equal)
    }
}

fn build_recursive(
    infos: &mut [TriBuildInfo],
    start: usize,
    end: usize,
    nodes: &mut Vec<BvhNode>,
) -> u32 {
    let node_idx = nodes.len() as u32;
    let mut bounds = Aabb::empty();
    let mut centroid_bounds = Aabb::empty();
    for info in &infos[start..end] {
        bounds.merge(&info.bounds);
        centroid_bounds.expand_point(info.centroid);
    }

    let count = end - start;
    if count <= BVH_LEAF_SIZE {
        nodes.push(BvhNode {
            bounds,
            first: start as u32,
            tri_count: count as u32,
            right: 0,
        });
        return node_idx;
    }

    let csize = centroid_bounds.size();
    let axis = if csize[0] >= csize[1] && csize[0] >= csize[2] {
        0
    } else if csize[1] >= csize[2] {
        1
    } else {
        2
    };

    let mid = if csize[axis] <= 1e-12 {
        start + count / 2
    } else {
        // Binned SAH split.
        let mut bin_bounds = vec![Aabb::empty(); BVH_SAH_BINS];
        let mut bin_counts = [0usize; BVH_SAH_BINS];
        let inv_extent = (BVH_SAH_BINS as f64) / csize[axis];
        let cmin = centroid_bounds.min[axis];

        for info in &infos[start..end] {
            let b = (((info.centroid[axis] - cmin) * inv_extent) as usize).min(BVH_SAH_BINS - 1);
            bin_counts[b] += 1;
            bin_bounds[b].merge(&info.bounds);
        }

        let mut left_area = [0.0f64; BVH_SAH_BINS - 1];
        let mut left_cnt = [0usize; BVH_SAH_BINS - 1];
        let mut run_box = Aabb::empty();
        let mut run_cnt = 0usize;
        for i in 0..(BVH_SAH_BINS - 1) {
            run_box.merge(&bin_bounds[i]);
            run_cnt += bin_counts[i];
            left_area[i] = run_box.surface_area();
            left_cnt[i] = run_cnt;
        }

        let mut best_cost = f64::INFINITY;
        let mut best_split = BVH_SAH_BINS / 2;
        run_box = Aabb::empty();
        run_cnt = 0;
        for i in (1..BVH_SAH_BINS).rev() {
            run_box.merge(&bin_bounds[i]);
            run_cnt += bin_counts[i];
            let l_cnt = left_cnt[i - 1];
            if l_cnt == 0 || run_cnt == 0 {
                continue;
            }
            let cost = (l_cnt as f64) * left_area[i - 1] + (run_cnt as f64) * run_box.surface_area();
            if cost < best_cost {
                best_cost = cost;
                best_split = i;
            }
        }

        let split_coord = cmin + (best_split as f64) * (csize[axis] / BVH_SAH_BINS as f64);
        let mut i = start;
        let mut j = end;
        while i < j {
            if infos[i].centroid[axis] < split_coord {
                i += 1;
            } else {
                j -= 1;
                infos.swap(i, j);
            }
        }
        if i == start || i == end {
            start + count / 2
        } else {
            i
        }
    };

    nodes.push(BvhNode {
        bounds,
        first: 0,
        tri_count: 0,
        right: 0,
    });
    let left_idx = build_recursive(infos, start, mid, nodes);
    let right_idx = build_recursive(infos, mid, end, nodes);
    nodes[node_idx as usize].first = left_idx;
    nodes[node_idx as usize].right = right_idx;
    node_idx
}

// ============================================================================
// Exact Geometry Primitives (f64)
// ============================================================================

fn moller_trumbore(
    orig: DVec3,
    dir: DVec3,
    v0: DVec3,
    v1: DVec3,
    v2: DVec3,
    t_min: f64,
    t_max: f64,
) -> Option<(f64, f64, f64, DVec3)> {
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let pvec = dir.cross(e2);
    let det = e1.dot(pvec);
    if det.abs() < 1e-14 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = orig - v0;
    let u = tvec.dot(pvec) * inv_det;
    if !(-1e-9..=1.0 + 1e-9).contains(&u) {
        return None;
    }
    let qvec = tvec.cross(e1);
    let v = dir.dot(qvec) * inv_det;
    if v < -1e-9 || u + v > 1.0 + 1e-9 {
        return None;
    }
    let t = e2.dot(qvec) * inv_det;
    if t > t_min && t < t_max {
        let gn = e1.cross(e2).normalize_or_zero();
        Some((t, u.clamp(0.0, 1.0), v.clamp(0.0, 1.0), gn))
    } else {
        None
    }
}

/// Exact closest point on triangle `(a, b, c)` to point `p` (Ericson §5.1.5).
fn closest_point_on_triangle(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> DVec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let denom = d1 - d3;
        let v = if denom.abs() > 1e-24 { d1 / denom } else { 0.0 };
        return a + ab * v;
    }

    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let denom = d2 - d6;
        let w = if denom.abs() > 1e-24 { d2 / denom } else { 0.0 };
        return a + ac * w;
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let denom = (d4 - d3) + (d5 - d6);
        let w = if denom.abs() > 1e-24 {
            (d4 - d3) / denom
        } else {
            0.0
        };
        return b + (c - b) * w;
    }

    let denom_sum = va + vb + vc;
    if denom_sum.abs() <= 1e-24 {
        return a;
    }
    let denom = 1.0 / denom_sum;
    let v = vb * denom;
    let w = vc * denom;
    a + ab * v + ac * w
}

/// Exact closest points between segments `(p1, q1)` and `(p2, q2)` (Ericson §5.1.9).
fn closest_points_segment_segment(p1: DVec3, q1: DVec3, p2: DVec3, q2: DVec3) -> (DVec3, DVec3) {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);

    let (s, t) = if a <= 1e-24 && e <= 1e-24 {
        (0.0, 0.0)
    } else if a <= 1e-24 {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = d1.dot(r);
        if e <= 1e-24 {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            let mut s = if denom.abs() > 1e-24 {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t)
        }
    };

    (p1 + d1 * s, p2 + d2 * t)
}

/// Exact Euclidean squared minimum distance between two 3D triangles.
fn tri_tri_distance_sq(
    a0: DVec3,
    a1: DVec3,
    a2: DVec3,
    b0: DVec3,
    b1: DVec3,
    b2: DVec3,
) -> (f64, DVec3, DVec3) {
    if let Some(contact) = tri_tri_intersect(a0, a1, a2, b0, b1, b2, false) {
        return (0.0, contact, contact);
    }

    let mut best_d2 = f64::INFINITY;
    let mut best_pa = a0;
    let mut best_pb = b0;

    // 9 edge-edge pairs.
    let edges_a = [(a0, a1), (a1, a2), (a2, a0)];
    let edges_b = [(b0, b1), (b1, b2), (b2, b0)];
    for (p1, q1) in edges_a {
        for (p2, q2) in edges_b {
            let (c1, c2) = closest_points_segment_segment(p1, q1, p2, q2);
            let d2 = (c1 - c2).length_squared();
            if d2 < best_d2 {
                best_d2 = d2;
                best_pa = c1;
                best_pb = c2;
            }
        }
    }

    // 6 vertex-triangle pairs.
    for va in [a0, a1, a2] {
        let cb = closest_point_on_triangle(va, b0, b1, b2);
        let d2 = (va - cb).length_squared();
        if d2 < best_d2 {
            best_d2 = d2;
            best_pa = va;
            best_pb = cb;
        }
    }
    for vb in [b0, b1, b2] {
        let ca = closest_point_on_triangle(vb, a0, a1, a2);
        let d2 = (ca - vb).length_squared();
        if d2 < best_d2 {
            best_d2 = d2;
            best_pa = ca;
            best_pb = vb;
        }
    }

    (best_d2, best_pa, best_pb)
}

/// Möller triangle-triangle intersection test returning a witness contact point.
///
/// When `strict == true` (used for 3D solid overlap detection), rejects flush-touching
/// opposing coplanar faces and grazing vertex/edge contacts with zero penetration.
fn tri_tri_intersect(
    a0: DVec3,
    a1: DVec3,
    a2: DVec3,
    b0: DVec3,
    b1: DVec3,
    b2: DVec3,
    strict: bool,
) -> Option<DVec3> {
    let n1_raw = (a1 - a0).cross(a2 - a0);
    let n2_raw = (b1 - b0).cross(b2 - b0);
    let l1 = n1_raw.length();
    let l2 = n2_raw.length();
    if l1 <= 1e-12 || l2 <= 1e-12 {
        return None;
    }
    let u1 = n1_raw / l1;
    let u2 = n2_raw / l2;

    let eps = if strict { 1e-6 } else { 1e-9 };

    let db = [(b0 - a0).dot(u1), (b1 - a0).dot(u1), (b2 - a0).dot(u1)];
    let db_min = db[0].min(db[1]).min(db[2]);
    let db_max = db[0].max(db[1]).max(db[2]);
    if db_min > eps || db_max < -eps {
        return None;
    }

    let da = [(a0 - b0).dot(u2), (a1 - b0).dot(u2), (a2 - b0).dot(u2)];
    let da_min = da[0].min(da[1]).min(da[2]);
    let da_max = da[0].max(da[1]).max(da[2]);
    if da_min > eps || da_max < -eps {
        return None;
    }

    let line_dir = u1.cross(u2);
    let line_len_sq = line_dir.length_squared();

    // Coplanar triangles.
    if line_len_sq <= 1e-12 {
        if strict && u1.dot(u2) <= 0.0 {
            // Opposing flush-touching faces are boundary contact, not solid interpenetration.
            return None;
        }
        return coplanar_tri_tri_contact(a0, a1, a2, b0, b1, b2, u1, strict);
    }

    if strict {
        let a_straddles = da_min < -eps && da_max > eps;
        let b_straddles = db_min < -eps && db_max > eps;
        if !a_straddles && !b_straddles {
            return None;
        }
    }

    let d_unit = line_dir / line_len_sq.sqrt();
    let (t1_min, t1_max, p1_min, p1_max) =
        tri_plane_interval([a0, a1, a2], da, d_unit)?;
    let (t2_min, t2_max, p2_min, p2_max) =
        tri_plane_interval([b0, b1, b2], db, d_unit)?;

    let ov_min = t1_min.max(t2_min);
    let ov_max = t1_max.min(t2_max);
    let overlap_len = ov_max - ov_min;

    if strict {
        if overlap_len <= eps {
            return None;
        }
    } else if overlap_len < -eps {
        return None;
    }

    // Reconstruct a witness 3D point at the midpoint of the overlapping line interval.
    let mid_t = 0.5 * (ov_min + ov_max);
    let witness = if (t1_max - t1_min).abs() > 1e-12 {
        let alpha = ((mid_t - t1_min) / (t1_max - t1_min)).clamp(0.0, 1.0);
        p1_min.lerp(p1_max, alpha)
    } else if (t2_max - t2_min).abs() > 1e-12 {
        let alpha = ((mid_t - t2_min) / (t2_max - t2_min)).clamp(0.0, 1.0);
        p2_min.lerp(p2_max, alpha)
    } else {
        0.5 * (p1_min + p2_min)
    };
    Some(witness)
}

fn tri_plane_interval(
    verts: [DVec3; 3],
    dists: [f64; 3],
    d_unit: DVec3,
) -> Option<(f64, f64, DVec3, DVec3)> {
    let mut pts: Vec<(f64, DVec3)> = Vec::with_capacity(6);
    for i in 0..3 {
        let j = (i + 1) % 3;
        let di = dists[i];
        let dj = dists[j];
        if di.abs() <= 1e-9 {
            pts.push((verts[i].dot(d_unit), verts[i]));
        }
        if (di < -1e-9 && dj > 1e-9) || (di > 1e-9 && dj < -1e-9) {
            let t = di / (di - dj);
            let p = verts[i] + (verts[j] - verts[i]) * t;
            pts.push((p.dot(d_unit), p));
        }
    }
    if pts.is_empty() {
        return None;
    }
    let mut min_item = pts[0];
    let mut max_item = pts[0];
    for item in pts.into_iter().skip(1) {
        if item.0 < min_item.0 {
            min_item = item;
        }
        if item.0 > max_item.0 {
            max_item = item;
        }
    }
    Some((min_item.0, max_item.0, min_item.1, max_item.1))
}

/// 2D Sutherland–Hodgman clipping for coplanar triangle-triangle overlap.
fn coplanar_tri_tri_contact(
    a0: DVec3,
    a1: DVec3,
    a2: DVec3,
    b0: DVec3,
    b1: DVec3,
    b2: DVec3,
    normal: DVec3,
    strict: bool,
) -> Option<DVec3> {
    let ref_up = if normal.z.abs() < 0.9 {
        DVec3::Z
    } else {
        DVec3::X
    };
    let u = ref_up.cross(normal).normalize_or_zero();
    let v = normal.cross(u).normalize_or_zero();
    let project = |p: DVec3| -> [f64; 2] {
        let d = p - a0;
        [d.dot(u), d.dot(v)]
    };

    let mut poly_a = vec![project(a0), project(a1), project(a2)];
    let mut poly_b = vec![project(b0), project(b1), project(b2)];

    let ensure_ccw = |poly: &mut Vec<[f64; 2]>| {
        let area = polygon_signed_area_2d(poly);
        if area < 0.0 {
            poly.reverse();
        }
    };
    ensure_ccw(&mut poly_a);
    ensure_ccw(&mut poly_b);

    let mut clipped = poly_a;
    for i in 0..poly_b.len() {
        let c1 = poly_b[i];
        let c2 = poly_b[(i + 1) % poly_b.len()];
        clipped = clip_polygon_halfplane(&clipped, c1, c2);
        if clipped.is_empty() {
            return None;
        }
    }

    let area = polygon_signed_area_2d(&clipped).abs();
    if strict {
        if area <= 1e-6 {
            return None;
        }
    } else if clipped.is_empty() {
        return None;
    }

    let mut cx = 0.0;
    let mut cy = 0.0;
    for p in &clipped {
        cx += p[0];
        cy += p[1];
    }
    let inv = 1.0 / (clipped.len() as f64);
    Some(a0 + u * (cx * inv) + v * (cy * inv))
}

fn polygon_signed_area_2d(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut a = 0.0;
    for i in 0..poly.len() {
        let p = poly[i];
        let q = poly[(i + 1) % poly.len()];
        a += p[0] * q[1] - q[0] * p[1];
    }
    0.5 * a
}

fn clip_polygon_halfplane(poly: &[[f64; 2]], a: [f64; 2], b: [f64; 2]) -> Vec<[f64; 2]> {
    let mut out = Vec::with_capacity(poly.len() + 2);
    if poly.is_empty() {
        return out;
    }
    let ex = b[0] - a[0];
    let ey = b[1] - a[1];
    let side = |p: [f64; 2]| -> f64 { ex * (p[1] - a[1]) - ey * (p[0] - a[0]) };

    let mut prev = *poly.last().unwrap();
    let mut prev_s = side(prev);
    for &curr in poly {
        let curr_s = side(curr);
        let prev_in = prev_s >= -1e-9;
        let curr_in = curr_s >= -1e-9;
        if curr_in {
            if !prev_in {
                let denom = prev_s - curr_s;
                if denom.abs() > 1e-18 {
                    let t = prev_s / denom;
                    out.push([
                        prev[0] + (curr[0] - prev[0]) * t,
                        prev[1] + (curr[1] - prev[1]) * t,
                    ]);
                }
            }
            out.push(curr);
        } else if prev_in {
            let denom = prev_s - curr_s;
            if denom.abs() > 1e-18 {
                let t = prev_s / denom;
                out.push([
                    prev[0] + (curr[0] - prev[0]) * t,
                    prev[1] + (curr[1] - prev[1]) * t,
                ]);
            }
        }
        prev = curr;
        prev_s = curr_s;
    }
    out
}

// ============================================================================
// Solid Query Resolution
// ============================================================================

fn resolve_solid_group<'a>(scene: &'a Scene, query: &str) -> Result<(String, Vec<&'a SolidMesh>)> {
    let q = query.trim();
    if q.is_empty() {
        bail!("solid query cannot be empty");
    }
    let ql = q.to_ascii_lowercase();

    // 1. Exact match on solid.name or solid.id.
    if let Some(s) = scene.solids.iter().find(|s| s.name == q || s.id == q) {
        return Ok((s.name.clone(), vec![s]));
    }
    // 2. Case-insensitive exact match on solid.name.
    if let Some(s) = scene
        .solids
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(q))
    {
        return Ok((s.name.clone(), vec![s]));
    }
    // 3. Exact match on body_name (handles multi-solid parts like "compressor" -> compressor/1, /2).
    let by_body: Vec<&SolidMesh> = scene
        .solids
        .iter()
        .filter(|s| s.body_name.eq_ignore_ascii_case(q))
        .collect();
    if !by_body.is_empty() {
        let label = by_body[0].body_name.clone();
        return Ok((label, by_body));
    }
    // 4. Exact match on material_id.
    let by_mat: Vec<&SolidMesh> = scene
        .solids
        .iter()
        .filter(|s| {
            s.material_id
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(q))
        })
        .collect();
    if !by_mat.is_empty() {
        let label = by_mat[0].body_name.clone();
        return Ok((label, by_mat));
    }
    // 5. Case-insensitive substring match on name, body_name, or material_id.
    let mut sub_matches: Vec<&SolidMesh> = scene
        .solids
        .iter()
        .filter(|s| {
            s.name.to_ascii_lowercase().contains(&ql)
                || s.body_name.to_ascii_lowercase().contains(&ql)
                || s.material_id
                    .as_deref()
                    .is_some_and(|m| m.to_ascii_lowercase().contains(&ql))
        })
        .collect();
    if !sub_matches.is_empty() {
        // Prefer shortest matching body_name and group all solids of that body together.
        sub_matches.sort_by_key(|s| s.body_name.len());
        let chosen_body = sub_matches[0].body_name.clone();
        let grouped: Vec<&SolidMesh> = sub_matches
            .into_iter()
            .filter(|s| s.body_name == chosen_body)
            .collect();
        let label = if grouped.len() == 1 {
            grouped[0].name.clone()
        } else {
            chosen_body
        };
        return Ok((label, grouped));
    }

    let sample_names: Vec<&str> = scene
        .solids
        .iter()
        .take(8)
        .map(|s| s.name.as_str())
        .collect();
    bail!(
        "no solid matching '{}' in scene '{}' (available examples: {})",
        query,
        scene.model_key,
        sample_names.join(", ")
    )
}

// ============================================================================
// Public Spatial Queries
// ============================================================================

/// Locate a solid (exact or substring match on `name` / `body_name` / `material_id`)
/// and compute exact world bounds, signed triangle volume, and surface area.
pub fn where_solid(scene: &Scene, query: &str) -> Result<WhereResult> {
    let (label, group) = resolve_solid_group(scene, query)?;
    let mut bounds = Aabb::empty();
    let mut triangles = 0usize;
    let mut vertices = 0usize;
    let mut faces = 0usize;
    let mut volume_mm3 = 0.0f64;
    let mut surface_area_mm2 = 0.0f64;

    for s in &group {
        bounds.merge(&s.bounds);
        triangles += s.triangle_count();
        vertices += s.positions.len();
        faces += s.faces.len();

        let ref_pt = if s.bounds.is_valid() {
            DVec3::from_array(s.bounds.center())
        } else {
            DVec3::ZERO
        };

        let mut solid_vol6 = 0.0f64;
        let vlen = s.positions.len();
        for tri in s.indices.chunks_exact(3) {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= vlen || i1 >= vlen || i2 >= vlen {
                continue;
            }
            let p0 = s.world_point(s.positions[i0]) - ref_pt;
            let p1 = s.world_point(s.positions[i1]) - ref_pt;
            let p2 = s.world_point(s.positions[i2]) - ref_pt;
            solid_vol6 += p0.dot(p1.cross(p2));
            surface_area_mm2 += 0.5 * (p1 - p0).cross(p2 - p0).length();
        }
        volume_mm3 += (solid_vol6 / 6.0).abs();
    }

    let first = group[0];
    Ok(WhereResult {
        solid: label,
        body_name: first.body_name.clone(),
        material_id: first.material_id.clone(),
        min: bounds.min,
        max: bounds.max,
        center: bounds.center(),
        size: bounds.size(),
        triangles,
        vertices,
        faces,
        volume_mm3,
        surface_area_mm2,
    })
}

/// Measure exact minimum triangle-to-triangle distance between two solids using BVH branch-and-bound.
pub fn measure_gap(scene: &Scene, a: &str, b: &str) -> Result<GapResult> {
    let (label_a, group_a) = resolve_solid_group(scene, a)?;
    let (label_b, group_b) = resolve_solid_group(scene, b)?;
    let bvh_a = SolidBvh::build_from_solids(&group_a);
    let bvh_b = SolidBvh::build_from_solids(&group_b);
    measure_gap_bvhs(&label_a, &bvh_a, &label_b, &bvh_b)
}

fn measure_gap_bvhs(
    label_a: &str,
    bvh_a: &SolidBvh,
    label_b: &str,
    bvh_b: &SolidBvh,
) -> Result<GapResult> {
    let Some((dist, pa, pb)) = bvh_a.min_distance_to(bvh_b) else {
        bail!("cannot measure gap: empty mesh on '{label_a}' or '{label_b}'");
    };
    let overlapping = if dist <= 1e-6 {
        check_overlap_bvhs(label_a, bvh_a, label_b, bvh_b).overlaps
    } else {
        false
    };
    let delta = pb - pa;
    let dlen = delta.length();
    let direction = if dlen > 1e-12 {
        (delta / dlen).to_array()
    } else {
        [0.0, 0.0, 0.0]
    };

    Ok(GapResult {
        solid_a: label_a.to_string(),
        solid_b: label_b.to_string(),
        distance_mm: dist,
        overlapping,
        point_a: pa.to_array(),
        point_b: pb.to_array(),
        direction,
    })
}

/// BVH-accelerated overlap & penetration check between two solids.
pub fn check_overlap(scene: &Scene, a: &str, b: &str) -> Result<OverlapResult> {
    let (label_a, group_a) = resolve_solid_group(scene, a)?;
    let (label_b, group_b) = resolve_solid_group(scene, b)?;
    let bvh_a = SolidBvh::build_from_solids(&group_a);
    let bvh_b = SolidBvh::build_from_solids(&group_b);
    Ok(check_overlap_bvhs(&label_a, &bvh_a, &label_b, &bvh_b))
}

fn check_overlap_bvhs(
    label_a: &str,
    bvh_a: &SolidBvh,
    label_b: &str,
    bvh_b: &SolidBvh,
) -> OverlapResult {
    let ba = bvh_a.bounds();
    let bb = bvh_b.bounds();
    if !ba.overlaps_eps(&bb, 1e-6) {
        let min_dist = bvh_a.min_distance_to(bvh_b).map(|(d, _, _)| d).unwrap_or(0.0);
        return OverlapResult {
            solid_a: label_a.to_string(),
            solid_b: label_b.to_string(),
            overlaps: false,
            intersecting_triangle_pairs: 0,
            min_distance_mm: min_dist,
            estimated_penetration_mm: 0.0,
            sample_point: None,
        };
    }

    let ov = bvh_a.count_intersections(bvh_b);
    let overlap_box = Aabb {
        min: [
            ba.min[0].max(bb.min[0]),
            ba.min[1].max(bb.min[1]),
            ba.min[2].max(bb.min[2]),
        ],
        max: [
            ba.max[0].min(bb.max[0]),
            ba.max[1].min(bb.max[1]),
            ba.max[2].min(bb.max[2]),
        ],
    };
    let ov_size = overlap_box.size();
    let has_3d_overlap_box =
        overlap_box.is_valid() && ov_size[0] > 1e-5 && ov_size[1] > 1e-5 && ov_size[2] > 1e-5;

    // Check containment when 0 triangles cross (e.g. one solid completely nested inside another).
    let mut nested_sample: Option<DVec3> = None;
    if ov.intersecting_pairs == 0 && has_3d_overlap_box {
        let center = DVec3::from_array(overlap_box.center());
        if bvh_a.contains_point(center) && bvh_b.contains_point(center) {
            nested_sample = Some(center);
        } else {
            // Probe vertices of A inside overlap_box against B, and vice-versa.
            let step_a = (bvh_a.world_verts.len() / 32).max(1);
            for v in bvh_a.world_verts.iter().step_by(step_a) {
                if overlap_box.distance_sq_to_point(*v) <= 1e-8 {
                    let pt = DVec3::from_array(*v);
                    if bvh_b.contains_point(pt) {
                        nested_sample = Some(pt);
                        break;
                    }
                }
            }
            if nested_sample.is_none() {
                let step_b = (bvh_b.world_verts.len() / 32).max(1);
                for v in bvh_b.world_verts.iter().step_by(step_b) {
                    if overlap_box.distance_sq_to_point(*v) <= 1e-8 {
                        let pt = DVec3::from_array(*v);
                        if bvh_a.contains_point(pt) {
                            nested_sample = Some(pt);
                            break;
                        }
                    }
                }
            }
        }
    }

    let overlaps = ov.intersecting_pairs > 0 || nested_sample.is_some();
    if !overlaps {
        let min_dist = bvh_a.min_distance_to(bvh_b).map(|(d, _, _)| d).unwrap_or(0.0);
        return OverlapResult {
            solid_a: label_a.to_string(),
            solid_b: label_b.to_string(),
            overlaps: false,
            intersecting_triangle_pairs: 0,
            min_distance_mm: min_dist,
            estimated_penetration_mm: 0.0,
            sample_point: None,
        };
    }

    let penetration = estimate_penetration_depth(bvh_a, bvh_b, &overlap_box, &ov);
    let sample_point = ov.sample_point.or(nested_sample).map(|p| p.to_array());

    OverlapResult {
        solid_a: label_a.to_string(),
        solid_b: label_b.to_string(),
        overlaps: true,
        intersecting_triangle_pairs: ov.intersecting_pairs,
        min_distance_mm: 0.0,
        estimated_penetration_mm: penetration,
        sample_point,
    }
}

fn estimate_penetration_depth(
    bvh_a: &SolidBvh,
    bvh_b: &SolidBvh,
    overlap_box: &Aabb,
    ov: &BvhOverlapInfo,
) -> f64 {
    let mut max_depth = 0.0f64;

    // 1. Measure vertices of intersecting triangles (and sampled vertices in overlap_box) inside other solid.
    let mut candidates_a: Vec<DVec3> = ov.sample_verts_a.clone();
    let step_a = (bvh_a.world_verts.len() / 128).max(1);
    for v in bvh_a.world_verts.iter().step_by(step_a) {
        if overlap_box.distance_sq_to_point(*v) <= 1e-6 {
            candidates_a.push(DVec3::from_array(*v));
        }
    }
    for v in candidates_a {
        if bvh_b.contains_point(v) {
            if let Some((d, _)) = bvh_b.closest_point(v) {
                if d > max_depth {
                    max_depth = d;
                }
            }
        }
    }

    let mut candidates_b: Vec<DVec3> = ov.sample_verts_b.clone();
    let step_b = (bvh_b.world_verts.len() / 128).max(1);
    for v in bvh_b.world_verts.iter().step_by(step_b) {
        if overlap_box.distance_sq_to_point(*v) <= 1e-6 {
            candidates_b.push(DVec3::from_array(*v));
        }
    }
    for v in candidates_b {
        if bvh_a.contains_point(v) {
            if let Some((d, _)) = bvh_a.closest_point(v) {
                if d > max_depth {
                    max_depth = d;
                }
            }
        }
    }

    // 2. Probe a 3x3x3 grid inside the overlap AABB: for interior points inside BOTH solids,
    //    `dist(p, A) + dist(p, B)` recovers exact depth even when vertices sit on shared faces!
    let ov_size = overlap_box.size();
    if overlap_box.is_valid() && ov_size[0] > 1e-6 && ov_size[1] > 1e-6 && ov_size[2] > 1e-6 {
        for ix in 1..=3 {
            let fx = (ix as f64) * 0.25;
            let x = overlap_box.min[0] + ov_size[0] * fx;
            for iy in 1..=3 {
                let fy = (iy as f64) * 0.25;
                let y = overlap_box.min[1] + ov_size[1] * fy;
                for iz in 1..=3 {
                    let fz = (iz as f64) * 0.25;
                    let z = overlap_box.min[2] + ov_size[2] * fz;
                    let p = DVec3::new(x, y, z);
                    if bvh_a.contains_point(p) && bvh_b.contains_point(p) {
                        if let (Some((da, _)), Some((db, _))) =
                            (bvh_a.closest_point(p), bvh_b.closest_point(p))
                        {
                            let d = 2.0 * da.min(db);
                            if d > max_depth {
                                max_depth = d;
                            }
                        }
                    }
                }
            }
        }
    }

    if max_depth <= 1e-9 && overlap_box.is_valid() {
        // Fallback for open/sheet intersections with no volumetric interior: smallest positive AABB overlap axis.
        let min_axis = ov_size
            .iter()
            .copied()
            .filter(|&s| s > 1e-9)
            .fold(f64::INFINITY, f64::min);
        if min_axis.is_finite() {
            max_depth = min_axis;
        }
    }
    max_depth
}

/// BVH-accelerated Möller–Trumbore raycast across all visible solids in a `Scene`.
pub fn raycast_scene(
    scene: &Scene,
    origin: [f64; 3],
    dir: [f64; 3],
    hidden: &[String],
) -> Option<RayHit> {
    let dir_v = DVec3::from_array(dir);
    let dlen = dir_v.length();
    if !dir_v.is_finite() || !DVec3::from_array(origin).is_finite() || dlen <= 1e-12 {
        return None;
    }
    let dir_norm_v = dir_v / dlen;
    let dir_norm = dir_norm_v.to_array();

    // Broad-phase AABB cull & sort by nearest entry distance.
    let mut candidates: Vec<(f64, usize)> = Vec::new();
    for (idx, solid) in scene.solids.iter().enumerate() {
        if is_solid_hidden(solid, hidden) || solid.indices.len() < 3 {
            continue;
        }
        if let Some(t_near) = solid.bounds.intersect_ray(origin, dir_norm, 1e-6, f64::INFINITY) {
            candidates.push((t_near, idx));
        }
    }
    candidates.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));

    let mut best_t = f64::INFINITY;
    let mut best_hit: Option<(usize, BvhRayHit)> = None;

    for (t_near, sidx) in candidates {
        if t_near >= best_t {
            break;
        }
        let solid = &scene.solids[sidx];
        let hit = if solid.triangle_count() <= 64 {
            raycast_solid_direct(solid, DVec3::from_array(origin), dir_norm_v, best_t)
        } else {
            let bvh = SolidBvh::build(solid);
            bvh.raycast(origin, dir_norm, best_t)
        };
        if let Some(h) = hit {
            best_t = h.t;
            best_hit = Some((sidx, h));
        }
    }

    let (sidx, hit) = best_hit?;
    let solid = &scene.solids[sidx];

    // Interpolate vertex normal in world space when available, falling back to geometric normal.
    let world_normal = {
        let base = (hit.triangle_index as usize) * 3;
        let vlen = solid.normals.len();
        if base + 2 < solid.indices.len() {
            let i0 = solid.indices[base] as usize;
            let i1 = solid.indices[base + 1] as usize;
            let i2 = solid.indices[base + 2] as usize;
            if i0 < vlen && i1 < vlen && i2 < vlen {
                let w = (1.0 - hit.u - hit.v).max(0.0);
                let n0 = solid.world_normal(solid.normals[i0]);
                let n1 = solid.world_normal(solid.normals[i1]);
                let n2 = solid.world_normal(solid.normals[i2]);
                let interp = DVec3::new(
                    n0.x as f64 * w + n1.x as f64 * hit.u + n2.x as f64 * hit.v,
                    n0.y as f64 * w + n1.y as f64 * hit.u + n2.y as f64 * hit.v,
                    n0.z as f64 * w + n1.z as f64 * hit.u + n2.z as f64 * hit.v,
                );
                let len = interp.length();
                if len > 1e-12 {
                    interp / len
                } else {
                    hit.geometric_normal
                }
            } else {
                hit.geometric_normal
            }
        } else {
            hit.geometric_normal
        }
    };
    let oriented_normal = if world_normal.dot(dir_norm_v) > 0.0 {
        -world_normal
    } else {
        world_normal
    };

    let face_index = solid.face_for_triangle(hit.triangle_index);
    let face_source = face_index.and_then(|fi| solid.source_for_face(fi));
    let feat = solid.feature_for_triangle(hit.triangle_index);
    let feature_id = feat.map(|f| f.id.clone());
    let feature_label = feat.map(|f| f.label.clone());

    let face_line = match (face_index, face_source.as_deref()) {
        (Some(fi), Some(src)) => format!("face: {fi} ({src})"),
        (Some(fi), None) => format!("face: {fi}"),
        (None, Some(src)) => format!("face: none ({src})"),
        (None, None) => "face: none".to_string(),
    };
    let mut pick_text = format!("solid: {}\n{face_line}\n", solid.name);
    if let Some(lbl) = &feature_label {
        pick_text.push_str(&format!("feature: {lbl}\n"));
    }
    pick_text.push_str(&format!(
        "click: x={:.3} y={:.3} z={:.3}",
        hit.point.x, hit.point.y, hit.point.z
    ));

    Some(RayHit {
        solid: solid.name.clone(),
        body_name: solid.body_name.clone(),
        material_id: solid.material_id.clone(),
        distance_mm: hit.t,
        point: hit.point.to_array(),
        normal: oriented_normal.to_array(),
        triangle_index: hit.triangle_index,
        face_index,
        face_source,
        feature_id,
        feature_label,
        pick_text,
    })
}

fn raycast_solid_direct(
    solid: &SolidMesh,
    orig: DVec3,
    dir: DVec3,
    mut best_t: f64,
) -> Option<BvhRayHit> {
    let mut best: Option<BvhRayHit> = None;
    let vlen = solid.positions.len();
    for (ti, tri) in solid.indices.chunks_exact(3).enumerate() {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= vlen || i1 >= vlen || i2 >= vlen {
            continue;
        }
        let v0 = solid.world_point(solid.positions[i0]);
        let v1 = solid.world_point(solid.positions[i1]);
        let v2 = solid.world_point(solid.positions[i2]);
        if let Some((t, u, v, gn)) = moller_trumbore(orig, dir, v0, v1, v2, 1e-6, best_t) {
            best_t = t;
            best = Some(BvhRayHit {
                triangle_index: ti as u32,
                t,
                u,
                v,
                point: orig + dir * t,
                geometric_normal: gn,
            });
        }
    }
    best
}

fn is_solid_hidden(solid: &SolidMesh, hidden: &[String]) -> bool {
    hidden
        .iter()
        .any(|h| h == &solid.name || h == &solid.id || h == &solid.body_name)
}

/// Slice every solid crossing the plane `dot(p - scene_center, normal) == offset_mm`
/// into 2D `(u, v)` and 3D cross-section line segments.
pub fn section_scene(scene: &Scene, normal: [f64; 3], offset_mm: f64) -> SectionResult {
    let n_raw = DVec3::from_array(normal);
    let n = if n_raw.length_squared() > 1e-12 && n_raw.is_finite() {
        n_raw.normalize()
    } else {
        DVec3::Z
    };
    let center = if scene.bounds.is_valid() {
        DVec3::from_array(scene.bounds.center())
    } else {
        DVec3::ZERO
    };
    let origin = center + n * offset_mm;

    let ref_up = if n.z.abs() < 0.9 { DVec3::Z } else { DVec3::Y };
    let u_axis = ref_up.cross(n).normalize();
    let v_axis = n.cross(u_axis).normalize();

    let origin_arr = origin.to_array();
    let n_arr = n.to_array();

    let per_solid: Vec<(String, Vec<SectionSegment>)> = scene
        .solids
        .par_iter()
        .filter(|s| s.bounds.intersects_plane(origin_arr, n_arr) && s.indices.len() >= 3)
        .filter_map(|solid| {
            let mut segs = Vec::new();
            let vlen = solid.positions.len();
            let color = [solid.color[0], solid.color[1], solid.color[2]];

            for tri in solid.indices.chunks_exact(3) {
                let i0 = tri[0] as usize;
                let i1 = tri[1] as usize;
                let i2 = tri[2] as usize;
                if i0 >= vlen || i1 >= vlen || i2 >= vlen {
                    continue;
                }
                let p0 = solid.world_point(solid.positions[i0]);
                let p1 = solid.world_point(solid.positions[i1]);
                let p2 = solid.world_point(solid.positions[i2]);
                let d0 = (p0 - origin).dot(n);
                let d1 = (p1 - origin).dot(n);
                let d2 = (p2 - origin).dot(n);

                let s0 = d0 >= 0.0;
                let s1 = d1 >= 0.0;
                let s2 = d2 >= 0.0;
                if s0 == s1 && s1 == s2 {
                    continue;
                }

                // Isolate the unique vertex on one side of the plane.
                let (solo, ds, va, da, vb, db) = if s0 != s1 && s0 != s2 {
                    (p0, d0, p1, d1, p2, d2)
                } else if s1 != s0 && s1 != s2 {
                    (p1, d1, p0, d0, p2, d2)
                } else {
                    (p2, d2, p0, d0, p1, d1)
                };

                let ta = ds / (ds - da);
                let tb = ds / (ds - db);
                let q1 = solo + (va - solo) * ta;
                let q2 = solo + (vb - solo) * tb;
                if (q2 - q1).length_squared() <= 1e-12 {
                    continue;
                }
                let r1 = q1 - origin;
                let r2 = q2 - origin;
                let a2 = [r1.dot(u_axis), r1.dot(v_axis)];
                let b2 = [r2.dot(u_axis), r2.dot(v_axis)];
                segs.push(SectionSegment {
                    solid: solid.name.clone(),
                    a: a2,
                    b: b2,
                    a3: q1.to_array(),
                    b3: q2.to_array(),
                    color,
                });
            }

            if segs.is_empty() {
                None
            } else {
                Some((solid.name.clone(), segs))
            }
        })
        .collect();

    let mut solids_cut = Vec::with_capacity(per_solid.len());
    let mut segments = Vec::new();
    let mut min_2d = [f64::INFINITY, f64::INFINITY];
    let mut max_2d = [f64::NEG_INFINITY, f64::NEG_INFINITY];

    for (sname, segs) in per_solid {
        solids_cut.push(sname);
        for seg in segs {
            for pt in [seg.a, seg.b] {
                if pt[0] < min_2d[0] {
                    min_2d[0] = pt[0];
                }
                if pt[1] < min_2d[1] {
                    min_2d[1] = pt[1];
                }
                if pt[0] > max_2d[0] {
                    max_2d[0] = pt[0];
                }
                if pt[1] > max_2d[1] {
                    max_2d[1] = pt[1];
                }
            }
            segments.push(seg);
        }
    }

    if segments.is_empty() {
        min_2d = [0.0, 0.0];
        max_2d = [0.0, 0.0];
    }

    SectionResult {
        normal: n.to_array(),
        offset_mm,
        origin: origin.to_array(),
        u_axis: u_axis.to_array(),
        v_axis: v_axis.to_array(),
        min_2d,
        max_2d,
        solids_cut,
        segments,
    }
}

/// Evaluate exact mechanical fit clearance/interference between two solids for a given motion class
/// (`"static"` = `0.15 mm`, `"sliding"` = `0.25 mm`, `"press"` = `-0.05 mm`).
pub fn compute_fit(scene: &Scene, a: &str, b: &str, motion: &str) -> Result<ComputedFitResult> {
    let (motion_norm, allowance) = match motion.trim().to_ascii_lowercase().as_str() {
        "static" | "fixed" => ("static", 0.15f64),
        "sliding" | "slip" | "clearance" => ("sliding", 0.25f64),
        "press" | "press-fit" | "interference" => ("press", -0.05f64),
        other => bail!(
            "unknown fit motion class '{other}' (expected 'static', 'sliding', or 'press')"
        ),
    };

    let (label_a, group_a) = resolve_solid_group(scene, a)?;
    let (label_b, group_b) = resolve_solid_group(scene, b)?;
    let bvh_a = SolidBvh::build_from_solids(&group_a);
    let bvh_b = SolidBvh::build_from_solids(&group_b);

    let gap = measure_gap_bvhs(&label_a, &bvh_a, &label_b, &bvh_b)?;
    let overlap = if gap.distance_mm <= 1e-6 {
        check_overlap_bvhs(&label_a, &bvh_a, &label_b, &bvh_b)
    } else {
        OverlapResult {
            solid_a: label_a.clone(),
            solid_b: label_b.clone(),
            overlaps: false,
            intersecting_triangle_pairs: 0,
            min_distance_mm: gap.distance_mm,
            estimated_penetration_mm: 0.0,
            sample_point: None,
        }
    };

    let signed_gap = if overlap.overlaps {
        -overlap.estimated_penetration_mm
    } else {
        gap.distance_mm
    };

    let status = if motion_norm == "press" {
        if signed_gap < -0.20 {
            "interference"
        } else if signed_gap <= -0.01 {
            "pass"
        } else if signed_gap <= 0.05 {
            "tight"
        } else {
            "loose"
        }
    } else if overlap.overlaps || signed_gap < -1e-4 {
        "interference"
    } else if signed_gap < allowance * 0.70 {
        "tight"
    } else if signed_gap > allowance * 3.0 {
        "loose"
    } else {
        "pass"
    };

    let (pull_vector, pull_distance_mm) = compute_separation_pull(&bvh_a, &bvh_b);
    let sample_clearances_mm = sample_local_clearances(&bvh_a, &bvh_b, gap.distance_mm);

    let summary = format!(
        "{}: {} <-> {} ({} fit) measured {:+.3} mm vs {:.3} mm allowance",
        status.to_ascii_uppercase(),
        label_a,
        label_b,
        motion_norm,
        signed_gap,
        allowance
    );

    Ok(ComputedFitResult {
        solid_a: label_a,
        solid_b: label_b,
        motion: motion_norm.to_string(),
        recommended_allowance_mm: allowance,
        measured_gap_mm: signed_gap,
        overlapping: overlap.overlaps,
        status: status.to_string(),
        summary,
        point_a: gap.point_a,
        point_b: gap.point_b,
        pull_vector,
        pull_distance_mm,
        sample_clearances_mm,
    })
}

fn compute_separation_pull(bvh_a: &SolidBvh, bvh_b: &SolidBvh) -> ([f64; 3], f64) {
    let ba = bvh_a.bounds();
    let bb = bvh_b.bounds();
    let ca = DVec3::from_array(ba.center());
    let cb = DVec3::from_array(bb.center());
    let center_delta = ca - cb;

    let cardinal_axes: [[f64; 3]; 6] = [
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
    ];

    let mut best_axis = [0.0, 0.0, 1.0];
    let mut best_score = f64::INFINITY;
    let mut best_travel = 15.0f64;

    for axis in cardinal_axes {
        let dir = DVec3::from_array(axis);
        let clear_dist = travel_to_clear_aabb(&ba, &bb, axis);
        // Cast ray from center of A along `axis` to detect if B blocks this disassembly direction.
        let blocked = bvh_b
            .raycast(ca.to_array(), axis, f64::INFINITY)
            .is_some();
        let align_bonus = if center_delta.length_squared() > 1e-9 {
            -dir.dot(center_delta.normalize()) * 5.0
        } else {
            0.0
        };
        let penalty = if blocked { 1000.0 } else { 0.0 };
        let score = penalty + clear_dist + align_bonus;
        if score < best_score {
            best_score = score;
            best_axis = axis;
            best_travel = (clear_dist + 5.0).max(5.0);
        }
    }

    (best_axis, best_travel)
}

fn travel_to_clear_aabb(a: &Aabb, b: &Aabb, axis: [f64; 3]) -> f64 {
    for i in 0..3 {
        if axis[i] > 0.5 {
            return (b.max[i] - a.min[i]).max(0.0);
        }
        if axis[i] < -0.5 {
            return (a.max[i] - b.min[i]).max(0.0);
        }
    }
    0.0
}

fn sample_local_clearances(bvh_a: &SolidBvh, bvh_b: &SolidBvh, min_gap: f64) -> Vec<f64> {
    if bvh_a.world_verts.is_empty() || bvh_b.is_empty() {
        return Vec::new();
    }
    let bb = bvh_b.bounds();
    let margin = (min_gap * 4.0).max(5.0);
    let expanded = Aabb {
        min: [bb.min[0] - margin, bb.min[1] - margin, bb.min[2] - margin],
        max: [bb.max[0] + margin, bb.max[1] + margin, bb.max[2] + margin],
    };

    let mut near_verts: Vec<DVec3> = bvh_a
        .world_verts
        .iter()
        .filter(|v| expanded.distance_sq_to_point(**v) == 0.0)
        .map(|&v| DVec3::from_array(v))
        .collect();
    if near_verts.is_empty() {
        near_verts = bvh_a
            .world_verts
            .iter()
            .map(|&v| DVec3::from_array(v))
            .collect();
    }

    let max_samples = 32usize;
    let step = (near_verts.len() / max_samples).max(1);
    let mut dists: Vec<f64> = near_verts
        .into_iter()
        .step_by(step)
        .take(max_samples)
        .filter_map(|p| {
            let (d, _) = bvh_b.closest_point(p)?;
            Some(if bvh_b.contains_point(p) { -d } else { d })
        })
        .collect();
    dists.sort_by(|x, y| x.partial_cmp(y).unwrap_or(Ordering::Equal));
    dists
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FaceSourceContributor, MaterialFinish, body_name_of};
    use glam::DMat4;

    fn make_box_solid(name: &str, min: [f32; 3], max: [f32; 3]) -> SolidMesh {
        let [x0, y0, z0] = min;
        let [x1, y1, z1] = max;
        let quads: [([[f32; 3]; 4], [f32; 3]); 6] = [
            ([[x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0]], [0.0, 0.0, -1.0]),
            ([[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]], [0.0, 0.0, 1.0]),
            ([[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]], [0.0, -1.0, 0.0]),
            ([[x1, y1, z0], [x0, y1, z0], [x0, y1, z1], [x1, y1, z1]], [0.0, 1.0, 0.0]),
            ([[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]], [-1.0, 0.0, 0.0]),
            ([[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]], [1.0, 0.0, 0.0]),
        ];
        let mut positions = Vec::with_capacity(24);
        let mut normals = Vec::with_capacity(24);
        let mut indices = Vec::with_capacity(36);
        let mut faces = Vec::with_capacity(6);
        let mut face_sources = Vec::with_capacity(6);
        for (fi, (pts, n)) in quads.iter().enumerate() {
            let base = positions.len() as u32;
            positions.extend_from_slice(pts);
            normals.extend_from_slice(&[*n; 4]);
            let t0 = (indices.len() / 3) as u32;
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            faces.push([t0, t0 + 1]);
            face_sources.push(vec![Some(FaceSourceContributor {
                op: Some("box".into()),
                src: Some(format!("{name}.rs:{}", 10 + fi)),
                via: None,
            })]);
        }
        let mut s = SolidMesh {
            id: name.into(),
            name: name.into(),
            body_name: body_name_of(name).into(),
            material_id: None,
            color: [0.5, 0.5, 0.5, 1.0],
            finish: MaterialFinish::default(),
            transform: DMat4::IDENTITY,
            positions,
            normals,
            indices,
            faces,
            face_sources: Some(face_sources),
            features: Vec::new(),
            bounds: Aabb::empty(),
            source_file: None,
        };
        s.compute_world_bounds();
        s
    }

    fn scene_of(solids: Vec<SolidMesh>) -> Scene {
        let mut sc = Scene {
            model_key: "test".into(),
            sha256: String::new(),
            solids,
            bounds: Aabb::empty(),
        };
        sc.recompute_bounds();
        sc
    }

    #[test]
    fn where_solid_computes_exact_volume_and_area() {
        let sc = scene_of(vec![make_box_solid("block", [100.0, 200.0, 300.0], [110.0, 220.0, 330.0])]);
        let w = where_solid(&sc, "block").unwrap();
        assert!((w.volume_mm3 - 6000.0).abs() < 1e-4);
        assert!((w.surface_area_mm2 - 2200.0).abs() < 1e-4);
        assert_eq!(w.size, [10.0, 20.0, 30.0]);
    }

    #[test]
    fn exact_gap_overlap_and_fit() {
        // Separated by exact 0.20 mm along X.
        let sc_gap = scene_of(vec![
            make_box_solid("a", [0.0, 0.0, 0.0], [10.0, 10.0, 10.0]),
            make_box_solid("b", [10.2, 0.0, 0.0], [20.2, 10.0, 10.0]),
        ]);
        let g = measure_gap(&sc_gap, "a", "b").unwrap();
        assert!(!g.overlapping);
        assert!((g.distance_mm - 0.2).abs() < 1e-5, "got {}", g.distance_mm);

        let fit = compute_fit(&sc_gap, "a", "b", "static").unwrap();
        assert_eq!(fit.status, "pass");
        assert!(!fit.overlapping);
        assert!(!fit.sample_clearances_mm.is_empty());

        // Flush touching at x = 10: gap = 0, NOT overlapping!
        let sc_flush = scene_of(vec![
            make_box_solid("a", [0.0, 0.0, 0.0], [10.0, 10.0, 10.0]),
            make_box_solid("b", [10.0, 0.0, 0.0], [20.0, 10.0, 10.0]),
        ]);
        let ov_flush = check_overlap(&sc_flush, "a", "b").unwrap();
        assert!(!ov_flush.overlaps);
        assert!(ov_flush.min_distance_mm < 1e-6);

        // Interpenetrating by 1.0 mm (same height boxes!).
        let sc_ov = scene_of(vec![
            make_box_solid("a", [0.0, 0.0, 0.0], [10.0, 10.0, 10.0]),
            make_box_solid("b", [9.0, 0.0, 0.0], [19.0, 10.0, 10.0]),
        ]);
        let ov = check_overlap(&sc_ov, "a", "b").unwrap();
        assert!(ov.overlaps);
        assert!(ov.intersecting_triangle_pairs > 0);
        assert!(
            (ov.estimated_penetration_mm - 1.0).abs() < 0.05,
            "penetration = {}",
            ov.estimated_penetration_mm
        );
        let fit_ov = compute_fit(&sc_ov, "a", "b", "static").unwrap();
        assert_eq!(fit_ov.status, "interference");
        assert!(fit_ov.overlapping);
    }

    #[test]
    fn raycast_and_section_work_accurately() {
        let sc = scene_of(vec![
            make_box_solid("front", [0.0, 0.0, 0.0], [10.0, 10.0, 10.0]),
            make_box_solid("back", [0.0, 20.0, 0.0], [10.0, 30.0, 10.0]),
        ]);

        // Ray from -Y looking +Y hits "front" first.
        let hit = raycast_scene(&sc, [5.0, -10.0, 5.0], [0.0, 1.0, 0.0], &[]).unwrap();
        assert_eq!(hit.solid, "front");
        assert!((hit.distance_mm - 10.0).abs() < 1e-5);
        assert!(hit.face_index.is_some());
        assert!(hit.face_source.as_deref().unwrap().starts_with("front.rs:"));
        assert!(hit.pick_text.contains("solid: front"));
        assert!(hit.pick_text.contains("click: x=5.000 y=0.000 z=5.000"));

        // Hiding "front" lets ray pass through and hit "back".
        let hit2 = raycast_scene(
            &sc,
            [5.0, -10.0, 5.0],
            [0.0, 1.0, 0.0],
            &["front".to_string()],
        )
        .unwrap();
        assert_eq!(hit2.solid, "back");
        assert!((hit2.distance_mm - 30.0).abs() < 1e-5);

        // Horizontal Z section plane at scene center cuts 2 triangulated vertical faces × 4 sides × 2 boxes = 16 segments.
        let sec = section_scene(&sc, [0.0, 0.0, 1.0], 0.0);
        assert_eq!(sec.solids_cut.len(), 2);
        assert_eq!(sec.segments.len(), 16);
    }
}
