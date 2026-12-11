//! 3MF: the zip container, its model part, objects with meshes or components, build items with
//! transforms, the `unit` attribute, and the production extension's `p:path` references to other
//! model parts in the same container. Colours come from base materials and the materials
//! extension's colour groups, for an object and for each triangle's corners.
use crate::{Frame, IDENTITY, LoadOptions, area_normals, compose, place, srgb_to_linear, unique_names, world_frame};
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    io::{Cursor, Read},
};

const PRODUCTION: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";
const MATERIAL: &str = "http://schemas.microsoft.com/3dmanufacturing/material/2015/02";
const CORE: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
const MODEL_RELATIONSHIP: &str = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";

struct Component {
    path: Option<String>,
    object: u64,
    frame: Frame,
}

enum Shape {
    Mesh { positions: Vec<[f32; 3]>, indices: Vec<u32>, colors: Option<Vec<[f32; 3]>> },
    Components(Vec<Component>),
}

struct Object {
    name: Option<String>,
    shape: Shape,
    color: Option<[f64; 3]>,
}

struct Model {
    unit: Option<String>,
    metadata: Map<String, Value>,
    objects: HashMap<u64, Object>,
    build: Vec<Component>,
}

fn part_name(path: &str) -> String {
    path.trim_start_matches('/').to_string()
}

fn read_part(zip: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<Option<String>> {
    let mut file = match zip.by_name(name) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("3MF part {name}")),
    };
    let mut text = String::new();
    file.read_to_string(&mut text).with_context(|| format!("3MF part {name} is not UTF-8 text"))?;
    Ok(Some(text))
}

fn frame(text: Option<&str>, part: &str) -> Result<Frame> {
    let Some(text) = text else { return Ok(IDENTITY) };
    let v: Vec<f64> = text
        .split_ascii_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .with_context(|| format!("{part}: transform `{text}` is not numbers"))?;
    ensure!(v.len() == 12 && v.iter().all(|x| x.is_finite()), "{part}: transform `{text}` is not 12 finite numbers");
    Ok(std::array::from_fn(|r| std::array::from_fn(|c| if c == 3 { v[9 + r] } else { v[c * 3 + r] })))
}

fn hex_color(text: &str) -> Option<[f64; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 && hex.len() != 8 {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| srgb_to_linear(v as f64 / 255.0));
    Some([channel(0)?, channel(2)?, channel(4)?])
}

fn attr<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.attributes().find(|a| a.name() == name && (a.namespace().is_none() || a.namespace() == Some(CORE))).map(|a| a.value())
}

fn id(node: roxmltree::Node, name: &str, part: &str) -> Result<u64> {
    let text = attr(node, name).with_context(|| format!("{part}: <{}> has no {name}", node.tag_name().name()))?;
    text.parse().with_context(|| format!("{part}: {name} `{text}` is not a number"))
}

fn path_attr<'a>(node: roxmltree::Node<'a, 'a>) -> Option<String> {
    node.attributes().find(|a| a.name() == "path" && a.namespace() == Some(PRODUCTION)).map(|a| part_name(a.value()))
}

fn parse(text: &str, part: &str) -> Result<Model> {
    let doc = roxmltree::Document::parse(text).with_context(|| format!("{part} is not XML"))?;
    let root = doc.root_element();
    ensure!(root.tag_name().name() == "model", "{part}: root element is <{}>, not <model>", root.tag_name().name());
    if let Some(required) = attr(root, "requiredextensions") {
        for prefix in required.split_ascii_whitespace() {
            let ns = root.lookup_namespace_uri(Some(prefix)).unwrap_or(prefix);
            ensure!(ns == PRODUCTION || ns == MATERIAL, "{part} requires the 3MF extension {ns}, which bomcad does not read");
        }
    }
    let mut materials: HashMap<u64, Vec<Option<[f64; 3]>>> = HashMap::new();
    let mut objects = HashMap::new();
    let mut metadata = Map::new();
    for child in root.children().filter(roxmltree::Node::is_element) {
        if child.tag_name().name() == "metadata" {
            if let Some(name) = attr(child, "name") {
                metadata.insert(name.to_string(), json!(child.text().unwrap_or("").trim()));
            }
        }
    }
    let resources = root.children().find(|n| n.has_tag_name("resources"));
    for res in resources.iter().flat_map(|r| r.children().filter(roxmltree::Node::is_element)) {
        match res.tag_name().name() {
            "basematerials" => {
                let colors = res.children().filter(|n| n.has_tag_name("base")).map(|b| attr(b, "displaycolor").and_then(hex_color)).collect();
                materials.insert(id(res, "id", part)?, colors);
            }
            "colorgroup" => {
                let colors = res.children().filter(|n| n.has_tag_name("color")).map(|c| attr(c, "color").and_then(hex_color)).collect();
                materials.insert(id(res, "id", part)?, colors);
            }
            "object" => {
                let object_id = id(res, "id", part)?;
                let what = format!("{part}: object {object_id}");
                let pid: Option<u64> = attr(res, "pid").map(|p| p.parse().with_context(|| format!("{what}: pid is not a number"))).transpose()?;
                let color = match pid {
                    Some(pid) => {
                        let index: usize = attr(res, "pindex").unwrap_or("0").parse().with_context(|| format!("{what}: pindex is not a number"))?;
                        materials.get(&pid).and_then(|m| m.get(index).copied().flatten())
                    }
                    None => None,
                };
                let shape = if let Some(mesh) = res.children().find(|n| n.has_tag_name("mesh")) {
                    mesh_shape(mesh, &what, &materials, pid, color)?
                } else if let Some(components) = res.children().find(|n| n.has_tag_name("components")) {
                    let list = components
                        .children()
                        .filter(|n| n.has_tag_name("component"))
                        .map(|c| Ok(Component { path: path_attr(c), object: id(c, "objectid", &what)?, frame: frame(attr(c, "transform"), &what)? }))
                        .collect::<Result<Vec<_>>>()?;
                    Shape::Components(list)
                } else {
                    let kind = res.children().find(roxmltree::Node::is_element).map_or("nothing".to_string(), |n| format!("<{}>", n.tag_name().name()));
                    bail!("{what} holds {kind}, not a mesh or components");
                };
                objects.insert(object_id, Object { name: attr(res, "name").map(str::to_string), shape, color });
            }
            _ => {}
        }
    }
    let build = root
        .children()
        .find(|n| n.has_tag_name("build"))
        .iter()
        .flat_map(|b| b.children().filter(|n| n.has_tag_name("item")))
        .map(|item| Ok(Component { path: path_attr(item), object: id(item, "objectid", part)?, frame: frame(attr(item, "transform"), part)? }))
        .collect::<Result<Vec<_>>>()?;
    Ok(Model { unit: attr(root, "unit").map(str::to_string), metadata, objects, build })
}

