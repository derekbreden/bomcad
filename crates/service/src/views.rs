//! Links and views: `link.parse`, `link.format`, `view.resolve`, and what a stage draws.
use crate::{FitSides, Failure, PrintFile, Reply, Request, SceneFile, Service, StageSpec, bad, not_found};
use bomcad_link::Carrier;
use bomcad_project::{Found, Model, Part, Project, Rule, config::up_name, walk};
use serde_json::{Value, json};

pub(crate) fn parse(request: &Request) -> Reply {
    request.allow(&["link"])?;
    let view = bomcad_link::parse(request.text("link")?).map_err(|e| bad(e.0))?;
    Ok(json!({ "view": view }))
}

pub(crate) fn format(request: &Request) -> Reply {
    request.allow(&["view", "carrier"])?;
    let view = request.get("view").ok_or_else(|| bad("link.format needs view"))?;
    let carrier = match request.text_or("carrier")? {
        None => Carrier::Web,
        Some(c) => Carrier::parse(c).ok_or_else(|| bad(format!("carrier must be web or direct, not {c:?}")))?,
    };
    let link = bomcad_link::format(view, carrier).map_err(|e| bad(e.0))?;
    Ok(json!({ "link": link }))
}

/// The part or file a name finds by the project's one lookup, or a refusal: `ambiguous` naming
/// everything the first matching rule matched, else `not_found` with the nearest names.
pub(crate) fn part<'a>(project: &'a Project, name: &str) -> Result<Found<'a>, Failure> {
    match project.find(name) {
        Found::Nothing => {
            let failure = not_found(format!("no part or file named {name:?}"));
            let near = project.nearest(name);
            Err(if near.is_empty() { failure } else { failure.hint(format!("nearest: {}", near.join(", "))) })
        }
        Found::Ambiguous(ambiguity) => Err(Failure::new("ambiguous", ambiguity.message(name)).hint("name one of them as it is listed")),
        found => Ok(found),
    }
}

/// The model a name draws: a part's first model, or a model file.
pub(crate) fn model_of(project: &Project, name: &str) -> Result<Model, Failure> {
    match part(project, name)? {
        Found::Part(part) => part.models.first().cloned().ok_or_else(|| not_found(format!("{} has no model", part.id))),
        Found::File(path) if walk::model_ext(&path).is_some() => Ok(project.model_file(&path)),
        Found::File(path) => Err(Failure::new("unsupported", format!("{path} is not a model file"))),
        _ => unreachable!("part() returns parts and files"),
    }
}

fn scene_file(project: &Project, model: &Model) -> SceneFile {
    SceneFile { path: project.path(&model.read), units: model.units, up: model.up }
}

/// The solids of `scene` (a file from the root) that a part is: its own model's solids when the
/// scene is its model, else what the bom entries naming it in that scene's parts say.
fn part_solids(project: &Project, part: &Part, scene: &str) -> Result<Vec<String>, Failure> {
    if let Some(model) = part.models.iter().find(|m| m.file == scene || m.read == scene) {
        return Ok(if model.solids.is_empty() { vec!["*".into()] } else { model.solids.clone() });
    }
    let solids: Vec<String> = project
        .parts
        .iter()
        .filter(|p| p.models.first().is_some_and(|m| m.file == scene || m.read == scene))
        .flat_map(|p| p.bom.iter().filter(|i| i.part == part.id).flat_map(|i| i.solids.clone()))
        .collect();
    if solids.is_empty() {
        return Err(not_found(format!("part {} has no solids named in {scene}", part.id))
            .hint("name its solids in its model's solids, or in the bom entry that names it"));
    }
    Ok(solids)
}

/// The part a fit's side names when it is one name the lookup finds a part by, and the rule
/// that found it.
fn side_part<'a>(project: &'a Project, side: &[String]) -> Option<(&'a Part, Option<Rule>)> {
    let [one] = side else { return None };
    match project.lookup(one) {
        (Found::Part(part), rule) => Some((part, rule)),
        _ => None,
    }
}

