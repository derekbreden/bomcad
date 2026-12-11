//! `versions.list` and `compare.summary`, what a view of an earlier version resolves to, and the
//! comparisons a stage draws: each kept in the cache by the two versions' digests, so a second
//! look is drawn at once.
use crate::history::{Held, PREFIX};
use crate::parts::{code, row, timed};
use crate::{Failure, Reply, Request, SceneFile, Service, StageSpec, bad, not_found, views};
use anyhow::Context;
use bomcad_compare::{Change, Summary};
use bomcad_project::Project;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// How many comparisons are held in memory, and kept in the cache.
const HELD: usize = 4;
const KEPT: usize = 12;

/// A comparison of a model file's earlier version with the file as it is now.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Compared {
    /// The earlier version's digest, and when the engine first read it.
    pub before: String,
    pub seen: f64,
    pub after: String,
    /// The scene a stage draws the comparison from (`bomcad_compare`'s compare scene), and the
    /// digest of its bytes.
    pub scene: PathBuf,
    #[serde(default)]
    pub scene_digest: String,
    pub summary: Summary,
    /// The solids compared, and how long reading both versions and comparing them took, ms.
    pub computed: usize,
    pub ms: f64,
}

/// Comparisons held, and one lock per comparison being made.
#[derive(Default)]
pub(crate) struct Comparisons {
    held: Mutex<Vec<(String, Arc<Compared>)>>,
    making: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

impl Service {
    /// The version `was` (`previous`, or a digest's first digits) names of the model file at
    /// `path` in the project at `root`, when the engine keeps it.
    pub fn held_version(&self, root: &Path, path: &Path, was: &str) -> Option<Held> {
        self.inner.history.find(root, path, was)
    }

    /// `scene` as it is now compared with its version `was`, made now unless already kept.
    pub fn comparison(&self, root: &Path, scene: &SceneFile, was: &str) -> Result<Arc<Compared>, Failure> {
        self.comparison_with(root, scene, was, &mut |_, _| true)
    }

    /// [`Service::comparison`], telling `progress` how many solids are done of how many while
    /// it is made; `progress` answering false stops it.
    pub fn comparison_with(&self, root: &Path, scene: &SceneFile, was: &str, progress: &mut dyn FnMut(usize, usize) -> bool) -> Result<Arc<Compared>, Failure> {
        let before = self.held_version(root, &scene.path, was).ok_or_else(|| missing(&scene.path, root))?;
        let after = self.inner.digests.of(&scene.path).map_err(|e| Failure::new("unreadable", format!("{e:#}")))?;
        let reading = crate::store::reading(&bomcad_io::LoadOptions { units: scene.units, up: scene.up });
        let key = format!("{:x}", Sha256::digest(format!("{}|{after}|{reading}|{}", before.version.digest, bomcad_compare::VERSION).as_bytes()))[..32].to_owned();
        let comparisons = &self.inner.comparisons;
        if let Some(found) = comparisons.held.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key) {
            return Ok(found.1.clone());
        }
        let turn = {
            let mut making = comparisons.making.lock().unwrap_or_else(|e| e.into_inner());
            making.retain(|_, t| Arc::strong_count(t) > 1);
            making.entry(key.clone()).or_default().clone()
        };
        let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = comparisons.held.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key) {
            return Ok(found.1.clone());
        }
        let dir = self.cache_dir().join("history").join("compare");
        let kept: Option<Compared> = std::fs::read(dir.join(format!("{key}.json"))).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let compared = match kept.filter(|c| c.scene.is_file()) {
            Some(c) => {
                let used = std::fs::File::options().append(true).open(dir.join(format!("{key}.json")));
                let _ = used.and_then(|f| f.set_modified(std::time::SystemTime::now()));
                c
            }
            None => make(&dir, &key, &before, &after, scene, progress).map_err(|e| Failure::new("could_not_measure", format!("{e:#}")))?,
        };
        let compared = Arc::new(compared);
        let mut held = comparisons.held.lock().unwrap_or_else(|e| e.into_inner());
        held.insert(0, (key, compared.clone()));
        held.truncate(HELD);
        Ok(compared)
    }
}

/// Why there is nothing to compare with.
fn missing(path: &Path, root: &Path) -> Failure {
    let file = path.strip_prefix(root).unwrap_or(path).display().to_string();
    not_found(format!("no earlier version of {file} is kept")).hint("the engine keeps a model's earlier versions once it has shown, drawn or measured it before a change")
}

