//! One picture: what to draw, from where, and how. A `--jobs` file is a JSON array of these. Its
//! keys are the flags' names (`no-ground`, `highlight`, ...), each value either what the flag
//! takes as text (`"z:0,40"`) or its JSON form (`{"axis": "z", "lo": 0, "hi": 40}`), and every
//! key a job leaves out takes the default below.

use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use std::path::PathBuf;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Front,
    Back,
    Double,
}

/// A presentation material for solid bodies or individual solids. The last matching row wins;
/// fields left out keep the solid's own colour and the default material table's finish.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Surface {
    /// Body globs or solid names.
    pub names: Vec<String>,
    pub color: Option<String>,
    pub opacity: f32,
    pub roughness: Option<f64>,
    pub metalness: Option<f64>,
    pub unlit: bool,
    pub tone_mapped: bool,
    pub side: Side,
    pub depth_write: Option<bool>,
    pub order: i32,
    /// The solid's own per-vertex linear RGB.
    pub vertex_colors: bool,
    /// A PNG in sRGB, addressed by the solid's UVs.
    pub texture: Option<PathBuf>,
    pub clearcoat: f32,
    pub clearcoat_roughness: f32,
    /// What a section's cut of these solids is filled with; by default their colour most of the
    /// way to a steel blue-grey.
    pub cap: Option<String>,
    /// The side of the job's `wipe` divider these solids are drawn on.
    pub wipe: Option<Wipe>,
    /// `false`: no feature edges on these solids, even where the job draws them.
    pub edges: Option<bool>,
}

/// A side of a wipe's divider: the earlier version left of it, the current right.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Wipe {
    Before,
    After,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            names: Vec::new(),
            color: None,
            opacity: 1.0,
            roughness: None,
            metalness: None,
            unlit: false,
            tone_mapped: true,
            side: Side::Double,
            depth_write: None,
            order: 0,
            vertex_colors: false,
            texture: None,
            clearcoat: 0.0,
            clearcoat_roughness: 0.0,
            cap: None,
            wipe: None,
            edges: None,
        }
    }
}

/// Solids drawn moved from where the file puts them: a fit's part drawn apart. Their boxes move
/// with them for framing and the contact shadow; a pick still finds them where the file puts them.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Moved {
    /// Body globs or solid names.
    pub names: Vec<String>,
    /// The translation, mm.
    pub by: [f64; 3],
}

impl Moved {
    /// Whether a solid or its body is moved.
    pub fn moves(&self, solid: &str, body: &str) -> bool {
        any_glob(&self.names, solid) || any_glob(&self.names, body)
    }
}

/// How the subject is framed when the job gives no camera distance of its own.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Framing {
    /// Off the whole model's box: half its largest side is the radius, `zoom` radii away, and
    /// an orthographic frame of `radius × margin` (1.1).
    #[default]
    Posed,
    /// Off the solid set's box, at least 1 mm: `zoom` 2.5, an orthographic frame of
    /// `radius × margin` (1.15) seen from eight radii out. `look` frames this way.
    Look,
}

/// Values a flag takes as text and a job may give either as that text or as JSON.
macro_rules! text_or_json {
    ($t:ident, $repr:ty) => {
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(untagged)]
                enum Either {
                    Text(String),
                    Json($repr),
                }
                match Either::deserialize(d)? {
                    Either::Text(s) => s.parse().map_err(serde::de::Error::custom),
                    Either::Json(v) => Ok(v.into()),
                }
            }
        }
    };
}

fn numbers(s: &str, what: &str) -> Result<Vec<f64>> {
    s.split(',')
        .map(|t| t.trim().parse::<f64>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| anyhow!("bad {what} {s:?}: want comma-separated numbers"))
}

pub fn triple(s: &str, what: &str) -> Result<[f64; 3]> {
    numbers(s, what)?.try_into().map_err(|_| anyhow!("bad {what} {s:?}: want x,y,z"))
}

/// A point or direction, `x,y,z` as text or `[x, y, z]`.
#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(transparent)]
pub struct Vec3(pub [f64; 3]);