/// The solids a fit's side stands for in `scene`: a part's, when it names one, else its globs.
/// A side is also solid globs, so a part found by its name or a file name (which a solid's name
/// may share) stands for its solids only when it has solids in the scene. A part that is the
/// whole scene cannot be one side of a fit in it, so its name is read as a solid's.
pub(crate) fn side(project: &Project, side: &[String], scene: &str) -> Result<Vec<String>, Failure> {
    let whole = |part: &Part| part.models.iter().any(|m| (m.file == scene || m.read == scene) && m.solids.is_empty());
    match side_part(project, side) {
        Some((part, _)) if whole(part) => Ok(side.to_vec()),
        Some((part, Some(Rule::Id | Rule::Path | Rule::Scene))) => part_solids(project, part, scene),
        Some((part, _)) => Ok(part_solids(project, part, scene).unwrap_or_else(|_| side.to_vec())),
        None => Ok(side.to_vec()),
    }
}

/// The id of the part one name of a fit's side finds, when it finds one.
pub(crate) fn side_id(project: &Project, name: &str) -> Option<String> {
    side_part(project, std::slice::from_ref(&name.to_owned())).map(|(part, _)| part.id.clone())
}

/// The model two sides meet in: `named`, else the project's default scene, else the first side's model.
pub(crate) fn fit_scene(project: &Project, named: Option<&str>, first: &[String]) -> Result<Model, Failure> {
    if let Some(named) = named {
        let path = project.scene_path(named).ok_or_else(|| not_found(format!("scene {named:?} is neither a [scenes] name nor a file")))?;
        return Ok(project.model_file(&path));
    }
    if let Some(scene) = project.default_scene() {
        return Ok(project.model_file(&scene));
    }
    if let Some(model) = side_part(project, first).and_then(|(p, _)| p.models.first()) {
        return Ok(model.clone());
    }
    Err(not_found("no model to measure the fit in").hint("name one with scene in the [[fit]], or scene in bomcad.toml"))
}

/// The declared fit a `fit` view's name shows: the fit of that id, else the first declared fit
/// that names a part the name finds.
pub(crate) fn declared_fit<'a>(project: &'a Project, name: &str) -> Option<&'a bomcad_project::Fit> {
    if let Some(fit) = project.fits.iter().find(|f| f.id == name) {
        return Some(fit);
    }
    match project.find(name) {
        Found::Part(part) => fits_naming(project, &part.id).into_iter().next(),
        _ => None,
    }
}

/// The declared fits whose sides name the part `id`.
pub(crate) fn fits_naming<'a>(project: &'a Project, id: &str) -> Vec<&'a bomcad_project::Fit> {
    project.fits.iter().filter(|f| f.a.iter().chain(&f.b).any(|s| s == id || side_id(project, s).as_deref() == Some(id))).collect()
}

fn with_fit_defaults(mut view: Value) -> Value {
    if view.get("pose").is_none() {
        view["pose"] = json!("seated");
    }
    if view.get("map").is_none() {
        view["map"] = json!(true);
    }
    view
}

