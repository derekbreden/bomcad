//! Measures one fit in a scene file and prints the report as JSON.
//!
//! ```text
//! cargo run --release -p bomcad-fit --example measure -- SCENE A B [--kind K] [--gap LO HI] [--pull X Y Z] [--travel MM] [--around SELECTOR] [--at X Y Z]
//! ```
//!
//! `A`, `B` and `--around` are solid selectors as `bomcad where` reads them (`#index`, a name, or
//! part of one), several joined with commas. Only the solids named are read. `--at` also prints
//! the clearance measured at the vertex of each meeting patch nearest that point.
use anyhow::{Context, Result, bail};
use bomcad_fit::{Kind, Meant, Options, measure};
use std::{path::Path, sync::Arc, time::Instant};

fn select(names: &[String], text: &str) -> Result<Vec<usize>> {
    let mut out = Vec::new();
    for selector in text.split(',') {
        let found = bomcad_query::matching(names, selector);
        if found.is_empty() {
            bail!("no solid matches {selector:?}");
        }
        out.extend(found);
    }
    Ok(out)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        bail!("usage: measure SCENE A B [--kind K] [--gap LO HI] [--pull X Y Z] [--travel MM] [--around SELECTOR] [--at X Y Z]");
    }
    let path = Path::new(&args[0]);
    let options = bomcad_io::LoadOptions::default();
    let outline = bomcad_io::outline(path, &options)?;
    let a = select(&outline.names, &args[1])?;
    let b = select(&outline.names, &args[2])?;
    let mut meant = Meant::default();
    let mut around = Vec::new();
    let mut at = None;
    let mut rest = args[3..].iter();
    let number = |s: Option<&String>| -> Result<f64> { s.context("a number is missing")?.parse::<f64>().context("not a number") };
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--kind" => meant.kind = Kind::parse(rest.next().context("--kind needs a kind")?).context("kinds: fixed, sliding, press, clear")?,
            "--gap" => meant.gap = Some([number(rest.next())?, number(rest.next())?]),
            "--pull" => meant.pull = Some([number(rest.next())?, number(rest.next())?, number(rest.next())?]),
            "--travel" => meant.travel = Some(number(rest.next())?),
            "--at" => at = Some([number(rest.next())?, number(rest.next())?, number(rest.next())?]),
            "--around" => around.extend(select(&outline.names, rest.next().context("--around needs a selector")?)?),
            other => bail!("unknown flag {other:?}"),
        }
    }
    let mut keep: Vec<usize> = a.iter().chain(&b).chain(&around).copied().collect();
    keep.sort_unstable();
    keep.dedup();
    let started = Instant::now();
    let scene = bomcad_io::load_selected(path, &options, &keep)?;
    let prepared = bomcad_query::Prepared::partial(Arc::new(scene), &keep, outline.names.clone())?;
    let loaded = started.elapsed().as_secs_f64();
    let started = Instant::now();
    let report = measure(&prepared, &a, &b, &around, &meant, &Options::default())?;
    let seconds = started.elapsed().as_secs_f64();
    let nearest = |patch: &bomcad_fit::Patch| {
        let p = at?;
        patch
            .positions
            .iter()
            .zip(&patch.clearance)
            .map(|(q, &c)| ((0..3).map(|k| (q[k] as f64 - p[k]).powi(2)).sum::<f64>().sqrt(), c, *q))
            .min_by(|x, y| x.0.total_cmp(&y.0))
            .map(|(d, c, q)| serde_json::json!({ "from_point_mm": d, "clearance_mm": c, "vertex": q }))
    };
    let triangles: Vec<usize> = keep.iter().map(|&i| prepared.solid(i).map(|s| s.triangle_count())).collect::<Result<_>>()?;
    println!(
        "{}",
        serde_json::json!({
            "a": a.iter().map(|&i| &outline.names[i]).collect::<Vec<_>>(),
            "b": b.iter().map(|&i| &outline.names[i]).collect::<Vec<_>>(),
            "triangles": triangles,
            "load_seconds": loaded,
            "measure_seconds": seconds,
            "summary": report.summary(),
            "at": { "a": nearest(&report.meeting_a), "b": nearest(&report.meeting_b) },
            "report": report,
        })
    );
    Ok(())
}
