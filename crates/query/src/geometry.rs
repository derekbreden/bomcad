//! Bounding-volume distance, ray and section queries over triangle meshes, and Manifold
//! intersection volumes over closed solids.
use anyhow::{Result, anyhow, ensure};
use bomcad_manifold::{Manifold, MeshGL64};
use bomcad_scene::{Scene, Solid};
use parry3d_f64::{
    bounding_volume::BoundingVolume,
    math::{Isometry, Point, Vector},
    partitioning::BvhNode,
    query::{self, ClosestPoints, Ray, RayCast},
    shape::TriMesh,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    cell::Cell,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};

/// A boolean leaves a residue of either sign at a contact, smaller than this. It is not penetration.
pub const CONTACT_RESIDUE_MM3: f64 = 1e-6;

pub fn xyz(p: Point<f64>) -> [f64; 3] {
    [p.x, p.y, p.z]
}

fn pose(by: [f64; 3]) -> Isometry<f64> {
    Isometry::translation(by[0], by[1], by[2])
}

fn penetration(volume: f64) -> Result<f64> {
    ensure!(
        volume.is_finite() && volume > -CONTACT_RESIDUE_MM3,
        "invalid intersection volume {volume}"
    );
    Ok(volume.max(0.0))
}

/// The collision mesh of one solid, or of one named feature's triangles of that solid.
pub struct Mesh {
    pub name: String,
    pub shape: TriMesh,
    scene: Arc<Scene>,
    /// The solid's place in `scene`.
    local: usize,
    /// The solid's place in the file, which replies name it by.
    index: usize,
    /// For a feature: the solid's triangle number of each triangle of `shape`.
    pub triangle_ids: Option<Vec<u32>>,
    solid: OnceLock<std::result::Result<Mutex<Manifold>, String>>,
}

impl Mesh {
    /// The whole solid `local` of `scene`, which is solid `index` of its file.
    pub fn of_solid(scene: &Arc<Scene>, local: usize, index: usize) -> Result<Mesh> {
        let solid = &scene.solids[local];
        ensure!(
            !solid.indices.is_empty() && solid.indices.len() % 3 == 0,
            "{} has no triangles",
            solid.name
        );
        let points = solid
            .positions
            .iter()
            .map(|p| Point::new(p[0] as f64, p[1] as f64, p[2] as f64))
            .collect::<Vec<_>>();
        ensure!(
            points
                .iter()
                .all(|p| p.coords.iter().all(|v| v.is_finite())),
            "{} has a non-finite position",
            solid.name
        );
        ensure!(
            solid.indices.iter().all(|&i| (i as usize) < points.len()),
            "{} has a vertex index outside its positions",
            solid.name
        );
        let indices = solid
            .indices
            .chunks_exact(3)
            .map(|t| [t[0], t[1], t[2]])
            .collect();
        let shape = TriMesh::new(points, indices).map_err(|e| anyhow!("{}: {e}", solid.name))?;
        Ok(Mesh {
            name: solid.name.clone(),
            shape,
            scene: scene.clone(),
            local,
            index,
            triangle_ids: None,
            solid: OnceLock::new(),
        })
    }

    /// The triangles `feature` names on solid `local` (solid `index` of the file), with their
    /// vertices compacted.
    pub fn of_feature(
        scene: &Arc<Scene>,
        local: usize,
        index: usize,
        feature: &Value,
    ) -> Result<Mesh> {
        let solid = &scene.solids[local];
        let id = feature["id"].as_str().unwrap_or("");
        let name = format!("{}::{id}", solid.name);
        let mut vertices = Vec::new();
        let mut remap = std::collections::BTreeMap::new();
        let mut triangles = Vec::new();
        let mut ids = Vec::new();
        for (a, b) in
            feature_ranges(feature, solid.triangle_count()).map_err(|e| anyhow!("{name}: {e}"))?
        {
            for t in a..=b {
                let mut corner = [0u32; 3];
                for k in 0..3 {
                    let v = solid.indices[t as usize * 3 + k];
                    let p = solid
                        .positions
                        .get(v as usize)
                        .ok_or_else(|| anyhow!("{name}: vertex outside the solid"))?;
                    corner[k] = *remap.entry(v).or_insert_with(|| {
                        vertices.push(Point::new(p[0] as f64, p[1] as f64, p[2] as f64));
                        vertices.len() as u32 - 1
                    });
                }
                triangles.push(corner);
                ids.push(t);
            }
        }
        ensure!(!triangles.is_empty(), "{name} names no triangles");
        let shape = TriMesh::new(vertices, triangles).map_err(|e| anyhow!("{name}: {e}"))?;
        Ok(Mesh {
            name,
            shape,
            scene: scene.clone(),
            local,
            index,
            triangle_ids: Some(ids),
            solid: OnceLock::new(),
        })
    }

