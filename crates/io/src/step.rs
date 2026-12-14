//! STEP through a converter the host registers, which writes a flat scene file. The command
//! line uses the Node helper `step/import.mjs`; the Mac app registers one that runs the same
//! JavaScript under JavaScriptCore. Conversions run one at a time, and with a cache directory set
//! each is kept, keyed by the STEP file's digest and the converter's version.
use crate::{LoadOptions, place, world_frame};
use anyhow::{Context, Result, bail};
use bomcad_scene::{Format, Scene, Units, Up};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, RwLock},
};

/// Turns a STEP file into a version 3 flat scene file (`FORMATS.md`).
pub trait StepConverter: Send + Sync {
    /// Names the converter and its version. Cached conversions are keyed by it, so a new version
    /// converts every file again.
    fn version(&self) -> Result<String>;

    /// Reads the STEP file at `step` and writes the flat scene file at `out`. An error says, in
    /// plain words, why the file could not be read.
    fn convert(&self, step: &Path, out: &Path) -> Result<()>;
}

struct Host {
    converter: Arc<dyn StepConverter>,
    cache: Option<PathBuf>,
}

static HOST: RwLock<Option<Host>> = RwLock::new(None);

/// One conversion at a time, whoever asks: a folder of STEP files converts in turn.
static CONVERTING: Mutex<()> = Mutex::new(());

/// Makes `converter` the way this process reads STEP files, keeping each conversion under
/// `cache/step/` when `cache` is given. Until this is called, macOS uses the in-process
/// JavaScriptCore converter when standalone `occt-import-js` assets are present, falling back to
/// the Node helper backed by the deterministic SHA-256 disk cache in
/// [`crate::step_cache::default_cache_dir`].
pub fn set_step_converter(converter: Arc<dyn StepConverter>, cache: Option<&Path>) {
    let host = Host { converter, cache: cache.map(Path::to_path_buf) };
    *HOST.write().unwrap_or_else(|e| e.into_inner()) = Some(host);
}

/// Registers `converter` only if no explicit STEP converter has already been configured.
pub fn set_step_converter_if_unset(converter: Arc<dyn StepConverter>, cache: Option<&Path>) -> bool {
    let mut guard = HOST.write().unwrap_or_else(|e| e.into_inner());
    if guard.is_some() {
        return false;
    }
    *guard = Some(Host { converter, cache: cache.map(Path::to_path_buf) });
    true
}

fn host() -> (Arc<dyn StepConverter>, Option<PathBuf>) {
    match &*HOST.read().unwrap_or_else(|e| e.into_inner()) {
        Some(host) => (host.converter.clone(), host.cache.clone()),
        None => {
            let explicit_node_helper =
                std::env::var_os("BOMCAD_STEP_HELPER").is_some_and(|p| !p.is_empty());
            #[cfg(target_os = "macos")]
            if !explicit_node_helper
                && let Some(jsc) = crate::jsc_step::JscStepConverter::discover()
            {
                return (Arc::new(jsc), Some(crate::step_cache::default_cache_dir()));
            }
            (Arc::new(NodeConverter), Some(crate::step_cache::default_cache_dir()))
        }
    }
}

/// Strips internal temporary staging paths (`/private/tmp/bomcad-...`, `/var/folders/...`,
/// `std::env::temp_dir()`) from converter error strings so customers never see OS scratch paths.
pub(crate) fn sanitize_step_error(raw: &str, display_name: Option<&str>) -> String {
    let replacement = display_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with("bomcad-"))
        .unwrap_or("the STEP file");

    let mut prefixes: Vec<String> = vec![
        "/private/tmp/".to_string(),
        "/tmp/".to_string(),
        "/var/folders/".to_string(),
        "/private/var/folders/".to_string(),
    ];
    let tmp_dir = std::env::temp_dir().to_string_lossy().into_owned();
    if !tmp_dir.is_empty() {
        prefixes.push(tmp_dir);
    }

    let mut out = raw.to_string();
    for prefix in &prefixes {
        loop {
            let Some(start) = out.find(prefix.as_str()) else {
                break;
            };
            let rest = &out[start..];
            let end_rel = rest
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, ':' | '"' | '\'' | ')' | ']' | ',' | ';')
                })
                .unwrap_or(rest.len());
            out.replace_range(start..start + end_rel, replacement);
        }
    }
    out
}

const HELPER: &str = "step/import.mjs";

/// Runs `node step/import.mjs <file> --out <scene>`: what the command line reads STEP with.
pub struct NodeConverter;

impl NodeConverter {
    /// `BOMCAD_STEP_HELPER`, else `step/import.mjs` in the running executable's directory or
    /// any directory above it, else in the current directory or any directory above it.
    fn helper() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("BOMCAD_STEP_HELPER").filter(|p| !p.is_empty()) {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Ok(path);
            }
            bail!("BOMCAD_STEP_HELPER names {}, which is not a file", path.display());
        }
        let mut starts = Vec::new();
        if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
            starts.push(dir);
        }
        if let Ok(dir) = std::env::current_dir() {
            starts.push(dir);
        }
        for start in &starts {
            for dir in start.ancestors() {
                let candidate = dir.join(HELPER);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
        bail!(
            "reading STEP needs the helper {HELPER}, which was not found beside or above the bomcad executable \
             or above the current directory; set BOMCAD_STEP_HELPER to its path"
        )
    }
}

impl StepConverter for NodeConverter {
    /// The digest of the helper and the conversion script beside it.
    fn version(&self) -> Result<String> {
        let helper = Self::helper()?;
        let mut hash = Sha256::new();
        for path in [helper.clone(), helper.with_file_name("convert.cjs")] {
            hash.update(std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?);
        }
        Ok(format!("node {:x}", hash.finalize()))
    }

