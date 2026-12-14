//! Decoded scenes held in memory: read once, found again by path while the file is unchanged.
use anyhow::{Context, Result, ensure};
use bomcad_project::config::{parse_up, up_name};
use bomcad_query::Prepared;
use bomcad_scene::{Scene, Units};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Everything that identifies a file's bytes on disk without reading them.
#[cfg(unix)]
fn signature(path: &Path) -> Result<[i64; 7]> {
    use std::os::unix::fs::MetadataExt;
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

#[cfg(not(unix))]
fn signature(path: &Path) -> Result<[i64; 7]> {
    use std::time::UNIX_EPOCH;
    let m = path
        .metadata()
        .with_context(|| format!("scene not found: {}", path.display()))?;
    let split = |t: std::io::Result<std::time::SystemTime>| -> (i64, i64) {
        match t.ok().and_then(|ts| ts.duration_since(UNIX_EPOCH).ok()) {
            Some(d) => (d.as_secs() as i64, d.subsec_nanos() as i64),
            None => (0, 0),
        }
    };
    let (mtime, mtime_nsec) = split(m.modified());
    let (ctime, ctime_nsec) = split(m.created());
    Ok([0, 0, m.len() as i64, mtime, mtime_nsec, ctime, ctime_nsec])
}

struct Resident {
    prepared: Arc<Prepared>,
    used: u64,
}

/// The solids of a file a question needs, chosen from the file's names: `None` for all.
pub type Need = Box<dyn Fn(&[String]) -> Result<Option<Vec<usize>>>>;

/// A file's names, read from its header alone, and the boxes of its solids once asked for.
#[derive(Clone)]
pub struct Names {
    stamp: [i64; 7],
    pub digest: String,
    pub names: Arc<Vec<String>>,
    pub boxes: Option<Arc<Vec<[[f64; 3]; 2]>>>,
}

/// How a file is read, as part of every key: its units and up axis.
pub fn reading(options: &bomcad_io::LoadOptions) -> String {
    format!("{}|{}", options.units.map_or("-", |u| u.name()), options.up.map_or("-", up_name))
}

/// Decoded scenes held in memory, addressed by digest, reading options and (for a question
/// that names its solids) the solids read, and found again by path through each file's
/// signature. The least recently used goes first past the budget.
///
/// The store only files and finds scenes; reading a file happens outside it
/// ([`crate::scenes::Scenes::load`]), so a long read never holds up another request.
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

    /// The scene filed under `key`, marked as just used.
    pub fn hold(&mut self, key: &str) -> Option<Arc<Prepared>> {
        self.tick += 1;
        let held = self.resident.get_mut(key)?;
        held.used = self.tick;
        Some(held.prepared.clone())
    }

    /// The scene last read from `path` this way, when the file is unchanged since.
    pub fn found(&mut self, path: &Path, reading: &str, stamp: [i64; 7]) -> Option<(Arc<Prepared>, String)> {
        let (seen, key) = self.paths.get(&(path.to_path_buf(), reading.to_owned())).cloned()?;
        if seen != stamp {
            return None;
        }
        self.hold(&key).map(|p| (p, key))
    }

    /// Notes that `path`, read this way while its signature was `stamp`, is filed under `key`.
    pub fn note(&mut self, path: &Path, reading: &str, stamp: [i64; 7], key: &str) {
        self.paths.insert((path.to_path_buf(), reading.to_owned()), (stamp, key.to_owned()));
    }

    /// Files a scene just read under `key`, letting older ones go past the budget.
    pub fn keep(&mut self, key: String, prepared: Arc<Prepared>) -> (Arc<Prepared>, String, bool) {
        self.loads += 1;
        self.tick += 1;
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

    /// The names read from `path`'s header while its signature was `stamp`.
    pub fn outline(&self, path: &Path, reading: &str, stamp: [i64; 7]) -> Option<Names> {
        self.outlines.get(&(path.to_path_buf(), reading.to_owned())).filter(|o| o.stamp == stamp).cloned()
    }

    pub fn file_outline(&mut self, path: &Path, reading: &str, names: Names) {
        self.outlines.insert((path.to_path_buf(), reading.to_owned()), names);
    }
}

/// Reads the names of a flat scene file from its header: the outline the store files.
pub fn read_outline(path: &Path, options: &bomcad_io::LoadOptions) -> Result<Names> {
    let before = signature(path)?;
    let outline = bomcad_io::outline(path, options)?;
    ensure!(before == signature(path)?, "{} changed while it was read; ask again", path.display());
    Ok(Names { stamp: before, digest: outline.digest, names: Arc::new(outline.names), boxes: None })
}

/// Everything that identifies a file's bytes on disk, for [`Store::found`].
pub fn stamp_of(path: &Path) -> Result<[i64; 7]> {
    signature(path)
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
        "gap" | "overlap" => {
            let sides = vec![text("a")?, text("b")?];
            if sides.iter().any(|s| bomcad_query::words::is_glob(s)) {
                return None;
            }
            sides
        }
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
        .map(|u| Units::parse(u).with_context(|| format!("unknown unit {u:?}; use mm, cm, m, in or ft")))
        .transpose()?;
    let up = request["up"]
        .as_str()
        .map(|u| parse_up(u).with_context(|| format!("unknown up axis {u:?}; use y or z")))
        .transpose()?;
    Ok((path, bomcad_io::LoadOptions { units, up }))
}

/// What the file is and holds.
pub fn info(scene: &Scene) -> Value {
    json!({"digest": scene.digest, "format": scene.format.name(), "file_units": scene.units.name(),
        "file_up": up_name(scene.up), "units": "mm", "frame": "world millimetres, +Z up",
        "solids": scene.solids.len(), "triangles": scene.triangle_count(),
        "features": scene.solids.iter().map(|s| s.features.len()).sum::<usize>(),
        "bounds_mm": scene.bounds(), "meta": scene.meta})
}

