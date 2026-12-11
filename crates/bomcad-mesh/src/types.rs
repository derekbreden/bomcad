use glam::{DMat4, DVec3, Vec3};
use serde::{Deserialize, Serialize};

/// Right-handed +Z up, -Y front, millimeters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Aabb {
    pub fn empty() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }

    pub fn is_valid(&self) -> bool {
        self.min[0] <= self.max[0] && self.min[1] <= self.max[1] && self.min[2] <= self.max[2]
    }

    pub fn expand_point(&mut self, p: [f64; 3]) {
        for i in 0..3 {
            if p[i] < self.min[i] {
                self.min[i] = p[i];
            }
            if p[i] > self.max[i] {
                self.max[i] = p[i];
            }
        }
    }

    pub fn merge(&mut self, other: &Self) {
        if !other.is_valid() {
            return;
        }
        self.expand_point(other.min);
        self.expand_point(other.max);
    }

    pub fn center(&self) -> [f64; 3] {
        [
            0.5 * (self.min[0] + self.max[0]),
            0.5 * (self.min[1] + self.max[1]),
            0.5 * (self.min[2] + self.max[2]),
        ]
    }

    pub fn size(&self) -> [f64; 3] {
        [
            (self.max[0] - self.min[0]).max(0.0),
            (self.max[1] - self.min[1]).max(0.0),
            (self.max[2] - self.min[2]).max(0.0),
        ]
    }

    pub fn diagonal(&self) -> f64 {
        let s = self.size();
        (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt()
    }

    pub fn surface_area(&self) -> f64 {
        if !self.is_valid() {
            return 0.0;
        }
        let s = self.size();
        2.0 * (s[0] * s[1] + s[1] * s[2] + s[2] * s[0])
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.is_valid()
            && other.is_valid()
            && self.min[0] <= other.max[0]
            && self.max[0] >= other.min[0]
            && self.min[1] <= other.max[1]
            && self.max[1] >= other.min[1]
            && self.min[2] <= other.max[2]
            && self.max[2] >= other.min[2]
    }

    pub fn overlaps_eps(&self, other: &Self, eps: f64) -> bool {
        self.is_valid()
            && other.is_valid()
            && self.min[0] <= other.max[0] + eps
            && self.max[0] + eps >= other.min[0]
            && self.min[1] <= other.max[1] + eps
            && self.max[1] + eps >= other.min[1]
            && self.min[2] <= other.max[2] + eps
            && self.max[2] + eps >= other.min[2]
    }

    pub fn distance_sq_to_aabb(&self, other: &Self) -> f64 {
        if !self.is_valid() || !other.is_valid() {
            return f64::INFINITY;
        }
        let mut d2 = 0.0;
        for i in 0..3 {
            let d = if self.max[i] < other.min[i] {
                other.min[i] - self.max[i]
            } else if other.max[i] < self.min[i] {
                self.min[i] - other.max[i]
            } else {
                0.0
            };
            d2 += d * d;
        }
        d2
    }

    pub fn distance_sq_to_point(&self, p: [f64; 3]) -> f64 {
        if !self.is_valid() {
            return f64::INFINITY;
        }
        let mut d2 = 0.0;
        for i in 0..3 {
            let d = if p[i] < self.min[i] {
                self.min[i] - p[i]
            } else if p[i] > self.max[i] {
                p[i] - self.max[i]
            } else {
                0.0
            };
            d2 += d * d;
        }
        d2
    }

    pub fn intersect_ray(&self, origin: [f64; 3], dir: [f64; 3], t_min: f64, t_max: f64) -> Option<f64> {
        if !self.is_valid() {
            return None;
        }
        let mut tmin = t_min;
        let mut tmax = t_max;
        for i in 0..3 {
            let d = dir[i];
            if d.abs() < 1e-18 {
                if origin[i] < self.min[i] || origin[i] > self.max[i] {
                    return None;
                }
            } else {
                let inv = 1.0 / d;
                let mut t0 = (self.min[i] - origin[i]) * inv;
                let mut t1 = (self.max[i] - origin[i]) * inv;
                if t0 > t1 {
                    std::mem::swap(&mut t0, &mut t1);
                }
                if t0 > tmin {
                    tmin = t0;
                }
                if t1 < tmax {
                    tmax = t1;
                }
                if tmin > tmax {
                    return None;
                }
            }
        }
        Some(tmin)
    }

    pub fn intersects_plane(&self, plane_origin: [f64; 3], normal: [f64; 3]) -> bool {
        if !self.is_valid() {
            return false;
        }
        let c = self.center();
        let e = [
            0.5 * (self.max[0] - self.min[0]),
            0.5 * (self.max[1] - self.min[1]),
            0.5 * (self.max[2] - self.min[2]),
        ];
        let r = e[0] * normal[0].abs() + e[1] * normal[1].abs() + e[2] * normal[2].abs();
        let dist = (c[0] - plane_origin[0]) * normal[0]
            + (c[1] - plane_origin[1]) * normal[1]
            + (c[2] - plane_origin[2]) * normal[2];
        dist.abs() <= r + 1e-9
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaceSourceContributor {
    pub op: Option<String>,
    pub src: Option<String>,
    pub via: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthoredFeature {
    pub id: String,
    pub label: String,
    pub source: Option<String>,
    pub parent: Option<String>,
    pub related: Vec<String>,
    pub triangles: Vec<[u32; 2]>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MaterialFinish {
    pub roughness: f32,
    pub metalness: f32,
}

impl Default for MaterialFinish {
    fn default() -> Self {
        Self {
            roughness: 0.6,
            metalness: 0.1,
        }
    }
}

/// A single triangle mesh solid (in local or world coordinates, with optional 4x4 transform).
#[derive(Debug, Clone)]
pub struct SolidMesh {
    pub id: String,
    pub name: String,
    pub body_name: String,
    pub material_id: Option<String>,
    /// Linear RGB + alpha in [0, 1]
    pub color: [f32; 4],
    pub finish: MaterialFinish,
    /// Local-to-world affine transform (identity for flat formats)
    pub transform: DMat4,
    /// Interleaved or separate local vertices & normals (len == positions.len())
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Triangle indices (len % 3 == 0)
    pub indices: Vec<u32>,
    /// B-rep face inclusive triangle index ranges [first_tri, last_tri]
    pub faces: Vec<[u32; 2]>,
    /// Optional per-B-rep-face provenance contributors
    pub face_sources: Option<Vec<Vec<Option<FaceSourceContributor>>>>,
    /// Optional authored feature regions
    pub features: Vec<AuthoredFeature>,
    /// World-space bounding box
    pub bounds: Aabb,
    /// Optional source file provenance
    pub source_file: Option<String>,
}

impl SolidMesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn world_point(&self, local: [f32; 3]) -> DVec3 {
        self.transform
            .transform_point3(DVec3::new(local[0] as f64, local[1] as f64, local[2] as f64))
    }

    pub fn world_normal(&self, local: [f32; 3]) -> Vec3 {
        let n = self
            .transform
            .transform_vector3(DVec3::new(local[0] as f64, local[1] as f64, local[2] as f64));
        let len = n.length();
        if len > 1e-12 {
            Vec3::new((n.x / len) as f32, (n.y / len) as f32, (n.z / len) as f32)
        } else {
            Vec3::Z
        }
    }

    pub fn compute_world_bounds(&mut self) {
        let mut b = Aabb::empty();
        for p in &self.positions {
            let wp = self.world_point(*p);
            b.expand_point([wp.x, wp.y, wp.z]);
        }
        self.bounds = b;
    }

    /// Face index containing triangle `tri_idx`, if `faces` is populated.
    pub fn face_for_triangle(&self, tri_idx: u32) -> Option<usize> {
        self.faces
            .binary_search_by(|range| {
                if tri_idx < range[0] {
                    std::cmp::Ordering::Greater
                } else if tri_idx > range[1] {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .ok()
    }

    /// Best source `file:line` for a given B-rep face index.
    pub fn source_for_face(&self, face_idx: usize) -> Option<String> {
        let list = self.face_sources.as_ref()?.get(face_idx)?;
        for c in list.iter().flatten() {
            if let Some(s) = &c.src {
                if !s.is_empty() {
                    return Some(s.clone());
                }
            }
        }
        None
    }

    /// Authored feature covering triangle `tri_idx`, if `features` is populated.
    pub fn feature_for_triangle(&self, tri_idx: u32) -> Option<&AuthoredFeature> {
        for feat in &self.features {
            for range in &feat.triangles {
                if tri_idx >= range[0] && tri_idx <= range[1] {
                    return Some(feat);
                }
            }
        }
        None
    }
}

/// Complete loaded 3D scene (single part or full 737-part assembly).
#[derive(Debug, Clone)]
pub struct Scene {
    pub model_key: String,
    pub sha256: String,
    pub solids: Vec<SolidMesh>,
    pub bounds: Aabb,
}

impl Scene {
    pub fn recompute_bounds(&mut self) {
        let mut b = Aabb::empty();
        for s in &self.solids {
            b.merge(&s.bounds);
        }
        self.bounds = b;
    }

    pub fn total_triangles(&self) -> usize {
        self.solids.iter().map(|s| s.triangle_count()).sum()
    }

    pub fn total_vertices(&self) -> usize {
        self.solids.iter().map(|s| s.positions.len()).sum()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhereResult {
    pub solid: String,
    pub body_name: String,
    pub material_id: Option<String>,
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub center: [f64; 3],
    pub size: [f64; 3],
    pub triangles: usize,
    pub vertices: usize,
    pub faces: usize,
    pub volume_mm3: f64,
    pub surface_area_mm2: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GapResult {
    pub solid_a: String,
    pub solid_b: String,
    pub distance_mm: f64,
    pub overlapping: bool,
    pub point_a: [f64; 3],
    pub point_b: [f64; 3],
    pub direction: [f64; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlapResult {
    pub solid_a: String,
    pub solid_b: String,
    pub overlaps: bool,
    pub intersecting_triangle_pairs: usize,
    pub min_distance_mm: f64,
    pub estimated_penetration_mm: f64,
    pub sample_point: Option<[f64; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RayHit {
    pub solid: String,
    pub body_name: String,
    pub material_id: Option<String>,
    pub distance_mm: f64,
    pub point: [f64; 3],
    pub normal: [f64; 3],
    pub triangle_index: u32,
    pub face_index: Option<usize>,
    pub face_source: Option<String>,
    pub feature_id: Option<String>,
    pub feature_label: Option<String>,
    pub pick_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionSegment {
    pub solid: String,
    pub a: [f64; 2],
    pub b: [f64; 2],
    pub a3: [f64; 3],
    pub b3: [f64; 3],
    pub color: [f32; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionResult {
    pub normal: [f64; 3],
    pub offset_mm: f64,
    pub origin: [f64; 3],
    pub u_axis: [f64; 3],
    pub v_axis: [f64; 3],
    pub min_2d: [f64; 2],
    pub max_2d: [f64; 2],
    pub solids_cut: Vec<String>,
    pub segments: Vec<SectionSegment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputedFitResult {
    pub solid_a: String,
    pub solid_b: String,
    pub motion: String,
    pub recommended_allowance_mm: f64,
    pub measured_gap_mm: f64,
    pub overlapping: bool,
    pub status: String, /* "pass" | "tight" | "interference" | "loose" */
    pub summary: String,
    pub point_a: [f64; 3],
    pub point_b: [f64; 3],
    pub pull_vector: [f64; 3],
    pub pull_distance_mm: f64,
    pub sample_clearances_mm: Vec<f64>,
}

/// Strip trailing `/<ascii-digits>` multi-solid suffix while preserving assembly hierarchy.
pub fn body_name_of(name: &str) -> &str {
    if let Some(pos) = name.rfind('/') {
        let tail = &name[pos + 1..];
        if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            return &name[..pos];
        }
    }
    name
}
