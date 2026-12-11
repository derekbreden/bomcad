//! Reads one plate and prints its summary, how long the read took, and when playback reaches
//! the layers asked for, beside the planner's own time and the slicer's marks around it.
//!
//! cargo run --release -p bomcad-print --example summary -- FILE [PLATE [LAYER ...]]
use anyhow::{Context, Result};
use bomcad_print::{PrintFile, Toolpath};
use std::{path::PathBuf, time::Instant};

fn clock(seconds: f64) -> String {
    let s = seconds.round() as i64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().context("usage: summary FILE [PLATE [LAYER ...]]")?);
    let plate: u32 = args.next().map(|p| p.parse()).transpose()?.unwrap_or(1);
    let wanted: Vec<u32> = args.map(|a| a.parse()).collect::<Result<_, _>>()?;
    let started = Instant::now();
    let file = PrintFile::open(&path)?;
    let toolpath = file.read(plate)?;
    let elapsed = started.elapsed().as_secs_f64();
    let s = &toolpath.summary;
    println!("read {:.2} s, {} moves, {} arcs, {} bytes of moves", elapsed, s.moves, toolpath.arcs.len(), s.moves * 16);
    println!("dialect {:?}, slicer {:?}", s.dialect, s.slicer);
    println!("layers {} (header says {:?})", s.layers, s.stated_layers);
    println!(
        "total {} ({:?}); playback {}; planner alone {}; {} marks",
        clock(s.seconds),
        s.seconds_source,
        clock(s.playback_seconds),
        clock(s.planner_seconds),
        s.marks
    );
    println!("stale marks {}; scale {:?}; disagreement {:?}", s.stale_marks, s.time_scale, s.time_disagreement);
    println!("grams {:.2}; first layer {:.0} s", s.grams, s.first_layer_seconds);
    for f in &s.filament {
        println!("  T{} {:?} {:?} {:.2} g {:.2} m ({:?})", f.tool, f.material, f.color, f.grams, f.metres, f.source);
    }
    for f in &s.features {
        println!("  {:<18} {:>10} {:>9.2} g", format!("{:?}", f.feature), clock(f.seconds), f.grams);
    }
    println!("printer {:?}, nozzle {:?}, bed {:?}, sliced {:?}", s.printer, s.nozzle, s.bed, s.sliced_at);
    println!("build volume {:?}", s.build_volume);
    println!("limits {:?}", toolpath.limits);
    let last = toolpath.layers.len() as u32;
    let layers = if wanted.is_empty() {
        vec![1, last]
    } else {
        wanted.into_iter().map(|l| if l == 0 { last } else { l }).collect()
    };
    for layer in layers {
        report(&toolpath, layer);
    }
    Ok(())
}

fn report(toolpath: &Toolpath, layer: u32) {
    let Some(range) = toolpath.layer_moves(layer) else {
        println!("layer {layer}: no such layer");
        return;
    };
    let index = range.start;
    let playback = toolpath.seconds_before(index);
    let planner = toolpath.planner_seconds_before(index);
    let after = toolpath.marks.partition_point(|m| (m.first as usize) <= index);
    let before = after.checked_sub(1).map(|i| toolpath.marks[i].slicer);
    let next = toolpath.marks.get(after).map(|m| m.slicer);
    println!(
        "layer {layer}: playback {}  planner {}  slicer marks {} .. {}",
        clock(playback),
        clock(planner),
        before.map_or("-".into(), clock),
        next.map_or("-".into(), clock)
    );
}
