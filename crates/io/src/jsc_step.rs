//! In-process STEP converter backed by macOS JavaScriptCore and replaceable on-disk
//! `occt-import-js` (LGPL-2.1) WebAssembly assets.
//!
//! `occt-import-js.js` and `occt-import-js.wasm` are read from disk at runtime rather than
//! embedded into the Rust binary so end users can inspect or replace them independently.
//! Bomcad's own MIT glue scripts (`step/convert.cjs`, `step/jsc.js`) are preferred from disk
//! when present beside the WebAssembly assets and fall back to embedded copies when absent.

use crate::StepConverter;
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const EMBEDDED_CONVERT_CJS: &str = include_str!("../../../step/convert.cjs");
const EMBEDDED_JSC_JS: &str = include_str!("../../../step/jsc.js");

/// Discovered on-disk locations for the standalone replaceable STEP conversion assets.
///
/// `convert_cjs` and `jsc_js` hold on-disk paths when present in the discovered directory,
/// or empty paths when `JscStepConverter` uses the embedded MIT glue scripts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepAssets {
    pub occt_js: PathBuf,
    pub occt_wasm: PathBuf,
    pub convert_cjs: PathBuf,
    pub jsc_js: PathBuf,
}

impl StepAssets {
    /// Directory containing `occt-import-js.js` and `occt-import-js.wasm` (also served at `/step/*`).
    pub fn occt_dir(&self) -> &Path {
        self.occt_js.parent().unwrap_or_else(|| Path::new("."))
    }

    /// Directory containing `convert.cjs` and `jsc.js`, falling back to `occt_dir()` when embedded.
    pub fn scripts_dir(&self) -> &Path {
        if !self.convert_cjs.as_os_str().is_empty() {
            self.convert_cjs.parent().unwrap_or_else(|| self.occt_dir())
        } else {
            self.occt_dir()
        }
    }
}

fn find_occt_pair(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    if !dir.is_dir() {
        return None;
    }
    let flat_js = dir.join("occt-import-js.js");
    let flat_wasm = dir.join("occt-import-js.wasm");
    if flat_js.is_file() && flat_wasm.is_file() {
        return Some((flat_js, flat_wasm));
    }

    let nm_dist = dir.join("node_modules").join("occt-import-js").join("dist");
    let nm_js = nm_dist.join("occt-import-js.js");
    let nm_wasm = nm_dist.join("occt-import-js.wasm");
    if nm_js.is_file() && nm_wasm.is_file() {
        return Some((nm_js, nm_wasm));
    }
    None
}

fn try_step_dir(dir: &Path) -> Option<StepAssets> {
    let (occt_js, occt_wasm) = find_occt_pair(dir)?;
    let convert_path = dir.join("convert.cjs");
    let jsc_path = dir.join("jsc.js");
    Some(StepAssets {
        occt_js,
        occt_wasm,
        convert_cjs: if convert_path.is_file() {
            convert_path
        } else {
            PathBuf::new()
        },
        jsc_js: if jsc_path.is_file() {
            jsc_path
        } else {
            PathBuf::new()
        },
    })
}

fn user_step_support_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|p| !p.is_empty())
            .map(|home| PathBuf::from(home).join("Library/Application Support/Bomcad/step"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|p| !p.is_empty()) {
            return Some(PathBuf::from(xdg).join("bomcad/step"));
        }
        std::env::var_os("HOME")
            .filter(|p| !p.is_empty())
            .map(|home| PathBuf::from(home).join(".local/share/bomcad/step"))
    }
}

fn build_workspace_step_dirs() -> [PathBuf; 2] {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    [
        manifest_dir.join("../../step"),
        manifest_dir.join("../../desktop/tauri/src-tauri/resources/step"),
    ]
}

