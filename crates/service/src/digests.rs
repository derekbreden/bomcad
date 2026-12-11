//! The SHA-256 of files, read again only when a file's size or time changes, and kept in the
//! cache across runs.
use anyhow::{Context, Result, anyhow};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// File → (size, modified, digest).
type Known = BTreeMap<String, (u64, f64, String)>;

pub struct Digests {
    file: PathBuf,
    known: Mutex<Known>,
}

fn stamp(path: &Path) -> Option<(u64, f64)> {
    let s = bomcad_project::Stamp::of(path)?;
    Some((s.size, s.modified))
}

impl Digests {
    /// Digests kept in `file`.
    pub fn new(file: PathBuf) -> Digests {
        let known = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Digests { file, known: Mutex::new(known) }
    }

    /// The digest of a file, read again only when its size or time changed.
    pub fn of(&self, path: &Path) -> Result<String> {
        if let Some(digest) = self.known(path) {
            return Ok(digest);
        }
        let (size, modified) = stamp(path).with_context(|| format!("{} cannot be read", path.display()))?;
        let bytes = std::fs::read(path).with_context(|| format!("{} cannot be read", path.display()))?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let mut known = self.known.lock().map_err(|_| anyhow!("the digest index stopped"))?;
        known.insert(path.to_string_lossy().into_owned(), (size, modified, digest.clone()));
        if let Some(parent) = self.file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&self.file, serde_json::to_vec(&*known).unwrap_or_default());
        Ok(digest)
    }

    /// The digest already known for a file as it is now. Reads no file.
    pub fn known(&self, path: &Path) -> Option<String> {
        let (size, modified) = stamp(path)?;
        let known = self.known.lock().ok()?;
        let (s, m, digest) = known.get(&*path.to_string_lossy())?;
        (*s == size && *m == modified).then(|| digest.clone())
    }
}
