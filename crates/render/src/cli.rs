//! `render`'s flags, and drawing them in this process. Every flag is also a key of a `--jobs`
//! entry, spelled the same; a key a job leaves out takes the flag's value.

use crate::Renderer;
use crate::job::{Clip, Framing, Job, Pair, Pixel, Ray, Section, Sphere, Vec3};
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::Scene;
use serde_json::{Value, json};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

/// Draw a scene: OUT.png and the flags that say what to draw and how.
#[derive(clap::Args, Debug, Clone, Default)]
pub struct RenderArgs {
    /// The PNG written. With --views or --orbit, each shot is written beside it as
    /// `<out>.<view>.png`.
    #[arg(value_name = "OUT.png")]
    pub out: Option<PathBuf>,
    /// A JSON array of jobs, or `-` for standard input. Each job's keys are these flags' names;
    /// a key a job leaves out takes the flag's value.
    #[arg(long, value_name = "FILE|-")]
    pub jobs: Option<String>,
    /// Every body name and its box, without drawing.
    #[arg(long)]
    pub list: bool,
    /// Join two PNGs side by side at one scale, unresized. Needs no scene.
    #[arg(long, num_args = 3, value_names = ["OUT", "LEFT", "RIGHT"])]
    pub twin: Vec<PathBuf>,

    /// The look: framed on the solid set, a hue per body, legend, labels, grid, scale bar, 1400x1100.
    #[arg(long)]
    pub look: bool,
    /// A body and its neighbourhood: every body whose box comes within --within mm, ranked, the
    /// body itself in amber.
    #[arg(long, value_name = "BODY")]
    pub near: Option<String>,
    /// How far --near reaches, in mm. Default 25.
    #[arg(long, value_name = "MM")]
    pub within: Option<f64>,
    /// `A,B`: two bodies, each framed on itself at one shared span, joined side by side.
    #[arg(long, value_name = "A,B")]
    pub vs: Option<String>,

    /// right, left, front, back, top, bottom or iso (+Z up, -Y front).
    #[arg(long)]
    pub view: Option<String>,
    /// Several views, comma-separated, each written as `<out>.<view>.png`.
    #[arg(long, value_delimiter = ',')]
    pub views: Vec<String>,
    /// `a:from,to,step[,elev]`: a sweep about x, y or z, a frame per step as `<out>.<a><deg>.png`.
    #[arg(long, allow_hyphen_values = true)]
    pub orbit: Vec<String>,
    /// Camera direction from the target, `x,y,z`. Default 1,-1,1, or the view's.
    #[arg(long, allow_hyphen_values = true)]
    pub cam: Option<String>,
    /// Camera up, `x,y,z`. Default 0,0,1, or the view's.
    #[arg(long, allow_hyphen_values = true)]
    pub up: Option<String>,
    /// Look-at point, `x,y,z` in mm. Default: the centre of the framed box.
    #[arg(long, allow_hyphen_values = true)]
    pub target: Option<String>,
    /// Camera distance in radii of the framed box.
    #[arg(long)]
    pub zoom: Option<f64>,
    /// Orthographic half-height in mm; implies --ortho.
    #[arg(long)]
    pub span: Option<f64>,
    /// Camera distance from the target in mm, overriding --zoom.
    #[arg(long)]
    pub distance: Option<f64>,
    /// An orthographic camera.
    #[arg(long)]
    pub ortho: bool,
    /// `posed` (off the whole model) or `look` (off the solid set). Default posed, look with --look.
    #[arg(long, value_parser = ["posed", "look"])]
    pub frame: Option<String>,
    /// The orthographic frame's margin over the framed radius.
    #[arg(long)]
    pub margin: Option<f64>,
    /// `x,y,z:r`: the sphere the depth planes fit, for pictures that must share them.
    #[arg(long, allow_hyphen_values = true)]
    pub depth: Option<String>,

    /// `WxH` pixels. Default 1600x1200, or 1400x1100 with --look.
    #[arg(long)]
    pub size: Option<String>,
    /// Background colour. Default #1a1a2e.
    #[arg(long)]
    pub bg: Option<String>,
    /// A real alpha channel instead of the background.
    #[arg(long)]
    pub transparent: bool,
    /// Trim to the background and fit the long side inside 1600 px.
    #[arg(long)]
    pub trim: bool,
    /// No contact shadow.
    #[arg(long)]
    pub no_ground: bool,
    /// No distance fade.
    #[arg(long)]
    pub no_fog: bool,

