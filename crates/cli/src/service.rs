//! Answers one request. The resident daemon and an in-process call share this code.
//!
//! A request is one JSON object: `op`, and for a scene question `scene` (an absolute path) with
//! optional `units` and `up`, plus the question's own fields.
use crate::{check, project};
use anyhow::{Context, Result, anyhow, ensure};
use bomcad_query::{Prepared, Query};
use bomcad_scene::Scene;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

/// Everything that identifies a file's bytes on disk without reading them.
fn signature(path: &Path) -> Result<[i64; 7]> {
    let m = path
        .metadata()
        .with_context(|| format!("scene not found: {}", path.display()))?;
    Ok([
        m.dev() as i64,
        m.ino() as i64,
        m.len() as i64,
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    ])
}

struct Resident {
    prepared: Arc<Prepared>,
    used: u64,
}

/// The solids of a file a question needs, chosen from the file's names: `None` for all.
pub type Need = Box<dyn Fn(&[String]) -> Result<Option<Vec<usize>>>>;

/// A file's names, read from its header alone.
struct Names {
    stamp: [i64; 7],
    digest: String,
    names: Arc<Vec<String>>,
}

/// Decoded scenes held in memory, addressed by digest, reading options and (for a question
/// that names its solids) the solids read, and found again by path through each file's
/// signature. The least recently used goes first past the budget.
pub struct Store {
    paths: BTreeMap<(PathBuf, String), ([i64; 7], String)>,
    outlines: BTreeMap<(PathBuf, String), Names>,
    resident: BTreeMap<String, Resident>,
    tick: u64,
    budget: u64,
    pub loads: u64,
}

impl Store {
    pub fn new(budget_mb: u64) -> Result<Store> {
        Ok(Store {
            paths: BTreeMap::new(),
            outlines: BTreeMap::new(),
            resident: BTreeMap::new(),
            tick: 0,
            budget: budget_mb
                .checked_mul(1024 * 1024)
                .context("cache budget overflow")?,
            loads: 0,
        })
    }

    pub fn status(&self) -> Value {
        json!({"resident_scenes": self.resident.len(), "scene_loads": self.loads, "cache_budget_bytes": self.budget,
            "estimated_resident_bytes": self.held(),
            "scenes": self.resident.iter().map(|(k, r)| json!({"key": k, "solids": r.prepared.scene().solids.len(),
                "estimated_bytes": r.prepared.memory_estimate()})).collect::<Vec<_>>()})
    }

    fn held(&self) -> u64 {
        self.resident
            .values()
            .map(|r| r.prepared.memory_estimate())
            .sum()
    }

