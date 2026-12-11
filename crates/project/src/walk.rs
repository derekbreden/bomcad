//! Discovery: what a folder holds, found by walking it and reading only names and sizes.
use crate::config::Files;
use globset::{GlobSet, GlobSetBuilder};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::Mutex,
    time::UNIX_EPOCH,
};

/// Folders discovery never enters: what build tools and package managers write.
pub const SKIPPED: [&str; 8] = ["target", "node_modules", "build", "dist", ".venv", "venv", "__pycache__", "DerivedData"];

/// A file's size and modification time, enough to see that it changed without reading it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stamp {
    pub size: u64,
    /// Seconds since 1970.
    pub modified: f64,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Stamp> {
        let meta = path.metadata().ok()?;
        let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64();
        Some(Stamp { size: meta.len(), modified })
    }
}

/// What kind of file a name says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// A model file, ranked by which is shown first when several share a stem.
    Model(u8),
    Sliced,
    Pdf,
    GuideFacts,
}

const MODELS: [(&str, u8); 9] =
    [("mesh", 0), ("step", 1), ("stp", 1), ("3mf", 2), ("glb", 3), ("gltf", 3), ("obj", 4), ("stl", 5), ("", 9)];

/// The model extension of a file name, lower-cased, with its rank.
pub fn model_ext(name: &str) -> Option<(&'static str, u8)> {
    let lower = name.to_ascii_lowercase();
    let (_, ext) = lower.rsplit_once('.')?;
    MODELS.iter().find(|(e, _)| !e.is_empty() && *e == ext).copied()
}

pub fn classify(name: &str) -> Option<Found> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".gcode.3mf") || lower.ends_with(".gcode") {
        return Some(Found::Sliced);
    }
    if lower.ends_with(".pdf") {
        return Some(Found::Pdf);
    }
    if lower.ends_with(".pdf.json") {
        return Some(Found::GuideFacts);
    }
    model_ext(name).map(|(_, rank)| Found::Model(rank))
}

/// `X.step` for `X.step.mesh`: the file a `.mesh` beside it holds the triangles of.
pub fn companion_of(path: &str) -> Option<&str> {
    let base = path.strip_suffix(".mesh").or_else(|| path.strip_suffix(".MESH"))?;
    model_ext(base).is_some().then_some(base)
}

/// A model or sliced file's name without its model or sliced extensions.
pub fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    let cut = if lower.ends_with(".gcode.3mf") {
        name.len() - ".gcode.3mf".len()
    } else if lower.ends_with(".gcode") {
        name.len() - ".gcode".len()
    } else if let Some(base) = companion_of(name) {
        base.rfind('.').unwrap_or(base.len())
    } else if model_ext(name).is_some() || lower.ends_with(".pdf") {
        name.rfind('.').unwrap_or(name.len())
    } else {
        name.len()
    };
    &name[..cut]
}

/// The folder of a path from the root; `""` at the root.
pub fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(f, _)| f)
}

/// Every file discovery found, by kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Index {
    pub models: BTreeMap<String, Stamp>,
    pub sliced: BTreeMap<String, Stamp>,
    pub pdfs: BTreeMap<String, Stamp>,
    pub guide_facts: BTreeMap<String, Stamp>,
    /// Files seen in all, of every kind.
    pub files: usize,
    /// Every folder walked, from the root; `""` is the root.
    pub dirs: Vec<String>,
}

fn globs(patterns: &[String]) -> Option<GlobSet> {
    if patterns.is_empty() {
        return None;
    }
    let mut builder = GlobSetBuilder::new();
    for p in patterns {
        builder.add(globset::GlobBuilder::new(p).literal_separator(true).build().ok()?);
    }
    builder.build().ok()
}

