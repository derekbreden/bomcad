//! The look instrument: pictures of a bomcad scene drawn on the GPU (Metal on a Mac, Vulkan
//! elsewhere) with no browser. Solids in their own colours under a studio light, x-ray, ghosts,
//! sections filled flat, a contact shadow and fog, feature edges along the scene's CAD face
//! boundaries, and a look's legend, labels, millimetre grid and scale bar read through the same
//! camera. A `Renderer` keeps its device, pipelines, baked light and the last scenes drawn, so a
//! second picture costs its own draw; made on a stage (`model::Stage`), it draws the stage's
//! models with the stage's device, and holds no scene of its own.

pub mod annotate;
pub mod camera;
pub mod cli;
mod env;
pub mod gpu;
pub mod image;
pub mod job;
pub mod model;
mod overlay;
pub mod pick;
pub mod plan;
pub mod probe;
pub mod scene;
mod shadow;
pub mod thumb;
pub mod view;
pub mod viewport;

pub use overlay::tag;

use crate::annotate::{Look, fixed, rounded};
use crate::camera::Camera;
use crate::gpu::{Frame, Gpu, SolidArrays, SolidBuffers};
use crate::image::Image;
use crate::job::{Job, Pair, Vec3, any_glob, glob, parse_color, parse_size};
use crate::model::{Model, Progress, Stage};
use crate::plan::{Plan, Role, collate};
use crate::scene::{Aabb, Scene as Drawn};
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::Scene;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// The largest frame drawn: its multisampled colour and depth come to half a gigabyte.
const MAX_PIXELS: u64 = 4096 * 4096;
/// What the scenes kept warm may hold, CPU and GPU together, before the least recently drawn
/// one is let go. The scene being drawn is always kept.
const SCENE_BUDGET: u64 = 1 << 30;
/// A trim keeps the band this far off the background.
const TRIM_THRESHOLD: u8 = 10;
const TRIM_FIT: u32 = 1600;
/// A look frames a body this much wider than half its largest side.
const LOOK_MARGIN: f64 = 1.15;

struct Loaded {
    /// The file's digest and how it was read (its units and up axis).
    key: String,
    scene: Drawn,
    /// Each solid on the device, once the scene is first drawn.
    buffers: Option<Vec<SolidBuffers>>,
    bytes: u64,
    used: u64,
}

fn ms(since: Instant) -> f64 {
    (since.elapsed().as_secs_f64() * 1e5).round() / 100.0
}

/// The legend's first line when a job names none: the scene's own source name, else its digest.
fn default_title(meta: &Value, digest: &str) -> String {
    for key in ["title", "name", "src"] {
        if let Some(s) = meta.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return s.to_owned();
        }
    }
    format!("scene {}", &digest[..digest.len().min(12)])
}

/// What a picture is drawn from: a scene read whole, or a model a stage holds on the GPU.
enum Source<'a> {
    Scene(&'a Arc<Scene>),
    Model(&'a Model),
}

impl Source<'_> {
    fn digest(&self) -> &str {
        match self {
            Source::Scene(scene) => &scene.digest,
            Source::Model(model) => &model.digest,
        }
    }

    fn title(&self) -> String {
        match self {
            Source::Scene(scene) => default_title(&scene.meta, &scene.digest),
            Source::Model(model) => default_title(&model.about(), &model.digest),
        }
    }
}

/// Whether a job can be drawn from a model a stage holds: one that casts no ray through the
/// scene's triangles (`pick`, `ray`), which only a scene read whole keeps on the CPU.
pub fn streams(job: &Job) -> bool {
    job.pick.is_empty() && job.ray.is_empty()
}

/// Every name a job gives is a body of the scene, and something is left to draw.
fn check_names(scene: &Drawn, job: &Job) -> Result<()> {
    let plan = Plan::new(scene, job);
    if !plan.unmatched.is_empty() {
        return Err(unmatched_error(scene, &plan.unmatched));
    }
    let missing: Vec<String> = job
        .gap
        .iter()
        .flat_map(|g| g.0.iter())
        .filter(|n| !scene.bodies.iter().any(|b| &b.name == *n))
        .map(|n| format!("--gap {n}"))
        .collect();
    if !missing.is_empty() {
        return Err(unmatched_error(scene, &missing));
    }
    ensure!(!plan.whole.is_empty(), "nothing to draw: every body the job keeps is empty or dropped");
    Ok(())
}