    /// The scene solid this mesh belongs to.
    pub fn owner(&self) -> &Solid {
        &self.scene.solids[self.local]
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// The solid's own triangle number of triangle `triangle` of this mesh.
    pub fn solid_triangle(&self, triangle: u32) -> u32 {
        self.triangle_ids
            .as_ref()
            .map_or(triangle, |ids| ids[triangle as usize])
    }

    pub fn feature_names(&self, triangle: u32) -> Vec<String> {
        let triangle = self.solid_triangle(triangle) as u64;
        let owner = self.owner();
        owner
            .features
            .iter()
            .filter(|f| {
                f["triangles"].as_array().is_some_and(|ranges| {
                    ranges.iter().any(|r| {
                        r[0].as_u64()
                            .zip(r[1].as_u64())
                            .is_some_and(|(a, b)| a <= triangle && triangle <= b)
                    })
                })
            })
            .filter_map(|f| f["id"].as_str().map(|id| format!("{}::{id}", owner.name)))
            .collect()
    }

    pub fn face(&self, triangle: u32) -> Option<usize> {
        self.owner().face_of(self.solid_triangle(triangle))
    }

    pub fn sources(&self, face: Option<usize>) -> Option<Vec<Value>> {
        self.owner().sources(face).map(<[_]>::to_vec)
    }

    pub fn bounds(&self, by: [f64; 3]) -> ([f64; 3], [f64; 3]) {
        let b = self.shape.local_aabb().transform_by(&pose(by));
        (xyz(b.mins), xyz(b.maxs))
    }

    /// Whether the closed solid of this mesh has been built.
    pub fn solid_built(&self) -> bool {
        self.solid.get().is_some_and(|s| s.is_ok())
    }

    /// The closed Manifold solid, built on first use and kept.
    pub fn solid(&self) -> Result<MutexGuard<'_, Manifold>> {
        ensure!(
            self.triangle_ids.is_none(),
            "{} is a feature: it selects surfaces of its solid and has no volume of its own",
            self.name
        );
        let held = self.solid.get_or_init(|| {
            let vertices: Vec<_> = self
                .shape
                .vertices()
                .iter()
                .flat_map(|p| [p.x, p.y, p.z])
                .collect();
            let indices: Vec<_> = self
                .shape
                .indices()
                .iter()
                .flatten()
                .map(|&i| i as u64)
                .collect();
            // Mesh vertices are split at face boundaries. Manifold joins coincident seam
            // vertices before checking that the surface closes.
            let gl = MeshGL64::new(&vertices, 3, &indices).map_err(|e| e.to_string())?;
            Manifold::from_meshgl64(&gl.merge())
                .map(Mutex::new)
                .map_err(|e| e.to_string())
        });
        match held {
            Ok(solid) => solid.lock().map_err(|_| anyhow!("solid lock poisoned")),
            Err(e) => Err(anyhow!("{} is not a closed solid: {e}", self.name)),
        }
    }
}

/// Inclusive triangle ranges of a feature record, checked against the solid's triangle count.
pub fn feature_ranges(feature: &Value, triangles: usize) -> Result<Vec<(u32, u32)>> {
    let ranges = feature["triangles"]
        .as_array()
        .ok_or_else(|| anyhow!("feature has no triangle ranges"))?;
    ranges
        .iter()
        .map(|r| {
            let (a, b) = r[0]
                .as_u64()
                .zip(r[1].as_u64())
                .ok_or_else(|| anyhow!("feature range is not two numbers"))?;
            ensure!(
                a <= b && (b as usize) < triangles,
                "feature range [{a}, {b}] is outside the solid's {triangles} triangles"
            );
            Ok((a as u32, b as u32))
        })
        .collect()
}