/// A pair picked on screen belongs to the open model. Its solid names must never
/// resolve as catalog aliases, or against a different assembly's default scene.
fn model_fit(project: &Project, name: &str, mut view: Value, mut spec: StageSpec) -> Result<StageSpec, Failure> {
    let (id, title, model) = match project.find(name) {
        Found::Part(part) => {
            let model = if let Some(model) = part.models.first() {
                model.clone()
            } else {
                // Some bought components exist only as BOM entries in the main assembly.
                let mut scene = fit_scene(project, None, std::slice::from_ref(&part.id))?;
                scene.solids = part_solids(project, part, &scene.file)?;
                scene
            };
            (part.id.clone(), part.name.clone(), model)
        }
        Found::File(path) => (path.clone(), path.rsplit('/').next().unwrap_or(&path).to_owned(), model_of(project, &path)?),
        Found::Ambiguous(ambiguity) => return Err(Failure::new("ambiguous", ambiguity.message(name)).hint("name one of them as it is listed")),
        Found::Nothing => {
            let known: Vec<&str> = project.fits.iter().map(|f| f.id.as_str()).collect();
            let failure = not_found(format!("no fit or part named {name:?}"));
            return Err(if known.is_empty() { failure.hint("compare two solids with fit/A+B") } else { failure.hint(format!("the fits are {}", known.join(", "))) });
        }
    };
    spec.title = title;
    spec.subtitle = subtitle(project, &id, &spec.title);
    spec.scene = Some(scene_file(project, &model));
    let moving = view["moving"].as_str();
    let fixed = view["fixed"].as_str();
    if [moving, fixed].into_iter().flatten().any(|s| s.trim().is_empty() || s.contains(['*', '?'])) {
        return Err(bad("choose a named solid on each side of the fit"));
    }
    match (moving, fixed) {
        (Some(a), Some(b)) => {
            if a.to_lowercase() == b.to_lowercase() {
                return Err(bad("choose two different solids for the fit"));
            }
            spec.solids = vec![a.to_owned(), b.to_owned()];
            spec.fit = Some(FitSides {
                a: vec![a.to_owned()],
                b: vec![b.to_owned()],
                pull: None,
                // Distinguish overlap from clearance without inventing a design tolerance.
                meant: Some([0.0, f64::INFINITY]),
                kind: None,
                travel: None,
            });
        }
        (None, Some(_)) => return Err(bad("choose the moving solid before the fixed solid")),
        (Some(a), None) => view["select"] = json!([a]),
        (None, None) => {
            spec.solids = model.solids;
            // For a component defined by a subset of an assembly, expose the
            // surrounding solids so the user can pick its counterpart.
            if !spec.solids.is_empty() && view.get("only").is_none() {
                view["only"] = json!(["*"]);
            }
        }
    }
    spec.view = with_fit_defaults(view);
    Ok(spec)
}

fn subtitle(project: &Project, id: &str, title: &str) -> String {
    if id == title { project.name.clone() } else { format!("{id} · {}", project.name) }
}