/// One picture about to be drawn: where it goes, its size, its legend's title, when it began, and
/// the milliseconds its device, scene and upload took before it.
struct Shot {
    out: PathBuf,
    width: u32,
    height: u32,
    title: String,
    start: Instant,
    gpu_ms: Option<f64>,
    load_ms: Option<f64>,
    upload_ms: Option<f64>,
}

/// The names nearest a pattern that matched nothing, for the error that says so.
fn nearest(names: &[&str], pattern: &str) -> Vec<String> {
    let pat = pattern.replace(['*', '?'], "");
    let stem = pat.split(['-', '_', '/', ' ']).find(|s| !s.is_empty()).unwrap_or("").to_ascii_lowercase();
    let head: String = pat.chars().take(4).collect::<String>().to_ascii_lowercase();
    let mut near: Vec<String> = names
        .iter()
        .filter(|n| {
            let l = n.to_ascii_lowercase();
            (!stem.is_empty() && l.contains(&stem))
                || (!head.is_empty() && l.starts_with(&head))
                || edits(&l, &pat.to_ascii_lowercase()) <= 2
        })
        .map(|n| n.to_string())
        .collect();
    near.sort_by(|a, b| collate(a, b));
    near.truncate(12);
    near
}

/// Levenshtein distance.
fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for j in 0..b.len() {
            let here = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != b[j])).min(row[j] + 1).min(here + 1);
            prev = here;
        }
    }
    row[b.len()]
}

/// An error naming every pattern that matched no body, with the names nearest each.
fn unmatched_error(scene: &Drawn, unmatched: &[String]) -> anyhow::Error {
    let names: Vec<&str> = scene.bodies.iter().map(|b| b.name.as_str()).collect();
    let mut lines = vec![format!("{} matched no body in the scene ({} bodies)", unmatched.join(", "), names.len())];
    for u in unmatched {
        let pattern = u.rsplit(' ').next().unwrap_or("");
        let near = nearest(&names, pattern);
        lines.push(format!(
            "  {u}: nearest names {}",
            if near.is_empty() { "(none)".into() } else { near.join(" ") }
        ));
    }
    lines.push("  `--list` prints every body name".into());
    anyhow::anyhow!(lines.join("\n"))
}

/// The box of every body a glob names, or an error when it names none.
fn boxed(scene: &Drawn, flag: &str, pattern: &str) -> Result<Aabb> {
    let mut b = Aabb::EMPTY;
    let mut any = false;
    for body in &scene.bodies {
        if glob(pattern, &body.name) {
            b.union(&body.bbox);
            any = true;
        }
    }
    if !any {
        return Err(unmatched_error(scene, &[format!("--{flag} {pattern}")]));
    }
    ensure!(!b.is_empty(), "--{flag} {pattern} names only empty solids");
    Ok(b)
}

