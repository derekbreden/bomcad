//! What each body becomes in a picture, and the draws that make it: the role a job gives a body,
//! the material for that role, and the order the draws are made in: opaque by material and
//! front to back, then transparent back to front, then the selection overlay. A solid wholly
//! outside the frame is not drawn.

use crate::camera::Camera;
use crate::gpu::{Draw, MAX_CLIPS, Material, Pass, ViewUniform, flag};
use crate::job::{Framing, Job, Side, any_glob, parse_color};
use crate::scene::{Aabb, Scene};
use crate::shadow::{self, ShadowMap};
use anyhow::{Result, ensure};
use glam::DVec3;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Opaque faces in the body's own finish, or its tint.
    Solid,
    /// X-ray: faint faces and feature edges.
    Xray,
    /// Feature edges alone, faint.
    Ghost,
    /// A faint shell, no edges.
    Shell,
    /// Opaque, in the selection amber.
    Highlight,
    /// Not drawn, but still part of the model the frame and the shadow are fitted to.
    Hidden,
    /// Out of the picture altogether.
    Dropped,
}

/// One row of the default material table: a colour a solid states and how that stock takes light.
#[derive(Clone, Debug, Deserialize)]
pub struct Finish {
    pub rgb: [f64; 3],
    pub roughness: f64,
    pub metalness: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultRow {
    color: String,
    roughness: f64,
    metalness: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableRow {
    #[allow(dead_code)]
    name: String,
    rgb: [f64; 3],
    roughness: f64,
    metalness: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableFile {
    default: DefaultRow,
    finishes: Vec<TableRow>,
}

/// The default material table (`assets/materials.json`): the colour a solid with none is drawn
/// in, the finish it takes, and the finish of each listed stock colour.
pub struct Table {
    pub color: [f64; 3],
    pub finish: (f64, f64),
    pub finishes: Vec<Finish>,
}

pub fn table() -> &'static Table {
    static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let file: TableFile = serde_json::from_str(include_str!("../assets/materials.json")).expect("assets/materials.json parses");
        Table {
            color: parse_color(&file.default.color).expect("assets/materials.json default colour").map(srgb_to_linear),
            finish: (file.default.roughness, file.default.metalness),
            finishes: file
                .finishes
                .into_iter()
                .map(|r| Finish { rgb: r.rgb, roughness: r.roughness, metalness: r.metalness })
                .collect(),
        }
    })
}

/// The finish a role's own surfaces (amber shells, caps) take.
const DEFAULT_FINISH: (f64, f64) = (0.6, 0.1);
/// A solid this close to a row's colour is that row.
const FINISH_TOL2: f64 = 4e-4 * 4e-4;
/// A look's tints, a hue per solid body, handed out in name order.
pub const TINTS: [u32; 12] = [
    0x7fb3ff, 0xffb454, 0x6fd6a6, 0xff8fa3, 0xc79bff, 0xffe066, 0x5fd4d6, 0xff9d6f, 0x9fd356, 0xf58fd8, 0x8fa8ff,
    0xd6c48f,
];
/// The selection amber.
pub const AMBER: u32 = 0xffa733;
/// The stage's selection amber.
pub const STAGE_AMBER: u32 = 0xffb224;
/// The stage's backdrop: its colour at the top centre, halfway out, and at the edges.
pub const STAGE_BACKDROP: [u32; 3] = [0xfcfdfd, 0xeff3f5, 0xdde5ea];
pub const DARK_BACKDROP: [u32; 3] = [0x333a42, 0x252b31, 0x181d22];
/// Satin aluminium for parts without an authored colour, including most STL files.
const STAGE_STOCK: u32 = 0xa6b0b9;
const GHOST_EDGE: u32 = 0x8fa3bd;
/// A cut face is the solid's colour most of the way to a steel blue-grey, and a highlighted
/// solid cuts a darker amber.
const SECTION_TINT: u32 = 0x8fa6bd;
const SECTION_MIX: f64 = 0.7;
const SECTION_AMBER: u32 = 0xb8700f;
/// What distance fades toward.
const FOG_COLOR: u32 = 0x10319c;
const BACK_DARKEN: f32 = 0.75;
const EDGE_WIDTH: f32 = 1.4;
const STAGE_EDGE_WIDTH: f32 = 1.0;
const SELECT_EDGE_WIDTH: f32 = 1.0;
const XRAY_OPACITY: f32 = 0.14;
const SHELL_OPACITY: f32 = 0.16;
const GHOST_OPACITY: f32 = 0.34;
const SELECT_EDGE_OPACITY: f32 = 0.95;
const SELECT_SHELL_OPACITY: f32 = 0.18;
/// What a click would pick: its edges, or its face, in the selection colour.
const HOVER_EDGE_OPACITY: f32 = 0.9;
const HOVER_EDGE_WIDTH: f32 = 1.6;
const HOVER_FACE_OPACITY: f32 = 0.22;
/// A picked face, and a picked edge's width.
const PICK_FACE_OPACITY: f32 = 0.45;
const PICK_EDGE_WIDTH: f32 = 3.0;
/// A picked face seen through what stands in front of it.
const PICK_THROUGH_OPACITY: f32 = 0.3;
/// How far past the frame, in pixels, a solid's box may lie and still be drawn: its edges are
/// wider than its triangles.
const CULL_MARGIN_PX: f64 = 4.0;
/// A tinted body's edges are its tint at this fraction, in linear light.
const TINT_EDGE: f64 = 0.42;

