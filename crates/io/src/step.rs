//! STEP through the Node helper `step/import.mjs`, which tessellates the file and prints a flat
//! scene file on stdout.
use crate::{LoadOptions, place, world_frame};
use anyhow::{Context, Result, bail};
use bomcad_scene::{Format, Scene, Units, Up};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

const HELPER: &str = "step/import.mjs";

/// `BOMCAD_STEP_HELPER`, else `step/import.mjs` in the running executable's directory or any
/// directory above it, else in the current directory or any directory above it.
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

fn run(step: &Path) -> Result<Vec<u8>> {
    let helper = helper()?;
    let output = match Command::new("node").arg(&helper).arg(step).output() {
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
        bail!("the STEP helper {} failed ({}):\n{}", helper.display(), output.status, tail.join("\n"));
    }
    if output.stdout.is_empty() {
        bail!("the STEP helper {} printed nothing", helper.display());
    }
    Ok(output.stdout)
}

fn finish(flat: &[u8], step_bytes_digest: String, options: &LoadOptions) -> Result<Scene> {
    let mut scene = crate::payload::decode(flat, None).context("the STEP helper's output")?;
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
    let flat = run(path)?;
    let scene = finish(&flat, crate::digest(&bytes), options)?;
    for solid in &scene.solids {
        crate::check(solid)?;
    }
    Ok(scene)
}

pub fn decode(bytes: &[u8], options: &LoadOptions, origin: Option<&Path>) -> Result<Scene> {
    let digest = crate::digest(bytes);
    if let Some(path) = origin.filter(|p| std::fs::read(p).is_ok_and(|b| crate::digest(&b) == digest)) {
        return finish(&run(path)?, digest, options);
    }
    let temp = std::env::temp_dir().join(format!("bomcad-{}-{digest}.step", std::process::id()));
    std::fs::write(&temp, bytes).with_context(|| format!("cannot write {}", temp.display()))?;
    let flat = run(&temp);
    let _ = std::fs::remove_file(&temp);
    finish(&flat?, digest, options)
}
