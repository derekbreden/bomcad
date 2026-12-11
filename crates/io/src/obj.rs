//! Wavefront OBJ: each `o` or `g` group becomes a solid; polygons are fan-triangulated. Colours
//! come from the vertices (`v x y z r g b`) and else from the `Kd` of the material a face uses
//! (`usemtl`, from the `.mtl` files `mtllib` names beside the OBJ); both are sRGB, as every OBJ
//! writer means them.
use crate::{LoadOptions, area_normals, file_stem, place, srgb_to_linear, unique_names, world_frame};
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde_json::json;
use std::{collections::HashMap, path::Path};

/// Statements about normals, texture and smoothing, which leave the triangles and colours alone.
const IGNORED: [&str; 4] = ["vn", "vt", "vp", "s"];

struct Group {
    name: String,
    /// Global vertex index and the material's colour to this group's own vertex.
    remap: HashMap<(usize, Option<[u32; 3]>), u32>,
    positions: Vec<[f32; 3]>,
    colors: Vec<Option<[f32; 3]>>,
    indices: Vec<u32>,
}

/// An sRGB component as linear.
fn linear(v: f32) -> f32 {
    srgb_to_linear(f64::from(v.clamp(0.0, 1.0))) as f32
}

/// The `Kd` of each material an `.mtl` file names, linear.
fn diffuse(text: &str) -> HashMap<String, [f32; 3]> {
    let mut out = HashMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let mut words = line.split('#').next().unwrap_or("").split_ascii_whitespace();
        match words.next() {
            Some("newmtl") => current = Some(words.collect::<Vec<_>>().join(" ")),
            Some("Kd") => {
                let rgb: Vec<f32> = words.take(3).filter_map(|w| w.parse().ok()).collect();
                if let (Some(name), &[r, g, b]) = (&current, rgb.as_slice()) {
                    out.insert(name.clone(), [linear(r), linear(g), linear(b)]);
                }
            }
            _ => {}
        }
    }
    out
}

pub fn decode(bytes: &[u8], options: &LoadOptions, origin: Option<&Path>) -> Result<Scene> {
    let text = std::str::from_utf8(bytes).context("OBJ is not UTF-8 text")?;
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut vertex_colors: Vec<Option<[f32; 3]>> = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut current: Option<usize> = None;
    let mut materials: HashMap<String, [f32; 3]> = HashMap::new();
    let mut material: Option<[f32; 3]> = None;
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
                vertex_colors.push((v.len() >= 6).then(|| [v[v.len() - 3], v[v.len() - 2], v[v.len() - 1]].map(linear)));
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
                    let local = *group.remap.entry((global, material.map(|c| c.map(f32::to_bits)))).or_insert_with(|| {
                        group.positions.push(vertices[global]);
                        group.colors.push(vertex_colors[global].or(material));
                        group.positions.len() as u32 - 1
                    });
                    corners.push(local);
                }
                ensure!(corners.len() >= 3, "line {line_no}: a face has {} corners", corners.len());
                for k in 1..corners.len() - 1 {
                    group.indices.extend_from_slice(&[corners[0], corners[k], corners[k + 1]]);
                }
            }
            "mtllib" => {
                // A library that cannot be read leaves its materials' faces uncoloured.
                let dir = origin.and_then(Path::parent);
                for file in words {
                    if let Some(text) = dir.and_then(|d| std::fs::read_to_string(d.join(file)).ok()) {
                        materials.extend(diffuse(&text));
                    }
                }
            }
            "usemtl" => material = materials.get(&words.collect::<Vec<_>>().join(" ")).copied(),
            "l" | "p" => bail!("line {line_no}: `{keyword}` draws lines or points, which are not surfaces"),
            k if IGNORED.contains(&k) => {}
            other => bail!("line {line_no}: unknown OBJ statement `{other}`"),
        }
    }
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
            colors: group.colors.iter().any(Option::is_some).then(|| group.colors.iter().map(|c| c.unwrap_or([1.0; 3])).collect()),
            indices: group.indices,
            ..Solid::default()
        };
        place(&mut solid, &frame)?;
        solids.push(solid);
    }
    ensure!(!solids.is_empty(), "the OBJ has no faces");
    Ok(Scene { digest: String::new(), format: Format::Obj, units, up, solids, meta: json!({}) })
}
