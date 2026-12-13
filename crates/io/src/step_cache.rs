//! Deterministic content-addressed STEP conversion disk cache.
//!
//! Conversions are keyed by the SHA-256 digest of the input `.step`/`.stp` bytes combined with the
//! active converter's version string, stored atomically under
//! `std::env::temp_dir().join("bomcad-step-cache")` by default (or any explicit cache directory).
//! Repeated opens of an unchanged STEP file skip OpenCascade/Node completely and decode straight
//! from the cached version-3 `.mesh` payload in a few milliseconds.
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Subfolder inside `std::env::temp_dir()` used when no explicit STEP cache folder is registered.
pub const DEFAULT_CACHE_SUBDIR: &str = "bomcad-step-cache";

/// Default deterministic STEP disk cache root (`$TMPDIR/bomcad-step-cache`).
pub fn default_cache_dir() -> PathBuf {
    std::env::temp_dir().join(DEFAULT_CACHE_SUBDIR)
}

/// Deterministic lowercase hex SHA-256 of raw bytes.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Deterministic lowercase hex SHA-256 of a file on disk.
pub fn sha256_file(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(sha256_bytes(&bytes))
}

/// Deterministic cache key combining a STEP file's SHA-256 digest and the converter's version string.
pub fn cache_key(step_sha256: &str, converter_version: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{step_sha256}|{converter_version}").as_bytes())
    )
}

/// Summary of entries currently held in a [`StepDiskCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCacheStats {
    pub root: PathBuf,
    pub entries: usize,
    pub total_bytes: u64,
}

/// Content-addressed disk cache for converted STEP `.mesh` payloads and optional B-rep sidecars.
#[derive(Debug, Clone)]
pub struct StepDiskCache {
    root: PathBuf,
    max_bytes: u64,
}

impl Default for StepDiskCache {
    fn default() -> Self {
        Self::default_temp()
    }
}

impl StepDiskCache {
    /// Creates a cache rooted at `std::env::temp_dir().join("bomcad-step-cache")`.
    pub fn default_temp() -> Self {
        Self::new(default_cache_dir())
    }