/// Separation of two boxes, the first translated by `shift`.
fn box_gap(
    lo1: Point<f64>,
    hi1: Point<f64>,
    lo2: Point<f64>,
    hi2: Point<f64>,
    shift: &Vector<f64>,
) -> f64 {
    (0..3)
        .map(|k| {
            (lo2[k] - hi1[k] - shift[k])
                .max(lo1[k] + shift[k] - hi2[k])
                .max(0.0)
                .powi(2)
        })
        .sum::<f64>()
        .sqrt()
}

/// The closest triangle pair no farther apart than `limit`, as (distance, triangle of a,
/// triangle of b). Both trees descend together, and two boxes farther apart than the best pair
/// found so far are never opened.
fn closest_within(a: &Mesh, b: &Mesh, by: [f64; 3], limit: f64) -> Result<Option<(f64, u32, u32)>> {
    let shift = Vector::from(by);
    let best = Cell::new(limit);
    let mut found = None;
    let near = |n1: &BvhNode, n2: &BvhNode| {
        box_gap(n1.mins(), n1.maxs(), n2.mins(), n2.maxs(), &shift) <= best.get()
    };
    for (i, j) in a.shape.bvh().leaf_pairs(b.shape.bvh(), near) {
        let d = query::distance(
            &pose(by),
            &a.shape.triangle(i),
            &Isometry::identity(),
            &b.shape.triangle(j),
        )
        .map_err(|_| anyhow!("unsupported triangle distance query"))?;
        if d <= best.get() && found.is_none_or(|(f, _, _)| d < f) {
            best.set(d);
            found = Some((d, i, j));
            if d == 0.0 {
                break;
            }
        }
    }
    Ok(found)
}

/// The closest triangle pair, searched outward from the separation of the two meshes' boxes.
fn closest(a: &Mesh, b: &Mesh, by: [f64; 3]) -> Result<(f64, u32, u32)> {
    let (ba, bb) = (a.shape.local_aabb(), b.shape.local_aabb());
    let lower = box_gap(ba.mins, ba.maxs, bb.mins, bb.maxs, &Vector::from(by));
    let mut reach = 0.1;
    loop {
        if let Some(hit) = closest_within(a, b, by, lower + reach)? {
            return Ok(hit);
        }
        ensure!(reach.is_finite(), "no closest triangle pair");
        reach *= 4.0;
    }
}

fn boxes_touch(a: &Mesh, b: &Mesh, by: [f64; 3]) -> bool {
    a.shape
        .local_aabb()
        .transform_by(&pose(by))
        .intersects(&b.shape.local_aabb())
}

/// Intersection volume, containment included, with `a` translated by `by`. A zero-volume
/// contact is not penetration.
pub fn overlap(a: &Mesh, b: &Mesh, by: [f64; 3]) -> Result<f64> {
    ensure!(
        a.triangle_ids.is_none() && b.triangle_ids.is_none(),
        "a feature selects surfaces of its solid and has no volume of its own"
    );
    if !boxes_touch(a, b, by) {
        return Ok(0.0);
    }
    // Independent copies, so a mesh may be measured against itself.
    let left = a.solid()?.translate(by[0], by[1], by[2]);
    let right = b.solid()?.translate(0.0, 0.0, 0.0);
    let result = left.intersection(&right);
    result
        .status()
        .map_err(|e| anyhow!("intersection failed: {e}"))?;
    penetration(result.volume())
}

