//! How far each version's surface stands from the other's, against what tessellation can
//! explain there.
//!
//! A mesh of a curved surface cuts across it: a point of the true surface sits off the mesh's
//! facets by up to the facets' chord error. A triangle's chord error is estimated along each of
//! its edges: the change in the surface's normal from one end to the other, along the edge, times
//! the edge's length, over 8 (an arc's sagitta, the edge's length times the angle it turns, over
//! 8). The normal at a corner is the facets about it that turn from the
//! triangle by less than a crease, weighted by area: facets meeting at more than a crease meet
//! at a feature edge, which says nothing about curvature. On a flat face the chord error is zero.
//!
//! A point is changed only when its distance to the other version's surface exceeds the chord
//! errors of both meshes there plus [`FLOOR_MM`]. Points are sampled at the vertices, the edge
//! midpoints and the centroid of every triangle, so a change inside a large facet is found too.

use bomcad_scene::Solid;
use parry3d_f64::{
    math::Point,
    query::PointQueryWithLocation,
    shape::{TriMesh, TrianglePointLocation},
};
use std::collections::{HashMap, HashSet};

/// The least a surface must move to count as changed, mm.
pub const FLOOR_MM: f64 = 0.001;
/// An edge's sagitta is its turn times its length over 8; a triangle's interior bulges from the
/// true surface by up to 4/3 of its edges' (its circumradius against its half-edge), so over 6.
const SAGITTA: f64 = 6.0;
/// Facets meeting at more than this meet at a feature edge, degrees.
const CREASE_DEG: f64 = 30.0;

pub type V3 = [f64; 3];

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}

fn key(p: &[f32; 3]) -> [u32; 3] {
    p.map(|v| if v == 0.0 { 0 } else { v.to_bits() })
}

/// One version of a solid, ready to be measured against.
pub struct Surface<'a> {
    pub solid: &'a Solid,
    /// The length a triangle is split down to when a change crosses it, mm.
    pub fine: f64,
    /// Each triangle's unit normal, area and chord error.
    normal: Vec<V3>,
    area: Vec<f64>,
    pub chord: Vec<f64>,
    /// Each vertex's chord error: the largest of the triangles about it, seams joined.
    vertex_chord: Vec<f64>,
    /// Across each triangle's edges (a→b, b→c, c→a), the triangle beside it.
    beside: Vec<[Option<u32>; 3]>,
    mesh: Option<TriMesh>,
    /// The triangles, each as its three corners' positions, sorted, to find one the other
    /// version has too.
    exact: HashSet<[[u32; 3]; 3]>,
}

