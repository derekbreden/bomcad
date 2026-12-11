//! The versions of model files the engine has read: each kept as a flat scene file in the cache,
//! so what a model looked like before it changed can be shown and compared after the file on
//! disk is gone.
//!
//! When the engine reads a model file (to show it, draw its thumbnail or measure it) it notes
//! that file's bytes as its current version; when the file later changes, that version becomes
//! its previous one. A project's versions are listed in `history/<project>/index.json`, newest
//! first, the scenes beside it. Converted STEP files are linked from the STEP cache, not copied.
use crate::digests::Digests;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Sender, channel},
    },
    time::SystemTime,
};

/// What the kept versions of every project may take on disk, in bytes (1 GiB). Past it the
/// oldest versions go first, but never a file's current version or the one before it.
pub const HISTORY_BYTES: u64 = 1 << 30;
/// The most versions kept of one file.
pub const KEPT_PER_FILE: usize = 6;
/// How many hex digits of a digest name a version in a view.
pub const PREFIX: usize = 12;

/// One version of a model file.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Version {
    /// SHA-256 of the file's bytes.
    pub digest: String,
    /// When the engine first read these bytes, seconds from 1970.
    pub seen: f64,
    /// The file's size, bytes.
    pub size: u64,
    /// The kept scene, a file name in the project's history folder.
    pub scene: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Index {
    /// File (from the project's root) → its versions, newest first.
    files: BTreeMap<String, Vec<Version>>,
}

/// A version found for a view, with where its scene is kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub version: Version,
    pub path: PathBuf,
}

struct Note {
    root: PathBuf,
    path: PathBuf,
    options: bomcad_io::LoadOptions,
}

/// The kept versions of every project's model files.
pub struct History {
    dir: PathBuf,
    /// The most the versions may take, bytes; 0 keeps none.
    budget: std::sync::atomic::AtomicU64,
    digests: Arc<Digests>,
    /// One change to the folder at a time.
    writing: Mutex<()>,
    worker: Mutex<Option<Sender<Note>>>,
    pending: Arc<Mutex<BTreeSet<PathBuf>>>,
}

fn now() -> f64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn short(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))[..16].to_owned()
}

/// How a file was read, as part of its kept scene's name.
fn reading(options: &bomcad_io::LoadOptions) -> String {
    short(&crate::store::reading(options))[..8].to_owned()
}

