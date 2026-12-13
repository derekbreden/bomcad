//! What the fit and print crates measure: `fit.measure` (and the fits `check.run` measures) and
//! `print.summary`.
use crate::{Failure, FitSides, Reply, Request, SceneFile, Service, bad, views};
use bomcad_fit::{FitReport, Kind, Meant, Options};
use bomcad_project::{Project, glob};
use bomcad_query::Prepared;
use serde_json::{Value, json};
use std::sync::Arc;

/// A fit's sides measured: the report, and the view that shows it.
pub(crate) struct Measured {
    pub report: FitReport,
    pub view: Value,
    /// Side `a` as a person names it: its solids.
    pub a: String,
    pub b: String,
}

/// Measures the fit a `fit` view names (a fit's id, or `A+B`).
pub(crate) fn measure(service: &Service, project: &Project, name: &str) -> Result<Measured, Failure> {
    measure_view(service, project, &json!({ "view": "fit", "name": name }))
}

fn measure_view(service: &Service, project: &Project, view: &Value) -> Result<Measured, Failure> {
    let spec = views::stage(project, view)?;
    let (Some(scene), Some(sides)) = (spec.scene.as_ref(), spec.fit.as_ref()) else {
        let name = view["name"].as_str().unwrap_or_default();
        return Err(Failure::new("could_not_measure", format!("{name} names one part and no fit of it is declared")).hint(format!("name what to measure it against: {name}+OTHER, or declare a [[fit]] in bomcad.toml")));
    };
    let meant = meant_of(sides);
    let measured = |inputs: FitInputs| bomcad_fit::measure(&inputs.prepared, &inputs.a, &inputs.b, &inputs.around, &meant, &Options::default()).map_err(|e| bad(format!("{e:#}")));
    let mut along = sides.pull;
    if along.is_none() {
        // The pull is found from the two sides alone; with none found nothing travels, so the
        // solids around are not needed.
        let report = measured(service.inputs(scene, sides, Around::None)?)?;
        match report.pull.direction {
            Some(found) => along = Some(found),
            None => return Ok(Measured { report, view: spec.view, a: sides.a.join(", "), b: sides.b.join(", ") }),
        }
    }
    let report = measured(service.inputs(scene, sides, along.map_or(Around::Near, Around::Along))?)?;
    Ok(Measured { report, view: spec.view, a: sides.a.join(", "), b: sides.b.join(", ") })
}

/// Which other solids a fit's travel is tested against.
#[derive(Clone, Copy)]
enum Around {
    /// None: the pull is not known yet.
    None,
    /// Those `a`'s box meets when swept along this direction for the travel looked at.
    Along([f64; 3]),
    /// Those within the travel looked at of `a`'s box, in any direction.
    Near,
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
    /// `sides`' solids in the scene `scene`, and the solids near enough to `a` to matter to its
    /// travel (those whose boxes `a`'s box meets when swept along the pull, or comes within the
    /// travel looked at of when the pull is not given): what [`bomcad_fit::measure`] takes. A
    /// flat scene file is read only for those solids, chosen by the boxes of every solid; any
    /// other file is read whole. Either is read once while the file is unchanged.
    pub fn fit_inputs(&self, scene: &SceneFile, sides: &FitSides) -> Result<FitInputs, Failure> {
        self.inputs(scene, sides, sides.pull.map_or(Around::Near, Around::Along))
    }

