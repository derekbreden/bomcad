//! Zero-Node in-process STEP converter backed by macOS JavaScriptCore + replaceable on-disk
//! `occt-import-js` (LGPL-2.1) WebAssembly assets.
//!
//! `occt-import-js.js` and `occt-import-js.wasm` are ALWAYS read from disk and NEVER embedded
//! into the Rust binary so end users can inspect or swap them independently.

use crate::StepConverter;
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Discovered on-disk locations for the standalone replaceable STEP conversion assets.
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

    /// Directory containing `convert.cjs` and `jsc.js`.
    pub fn scripts_dir(&self) -> &Path {
        self.convert_cjs.parent().unwrap_or_else(|| Path::new("."))
    }
}

fn try_step_dir(dir: &Path) -> Option<StepAssets> {
    if !dir.is_dir() {
        return None;
    }
    let convert_cjs = dir.join("convert.cjs");
    let jsc_js = dir.join("jsc.js");
    if !convert_cjs.is_file() || !jsc_js.is_file() {
        return None;
    }

    let flat_js = dir.join("occt-import-js.js");
    let flat_wasm = dir.join("occt-import-js.wasm");
    if flat_js.is_file() && flat_wasm.is_file() {
        return Some(StepAssets {
            occt_js: flat_js,
            occt_wasm: flat_wasm,
            convert_cjs,
            jsc_js,
        });
    }

    let nm_dist = dir.join("node_modules").join("occt-import-js").join("dist");
    let nm_js = nm_dist.join("occt-import-js.js");
    let nm_wasm = nm_dist.join("occt-import-js.wasm");
    if nm_js.is_file() && nm_wasm.is_file() {
        return Some(StepAssets {
            occt_js: nm_js,
            occt_wasm: nm_wasm,
            convert_cjs,
            jsc_js,
        });
    }
    None
}

/// Resolves standalone on-disk STEP assets (`occt-import-js.js`, `occt-import-js.wasm`,
/// `convert.cjs`, `jsc.js`) in priority order:
/// 1. `BOMCAD_STEP_DIR` env var
/// 2. `<exe_dir>/../Resources/step` and `<exe_dir>/../Resources/resources/step` (packaged macOS `.app`)
/// 3. `<exe_dir>/resources/step` and `<exe_dir>/step`
/// 4. Ancestors of `<exe_dir>` and `current_dir()`:
///    `<dir>/step`, `<dir>/desktop/tauri/src-tauri/resources/step`, `<dir>/web/app/public/step`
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

    None
}

/// Discovers a directory containing `occt-import-js.js` and `occt-import-js.wasm` for serving `/step/*`
/// over HTTP (including browser-only WebAssembly folders that may not carry `jsc.js`).
pub fn discover_step_web_dir(extra_roots: &[&Path]) -> Option<PathBuf> {
    let has_occt = |dir: &Path| {
        dir.join("occt-import-js.js").is_file() && dir.join("occt-import-js.wasm").is_file()
    };

    if let Some(env_dir) = std::env::var_os("BOMCAD_STEP_DIR").filter(|p| !p.is_empty()) {
        let dir = PathBuf::from(env_dir);
        if has_occt(&dir) {
            return Some(dir);
        }
        let nm = dir.join("node_modules/occt-import-js/dist");
        if has_occt(&nm) {
            return Some(nm);
        }
    }

    for root in extra_roots {
        let direct = root.join("step");
        if has_occt(&direct) {
            return Some(direct);
        }
        if has_occt(root) {
            return Some((*root).to_path_buf());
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
            if has_occt(&cand) {
                return Some(cand);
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
                if has_occt(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// In-process macOS JavaScriptCore [`StepConverter`] requiring zero Node.js runtime.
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
        for (idx, path) in [
            &self.assets.occt_js,
            &self.assets.convert_cjs,
            &self.assets.jsc_js,
        ]
        .iter()
        .enumerate()
        {
            if idx > 0 {
                hash.update([0u8]);
            }
            let bytes = std::fs::read(path)
                .with_context(|| format!("could not read STEP converter script {}", path.display()))?;
            hash.update(&bytes);
        }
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
        let convert_cjs = std::fs::read_to_string(&self.assets.convert_cjs)
            .context("could not read convert.cjs")?;
        let jsc_js = std::fs::read_to_string(&self.assets.jsc_js)
            .context("could not read jsc.js")?;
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
        let raw = "cannot parse /private/tmp/bomcad-1234-deadbeef.step: unexpected EOF at /var/folders/ab/cd/T/bomcad-567.step";
        let clean = crate::step::sanitize_step_error(raw, Some("valve_body.step"));
        assert!(!clean.contains("/private/tmp/"), "temp path leaked: {clean}");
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
}