#[derive(Serialize)]
pub struct Gap {
    pub surface_only: bool,
    /// Minimum distance between triangle surfaces; positive for a contained body.
    pub surface_distance_mm: f64,
    /// The closest points; where the surfaces meet, a point of their contact on each.
    pub point_a: Option<[f64; 3]>,
    pub point_b: Option<[f64; 3]>,
    /// Where the surfaces meet: the outward normal of `a`'s surface at `point_a`.
    pub normal_a: Option<[f64; 3]>,
    pub intersection_volume_mm3: Option<f64>,
    /// Zero for solid penetration or containment, otherwise the surface distance. `None` when
    /// it could not be measured.
    pub clearance_mm: Option<f64>,
    pub volume_error: Option<String>,
    /// The fields above that could not be measured.
    pub unknown: Vec<&'static str>,
}

/// The outward normal of triangle `t` of a mesh, from its winding; `None` for a sliver.
fn outward(mesh: &Mesh, t: u32) -> Option<Vector<f64>> {
    let tri = mesh.shape.triangle(t);
    let n = (tri.b - tri.a).cross(&(tri.c - tri.a));
    let length = n.norm();
    (length.is_finite() && length > 0.0).then(|| n / length)
}

/// Where two triangles that meet touch: the nearest of each corner against the other triangle,
/// each pair of edges, and each edge through the other triangle, as a point on each.
fn touch(a: &Mesh, i: u32, b: &Mesh, j: u32, by: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    use parry3d_f64::{query::{PointQuery, details::closest_points_segment_segment_with_locations_nD}, shape::Segment};
    let ta = a.shape.triangle(i).transformed(&pose(by));
    let tb = b.shape.triangle(j);
    let (ca, cb) = ([ta.a, ta.b, ta.c], [tb.a, tb.b, tb.c]);
    let mut pairs: Vec<(Point<f64>, Point<f64>)> = Vec::new();
    for p in ca {
        pairs.push((p, tb.project_local_point(&p, false).point));
    }
    for p in cb {
        pairs.push((ta.project_local_point(&p, false).point, p));
    }
    let edges = |c: [Point<f64>; 3]| [Segment::new(c[0], c[1]), Segment::new(c[1], c[2]), Segment::new(c[2], c[0])];
    for ea in edges(ca) {
        for eb in edges(cb) {
            let (la, lb) = closest_points_segment_segment_with_locations_nD((&ea.a, &ea.b), (&eb.a, &eb.b));
            pairs.push((ea.point_at(&la), eb.point_at(&lb)));
        }
        if let Some(t) = tb.cast_local_ray(&Ray::new(ea.a, ea.b - ea.a), 1.0, false) {
            let p = ea.a + (ea.b - ea.a) * t;
            pairs.push((p, p));
        }
    }
    for eb in edges(cb) {
        if let Some(t) = ta.cast_local_ray(&Ray::new(eb.a, eb.b - eb.a), 1.0, false) {
            let p = eb.a + (eb.b - eb.a) * t;
            pairs.push((p, p));
        }
    }
    let (pa, pb) = pairs
        .into_iter()
        .filter(|(p, q)| p.coords.iter().chain(q.coords.iter()).all(|v| v.is_finite()))
        .min_by(|x, y| (x.0 - x.1).norm().total_cmp(&(y.0 - y.1).norm()))?;
    Some((xyz(pa), xyz(pb)))
}

/// Among the triangle pairs that meet (at most a few thousand looked at), the pair whose faces
/// lie against each other most squarely: faces that touch, rather than an edge on a face. `None`
/// when no pair meets face to face.
fn face_to_face(a: &Mesh, b: &Mesh, by: [f64; 3]) -> Option<(u32, u32)> {
    let shift = Vector::from(by);
    let touching = |n1: &BvhNode, n2: &BvhNode| box_gap(n1.mins(), n1.maxs(), n2.mins(), n2.maxs(), &shift) <= 0.0;
    let mut best: Option<(f64, u32, u32)> = None;
    for (i, j) in a.shape.bvh().leaf_pairs(b.shape.bvh(), touching).take(4096) {
        let (Some(na), Some(nb)) = (outward(a, i), outward(b, j)) else { continue };
        let facing = na.dot(&nb);
        if facing > -0.999 || best.is_some_and(|(f, _, _)| f <= facing) {
            continue;
        }
        let d = query::distance(&pose(by), &a.shape.triangle(i), &Isometry::identity(), &b.shape.triangle(j));
        if d.is_ok_and(|d| d <= 1e-9) {
            best = Some((facing, i, j));
        }
    }
    best.map(|(_, i, j)| (i, j))
}

