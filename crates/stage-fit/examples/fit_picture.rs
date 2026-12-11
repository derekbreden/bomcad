//! Draws a fit on an off-screen stage, the way the app shows it, and says how long it took.
//!
//! ```sh
//! cargo run --release -p bomcad-stage-fit --example fit_picture -- \
//!     --project examples/pump-mount --fit pump-on-bracket --out /tmp/fit.png --pose apart
//! cargo run --release -p bomcad-stage-fit --example fit_picture -- \
//!     --scene model.mesh --a 'bracket' --b 'frame' --meant 0.1,0.3 --out /tmp/fit.png
//! ```
//!
//! Prints one JSON object: when the parts were on the stage and when their colours arrived (ms
//! from opening), the measurement's own time, the mean and worst time to draw a frame while
//! orbiting, and the readout.

use anyhow::{Context, Result, bail};
use bomcad_render::model::Stage;
use bomcad_render::viewport::{Emit, Viewport};
use bomcad_service::{FitSides, SceneFile, Service, StageSpec};
use bomcad_stage_fit::Fit;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

fn numbers<const N: usize>(text: &str) -> Result<[f64; N]> {
    let v: Vec<f64> = text.split(',').map(|t| if t.trim() == "inf" { Ok(f64::INFINITY) } else { t.trim().parse() }).collect::<Result<_, _>>()?;
    v.try_into().map_err(|_| anyhow::anyhow!("want {N} numbers, not {text}"))
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |key: &str| -> Option<String> {
        let i = args.iter().position(|a| a == key)?;
        args.remove(i);
        (i < args.len()).then(|| args.remove(i))
    };
    let out = PathBuf::from(take("--out").context("--out OUT.png")?);
    let (w, h) = take("--size").map_or(Ok((1600, 1000)), |s| -> Result<(u32, u32)> {
        let (w, h) = s.split_once('x').context("--size WxH")?;
        Ok((w.parse()?, h.parse()?))
    })?;
    let scale: f64 = take("--scale").map_or(Ok(2.0), |s| s.parse())?;
    let frames: usize = take("--frames").map_or(Ok(120), |s| s.parse())?;
    let mut view = json!({ "view": "fit" });
    if let Some(pose) = take("--pose") {
        view["pose"] = json!(pose);
    }
    let section = take("--section");
    if let Some(map) = take("--map") {
        view["map"] = json!(map != "0");
    }

    let cache = std::env::temp_dir().join(format!("bomcad-fit-picture-{}", std::process::id()));
    let service = Service::new(&cache)?;
    let spec = match (take("--project"), take("--fit"), take("--scene")) {
        (Some(root), Some(fit), None) => {
            let root = PathBuf::from(root).canonicalize()?;
            let opened: Value = serde_json::from_str(&service.call(&json!({ "op": "project.open", "root": root }).to_string()))?;
            let project = opened["result"]["project"].as_str().with_context(|| format!("{opened}"))?.to_owned();
            view["name"] = json!(fit);
            service.resolve_stage(&project, &view)?
        }
        (None, None, Some(scene)) => {
            let a: Vec<String> = take("--a").context("--a GLOBS")?.split(',').map(str::to_owned).collect();
            let b: Vec<String> = take("--b").context("--b GLOBS")?.split(',').map(str::to_owned).collect();
            let meant = take("--meant").map(|m| numbers::<2>(&m)).transpose()?;
            let pull = take("--pull").map(|p| numbers::<3>(&p)).transpose()?;
            view["name"] = json!(format!("{}+{}", a.join(","), b.join(",")));
            StageSpec {
                title: "fit".into(),
                subtitle: String::new(),
                scene: Some(SceneFile { path: PathBuf::from(scene).canonicalize()?, units: None, up: None }),
                solids: a.iter().chain(&b).cloned().collect(),
                print: None,
                fit: Some(FitSides { a, b, pull, meant, kind: take("--kind"), travel: None }),
                view,
            }
        }
        _ => bail!("name a fit with --project DIR --fit NAME, or --scene FILE --a GLOBS --b GLOBS"),
    };

    let (tx, events) = mpsc::channel::<Value>();
    let tx = Mutex::new(tx);
    let emit: Emit = Arc::new(move |e| {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(e);
    });
    let viewport = Viewport::new(Stage::new(), None, emit);
    viewport.resize(w, h, scale);
    let opened = Instant::now();
    let fit = Fit::open(&viewport, &service, &spec, false)?;
    let mut parts_ms = None;
    let mut colours_ms = None;
    while parts_ms.is_none() || colours_ms.is_none() {
        if let Ok(e) = events.recv_timeout(Duration::from_millis(5)) {
            match e["event"].as_str() {
                Some("view.loaded") => parts_ms = Some(opened.elapsed().as_secs_f64() * 1000.0),
                Some("view.failed") => bail!("the stage failed: {e}"),
                _ => {}
            }
        }
        if colours_ms.is_none() && fit.report()["status"] != "measuring" {
            colours_ms = Some(opened.elapsed().as_secs_f64() * 1000.0);
        }
        if opened.elapsed() > Duration::from_secs(600) {
            bail!("nothing after ten minutes");
        }
    }
    use bomcad_service::Companion;
    if let Some(section) = section {
        if let Some(Err(e)) = fit.command(&json!({ "do": "section", "section": section })) {
            eprintln!("section: {e:#}");
        }
    }
    std::thread::sleep(Duration::from_millis(400));
    let mut times = Vec::with_capacity(frames);
    for _ in 0..frames {
        viewport.orbit(3.0, 0.0);
        let t = Instant::now();
        viewport.draw()?;
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    viewport.orbit(-3.0 * frames as f64, 0.0);
    std::fs::write(&out, viewport.png(w, h)?)?;
    let report = fit.report();
    let mean = times.iter().sum::<f64>() / times.len().max(1) as f64;
    let worst = times.iter().copied().fold(0.0, f64::max);
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "out": out,
            "parts_ms": parts_ms,
            "colours_ms": colours_ms,
            "measure_ms": report["measure_ms"],
            "frame_ms": { "mean": mean, "worst": worst, "frames": frames, "size": [w, h] },
            "sides": { "a": report["a"], "b": report["b"] },
            "state": report["state"],
            "least_mm": report["least"]["mm"],
            "meant": report["meant"],
            "interference_mm3": report["interference_mm3"],
            "travel": report["travel"],
            "reasons": report["reasons"],
            "status": report["status"],
            "error": report["error"],
        }))?
    );
    let _ = std::fs::remove_dir_all(&cache);
    Ok(())
}
