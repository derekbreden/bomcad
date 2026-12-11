//! A solid from bare triangles: each corner's normal the average of the triangles about its
//! vertex that turn from its own by less than a crease, so flat faces stay flat and curved ones
//! read smooth.
use bomcad_scene::Solid;
use std::collections::HashMap;

/// Triangles meeting at more than this angle meet at a crease, degrees.
const CREASE_DEG: f32 = 30.0;

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt();
    if l > 0.0 { a.map(|v| v / l) } else { [0.0; 3] }
}

/// The solid `name` of `positions` and `indices`, its vertices split where creases need two
/// normals.
pub fn solid(name: String, positions: Vec<[f32; 3]>, indices: Vec<u32>) -> Solid {
    let triangles = indices.len() / 3;
    let area: Vec<[f32; 3]> = indices
        .chunks_exact(3)
        .map(|t| {
            let [a, b, c] = [0, 1, 2].map(|k| positions[t[k] as usize]);
            cross(sub(b, a), sub(c, a))
        })
        .collect();
    let facing: Vec<[f32; 3]> = area.iter().map(|&n| unit(n)).collect();
    let mut start = vec![0u32; positions.len() + 1];
    for &v in &indices {
        start[v as usize + 1] += 1;
    }
    for i in 0..positions.len() {
        start[i + 1] += start[i];
    }
    let mut about = vec![0u32; indices.len()];
    let mut fill = start.clone();
    for (corner, &v) in indices.iter().enumerate() {
        about[fill[v as usize] as usize] = (corner / 3) as u32;
        fill[v as usize] += 1;
    }
    let crease = CREASE_DEG.to_radians().cos();
    let mut out_positions: Vec<[f32; 3]> = Vec::with_capacity(positions.len());
    let mut out_normals: Vec<[f32; 3]> = Vec::with_capacity(positions.len());
    let mut made: HashMap<(u32, [i16; 3]), u32> = HashMap::with_capacity(positions.len());
    let mut out_indices = Vec::with_capacity(indices.len());
    for t in 0..triangles {
        for k in 0..3 {
            let v = indices[t * 3 + k];
            let own = facing[t];
            let mut n = [0.0f32; 3];
            for &other in &about[start[v as usize] as usize..start[v as usize + 1] as usize] {
                if dot(facing[other as usize], own) >= crease {
                    let a = area[other as usize];
                    n = [n[0] + a[0], n[1] + a[1], n[2] + a[2]];
                }
            }
            let n = unit(n);
            let key = (v, n.map(|c| (c * 4096.0).round() as i16));
            let index = *made.entry(key).or_insert_with(|| {
                out_positions.push(positions[v as usize]);
                out_normals.push(n);
                (out_positions.len() - 1) as u32
            });
            out_indices.push(index);
        }
    }
    Solid { name, positions: out_positions, normals: out_normals, indices: out_indices, ..Solid::default() }
}