/// Resolves standalone on-disk STEP assets (`occt-import-js.js`, `occt-import-js.wasm`, and
/// optional on-disk `convert.cjs`, `jsc.js`) in priority order:
/// 1. `BOMCAD_STEP_DIR` env var
/// 2. `<exe_dir>/../Resources/step` and `<exe_dir>/../Resources/resources/step` (packaged macOS `.app`)
/// 3. `<exe_dir>/resources/step` and `<exe_dir>/step`
/// 4. Ancestors of `<exe_dir>` and `current_dir()`:
///    `<dir>/step`, `<dir>/desktop/tauri/src-tauri/resources/step`, `<dir>/web/app/public/step`
/// 5. User-replaceable application support directory
///    (`$HOME/Library/Application Support/Bomcad/step` on macOS;
///    `$XDG_DATA_HOME/bomcad/step` or `$HOME/.local/share/bomcad/step` on Unix)
/// 6. Build-workspace on-disk fallback (`<workspace>/step` and
///    `<workspace>/desktop/tauri/src-tauri/resources/step`)
pub fn discover_step_assets() -> Option<StepAssets> {
    if let Some(env_dir) = std::env::var_os("BOMCAD_STEP_DIR").filter(|p| !p.is_empty()) {
        let dir = PathBuf::from(env_dir);
        if let Some(found) = try_step_dir(&dir) {
            return Some(found);
        }
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf));

    if let Some(ref dir) = exe_dir {
        let direct_candidates = [
            dir.join("../Resources/step"),
            dir.join("../Resources/resources/step"),
            dir.join("resources/step"),
            dir.join("step"),
        ];
        for cand in &direct_candidates {
            if let Some(found) = try_step_dir(cand) {
                return Some(found);
            }
        }
    }

    let mut roots = Vec::new();
    if let Some(dir) = exe_dir {
        roots.push(dir);
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }

    for root in &roots {
        for anc in root.ancestors() {
            for rel in [
                "step",
                "desktop/tauri/src-tauri/resources/step",
                "web/app/public/step",
            ] {
                let cand = anc.join(rel);
                if let Some(found) = try_step_dir(&cand) {
                    return Some(found);
                }
            }
        }
    }

    if let Some(support_dir) = user_step_support_dir()
        && let Some(found) = try_step_dir(&support_dir)
    {
        return Some(found);
    }

    for cand in build_workspace_step_dirs() {
        if let Some(found) = try_step_dir(&cand) {
            return Some(found);
        }
    }

    None
}

/// Discovers a directory containing `occt-import-js.js` and `occt-import-js.wasm` for serving `/step/*`
/// over HTTP (including browser-only WebAssembly folders that do not carry `jsc.js`).
pub fn discover_step_web_dir(extra_roots: &[&Path]) -> Option<PathBuf> {
    let resolve_occt_dir = |dir: &Path| {
        find_occt_pair(dir).map(|(js, _)| js.parent().unwrap_or(dir).to_path_buf())
    };

    if let Some(env_dir) = std::env::var_os("BOMCAD_STEP_DIR").filter(|p| !p.is_empty()) {
        let dir = PathBuf::from(env_dir);
        if let Some(found) = resolve_occt_dir(&dir) {
            return Some(found);
        }
    }

    for root in extra_roots {
        let direct = root.join("step");
        if let Some(found) = resolve_occt_dir(&direct) {
            return Some(found);
        }
        if let Some(found) = resolve_occt_dir(root) {
            return Some(found);
        }
    }

    if let Some(assets) = discover_step_assets() {
        return Some(assets.occt_dir().to_path_buf());
    }

    let mut roots = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        for rel in [
            "../Resources/step",
            "../Resources/resources/step",
            "resources/step",
            "step",
        ] {
            let cand = dir.join(rel);
            if let Some(found) = resolve_occt_dir(&cand) {
                return Some(found);
            }
        }
        roots.push(dir);
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    for root in &roots {
        for anc in root.ancestors() {
            for rel in [
                "step/node_modules/occt-import-js/dist",
                "step",
                "desktop/tauri/src-tauri/resources/step",
                "web/app/public/step",
            ] {
                let cand = anc.join(rel);
                if let Some(found) = resolve_occt_dir(&cand) {
                    return Some(found);
                }
            }
        }
    }
    if let Some(support_dir) = user_step_support_dir()
        && let Some(found) = resolve_occt_dir(&support_dir)
    {
        return Some(found);
    }
    for cand in build_workspace_step_dirs() {
        if let Some(found) = resolve_occt_dir(&cand) {
            return Some(found);
        }
    }
    None
}