/// Compares both versions a solid at a time and keeps the compare scene and the summary under
/// `key`.
fn make(dir: &Path, key: &str, before: &Held, after: &str, scene: &SceneFile, progress: &mut dyn FnMut(usize, usize) -> bool) -> anyhow::Result<Compared> {
    let started = std::time::Instant::now();
    std::fs::create_dir_all(dir)?;
    let base = bomcad_render::plan::table().color;
    let out = dir.join(format!("{key}.mesh"));
    let options = bomcad_io::LoadOptions { units: scene.units, up: scene.up };
    let compared = bomcad_compare::compare_files(&before.path, &scene.path, &options, &out, &bomcad_compare::Options { base }, progress)
        .with_context(|| format!("comparing {} with its earlier version", scene.path.display()))?;
    if bomcad_io::digest_file(&scene.path)? != after {
        let _ = std::fs::remove_file(&out);
        anyhow::bail!("{} changed while it was compared; ask again", scene.path.display());
    }
    let scene_digest = bomcad_io::digest_file(&out)?;
    let made = Compared {
        before: before.version.digest.clone(),
        seen: before.version.seen,
        after: after.to_owned(),
        scene: out,
        scene_digest,
        summary: compared.summary,
        computed: compared.computed,
        ms: started.elapsed().as_secs_f64() * 1000.0,
    };
    std::fs::write(dir.join(format!("{key}.json")), serde_json::to_vec(&made)?)?;
    trim(dir);
    Ok(made)
}

/// Keeps the most recently made comparisons in the cache, and lets the rest go.
fn trim(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut made: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    made.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, json) in made.into_iter().skip(KEPT) {
        let _ = std::fs::remove_file(json.with_extension("mesh"));
        let _ = std::fs::remove_file(json);
    }
}

/// `spec` with what an earlier version changes. `was` alone shows that version's kept scene; with
/// `compare`, the view names the version compared against by its digest's first digits. The
/// model file read is noted as its current version.
pub(crate) fn resolved(service: &Service, project: &Project, mut spec: StageSpec) -> Result<StageSpec, Failure> {
    let Some(scene) = spec.scene.clone() else { return Ok(spec) };
    service.inner.history.remember(&project.root, &scene.path, bomcad_io::LoadOptions { units: scene.units, up: scene.up });
    if spec.view["view"] != "3d" {
        return Ok(spec);
    }
    let was = spec.view.get("was").and_then(Value::as_str).map(str::to_owned);
    let compare = spec.view.get("compare").is_some();
    if !compare && let Some(was) = was {
        let held = service.held_version(&project.root, &scene.path, &was).ok_or_else(|| missing(&scene.path, &project.root))?;
        spec.view["was"] = json!(&held.version.digest[..PREFIX]);
        spec.subtitle = format!("{} · as it was {}", spec.subtitle, crate::details::when(held.version.seen));
        spec.scene = Some(SceneFile { path: held.path, units: None, up: None });
    } else if compare && let Some(held) = service.held_version(&project.root, &scene.path, was.as_deref().unwrap_or("previous")) {
        spec.view["was"] = json!(&held.version.digest[..PREFIX]);
    }
    Ok(spec)
}

/// The model file a name draws, as a stage reads it.
fn scene_of(project: &Project, name: &str) -> Result<SceneFile, Failure> {
    let model = views::model_of(project, name)?;
    Ok(SceneFile { path: project.path(&model.read), units: model.units, up: model.up })
}

fn file_of(project: &Project, scene: &SceneFile) -> String {
    scene.path.strip_prefix(&project.root).unwrap_or(&scene.path).to_string_lossy().into_owned()
}

pub(crate) fn list(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name"])?;
    let project = service.project(request.text("project")?)?;
    let scene = scene_of(&project, request.text("name")?)?;
    let current = service.inner.digests.of(&scene.path).ok();
    let versions = service.inner.history.versions(&project.root, &scene.path);
    let previous = service.held_version(&project.root, &scene.path, "previous").map(|h| h.version.digest);
    Ok(json!({
        "file": file_of(&project, &scene),
        "versions": versions.iter().map(|v| json!({ "digest": v.digest, "seen": v.seen, "size": v.size, "current": Some(&v.digest) == current.as_ref() })).collect::<Vec<_>>(),
        "previous": previous,
    }))
}

/// A summary as replies carry it: the compare crate's, its version and how it was made.
fn summary_json(project: &Project, name: &str, scene: &SceneFile, c: &Compared) -> Value {
    json!({
        "file": file_of(project, scene),
        "against": against(c),
        "words": format!("Against {}: {}", against(c), c.summary.words),
        "was": { "digest": c.before, "seen": c.seen },
        "summary": c.summary,
        "computed": c.computed,
        "ms": c.ms,
        "view": { "view": "3d", "name": name, "compare": "difference", "was": &c.before[..PREFIX] },
    })
}