pub fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn hex_srgb(hex: u32) -> [f64; 3] {
    [(hex >> 16) & 255, (hex >> 8) & 255, hex & 255].map(|c| c as f64 / 255.0)
}

pub fn hex_linear(hex: u32) -> [f64; 3] {
    hex_srgb(hex).map(srgb_to_linear)
}

pub fn hex_css(hex: u32) -> String {
    format!("#{hex:06x}")
}

pub struct Plan {
    /// One per body.
    pub roles: Vec<Role>,
    /// The TINTS entry a solid body is drawn in.
    pub tints: Vec<Option<u32>>,
    /// Patterns that named no body, as `--flag pattern`.
    pub unmatched: Vec<String>,
    /// Every body still in the model: what fog, shadow and depth are fitted to.
    pub whole: Aabb,
    /// What the frame is fitted to.
    pub subject: Aabb,
}

impl Plan {
    pub fn new(scene: &Scene, job: &Job) -> Plan {
        let context = match job.context.as_deref().unwrap_or("ghost") {
            "hide" => Role::Hidden,
            "solid" => Role::Solid,
            "xray" => Role::Xray,
            "shell" => Role::Shell,
            "drop" => Role::Dropped,
            _ => Role::Ghost,
        };
        let roles: Vec<Role> = scene
            .bodies
            .iter()
            .map(|b| {
                let n = b.name.as_str();
                if any_glob(&job.hide, n) {
                    Role::Hidden
                } else if any_glob(&job.highlight, n) {
                    Role::Highlight
                } else if any_glob(&job.ghost, n) {
                    Role::Ghost
                } else if any_glob(&job.shell, n) {
                    Role::Shell
                } else if any_glob(&job.xray, n) {
                    Role::Xray
                } else if job.only.is_empty() || any_glob(&job.only, n) {
                    Role::Solid
                } else {
                    context
                }
            })
            .collect();

        let mut tints = vec![None; scene.bodies.len()];
        if job.tinted() {
            let mut every: Vec<usize> = (0..scene.bodies.len()).collect();
            // Name order by code unit over every body, drawn solid or not, so a body keeps its
            // hue from one picture of the scene to the next whatever else is hidden or seen through.
            every.sort_by(|&a, &b| scene.bodies[a].name.cmp(&scene.bodies[b].name));
            for (i, b) in every.into_iter().enumerate() {
                if roles[b] == Role::Solid {
                    tints[b] = Some(TINTS[i % TINTS.len()]);
                }
            }
        }

        let mut unmatched = Vec::new();
        for (flag, patterns) in [
            ("only", &job.only),
            ("xray", &job.xray),
            ("ghost", &job.ghost),
            ("shell", &job.shell),
            ("hide", &job.hide),
            ("highlight", &job.highlight),
            ("select", &job.select),
        ] {
            for p in patterns {
                if !scene.bodies.iter().any(|b| crate::job::glob(p, &b.name)) {
                    unmatched.push(format!("--{flag} {p}"));
                }
            }
        }

        let mut whole = Aabb::EMPTY;
        let mut solid = Aabb::EMPTY;
        for (b, body) in scene.bodies.iter().enumerate() {
            let bbox = match &job.moved {
                Some(m) if m.moves(&body.name, &body.name) => moved_box(&body.bbox, m.by),
                _ => body.bbox,
            };
            if roles[b] != Role::Dropped {
                whole.union(&bbox);
            }
            if matches!(roles[b], Role::Solid | Role::Highlight) {
                solid.union(&bbox);
            }
        }
        let subject = match job.framing() {
            Framing::Look if !solid.is_empty() => solid,
            _ => whole,
        };
        Plan {
            roles,
            tints,
            unmatched,
            whole,
            subject,
        }
    }