/// In-process macOS JavaScriptCore [`StepConverter`] requiring no Node.js runtime.
#[derive(Clone, Debug)]
pub struct JscStepConverter {
    assets: StepAssets,
}

impl JscStepConverter {
    /// Constructs a converter using explicit standalone on-disk [`StepAssets`].
    pub fn from_assets(assets: StepAssets) -> Self {
        Self { assets }
    }

    /// Discovers standalone replaceable STEP assets on disk and returns a ready converter on macOS.
    #[cfg(target_os = "macos")]
    pub fn discover() -> Option<Self> {
        discover_step_assets().map(Self::from_assets)
    }

    /// Returns `None` on non-macOS targets where Apple JavaScriptCore is unavailable.
    #[cfg(not(target_os = "macos"))]
    pub fn discover() -> Option<Self> {
        None
    }

    /// Returns the resolved on-disk asset paths.
    pub fn assets(&self) -> &StepAssets {
        &self.assets
    }

    fn read_convert_cjs(&self) -> Result<String> {
        if self.assets.convert_cjs.as_os_str().is_empty() {
            Ok(EMBEDDED_CONVERT_CJS.to_string())
        } else {
            std::fs::read_to_string(&self.assets.convert_cjs).with_context(|| {
                format!(
                    "could not read STEP converter script {}",
                    self.assets.convert_cjs.display()
                )
            })
        }
    }

    fn read_jsc_js(&self) -> Result<String> {
        if self.assets.jsc_js.as_os_str().is_empty() {
            Ok(EMBEDDED_JSC_JS.to_string())
        } else {
            std::fs::read_to_string(&self.assets.jsc_js).with_context(|| {
                format!(
                    "could not read STEP converter script {}",
                    self.assets.jsc_js.display()
                )
            })
        }
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn bomcad_jsc_convert_step(
        occt_js: *const std::ffi::c_char,
        convert_cjs: *const std::ffi::c_char,
        jsc_js: *const std::ffi::c_char,
        wasm_bytes: *const u8,
        wasm_len: usize,
        step_bytes: *const u8,
        step_len: usize,
        name: *const std::ffi::c_char,
        src_sha256: *const std::ffi::c_char,
        out_bytes: *mut *mut u8,
        out_len: *mut usize,
        out_err: *mut *mut std::ffi::c_char,
    ) -> std::ffi::c_int;

    fn bomcad_jsc_free(ptr: *mut std::ffi::c_void);
}

impl StepConverter for JscStepConverter {
    fn version(&self) -> Result<String> {
        let mut hash = Sha256::new();
        let occt_bytes = std::fs::read(&self.assets.occt_js).with_context(|| {
            format!(
                "could not read STEP converter script {}",
                self.assets.occt_js.display()
            )
        })?;
        hash.update(&occt_bytes);
        hash.update([0u8]);
        let convert_cjs = self.read_convert_cjs()?;
        hash.update(convert_cjs.as_bytes());
        hash.update([0u8]);
        let jsc_js = self.read_jsc_js()?;
        hash.update(jsc_js.as_bytes());

        let wasm_len = std::fs::metadata(&self.assets.occt_wasm)
            .with_context(|| {
                format!(
                    "could not inspect STEP converter WebAssembly module {}",
                    self.assets.occt_wasm.display()
                )
            })?
            .len();
        let digest_hex = format!("{:x}", hash.finalize());
        let short = &digest_hex[..16.min(digest_hex.len())];
        Ok(format!("jsc occt-import-js {short} wasm {wasm_len}"))
    }

    #[cfg(target_os = "macos")]
    fn convert(&self, step: &Path, out: &Path) -> Result<()> {
        use std::ffi::{CStr, CString};

        let occt_js = std::fs::read_to_string(&self.assets.occt_js)
            .context("could not read occt-import-js.js")?;
        let convert_cjs = self.read_convert_cjs().context("could not read convert.cjs")?;
        let jsc_js = self.read_jsc_js().context("could not read jsc.js")?;
        let wasm_bytes = std::fs::read(&self.assets.occt_wasm)
            .context("could not read occt-import-js.wasm")?;
        let step_bytes = std::fs::read(step).context("could not read the STEP file")?;
        let src_sha256 = crate::digest(&step_bytes);

        let display_name = step
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty() && !n.starts_with("bomcad-"))
            .unwrap_or("model.step");