    /// Let go of the least recently used scenes until the rest fit, keeping `keep`.
    pub fn evict(&mut self, keep: Option<&str>) {
        while self.held() > self.budget {
            let oldest = self
                .resident
                .iter()
                .filter(|(k, _)| Some(k.as_str()) != keep)
                .min_by_key(|(_, r)| r.used)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => {
                    self.resident.remove(&key);
                }
                None => break,
            }
        }
    }

    fn hold(&mut self, key: &str) -> Option<Arc<Prepared>> {
        let held = self.resident.get_mut(key)?;
        held.used = self.tick;
        Some(held.prepared.clone())
    }

    fn keep(&mut self, key: String, prepared: Arc<Prepared>) -> (Arc<Prepared>, String, bool) {
        self.loads += 1;
        self.resident.insert(
            key.clone(),
            Resident {
                prepared: prepared.clone(),
                used: self.tick,
            },
        );
        self.evict(Some(&key));
        (prepared, key, false)
    }

    /// The prepared scene at `path`, read once and kept while the file is unchanged. With a
    /// `need`, a flat scene file is read only for the solids the question names, unless the
    /// whole scene is already held.
    pub fn load(
        &mut self,
        path: &Path,
        options: &bomcad_io::LoadOptions,
        need: Option<Need>,
    ) -> Result<(Arc<Prepared>, String, bool)> {
        self.tick += 1;
        let reading = format!(
            "{}|{}",
            options.units.map_or("-", |u| u.name()),
            options.up.map_or("-", project::up_name)
        );
        let slot = (path.to_path_buf(), reading.clone());
        let before = signature(path)?;
        if let Some((stamp, key)) = self.paths.get(&slot).cloned() {
            if stamp == before {
                if let Some(prepared) = self.hold(&key) {
                    return Ok((prepared, key, true));
                }
            }
        }
        let selective =
            need.is_some() && bomcad_io::format_of(path) == Some(bomcad_scene::Format::Payload);
        if let (true, Some(need)) = (selective, need) {
            if self.outlines.get(&slot).is_none_or(|o| o.stamp != before) {
                let outline = bomcad_io::outline(path, options)?;
                ensure!(
                    before == signature(path)?,
                    "{} changed while it was read; ask again",
                    path.display()
                );
                self.outlines.insert(
                    slot.clone(),
                    Names {
                        stamp: before,
                        digest: outline.digest,
                        names: Arc::new(outline.names),
                    },
                );
            }
            let outline = &self.outlines[&slot];
            let (digest, names) = (outline.digest.clone(), outline.names.clone());
            let whole = format!("{digest}|{reading}");
            if let Some(prepared) = self.hold(&whole) {
                self.paths.insert(slot, (before, whole.clone()));
                return Ok((prepared, whole, true));
            }
            if let Some(mut keep) = need(&names)? {
                keep.sort_unstable();
                keep.dedup();
                if keep.len() < names.len() {
                    let key = format!(
                        "{whole}|{}",
                        keep.iter()
                            .map(|i| format!("#{i}"))
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                    if let Some(prepared) = self.hold(&key) {
                        return Ok((prepared, key, true));
                    }
                    let scene = bomcad_io::load_selected(path, options, &keep)?;
                    ensure!(
                        before == signature(path)?,
                        "{} changed while it was read; ask again",
                        path.display()
                    );
                    ensure!(
                        scene.digest == digest,
                        "{} changed while it was read; ask again",
                        path.display()
                    );
                    let prepared =
                        Arc::new(Prepared::partial(Arc::new(scene), &keep, names.to_vec())?);
                    return Ok(self.keep(key, prepared));
                }
            }
        }
        let scene: Scene = bomcad_io::load(path, options)?;
        ensure!(
            before == signature(path)?,
            "{} changed while it was read; ask again",
            path.display()
        );
        let key = format!("{}|{reading}", scene.digest);
        self.paths.insert(slot, (before, key.clone()));
        if let Some(prepared) = self.hold(&key) {
            return Ok((prepared, key, true));
        }
        Ok(self.keep(key, Arc::new(Prepared::new(Arc::new(scene)))))
    }
}

/// The solids a question names, when it names them; `None` when it needs the whole scene.
pub fn need(request: &Value) -> Option<Need> {
    let text = |key: &str| request[key].as_str().map(str::to_owned);
    let pattern = text("pattern").unwrap_or_default();
    let selectors: Vec<String> = match request["op"].as_str()? {
        "where" if pattern.contains("::") => {
            return Some(Box::new(move |names| {
                Ok(bomcad_query::features_bodies(names, &pattern))
            }));
        }
        "where" if !pattern.is_empty() => {
            return Some(Box::new(move |names| {
                Ok(Some(bomcad_query::matching(names, &pattern)))
            }));
        }
        "features" => {
            return Some(Box::new(move |names| {
                Ok(bomcad_query::features_bodies(names, &pattern))
            }));
        }
        "gap" | "overlap" => vec![text("a")?, text("b")?],
        "section" => vec![text("part")?],
        "ray" => vec![text("part")?],
        "move" => vec![text("part")?, text("against")?],
        _ => return None,
    };
    Some(Box::new(move |names| {
        selectors
            .iter()
            .map(|s| {
                bomcad_query::only(
                    names,
                    s.split_once("::").map_or(s.as_str(), |(body, _)| body),
                )
            })
            .collect::<Result<Vec<_>>>()
            .map(Some)
    }))
}

