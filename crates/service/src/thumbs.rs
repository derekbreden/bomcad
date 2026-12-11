//! Thumbnails: PNGs in the cache, keyed by the model file's digest, the solids drawn, the size
//! and the look, drawn one at a time on a low-priority thread on the engine's stage
//! (`bomcad_render::thumb`), so a file a view already shows is not read again.
use crate::{digests::Digests, scenes::Scenes};
use anyhow::{Result, anyhow};
use bomcad_render::model::Stage;
use bomcad_scene::{Units, Up};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{Sender, channel},
    },
};

/// Changes whenever thumbnails are drawn differently, so old ones are not reused.
const LOOK: &str = "thumb-5 transparent stage ortho cam 1,-1.25,0.8 framed on every vertex, vertex colours";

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
    /// How many thumbnails this engine has drawn.
    drawn: Arc<AtomicU64>,
}

fn drawn_key(digest: &str, solids: &[String]) -> String {
    format!("{digest}|{}", solids.join(","))
}

impl Thumbs {
    pub fn new(cache_dir: &Path, digests: Arc<Digests>) -> Thumbs {
        let dir = cache_dir.join("thumbs");
        let known = std::fs::read(dir.join("drawn.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Thumbs { dir, digests, known: Mutex::new(known), worker: Mutex::new(None), drawn: Arc::default() }
    }

    /// How many thumbnails this engine has drawn, rather than found in the cache.
    pub fn drawn(&self) -> u64 {
        self.drawn.load(Ordering::Relaxed)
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
        let stage = scenes.stage();
        let drawn = self.drawn.clone();
        std::thread::Builder::new().name("bomcad-thumbs".into()).spawn(move || {
            crate::lower_priority();
            for job in jobs {
                let result = draw_one(&stage, &job, &drawn);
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

fn draw_one(stage: &Arc<Stage>, job: &Job, drawn: &AtomicU64) -> Result<()> {
    // A request that waited behind another for the same picture finds it drawn.
    if job.out.is_file() {
        return Ok(());
    }
    let framed = |name: &str| job.solids.is_empty() || job.solids.iter().any(|g| bomcad_project::glob(g, name));
    let (w, h) = job.size;
    let png = bomcad_render::thumb::draw(stage, &job.scene, job.options, &job.solids, &framed, w, h)?;
    let partial = job.out.with_extension("partial.png");
    std::fs::write(&partial, png)?;
    std::fs::rename(&partial, &job.out)?;
    drawn.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_render::image::Image;
    use bomcad_render::viewport::{Emit, Show, Viewport};
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    fn example(path: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(path)
    }

    /// A drawer over a cache of its own, and the engine's scenes and stage.
    fn drawer(name: &str) -> (Thumbs, Arc<Scenes>) {
        let cache = std::env::temp_dir().join(format!("bomcad-thumbs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        std::fs::create_dir_all(&cache).unwrap();
        (Thumbs::new(&cache, Arc::new(Digests::new(cache.join("digests.json")))), Arc::new(Scenes::new(64).unwrap()))
    }

    /// The picture the command line's renderer draws of the same thumbnail from the file read
    /// whole: the same look, camera and framing, through the job path.
    fn rendered(path: &Path, solids: &[String], w: u32, h: u32) -> Image {
        let scene = Arc::new(bomcad_io::load(path, &Default::default()).unwrap());
        let framed = |name: &str| solids.is_empty() || solids.iter().any(|g| bomcad_project::glob(g, name));
        let points = scene.solids.iter().filter(|s| framed(&s.name)).flat_map(|s| &s.positions).map(|p| p.map(f64::from));
        let thumb = bomcad_render::thumb::CAMERA;
        let (target, span) = bomcad_render::camera::ortho_fit(points, thumb, bomcad_render::thumb::UP, w, h, bomcad_render::thumb::MARGIN).unwrap();
        let out = std::env::temp_dir().join(format!("bomcad-thumb-job-{}-{w}.png", std::process::id()));
        let mut job = json!({
            "size": format!("{w}x{h}"), "transparent": true, "stage": true, "no-ground": true,
            "cam": thumb, "up": [0.0, 0.0, 1.0], "frame": "look", "ortho": true, "target": target, "span": span, "out": out,
        });
        if !solids.is_empty() {
            job["only"] = json!(solids);
            job["context"] = json!("drop");
        }
        bomcad_render::Renderer::new().render(&scene, &serde_json::from_value(job).unwrap()).unwrap();
        bomcad_render::image::read_png(&out).unwrap()
    }

    /// How many pixels differ by more than 2 in any channel, alpha included.
    fn differing(a: &Image, b: &Image) -> usize {
        assert_eq!((a.width, a.height), (b.width, b.height));
        a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).filter(|(p, q)| (0..4).any(|k| p[k].abs_diff(q[k]) > 2)).count()
    }

    #[test]
    fn a_thumbnail_drawn_on_the_stage_is_clear_at_its_border_and_matches_the_renderers_picture() {
        let (thumbs, scenes) = drawer("look");
        for (file, solids) in [("bracket/bracket.mesh", vec![]), ("scenes/tube-collar.mesh", vec![]), ("bracket/bracket.mesh", vec!["motor".to_owned()])] {
            let path = example(file);
            let png = thumbs.draw(&scenes, &path, None, None, &solids, 320).unwrap();
            let live = bomcad_render::image::read_png(&png).unwrap();
            assert_eq!((live.width, live.height), (320, 240));
            let (w, h) = (live.width as usize, live.height as usize);
            let alpha = |x: usize, y: usize| live.rgba[(y * w + x) * 4 + 3];
            let border = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)]));
            assert!(border.into_iter().all(|(x, y)| alpha(x, y) == 0), "{file} {solids:?}: the frame's edge is clear");
            assert!(live.rgba.chunks_exact(4).filter(|p| p[3] == 255).count() > w * h / 10, "{file} {solids:?}: the model fills the frame");
            let differ = differing(&live, &rendered(&path, &solids, 320, 240));
            assert!(differ * 1000 < w * h, "{file} {solids:?}: {differ} of {} pixels differ by more than 2", w * h);
        }
    }

    #[test]
    fn two_requests_for_one_thumbnail_draw_it_once() {
        let (thumbs, scenes) = drawer("once");
        let path = example("bracket/bracket.mesh");
        let (a, b) = std::thread::scope(|s| {
            let a = s.spawn(|| thumbs.draw(&scenes, &path, None, None, &[], 200).unwrap());
            let b = s.spawn(|| thumbs.draw(&scenes, &path, None, None, &[], 200).unwrap());
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!(a, b);
        assert_eq!(thumbs.drawn(), 1);
        thumbs.draw(&scenes, &path, None, None, &[], 200).unwrap();
        assert_eq!(thumbs.drawn(), 1, "a third request finds it in the cache");
    }

    #[test]
    fn a_thumbnail_of_a_model_a_view_shows_draws_from_that_views_model() {
        let (thumbs, scenes) = drawer("shared");
        let path = example("bracket/bracket.mesh");
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let into = heard.clone();
        let emit: Emit = Arc::new(move |e| into.lock().unwrap().push(e));
        let view = Viewport::new(scenes.stage(), None, emit);
        view.resize(400, 300, 1.0);
        view.show(Show { path: path.clone(), options: Default::default(), view: json!({}), solids: Vec::new(), keep_camera: false, label: String::new() });
        let start = Instant::now();
        while !heard.lock().unwrap().iter().any(|e| e["event"] == "view.loaded") {
            assert!(start.elapsed() < Duration::from_secs(60), "the bracket did not load");
            std::thread::sleep(Duration::from_millis(5));
        }
        let models = || scenes.stage().status()["models"].as_array().unwrap().len();
        assert_eq!(models(), 1);
        thumbs.draw(&scenes, &path, None, None, &[], 240).unwrap();
        assert_eq!(thumbs.drawn(), 1);
        assert_eq!(models(), 1, "the thumbnail drew from the model the view holds");
        assert_eq!(scenes.stage().status()["models"][0]["views"], 1, "and left it to the view");
    }
}