    /// Creates a cache rooted at `root` with the default 2 GiB LRU cap.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            max_bytes: crate::cache::STEP_CACHE_BYTES,
        }
    }

    /// Overrides the maximum retained byte cap for LRU eviction.
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// The cache root folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The `step/` subdirectory holding `.mesh` cache entries.
    pub fn step_dir(&self) -> PathBuf {
        self.root.join("step")
    }

    /// Deterministic `.mesh` path for `(step_sha256, converter_version)`.
    pub fn entry_path(&self, step_sha256: &str, converter_version: &str) -> PathBuf {
        let key = cache_key(step_sha256, converter_version);
        self.step_dir().join(format!("{}.mesh", &key[..32]))
    }

    /// Deterministic optional sidecar JSON metadata path for `(step_sha256, converter_version)`.
    pub fn sidecar_meta_path(&self, step_sha256: &str, converter_version: &str) -> PathBuf {
        let key = cache_key(step_sha256, converter_version);
        self.step_dir().join(format!("{}.brep.json", &key[..32]))
    }

    /// Reads and validates a cached `.mesh` payload, updating its LRU timestamp on hit.
    pub fn get(&self, step_sha256: &str, converter_version: &str) -> Option<Vec<u8>> {
        let path = self.entry_path(step_sha256, converter_version);
        let bytes = std::fs::read(&path).ok()?;
        if crate::payload::header(&bytes).is_err() {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        crate::cache::used(&path);
        Some(bytes)
    }

    /// Reads an optional sidecar B-rep metadata JSON object if present.
    pub fn get_meta(&self, step_sha256: &str, converter_version: &str) -> Option<serde_json::Value> {
        let path = self.sidecar_meta_path(step_sha256, converter_version);
        let bytes = std::fs::read(&path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Atomically stores a validated `.mesh` payload in the cache and enforces the LRU cap.
    pub fn put(
        &self,
        step_sha256: &str,
        converter_version: &str,
        mesh_bytes: &[u8],
    ) -> Result<PathBuf> {
        if mesh_bytes.is_empty() {
            bail!("refusing to cache an empty scene payload");
        }
        crate::payload::header(mesh_bytes).context("refusing to cache invalid scene payload")?;
        let dir = self.step_dir();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create STEP cache dir {}", dir.display()))?;
        let target = self.entry_path(step_sha256, converter_version);
        let tmp = scratch_path(&dir, &cache_key(step_sha256, converter_version)[..16]);
        if let Err(err) = std::fs::write(&tmp, mesh_bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err)
                .with_context(|| format!("cannot write STEP cache temp file {}", tmp.display()));
        }
        if let Err(err) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err)
                .with_context(|| format!("cannot commit STEP cache file {}", target.display()));
        }
        crate::cache::trim_step_cache(&dir, self.max_bytes);
        Ok(target)
    }

    /// Atomically stores an optional sidecar B-rep metadata JSON document.
    pub fn put_meta(
        &self,
        step_sha256: &str,
        converter_version: &str,
        meta: &serde_json::Value,
    ) -> Result<PathBuf> {
        let dir = self.step_dir();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create STEP cache dir {}", dir.display()))?;
        let target = self.sidecar_meta_path(step_sha256, converter_version);
        let tmp = scratch_path(&dir, "meta");
        let bytes = serde_json::to_vec(meta)?;
        if let Err(err) = std::fs::write(&tmp, &bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err).with_context(|| format!("cannot write metadata {}", tmp.display()));
        }
        if let Err(err) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err).with_context(|| format!("cannot commit metadata {}", target.display()));
        }
        Ok(target)
    }

    /// Returns cached `.mesh` bytes if present, otherwise invokes `convert` and caches its output.
    /// The returned boolean is `true` on cache hit and `false` on cold conversion.
    pub fn get_or_convert<F>(
        &self,
        step_sha256: &str,
        converter_version: &str,
        convert: F,
    ) -> Result<(Vec<u8>, bool)>
    where
        F: FnOnce() -> Result<Vec<u8>>,
    {
        if let Some(hit) = self.get(step_sha256, converter_version) {
            return Ok((hit, true));
        }
        let fresh = convert()?;
        self.put(step_sha256, converter_version, &fresh)?;
        Ok((fresh, false))
    }

    /// Counts cached `.mesh` entries and total retained bytes.
    pub fn stats(&self) -> StepCacheStats {
        let dir = self.step_dir();
        let mut entries = 0usize;
        let mut total_bytes = 0u64;
        if let Ok(read_dir) = std::fs::read_dir(&dir) {
            for entry in read_dir.flatten() {
                if entry.path().extension().is_some_and(|e| e == "mesh")
                    && let Ok(meta) = entry.metadata()
                {
                    entries += 1;
                    total_bytes += meta.len();
                }
            }
        }
        StepCacheStats {
            root: self.root.clone(),
            entries,
            total_bytes,
        }
    }

    /// Removes all cached `.mesh` and `.brep.json` entries in this cache, returning files deleted.
    pub fn clear(&self) -> Result<usize> {
        let dir = self.step_dir();
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            return Ok(0);
        };
        let mut removed = 0usize;
        for entry in read_dir.flatten() {
            let path = entry.path();
            if path.is_file() && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

fn scratch_path(dir: &Path, stem: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    dir.join(format!(
        ".{stem}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn deterministic_sha256_disk_cache_hits_under_25ms_warm() {
        let root = std::env::temp_dir().join(format!("bomcad-step-disk-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = StepDiskCache::new(&root);

        let solid = crate::tests::faced_cube();
        let scene = crate::tests::scene(vec![solid]);
        let mesh_bytes = crate::write_payload(&scene).unwrap();
        let step_digest = sha256_bytes(b"ISO-10303-21; mock step content rev A");
        let ver = "node-occt-v1";

        let mut cold_runs = 0usize;
        let (first, hit1) = cache
            .get_or_convert(&step_digest, ver, || {
                cold_runs += 1;
                Ok(mesh_bytes.clone())
            })
            .unwrap();
        assert!(!hit1);
        assert_eq!(cold_runs, 1);
        assert_eq!(first, mesh_bytes);

        // Warm hit: must skip converter and complete well under 25 ms
        let started = Instant::now();
        let (second, hit2) = cache
            .get_or_convert(&step_digest, ver, || {
                cold_runs += 1;
                Ok(mesh_bytes.clone())
            })
            .unwrap();
        let warm_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert!(hit2);
        assert_eq!(cold_runs, 1);
        assert_eq!(second, mesh_bytes);
        assert!(warm_ms < 25.0, "expected warm cache read < 25 ms, got {warm_ms:.2} ms");

        // Changing converter version forces cache miss
        let (_, hit3) = cache
            .get_or_convert(&step_digest, "node-occt-v2", || {
                cold_runs += 1;
                Ok(mesh_bytes.clone())
            })
            .unwrap();
        assert!(!hit3);
        assert_eq!(cold_runs, 2);

        // Changing STEP bytes forces cache miss
        let rev_b_digest = sha256_bytes(b"ISO-10303-21; mock step content rev B");
        let (_, hit4) = cache
            .get_or_convert(&rev_b_digest, ver, || {
                cold_runs += 1;
                Ok(mesh_bytes.clone())
            })
            .unwrap();
        assert!(!hit4);
        assert_eq!(cold_runs, 3);

        assert_eq!(cache.stats().entries, 3);
        let deleted = cache.clear().unwrap();
        assert_eq!(deleted, 3);
        assert_eq!(cache.stats().entries, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_cache_entry_is_evicted_and_reconverted() {
        let root = std::env::temp_dir().join(format!("bomcad-step-disk-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = StepDiskCache::new(&root);
        let digest = sha256_bytes(b"corrupt test");
        let path = cache.entry_path(&digest, "v1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not a valid mesh header").unwrap();

        assert!(cache.get(&digest, "v1").is_none());
        assert!(!path.exists(), "corrupt entry must be cleaned up");
        let _ = std::fs::remove_dir_all(&root);
    }
}
