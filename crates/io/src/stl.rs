//! STL, binary and ASCII: one solid named by the file stem, exactly equal corners welded.
use crate::{LoadOptions, file_stem, place, solid_from_corners, world_frame};
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::{Format, Scene, Units, Up};
use serde_json::json;
use std::path::Path;

pub fn decode(bytes: &[u8], options: &LoadOptions, origin: Option<&Path>) -> Result<Scene> {
    let binary_size = bytes.get(80..84).map(|b| 84 + 50 * u32::from_le_bytes(b.try_into().unwrap()) as u64);
    let corners = if binary_size == Some(bytes.len() as u64) {
        binary(bytes)?
    } else if bytes.trim_ascii_start().starts_with(b"solid") {
        ascii(bytes)?
    } else if let Some(size) = binary_size {
        bail!("binary STL states {} triangles ({size} bytes) but the file holds {} bytes", (size - 84) / 50, bytes.len())
    } else {
        bail!("not an STL: shorter than a binary header and not ASCII `solid`")
    };
    ensure!(!corners.is_empty(), "the STL holds no triangles");
    let (units, up) = crate::defaults(options, Units::Millimetre, Up::Z);
    let mut solid = solid_from_corners(file_stem(origin, "stl"), &corners)?;
    place(&mut solid, &world_frame(units, up))?;
    Ok(Scene { digest: String::new(), format: Format::Stl, units, up, solids: vec![solid], meta: json!({}) })
}

fn binary(bytes: &[u8]) -> Result<Vec<[f32; 3]>> {
    Ok(bytes[84..]
        .chunks_exact(50)
        .flat_map(|tri| {
            (0..3).map(move |k| std::array::from_fn(|i| f32::from_le_bytes(tri[12 + k * 12 + i * 4..][..4].try_into().unwrap())))
        })
        .collect())
}

fn ascii(bytes: &[u8]) -> Result<Vec<[f32; 3]>> {
    let text = std::str::from_utf8(bytes).context("ASCII STL is not UTF-8 text")?;
    let mut corners = Vec::new();
    let mut in_loop = 0usize;
    for (n, line) in text.lines().enumerate() {
        let line_no = n + 1;
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            None => {}
            Some("solid" | "endsolid" | "facet" | "endfacet") => {}
            Some("outer") => in_loop = 0,
            Some("vertex") => {
                let v: Vec<f32> = words.map(|w| w.parse::<f32>()).collect::<Result<_, _>>().with_context(|| format!("line {line_no}: vertex is not three numbers"))?;
                ensure!(v.len() == 3, "line {line_no}: vertex has {} numbers", v.len());
                corners.push([v[0], v[1], v[2]]);
                in_loop += 1;
            }
            Some("endloop") => ensure!(in_loop == 3, "line {line_no}: a facet has {in_loop} vertices (STL facets have 3)"),
            Some(other) => bail!("line {line_no}: unknown ASCII STL keyword `{other}`"),
        }
    }
    ensure!(corners.len() % 3 == 0, "ASCII STL ends inside a facet");
    Ok(corners)
}