pub(crate) fn summary(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name", "was"])?;
    let project = service.project(request.text("project")?)?;
    let name = request.text("name")?;
    let was = request.text_or("was")?.unwrap_or("previous");
    if bomcad_link::format(&json!({ "view": "3d", "name": name, "was": was }), bomcad_link::Carrier::Web).is_err() {
        return Err(bad(format!("was must be previous, or 8 to 64 lowercase hex digits of a version's digest, not {was:?}")));
    }
    let scene = scene_of(&project, name)?;
    let compared = service.comparison(&project.root, &scene, was)?;
    Ok(summary_json(&project, name, &scene, &compared))
}

/// The details pane's **Compare** section for a view that compares, or **Version** for one that
/// shows an earlier version by itself.
pub(crate) fn details(service: &Service, project: &Project, view: &Value) -> Option<(String, Vec<Value>)> {
    let name = view["name"].as_str()?;
    let was = view.get("was").and_then(Value::as_str);
    let scene = scene_of(project, name).ok()?;
    if view.get("compare").is_none() {
        let held = service.held_version(&project.root, &scene.path, was?)?;
        let seen = held.version.seen;
        return Some(("Version".into(), vec![timed("Read", crate::details::when(seen), crate::details::iso(seen), None), code("Digest", &held.version.digest[..PREFIX])]));
    }
    let rows = match service.comparison(&project.root, &scene, was.unwrap_or("previous")) {
        Ok(c) => compare_rows(&c),
        Err(e) => vec![row("Could not compare", e.message)],
    };
    Some(("Compare".into(), rows))
}

/// Which version a comparison is against, as a person reads it: its digest's first digits and
/// when the engine first read it.
fn against(c: &Compared) -> String {
    format!("{}, first read {}", &c.before[..PREFIX], crate::details::when(c.seen))
}

fn compare_rows(c: &Compared) -> Vec<Value> {
    let s = &c.summary;
    let names = |change: Change| s.names(change).join(", ");
    let shape = if s.shape_changed { "Changed" } else if s.remeshed > 0 { "Unchanged: re-meshed" } else { "Unchanged" };
    let mut rows = vec![
        row("Summary", s.words.clone()),
        row("Shape", shape),
        timed("Against", against(c), crate::details::iso(c.seen), Some("The version read")),
        code("Digest", &c.before[..PREFIX]),
    ];
    for (label, change) in [("Changed shape", Change::Changed), ("Moved", Change::Moved), ("Added", Change::Added), ("Removed", Change::Removed), ("Re-meshed", Change::Remeshed)] {
        let list = names(change);
        if !list.is_empty() {
            rows.push(row(label, list));
        }
    }
    if s.shape_changed {
        match (s.added_mm3, s.removed_mm3) {
            (Some(a), Some(r)) => {
                rows.push(row("Volume added", bomcad_compare::volume(a, s.precision_mm3)));
                rows.push(row("Volume removed", bomcad_compare::volume(r, s.precision_mm3)));
            }
            _ => rows.push(row("Volume", "Not measurable: a surface is open")),
        }
    }
    if s.moved_mm > 0.0 {
        rows.push(row("Moved up to", format!("{} mm", bomcad_compare::mm(s.moved_mm))));
    }
    if !s.shape_changed && s.mesh_mm > 0.0 {
        rows.push(row("Meshes differ by", format!("up to {} mm", bomcad_compare::mm(s.mesh_mm))));
    }
    if let Some(size) = s.size_after {
        rows.push(row("Size", bomcad_compare::size(size)));
    }
    if let Some(size) = s.size_before.filter(|b| Some(*b) != s.size_after) {
        rows.push(row("Size before", bomcad_compare::size(size)));
    }
    rows
}

fn storage_json(service: &Service) -> Value {
    json!({ "bytes": service.inner.history.bytes(), "limit": service.inner.history.budget() })
}

/// `versions.storage`: what the kept versions take, and their limit, set first when given.
pub(crate) fn storage(service: &Service, request: &Request) -> Reply {
    request.allow(&["limit"])?;
    if let Some(limit) = request.whole("limit")? {
        service.inner.history.set_budget(limit);
        if limit == 0 {
            service.inner.comparisons.held.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }
    Ok(storage_json(service))
}

/// `versions.clear`: lets every kept version go, and every comparison made from them.
pub(crate) fn clear(service: &Service, request: &Request) -> Reply {
    request.allow(&[])?;
    service.inner.history.clear();
    service.inner.comparisons.held.lock().unwrap_or_else(|e| e.into_inner()).clear();
    Ok(storage_json(service))
}

/// Whether an earlier version of the model file `file` (from the root) is kept.
pub(crate) fn has_previous(service: &Service, project: &Project, file: &str) -> bool {
    service.held_version(&project.root, &project.path(file), "previous").is_some()
}
