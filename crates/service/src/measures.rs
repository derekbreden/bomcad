//! What the fit and print crates measure: `fit.measure` (and the fits `check.run` measures) and
//! `print.summary`.
use crate::{Failure, Reply, Request, Service, bad, views};
use bomcad_fit::{FitReport, Kind, Meant, Options};
use bomcad_project::{Project, glob};
use serde_json::{Value, json};

/// A fit's sides measured: the report, and the view that shows it.
pub(crate) struct Measured {
    pub report: FitReport,
    pub view: Value,
}

fn kind(kind: bomcad_project::FitKind) -> Kind {
    Kind::parse(kind.name()).unwrap_or_default()
}

/// Measures the fit a `fit` view names (a fit's id, or `A+B`).
pub(crate) fn measure(service: &Service, project: &Project, name: &str) -> Result<Measured, Failure> {
    let view = json!({ "view": "fit", "name": name });
    let spec = views::stage(project, &view)?;
    let (Some(scene), Some(sides)) = (spec.scene.as_ref(), spec.fit.as_ref()) else {
        return Err(Failure::new("could_not_measure", format!("fit {name} has no model to measure in")));
    };
    let meant = match project.fits.iter().find(|f| f.id == name) {
        Some(fit) => Meant { kind: kind(fit.kind), gap: fit.gap, pull: fit.pull, travel: fit.travel },
        None => Meant::default(),
    };
    let options = bomcad_io::LoadOptions { units: scene.units, up: scene.up };
    let mut scenes = service.inner.scenes.lock().map_err(|_| Failure::new("internal", "the scene store stopped after a failure"))?;
    let (prepared, _, _) = scenes.store.load(&scene.path, &options, None).map_err(|e| Failure::new("unreadable", format!("{e:#}")))?;
    let names: Vec<&str> = prepared.scene().solids.iter().map(|s| s.name.as_str()).collect();
    let pick = |globs: &[String]| -> Vec<usize> { (0..names.len()).filter(|&i| globs.iter().any(|g| glob(g, names[i]))).collect() };
    let a = pick(&sides.a);
    let b: Vec<usize> = pick(&sides.b).into_iter().filter(|i| !a.contains(i)).collect();
    for (side, found) in [(&sides.a, &a), (&sides.b, &b)] {
        if found.is_empty() {
            return Err(Failure::new("not_found", format!("no solid of {} matches {}", scene.path.display(), side.join(", "))));
        }
    }
    let around: Vec<usize> = (0..names.len()).filter(|i| !a.contains(i) && !b.contains(i)).collect();
    let report = bomcad_fit::measure(&prepared, &a, &b, &around, &meant, &Options::default()).map_err(|e| bad(format!("{e:#}")))?;
    Ok(Measured { report, view: spec.view })
}

pub(crate) fn op(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "fit", "a", "b"])?;
    let project = service.project(request.text("project")?)?;
    let name = match (request.text_or("fit")?, request.text_or("a")?, request.text_or("b")?) {
        (Some(fit), None, None) => fit.to_owned(),
        (None, Some(a), Some(b)) if !a.contains('+') && !b.contains('+') => format!("{a}+{b}"),
        _ => return Err(bad("fit.measure takes fit (a fit's id), or a and b (part ids or solid globs, without +)")),
    };
    let measured = measure(service, &project, &name)?;
    let r = &measured.report;
    let finite = |v: f64| if v.is_finite() { json!(v) } else { Value::Null };
    Ok(json!({
        "state": r.state.name(),
        "least": r.least.as_ref().map(|l| json!({ "mm": l.mm, "at": l.on_a, "on_b": l.on_b })),
        "meant": [r.meant[0], finite(r.meant[1])],
        "interference_mm3": r.interference_mm3,
        "travel": r.travel.as_ref().map(|t| json!({ "free_mm": t.free_mm, "meant_mm": t.meant_mm })),
        "pull": r.pull.direction,
        "summary": r.summary(),
        "reasons": r.reasons,
        "view": measured.view,
        "report": serde_json::to_value(r).unwrap_or(Value::Null),
    }))
}

/// `print.summary`: what a part's sliced file holds, read from the file.
pub(crate) fn print_summary(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name", "plate"])?;
    let project = service.project(request.text("project")?)?;
    let name = request.text("name")?;
    let spec = views::stage(&project, &json!({ "view": "print", "name": name }))?;
    let print = spec.print.ok_or_else(|| Failure::new("not_found", format!("{name} has no sliced file")).hint("slice its model, or name the sliced file in the catalog's prints"))?;
    let plate = match request.whole("plate")? {
        Some(0) => return Err(bad("plate counts from 1")),
        Some(p) => p as u32,
        None => print.plate,
    };
    let file = bomcad_print::PrintFile::open(&print.path).map_err(|e| Failure::new("unreadable", format!("{e:#}")))?;
    let toolpath = file.read(plate).map_err(|e| Failure::new("unreadable", format!("{e:#}")))?;
    let sliced = bomcad_project::Stamp::of(&print.path).map(|s| s.modified);
    let drawn = spec.scene.as_ref().and_then(|s| bomcad_project::Stamp::of(&s.path)).map(|s| s.modified);
    let mut out = serde_json::to_value(&toolpath.summary).map_err(|e| Failure::new("internal", e.to_string()))?;
    out["file"] = json!(print.path);
    out["plate"] = json!(plate);
    out["stale"] = match (sliced, drawn) {
        (Some(s), Some(m)) => json!(s < m),
        _ => Value::Null,
    };
    Ok(out)
}