impl<'a> Surface<'a> {
    pub fn new(solid: &'a Solid) -> Surface<'a> {
        let p = |i: u32| solid.positions[i as usize].map(f64::from);
        let triangles: Vec<[u32; 3]> = solid.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
        let mut normal = Vec::with_capacity(triangles.len());
        let mut area = Vec::with_capacity(triangles.len());
        for t in &triangles {
            let n = cross(sub(p(t[1]), p(t[0])), sub(p(t[2]), p(t[0])));
            let l = len(n);
            area.push(l / 2.0);
            normal.push(if l > 0.0 { n.map(|c| c / l) } else { [0.0; 3] });
        }
        let mut welded: HashMap<[u32; 3], u32> = HashMap::with_capacity(solid.positions.len());
        let weld: Vec<u32> = solid
            .positions
            .iter()
            .map(|q| {
                let next = welded.len() as u32;
                *welded.entry(key(q)).or_insert(next)
            })
            .collect();
        let mut edges: HashMap<(u32, u32), Vec<(u32, usize)>> = HashMap::with_capacity(triangles.len() * 3 / 2);
        for (i, t) in triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (weld[t[k] as usize], weld[t[(k + 1) % 3] as usize]);
                edges.entry((a.min(b), a.max(b))).or_default().push((i as u32, k));
            }
        }
        let mut beside = vec![[None; 3]; triangles.len()];
        for sharing in edges.values() {
            if let [(t, k), (u, j)] = sharing[..] {
                beside[t as usize][k] = Some(u);
                beside[u as usize][j] = Some(t);
            }
        }
        let crease = CREASE_DEG.to_radians().cos();
        let mut about: Vec<Vec<u32>> = vec![Vec::new(); welded.len()];
        for (i, t) in triangles.iter().enumerate() {
            for &v in t {
                about[weld[v as usize] as usize].push(i as u32);
            }
        }
        // The surface's normal at a corner, as triangle `i` sees it: the triangles about the
        // corner that turn from `i` by less than a crease, weighted by area.
        let smooth = |i: usize, v: u32| -> V3 {
            let mut n = [0.0; 3];
            for &u in &about[weld[v as usize] as usize] {
                let u = u as usize;
                if dot(normal[i], normal[u]) >= crease {
                    n = [n[0] + normal[u][0] * area[u], n[1] + normal[u][1] * area[u], n[2] + normal[u][2] * area[u]];
                }
            }
            let l = len(n);
            if l > 0.0 { n.map(|c| c / l) } else { normal[i] }
        };
        let chord: Vec<f64> = triangles
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let n = t.map(|v| smooth(i, v));
                (0..3)
                    .map(|k| dot(sub(n[(k + 1) % 3], n[k]), sub(p(t[(k + 1) % 3]), p(t[k]))).abs() / SAGITTA)
                    .fold(0.0, f64::max)
            })
            .collect();
        let mut by_weld = vec![0.0f64; welded.len()];
        for (i, t) in triangles.iter().enumerate() {
            for &v in t {
                let w = &mut by_weld[weld[v as usize] as usize];
                *w = w.max(chord[i]);
            }
        }
        let vertex_chord = weld.iter().map(|&w| by_weld[w as usize]).collect();
        let points: Vec<Point<f64>> = solid.positions.iter().map(|q| Point::new(q[0].into(), q[1].into(), q[2].into())).collect();
        let mesh = TriMesh::new(points, triangles.clone()).ok();
        let exact = triangles
            .iter()
            .map(|t| {
                let mut c = t.map(|v| key(&solid.positions[v as usize]));
                c.sort_unstable();
                c
            })
            .collect();
        let fine = solid.bounds().map_or(1.0, |[lo, hi]| len(sub(hi.map(f64::from), lo.map(f64::from))) / 256.0);
        Surface { solid, fine, normal, area, chord, vertex_chord, beside, mesh, exact }
    }

    /// What tessellation can enclose between this mesh and the true surface: each triangle's
    /// area times its chord error, mm³.
    pub fn enclosed(&self) -> f64 {
        self.area.iter().zip(&self.chord).map(|(a, c)| a * c).sum()
    }

    /// Whether every edge is shared by exactly two triangles: a surface that closes.
    pub fn closes(&self) -> bool {
        self.beside.iter().all(|b| b.iter().all(Option::is_some))
    }

    /// At most the volume between this surface and the other where it changed: each changed
    /// triangle's area times its samples' farthest distance, mm³.
    pub fn changed_volume(&self, measured: &Measured) -> f64 {
        (0..self.area.len())
            .map(|t| {
                let far = measured.samples(self.solid, t).iter().filter(|s| s.changed).map(|s| s.distance.abs()).fold(0.0, f64::max);
                self.area[t] * far
            })
            .sum()
    }

    /// The chord error where a point lies on triangle `t` at `location`.
    fn chord_at(&self, t: usize, location: &TrianglePointLocation) -> f64 {
        let corners = self.solid.indices[t * 3..t * 3 + 3].iter().map(|&v| self.vertex_chord[v as usize]);
        match location {
            TrianglePointLocation::OnFace(..) | TrianglePointLocation::OnSolid => self.chord[t],
            TrianglePointLocation::OnVertex(_) | TrianglePointLocation::OnEdge(..) => match location.barycentric_coordinates() {
                Some(w) => corners.zip(w).filter(|(_, w)| *w > 1e-9).map(|(c, _)| c).fold(self.chord[t], f64::max),
                None => self.chord[t],
            },
        }
    }

    /// How `q`, a point of the other version whose own chord error is `own`, stands from this
    /// surface.
    pub fn stand(&self, q: V3, own: f64) -> Stand {
        match self.reach(q) {
            Some((distance, chord)) => Stand { distance, changed: distance.abs() > own + chord + FLOOR_MM },
            None => Stand { distance: 0.0, changed: true },
        }
    }

    /// The signed distance from `p` to this surface (positive outside, along the facet's normal)
    /// and the chord error there.
    fn reach(&self, p: V3) -> Option<(f64, f64)> {
        let mesh = self.mesh.as_ref()?;
        let (projection, (t, location)) = mesh.project_local_point_and_get_location(&Point::new(p[0], p[1], p[2]), false);
        let at = [projection.point.x, projection.point.y, projection.point.z];
        let d = len(sub(p, at));
        let side = dot(sub(p, at), self.normal[t as usize]);
        Some((if side < 0.0 { -d } else { d }, self.chord_at(t as usize, &location)))
    }
}