    fn inputs(&self, scene: &SceneFile, sides: &FitSides, chosen: Around) -> Result<FitInputs, Failure> {
        let options = bomcad_io::LoadOptions { units: scene.units, up: scene.up };
        let unreadable = |e: anyhow::Error| Failure::new("unreadable", format!("{e:#}"));
        let flat = bomcad_io::format_of(&scene.path) == Some(bomcad_scene::Format::Payload);
        let names: Arc<Vec<String>> = if flat {
            self.inner.scenes.outline(&scene.path, &options).map_err(unreadable)?.names
        } else {
            let (prepared, _, _) = self.inner.scenes.load(&scene.path, &options, None).map_err(unreadable)?;
            Arc::new(prepared.names().to_vec())
        };
        let pick = |globs: &[String]| -> Vec<usize> { (0..names.len()).filter(|&i| globs.iter().any(|g| glob(g, &names[i]))).collect() };
        let a = pick(&sides.a);
        let b: Vec<usize> = pick(&sides.b).into_iter().filter(|i| !a.contains(i)).collect();
        for (side, found) in [(&sides.a, &a), (&sides.b, &b)] {
            if found.is_empty() {
                return Err(Failure::new("not_found", format!("no solid of {} matches {}", scene.path.display(), side.join(", "))));
            }
        }
        let others = (0..names.len()).filter(|i| !a.contains(i) && !b.contains(i));
        let around: Vec<usize> = match (flat, chosen) {
            (_, Around::None) => Vec::new(),
            (false, _) => others.collect(),
            (true, chosen) => {
                let boxes = self.inner.scenes.boxes(&scene.path, &options).map_err(unreadable)?;
                let reach = TRAVEL_LOOKED_AT_MM.max(sides.travel.unwrap_or(0.0));
                let along = match chosen {
                    Around::Along(p) => {
                        let length = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
                        (length > 0.0).then(|| p.map(|v| v / length))
                    }
                    _ => None,
                };
                let near = |j: usize, i: usize| match along {
                    Some(d) => {
                        let [lo, hi] = boxes[j];
                        let swept = [std::array::from_fn(|k| lo[k].min(lo[k] + d[k] * reach)), std::array::from_fn(|k| hi[k].max(hi[k] + d[k] * reach))];
                        box_gap(swept, boxes[i]) == 0.0
                    }
                    None => box_gap(boxes[j], boxes[i]) <= reach,
                };
                others.filter(|&i| a.iter().any(|&j| near(j, i))).collect()
            }
        };
        let keep: Vec<usize> = a.iter().chain(&b).chain(&around).copied().collect();
        let need: crate::store::Need = Box::new(move |_| Ok(Some(keep.clone())));
        let (prepared, _, _) = self.inner.scenes.load(&scene.path, &options, Some(need)).map_err(unreadable)?;
        Ok(FitInputs { prepared, a, b, around })
    }
}

/// How far the fit crate follows `a` along its pull when no longer travel is meant, mm
/// (`bomcad_fit::Options::travel_limit_mm`'s default): a solid whose box is farther from `a`'s
/// than this cannot be met.
/// Why a plate no part prints from cannot be compared.
const NO_PART: &str = "This plate is no part's print";

const TRAVEL_LOOKED_AT_MM: f64 = 100.0;

/// The distance between two boxes, 0 when they touch or overlap.
fn box_gap(a: [[f64; 3]; 2], b: [[f64; 3]; 2]) -> f64 {
    (0..3).map(|k| (b[0][k] - a[1][k]).max(a[0][k] - b[1][k]).max(0.0).powi(2)).sum::<f64>().sqrt()
}

/// How near a solid must come to be listed among a part's neighbours, mm.
const NEIGHBOURS_WITHIN_MM: f64 = 25.0;