    pub fn count(&self, role: Role) -> usize {
        self.roles.iter().filter(|&&r| r == role).count()
    }
}

/// Names in a reader's order (ICU's root collation, roughly): spaces and punctuation first, then
/// digits, then letters without regard to case, and case only to break a tie, lower first.
pub fn collate(a: &str, b: &str) -> std::cmp::Ordering {
    const PUNCTUATION: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let key = |s: &str| -> Vec<(u8, u32)> {
        s.chars()
            .map(|c| {
                if let Some(i) = PUNCTUATION.find(c) {
                    (0, i as u32)
                } else if c.is_ascii_digit() {
                    (1, c as u32)
                } else if c.is_alphabetic() {
                    (2, c.to_lowercase().next().unwrap_or(c) as u32)
                } else {
                    (0, 0x100 + c as u32)
                }
            })
            .collect()
    };
    key(a).cmp(&key(b)).then_with(|| {
        let flip = |s: &str| {
            s.chars()
                .map(|c| if c.is_ascii_uppercase() { c.to_ascii_lowercase() } else { c.to_ascii_uppercase() })
                .collect::<String>()
        };
        flip(a).cmp(&flip(b))
    })
}

pub fn finish_for(table: &Table, color: Option<[f64; 3]>) -> (f64, f64) {
    let Some(c) = color else { return table.finish };
    let mut best = table.finish;
    let mut best_d = FINISH_TOL2;
    for f in &table.finishes {
        let d: f64 = (0..3).map(|i| (f.rgb[i] - c[i]).powi(2)).sum();
        if d <= best_d {
            best_d = d;
            best = (f.roughness, f.metalness);
        }
    }
    best
}

/// One frame's materials, each distinct one once, in the order they were first asked for, which
/// is the first key of the opaque sort.
#[derive(Default)]
struct Materials {
    list: Vec<Material>,
    index: HashMap<[u32; 16], u32>,
}

impl Materials {
    fn slot(&mut self, m: Material) -> u32 {
        let key: [u32; 16] = bytemuck::cast(m);
        *self.index.entry(key).or_insert_with(|| {
            self.list.push(m);
            self.list.len() as u32 - 1
        })
    }
}

fn surface(color: [f64; 3], opacity: f32, (roughness, metalness): (f64, f64), darken: f32, flags: u32) -> Material {
    Material {
        color: [color[0] as f32, color[1] as f32, color[2] as f32, opacity],
        params: [roughness as f32, metalness as f32, 0.0, darken],
        coat: [0.0; 4],
        flags: [flags, 0, 0, 0],
    }
}

fn line(color: [f64; 3], opacity: f32, width: f32, flags: u32) -> Material {
    Material {
        color: [color[0] as f32, color[1] as f32, color[2] as f32, opacity],
        params: [0.0, 0.0, width, 1.0],
        coat: [0.0; 4],
        flags: [flags, 0, 0, 0],
    }
}

pub struct Built {
    pub materials: Vec<Material>,
    pub textures: Vec<PathBuf>,
    pub draws: Vec<(Pass, Draw)>,
    pub view: ViewUniform,
    pub shadow: Option<Arc<ShadowMap>>,
    /// Keep where dot(xyz, p) + w >= 0.
    pub clips: Vec<[f64; 4]>,
    /// The clear colour, as stored: sRGB-encoded.
    pub clear: [f64; 3],
}

/// The named looks a picture is drawn in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preset {
    /// The selection colour.
    pub amber: u32,
    /// What distance fades toward.
    pub fog: u32,
    /// A gradient behind the model (centre top, halfway, edges), else the job's flat background.
    pub backdrop: Option<[u32; 3]>,
    /// Feature edges on every solid body, a shade off its own colour.
    pub edges: bool,
    /// How dark the contact shadow is drawn, from 0 to 1.
    pub shadow: f64,
}

impl Preset {
    /// The command line's look (`LOOK.md`).
    pub const PICTURE: Preset = Preset { amber: AMBER, fog: FOG_COLOR, backdrop: None, edges: false, shadow: 1.0 };
    /// The app's stage in light and dark appearances. The parts keep the same light in both.
    pub const STAGE: Preset = Preset { amber: STAGE_AMBER, fog: STAGE_BACKDROP[1], backdrop: Some(STAGE_BACKDROP), edges: true, shadow: 0.33 };
    pub const DARK: Preset = Preset { fog: DARK_BACKDROP[1], backdrop: Some(DARK_BACKDROP), shadow: 0.6, ..Self::STAGE };

