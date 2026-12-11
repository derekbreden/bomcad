//! What the fit and print crates measure: `fit.measure` (and the fits `check.run` measures) and
//! `print.summary`.
use crate::{Failure, FitSides, Reply, Request, SceneFile, Service, bad, views};
use bomcad_fit::{FitReport, Kind, Meant, Options};
use bomcad_project::{Project, glob};
use bomcad_query::{Prepared, Query};
use serde_json::{Value, json};
use std::sync::Arc;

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
    let inputs = service.fit_inputs(scene, sides)?;
    let report = bomcad_fit::measure(&inputs.prepared, &inputs.a, &inputs.b, &inputs.around, &meant, &Options::default()).map_err(|e| bad(format!("{e:#}")))?;
    Ok(Measured { report, view: spec.view })
}

/// A fit's sides found in its prepared scene: what [`bomcad_fit::measure`] takes.
pub struct FitInputs {
    pub prepared: Arc<Prepared>,
    /// File indices of the solids of `a`, of `b`, and of every other solid.
    pub a: Vec<usize>,
    pub b: Vec<usize>,
    pub around: Vec<usize>,
}

/// What a fit's sides mean: the kind, range, pull and travel a stage's `FitSides` carry.
pub fn meant_of(sides: &FitSides) -> Meant {
    Meant {
        kind: sides.kind.as_deref().and_then(Kind::parse).unwrap_or_default(),
        gap: sides.meant,
        pull: sides.pull,
        travel: sides.travel,
    }
}

impl Service {
    /// The prepared scene `scene` (from the scene store, read once while the file is unchanged)
    /// and `sides`' solids in it.
    pub fn fit_inputs(&self, scene: &SceneFile, sides: &FitSides) -> Result<FitInputs, Failure> {
        let options = bomcad_io::LoadOptions { units: scene.units, up: scene.up };
        let prepared = {
            let mut scenes = self.inner.scenes.lock().map_err(|_| Failure::new("internal", "the scene store stopped after a failure"))?;
            scenes.store.load(&scene.path, &options, None).map_err(|e| Failure::new("unreadable", format!("{e:#}")))?.0
        };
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
        Ok(FitInputs { prepared, a, b, around })
    }
}

/// How near a solid must come to be listed among a part's neighbours, mm.
const NEIGHBOURS_WITHIN_MM: f64 = 25.0;

/// `fit.choices`: what a fit view can move to. For a fit's id, `A+B`, or one part or solid glob:
/// the solids it stands for (`side`), the scene's other solids (`solids`, in name order), those
/// within 25 mm of it nearest first (`neighbours`, with `mm`), and the declared fits that name
/// the same part (`fits`). `neighbours: false` skips measuring the neighbours.
pub(crate) fn choices(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name", "neighbours"])?;
    let with_neighbours = request.get("neighbours").and_then(Value::as_bool).unwrap_or(true);
    let project = service.project(request.text("project")?)?;
    let name = request.text("name")?;
    let (first, named_scene): (Vec<String>, Option<String>) = match (project.fits.iter().find(|f| f.id == name), name.split_once('+')) {
        (Some(fit), _) => (fit.a.clone(), fit.scene.clone()),
        (None, Some((a, _))) => (vec![a.to_owned()], None),
        (None, None) => (vec![name.to_owned()], None),
    };
    let model = views::fit_scene(&project, named_scene.as_deref(), &first)?;
    let side = views::side(&project, &first, &model.file)?;
    let scene = SceneFile { path: project.path(&model.read), units: model.units, up: model.up };
    let options = bomcad_io::LoadOptions { units: scene.units, up: scene.up };
    let prepared = {
        let mut scenes = service.inner.scenes.lock().map_err(|_| Failure::new("internal", "the scene store stopped after a failure"))?;
        scenes.store.load(&scene.path, &options, None).map_err(|e| Failure::new("unreadable", format!("{e:#}")))?.0
    };
    let names: Vec<&str> = prepared.scene().solids.iter().map(|s| s.name.as_str()).collect();
    let mine: Vec<usize> = (0..names.len()).filter(|&i| side.iter().any(|g| glob(g, names[i]))).collect();
    if mine.is_empty() {
        return Err(Failure::new("not_found", format!("no solid of {} matches {}", scene.path.display(), side.join(", "))));
    }
    let mut near: Vec<(f64, String)> = Vec::new();
    for &i in mine.iter().filter(|_| with_neighbours) {
        let question = Query::Around { part: format!("#{i}"), within: NEIGHBOURS_WITHIN_MM };
        let answer = bomcad_query::answer(&prepared, &question).map_err(|e| Failure::new("could_not_measure", format!("{e:#}")))?;
        let data = answer.get("data").unwrap_or(&answer);
        for row in data["neighbors"].as_array().into_iter().flatten() {
            if let (Some(n), Some(mm)) = (row["name"].as_str(), row["distance_mm"].as_f64())
                && !mine.iter().any(|&m| names[m] == n)
            {
                match near.iter_mut().find(|(_, k)| k == n) {
                    Some(seen) => seen.0 = seen.0.min(mm),
                    None => near.push((mm, n.to_owned())),
                }
            }
        }
    }
    near.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.cmp(&y.1)));
    let mut solids: Vec<&str> = (0..names.len()).filter(|i| !mine.contains(i)).map(|i| names[i]).collect();
    solids.sort_unstable();
    solids.dedup();
    let parts: Vec<&str> = first.iter().map(String::as_str).filter(|s| project.part(s).is_some()).collect();
    let fits: Vec<Value> = project
        .fits
        .iter()
        .filter(|f| f.id == name || f.a.iter().chain(&f.b).any(|s| parts.contains(&s.as_str()) || side.contains(s)))
        .map(|f| json!({ "id": f.id, "name": f.name.clone().unwrap_or_else(|| f.id.clone()) }))
        .collect();
    Ok(json!({
        "scene": scene.path,
        "side": side,
        "solids": solids,
        "neighbours": near.iter().map(|(mm, n)| json!({ "name": n, "mm": mm })).collect::<Vec<_>>(),
        "fits": fits,
    }))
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