        let c_occt = CString::new(occt_js).context("occt-import-js.js contains a NUL byte")?;
        let c_convert = CString::new(convert_cjs).context("convert.cjs contains a NUL byte")?;
        let c_jsc = CString::new(jsc_js).context("jsc.js contains a NUL byte")?;
        let c_name = CString::new(display_name).context("STEP filename contains a NUL byte")?;
        let c_sha = CString::new(src_sha256).context("SHA-256 contains a NUL byte")?;

        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: usize = 0;
        let mut err_ptr: *mut std::ffi::c_char = std::ptr::null_mut();

        let rc = unsafe {
            bomcad_jsc_convert_step(
                c_occt.as_ptr(),
                c_convert.as_ptr(),
                c_jsc.as_ptr(),
                wasm_bytes.as_ptr(),
                wasm_bytes.len(),
                step_bytes.as_ptr(),
                step_bytes.len(),
                c_name.as_ptr(),
                c_sha.as_ptr(),
                &mut out_ptr,
                &mut out_len,
                &mut err_ptr,
            )
        };

        if rc != 0 {
            let err_msg = if !err_ptr.is_null() {
                let s = unsafe { CStr::from_ptr(err_ptr) }
                    .to_string_lossy()
                    .into_owned();
                unsafe { bomcad_jsc_free(err_ptr.cast()) };
                s
            } else {
                "STEP geometry conversion failed".to_string()
            };
            if !out_ptr.is_null() {
                unsafe { bomcad_jsc_free(out_ptr.cast()) };
            }
            let clean = crate::step::sanitize_step_error(&err_msg, Some(display_name));
            bail!("{clean}");
        }

        if out_ptr.is_null() || out_len == 0 {
            if !out_ptr.is_null() {
                unsafe { bomcad_jsc_free(out_ptr.cast()) };
            }
            bail!("STEP conversion produced no geometry for {display_name}");
        }

        let scene_bytes = unsafe { std::slice::from_raw_parts(out_ptr, out_len) }.to_vec();
        unsafe { bomcad_jsc_free(out_ptr.cast()) };
        if !err_ptr.is_null() {
            unsafe { bomcad_jsc_free(err_ptr.cast()) };
        }

