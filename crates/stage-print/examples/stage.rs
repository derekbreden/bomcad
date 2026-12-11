//! Puts a sliced file on an off-screen stage and measures it: how long the first picture takes,
//! how fast the finished print orbits, how the worst frame of a scrub from start to end does,
//! and how far the stage's own drawing is from drawing every bead.
//!
//! ```sh
//! cargo run --release -p bomcad-stage-print --example stage -- FILE [--plate N] [--size WxH]
//!     [--out DIR] [--layer N] [--color type|height|speed|filament]
//! ```

use anyhow::{Context, Result, bail};
use bomcad_render::image::Image;
use bomcad_render::model::Stage;
use bomcad_render::scene::Aabb;
use bomcad_render::viewport::{Emit, Viewport};
use bomcad_service::{Companion, PrintFile, Service, StageSpec};
use glam::DVec3;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let file = PathBuf::from(args.next().context(
        "usage: stage FILE [--plate N] [--size WxH] [--out DIR] [--layer N] [--color C]",
    )?);
    let (mut plate, mut size, mut out, mut layer, mut color) =
        (1u32, (2940u32, 1840u32), None, None, "type".to_owned());
    let mut timing = true;
    while let Some(flag) = args.next() {
        if flag == "--pictures" {
            timing = false;
            continue;
        }
        let value = args
            .next()
            .with_context(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--plate" => plate = value.parse()?,
            "--size" => {
                let (w, h) = value.split_once('x').context("--size is WxH")?;
                size = (w.parse()?, h.parse()?);
            }
            "--out" => out = Some(PathBuf::from(value)),
            "--layer" => layer = Some(value.parse::<u32>()?),
            "--color" => color = value,
            other => bail!("unknown flag {other}"),
        }
    }
    let (tx, rx) = mpsc::channel::<Value>();
    let emit: Emit = Arc::new(move |event| {
        let _ = tx.send(event);
    });
    let started = Instant::now();
    let viewport = Viewport::new(Stage::new(), None, emit);
    viewport.resize(size.0, size.1, 2.0);
    let service = Service::new(&std::env::temp_dir().join("bomcad-stage-example"))?;
    let spec = StageSpec {
        title: file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        subtitle: String::new(),
        scene: None,
        solids: Vec::new(),
        print: Some(PrintFile {
            path: file.clone(),
            plate,
        }),
        fit: None,
        view: json!({"view": "print", "color": color}),
    };
    let stage = bomcad_stage_print::open_stage(&viewport, &service, &spec, false)?;
    loop {
        let event = rx
            .recv_timeout(Duration::from_secs(120))
            .context("no word from the stage in two minutes")?;
        match event["event"].as_str() {
            Some("view.loaded") => break,
            Some("view.failed") => bail!("the stage failed: {}", event["error"]["message"]),
            _ => {}
        }
    }
    let loaded = started.elapsed();
    viewport.draw()?;
    let first = started.elapsed();
    let prepared = stage.prepared().context("loaded")?;
    println!(
        "{}: {} moves, {} layers, {:.0} s of printing; ready in {:.2} s (reading and laying out {:.2} s), first picture at {:.2} s; {} MB on the GPU",
        file.display(),
        prepared.summary.moves,
        prepared.plan.layers(),
        prepared.plan.end(),
        loaded.as_secs_f64(),
        prepared.ms / 1000.0,
        first.as_secs_f64(),
        prepared.gpu_bytes() / 1_000_000,
    );

    for moment in [
        bomcad_stage_print::plan::Moment::End,
        bomcad_stage_print::plan::Moment::Seconds(prepared.plan.end() / 2.0),
    ] {
        let d = prepared.plan.drawn(moment, false);
        let listed: u32 = d.listed.iter().map(|r| r.len() as u32).sum();
        println!(
            "{moment:?}: {listed} listed beads, {} direct moves, {} arc pieces, of {} beads",
            d.direct.len(),
            d.pieces,
            prepared.plan.buried_by.len()
        );
    }
    let timed = |what: &str, frames: usize, step: &dyn Fn(usize)| -> Result<()> {
        let mut worst = 0.0f64;
        let mut total = 0.0;
        for i in 0..frames {
            step(i);
            let t = Instant::now();
            viewport.draw()?;
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            worst = worst.max(ms);
            total += ms;
        }
        let mean = total / frames as f64;
        println!(
            "{what}: {frames} frames at {}x{}, mean {mean:.1} ms ({:.0} fps), worst {worst:.1} ms",
            size.0,
            size.1,
            1000.0 / mean
        );
        Ok(())
    };
    let end = prepared.plan.end();
    if timing {
        timed("orbit, finished", 90, &|_| viewport.orbit(24.0, 0.0))?;
        stage.draw_everything(true);
        timed("orbit, finished, every bead", 30, &|_| {
            viewport.orbit(24.0, 0.0)
        })?;
        stage.draw_everything(false);
        let frames = 240;
        timed("scrub, start to end", frames, &|i| {
            let _ =
                stage.command(&json!({"do": "seek", "time": end * i as f64 / (frames - 1) as f64}));
        })?;
    }

    let moments: Vec<(String, Value)> = vec![
        ("finished".into(), json!({"do": "seek", "end": true})),
        ("mid-way".into(), json!({"do": "seek", "time": end * 0.5})),
        (
            format!("layer {}", layer.unwrap_or(prepared.plan.layers() / 3)),
            json!({"do": "seek", "layer": layer.unwrap_or(prepared.plan.layers() / 3)}),
        ),
    ];
    let looks = [
        ("front right", None),
        ("top", Some("top")),
        ("iso", Some("iso")),
        ("low left", None),
        ("close", None),
    ];
    let print = Aabb {
        min: prepared.plan.low,
        max: prepared.plan.high,
    };
    for (name, seek) in &moments {
        stage.command(seek).context("seek")??;
        for (look, preset) in looks {
            match (look, preset) {
                (_, Some(p)) => viewport.command(&json!({"do": "look", "view": p}))?,
                ("low left", _) => {
                    viewport.command(&json!({"do": "look", "dir": [-1.0, -0.6, 0.25]}))?
                }
                ("close", _) => {
                    let corner = Aabb {
                        min: print.min,
                        max: [print.min[0] + 8.0, print.min[1] + 8.0, print.max[2]],
                    };
                    viewport.frame_box(corner, Some((DVec3::new(0.5, -1.0, 0.7), DVec3::Z)))?;
                    Value::Null
                }
                _ => viewport.command(&json!({"do": "look", "dir": [0.5, -1.0, 0.7]}))?,
            };
            std::thread::sleep(Duration::from_millis(250));
            let ours = viewport.png(size.0 / 2, size.1 / 2)?;
            stage.draw_everything(true);
            let every = viewport.png(size.0 / 2, size.1 / 2)?;
            stage.draw_everything(false);
            let (differ, of) = differing(&ours, &every)?;
            println!("{name}, {look}: {differ} of {of} pixels differ from drawing every bead");
            if let Some(dir) = &out {
                std::fs::create_dir_all(dir)?;
                let stem = format!("{}-{}", name.replace(' ', "-"), look.replace(' ', "-"));
                std::fs::write(dir.join(format!("{stem}.png")), &ours)?;
                if differ > 0 {
                    std::fs::write(dir.join(format!("{stem}-every.png")), &every)?;
                }
            }
        }
    }
    Ok(())
}

/// How many pixels of two PNGs of one size differ by more than a step of 8 in any channel.
fn differing(a: &[u8], b: &[u8]) -> Result<(usize, usize)> {
    let (a, b) = (Image::decode(a)?, Image::decode(b)?);
    let differ = a
        .rgba
        .chunks_exact(4)
        .zip(b.rgba.chunks_exact(4))
        .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 8))
        .count();
    Ok((differ, a.rgba.len() / 4))
}