    /// Opaque surfaces, which are also the default.
    #[arg(long)]
    pub solid: bool,
    /// Bodies drawn solid; the rest take --context. Comma-separated `*` globs.
    #[arg(long, value_delimiter = ',')]
    pub only: Vec<String>,
    /// X-ray: faint faces and feature edges. `*` is the whole model.
    #[arg(long, value_delimiter = ',')]
    pub xray: Vec<String>,
    /// Feature edges alone, faint.
    #[arg(long, value_delimiter = ',')]
    pub ghost: Vec<String>,
    /// A faint shell, no edges.
    #[arg(long, value_delimiter = ',')]
    pub shell: Vec<String>,
    /// Removed from the picture; still framed and shadowed.
    #[arg(long, value_delimiter = ',')]
    pub hide: Vec<String>,
    /// Drawn in the selection amber as a material.
    #[arg(long, value_delimiter = ',')]
    pub highlight: Vec<String>,
    /// The selection amber over the frame, through everything.
    #[arg(long, value_delimiter = ',')]
    pub select: Vec<String>,
    /// What unnamed bodies become once --only names a subject: ghost, hide, solid, xray,
    /// shell or drop.
    #[arg(long)]
    pub context: Option<String>,
    /// A hue for each solid body; the default with --look.
    #[arg(long)]
    pub tint: bool,
    #[arg(long)]
    pub no_tint: bool,
    /// Feature edges on the solid bodies too.
    #[arg(long)]
    pub edges: bool,
    /// The app's stage look: a slate backdrop, feature edges on, the selection in #FFB224.
    #[arg(long)]
    pub stage: bool,

    /// `a:lo,hi`: keep geometry with world a in [lo, hi], cut faces open. Repeatable.
    #[arg(long, allow_hyphen_values = true)]
    pub clip: Vec<String>,
    /// `x,y,z:nx,ny,nz`: cut away the side the normal points to, the cut filled flat.
    #[arg(long, allow_hyphen_values = true)]
    pub section: Option<String>,

    /// The legend and scale bar, and labels and grid where they default on.
    #[arg(long)]
    pub annotate: bool,
    /// Callout labels on the solid bodies (default on when --only names a subject).
    #[arg(long)]
    pub label: bool,
    #[arg(long)]
    pub no_label: bool,
    /// The millimetre grid (default on for an orthographic look).
    #[arg(long)]
    pub grid: bool,
    #[arg(long)]
    pub no_grid: bool,
    /// The legend's first line.
    #[arg(long)]
    pub title: Option<String>,
    /// A line added to the legend. Repeatable.
    #[arg(long)]
    pub caption: Vec<String>,
    /// `x,y`: a pixel to click; prints the body, point and face under it. Repeatable.
    #[arg(long)]
    pub pick: Vec<String>,
    /// `x,y,z:dx,dy,dz[,limit]`: the run to the first surface. Repeatable.
    #[arg(long, allow_hyphen_values = true)]
    pub ray: Vec<String>,
    /// `A,B`: the box gap between two bodies. Repeatable.
    #[arg(long)]
    pub gap: Vec<String>,
}

fn each<T: std::str::FromStr<Err = anyhow::Error>>(flag: &str, v: &[String]) -> Result<Vec<T>> {
    v.iter().map(|s| s.parse::<T>().with_context(|| format!("--{flag}"))).collect()
}

fn one<T: std::str::FromStr<Err = anyhow::Error>>(flag: &str, v: &Option<String>) -> Result<Option<T>> {
    v.as_deref().map(|s| s.parse::<T>().with_context(|| format!("--{flag}"))).transpose()
}

impl RenderArgs {
    /// The job the flags describe, before a `--jobs` file or a set of views fills it in.
    fn flags(&self) -> Result<Job> {
        Ok(Job {
            out: self.out.clone(),
            title: self.title.clone(),
            view: self.view.clone(),
            views: self.views.iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect(),
            orbit: self.orbit.clone(),
            cam: one::<Vec3>("cam", &self.cam)?,
            up: one::<Vec3>("up", &self.up)?,
            target: one::<Vec3>("target", &self.target)?,
            zoom: self.zoom,
            span: self.span,
            distance: self.distance,
            ortho: self.ortho,
            frame: self.frame.as_deref().map(|f| if f == "look" { Framing::Look } else { Framing::Posed }),
            margin: self.margin,
            depth: one::<Sphere>("depth", &self.depth)?,
            size: self.size.clone(),
            bg: self.bg.clone(),
            transparent: self.transparent,
            trim: self.trim,
            no_ground: self.no_ground,
            no_fog: self.no_fog,
            solid: self.solid,
            only: self.only.clone(),
            xray: self.xray.clone(),
            ghost: self.ghost.clone(),
            shell: self.shell.clone(),
            hide: self.hide.clone(),
            highlight: self.highlight.clone(),
            select: self.select.clone(),
            context: self.context.clone(),
            tint: self.tint,
            no_tint: self.no_tint,
            edges: self.edges,
            no_edges: false,
            stage: self.stage,
            materials: Vec::new(),
            moved: None,
            wipe: None,
            clip: each::<Clip>("clip", &self.clip)?,
            section: one::<Section>("section", &self.section)?,
            look: self.look,
            annotate: self.annotate,
            label: self.label,
            no_label: self.no_label,
            grid: self.grid,
            no_grid: self.no_grid,
            caption: self.caption.clone(),
            pick: each::<Pixel>("pick", &self.pick)?,
            ray: each::<Ray>("ray", &self.ray)?,
            gap: each::<Pair>("gap", &self.gap)?,
            near: self.near.clone(),
            within: self.within,
            vs: one::<Pair>("vs", &self.vs)?,
            shot: None,
        })
    }