/// The version 2 or 3 flat scene file `path` is, when it is one: such a file is kept as is.
fn flat(path: &Path) -> bool {
    if bomcad_io::format_of(path) != Some(bomcad_scene::Format::Payload) {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut length = [0u8; 4];
    if std::io::Read::read_exact(&mut file, &mut length).is_err() {
        return false;
    }
    let mut head = vec![0u8; u32::from_le_bytes(length) as usize];
    if std::io::Read::read_exact(&mut file, &mut head).is_err() {
        return false;
    }
    serde_json::from_slice::<serde_json::Value>(&head).ok().and_then(|h| h["v"].as_u64()).is_some_and(|v| v == 2 || v == 3)
}

impl History {
    pub fn new(cache_dir: &Path, digests: Arc<Digests>) -> History {
        History::with_budget(cache_dir, digests, HISTORY_BYTES)
    }

    pub fn with_budget(cache_dir: &Path, digests: Arc<Digests>, budget: u64) -> History {
        History { dir: cache_dir.join("history"), budget: budget.into(), digests, writing: Mutex::new(()), worker: Mutex::new(None), pending: Arc::default() }
    }

    /// Where a project's versions are kept.
    fn folder(&self, root: &Path) -> PathBuf {
        self.dir.join(short(&root.to_string_lossy()))
    }

    fn index(&self, root: &Path) -> Index {
        std::fs::read(self.folder(root).join("index.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save(&self, root: &Path, index: &Index) -> Result<()> {
        let folder = self.folder(root);
        std::fs::create_dir_all(&folder)?;
        let partial = folder.join("index.json.partial");
        std::fs::write(&partial, serde_json::to_vec_pretty(index)?)?;
        std::fs::write(folder.join("root"), root.to_string_lossy().as_bytes())?;
        std::fs::rename(partial, folder.join("index.json"))?;
        Ok(())
    }

    /// How a file is named in its project's index: from the root, else whole.
    fn key(root: &Path, path: &Path) -> String {
        path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned()
    }

    /// The most the versions may take, bytes; 0 when none are kept.
    pub fn budget(&self) -> u64 {
        self.budget.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Keeps the versions under `bytes` from now on, letting the oldest go; 0 lets every
    /// version go and keeps none.
    pub fn set_budget(&self, bytes: u64) {
        self.budget.store(bytes, std::sync::atomic::Ordering::Relaxed);
        if bytes == 0 {
            self.clear();
        } else {
            self.trim();
        }
    }

    /// Lets every version go, and every comparison made from them.
    pub fn clear(&self) {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    /// Notes, on a low-priority thread, the bytes of `path` (a model file of the project at
    /// `root`) as that file's current version. Returns at once; does nothing while no versions
    /// are kept.
    pub fn remember(self: &Arc<Self>, root: &Path, path: &Path, options: bomcad_io::LoadOptions) {
        if self.budget() == 0 {
            return;
        }
        if !self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(path.to_path_buf()) {
            return;
        }
        let note = Note { root: root.to_path_buf(), path: path.to_path_buf(), options };
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if worker.is_none() {
            let (sender, notes) = channel::<Note>();
            let me = Arc::downgrade(self);
            let spawned = std::thread::Builder::new().name("bomcad history".into()).spawn(move || {
                crate::lower_priority();
                for note in notes {
                    let Some(history) = me.upgrade() else { return };
                    history.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&note.path);
                    let _ = history.record(&note.root, &note.path, &note.options);
                }
            });
            if spawned.is_ok() {
                *worker = Some(sender);
            }
        }
        if worker.as_ref().is_none_or(|w| w.send(note).is_err()) {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
        }
    }

    /// Notes the bytes of `path` as its current version now, keeping them when no version of
    /// those bytes is kept. Answers whether a version was added.
    pub fn record(&self, root: &Path, path: &Path, options: &bomcad_io::LoadOptions) -> Result<bool> {
        let digest = self.digests.of(path)?;
        let key = History::key(root, path);
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let mut index = self.index(root);
        let list = index.files.entry(key.clone()).or_default();
        if list.first().is_some_and(|v| v.digest == digest) {
            return Ok(false);
        }
        let size = path.metadata().with_context(|| format!("{} cannot be read", path.display()))?.len();
        let folder = self.folder(root);
        std::fs::create_dir_all(&folder)?;
        let version = match list.iter().position(|v| v.digest == digest && folder.join(&v.scene).is_file()) {
            Some(at) => {
                let mut again = list.remove(at);
                again.seen = now();
                again
            }
            None => {
                let scene = format!("{}-{}.mesh", &digest[..32], reading(options));
                self.keep(path, &digest, options, &folder.join(&scene))?;
                Version { digest, seen: now(), size, scene }
            }
        };
        list.insert(0, version);
        for gone in list.split_off(KEPT_PER_FILE.min(list.len())) {
            let _ = std::fs::remove_file(folder.join(gone.scene));
        }
        self.save(root, &index)?;
        self.trim();
        Ok(true)
    }

    /// Writes the scene of `path` (whose bytes hash to `digest`) to `out`.
    fn keep(&self, path: &Path, digest: &str, options: &bomcad_io::LoadOptions, out: &Path) -> Result<()> {
        let partial = out.with_extension("partial");
        let _ = std::fs::remove_file(&partial);
        let step = bomcad_io::format_of(path) == Some(bomcad_scene::Format::Step) && options.up.is_none_or(|u| u == bomcad_scene::Up::Z);
        if step {
            bomcad_io::load(path, options)?;
        }
        let linked = step && bomcad_io::kept_conversion(digest).is_some_and(|kept| std::fs::hard_link(kept, &partial).is_ok());
        if !linked {
            let before = crate::store::stamp_of(path)?;
            if flat(path) {
                std::fs::copy(path, &partial).with_context(|| format!("{} could not be kept", path.display()))?;
            } else {
                let scene = bomcad_io::load(path, options)?;
                if scene.digest != digest {
                    bail!("{} changed while it was read", path.display());
                }
                std::fs::write(&partial, bomcad_io::write_payload(&scene)?)?;
            }
            if before != crate::store::stamp_of(path)? || self.digests.of(path)? != digest {
                let _ = std::fs::remove_file(&partial);
                bail!("{} changed while it was kept", path.display());
            }
        }
        std::fs::rename(&partial, out)?;
        Ok(())
    }

    /// Every kept version of the file at `path`, newest first.
    pub fn versions(&self, root: &Path, path: &Path) -> Vec<Version> {
        let folder = self.folder(root);
        let mut list = self.index(root).files.remove(&History::key(root, path)).unwrap_or_default();
        list.retain(|v| folder.join(&v.scene).is_file());
        list
    }

    /// The version `was` names of the file at `path`: `previous`, the version the file had
    /// before its bytes became what they are now, or the one whose digest starts with `was`.
    pub fn find(&self, root: &Path, path: &Path, was: &str) -> Option<Held> {
        if self.budget() == 0 {
            return None;
        }
        let list = self.versions(root, path);
        let version = if was == "previous" {
            let current = self.digests.of(path).ok();
            let mut older = list.into_iter().skip_while(|v| Some(&v.digest) == current.as_ref());
            older.next()?
        } else {
            let mut found = list.into_iter().filter(|v| v.digest.starts_with(was));
            let one = found.next()?;
            if found.next().is_some() {
                return None;
            }
            one
        };
        let path = self.folder(root).join(&version.scene);
        Some(Held { version, path })
    }

    /// Lets the oldest versions go until every project's fit the budget, keeping each file's
    /// current version and the one before it.
    pub fn trim(&self) {
        let Ok(folders) = std::fs::read_dir(&self.dir) else { return };
        let mut all: Vec<(f64, u64, PathBuf, String, String)> = Vec::new();
        let mut total = 0;
        for folder in folders.flatten().map(|e| e.path()).filter(|p| p.join("index.json").is_file()) {
            let Some(root) = std::fs::read_to_string(folder.join("root")).ok().map(PathBuf::from) else { continue };
            for (file, list) in self.index(&root).files {
                for (at, v) in list.iter().enumerate() {
                    let bytes = folder.join(&v.scene).metadata().map_or(0, |m| m.len());
                    total += bytes;
                    if at >= 2 {
                        all.push((v.seen, bytes, root.clone(), file.clone(), v.digest.clone()));
                    }
                }
            }
        }
        let budget = self.budget();
        if total <= budget {
            return;
        }
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut drop: BTreeMap<PathBuf, Vec<(String, String)>> = BTreeMap::new();
        for (_, bytes, root, file, digest) in all {
            if total <= budget {
                break;
            }
            total -= bytes;
            drop.entry(root).or_default().push((file, digest));
        }
        for (root, gone) in drop {
            let folder = self.folder(&root);
            let mut index = self.index(&root);
            for (file, digest) in gone {
                if let Some(list) = index.files.get_mut(&file) {
                    for v in list.iter().filter(|v| v.digest == digest) {
                        let _ = std::fs::remove_file(folder.join(&v.scene));
                    }
                    list.retain(|v| v.digest != digest);
                }
            }
            let _ = self.save(&root, &index);
        }
    }

    /// What the kept versions and the comparisons made from them take on disk, bytes.
    pub fn bytes(&self) -> u64 {
        let Ok(folders) = std::fs::read_dir(&self.dir) else { return 0 };
        folders
            .flatten()
            .filter_map(|f| std::fs::read_dir(f.path()).ok())
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "mesh" || x == "json"))
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum()
    }
}

#[cfg(test)]
mod tests;