/// How one sample of a surface stands from the other surface.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stand {
    /// Signed distance, mm: positive outside the other surface.
    pub distance: f64,
    /// Whether the distance exceeds what tessellation explains there.
    pub changed: bool,
}

/// `from` measured against `to`: each vertex, and each triangle's seven samples.
pub struct Measured {
    pub vertex: Vec<Stand>,
    /// Per triangle: its three edge midpoints and its centroid.
    pub inner: Vec<[Stand; 4]>,
}

impl Measured {
    /// The samples of triangle `t`: its three corners, then the rest.
    pub fn samples(&self, solid: &Solid, t: usize) -> [Stand; 7] {
        let c = |k: usize| self.vertex[solid.indices[t * 3 + k] as usize];
        let i = self.inner[t];
        [c(0), c(1), c(2), i[0], i[1], i[2], i[3]]
    }

    /// The largest distance of any sample, and the largest of the changed ones, mm.
    pub fn reach(&self) -> (f64, f64) {
        let all = self.vertex.iter().chain(self.inner.iter().flatten());
        all.fold((0.0f64, 0.0f64), |(any, changed), s| {
            let d = s.distance.abs();
            (any.max(d), if s.changed { changed.max(d) } else { changed })
        })
    }

    pub fn changed(&self) -> bool {
        self.vertex.iter().chain(self.inner.iter().flatten()).any(|s| s.changed)
    }
}

/// Measures `from` against `to`, on a few threads.
pub fn measure(from: &Surface, to: &Surface) -> Measured {
    let solid = from.solid;
    let p = |v: u32| solid.positions[v as usize].map(f64::from);
    let there: HashSet<[u32; 3]> = to.solid.positions.iter().map(key).collect();
    let stand = |q: V3, own: f64| to.stand(q, own);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    let mut vertex = vec![Stand::default(); solid.positions.len()];
    let chunk = vertex.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (n, slots) in vertex.chunks_mut(chunk).enumerate() {
            let stand = &stand;
            let there = &there;
            s.spawn(move || {
                for (k, slot) in slots.iter_mut().enumerate() {
                    let v = n * chunk + k;
                    if !there.contains(&key(&solid.positions[v])) {
                        *slot = stand(p(v as u32), from.vertex_chord[v]);
                    }
                }
            });
        }
    });
    let triangles = solid.indices.len() / 3;
    let mut inner = vec![[Stand::default(); 4]; triangles];
    let chunk = triangles.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (n, slots) in inner.chunks_mut(chunk).enumerate() {
            let stand = &stand;
            s.spawn(move || {
                for (k, slot) in slots.iter_mut().enumerate() {
                    let t = n * chunk + k;
                    let c = [0, 1, 2].map(|j| solid.indices[t * 3 + j]);
                    let mut corners = c.map(|v| key(&solid.positions[v as usize]));
                    corners.sort_unstable();
                    if to.exact.contains(&corners) {
                        continue;
                    }
                    let [a, b, d] = c.map(p);
                    let mid = |x: V3, y: V3| [(x[0] + y[0]) / 2.0, (x[1] + y[1]) / 2.0, (x[2] + y[2]) / 2.0];
                    let edge = |j: usize| from.beside[t][j].map_or(from.chord[t], |u| from.chord[t].max(from.chord[u as usize]));
                    *slot = [
                        stand(mid(a, b), edge(0)),
                        stand(mid(b, d), edge(1)),
                        stand(mid(d, a), edge(2)),
                        stand([(a[0] + b[0] + d[0]) / 3.0, (a[1] + b[1] + d[1]) / 3.0, (a[2] + b[2] + d[2]) / 3.0], from.chord[t]),
                    ];
                }
            });
        }
    });
    Measured { vertex, inner }
}