/// `fit.choices`: what a fit view can move to. For a fit's id, `A+B`, or one part or solid glob:
/// the solids it stands for (`side`), the scene's other solids (`solids`, in name order), those
/// within 25 mm of it nearest first (`neighbours`, with `mm`), and the declared fits that name
/// the same part, each with the state its check last had (`fits`). `neighbours: false` skips
/// measuring the neighbours. Only the side and the solids whose boxes come within 25 mm of it
/// are read.
pub(crate) fn choices(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name", "neighbours"])?;
    let with_neighbours = request.get("neighbours").and_then(Value::as_bool).unwrap_or(true);
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let name = request.text("name")?;
    let (first, named_scene): (Vec<String>, Option<String>) = match (project.fits.iter().find(|f| f.id == name), name.split_once('+')) {
        (Some(fit), _) => (fit.a.clone(), fit.scene.clone()),
        (None, Some((a, _))) => (vec![a.to_owned()], None),
        (None, None) => match project.find(name) {
            bomcad_project::Found::Part(part) => (vec![part.id.clone()], None),
            _ => (vec![name.to_owned()], None),
        },
    };
    let model = views::fit_scene(&project, named_scene.as_deref(), &first)?;
    let side = views::side(&project, &first, &model.file)?;
    let scene = SceneFile { path: project.path(&model.read), units: model.units, up: model.up };
    let options = bomcad_io::LoadOptions { units: scene.units, up: scene.up };
    let unreadable = |e: anyhow::Error| Failure::new("unreadable", format!("{e:#}"));
    let flat = bomcad_io::format_of(&scene.path) == Some(bomcad_scene::Format::Payload);
    let whole = if flat { None } else { Some(service.inner.scenes.load(&scene.path, &options, None).map_err(unreadable)?.0) };
    let names: Arc<Vec<String>> = match &whole {
        Some(prepared) => Arc::new(prepared.names().to_vec()),
        None => service.inner.scenes.outline(&scene.path, &options).map_err(unreadable)?.names,
    };
    let mine: Vec<usize> = (0..names.len()).filter(|&i| side.iter().any(|g| glob(g, &names[i]))).collect();
    if mine.is_empty() {
        return Err(Failure::new("not_found", format!("no solid of {} matches {}", scene.path.display(), side.join(", "))));
    }
    let mut near: Vec<(f64, String)> = Vec::new();
    if with_neighbours {
        let (prepared, candidates) = match whole {
            Some(prepared) => {
                let candidates: Vec<usize> = (0..names.len()).filter(|i| !mine.contains(i)).collect();
                (prepared, candidates)
            }
            None => {
                let boxes = service.inner.scenes.boxes(&scene.path, &options).map_err(unreadable)?;
                let candidates: Vec<usize> = (0..names.len()).filter(|i| !mine.contains(i) && mine.iter().any(|&m| box_gap(boxes[m], boxes[*i]) <= NEIGHBOURS_WITHIN_MM)).collect();
                let keep: Vec<usize> = mine.iter().chain(&candidates).copied().collect();
                let need: crate::store::Need = Box::new(move |_| Ok(Some(keep.clone())));
                (service.inner.scenes.load(&scene.path, &options, Some(need)).map_err(unreadable)?.0, candidates)
            }
        };
        let measured = |e: anyhow::Error| Failure::new("could_not_measure", format!("{e:#}"));
        for &m in &mine {
            let (Some(own), Ok(mesh)) = (prepared.bounds(m), prepared.mesh(m)) else { continue };
            for &i in &candidates {
                let Some(other) = prepared.bounds(i) else { continue };
                if box_gap(own, other) > NEIGHBOURS_WITHIN_MM || names[i] == names[m] {
                    continue;
                }
                let gap = bomcad_query::geometry::gap(&mesh, &*prepared.mesh(i).map_err(measured)?, [0.0; 3]).map_err(measured)?;
                let Some(mm) = gap.clearance_mm.filter(|mm| *mm <= NEIGHBOURS_WITHIN_MM) else { continue };
                match near.iter_mut().find(|(_, k)| *k == names[i]) {
                    Some(seen) => seen.0 = seen.0.min(mm),
                    None => near.push((mm, names[i].clone())),
                }
            }
        }
    }
    near.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.cmp(&y.1)));
    let mut solids: Vec<&str> = (0..names.len()).filter(|i| !mine.contains(i)).map(|i| names[i].as_str()).collect();
    solids.sort_unstable();
    solids.dedup();
    let parts: Vec<String> = first.iter().filter_map(|s| views::side_id(&project, s)).collect();
    let fits: Vec<Value> = project
        .fits
        .iter()
        .filter(|f| f.id == name || f.a.iter().chain(&f.b).any(|s| views::side_id(&project, s).is_some_and(|id| parts.contains(&id)) || side.contains(s)))
        .map(|f| views::fit_choice(service, handle, f))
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
    request.allow(&["project", "fit", "a", "b", "model"])?;
    let project = service.project(request.text("project")?)?;
    let model = request.text_or("model")?;
    let measured = match (model, request.text_or("fit")?, request.text_or("a")?, request.text_or("b")?) {
        (None, Some(fit), None, None) => measure(service, &project, fit)?,
        (None, None, Some(a), Some(b)) if !a.contains('+') && !b.contains('+') => measure(service, &project, &format!("{a}+{b}"))?,
        (Some(name), None, Some(a), Some(b)) => measure_view(service, &project, &json!({ "view": "fit", "name": name, "moving": a, "fixed": b }))?,
        _ => return Err(bad("fit.measure takes fit (a fit's id), or a and b with an optional model")),
    };
    let r = &measured.report;
    let finite = |v: f64| if v.is_finite() { json!(v) } else { Value::Null };
    let summary = if let Some(model) = model {
        let gap = r.least.as_ref().map(|l| format!("Minimum clearance {} mm.", bomcad_query::words::fixed(l.mm, 3))).unwrap_or_else(|| "Clearance unavailable.".into());
        format!("{} against {} in {model}. {gap} No target clearance specified.", measured.a, measured.b)
    } else {
        r.summary_of(&measured.a, &measured.b)
    };
    Ok(json!({
        "state": r.state.name(),
        "least": r.least.as_ref().map(|l| json!({ "mm": l.mm, "at": l.on_a, "on_b": l.on_b })),
        "meant": model.is_none().then(|| json!([r.meant[0], finite(r.meant[1])])),
        "interference_mm3": r.interference_mm3,
        "travel": r.travel.as_ref().map(|t| json!({ "free_mm": t.free_mm, "meant_mm": t.meant_mm, "meets": t.meets })),
        "pull": r.pull.direction,
        "summary": summary,
        "a": measured.a,
        "b": measured.b,
        "reasons": r.reasons_of(&measured.a, &measured.b),
        "view": measured.view,
        "report": serde_json::to_value(r).unwrap_or(Value::Null),
    }))
}