/// Walks `root`, leaving out hidden entries and the skipped folders, and keeping the files
/// `files` includes. What git ignores is walked too: exported models and sliced files are
/// usually kept out of git. Only the files bomcad reads are stat'ed.
pub fn walk(root: &Path, files: &Files) -> Index {
    let include = globs(&files.include);
    let exclude = globs(&files.exclude);
    let index = Mutex::new(Index::default());
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(false)
        .git_exclude(false)
        .git_global(false)
        .ignore(false)
        .parents(false)
        .filter_entry(|e| !(e.file_type().is_some_and(|t| t.is_dir()) && SKIPPED.iter().any(|s| e.file_name() == *s)))
        .threads(std::thread::available_parallelism().map_or(2, |n| n.get().min(8)))
        .build_parallel();
    walker.run(|| {
        let mut batch = Batch { index: &index, found: Vec::new(), dirs: Vec::new(), count: 0 };
        let (include, exclude) = (&include, &exclude);
        Box::new(move |entry| {
            let Ok(entry) = entry else { return ignore::WalkState::Continue };
            if entry.file_type().is_some_and(|t| t.is_dir()) {
                if let Some(relative) = entry.path().strip_prefix(root).ok().and_then(|r| r.to_str()) {
                    batch.dirs.push(relative.replace('\\', "/"));
                }
                return ignore::WalkState::Continue;
            }
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return ignore::WalkState::Continue;
            }
            batch.count += 1;
            let Some(kind) = entry.file_name().to_str().and_then(classify) else { return ignore::WalkState::Continue };
            let Some(relative) = entry.path().strip_prefix(root).ok().and_then(|r| r.to_str()).map(|s| s.replace('\\', "/")) else {
                return ignore::WalkState::Continue;
            };
            if include.as_ref().is_some_and(|g| !g.is_match(&relative)) || exclude.as_ref().is_some_and(|g| g.is_match(&relative)) {
                return ignore::WalkState::Continue;
            }
            let stamp = entry.metadata().ok().and_then(|m| {
                let modified = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64();
                Some(Stamp { size: m.len(), modified })
            });
            if let Some(stamp) = stamp {
                batch.found.push((kind, relative, stamp));
            }
            if batch.found.len() >= 512 {
                batch.flush();
            }
            ignore::WalkState::Continue
        })
    });
    index.into_inner().unwrap_or_default()
}

/// One walking thread's finds, handed to the shared index in batches and when the thread ends.
struct Batch<'a> {
    index: &'a Mutex<Index>,
    found: Vec<(Found, String, Stamp)>,
    dirs: Vec<String>,
    count: usize,
}

impl Batch<'_> {
    fn flush(&mut self) {
        let Ok(mut index) = self.index.lock() else { return };
        index.files += std::mem::take(&mut self.count);
        index.dirs.append(&mut self.dirs);
        for (kind, path, stamp) in self.found.drain(..) {
            let map = match kind {
                Found::Model(_) => &mut index.models,
                Found::Sliced => &mut index.sliced,
                Found::Pdf => &mut index.pdfs,
                Found::GuideFacts => &mut index.guide_facts,
            };
            map.insert(path, stamp);
        }
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_a_file_is() {
        assert_eq!(classify("a.STEP"), Some(Found::Model(1)));
        assert_eq!(classify("a.gcode.3mf"), Some(Found::Sliced));
        assert_eq!(classify("a.3mf"), Some(Found::Model(2)));
        assert_eq!(classify("a.pdf.json"), Some(Found::GuideFacts));
        assert_eq!(classify("a.json"), None);
        assert_eq!(companion_of("cad/x.step.mesh"), Some("cad/x.step"));
        assert_eq!(companion_of("cad/x.mesh"), None);
        assert_eq!(stem("cad/x.step.mesh"), "x");
        assert_eq!(stem("cad/x.y.stl"), "x.y");
        assert_eq!(stem("p/x.gcode.3mf"), "x");
        assert_eq!(stem("p/x.gcode"), "x");
        assert_eq!(folder("a/b/c.stl"), "a/b");
        assert_eq!(folder("c.stl"), "");
    }
}