pub fn gap(a: &Mesh, b: &Mesh, by: [f64; 3]) -> Result<Gap> {
    let (d, i, j) = closest(a, b, by)?;
    let face = if d == 0.0 { face_to_face(a, b, by) } else { None };
    let (i, j) = face.unwrap_or((i, j));
    let meet = |(pa, pb): ([f64; 3], [f64; 3])| (0.0, Some(pa), Some(pb));
    let (distance, pa, pb) = if d == 0.0 {
        touch(a, i, b, j, by).map_or((0.0, None, None), meet)
    } else {
        match query::closest_points(
            &pose(by),
            &a.shape.triangle(i),
            &Isometry::identity(),
            &b.shape.triangle(j),
            f64::MAX,
        )
        .map_err(|_| anyhow!("unsupported triangle distance query"))?
        {
            ClosestPoints::WithinMargin(pa, pb) => ((pa - pb).norm(), Some(xyz(pa)), Some(xyz(pb))),
            ClosestPoints::Intersecting => touch(a, i, b, j, by).map_or((0.0, None, None), meet),
            ClosestPoints::Disjoint => return Err(anyhow!("no closest triangle pair")),
        }
    };
    let normal_a = face.filter(|_| pa.is_some()).and_then(|(i, _)| outward(a, i)).map(|n| [n.x, n.y, n.z]);
    if a.triangle_ids.is_some() || b.triangle_ids.is_some() {
        return Ok(Gap {
            surface_only: true,
            surface_distance_mm: distance,
            point_a: pa,
            point_b: pb,
            normal_a,
            intersection_volume_mm3: None,
            clearance_mm: None,
            volume_error: None,
            unknown: vec!["intersection_volume_mm3", "clearance_mm"],
        });
    }
    // Disjoint boxes establish separation without needing closed solids.
    let volume = if boxes_touch(a, b, by) {
        overlap(a, b, by)
    } else {
        Ok(0.0)
    };
    let (volume, error) = match volume {
        Ok(v) => (Some(v), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let clearance = if distance == 0.0 || volume.is_some_and(|v| v > 0.0) {
        Some(0.0)
    } else if volume.is_some() {
        Some(distance)
    } else {
        None
    };
    let mut unknown = vec![];
    if volume.is_none() {
        unknown.push("intersection_volume_mm3");
    }
    if clearance.is_none() {
        unknown.push("clearance_mm");
    }
    Ok(Gap {
        surface_only: false,
        surface_distance_mm: distance,
        point_a: pa,
        point_b: pb,
        normal_a,
        intersection_volume_mm3: volume,
        clearance_mm: clearance,
        volume_error: error,
        unknown,
    })
}

#[derive(Serialize)]
pub struct Hit {
    pub distance_mm: f64,
    pub point: [f64; 3],
    /// The surface's outward normal there, from its triangle's winding.
    pub normal: [f64; 3],
    /// Whether the ray passes out of the solid here: true for the first hit when the ray
    /// starts inside it.
    pub leaving: bool,
    pub triangle: Option<u32>,
    pub face: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

/// Whether a ray reaches a box within `max` of its origin.
pub fn ray_meets_box(
    origin: [f64; 3],
    direction: [f64; 3],
    max: f64,
    lo: [f64; 3],
    hi: [f64; 3],
) -> bool {
    let length = direction.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !(length > 0.0) {
        return false;
    }
    let (mut near, mut far) = (0.0f64, max);
    for k in 0..3 {
        let d = direction[k] / length;
        if d == 0.0 {
            if origin[k] < lo[k] || origin[k] > hi[k] {
                return false;
            }
            continue;
        }
        let (t1, t2) = ((lo[k] - origin[k]) / d, (hi[k] - origin[k]) / d);
        near = near.max(t1.min(t2));
        far = far.min(t1.max(t2));
        if near > far {
            return false;
        }
    }
    true
}

pub fn ray(mesh: &Mesh, origin: [f64; 3], direction: [f64; 3], max: f64) -> Result<Option<Hit>> {
    let direction = Vector::from(direction);
    ensure!(
        direction.norm() > 0.0 && direction.norm().is_finite() && max > 0.0,
        "a ray needs a nonzero direction and a positive maximum distance"
    );
    let ray = Ray::new(Point::from(origin), direction.normalize());
    Ok(mesh
        .shape
        .cast_local_ray_and_get_normal(&ray, max, false)
        .map(|hit| {
            let triangle = match hit.feature {
                parry3d_f64::shape::FeatureId::Face(i) => {
                    Some(i % mesh.shape.indices().len() as u32)
                }
                _ => None,
            };
            let normal = triangle.and_then(|i| outward(mesh, i)).unwrap_or(hit.normal);
            Hit {
                distance_mm: hit.time_of_impact,
                point: xyz(ray.point_at(hit.time_of_impact)),
                normal: normal.into(),
                leaving: normal.dot(&ray.dir) > 0.0,
                triangle: triangle.map(|i| mesh.solid_triangle(i)),
                face: triangle.and_then(|i| mesh.face(i)),
                sources: mesh.sources(triangle.and_then(|i| mesh.face(i))),
                features: triangle.map(|i| mesh.feature_names(i)).unwrap_or_default(),
            }
        }))
}

#[derive(Serialize)]
pub struct Segment {
    pub points: [[f64; 3]; 2],
    pub triangle: u32,
    pub face: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

#[derive(Serialize)]
pub struct Section {
    pub normal: [f64; 3],
    pub offset_mm: f64,
    pub segments: Vec<Segment>,
    pub coplanar_triangles: Vec<u32>,
}

/// Cut the mesh with the plane normal·point = offset. Each segment is one triangle's crossing
/// and keeps that triangle's face; segments are not joined into outlines.
pub fn section(mesh: &Mesh, normal: [f64; 3], offset: f64) -> Result<Section> {
    let n = Vector::from(normal);
    let length = n.norm();
    ensure!(
        length > 0.0 && length.is_finite(),
        "a section normal needs a finite nonzero length"
    );
    let n = n / length;
    let offset = offset / length;
    let mut result = Section {
        normal: n.into(),
        offset_mm: offset,
        segments: vec![],
        coplanar_triangles: vec![],
    };
    let tolerance = 1e-9;
    let candidates = mesh.shape.bvh().leaves(|node: &BvhNode| {
        let bounds = node.aabb();
        let c = bounds.center();
        let h = bounds.half_extents();
        (n.dot(&c.coords) - offset).abs() <= n.abs().dot(&h) + tolerance
    });
    for i in candidates {
        let t = mesh.shape.triangle(i);
        let p = [t.a, t.b, t.c];
        let d = p.map(|v| n.dot(&v.coords) - offset);
        if d.iter().all(|v| v.abs() <= tolerance) {
            result.coplanar_triangles.push(mesh.solid_triangle(i));
            continue;
        }
        let mut points = Vec::new();
        for e in 0..3 {
            let j = (e + 1) % 3;
            if d[e].abs() <= tolerance {
                points.push(p[e]);
            }
            if (d[e] < -tolerance && d[j] > tolerance) || (d[e] > tolerance && d[j] < -tolerance) {
                points.push(p[e] + (p[j] - p[e]) * (d[e] / (d[e] - d[j])));
            }
        }
        points.dedup_by(|a, b| (*a - *b).norm() <= tolerance);
        if points.len() >= 2 && (points[0] - points[1]).norm() > tolerance {
            result.segments.push(Segment {
                points: [xyz(points[0]), xyz(points[1])],
                triangle: mesh.solid_triangle(i),
                face: mesh.face(i),
                sources: mesh.sources(mesh.face(i)),
                features: mesh.feature_names(i),
            });
        }
    }
    result.segments.sort_by_key(|s| s.triangle);
    result.coplanar_triangles.sort_unstable();
    Ok(result)
}