    pub fn of(job: &Job) -> Preset {
        Self::for_appearance(job, false)
    }

    pub(crate) fn for_appearance(job: &Job, dark: bool) -> Preset {
        if !job.stage { return Self::PICTURE; }
        Preset { edges: !job.no_edges, ..if dark { Self::DARK } else { Self::STAGE } }
    }
}

/// What a stage marks over the model beyond the job's own roles: what a click would pick, and
/// faces and edges that were picked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks {
    /// A solid whose edges are outlined.
    pub hover_mesh: Option<usize>,
    /// Faces as triangle runs `(mesh, first, count)`, and whether each is hovered or picked.
    pub faces: Vec<(usize, u32, u32, bool)>,
    /// Paths of the frame (picked edges), and whether each is hovered or picked.
    pub paths: Vec<(usize, bool)>,
}

/// The planes a job cuts by: each clip band's two faces, and the section's.
pub fn clip_planes(job: &Job) -> Result<Vec<[f64; 4]>> {
    let mut planes = Vec::new();
    for c in &job.clip {
        let a = match c.axis.as_str() {
            "x" => 0,
            "y" => 1,
            _ => 2,
        };
        let mut n = [0.0; 3];
        n[a] = 1.0;
        planes.push([n[0], n[1], n[2], -c.lo]);
        planes.push([-n[0], -n[1], -n[2], c.hi]);
    }
    if let Some(s) = &job.section {
        // Keep the side the normal points away from.
        let n = s.normal;
        let d = n[0] * s.at[0] + n[1] * s.at[1] + n[2] * s.at[2];
        planes.push([-n[0], -n[1], -n[2], d]);
    }
    ensure!(planes.len() <= MAX_CLIPS, "at most {} cutting planes", MAX_CLIPS);
    Ok(planes)
}

pub fn kept(planes: &[[f64; 4]], p: DVec3) -> bool {
    planes.iter().all(|c| c[0] * p.x + c[1] * p.y + c[2] * p.z + c[3] >= 0.0)
}

/// Every draw of the frame, in order: the opaque list by material and then front to
/// back, then the transparent list back to front with the contact shadow first, then the
/// selection overlay, its edges before its shells.
pub fn build(
    scene: &Scene,
    job: &Job,
    plan: &Plan,
    camera: &Camera,
    lit: &[bool],
) -> Result<Built> {
    build_marked(scene, job, plan, camera, lit, &Marks::default())
}

/// Whether any of `bbox` can land within the frame, or within `margin_px` of it.
pub fn in_frame(camera: &Camera, bbox: &Aabb, margin_px: f64) -> bool {
    if bbox.is_empty() {
        return false;
    }
    let m = camera.view_proj();
    let (mx, my) = (1.0 + 2.0 * margin_px / camera.width as f64, 1.0 + 2.0 * margin_px / camera.height as f64);
    let corners: Vec<glam::DVec4> = (0..8)
        .map(|i| {
            let p = [0, 1, 2].map(|a| if i >> a & 1 == 1 { bbox.max[a] } else { bbox.min[a] });
            m * glam::DVec4::new(p[0], p[1], p[2], 1.0)
        })
        .collect();
    let outside = |test: &dyn Fn(&glam::DVec4) -> bool| corners.iter().all(test);
    !(outside(&|c| c.x < -mx * c.w)
        || outside(&|c| c.x > mx * c.w)
        || outside(&|c| c.y < -my * c.w)
        || outside(&|c| c.y > my * c.w)
        || outside(&|c| c.z < 0.0)
        || outside(&|c| c.z > c.w))
}

/// `build`, with a stage's marks drawn over the selection.
pub fn build_marked(scene: &Scene, job: &Job, plan: &Plan, camera: &Camera, lit: &[bool], marks: &Marks) -> Result<Built> {
    build_with(scene, job, plan, camera, lit, marks, Preset::of(job))
}