/// `print.summary`: what a part's sliced file holds, read from the file.
pub(crate) fn print_summary(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name", "component", "solid", "plate"])?;
    let project = service.project(request.text("project")?)?;
    let plate = match request.whole("plate")? {
        Some(0) => return Err(bad("plate counts from 1")),
        Some(p) => Some(p as u32),
        None => None,
    };
    let name = request.text("name")?;
    let mut view = json!({ "view": "print", "name": name });
    for key in ["component", "solid"] {
        if let Some(value) = request.text_or(key)? {
            view[key] = json!(value);
        }
    }
    summary_in(&project, &view, plate)
}

/// The summary of one plate (the print's own when `plate` is `None`) of the sliced file a name shows.
pub(crate) fn summary(project: &Project, name: &str, plate: Option<u32>) -> Reply {
    summary_in(project, &json!({ "view": "print", "name": name }), plate)
}

fn summary_in(project: &Project, view: &Value, plate: Option<u32>) -> Reply {
    let name = view["name"].as_str().unwrap_or_default();
    let spec = views::stage(project, view)?;
    let print = spec.print.ok_or_else(|| Failure::new("not_found", format!("{name} has no sliced file")).hint("slice its model, or name the sliced file in the catalog's prints"))?;
    let plate = plate.unwrap_or(print.plate);
    if print.path.to_string_lossy().ends_with(".json.gz") && plate != print.plate {
        return Err(bad(format!("the recording shows plate {}", print.plate)));
    }
    let toolpath = bomcad_print::read_playback(&print.path, plate, &mut |_| {}).map_err(|e| Failure::new("unreadable", format!("{e:#}")))?;
    let mut out = serde_json::to_value(&toolpath.summary).map_err(|e| Failure::new("internal", e.to_string()))?;
    out["file"] = json!(print.path);
    out["plate"] = json!(plate);
    if let Some(component) = spec.view.get("component") {
        out["component"] = component.clone();
    }
    if toolpath.summary.seconds_source == bomcad_print::TimeSource::Recording {
        for key in ["grams", "planner_seconds", "plates"] {
            out[key] = Value::Null;
        }
    } else if out["sliced_at"].is_null()
        && let Some(stamp) = bomcad_project::Stamp::of(&print.path)
    {
        // The archive states no time of its own: the file's is the best there is.
        out["sliced_at"] = json!(crate::details::iso(stamp.modified));
    }
    let owner = project.parts.iter().find(|p| p.models.first().is_some() && p.prints.first().is_some_and(|r| project.path(&r.file) == print.path && r.plate == plate));
    let judged = match owner {
        Some(part) => crate::slices::judge(project, part, || toolpath.summary.build_volume.as_ref().map(|b| (b.min, b.max))),
        None => crate::slices::Judged::unknown(NO_PART, "could not tell: this plate is no part's print, so there is no model to compare"),
    };
    out["stale"] = judged.stale();
    out["slice"] = judged.json();
    Ok(out)
}
