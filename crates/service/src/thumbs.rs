//! Thumbnails: PNGs in the cache, keyed by the model file's digest, the solids drawn, the size
//! and the look, drawn one at a time on a low-priority thread through the renderer.
use crate::{digests::Digests, scenes::Scenes};
use anyhow::{Context, Result, anyhow};
use bomcad_scene::{Units, Up};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Sender, channel},
    },
};

/// Changes whenever thumbnails are drawn differently, so old ones are not reused.
const LOOK: &str = "thumb-3 transparent edges ortho cam 1,-1.25,0.8 framed on every vertex";

/// The camera direction every thumbnail is drawn from.
pub const CAMERA: [f64; 3] = [1.0, -1.25, 0.8];

/// How far past the drawn solids' own extent a thumbnail reaches, at its tighter pair of edges.
pub const MARGIN: f64 = 1.04;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Known {
    /// Digest and solids → the PNG drawn last.
    drawn: BTreeMap<String, String>,
}

struct Job {
    scene: PathBuf,
    options: bomcad_io::LoadOptions,
    solids: Vec<String>,
    size: (u32, u32),
    out: PathBuf,
    done: Sender<Result<()>>,
}

pub struct Thumbs {
    dir: PathBuf,
    digests: Arc<Digests>,
    known: Mutex<Known>,
    worker: Mutex<Option<Sender<Job>>>,
}

fn drawn_key(digest: &str, solids: &[String]) -> String {
    format!("{digest}|{}", solids.join(","))
}

impl Thumbs {
    pub fn new(cache_dir: &Path, digests: Arc<Digests>) -> Thumbs {
        let dir = cache_dir.join("thumbs");
        let known = std::fs::read(dir.join("drawn.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Thumbs { dir, digests, known: Mutex::new(known), worker: Mutex::new(None) }
    }

    fn save(&self, known: &Known) {
        let _ = std::fs::create_dir_all(&self.dir);
        let _ = std::fs::write(self.dir.join("drawn.json"), serde_json::to_vec(known).unwrap_or_default());
    }

    /// The thumbnail already drawn for these solids of this file as it is now, if any. Reads no file.
    pub fn known(&self, path: &Path, solids: &[String]) -> Option<PathBuf> {
        let digest = self.digests.known(path)?;
        let known = self.known.lock().ok()?;
        let png = PathBuf::from(known.drawn.get(&drawn_key(&digest, solids))?);
        png.is_file().then_some(png)
    }

    fn worker(&self, scenes: &Arc<Scenes>) -> Result<Sender<Job>> {
        let mut worker = self.worker.lock().map_err(|_| anyhow!("the thumbnail drawer stopped"))?;
        if let Some(sender) = worker.as_ref() {
            return Ok(sender.clone());
        }
        let (sender, jobs) = channel::<Job>();
        let scenes = scenes.clone();
        std::thread::Builder::new().name("bomcad-thumbs".into()).spawn(move || {
            crate::lower_priority();
            for job in jobs {
                let result = draw_one(&scenes, &job);
                let _ = job.done.send(result);
            }
        })?;
        *worker = Some(sender.clone());
        Ok(sender)
    }

    /// The thumbnail of `solids` (globs; empty for all) of a model file, `px` on its long side,
    /// drawn now when it is not in the cache.
    pub fn draw(&self, scenes: &Arc<Scenes>, path: &Path, units: Option<Units>, up: Option<Up>, solids: &[String], px: u32) -> Result<PathBuf> {
        let digest = self.digests.of(path)?;
        let reading = format!("{}|{}", units.map_or("-", |u| u.name()), up.map_or("-", bomcad_project::config::up_name));
        let key = format!("{:x}", Sha256::digest(format!("{digest}|{reading}|{}|{px}|{LOOK}", solids.join(",")).as_bytes()));
        let out = self.dir.join(format!("{}.png", &key[..32]));
        if !out.is_file() {
            std::fs::create_dir_all(&self.dir)?;
            let (done, wait) = channel();
            let job = Job { scene: path.to_owned(), options: bomcad_io::LoadOptions { units, up }, solids: solids.to_vec(), size: (px, (px * 3 / 4).max(1)), out: out.clone(), done };
            self.worker(scenes)?.send(job).map_err(|_| anyhow!("the thumbnail drawer stopped"))?;
            wait.recv().map_err(|_| anyhow!("the thumbnail drawer stopped"))??;
        }
        let mut known = self.known.lock().map_err(|_| anyhow!("the thumbnail index stopped"))?;
        known.drawn.insert(drawn_key(&digest, solids), out.to_string_lossy().into_owned());
        self.save(&known);
        Ok(out)
    }
}

fn draw_one(scenes: &Arc<Scenes>, job: &Job) -> Result<()> {
    let (prepared, _, _) = scenes.load(&job.scene, &job.options, None)?;
    let scene = prepared.scene().clone();
    let drawn = |name: &str| job.solids.is_empty() || job.solids.iter().any(|g| bomcad_project::glob(g, name));
    let points = scene.solids.iter().filter(|s| drawn(&s.name)).flat_map(|s| &s.positions).map(|p| p.map(f64::from));
    let (w, h) = job.size;
    let (target, span) = bomcad_render::camera::ortho_fit(points, CAMERA, [0.0, 0.0, 1.0], w, h, MARGIN).context("nothing to draw: the solids hold no points")?;
    let mut spec = serde_json::json!({
        "size": format!("{w}x{h}"),
        "transparent": true,
        "edges": true,
        "no-ground": true,
        "cam": CAMERA,
        "up": [0.0, 0.0, 1.0],
        "frame": "look",
        "ortho": true,
        "target": target,
        "span": span,
    });
    if !job.solids.is_empty() {
        spec["only"] = serde_json::json!(job.solids);
        spec["context"] = serde_json::json!("drop");
    }
    let partial = job.out.with_extension("partial.png");
    spec["out"] = serde_json::json!(partial);
    let render: bomcad_render::job::Job = serde_json::from_value(spec).context("thumbnail job")?;
    scenes.draw(false, &scene, &render)?;
    std::fs::rename(&partial, &job.out)?;
    Ok(())
}