/// The reading options and path a request names.
pub fn scene_of(request: &Value) -> Result<(PathBuf, bomcad_io::LoadOptions)> {
    let path = request["scene"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("this request needs a scene")?;
    let path = PathBuf::from(path);
    ensure!(
        path.is_absolute(),
        "a service request names its scene by absolute path, not {}",
        path.display()
    );
    let units = request["units"]
        .as_str()
        .map(project::parse_units)
        .transpose()?;
    let up = request["up"].as_str().map(project::parse_up).transpose()?;
    Ok((path, bomcad_io::LoadOptions { units, up }))
}

pub struct Service {
    pub store: Store,
    pub build_id: String,
    pub configuration: Value,
    renderer: Option<bomcad_render::Renderer>,
}

/// What a scene request reads besides its question.
const SCENE_FIELDS: [&str; 3] = ["scene", "units", "up"];

impl Service {
    pub fn new(cache_mb: u64, build_id: String, configuration: Value) -> Result<Service> {
        Ok(Service {
            store: Store::new(cache_mb)?,
            build_id,
            configuration,
            renderer: None,
        })
    }

    fn identity(&self) -> Value {
        json!({"build_id": self.build_id, "pid": std::process::id(), "protocol": 1, "configuration": self.configuration})
    }

    /// Answer one request; the result, or the error to report.
    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().context("a request needs an op")?;
        match op {
            "ping" => return Ok(self.identity()),
            "status" => {
                let mut out = self.identity();
                out["cache"] = self.store.status();
                out["render"] = self.render_status();
                return Ok(out);
            }
            "shutdown" => return Ok(json!({"stopping": true})),
            _ => (),
        }
        let started = Instant::now();
        let (path, options) = scene_of(request)?;
        let (prepared, key, resident) = self.store.load(&path, &options, need(request))?;
        let load_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut result = match op {
            "info" => info(prepared.scene()),
            "check" => {
                let rules: Vec<check::Rule> =
                    serde_json::from_value(request["rules"].clone()).context("check rules")?;
                check::evaluate(&prepared, &rules)
            }
            "render" | "list" => self.render(op, prepared.scene(), request)?,
            _ => {
                let mut fields = request
                    .as_object()
                    .cloned()
                    .context("a request is a JSON object")?;
                for key in SCENE_FIELDS {
                    fields.remove(key);
                }
                let query: Query = serde_json::from_value(Value::Object(fields))
                    .map_err(|e| anyhow!("{op}: {e}"))?;
                bomcad_query::answer(&prepared, &query)?
            }
        };
        self.store.evict(Some(&key));
        if let Some(object) = result.as_object_mut() {
            object.insert("scene".into(), json!(path));
            object.insert("load_ms".into(), json!(load_ms));
            object.insert("resident".into(), json!(resident));
        }
        Ok(result)
    }

    fn render_status(&self) -> Value {
        match &self.renderer {
            Some(renderer) => renderer.status(),
            None => json!({"warm": false}),
        }
    }

    fn render(&mut self, op: &str, scene: &Arc<Scene>, request: &Value) -> Result<Value> {
        let job: bomcad_render::job::Job =
            serde_json::from_value(request["job"].clone()).context("render job")?;
        let renderer = self
            .renderer
            .get_or_insert_with(bomcad_render::Renderer::new);
        if op == "list" {
            renderer.list(scene, &job)
        } else {
            renderer.render(scene, &job)
        }
    }
}

/// What the file is and holds.
pub fn info(scene: &Scene) -> Value {
    json!({"digest": scene.digest, "format": scene.format.name(), "file_units": scene.units.name(),
        "file_up": project::up_name(scene.up), "units": "mm", "frame": "world millimetres, +Z up",
        "solids": scene.solids.len(), "triangles": scene.triangle_count(),
        "features": scene.solids.iter().map(|s| s.features.len()).sum::<usize>(),
        "bounds_mm": scene.bounds(), "meta": scene.meta})
}

/// Wrap a result the way every command prints it.
pub fn reply(result: Result<Value>, started: Instant) -> Value {
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(result) => json!({"ok": true, "elapsed_ms": elapsed_ms, "result": result}),
        Err(e) => json!({"ok": false, "elapsed_ms": elapsed_ms, "error": format!("{e:#}")}),
    }
}
