//! `bomcad-render`: the look instrument on its own, drawn in this process.
//!
//!     bomcad-render SCENE OUT.png [flags]
//!     bomcad-render SCENE --jobs FILE|- [flags]
//!     bomcad-render SCENE --list
//!     bomcad-render --twin OUT LEFT RIGHT
//!
//! Prints each picture's lines, or with `--json` the whole report.

use anyhow::{Context, Result};
use bomcad_render::cli::{self, RenderArgs};
use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "bomcad-render", about = "Draw a CAD export: labelled frames, x-ray, sections and picks.")]
struct Args {
    /// The scene file: .mesh, .step.mesh, .glb, .gltf, .stl, .3mf, .obj (or .step once read).
    #[arg(value_name = "SCENE", required_unless_present = "twin")]
    scene: Option<PathBuf>,
    #[command(flatten)]
    render: RenderArgs,
    /// The whole report as JSON instead of its lines.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bomcad-render: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut args = Args::parse();
    let report = if !args.render.twin.is_empty() {
        let [out, left, right] = [0, 1, 2].map(|i| args.render.twin[i].clone());
        bomcad_render::twin(&out, &left, &right)?
    } else {
        let path = args.scene.clone().context("name the scene file")?;
        let scene = bomcad_io::load(&path, &bomcad_io::LoadOptions::default())?;
        if args.render.title.is_none() {
            args.render.title = path.file_name().map(|n| n.to_string_lossy().into_owned());
        }
        cli::run(&Arc::new(scene), &args.render)?
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for line in report["text"].as_array().into_iter().flatten() {
            println!("{}", line.as_str().unwrap_or_default());
        }
    }
    Ok(())
}