impl FromStr for Vec3 {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Vec3> {
        Ok(Vec3(triple(s, "point")?))
    }
}

impl From<[f64; 3]> for Vec3 {
    fn from(v: [f64; 3]) -> Vec3 {
        Vec3(v)
    }
}
text_or_json!(Vec3, [f64; 3]);

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Clip {
    /// `x`, `y` or `z`.
    pub axis: String,
    pub lo: f64,
    pub hi: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipJson {
    axis: String,
    lo: f64,
    hi: f64,
}

impl From<ClipJson> for Clip {
    fn from(c: ClipJson) -> Clip {
        Clip { axis: c.axis.to_ascii_lowercase(), lo: c.lo, hi: c.hi }
    }
}

impl FromStr for Clip {
    type Err = anyhow::Error;
    /// `a:lo,hi`
    fn from_str(s: &str) -> Result<Clip> {
        let bad = || anyhow!("bad clip {s:?}: want a:lo,hi");
        let (axis, band) = s.split_once([':', '=']).ok_or_else(bad)?;
        let [lo, hi]: [f64; 2] = numbers(band, "clip")?.try_into().map_err(|_| bad())?;
        Ok(Clip { axis: axis.trim().to_ascii_lowercase(), lo, hi })
    }
}
text_or_json!(Clip, ClipJson);

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Section {
    /// A point on the cutting plane, in mm.
    pub at: [f64; 3],
    /// The side this points to is cut away.
    pub normal: [f64; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SectionJson {
    at: [f64; 3],
    normal: [f64; 3],
}

impl From<SectionJson> for Section {
    fn from(s: SectionJson) -> Section {
        Section { at: s.at, normal: s.normal }
    }
}

impl FromStr for Section {
    type Err = anyhow::Error;
    /// `x,y,z:nx,ny,nz`
    fn from_str(s: &str) -> Result<Section> {
        let (at, normal) = s.split_once(':').ok_or_else(|| anyhow!("bad section {s:?}: want x,y,z:nx,ny,nz"))?;
        Ok(Section { at: triple(at, "section point")?, normal: triple(normal, "section normal")? })
    }
}
text_or_json!(Section, SectionJson);

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Ray {
    pub from: [f64; 3],
    pub dir: [f64; 3],
    pub limit: f64,
}

pub const DEFAULT_RAY_LIMIT: f64 = 400.0;

fn default_ray_limit() -> f64 {
    DEFAULT_RAY_LIMIT
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RayJson {
    from: [f64; 3],
    dir: [f64; 3],
    #[serde(default = "default_ray_limit")]
    limit: f64,
}

impl From<RayJson> for Ray {
    fn from(r: RayJson) -> Ray {
        Ray { from: r.from, dir: r.dir, limit: r.limit }
    }
}

impl FromStr for Ray {
    type Err = anyhow::Error;
    /// `x,y,z:dx,dy,dz[,limit]`
    fn from_str(s: &str) -> Result<Ray> {
        let bad = || anyhow!("bad ray {s:?}: want x,y,z:dx,dy,dz[,limit]");
        let (from, rest) = s.split_once(':').ok_or_else(bad)?;
        let rest = numbers(rest, "ray")?;
        ensure!(rest.len() == 3 || rest.len() == 4, bad());
        Ok(Ray {
            from: triple(from, "ray origin")?,
            dir: [rest[0], rest[1], rest[2]],
            limit: rest.get(3).copied().unwrap_or(DEFAULT_RAY_LIMIT),
        })
    }
}
text_or_json!(Ray, RayJson);

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Sphere {
    pub center: [f64; 3],
    pub radius: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SphereJson {
    center: [f64; 3],
    radius: f64,
}

impl From<SphereJson> for Sphere {
    fn from(s: SphereJson) -> Sphere {
        Sphere { center: s.center, radius: s.radius }
    }
}

impl FromStr for Sphere {
    type Err = anyhow::Error;
    /// `x,y,z:r`
    fn from_str(s: &str) -> Result<Sphere> {
        let (c, r) = s.split_once(':').ok_or_else(|| anyhow!("bad depth {s:?}: want x,y,z:radius"))?;
        Ok(Sphere {
            center: triple(c, "depth centre")?,
            radius: r.trim().parse().map_err(|_| anyhow!("bad depth radius {r:?}"))?,
        })
    }
}
text_or_json!(Sphere, SphereJson);

/// A pixel, `x,y` or `[x, y]`.
#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(transparent)]
pub struct Pixel(pub [f64; 2]);

impl FromStr for Pixel {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Pixel> {
        Ok(Pixel(numbers(s, "pick")?.try_into().map_err(|_| anyhow!("bad pick {s:?}: want x,y"))?))
    }
}

impl From<[f64; 2]> for Pixel {
    fn from(v: [f64; 2]) -> Pixel {
        Pixel(v)
    }
}
text_or_json!(Pixel, [f64; 2]);

/// Two body names, `A,B` or `["A", "B"]`.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(transparent)]
pub struct Pair(pub [String; 2]);

impl FromStr for Pair {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Pair> {
        match s.split(',').map(str::trim).collect::<Vec<_>>()[..] {
            [a, b] if !a.is_empty() && !b.is_empty() => Ok(Pair([a.to_owned(), b.to_owned()])),
            _ => bail!("bad pair {s:?}: want A,B"),
        }
    }
}

impl From<[String; 2]> for Pair {
    fn from(v: [String; 2]) -> Pair {
        Pair(v)
    }
}
text_or_json!(Pair, [String; 2]);

/// A list of names: `"a,b*"` or `["a", "b*"]`.
fn names<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Text(String),
        List(Vec<String>),
    }
    Ok(match Either::deserialize(d)? {
        Either::Text(s) => split_names(&s),
        Either::List(v) => v.iter().flat_map(|s| split_names(s)).collect(),
    })
}

pub fn split_names(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).collect()
}

/// One value or a list of them.
fn some<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either<T> {
        List(Vec<T>),
        One(T),
    }
    Ok(match Either::deserialize(d)? {
        Either::List(v) => v,
        Either::One(v) => vec![v],
    })
}

pub const DEFAULT_SIZE: &str = "1600x1200";
pub const LOOK_SIZE: &str = "1400x1100";
pub const DEFAULT_BG: &str = "#1a1a2e";
pub const DEFAULT_WITHIN: f64 = 25.0;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Job {
    /// Where the PNG goes.
    pub out: Option<PathBuf>,
    /// The legend's first line. Default: the scene's source name, else its digest.
    pub title: Option<String>,

    /// A named camera: right, left, front, back, top, bottom or iso (+Z up, -Y front).
    pub view: Option<String>,
    /// Several views, each written beside `out` as `<out>.<view>.png`.
    #[serde(deserialize_with = "names")]
    pub views: Vec<String>,
    /// `a:from,to,step[,elev]`: a sweep about x, y or z, a frame per step as `<out>.<a><deg>.png`.
    #[serde(deserialize_with = "some")]
    pub orbit: Vec<String>,
    /// Camera direction from the target; unnormalised is fine. Default 1,-1,1, or the view's.
    pub cam: Option<Vec3>,
    /// Camera up. Default 0,0,1, or the view's.
    pub up: Option<Vec3>,
    /// Look-at point. Default: the centre of the framed box.
    pub target: Option<Vec3>,
    /// Distance in radii of the framed box.
    pub zoom: Option<f64>,
    /// Orthographic half-height in mm. Implies `ortho`.
    pub span: Option<f64>,
    /// Camera distance from the target in mm, overriding `zoom`.
    pub distance: Option<f64>,
    pub ortho: bool,
    /// `posed` or `look`. Default `posed`, or `look` with `look`.
    pub frame: Option<Framing>,
    /// The orthographic frame's margin over the framed radius.
    pub margin: Option<f64>,
    /// The sphere the depth planes are fitted to, for pictures that must share them. Default:
    /// the model's.
    pub depth: Option<Sphere>,

    /// `WxH` in pixels. Default 1600x1200, or 1400x1100 with `look`.
    pub size: Option<String>,
    pub bg: Option<String>,
    /// A real alpha channel instead of the background.
    pub transparent: bool,
    /// Trim to the background and fit the long side inside 1600 px.
    pub trim: bool,
    /// No contact shadow under the model.
    pub no_ground: bool,
    /// No distance fade.
    pub no_fog: bool,

    /// Explicit opaque surfaces, which are also the default.
    pub solid: bool,
    /// Bodies drawn opaque; the rest take `context`. Empty: every body.
    #[serde(deserialize_with = "names")]
    pub only: Vec<String>,
    /// X-ray: faint faces and feature edges. `*` is the whole model.
    #[serde(deserialize_with = "names")]
    pub xray: Vec<String>,
    /// Feature edges alone, faint, no faces.
    #[serde(deserialize_with = "names")]
    pub ghost: Vec<String>,
    /// A faint shell, no edges.
    #[serde(deserialize_with = "names")]
    pub shell: Vec<String>,
    /// Removed from the picture; still part of the framing and the shadow.
    #[serde(deserialize_with = "names")]
    pub hide: Vec<String>,
    /// Drawn in the selection amber as a material.
    #[serde(deserialize_with = "names")]
    pub highlight: Vec<String>,
    /// The selection amber over the frame: bright edges and a faint shell, through everything.
    #[serde(deserialize_with = "names")]
    pub select: Vec<String>,
    /// What a body nobody named becomes once `only` names a subject: ghost, hide, solid, xray,
    /// shell, or drop (out of the scene, the framing and the shadow).
    pub context: Option<String>,
    /// A distinct hue for each solid body; the default with `look`.
    pub tint: bool,
    pub no_tint: bool,
    /// Feature edges on the solid bodies too.
    pub edges: bool,
    /// No feature edges, even where the stage look draws them.
    pub no_edges: bool,
    /// The app's stage look: a slate backdrop, feature edges on, the selection in `#FFB224`.
    pub stage: bool,
    /// Presentation materials, last matching row wins. JSON only.
    pub materials: Vec<Surface>,
    /// Solids drawn moved from where the file puts them. JSON only.
    pub moved: Option<Moved>,
    /// Where a wipe's divider stands across the frame, from 0 (left) to 1: materials with a
    /// `wipe` side are drawn only on their side of it. JSON only.
    pub wipe: Option<f64>,

    /// Keep only geometry inside each band; cut faces are left open.
    #[serde(deserialize_with = "some")]
    pub clip: Vec<Clip>,
    /// Cut by a plane, the cut faces filled flat.
    pub section: Option<Section>,

    /// The look: framed on the solid set, a hue per body, legend, labels, grid and scale bar.
    pub look: bool,
    /// The legend and scale bar, and labels and grid where they default on.
    pub annotate: bool,
    pub label: bool,
    pub no_label: bool,
    pub grid: bool,
    pub no_grid: bool,
    /// Lines added to the legend.
    #[serde(deserialize_with = "some")]
    pub caption: Vec<String>,
    /// Pixels to click; each reports the body, point and face under it.
    #[serde(deserialize_with = "some")]
    pub pick: Vec<Pixel>,
    /// Runs from a point to the first surface.
    #[serde(deserialize_with = "some")]
    pub ray: Vec<Ray>,
    /// Box gaps between two bodies.
    #[serde(deserialize_with = "some")]
    pub gap: Vec<Pair>,
    /// A body and its neighbourhood: every body whose box comes within `within` mm of it, solid
    /// and ranked, the body itself in amber.
    pub near: Option<String>,
    /// The neighbourhood's reach for `near`, in mm. Default 25.
    pub within: Option<f64>,
    /// Two bodies, each framed on itself at one shared span, joined side by side.
    pub vs: Option<Pair>,

    /// The orbit step this shot is, for the legend.
    #[serde(skip)]
    pub shot: Option<String>,
}

impl Default for Job {
    fn default() -> Self {
        Job {
            out: None,
            title: None,
            view: None,
            views: Vec::new(),
            orbit: Vec::new(),
            cam: None,
            up: None,
            target: None,
            zoom: None,
            span: None,
            distance: None,
            ortho: false,
            frame: None,
            margin: None,
            depth: None,
            size: None,
            bg: None,
            transparent: false,
            trim: false,
            no_ground: false,
            no_fog: false,
            solid: false,
            only: Vec::new(),
            xray: Vec::new(),
            ghost: Vec::new(),
            shell: Vec::new(),
            hide: Vec::new(),
            highlight: Vec::new(),
            select: Vec::new(),
            context: None,
            tint: false,
            no_tint: false,
            edges: false,
            no_edges: false,
            stage: false,
            materials: Vec::new(),
            moved: None,
            wipe: None,
            clip: Vec::new(),
            section: None,
            look: false,
            annotate: false,
            label: false,
            no_label: false,
            grid: false,
            no_grid: false,
            caption: Vec::new(),
            pick: Vec::new(),
            ray: Vec::new(),
            gap: Vec::new(),
            near: None,
            within: None,
            vs: None,
            shot: None,
        }
    }
}

/// Camera presets: +Z up, -Y front, +X right; the two Z-axis views lay up onto ∓Y.
pub fn preset(name: &str) -> Option<([f64; 3], [f64; 3])> {
    Some(match name {
        "right" => ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        "left" => ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        "front" => ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
        "back" => ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        "top" => ([0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
        "bottom" => ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        "iso" => ([1.0, -1.0, 1.0], [0.0, 0.0, 1.0]),
        _ => return None,
    })
}

pub const PRESETS: &str = "right, left, front, back, top, bottom, iso";

pub fn parse_size(s: &str) -> Result<(u32, u32)> {
    let Some((w, h)) = s.split_once('x') else { bail!("bad size {s:?}: want WxH") };
    let (w, h): (u32, u32) = (
        w.parse().map_err(|_| anyhow!("bad size {s:?}: want WxH"))?,
        h.parse().map_err(|_| anyhow!("bad size {s:?}: want WxH"))?,
    );
    ensure!((16..=8192).contains(&w) && (16..=8192).contains(&h), "size {s} is outside 16..8192 pixels");
    Ok((w, h))
}

pub fn parse_color(s: &str) -> Result<[f64; 3]> {
    let hex = s.trim().trim_start_matches('#');
    let hex = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect::<String>() } else { hex.to_owned() };
    ensure!(hex.len() == 6, "bad colour {s:?}: want #rrggbb");
    let v = u32::from_str_radix(&hex, 16).map_err(|_| anyhow!("bad colour {s:?}: want #rrggbb"))?;
    Ok([(v >> 16) & 255, (v >> 8) & 255, v & 255].map(|c| c as f64 / 255.0))
}

impl Job {
    pub fn check(&self) -> Result<()> {
        parse_size(&self.size())?;
        parse_color(self.bg())?;
        for (name, v) in [("zoom", self.zoom), ("span", self.span), ("distance", self.distance), ("margin", self.margin), ("within", self.within)] {
            if let Some(v) = v {
                ensure!(v.is_finite() && v > 0.0, "bad {name}: {v}");
            }
        }
        for v in self.view.iter().chain(&self.views) {
            ensure!(preset(v).is_some(), "unknown view {v} (have {PRESETS})");
        }
        for o in &self.orbit {
            o.parse::<Orbit>()?;
        }
        if let Some(c) = &self.context {
            ensure!(
                ["ghost", "hide", "solid", "xray", "shell", "drop"].contains(&c.as_str()),
                "bad context {c} (ghost, hide, solid, xray, shell or drop)"
            );
        }
        for c in &self.clip {
            ensure!(["x", "y", "z"].contains(&c.axis.as_str()), "bad clip axis {}", c.axis);
            ensure!(c.hi > c.lo, "clip {}[{},{}]: hi must exceed lo", c.axis, c.lo, c.hi);
        }
        if let Some(s) = &self.section {
            ensure!(s.normal.iter().any(|v| *v != 0.0), "a section needs a normal");
        }
        for r in &self.ray {
            ensure!(r.dir.iter().any(|v| *v != 0.0), "a ray needs a direction");
            ensure!(r.limit.is_finite() && r.limit > 0.0, "bad ray limit {}", r.limit);
        }
        if let Some(d) = &self.depth {
            ensure!(d.radius.is_finite() && d.radius > 0.0, "bad depth radius {}", d.radius);
        }
        ensure!(!(self.label && self.no_label), "label and no-label");
        ensure!(!(self.grid && self.no_grid), "grid and no-grid");
        ensure!(!(self.tint && self.no_tint), "tint and no-tint");
        ensure!(self.near.is_none() || self.vs.is_none(), "one subject at a time: near or vs");
        ensure!(self.within.is_none() || self.near.is_some(), "within reaches out from a near body");
        for material in &self.materials {
            ensure!(!material.names.is_empty(), "a material names at least one body or solid");
            if let Some(color) = &material.color {
                parse_color(color)?;
            }
            for (name, value) in [
                ("opacity", Some(material.opacity as f64)),
                ("roughness", material.roughness),
                ("metalness", material.metalness),
                ("clearcoat", Some(material.clearcoat as f64)),
                ("clearcoat_roughness", Some(material.clearcoat_roughness as f64)),
            ] {
                if let Some(v) = value {
                    ensure!(v.is_finite() && (0.0..=1.0).contains(&v), "bad material {name}: {v}");
                }
            }
        }
        Ok(())
    }

    pub fn size(&self) -> String {
        self.size.clone().unwrap_or_else(|| if self.look { LOOK_SIZE } else { DEFAULT_SIZE }.to_owned())
    }

    pub fn bg(&self) -> &str {
        self.bg.as_deref().unwrap_or(DEFAULT_BG)
    }

    pub fn framing(&self) -> Framing {
        self.frame.unwrap_or(if self.look { Framing::Look } else { Framing::Posed })
    }

    pub fn annotated(&self) -> bool {
        self.annotate || self.look
    }

    pub fn tinted(&self) -> bool {
        (self.tint || self.look) && !self.no_tint
    }

    pub fn ground(&self) -> bool {
        !self.no_ground
    }

    pub fn fog(&self) -> bool {
        !self.no_fog
    }

    /// Labels on or off, when the job says.
    pub fn labels(&self) -> Option<bool> {
        if self.label { Some(true) } else if self.no_label { Some(false) } else { None }
    }

    /// The grid on or off, when the job says.
    pub fn grid_on(&self) -> Option<bool> {
        if self.grid { Some(true) } else if self.no_grid { Some(false) } else { None }
    }

    pub fn cam_up(&self) -> ([f64; 3], [f64; 3]) {
        let (pc, pu) = self.view.as_deref().and_then(preset).unwrap_or(([1.0, -1.0, 1.0], [0.0, 0.0, 1.0]));
        (self.cam.map_or(pc, |v| v.0), self.up.map_or(pu, |v| v.0))
    }

    pub fn is_ortho(&self) -> bool {
        self.ortho || self.span.is_some()
    }
}

/// An `orbit`: one axis swept from one angle to another in steps, `elev` degrees off the
/// equator of a turn about Z.
#[derive(Clone, Debug, PartialEq)]
pub struct Orbit {
    pub axis: char,
    pub from: f64,
    pub to: f64,
    pub step: f64,
    pub elev: f64,
}

impl FromStr for Orbit {
    type Err = anyhow::Error;

    /// `a:from,to,step[,elev]`, a one of x, y or z.
    fn from_str(s: &str) -> Result<Orbit> {
        let bad = || anyhow!("bad orbit {s} (want axis:from,to,step[,elev])");
        let (axis, rest) = s.split_once([':', '=']).ok_or_else(bad)?;
        let axis = match axis.trim().to_ascii_lowercase().as_str() {
            "x" => 'x',
            "y" => 'y',
            "z" => 'z',
            _ => return Err(bad()),
        };
        let v: Vec<f64> = rest.split(',').map(|t| t.trim().parse()).collect::<Result<_, _>>().map_err(|_| bad())?;
        ensure!(v.len() == 3 || v.len() == 4, bad());
        ensure!(v[2] > 0.0, "bad orbit {s} (step must be positive)");
        ensure!(((v[1] - v[0]).abs() / v[2]) <= 3600.0, "bad orbit {s} (more than 3600 frames)");
        Ok(Orbit { axis, from: v[0], to: v[1], step: v[2], elev: v.get(3).copied().unwrap_or(0.0) })
    }
}

/// One turn of an orbit as a camera direction and up. A turntable about Z keeps up at +Z; a
/// tumble about X or Y passes through the pole, so up rides the same circle a quarter turn ahead.
fn orbit_pose(axis: char, a: f64, elev: f64) -> ([f64; 3], [f64; 3]) {
    let (c, s) = (a.cos(), a.sin());
    match axis {
        'z' => ([c * elev.cos(), s * elev.cos(), elev.sin()], [0.0, 0.0, 1.0]),
        'x' => ([0.0, -c, s], [0.0, s, c]),
        _ => ([c, 0.0, s], [-s, 0.0, c]),
    }
}

/// The frame a shot of a set is written to: beside `out`, its label before the extension.
pub fn shot_path(out: &std::path::Path, label: &str) -> PathBuf {
    let s = out.to_string_lossy();
    match s.len().checked_sub(4).filter(|&i| s.is_char_boundary(i) && s[i..].eq_ignore_ascii_case(".png")) {
        Some(i) => PathBuf::from(format!("{}.{label}.png", &s[..i])),
        None => PathBuf::from(format!("{s}.{label}.png")),
    }
}

/// The shots a job asks for, in flight order: each of its `views`, then each `orbit`'s sweep,
/// every one its own camera and its own frame beside `out`. A job with neither is one shot.
pub fn shots(job: &Job) -> Result<Vec<Job>> {
    if job.views.is_empty() && job.orbit.is_empty() {
        return Ok(vec![job.clone()]);
    }
    let orbits: Vec<Orbit> = job.orbit.iter().map(|s| s.parse()).collect::<Result<_>>()?;
    let out = job.out.clone().unwrap_or_default();
    let mut planned = Vec::new();
    for v in &job.views {
        let (cam, up) = preset(v).ok_or_else(|| anyhow!("unknown view {v} (have {PRESETS})"))?;
        planned.push((v.clone(), Some(v.clone()), cam, up, None));
    }
    for o in &orbits {
        let dir = if o.to >= o.from { 1.0 } else { -1.0 };
        let n = ((o.to - o.from).abs() / o.step + 1e-9).floor() as i64;
        for i in 0..=n {
            let deg = o.from + dir * i as f64 * o.step;
            // A full turn closes on its own start, and that frame is not taken twice.
            if i == n && n > 0 && ((deg - o.from) % 360.0).abs() < 1e-9 {
                break;
            }
            let (cam, up) = orbit_pose(o.axis, deg.to_radians(), o.elev.to_radians());
            let round = |v: [f64; 3]| v.map(|x| format!("{x:.6}").parse::<f64>().unwrap_or(x));
            let label = format!("{}{:03}", o.axis, (((deg % 360.0) + 360.0) % 360.0).round() as i64);
            let text = format!(
                "{} {:.0}°{}",
                o.axis,
                deg,
                if o.elev != 0.0 { format!(" elev {}°", o.elev) } else { String::new() }
            );
            planned.push((label, None, round(cam), round(up), Some(text)));
        }
    }
    Ok(planned
        .into_iter()
        .map(|(label, view, cam, up, shot)| Job {
            out: Some(shot_path(&out, &label)),
            view,
            views: Vec::new(),
            orbit: Vec::new(),
            cam: Some(Vec3(cam)),
            up: Some(Vec3(up)),
            shot,
            ..job.clone()
        })
        .collect())
}

/// `*` and `?` globs, matched against a whole body name.
pub fn glob(pattern: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some(b'?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a == b => go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

pub fn any_glob(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| glob(p, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("enclosure-*", "enclosure-left"));
        assert!(!glob("enclosure-*", "an-enclosure-left"));
        assert!(glob("tee-?-a", "tee-y-a"));
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "aXXbYYc"));
    }

    #[test]
    fn an_orbit_closes_without_a_duplicate_frame() {
        let job = Job { out: Some("look/a.png".into()), orbit: vec!["z:0,360,90".into()], ..Job::default() };
        let s = shots(&job).unwrap();
        let outs: Vec<String> = s.iter().map(|j| j.out.as_ref().unwrap().display().to_string()).collect();
        assert_eq!(outs, ["look/a.z000.png", "look/a.z090.png", "look/a.z180.png", "look/a.z270.png"]);
        assert_eq!(s[1].cam, Some(Vec3([0.0, 1.0, 0.0])));
        assert_eq!(s[1].shot.as_deref(), Some("z 90°"));
        let job = Job { out: Some("look/a.png".into()), views: vec!["top".into()], ..Job::default() };
        let v = shots(&job).unwrap();
        assert_eq!(v[0].out.as_ref().unwrap().display().to_string(), "look/a.top.png");
        assert_eq!(v[0].up, Some(Vec3([0.0, -1.0, 0.0])));
    }

    #[test]
    fn manifest_defaults() {
        let j: Job = serde_json::from_str(r#"{"out": "a.png", "solid": true}"#).unwrap();
        assert_eq!(j.size(), "1600x1200");
        assert!(j.ground() && j.fog() && !j.trim);
        assert_eq!(j.cam_up(), ([1.0, -1.0, 1.0], [0.0, 0.0, 1.0]));
        j.check().unwrap();
        let look: Job = serde_json::from_str(r#"{"out": "a.png", "look": true}"#).unwrap();
        assert_eq!(look.size(), "1400x1100");
        assert!(look.tinted() && look.annotated() && look.framing() == Framing::Look);
    }

    #[test]
    fn keys_take_the_flags_text_or_json() {
        let j: Job = serde_json::from_str(
            r#"{"out": "a.png", "no-ground": true, "xray": "a*,b", "highlight": ["c", "d,e"],
                "clip": "z:0,40", "section": {"at": [0,0,1], "normal": [0,0,1]},
                "ray": ["0,0,9:0,0,-1"], "pick": "10,20", "gap": [["a", "b"], "c,d"],
                "cam": "1,2,3", "target": [4,5,6], "vs": "a,b", "views": "top,front"}"#,
        )
        .unwrap();
        assert!(!j.ground());
        assert_eq!(j.xray, ["a*", "b"]);
        assert_eq!(j.highlight, ["c", "d", "e"]);
        assert_eq!(j.clip, [Clip { axis: "z".into(), lo: 0.0, hi: 40.0 }]);
        assert_eq!(j.section.as_ref().unwrap().normal, [0.0, 0.0, 1.0]);
        assert_eq!(j.ray[0].limit, DEFAULT_RAY_LIMIT);
        assert_eq!(j.pick, [Pixel([10.0, 20.0])]);
        assert_eq!(j.gap.len(), 2);
        assert_eq!(j.cam, Some(Vec3([1.0, 2.0, 3.0])));
        assert_eq!(j.target, Some(Vec3([4.0, 5.0, 6.0])));
        assert_eq!(j.views, ["top", "front"]);
        // What a job serializes to reads back as the same job.
        let again: Job = serde_json::from_value(serde_json::to_value(&j).unwrap()).unwrap();
        assert_eq!(again.clip, j.clip);
        assert_eq!(again.gap, j.gap);
    }

    #[test]
    fn unknown_keys_and_bad_values_are_refused() {
        assert!(serde_json::from_str::<Job>(r#"{"hilight": "a"}"#).is_err());
        assert!(serde_json::from_str::<Job>(r#"{"clip": "q"}"#).is_err());
        let j = Job { view: Some("sideways".into()), ..Job::default() };
        assert!(j.check().is_err());
        let j = Job { size: Some("10x10".into()), ..Job::default() };
        assert!(j.check().is_err());
    }
}
