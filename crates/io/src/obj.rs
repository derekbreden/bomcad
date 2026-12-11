//! Wavefront OBJ: each `o` or `g` group becomes a solid; polygons are fan-triangulated.
use crate::{LoadOptions, area_normals, file_stem, place, unique_names, world_frame};
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde_json::json;
use std::{collections::HashMap, path::Path};

/// Statements that describe materials, texture and smoothing, which leave the triangles alone.
const IGNORED: [&str; 6] = ["vn", "vt", "vp", "s", "mtllib", "usemtl"];

struct Group {
    name: String,
    /// Global vertex index to this group's own.
    remap: HashMap<usize, u32>,
    positions: Vec<[f32; 3]>,
    colors: Vec<[f32; 3]>,
    indices: Vec<u32>,
}

pub fn decode(bytes: &[u8], options: &LoadOptions, origin: Option<&Path>) -> Result<Scene> {
    let text = std::str::from_utf8(bytes).context("OBJ is not UTF-8 text")?;
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut vertex_colors: Vec<Option<[f32; 3]>> = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut current: Option<usize> = None;
    let stem = file_stem(origin, "obj");
    let mut lines = text.lines().enumerate().peekable();
    while let Some((n, raw)) = lines.next() {
        let line_no = n + 1;
        let mut line = raw.split('#').next().unwrap_or("").trim().to_string();
        while line.ends_with('\\') {
            line.pop();
            match lines.next() {
                Some((_, more)) => line.push_str(more.split('#').next().unwrap_or("").trim()),
                None => break,
            }
        }
        let mut words = line.split_ascii_whitespace();
        let Some(keyword) = words.next() else { continue };
        match keyword {
            "v" => {
                let v: Vec<f32> = words.map(str::parse).collect::<Result<_, _>>().with_context(|| format!("line {line_no}: vertex is not numbers"))?;
                ensure!(matches!(v.len(), 3 | 4 | 6 | 7), "line {line_no}: vertex has {} numbers", v.len());
                ensure!(v.iter().all(|x| x.is_finite()), "line {line_no}: non-finite coordinate");
                if v.len() == 4 {
                    ensure!(v[3] == 1.0, "line {line_no}: vertex weight {} (bomcad reads weight 1)", v[3]);
                }
                vertices.push([v[0], v[1], v[2]]);
                vertex_colors.push((v.len() >= 6).then(|| [v[v.len() - 3], v[v.len() - 2], v[v.len() - 1]]));
            }
            "o" | "g" => {
                let name = words.collect::<Vec<_>>().join(" ");
                let name = if name.is_empty() { stem.clone() } else { name };
                current = Some(*by_name.entry(name.clone()).or_insert_with(|| {
                    groups.push(Group { name, remap: HashMap::new(), positions: Vec::new(), colors: Vec::new(), indices: Vec::new() });
                    groups.len() - 1
                }));
            }
            "f" => {
                let g = *current.get_or_insert_with(|| {
                    *by_name.entry(stem.clone()).or_insert_with(|| {
                        groups.push(Group { name: stem.clone(), remap: HashMap::new(), positions: Vec::new(), colors: Vec::new(), indices: Vec::new() });
                        groups.len() - 1
                    })
                });
                let group = &mut groups[g];
                let mut corners = Vec::new();
                for word in words {
                    let first = word.split('/').next().unwrap_or("");
                    let i: i64 = first.parse().with_context(|| format!("line {line_no}: face corner `{word}` is not an index"))?;
                    let global = if i > 0 { i - 1 } else { vertices.len() as i64 + i };
                    ensure!(
                        i != 0 && global >= 0 && (global as usize) < vertices.len(),
                        "line {line_no}: vertex index {i} out of range ({} vertices so far)",
                        vertices.len()
                    );
                    let global = global as usize;
                    let local = *group.remap.entry(global).or_insert_with(|| {
                        group.positions.push(vertices[global]);
                        group.colors.push(vertex_colors[global].unwrap_or([1.0; 3]));
                        group.positions.len() as u32 - 1
                    });
                    corners.push(local);
                }
                ensure!(corners.len() >= 3, "line {line_no}: a face has {} corners", corners.len());
                for k in 1..corners.len() - 1 {
                    group.indices.extend_from_slice(&[corners[0], corners[k], corners[k + 1]]);
                }
            }
            "l" | "p" => bail!("line {line_no}: `{keyword}` draws lines or points, which are not surfaces"),
            k if IGNORED.contains(&k) => {}
            other => bail!("line {line_no}: unknown OBJ statement `{other}`"),
        }
    }
    let has_colors = vertex_colors.iter().any(Option::is_some);
    let (units, up) = crate::defaults(options, Units::Millimetre, Up::Z);
    let frame = world_frame(units, up);
    // A group that names no faces holds no geometry; only groups with faces become solids.
    groups.retain(|g| !g.indices.is_empty());
    let names = unique_names(groups.iter().map(|g| g.name.clone()).collect());
    let mut solids = Vec::new();
    for (group, name) in groups.into_iter().zip(names) {
        let normals = area_normals(&group.positions, &group.indices)?;
        let mut solid = Solid {
            name,
            positions: group.positions,
            normals,
            colors: has_colors.then_some(group.colors),
            indices: group.indices,
            ..Solid::default()
        };
        place(&mut solid, &frame)?;
        solids.push(solid);
    }
    ensure!(!solids.is_empty(), "the OBJ has no faces");
    Ok(Scene { digest: String::new(), format: Format::Obj, units, up, solids, meta: json!({}) })
}