/// Everything a view resolves to.
pub(crate) fn stage(project: &Project, view: &Value) -> Result<StageSpec, Failure> {
    bomcad_link::format(view, Carrier::Web).map_err(|e| bad(e.0))?;
    let kind = view["view"].as_str().unwrap_or_default();
    let name = view.get("name").and_then(Value::as_str);
    let mut resolved = view.clone();
    resolved["project"] = json!(project.id);
    resolved["in"] = json!(project.root);
    let mut spec = StageSpec { title: String::new(), subtitle: project.name.clone(), scene: None, solids: Vec::new(), print: None, fit: None, view: Value::Null };
    if ["3d", "print", "fit"].contains(&kind) && resolved.get("edges").is_none() {
        resolved["edges"] = json!(true);
    }
    match (kind, name) {
        ("3d", Some(name)) => match part(project, name)? {
            Found::Part(part) => {
                let model = part.models.first().ok_or_else(|| not_found(format!("{} has no model to show", part.id)))?;
                spec.title = part.name.clone();
                spec.subtitle = subtitle(project, &part.id, &part.name);
                spec.scene = Some(scene_file(project, model));
                spec.solids = model.solids.clone();
            }
            Found::File(path) => {
                let model = model_of(project, &path)?;
                spec.title = path.rsplit('/').next().unwrap_or(&path).to_owned();
                spec.subtitle = subtitle(project, &path, &spec.title);
                spec.scene = Some(scene_file(project, &model));
            }
            _ => unreachable!("part() returns parts and files"),
        },
        ("print", Some(name)) => {
            let (title, id, print, model) = match part(project, name)? {
                Found::Part(part) => {
                    let target = crate::slices::selected(project, part, view)?;
                    if target.id != part.id {
                        resolved["component"] = json!(target.id);
                    }
                    let print = target.prints.first().filter(|p| project.path(&p.file).is_file()).cloned();
                    (part.name.clone(), part.id.clone(), print, target.models.first().cloned())
                }
                Found::File(path) => {
                    let sliced = walk::classify(&path) == Some(walk::Found::Sliced);
                    let print = sliced.then(|| bomcad_project::PrintRef { file: path.clone(), plate: 1, title: None, from: bomcad_project::PrintSource::Discovery, more: Default::default() });
                    let model = (!sliced && walk::model_ext(&path).is_some()).then(|| project.model_file(&path));
                    (path.rsplit('/').next().unwrap_or(&path).to_owned(), path.clone(), print, model)
                }
                _ => unreachable!("part() returns parts and files"),
            };
            spec.subtitle = subtitle(project, &id, &title);
            spec.title = title;
            spec.scene = model.as_ref().map(|m| scene_file(project, m));
            spec.solids = model.map(|m| m.solids).unwrap_or_default();
            if let Some(print) = print {
                let plate = view.get("plate").and_then(Value::as_u64).map_or(print.plate, |p| p as u32);
                if print.file.ends_with(".json.gz") {
                    if plate != print.plate {
                        return Err(bad(format!("the recording shows plate {}", print.plate)));
                    }
                    if matches!(view["color"].as_str(), Some("filament" | "speed")) {
                        resolved["color"] = json!("type");
                    }
                }
                spec.print = Some(PrintFile { path: project.path(&print.file), plate });
                resolved["plate"] = json!(plate);
            }
            if resolved.get("color").is_none() {
                resolved["color"] = json!("type");
            }
        }
        ("fit", Some(name)) => {
            if view.get("moving").is_some() || view.get("fixed").is_some() {
                return model_fit(project, name, resolved, spec);
            }
            let declared = declared_fit(project, name);
            let (title, a, b, scene, pull, meant, kind, travel) = match (declared, name.split_once('+')) {
                (Some(fit), _) => {
                    let scene = fit_scene(project, fit.scene.as_deref(), &fit.a)?;
                    let title = fit.name.clone().unwrap_or_else(|| fit.id.clone());
                    (title, fit.a.clone(), fit.b.clone(), scene, fit.pull, Some(fit.meant()), Some(fit.kind.name().to_owned()), fit.travel)
                }
                (None, Some((a, b))) => {
                    let (a, b) = (vec![a.to_owned()], vec![b.to_owned()]);
                    let scene = fit_scene(project, None, &a)?;
                    (format!("{} + {}", a[0], b[0]), a, b, scene, None, None, None, None)
                }
                (None, None) => return model_fit(project, name, resolved, spec),
            };
            let a = side(project, &a, &scene.file)?;
            let b = side(project, &b, &scene.file)?;
            spec.title = title;
            spec.subtitle = format!("fit · {}", project.name);
            spec.scene = Some(scene_file(project, &scene));
            spec.solids = a.iter().chain(&b).cloned().collect();
            spec.fit = Some(FitSides { a, b, pull, meant, kind, travel });
            resolved = with_fit_defaults(resolved);
        }
        ("check", None) => spec.title = "Checks".into(),
        ("check", Some(id)) => spec.title = crate::checks::title_of(project, id).ok_or_else(|| not_found(format!("no check named {id:?}")).hint("checks.list lists every check"))?,
        ("change", None) => spec.title = "Changes".into(),
        ("change", Some(id)) => {
            let change = project.changes.iter().find(|c| c.id == id).ok_or_else(|| not_found(format!("no change named {id:?}")))?;
            spec.title = change.title.clone();
        }
        ("guide", None) => spec.title = "Guides".into(),
        ("guide", Some(file)) => {
            let guide = project.guides.iter().find(|g| g.file == file).ok_or_else(|| not_found(format!("no guide at {file:?}")))?;
            spec.title = guide.title.clone();
        }
        ("parts", None) => spec.title = "Parts".into(),
        ("parts", Some(name)) => {
            let (id, title) = match part(project, name)? {
                Found::Part(p) => (p.id.clone(), p.name.clone()),
                Found::File(path) => (path.clone(), path.rsplit('/').next().unwrap_or(&path).to_owned()),
                _ => unreachable!("part() returns parts and files"),
            };
            spec.subtitle = subtitle(project, &id, &title);
            spec.title = title;
        }
        ("cost", _) | ("build", _) => {
            spec.title = "Materials".into();
            spec.subtitle = project.name.clone();
        }
        _ => return Err(bad(format!("a {kind} view needs a name"))),
    }
    spec.view = resolved;
    Ok(spec)
}