/// The shortest distance between two boxes, 0 where they overlap.
fn box_distance(a: &Aabb, b: &Aabb) -> f64 {
    (0..3)
        .map(|k| (a.min[k] - b.max[k]).max(b.min[k] - a.max[k]).max(0.0).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[derive(Default)]
pub struct Renderer {
    gpu: Option<Arc<Gpu>>,
    /// The stage whose device this renderer draws with and whose models it draws from.
    stage: Option<Arc<Stage>>,
    scenes: Vec<Loaded>,
    tick: u64,
}

impl Renderer {
    /// A renderer with a device of its own, made on its first picture.
    pub fn new() -> Renderer {
        Renderer::default()
    }

    /// A renderer that draws with `stage`'s device, and can draw the models `stage` holds.
    pub fn on(stage: Arc<Stage>) -> Renderer {
        Renderer { stage: Some(stage), ..Renderer::default() }
    }

    /// The device and pipelines, made on the first picture; the milliseconds that took, if now.
    fn ensure_gpu(&mut self) -> Result<Option<f64>> {
        if self.gpu.is_some() {
            return Ok(None);
        }
        let t = Instant::now();
        self.gpu = Some(match &self.stage {
            Some(stage) => stage.gpu()?,
            None => Arc::new(Gpu::new()?),
        });
        Ok(Some(ms(t)))
    }

    /// The GPU's name, once the first picture has made the device.
    pub fn adapter(&self) -> Option<&str> {
        self.gpu.as_ref().map(|g| g.adapter.as_str())
    }

    /// The renderer's arrays for `source`, kept by its digest and how it was read; the
    /// milliseconds the build took, if it was built now.
    fn scene(&mut self, source: &Scene) -> Result<(usize, Option<f64>)> {
        self.tick += 1;
        let key = format!("{}|{:?}|{:?}", source.digest, source.units, source.up);
        if let Some(i) = self.scenes.iter().position(|l| l.key == key) {
            self.scenes[i].used = self.tick;
            return Ok((i, None));
        }
        let t = Instant::now();
        let scene = Drawn::build(source)?;
        let bytes = (scene.positions.len() * 24 + scene.indices.len() * 4 + scene.segments.len() * 32 + scene.attributes.len() * 32)
            as u64
            + scene.metadata_bytes;
        self.scenes.push(Loaded { key: key.clone(), scene, buffers: None, bytes, used: self.tick });
        self.evict(&key);
        let i = self.scenes.iter().position(|l| l.key == key).context("the scene left the cache")?;
        Ok((i, Some(ms(t))))
    }

    /// Let the least recently drawn scenes go until the rest fit the budget, keeping `keep`.
    fn evict(&mut self, keep: &str) {
        loop {
            let total: u64 = self.scenes.iter().map(|l| l.bytes).sum();
            if total <= SCENE_BUDGET || self.scenes.len() <= 1 {
                return;
            }
            let Some(oldest) = (0..self.scenes.len())
                .filter(|&i| self.scenes[i].key != keep)
                .min_by_key(|&i| self.scenes[i].used)
            else {
                return;
            };
            self.scenes.remove(oldest);
        }
    }

    /// The warm state: the adapter, every scene kept, and the models of the stage drawn on.
    pub fn status(&self) -> Value {
        let mut status = json!({
            "adapter": self.adapter(),
            "scenes": self.scenes.iter().map(|l| json!({
                "digest": l.scene.digest,
                "solids": l.scene.meshes.len(),
                "bodies": l.scene.bodies.len(),
                "bytes": l.bytes,
                "on_gpu": l.buffers.is_some(),
            })).collect::<Vec<_>>(),
        });
        if let Some(stage) = &self.stage {
            status["models"] = stage.status()["models"].take();
        }
        status
    }

    /// `f` of the renderer's scene for `source`: built from a whole scene and kept, or the
    /// model's own solids and bodies.
    fn with_drawn<T>(&mut self, source: &Source, f: impl FnOnce(&Drawn) -> Result<T>) -> Result<T> {
        match source {
            Source::Scene(scene) => {
                let (i, _) = self.scene(scene)?;
                f(&self.scenes[i].scene)
            }
            Source::Model(model) => f(&model.meta()),
        }
    }

    /// Every named body and its box, as `--list` prints them.
    pub fn list(&mut self, scene: &Arc<Scene>, job: &Job) -> Result<Value> {
        self.list_from(&Source::Scene(scene), job)
    }

    /// `list` of a model the renderer's stage holds, loaded.
    pub fn list_model(&mut self, model: &Model, job: &Job) -> Result<Value> {
        self.loaded(model)?;
        self.list_from(&Source::Model(model), job)
    }

    /// Whether `model` can be drawn here: the renderer draws on its stage and the model is whole.
    fn loaded(&self, model: &Model) -> Result<()> {
        ensure!(self.stage.is_some(), "a renderer draws a stage's model only when made on that stage");
        match model.progress() {
            Progress::Loaded { .. } => Ok(()),
            Progress::Failed(e) => bail!("{e}"),
            Progress::Loading => bail!("{} is still loading", model.path.display()),
        }
    }

    fn list_from(&mut self, source: &Source, job: &Job) -> Result<Value> {
        let title = job.title.clone().unwrap_or_else(|| source.title());
        self.with_drawn(source, |drawn| list_of(drawn, title))
    }
}

/// The body table `--list` prints.
fn list_of(drawn: &Drawn, title: String) -> Result<Value> {
    let mut rows: Vec<(String, usize, [f64; 3], [f64; 3])> = drawn
        .bodies
        .iter()
        .map(|b| {
            let name = if b.name.is_empty() { "(unnamed)".to_owned() } else { b.name.clone() };
            let (lo, hi) = if b.bbox.is_empty() { ([0.0; 3], [0.0; 3]) } else { (b.bbox.min, b.bbox.max) };
            (name, b.meshes.len(), lo.map(|v| rounded(v, 2)), hi.map(|v| rounded(v, 2)))
        })
        .collect();
    rows.sort_by(|a, b| collate(&a.0, &b.0));
    let w = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0).max(4);
    let mut text = vec![format!("{} named bodies in {title}", rows.len())];
    for (name, _, lo, hi) in &rows {
        let f = |v: f64| format!("{:>9}", fixed(v, 2));
        text.push(format!(
            "{name:<w$}  x[{},{}] y[{},{}] z[{},{}]",
            f(lo[0]),
            f(hi[0]),
            f(lo[1]),
            f(hi[1]),
            f(lo[2]),
            f(hi[2])
        ));
    }
    Ok(json!({
        "digest": drawn.digest,
        "bodies": rows.iter().map(|(n, s, lo, hi)| json!({"name": n, "solids": s, "min": lo, "max": hi})).collect::<Vec<_>>(),
        "text": text,
    }))
}

impl Renderer {
    /// Draw a job and write its PNG; a job with `views` or `orbit` writes a frame per shot. The
    /// report says what was drawn, from where, and what the picture answers: one report for one
    /// shot, else `{"shots": [...]}`.
    pub fn render(&mut self, scene: &Arc<Scene>, job: &job::Job) -> Result<Value> {
        self.render_from(&Source::Scene(scene), job)
    }

    /// `render` of a model the renderer's stage holds, loaded, for a job that `streams`: the
    /// picture `render` draws of the same file, with nothing of the file held on the CPU.
    pub fn render_model(&mut self, model: &Model, job: &job::Job) -> Result<Value> {
        self.loaded(model)?;
        ensure!(streams(job), "`pick` and `ray` cast through the scene's triangles, which a stage's model keeps only on the GPU");
        self.render_from(&Source::Model(model), job)
    }

    fn render_from(&mut self, source: &Source, job: &job::Job) -> Result<Value> {
        job.check()?;
        let shots = job::shots(job)?;
        let mut reports = Vec::with_capacity(shots.len());
        for shot in &shots {
            reports.push(self.shot(source, shot)?);
        }
        if reports.len() == 1 {
            return Ok(reports.pop().expect("one report"));
        }
        let text: Vec<Value> = reports.iter().flat_map(|r| r["text"].as_array().cloned().unwrap_or_default()).collect();
        Ok(json!({"digest": source.digest(), "shots": reports, "text": text}))
    }

    fn shot(&mut self, source: &Source, job: &Job) -> Result<Value> {
        if let Some(pair) = &job.vs {
            return self.vs(source, job, pair);
        }
        if job.near.is_some() {
            let (near, rows) = self.near(source, job)?;
            let mut report = self.draw(source, &near)?;
            report["near"] = json!(rows);
            return Ok(report);
        }
        self.draw(source, job)
    }

    /// `near` over the bodies of `source`.
    fn near(&mut self, source: &Source, job: &Job) -> Result<(Job, Vec<Value>)> {
        self.with_drawn(source, |drawn| Renderer::near_in(drawn, job))
    }

    /// `near`: the body, solid and in amber, and every body whose box comes within `within` mm
    /// of its box, solid and ranked nearest first; the frame spans the body's box and the reach.
    fn near_in(drawn: &Drawn, job: &Job) -> Result<(Job, Vec<Value>)> {
        let pattern = job.near.clone().expect("near");
        let within = job.within.unwrap_or(job::DEFAULT_WITHIN);
        let subject = boxed(drawn, "near", &pattern)?;
        let mut ranked: Vec<(f64, &str)> = drawn
            .bodies
            .iter()
            .filter(|b| !glob(&pattern, &b.name) && !b.bbox.is_empty())
            .map(|b| (box_distance(&subject, &b.bbox), b.name.as_str()))
            .filter(|(d, _)| *d <= within)
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| collate(a.1, b.1)));
        let mut out = job.clone();
        out.near = None;
        out.within = None;
        out.look = true;
        out.only = std::iter::once(pattern.clone()).chain(ranked.iter().map(|(_, n)| n.to_string())).collect();
        out.select.push(pattern.clone());
        let span = job.span.unwrap_or(subject.max_dim().max(1.0) / 2.0 * LOOK_MARGIN + within);
        out.span = Some(span);
        // A neighbour larger than the frame (a housing around the body) would wall it off: it is
        // drawn in x-ray.
        let walls: Vec<String> = ranked
            .iter()
            .filter(|(_, n)| drawn.bodies.iter().find(|b| b.name == *n).is_some_and(|b| b.bbox.max_dim() > 2.0 * span))
            .map(|(_, n)| n.to_string())
            .collect();
        out.xray.extend(walls.iter().cloned());
        out.target = Some(job.target.unwrap_or(Vec3(subject.center())));
        out.caption.push(format!(
            "near  {pattern}: {} bodies whose boxes come within {} mm (box distance, not surface)",
            ranked.len(),
            annotate::js(within)
        ));
        if !walls.is_empty() {
            let more = walls.len().saturating_sub(4);
            out.caption.push(format!(
                "  x-ray, larger than the frame: {}{}",
                walls[..walls.len().min(4)].join(" "),
                if more > 0 { format!(" +{more} more") } else { String::new() }
            ));
        }
        for (d, n) in ranked.iter().take(8) {
            out.caption.push(format!("  {} mm  {n}", fixed(*d, 1)));
        }
        if ranked.len() > 8 {
            out.caption.push(format!("  +{} more in the report", ranked.len() - 8));
        }
        let rows = ranked
            .iter()
            .map(|(d, n)| json!({"name": n, "box_mm": rounded(*d, 2), "xray": walls.iter().any(|w| w == n)}))
            .collect();
        Ok((out, rows))
    }

    /// `vs`: each of two bodies framed on itself at one shared span, the two frames joined side by
    /// side so a millimetre is the same length in both halves.
    fn vs(&mut self, source: &Source, job: &Job, pair: &Pair) -> Result<Value> {
        let out = job.out.clone().context("a job needs `out`")?;
        let [a, b] = &pair.0;
        let fit = |bb: &Aabb| bb.max_dim().max(1.0) / 2.0 * LOOK_MARGIN;
        let (ba, bb) = self.with_drawn(source, |drawn| Ok((boxed(drawn, "vs", a)?, boxed(drawn, "vs", b)?)))?;
        let span = job.span.unwrap_or(fit(&ba).max(fit(&bb)));
        let work = std::env::temp_dir().join(format!(
            "bomcad-vs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&work).with_context(|| format!("make {}", work.display()))?;
        let result = (|| -> Result<Value> {
            let mut halves = Vec::new();
            for (tag, me, other) in [("a", a, b), ("b", b, a)] {
                let mut half = job.clone();
                half.vs = None;
                half.look = true;
                half.only = vec![me.clone()];
                half.span = Some(span);
                half.out = Some(work.join(format!("{tag}.png")));
                half.caption.push(format!("twin at one span: this half is {me}, beside it {other}"));
                halves.push(self.draw(source, &half)?);
            }
            let mut joined = twin(&out, &work.join("a.png"), &work.join("b.png"))?;
            joined["digest"] = json!(source.digest());
            joined["span"] = json!(span);
            joined["halves"] = json!(halves);
            Ok(joined)
        })();
        let _ = std::fs::remove_dir_all(&work);
        result
    }

    /// Draw one shot and write its PNG.
    fn draw(&mut self, source: &Source, job: &Job) -> Result<Value> {
        let start = Instant::now();
        job.check()?;
        let (width, height) = parse_size(&job.size())?;
        ensure!(
            width as u64 * height as u64 <= MAX_PIXELS,
            "a {width}x{height} frame is past the {MAX_PIXELS}-pixel ceiling a frame's targets fit in"
        );
        let out = job.out.clone().context("a job needs `out`, the PNG it writes")?;
        let title = job.title.clone().unwrap_or_else(|| source.title());
        let source = match source {
            Source::Scene(scene) => scene,
            Source::Model(model) => {
                let meta = model.meta();
                // Every name is checked before the GPU is woken.
                check_names(&meta, job)?;
                let gpu_ms = self.ensure_gpu()?;
                let gpu = self.gpu.clone().expect("made above");
                let buffers = model.buffers();
                let solids: Vec<Option<&SolidBuffers>> = buffers.iter().map(|b| b.as_deref()).collect();
                let shot = Shot { out, width, height, title, start, gpu_ms, load_ms: None, upload_ms: None };
                return picture(&gpu, &meta, &solids, job, shot);
            }
        };
        let (i, load_ms) = self.scene(source)?;
        check_names(&self.scenes[i].scene, job)?;
        let gpu_ms = self.ensure_gpu()?;
        let key = self.scenes[i].key.clone();
        let t_upload = Instant::now();
        let mut upload_ms = None;
        if self.scenes[i].buffers.is_none() {
            let gpu = self.gpu.as_ref().expect("made above");
            let loaded = &mut self.scenes[i];
            let scene = &loaded.scene;
            let buffers: Vec<SolidBuffers> = scene
                .meshes
                .iter()
                .map(|m| {
                    let v = m.vertices.start as usize..m.vertices.end as usize;
                    let segments: Vec<[[f32; 3]; 2]> =
                        scene.segments[m.segments.start as usize..m.segments.end as usize].iter().map(|s| [s.a, s.b]).collect();
                    gpu.upload(&SolidArrays {
                        positions: &scene.positions[v.clone()],
                        normals: &scene.normals[v.clone()],
                        indices: &scene.indices[m.indices.start as usize..m.indices.end as usize],
                        segments: &segments,
                        aux: (!scene.attributes.is_empty()).then(|| &scene.attributes[v]),
                    })
                })
                .collect();
            let gpu_bytes: u64 = buffers.iter().map(|b| b.bytes).sum();
            // What only the GPU reads is let go on this side once it is there.
            loaded.scene.normals = Vec::new();
            loaded.scene.segments = Vec::new();
            loaded.scene.attributes = Vec::new();
            loaded.bytes = (loaded.scene.positions.len() * 12 + loaded.scene.indices.len() * 4) as u64
                + loaded.scene.metadata_bytes
                + gpu_bytes;
            loaded.buffers = Some(buffers);
            upload_ms = Some(ms(t_upload));
            self.evict(&key);
        }
        let i = self.scenes.iter().position(|l| l.key == key).context("the scene left the cache")?;
        let gpu = self.gpu.as_ref().expect("made above");
        let loaded = &self.scenes[i];
        let solids: Vec<Option<&SolidBuffers>> = loaded.buffers.as_ref().expect("uploaded above").iter().map(Some).collect();
        let shot = Shot { out, width, height, title, start, gpu_ms, load_ms, upload_ms };
        picture(gpu, &loaded.scene, &solids, job, shot)
    }
}

/// Draws `job` of `scene`, whose solids `solids` holds on `gpu`, and writes its PNG.
fn picture(gpu: &Gpu, scene: &Drawn, solids: &[Option<&SolidBuffers>], job: &Job, shot: Shot) -> Result<Value> {
    let Shot { out, width: w, height: h, title, start, gpu_ms, load_ms, upload_ms } = shot;
    let digest = scene.digest.clone();
    let t_plan = Instant::now();
    let plan = Plan::new(scene, job);
    let camera = Camera::frame(job, &plan.subject, &plan.whole, &plan.whole, w, h);
    let clips = plan::clip_planes(job)?;
    let picks: Vec<annotate::Pick> = job.pick.iter().map(|px| annotate::pick(scene, &plan, &camera, &clips, px.0)).collect();
    let casts: Vec<annotate::Cast> = job.ray.iter().map(|r| annotate::cast(scene, &plan, r.from, r.dir, r.limit)).collect();
    let gaps: Vec<annotate::Gap> = job.gap.iter().map(|p| annotate::gap(scene, &p.0[0], &p.0[1])).collect();
    let mut lit = vec![false; scene.bodies.len()];
    for p in &picks {
        if let Some(h) = p.hit {
            lit[scene.meshes[h.mesh].body] = true;
        }
    }
    let mut selected = Vec::new();
    for (b, body) in scene.bodies.iter().enumerate() {
        if any_glob(&job.select, &body.name) && !matches!(plan.roles[b], Role::Hidden | Role::Dropped) {
            lit[b] = true;
            selected.push(body.name.clone());
        }
    }
    selected.sort();
    let plan_ms = ms(t_plan);
    let t_build = Instant::now();
    let built = plan::build(scene, job, &plan, &camera, &lit)?;
    let textures: Vec<Image> = built.textures.iter().map(|path| image::read_png(path)).collect::<Result<_>>()?;
    let build_ms = ms(t_build);

    let t_draw = Instant::now();
    let clear = if job.transparent { [0.0; 4] } else { [built.clear[0], built.clear[1], built.clear[2], 1.0] };
    let rgba = gpu.draw(&Frame {
        width: w,
        height: h,
        view: built.view,
        clear,
        materials: &built.materials,
        textures: &textures,
        draws: &built.draws,
        shadow: built.shadow.as_ref(),
        solids,
        paths: &[],
        layers: &[],
    })?;
    let draw_ms = ms(t_draw);

    let t_post = Instant::now();
    let mut img = Image::from_frame(rgba, w, h, job.transparent);
    let out_text = out.display().to_string();
    let look = Look {
        scene,
        job,
        plan: &plan,
        camera: &camera,
        picks: &picks,
        casts: &casts,
        gaps: &gaps,
        selected: &selected,
        title,
        out: out_text.clone(),
    };
    let annotations = job.annotated().then(|| look.annotate());
    if let Some(a) = &annotations {
        overlay::draw(&mut img, a)?;
    }
    if job.trim {
        let bg = if job.transparent { [0, 0, 0] } else { parse_color(job.bg())?.map(|c| (c * 255.0).round() as u8) };
        img = img.trim(bg, TRIM_THRESHOLD).fit_inside(TRIM_FIT);
    }
    let post_ms = ms(t_post);
    let t_encode = Instant::now();
    let png = img.png()?;
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("make {}", dir.display()))?;
    }
    std::fs::write(&out, &png).with_context(|| format!("write {}", out.display()))?;
    let encode_ms = ms(t_encode);
    let total_ms = ms(start);

    let body = |b: usize| scene.bodies[b].name.clone();
    let names = |r: Role| -> Vec<String> {
        let mut v: Vec<String> = (0..scene.bodies.len()).filter(|&b| plan.roles[b] == r).map(body).collect();
        v.sort_by(|a, b| collate(a, b));
        v
    };
    let text = match &annotations {
        Some(a) => a.text.clone(),
        None => {
            let mut text = vec![format!("wrote {out_text}  {}x{}  {total_ms} ms", img.width, img.height)];
            for p in &picks {
                text.push(match p.hit {
                    Some(h) => format!(
                        "  pick      {} px -> {} at {}, {} mm from the eye",
                        annotate::join(&p.px),
                        body(scene.meshes[h.mesh].body),
                        annotate::join(&[h.point.x, h.point.y, h.point.z].map(|v| rounded(v, 2))),
                        annotate::js(rounded(h.distance, 2))
                    ),
                    None => format!("  pick      {} px -> nothing", annotate::join(&p.px)),
                });
            }
            for c in &casts {
                text.push(match c.hit {
                    Some(h) => format!(
                        "  ray       {} -> {}  {} mm to {}",
                        annotate::join(&c.from),
                        annotate::join(&c.dir),
                        annotate::js(rounded(h.distance, 2)),
                        body(scene.meshes[h.mesh].body)
                    ),
                    None => format!(
                        "  ray       {} -> {}  no contact in {} mm",
                        annotate::join(&c.from),
                        annotate::join(&c.dir),
                        annotate::js(c.limit)
                    ),
                });
            }
            for g in &gaps {
                text.push(match g {
                    annotate::Gap::Missing(a, b) => format!("  gap       {a},{b}: no such body"),
                    annotate::Gap::Overlap(a, b) => format!("  gap       {a},{b}: boxes overlap on every axis"),
                    annotate::Gap::Found { a, b, axis, mm, .. } => {
                        format!("  gap       {a} -> {b}  {} mm on {} (box faces)", annotate::js(*mm), ["x", "y", "z"][*axis])
                    }
                });
            }
            text
        }
    };
    Ok(json!({
        "out": out_text,
        "width": img.width,
        "height": img.height,
        "bytes": png.len(),
        "digest": digest,
        "scene": {
            "solids": scene.meshes.len(),
            "bodies": scene.bodies.len(),
            "triangles": scene.meshes.iter().map(|m| m.indices.len() / 3).sum::<usize>(),
            "segments": scene.meshes.iter().map(|m| m.segments.len()).sum::<usize>(),
        },
        "adapter": gpu.adapter,
        "camera": camera.report(),
        "mm_per_px": camera.mm_per_px(),
        "bodies": {
            "solid": names(Role::Solid),
            "highlight": names(Role::Highlight),
            "xray": names(Role::Xray),
            "ghost": names(Role::Ghost),
            "shell": names(Role::Shell),
            "hidden": names(Role::Hidden),
            "dropped": names(Role::Dropped),
        },
        "selected": selected,
        "picks": picks.iter().map(|p| json!({
            "px": p.px,
            "name": p.hit.map(|h| body(scene.meshes[h.mesh].body)),
            "solid": p.hit.map(|h| scene.meshes[h.mesh].name.clone()),
            "at": (p.hit.map(|h| [h.point.x, h.point.y, h.point.z].map(|v| rounded(v, 2)))),
            "mm": p.hit.map(|h| rounded(h.distance, 2)),
            "triangle": p.hit.map(|h| h.triangle),
            "face": p.hit.and_then(|h| h.face),
            "sources": p.hit.and_then(|h| scene.meshes[h.mesh].sources(h.face)),
        })).collect::<Vec<_>>(),
        "rays": casts.iter().map(|c| json!({
            "from": c.from,
            "dir": c.dir,
            "limit": c.limit,
            "name": c.hit.map(|h| body(scene.meshes[h.mesh].body)),
            "solid": c.hit.map(|h| scene.meshes[h.mesh].name.clone()),
            "mm": c.hit.map(|h| rounded(h.distance, 2)),
            "triangle": c.hit.map(|h| h.triangle),
            "face": c.hit.and_then(|h| h.face),
            "sources": c.hit.and_then(|h| scene.meshes[h.mesh].sources(h.face)),
            "at": ([c.end.x, c.end.y, c.end.z].map(|v| rounded(v, 2))),
        })).collect::<Vec<_>>(),
        "gaps": gaps.iter().map(|g| match g {
            annotate::Gap::Missing(a, b) => json!({"a": a, "b": b, "missing": true}),
            annotate::Gap::Overlap(a, b) => json!({"a": a, "b": b, "overlap": true}),
            annotate::Gap::Found { a, b, axis, mm, .. } => json!({"a": a, "b": b, "axis": (["x", "y", "z"][*axis]), "mm": mm}),
        }).collect::<Vec<_>>(),
        "legend": annotations.as_ref().map(|a| a.legend.clone()),
        "text": text,
        "ms": {
            "gpu_init": gpu_ms,
            "build": load_ms,
            "upload": upload_ms,
            "plan": plan_ms,
            "materials": build_ms,
            "draw": draw_ms,
            "post": post_ms,
            "encode": encode_ms,
            "total": total_ms,
        },
    }))
}

/// Two frames joined side by side at one scale, unresized, written to `out`.
pub fn twin(out: &Path, left: &Path, right: &Path) -> Result<Value> {
    let joined = Image::twin(&image::read_png(left)?, &image::read_png(right)?);
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("make {}", dir.display()))?;
    }
    std::fs::write(out, joined.png()?).with_context(|| format!("write {}", out.display()))?;
    Ok(json!({
        "out": out.display().to_string(),
        "width": joined.width,
        "height": joined.height,
        "text": [format!("joined {}x{}  {}", joined.width, joined.height, out.display())],
    }))
}

/// Where a picture of `job` is written, for messages about it before it is drawn.
pub(crate) fn what(job: &Job) -> String {
    job.out.as_ref().map_or_else(|| "(no out)".into(), |o: &PathBuf| o.display().to_string())
}

/// `bail!` for a job that names no output.
pub(crate) fn need_out(job: &Job) -> Result<()> {
    if job.out.is_none() {
        bail!("a picture needs OUT.png (or `out` in each --jobs entry)");
    }
    Ok(())
}
