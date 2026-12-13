//! The built-in sample: `examples/pump-mount`, carried inside the engine and unpacked into the cache.
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The sample's folder name, as unpacked.
pub const NAME: &str = "pump-mount";

macro_rules! files {
    ($($path:literal),* $(,)?) => {
        /// Every file of the sample, from its root, models before the prints sliced from them.
        pub const FILES: &[(&str, &[u8])] = &[$(($path, include_bytes!(concat!("../../../examples/pump-mount/", $path)))),*];
    };
}

files![
    "README.md",
    "bomcad.toml",
    "bomcad.rules.toml",
    "parts.json",
    "stock.json",
    "pump_mount.py",
    "cad/pump-mount.mesh",
    "cad/bracket.stl",
    "prints/bracket.gcode.3mf",
    "docs/assembly.pdf",
    "docs/assembly.pdf.json",
    "changes/2026-12-10-0930-thicker-foot/entry.md",
    "changes/2026-12-10-0930-thicker-foot/views.json",
    "changes/2026-12-10-0930-thicker-foot/1-before.png",
    "changes/2026-12-10-0930-thicker-foot/1-after.png",
    "changes/2026-12-10-0930-thicker-foot/2-before.png",
    "changes/2026-12-10-0930-thicker-foot/2-after.png",
];

/// Writes the sample under `<cache>/sample/pump-mount`, leaving files that already hold the
/// same bytes untouched, and returns its folder.
pub fn unpack(cache_dir: &Path) -> Result<PathBuf> {
    let root = cache_dir.join("sample").join(NAME);
    for (path, bytes) in FILES {
        let target = root.join(path);
        if std::fs::read(&target).is_ok_and(|old| old == *bytes) {
            continue;
        }
        std::fs::create_dir_all(target.parent().context("a sample file has a folder")?)?;
        std::fs::write(&target, bytes).with_context(|| format!("writing {}", target.display()))?;
    }
    Ok(root)
}
