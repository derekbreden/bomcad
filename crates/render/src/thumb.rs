//! Thumbnails: a file's solids drawn on an off-screen stage, seen from one direction through an
//! orthographic camera framed on every vertex drawn, with feature edges, no contact shadow and
//! no background. The model is the stage's, so a file a view already shows is not read again,
//! and a large one no view shows is let go once its thumbnail is drawn.

use crate::camera::{Axes, Extent};
use crate::gpu::{Layer, LayerKit, Phase};
use crate::job::{Framing, Job, Vec3};
use crate::model::Stage;
use crate::viewport::{Emit, Show, Viewport};
use anyhow::{Context, Result, bail};
use bomcad_io::LoadOptions;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// The direction every thumbnail is seen from.
pub const CAMERA: [f64; 3] = [1.0, -1.25, 0.8];
/// The thumbnail camera's up.
pub const UP: [f64; 3] = [0.0, 0.0, 1.0];
/// How far past the drawn solids' own extent a thumbnail reaches, at its tighter pair of edges.
pub const MARGIN: f64 = 1.04;
/// The longest a file may take to load before its thumbnail is given up.
const LOADING: Duration = Duration::from_secs(600);

/// The axes a thumbnail lays points out on.
pub fn axes() -> Axes {
    Axes::new(CAMERA, UP)
}

/// The thumbnail's look over the stage's job: the command line's picture rather than the app's
/// stage, and the frame once the solids' extent is known.
#[derive(Default)]
struct Look {
    frame: Mutex<Option<([f64; 3], f64)>>,
}

impl Layer for Look {
    fn draw(&self, _: Phase, _: &mut wgpu::RenderPass<'_>, _: &LayerKit) {}

    fn adjust(&self, job: &mut Job) {
        job.stage = false;
        job.transparent = true;
        job.edges = true;
        job.no_ground = true;
        job.ortho = true;
        job.frame = Some(Framing::Look);
        if let Some((target, span)) = *self.frame.lock().unwrap_or_else(|e| e.into_inner()) {
            job.target = Some(Vec3(target));
            job.span = Some(span);
        }
    }
}

/// A PNG of `width × height` of the solids `solids` (globs over body names; empty for all) of the
/// file at `path`, framed on every vertex of the solids whose names `drawn` takes.
pub fn draw(
    stage: &Arc<Stage>,
    path: &Path,
    options: LoadOptions,
    solids: &[String],
    drawn: &dyn Fn(&str) -> bool,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    let (sender, events) = mpsc::channel::<Value>();
    let sender = Mutex::new(sender);
    let emit: Emit = Arc::new(move |event| {
        let _ = sender.lock().unwrap_or_else(|e| e.into_inner()).send(event);
    });
    let viewport = Viewport::new(stage.clone(), None, emit);
    viewport.resize(width, height, 1.0);
    let look = Arc::new(Look::default());
    viewport.set_layers(vec![look.clone()]);
    viewport.show(Show {
        path: path.to_owned(),
        options,
        view: json!({"cam": CAMERA, "up": UP}),
        solids: solids.to_vec(),
        keep_camera: false,
        label: String::new(),
    });
    let deadline = Instant::now() + LOADING;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| anyhow::anyhow!("{} did not finish loading within {} s", path.display(), LOADING.as_secs()))?;
        match event["event"].as_str() {
            Some("view.loaded") => break,
            Some("view.failed") => bail!("{}", event["error"]["message"].as_str().unwrap_or("the file could not be shown")),
            _ => {}
        }
    }
    let model = viewport.model().context("the stage let the model go")?;
    let seen: Extent = model.seen(drawn);
    let png = axes().fit(&seen, width, height, MARGIN).context("nothing to draw: the solids hold no points").and_then(|frame| {
        *look.frame.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame);
        viewport.png(width, height)
    });
    drop(viewport);
    stage.release(model);
    png
}