fn scene_json(scene: &SceneFile) -> Value {
    json!({ "file": scene.path, "units": scene.units.map(|u| u.name()), "up": scene.up.map(up_name) })
}

/// A stage spec as `view.resolve` answers it.
pub(crate) fn stage_json(spec: &StageSpec) -> Value {
    let staged = spec.scene.is_some() || spec.print.is_some() || spec.fit.is_some();
    let stage = staged.then(|| {
        json!({
            "scene": spec.scene.as_ref().map(scene_json),
            "solids": spec.solids,
            "print": spec.print.as_ref().map(|p| json!({ "file": p.path, "plate": p.plate })),
            "fit": spec.fit.as_ref().map(|f| json!({
                "a": f.a,
                "b": f.b,
                "pull": f.pull,
                "meant": f.meant.map(|[lo, hi]| json!([lo, if hi.is_finite() { json!(hi) } else { Value::Null }])),
            })),
        })
    });
    json!({ "title": spec.title, "subtitle": spec.subtitle, "stage": stage, "view": spec.view })
}

pub(crate) fn resolve(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "view"])?;
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let view = request.get("view").ok_or_else(|| bad("view.resolve needs view"))?;
    let mut out = stage_json(&crate::versions::resolved(service, &project, stage(&project, view)?)?);
    if let (Some("print"), Some(name)) = (view["view"].as_str(), view["name"].as_str()) {
        let (model, job) = match project.find(name) {
            Found::Part(root) => {
                let choices = crate::slices::choices(&project, root);
                let selected = out["view"]["component"].as_str().and_then(|id| project.part(id)).unwrap_or(root);
                let print = selected.prints.first();
                out["prints"] = json!(choices.iter().map(|p| {
                    let entry = &p.prints[0];
                    let field = |key: &str| entry.more.get("process")?.get(key)?.as_str();
                    json!({ "id": p.id, "name": p.name, "plate": entry.plate, "recording": entry.file.ends_with(".json.gz"),
                        "printer": field("Printer"), "material": field("Material") })
                }).collect::<Vec<_>>());
                out["printPart"] = json!(selected.id);
                if let Some(solid) = view["solid"].as_str()
                    && selected.id != root.id && !crate::slices::matches_solid(root, selected, solid)
                {
                    out["unmatchedSolid"] = json!(solid);
                }
                selected.models.first().map(|m| crate::slices::sources(&project, m, print)).unwrap_or_default()
            }
            Found::File(file) => crate::slices::sources(&project, &project.model_file(&file), None),
            _ => (None, None),
        };
        out["modelFile"] = json!(model);
        out["slicerProject"] = json!(job);
    }
    if let (Some("fit"), Some(name)) = (view["view"].as_str(), view["name"].as_str()) {
        if let (None, false, Found::Part(part)) = (project.fits.iter().find(|f| f.id == name), name.contains('+'), project.find(name)) {
            out["fits"] = json!(fits_naming(&project, &part.id).iter().map(|f| fit_choice(service, handle, f)).collect::<Vec<_>>());
        }
    }
    Ok(out)
}

/// A declared fit as a choice: its id, name, and the state its check last had.
pub(crate) fn fit_choice(service: &Service, handle: &str, fit: &bomcad_project::Fit) -> Value {
    let state = crate::checks::state_of(service, handle, &format!("fit:{}", fit.id)).unwrap_or(json!("unmeasured"));
    json!({ "id": fit.id, "name": fit.name.clone().unwrap_or_else(|| fit.id.clone()), "state": state })
}