pub(crate) fn build_with(scene: &Scene, job: &Job, plan: &Plan, camera: &Camera, lit: &[bool], marks: &Marks, preset: Preset) -> Result<Built> {
    let clips = clip_planes(job)?;
    let section = job.section.is_some();
    let mut materials = Materials::default();
    let mut opaque: Vec<(i32, u8, u32, f64, usize, Draw)> = Vec::new();
    let mut blend: Vec<(i32, f64, u8, usize, Draw, Pass)> = Vec::new();
    let mut textures: Vec<PathBuf> = Vec::new();
    let mut overlay: Vec<(u8, f64, usize, Draw)> = Vec::new();
    let table = table();
    let default_color = if job.stage { hex_linear(STAGE_STOCK) } else { table.color };
    let amber = hex_linear(preset.amber);
    let width = if job.stage { STAGE_EDGE_WIDTH } else { EDGE_WIDTH };
    let moved: Vec<bool> =
        scene.meshes.iter().map(|m| job.moved.as_ref().is_some_and(|v| v.moves(&m.name, &scene.bodies[m.body].name))).collect();
    let shown: Vec<bool> = scene
        .meshes
        .iter()
        .enumerate()
        .map(|(mi, m)| match &job.moved {
            Some(v) if moved[mi] => in_frame(camera, &moved_box(&m.bbox, v.by), CULL_MARGIN_PX),
            _ => in_frame(camera, &m.bbox, CULL_MARGIN_PX),
        })
        .collect();

    for (mi, mesh) in scene.meshes.iter().enumerate() {
        let body = mesh.body;
        let role = plan.roles[body];
        if matches!(role, Role::Hidden | Role::Dropped) || !shown[mi] {
            continue;
        }
        let z = camera.to_screen(DVec3::from(mesh.bbox.center())).2;
        let (base, finish) = (mesh.color.unwrap_or(default_color), finish_for(table, mesh.color));
        let edges = |materials: &mut Materials, color: [f64; 3]| Draw::Lines {
            mesh: mi,
            slot: materials.slot(line(color, 1.0, width, flag::NO_FOG)),
        };
        let cut = if section { flag::FRONT_ONLY } else { 0 };
        let custom = job.materials.iter().rev().find(|m|
            any_glob(&m.names, &mesh.name) || any_glob(&m.names, &scene.bodies[body].name));
        if role == Role::Solid && let Some(spec) = custom {
            ensure!(!spec.vertex_colors || mesh.has_colors, "{} has no vertex colours", mesh.name);
            ensure!(spec.texture.is_none() || mesh.has_uv, "{} has no texture UVs", mesh.name);
            let color = match &spec.color {
                Some(c) => parse_color(c)?.map(srgb_to_linear),
                None => base,
            };
            let mut flags = cut | match spec.wipe {
                Some(crate::job::Wipe::Before) => flag::WIPE_BEFORE,
                Some(crate::job::Wipe::After) => flag::WIPE_AFTER,
                None => 0,
            };
            let wipe = flags & (flag::WIPE_BEFORE | flag::WIPE_AFTER);
            if spec.unlit { flags |= flag::UNLIT; }
            if !spec.tone_mapped { flags |= flag::NO_TONE_MAP; }
            if spec.vertex_colors { flags |= flag::VERTEX_COLOR; }
            let mut material = surface(color, spec.opacity,
                (spec.roughness.unwrap_or(finish.0), spec.metalness.unwrap_or(finish.1)), 1.0, flags);
            material.coat = [spec.clearcoat, spec.clearcoat_roughness, 0.0, 0.0];
            if let Some(path) = &spec.texture {
                let texture = match textures.iter().position(|p| p == path) {
                    Some(i) => i,
                    None => { textures.push(path.clone()); textures.len()-1 }
                };
                material.flags[0] |= flag::TEXTURE;
                material.flags[1] = texture as u32 + 1;
            }
            let depth = spec.depth_write.unwrap_or(spec.opacity >= 1.0);
            let transparent = spec.opacity < 1.0 || !depth;
            let sides: &[Side] = match (spec.side, transparent) {
                (Side::Double, true) => &[Side::Back, Side::Front],
                (Side::Double, false) => &[Side::Double],
                (Side::Front, _) => &[Side::Front],
                (Side::Back, _) => &[Side::Back],
            };
            for (pass, side) in sides.iter().enumerate() {
                let mut m = material;
                m.flags[0] |= match side { Side::Front => flag::FRONT_ONLY,
                                          Side::Back => flag::BACK_ONLY, Side::Double => 0 };
                let slot = materials.slot(m);
                let draw = Draw::Surface { mesh: mi, slot };
                if transparent {
                    let layer = if depth { Pass::BlendDepth } else { Pass::Blend };
                    blend.push((spec.order, z, pass as u8, mi, draw, layer));
                } else {
                    opaque.push((spec.order, 0, slot, z, mi, draw));
                }
            }
            if section {
                let cap = match &spec.cap {
                    Some(c) => parse_color(c)?.map(srgb_to_linear),
                    None => lerp(color, hex_linear(SECTION_TINT), SECTION_MIX),
                };
                let slot = materials.slot(surface(cap, 1.0, DEFAULT_FINISH, 1.0, flag::UNLIT | flag::BACK_ONLY | wipe));
                opaque.push((spec.order, 1, slot, z, mi, Draw::Cap { mesh: mi, slot }));
            }
            if (job.edges || job.framing() == Framing::Look || preset.edges) && spec.edges != Some(false) {
                let color = if preset.edges { edge_shade(color) } else { color };
                let slot = materials.slot(line(color, 1.0, width, flag::NO_FOG | wipe));
                opaque.push((spec.order, 2, slot, z, mi, Draw::Lines { mesh: mi, slot }));
            }
            if lit[body] {
                let slot = materials.slot(line(amber, SELECT_EDGE_OPACITY, SELECT_EDGE_WIDTH, 0));
                overlay.push((0, z, mi, Draw::Lines { mesh: mi, slot }));
                let slot = materials.slot(surface(amber, SELECT_SHELL_OPACITY, DEFAULT_FINISH, 1.0, flag::UNLIT));
                overlay.push((1, z, mi, Draw::Surface { mesh: mi, slot }));
            }
            continue;
        }
        match role {
            Role::Solid | Role::Highlight => {
                let (material, cap) = if role == Role::Highlight {
                    (surface(amber, 1.0, (0.5, 0.05), 1.0, cut), hex_linear(SECTION_AMBER))
                } else if let Some(t) = plan.tints[body] {
                    (surface(hex_linear(t), 1.0, DEFAULT_FINISH, BACK_DARKEN, cut), lerp(hex_linear(t), hex_linear(SECTION_TINT), SECTION_MIX))
                } else if mesh.has_colors {
                    // Colours that vary over the solid: each vertex's, under the solid's own.
                    let own = mesh.color.unwrap_or([1.0; 3]);
                    (surface(own, 1.0, finish, BACK_DARKEN, cut | flag::VERTEX_COLOR), lerp(base, hex_linear(SECTION_TINT), SECTION_MIX))
                } else {
                    (surface(base, 1.0, finish, BACK_DARKEN, cut), lerp(base, hex_linear(SECTION_TINT), SECTION_MIX))
                };
                let slot = materials.slot(material);
                opaque.push((0, 0, slot, z, mi, Draw::Surface { mesh: mi, slot }));
                if section {
                    let slot = materials.slot(surface(cap, 1.0, DEFAULT_FINISH, 1.0, flag::UNLIT | flag::BACK_ONLY));
                    opaque.push((0, 1, slot, z, mi, Draw::Cap { mesh: mi, slot }));
                }
                // A look draws its solid set with the feature edges x-ray gives it.
                let edged = job.edges
                    || preset.edges
                    || (role == Role::Solid && job.framing() == Framing::Look)
                    || (role == Role::Highlight && any_glob(&job.xray, &scene.bodies[body].name));
                if edged {
                    let color = match plan.tints[body] {
                        Some(t) if role == Role::Solid => hex_linear(t).map(|c| c * TINT_EDGE),
                        _ if preset.edges && role == Role::Solid => edge_shade(base),
                        _ if preset.edges => edge_shade(amber),
                        _ => base,
                    };
                    let draw = edges(&mut materials, color);
                    let Draw::Lines { slot, .. } = draw else { unreachable!() };
                    opaque.push((0, 2, slot, z, mi, draw));
                }
            }
            Role::Xray => {
                let slot = materials.slot(surface(base, XRAY_OPACITY, finish, BACK_DARKEN, 0));
                blend.push((0, z, 0, mi, Draw::Surface { mesh: mi, slot }, Pass::Blend));
                let draw = edges(&mut materials, base);
                let Draw::Lines { slot, .. } = draw else { unreachable!() };
                opaque.push((0, 2, slot, z, mi, draw));
            }
            Role::Shell => {
                let slot = materials.slot(surface(base, SHELL_OPACITY, finish, BACK_DARKEN, 0));
                blend.push((0, z, 0, mi, Draw::Surface { mesh: mi, slot }, Pass::Blend));
            }
            Role::Ghost => {
                let slot = materials.slot(line(hex_linear(GHOST_EDGE), GHOST_OPACITY, EDGE_WIDTH, flag::NO_FOG));
                blend.push((0, z, 1, mi, Draw::Lines { mesh: mi, slot }, Pass::Blend));
            }
            Role::Hidden | Role::Dropped => unreachable!(),
        }
        if lit[body] {
            let slot = materials.slot(line(amber, SELECT_EDGE_OPACITY, SELECT_EDGE_WIDTH, 0));
            overlay.push((0, z, mi, Draw::Lines { mesh: mi, slot }));
            let slot = materials.slot(surface(amber, SELECT_SHELL_OPACITY, DEFAULT_FINISH, 1.0, flag::UNLIT));
            overlay.push((1, z, mi, Draw::Surface { mesh: mi, slot }));
        }
    }

    opaque.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)).then(a.3.total_cmp(&b.3)).then(a.4.cmp(&b.4)));
    blend.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
    overlay.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)));

    let size = plan.whole.size();
    let shadow = (job.ground() && !plan.whole.is_empty() && size[0] > 0.0 && size[1] > 0.0)
        .then(|| shadow::falloff(size[1] / size[0]));
    let mut draws: Vec<(Pass, Draw)> = Vec::new();
    if preset.backdrop.is_some() && !job.transparent && job.bg.is_none() {
        draws.push((Pass::Opaque, Draw::Backdrop));
    }
    draws.extend(opaque.into_iter().map(|d| (Pass::Opaque, d.5)));
    if shadow.is_some() {
        draws.push((Pass::Blend, Draw::Shadow));
    }
    draws.extend(blend.into_iter().map(|d| (d.5, d.4)));
    // What a click would pick, and what was picked, over the model and under the selection.
    if let Some(mi) = marks.hover_mesh.filter(|&m| m < scene.meshes.len() && shown[m]) {
        let slot = materials.slot(line(amber, HOVER_EDGE_OPACITY, HOVER_EDGE_WIDTH, 0));
        draws.push((Pass::Blend, Draw::Lines { mesh: mi, slot }));
    }
    for &(mesh, first, count, hover) in &marks.faces {
        let opacity = if hover { HOVER_FACE_OPACITY } else { PICK_FACE_OPACITY };
        let slot = materials.slot(surface(amber, opacity, DEFAULT_FINISH, 1.0, flag::UNLIT | flag::NO_FOG));
        draws.push((Pass::Blend, Draw::Triangles { mesh, slot, first, count }));
        if !hover {
            // A picked face shows through what stands in front of it, as a selection does.
            let slot = materials.slot(surface(amber, PICK_THROUGH_OPACITY, DEFAULT_FINISH, 1.0, flag::UNLIT | flag::NO_FOG));
            draws.push((Pass::Overlay, Draw::Triangles { mesh, slot, first, count }));
        }
    }
    for &(path, hover) in &marks.paths {
        let width = if hover { HOVER_EDGE_WIDTH * 1.5 } else { PICK_EDGE_WIDTH };
        let slot = materials.slot(line(amber, 1.0, width, flag::NO_FOG));
        draws.push((Pass::Overlay, Draw::Path { path, slot }));
    }
    draws.extend(overlay.into_iter().map(|d| (Pass::Overlay, d.3)));
    if moved.contains(&true) {
        for (_, draw) in &mut draws {
            if let Draw::Surface { mesh, slot } | Draw::Cap { mesh, slot } | Draw::Triangles { mesh, slot, .. } | Draw::Lines { mesh, slot } = draw
                && moved[*mesh]
            {
                let mut m = materials.list[*slot as usize];
                m.flags[0] |= flag::MOVED;
                *slot = materials.slot(m);
            }
        }
    }

    let view = view_uniform(camera, job, plan, &clips, &preset);
    let clear = match preset.backdrop {
        Some(b) if job.bg.is_none() => hex_srgb(b[2]),
        _ => parse_color(job.bg())?,
    };
    Ok(Built {
        materials: materials.list,
        textures,
        draws,
        view,
        shadow,
        clips,
        clear,
    })
}