/// A mesh, its vertices split where triangles meeting at them give them different colours. A
/// triangle's colour is its corners' properties (`p1`, `p2`, `p3` in its `pid` group, or the
/// object's), else the object's own colour.
fn mesh_shape(mesh: roxmltree::Node, what: &str, materials: &HashMap<u64, Vec<Option<[f64; 3]>>>, pid: Option<u64>, own: Option<[f64; 3]>) -> Result<Shape> {
    if let Some(other) = mesh.children().find(|n| n.is_element() && !n.has_tag_name("vertices") && !n.has_tag_name("triangles")) {
        bail!("{what}: mesh holds <{}>, which bomcad does not read", other.tag_name().name());
    }
    let mut positions = Vec::new();
    for v in mesh.children().filter(|n| n.has_tag_name("vertices")).flat_map(|n| n.children()).filter(|n| n.has_tag_name("vertex")) {
        let coord = |k: &str| -> Result<f32> {
            let text = attr(v, k).with_context(|| format!("{what}: vertex without {k}"))?;
            let value: f32 = text.parse().with_context(|| format!("{what}: vertex {k} `{text}` is not a number"))?;
            ensure!(value.is_finite(), "{what}: non-finite coordinate");
            Ok(value)
        };
        positions.push([coord("x")?, coord("y")?, coord("z")?]);
    }
    let mut indices = Vec::new();
    let mut corners: Vec<Option<[f64; 3]>> = Vec::new();
    for t in mesh.children().filter(|n| n.has_tag_name("triangles")).flat_map(|n| n.children()).filter(|n| n.has_tag_name("triangle")) {
        for k in ["v1", "v2", "v3"] {
            let i = id(t, k, what)?;
            ensure!((i as usize) < positions.len(), "{what}: triangle vertex {i} out of range ({} vertices)", positions.len());
            indices.push(i as u32);
        }
        let group = match attr(t, "pid") {
            Some(p) => Some(p.parse::<u64>().with_context(|| format!("{what}: triangle pid `{p}` is not a number"))?),
            None => pid,
        };
        let first = attr(t, "p1");
        for k in ["p1", "p2", "p3"] {
            let color = match (group, attr(t, k).or(first)) {
                (Some(g), Some(p)) => {
                    let p: usize = p.parse().with_context(|| format!("{what}: triangle {k} `{p}` is not a number"))?;
                    materials.get(&g).and_then(|m| m.get(p).copied().flatten())
                }
                _ => None,
            };
            corners.push(color.or(own));
        }
    }
    if corners.iter().all(|c| *c == own) {
        return Ok(Shape::Mesh { positions, indices, colors: None });
    }
    let mut split: HashMap<(u32, Option<[u64; 3]>), u32> = HashMap::new();
    let (mut placed, mut colors, mut remapped) = (Vec::new(), Vec::new(), Vec::with_capacity(indices.len()));
    for (&i, color) in indices.iter().zip(&corners) {
        let local = *split.entry((i, color.map(|c| c.map(f64::to_bits)))).or_insert_with(|| {
            placed.push(positions[i as usize]);
            colors.push(color.map_or([1.0; 3], |c| c.map(|v| v as f32)));
            placed.len() as u32 - 1
        });
        remapped.push(local);
    }
    Ok(Shape::Mesh { positions: placed, indices: remapped, colors: Some(colors) })
}

struct Leaf {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    colors: Option<Vec<[f32; 3]>>,
    frame: Frame,
    color: Option<[f64; 3]>,
}