    /// Every picture the flags and `--jobs` ask for, one job per frame: a job's `views` and
    /// `orbit` are spread into a shot each.
    pub fn jobs(&self) -> Result<Vec<Job>> {
        let base = self.flags()?;
        let jobs = match &self.jobs {
            Some(source) => {
                ensure!(self.out.is_none(), "--jobs names each picture's `out`; drop OUT.png");
                manifest(source, &base)?
            }
            None => vec![base],
        };
        let mut shots = Vec::new();
        for (i, j) in jobs.iter().enumerate() {
            j.check().with_context(|| format!("job {i}"))?;
            if self.list {
                shots.push(j.clone());
            } else {
                crate::need_out(j).with_context(|| format!("job {i}"))?;
                shots.extend(crate::job::shots(j)?);
            }
        }
        Ok(shots)
    }
}

/// A `--jobs` file's jobs, each over the job the flags describe.
fn manifest(source: &str, base: &Job) -> Result<Vec<Job>> {
    let text = if source == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s).context("read --jobs from standard input")?;
        s
    } else {
        std::fs::read_to_string(source).with_context(|| format!("read {source}"))?
    };
    jobs_over(&text, base).with_context(|| format!("--jobs {source}"))
}

/// The jobs in a JSON array, each key it gives over `base`.
pub fn jobs_over(text: &str, base: &Job) -> Result<Vec<Job>> {
    let entries: Vec<Value> = serde_json::from_str(text).context("want a JSON array of jobs")?;
    let base = serde_json::to_value(base)?;
    entries
        .into_iter()
        .enumerate()
        .map(|(i, entry)| {
            let Value::Object(keys) = entry else { bail!("job {i}: want an object") };
            let mut job = base.clone();
            for (k, v) in keys {
                job[k] = v;
            }
            serde_json::from_value(job).with_context(|| format!("job {i}"))
        })
        .collect()
}

/// Draw in this process and return the report the command line prints: `{"text": [...]}` with
/// the lines to print, and `reports`, one per picture (or the body table for `--list`, the join
/// for `--twin`). Every picture is attempted; any that fails fails the run, naming each.
pub fn run(scene: &Arc<Scene>, args: &RenderArgs) -> Result<Value> {
    if !args.twin.is_empty() {
        let [out, left, right] = [0, 1, 2].map(|i| args.twin[i].clone());
        return crate::twin(&out, &left, &right);
    }
    let jobs = args.jobs()?;
    let mut renderer = Renderer::new();
    if args.list {
        let job = jobs.first().cloned().unwrap_or_default();
        return renderer.list(scene, &job);
    }
    if let [job] = &jobs[..] {
        let report = renderer.render(scene, job)?;
        return Ok(json!({
            "digest": scene.digest,
            "adapter": renderer.adapter(),
            "text": report["text"].clone(),
            "reports": [report],
        }));
    }
    let (mut reports, mut text, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for job in &jobs {
        match renderer.render(scene, job) {
            Ok(report) => {
                text.extend(report["text"].as_array().cloned().unwrap_or_default());
                reports.push(report);
            }
            Err(e) => failed.push(format!("{}: {e:#}", crate::what(job))),
        }
    }
    if !failed.is_empty() {
        let wrote: Vec<&str> = reports.iter().filter_map(|r| r["out"].as_str()).collect();
        bail!(
            "{} of {} pictures failed:\n{}{}",
            failed.len(),
            jobs.len(),
            failed.join("\n"),
            if wrote.is_empty() { String::new() } else { format!("\nwrote: {}", wrote.join(" ")) }
        );
    }
    Ok(json!({
        "digest": scene.digest,
        "adapter": renderer.adapter(),
        "text": text,
        "reports": reports,
    }))
}
