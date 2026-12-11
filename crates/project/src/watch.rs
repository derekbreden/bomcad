//! Whether a project folder changed since it was read: the stamps of every file and folder the
//! reading depended on, taken again and compared.
use crate::{Project, Stamp, join};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// The files and folders one reading of a project depended on, with their stamps then.
///
/// A folder's stamp changes when a file in it is added, removed or renamed (which is how most
/// programs save), and a file's when it is written in place, so comparing stamps sees every
/// change without listing a folder.
#[derive(Clone, Debug, Default)]
pub struct Watch {
    entries: Vec<(PathBuf, Option<Stamp>)>,
    /// Something watched was written after the reading began, so what was read may be older
    /// than its stamp says.
    racy: bool,
}

/// Seconds since 1970.
pub(crate) fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Stamps taken on more threads than one past this many paths.
const PARALLEL: usize = 1024;

impl Watch {
    /// The stamps of `project`'s files and folders now, for a reading that began at `began`.
    pub(crate) fn of(project: &Project, config: &Path, began: f64) -> Watch {
        let paths = watched(project, config);
        let stamps = stamp_all(&paths);
        let ended = now();
        // A file written since the reading began may have been read before it was written.
        // One stamped later than now is not being written; its clock is off.
        let racy = stamps.iter().flatten().any(|s| s.modified >= began - 0.002 && s.modified <= ended);
        Watch { entries: paths.into_iter().zip(stamps).collect(), racy }
    }

    /// How many files and folders are watched.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The watched paths whose stamps differ now, from `root` when inside it; `None` when none
    /// does. An empty list means the reading must be done again though no stamp differs.
    pub fn changed(&self, root: &Path) -> Option<Vec<String>> {
        let paths: Vec<PathBuf> = self.entries.iter().map(|(p, _)| p.clone()).collect();
        let now = stamp_all(&paths);
        let changed: Vec<String> = self
            .entries
            .iter()
            .zip(now)
            .filter(|((_, then), now)| then != now)
            .map(|((path, _), _)| path.strip_prefix(root).map_or_else(|_| path.to_string_lossy().into_owned(), |p| p.to_string_lossy().into_owned()))
            .collect();
        if changed.is_empty() && !self.racy { None } else { Some(changed) }
    }
}

fn stamp_all(paths: &[PathBuf]) -> Vec<Option<Stamp>> {
    if paths.len() <= PARALLEL {
        return paths.iter().map(|p| Stamp::of(p)).collect();
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
    let chunk = paths.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let handles: Vec<_> = paths.chunks(chunk).map(|part| scope.spawn(move || part.iter().map(|p| Stamp::of(p)).collect::<Vec<_>>())).collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

/// Every file and folder a reading of `project` depended on.
fn watched(project: &Project, config: &Path) -> Vec<PathBuf> {
    let root = &project.root;
    let mut files: BTreeSet<String> = BTreeSet::new();
    let index = &project.index;
    files.extend(index.dirs.iter().cloned());
    for map in [&index.models, &index.sliced, &index.pdfs, &index.guide_facts] {
        files.extend(map.keys().cloned());
    }
    let named = |file: &Option<Option<String>>, default: &str| match file {
        Some(Some(file)) => join("", file),
        _ => Some(default.to_owned()),
    };
    files.extend(named(&project.config.parts_file, "parts.json"));
    files.extend(named(&project.config.prints_file, "prints.json"));
    files.extend(project.config.rules_file.as_deref().and_then(|f| join("", f)).or_else(|| Some(crate::rules::FILE.to_owned())));
    files.extend(project.catalog_file.clone());
    files.extend(project.ledger_paths());
    for part in &project.parts {
        files.extend(crate::imports::source(project.config.parts_base.as_deref().unwrap_or("."), part));
        for model in &part.models {
            files.insert(model.file.clone());
            files.insert(model.read.clone());
            files.insert(format!("{}.mesh", model.file));
        }
        files.extend(part.prints.iter().map(|p| p.file.clone()));
        files.extend(part.documents.iter().filter_map(|d| join("", &d.file)));
    }
    for guide in &project.guides {
        files.insert(format!("{}.json", guide.file));
    }
    if let Some(dir) = project.config.changes_dir.as_deref().and_then(|d| join("", d)) {
        for entry in std::fs::read_dir(root.join(&dir)).into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let folder = format!("{dir}/{name}");
            files.insert(format!("{folder}/entry.md"));
            files.insert(format!("{folder}/views.json"));
            files.insert(folder);
        }
        files.insert(dir);
    }
    let mut paths: Vec<PathBuf> = files.into_iter().map(|f| if f.is_empty() { root.clone() } else { root.join(f) }).collect();
    paths.push(root.clone());
    paths.push(config.to_path_buf());
    paths.sort();
    paths.dedup();
    paths
}