    fn convert(&self, step: &Path, out: &Path) -> Result<()> {
        let helper = Self::helper()?;
        let output = match Command::new("node")
            .arg(&helper)
            .arg(step)
            .arg("--out")
            .arg(out)
            .arg("--brep-summary")
            .output()
        {
            Ok(output) => output,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
                "reading STEP needs Node.js: `node` is not on PATH; install Node.js and run `npm install` in the \
                 directory holding {}",
                helper.display()
            ),
            Err(e) => return Err(e).context("cannot start `node`"),
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(12).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            let display_name = step.file_name().and_then(|n| n.to_str());
            let clean_tail = sanitize_step_error(&tail.join("\n"), display_name);
            bail!("the STEP converter failed ({}):\n{clean_tail}", output.status);
        }
        Ok(())
    }
}

/// A file name no other conversion in this or another process uses at the same time.
fn scratch(dir: &Path, stem: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    dir.join(format!(".{stem}.{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// Where the cache under `dir` keeps the conversion of STEP bytes whose digest is `digest`.
fn conversion_path(converter: &dyn StepConverter, dir: &Path, digest: &str) -> Result<PathBuf> {
    let version = converter.version()?;
    Ok(crate::step_cache::StepDiskCache::new(dir).entry_path(digest, &version))
}

/// The kept conversion of STEP bytes whose SHA-256 is `digest`, when the cache holds one: a flat
/// scene file another keeper of the same scene can link to rather than copy.
pub fn kept_conversion(digest: &str) -> Option<PathBuf> {
    let (converter, cache) = host();
    let path = conversion_path(converter.as_ref(), &cache?, digest).ok()?;
    path.is_file().then_some(path)
}

/// The flat scene file for STEP bytes whose digest is `digest`, read from `step` (a file holding
/// those bytes): from the cache when it holds them, else converted now.
fn flat(step: &Path, digest: &str) -> Result<Vec<u8>> {
    let (converter, cache) = host();
    let cached = match &cache {
        Some(dir) => Some(conversion_path(converter.as_ref(), dir, digest)?),
        None => None,
    };
    let kept = || {
        let bytes = std::fs::read(cached.as_deref()?).ok()?;
        crate::cache::used(cached.as_deref()?);
        crate::payload::header(&bytes).is_ok().then_some(bytes)
    };
    if let Some(bytes) = kept() {
        return Ok(bytes);
    }
    let _turn = CONVERTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(bytes) = kept() {
        return Ok(bytes);
    }
    let dir = match &cached {
        Some(path) => {
            let dir = path.parent().expect("cache files are in a folder");
            std::fs::create_dir_all(dir).with_context(|| format!("cannot make the STEP cache folder {}", dir.display()))?;
            dir.to_path_buf()
        }
        None => std::env::temp_dir(),
    };
    let out = scratch(&dir, digest);
    let converted = converter.convert(step, &out).and_then(|()| {
        let bytes = std::fs::read(&out).context("the converter wrote no scene file")?;
        if bytes.is_empty() {
            bail!("the converter wrote an empty scene file");
        }
        crate::payload::header(&bytes).context("the converter's scene file")?;
        Ok(bytes)
    });
    let bytes = match converted {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = std::fs::remove_file(&out);
            return Err(e);
        }
    };
    match &cached {
        Some(path) => {
            if std::fs::rename(&out, path).is_err() {
                let _ = std::fs::remove_file(&out);
            }
            crate::cache::trim_step_cache(&dir, crate::cache::STEP_CACHE_BYTES);
        }
        None => {
            let _ = std::fs::remove_file(&out);
        }
    }
    Ok(bytes)
}

fn finish(flat: &[u8], step_bytes_digest: String, options: &LoadOptions) -> Result<Scene> {
    let mut scene = crate::payload::decode(flat, None).context("the STEP converter's output")?;
    let up = options.up.unwrap_or(Up::Z);
    if up == Up::Y {
        let frame = world_frame(Units::Millimetre, Up::Y);
        for solid in &mut scene.solids {
            place(solid, &frame)?;
        }
    }
    scene.up = up;
    scene.digest = step_bytes_digest;
    scene.format = Format::Step;
    Ok(scene)
}

pub fn load(path: &Path, options: &LoadOptions) -> Result<Scene> {
    let bytes = std::fs::read(path).context("cannot read")?;
    let digest = crate::digest(&bytes);
    drop(bytes);
    let scene = finish(&flat(path, &digest)?, digest, options)?;
    for solid in &scene.solids {
        crate::check(solid)?;
    }
    Ok(scene)
}

pub fn decode(bytes: &[u8], options: &LoadOptions, origin: Option<&Path>) -> Result<Scene> {
    let digest = crate::digest(bytes);
    let clean_name = origin
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty());
    if let Some(path) = origin.filter(|p| std::fs::read(p).is_ok_and(|b| crate::digest(&b) == digest)) {
        return finish(
            &flat(path, &digest).map_err(|e| anyhow::anyhow!("{}", sanitize_step_error(&e.to_string(), clean_name)))?,
            digest,
            options,
        );
    }
    let temp = std::env::temp_dir().join(format!("bomcad-{}-{digest}.step", std::process::id()));
    std::fs::write(&temp, bytes)
        .map_err(|e| anyhow::anyhow!("could not stage STEP file for conversion: {e}"))?;
    let flat_res = flat(&temp, &digest)
        .map_err(|e| anyhow::anyhow!("{}", sanitize_step_error(&e.to_string(), clean_name)));
    let _ = std::fs::remove_file(&temp);
    finish(&flat_res?, digest, options)
}