        std::fs::write(out, &scene_bytes)
            .context("could not save converted STEP geometry")?;
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn convert(&self, _step: &Path, _out: &Path) -> Result<()> {
        bail!("in-process JavaScriptCore STEP conversion is only available on macOS")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_step_error_removes_temp_staging_paths() {
        let raw = "cannot parse /private/tmp/bomcad-1234-deadbeef.step: unexpected EOF at /private/var/folders/ab/cd/T/bomcad-567.step and /var/folders/xy/z/T/bomcad-890.step";
        let clean = crate::step::sanitize_step_error(raw, Some("valve_body.step"));
        assert!(!clean.contains("/private/tmp/"), "temp path leaked: {clean}");
        assert!(
            !clean.contains("/private/var/folders/"),
            "private var/folders path leaked: {clean}"
        );
        assert!(
            !clean.contains("/private"),
            "partial private prefix leaked: {clean}"
        );
        assert!(!clean.contains("/var/folders/"), "var/folders path leaked: {clean}");
        assert!(clean.contains("valve_body.step"), "clean filename missing: {clean}");
    }

    #[test]
    fn discover_step_assets_finds_repo_step_files() {
        let assets = discover_step_assets().expect("repo step assets should be discoverable");
        assert!(assets.occt_js.is_file());
        assert!(assets.occt_wasm.is_file());
        assert!(assets.convert_cjs.is_file());
        assert!(assets.jsc_js.is_file());
        #[cfg(target_os = "macos")]
        {
            let conv = JscStepConverter::discover().expect("macOS JSC STEP converter");
            let ver = conv.version().expect("JSC STEP converter version");
            assert!(ver.starts_with("jsc occt-import-js "));
        }
    }

    #[test]
    fn try_step_dir_accepts_occt_only_folder_with_embedded_mit_scripts() {
        let root = std::env::temp_dir().join(format!(
            "bomcad-step-occt-only-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");
        std::fs::write(root.join("occt-import-js.js"), "// stub").expect("write occt js");
        std::fs::write(root.join("occt-import-js.wasm"), [0u8, 1, 2, 3]).expect("write occt wasm");

        let assets = try_step_dir(&root).expect("occt-only dir should resolve");
        assert_eq!(assets.occt_js, root.join("occt-import-js.js"));
        assert_eq!(assets.occt_wasm, root.join("occt-import-js.wasm"));
        assert!(assets.convert_cjs.as_os_str().is_empty());
        assert!(assets.jsc_js.as_os_str().is_empty());
        assert_eq!(assets.scripts_dir(), root.as_path());

        let conv = JscStepConverter::from_assets(assets);
        let ver = conv.version().expect("version with embedded MIT scripts");
        assert!(ver.starts_with("jsc occt-import-js "));
        assert!(ver.ends_with(" wasm 4"));

        // On-disk glue scripts take precedence when present beside the LGPL assets.
        std::fs::write(root.join("convert.cjs"), "// custom convert").expect("write convert.cjs");
        std::fs::write(root.join("jsc.js"), "// custom jsc").expect("write jsc.js");
        let with_disk = try_step_dir(&root).expect("dir with disk scripts should resolve");
        assert_eq!(with_disk.convert_cjs, root.join("convert.cjs"));
        assert_eq!(with_disk.jsc_js, root.join("jsc.js"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn build_workspace_step_dirs_resolve_on_disk_assets() {
        let found = build_workspace_step_dirs()
            .into_iter()
            .find_map(|cand| try_step_dir(&cand))
            .expect("build workspace step dir should resolve on disk");
        assert!(found.occt_js.is_file());
        assert!(found.occt_wasm.is_file());
        assert!(discover_step_web_dir(&[]).is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn jsc_converts_real_bracket_step_with_zero_node() {
        let conv = JscStepConverter::discover().expect("macOS JSC STEP converter");
        let bracket_step = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/bracket/bracket.step");
        assert!(bracket_step.is_file(), "missing {}", bracket_step.display());
        let out = std::env::temp_dir().join(format!(
            "bomcad-jsc-bracket-test-{}.mesh",
            std::process::id()
        ));
        conv.convert(&bracket_step, &out)
            .expect("JSC must convert bracket.step without Node.js");
        let flat = std::fs::read(&out).expect("read converted scene");
        let _ = std::fs::remove_file(&out);
        let scene = crate::payload::decode(&flat, None).expect("decode JSC flat scene");
        assert!(!scene.solids.is_empty(), "bracket.step must produce solids");
        assert!(
            scene.triangle_count() > 500,
            "bracket.step must produce real mesh geometry, got {} triangles",
            scene.triangle_count()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn jsc_converts_bracket_step_with_embedded_mit_scripts_and_disk_occt() {
        let discovered = discover_step_assets().expect("repo step assets");
        let embedded_only = StepAssets {
            occt_js: discovered.occt_js,
            occt_wasm: discovered.occt_wasm,
            convert_cjs: PathBuf::new(),
            jsc_js: PathBuf::new(),
        };
        let conv = JscStepConverter::from_assets(embedded_only);
        let bracket_step = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/bracket/bracket.step");
        let out = std::env::temp_dir().join(format!(
            "bomcad-jsc-embedded-bracket-test-{}.mesh",
            std::process::id()
        ));
        conv.convert(&bracket_step, &out)
            .expect("JSC should convert bracket.step with embedded MIT glue scripts");
        let flat = std::fs::read(&out).expect("read converted scene");
        let _ = std::fs::remove_file(&out);
        let scene = crate::payload::decode(&flat, None).expect("decode scene");
        assert!(!scene.solids.is_empty());
    }
}