/// Below this linear luminance a surface is too dark for darker edges to show. Its edges are
/// drawn lighter by this share of the way to white.
const DARK_SURFACE: f64 = 0.05;
const DARK_EDGE_LIFT: f64 = 0.16;

/// A stage edge: a shade darker than its surface, or lighter where the surface is dark.
fn edge_shade(c: [f64; 3]) -> [f64; 3] {
    let luminance = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if luminance < DARK_SURFACE { lerp(c, [1.0; 3], DARK_EDGE_LIFT) } else { c.map(|v| v * 0.48) }
}

fn lerp(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn view_uniform(camera: &Camera, job: &Job, plan: &Plan, clips: &[[f64; 4]], preset: &Preset) -> ViewUniform {
    let f = |v: DVec3, w: f32| [v.x as f32, v.y as f32, v.z as f32, w];
    let mut clip = [[0f32; 4]; MAX_CLIPS];
    for (i, c) in clips.iter().enumerate() {
        clip[i] = c.map(|v| v as f32);
    }
    let fog = if job.fog() {
        [camera.fog.0 as f32, camera.fog.1 as f32, 1.0, if job.stage { 0.27 } else { 1.0 }]
    } else {
        [0.0; 4]
    };
    let fog_color = hex_srgb(preset.fog);
    let backdrop = preset.backdrop.unwrap_or([0; 3]).map(|c| {
        let c = hex_srgb(c);
        [c[0] as f32, c[1] as f32, c[2] as f32, 1.0]
    });
    let whole = &plan.whole;
    let size = whole.size();
    let center = whole.center();
    let light = if job.stage && !whole.is_empty() && whole.radius() > 0.0 {
        f(DVec3::from(center), (0.44 / whole.radius()) as f32)
    } else {
        [0.0; 4]
    };
    let over = shadow::QUAD_OVER_FOOTPRINT;
    ViewUniform {
        view_proj: camera.view_proj().as_mat4().to_cols_array_2d(),
        view: camera.view().as_mat4().to_cols_array_2d(),
        proj: camera.proj().as_mat4().to_cols_array_2d(),
        eye: f(camera.eye, if camera.ortho { 0.0 } else { 1.0 }),
        back: f(camera.back(), 0.0),
        screen: [camera.width as f32, camera.height as f32, camera.near as f32, camera.far as f32],
        fog,
        fog_color: [fog_color[0] as f32, fog_color[1] as f32, fog_color[2] as f32, 1.0],
        shadow_center: [
            center[0] as f32,
            center[1] as f32,
            (whole.min[2] - size[2].max(1.0) * 0.001) as f32,
            0.0,
        ],
        shadow_half: [(size[0] * over / 2.0) as f32, (size[1] * over / 2.0) as f32, preset.shadow as f32, 0.0],
        light,
        backdrop,
        clip,
        // clip_planes puts the bands first; the shadow is cut by those and not by a section.
        counts: [clips.len() as u32, job.wipe.is_none() as u32, 0, 2 * job.clip.len() as u32],
        moved: job.moved.as_ref().map_or([0.0; 4], |m| [m.by[0] as f32, m.by[1] as f32, m.by[2] as f32, 0.0]),
        backdrop_frame: [0.0, 0.0, camera.width as f32, camera.height as f32],
        wipe: [job.wipe.map_or(0.0, |w| (w.clamp(0.0, 1.0) * camera.width as f64) as f32), 0.0, 0.0, 0.0],
    }
}

/// `b` moved by `by`.
fn moved_box(b: &Aabb, by: [f64; 3]) -> Aabb {
    if b.is_empty() {
        return *b;
    }
    Aabb { min: std::array::from_fn(|a| b.min[a] + by[a]), max: std::array::from_fn(|a| b.max[a] + by[a]) }
}

/// The view a pick pass draws through: `camera`'s, cropped to the one pixel at `(x, y)`.
pub fn pixel_view(camera: &Camera, job: &Job, plan: &Plan, x: f64, y: f64) -> Result<ViewUniform> {
    let clips = clip_planes(job)?;
    let mut view = view_uniform(camera, job, plan, &clips, &Preset::of(job));
    let (w, h) = (camera.width as f64, camera.height as f64);
    // The pixel's centre to NDC, then that point to the centre of a one-pixel frame.
    let (cx, cy) = (x / w * 2.0 - 1.0, 1.0 - y / h * 2.0);
    let crop = glam::DMat4::from_cols(
        glam::DVec4::new(w, 0.0, 0.0, 0.0),
        glam::DVec4::new(0.0, h, 0.0, 0.0),
        glam::DVec4::new(0.0, 0.0, 1.0, 0.0),
        glam::DVec4::new(-cx * w, -cy * h, 0.0, 1.0),
    );
    view.view_proj = (crop * camera.view_proj()).as_mat4().to_cols_array_2d();
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_as_locale_compare_does() {
        let mut v = vec!["tee_b", "Tee-a", "tee-a", "tee10", "tee2", "tee-b"];
        v.sort_by(|a, b| collate(a, b));
        assert_eq!(v, ["tee_b", "tee-a", "Tee-a", "tee-b", "tee10", "tee2"]);
    }

    #[test]
    fn colours_decode_to_linear() {
        let c = hex_linear(0xffffff);
        assert!(c.iter().all(|v| (v - 1.0).abs() < 1e-12));
        assert!((hex_linear(0x808080)[0] - 0.2158605).abs() < 1e-6);
    }
}
