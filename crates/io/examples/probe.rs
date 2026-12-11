//! Loads each file named on the command line and prints its solids, triangles and load time.
//! `--select a,b` loads only the named solids through `outline` and `load_selected`.
//! `--glb` also writes the scene as GLB, reads it back and checks the triangles agree.
use bomcad_io::{LoadOptions, Outline, bounds_selected, decode, load, load_selected, outline, write_glb};
use bomcad_scene::Format;
use std::{path::Path, time::Instant};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    let mut select: Option<Vec<String>> = None;
    let mut glb = false;
    let options = LoadOptions::default();
    while let Some(arg) = args.next() {
        if arg == "--select" {
            select = Some(args.next().unwrap_or_default().split(',').map(str::to_string).collect());
            continue;
        }
        if arg == "--glb" {
            glb = true;
            continue;
        }
        let path = Path::new(&arg);
        let start = Instant::now();
        let scene = match &select {
            Some(names) => {
                let Outline { names: all, .. } = outline(path, &options)?;
                let keep: Vec<usize> = names
                    .iter()
                    .map(|n| all.iter().position(|a| a == n).ok_or_else(|| anyhow::anyhow!("no solid {n}")))
                    .collect::<anyhow::Result<_>>()?;
                let scene = load_selected(path, &options, &keep)?;
                let t = start.elapsed();
                let b = Instant::now();
                let boxes = bounds_selected(path, &options, &keep)?;
                println!("bounds_selected: {:.2} ms {:?}", b.elapsed().as_secs_f64() * 1000.0, boxes);
                println!("outline+load_selected: {:.2} ms", t.as_secs_f64() * 1000.0);
                scene
            }
            None => load(path, &options)?,
        };
        let elapsed = start.elapsed();
        println!(
            "{arg}: {} solids, {} triangles, {} faces, format {}, digest {}, {:.1} ms",
            scene.solids.len(),
            scene.triangle_count(),
            scene.solids.iter().map(|s| s.faces.len()).sum::<usize>(),
            scene.format.name(),
            &scene.digest[..12],
            elapsed.as_secs_f64() * 1000.0
        );
        if glb {
            let t = Instant::now();
            let bytes = write_glb(&scene)?;
            let back = decode(&bytes, Format::Glb, &options, None)?;
            let same = scene.solids.iter().zip(&back.solids).all(|(a, b)| {
                a.name == b.name && a.positions == b.positions && a.indices == b.indices && a.faces == b.faces && a.face_sources == b.face_sources
            });
            println!("  glb {} bytes, written and read back in {:.1} ms, identical: {same}", bytes.len(), t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    Ok(())
}