struct Reader<'a> {
    zip: zip::ZipArchive<Cursor<&'a [u8]>>,
    models: HashMap<String, Model>,
}

impl Reader<'_> {
    fn model(&mut self, part: &str) -> Result<&Model> {
        if !self.models.contains_key(part) {
            let text = read_part(&mut self.zip, part)?.with_context(|| format!("the 3MF refers to model part {part}, which it does not contain"))?;
            let model = parse(&text, part)?;
            self.models.insert(part.to_string(), model);
        }
        Ok(&self.models[part])
    }

    fn leaves(&mut self, part: &str, object: u64, frame: Frame, depth: usize, out: &mut Vec<Leaf>) -> Result<()> {
        ensure!(depth < 64, "{part}: components nest deeper than 64 levels (a cycle?)");
        let model = self.model(part)?;
        let obj = model.objects.get(&object).with_context(|| format!("{part}: object {object} does not exist"))?;
        match &obj.shape {
            Shape::Mesh { positions, indices, colors } => {
                let color = if colors.is_some() { None } else { obj.color };
                out.push(Leaf { positions: positions.clone(), indices: indices.clone(), colors: colors.clone(), frame, color });
                Ok(())
            }
            Shape::Components(list) => {
                let list: Vec<_> = list.iter().map(|c| (c.path.clone(), c.object, c.frame)).collect();
                let color = obj.color;
                let start = out.len();
                for (path, child, child_frame) in list {
                    let path = path.unwrap_or_else(|| part.to_string());
                    self.leaves(&path, child, compose(&frame, &child_frame), depth + 1, out)?;
                }
                for leaf in out[start..].iter_mut().filter(|l| l.colors.is_none()) {
                    leaf.color = leaf.color.or(color);
                }
                Ok(())
            }
        }
    }
}

pub fn decode(bytes: &[u8], options: &LoadOptions) -> Result<Scene> {
    let zip = zip::ZipArchive::new(Cursor::new(bytes)).context("not a 3MF: the file is not a zip container")?;
    let mut reader = Reader { zip, models: HashMap::new() };
    let mut root = "3D/3dmodel.model".to_string();
    if let Some(rels) = read_part(&mut reader.zip, "_rels/.rels")? {
        let doc = roxmltree::Document::parse(&rels).context("_rels/.rels is not XML")?;
        if let Some(target) = doc
            .descendants()
            .find(|n| n.has_tag_name("Relationship") && n.attribute("Type") == Some(MODEL_RELATIONSHIP))
            .and_then(|n| n.attribute("Target"))
        {
            root = part_name(target);
        }
    }
    ensure!(
        reader.zip.index_for_name(&root).is_some(),
        "the 3MF has no model part ({root}); it is not a 3MF model or it is empty"
    );
    let model = reader.model(&root)?;
    let unit = model.unit.clone();
    let mut meta = Map::new();
    if !model.metadata.is_empty() {
        meta.insert("metadata".into(), Value::Object(model.metadata.clone()));
    }
    let (units, extra_scale) = match unit.as_deref() {
        None => (options.units.unwrap_or(Units::Millimetre), 1.0),
        Some("micron") => (Units::Millimetre, 0.001),
        Some(text) => (Units::parse(text).with_context(|| format!("{root}: unknown unit `{text}`"))?, 1.0),
    };
    if let Some(unit) = &unit {
        meta.insert("unit".into(), json!(unit));
    }
    let up = options.up.unwrap_or(Up::Z);
    let mut world = world_frame(units, up);
    for row in &mut world {
        for v in &mut row[..3] {
            *v *= extra_scale;
        }
    }
    let items: Vec<_> = model.build.iter().map(|c| (c.path.clone(), c.object, c.frame)).collect();
    let names: HashMap<u64, Option<String>> = model.objects.iter().map(|(k, o)| (*k, o.name.clone())).collect();
    let mut solids = Vec::new();
    let mut base_names = Vec::new();
    for (path, object, item_frame) in items {
        let part = path.unwrap_or_else(|| root.clone());
        let name = if part == root { names.get(&object).cloned().flatten() } else { reader.model(&part)?.objects.get(&object).and_then(|o| o.name.clone()) }
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("object-{object}"));
        let mut leaves = Vec::new();
        reader.leaves(&part, object, item_frame, 0, &mut leaves)?;
        for leaf in leaves {
            let mut solid = Solid { name: name.clone(), color: leaf.color, positions: leaf.positions, colors: leaf.colors, indices: leaf.indices, ..Solid::default() };
            place(&mut solid, &compose(&world, &leaf.frame)).with_context(|| format!("object {object}"))?;
            solid.normals = area_normals(&solid.positions, &solid.indices)?;
            base_names.push(name.clone());
            solids.push(solid);
        }
    }
    ensure!(!solids.is_empty(), "the 3MF build places no triangles");
    for (solid, name) in solids.iter_mut().zip(unique_names(base_names)) {
        solid.name = name;
    }
    Ok(Scene { digest: String::new(), format: Format::ThreeMf, units, up, solids, meta: Value::Object(meta) })
}
