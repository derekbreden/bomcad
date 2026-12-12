//! The tools that answer in JSON: what a project holds, its parts, links, measures, fits,
//! prints, checks, and the reference texts.

use crate::place::{Opened, Place, text};
use crate::{Out, Tools};
use bomcad_mcp::ToolResult;
use serde_json::{Map, Value, json};

/// The keys of a View that are options, in the order `LINKS.md` lists them.
pub(crate) const OPTIONS: [&str; 30] = [
    "camera", "cam", "up", "target", "distance", "span", "only", "hide", "xray", "ghost", "highlight", "select", "section", "clip",
    "edges", "pick", "compare", "was", "wipe", "component", "solid", "plate", "layer", "time", "color", "moving", "fixed", "pose", "map", "page",
];

/// A view the arguments name, checked against the project, with the place it is in.
pub(crate) struct Shown {
    pub place: Place,
    /// The View, with every name found and every default filled in.
    pub view: Value,
    pub title: String,
    pub subtitle: String,
}

fn object(mut value: Value, place: &Place, link: Option<String>) -> ToolResult {
    if let (Some(link), Some(object)) = (link, value.as_object_mut()) {
        object.insert("link".into(), json!(link));
    }
    ToolResult::Json(place.relative(value))
}

/// The views a part or check reply carries, each replaced by its link.
fn linked(value: Value, place: &Place) -> Out<Value> {
    Ok(match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, value) in map {
                if key == "view" && value.get("view").is_some() {
                    out.insert("link".into(), json!(place.link(&value)?));
                } else {
                    out.insert(key, linked(value, place)?);
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(|v| linked(v, place)).collect::<Out<_>>()?),
        other => other,
    })
}

pub(crate) fn project(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let opened = tools.open(text(arguments, "project").unwrap_or_default())?;
    let scene = tools.default_scene(&opened)?.map(|m| m.name);
    let s = &opened.summary;
    let out = json!({
        "name": s["name"],
        "id": s["id"],
        "places": s["places"],
        "counts": s["counts"],
        "problems": s["problems"],
        "catalog": s["catalog"],
        "manifest": s["manifest"],
        "scene": scene,
        "checks": s["standing"],
    });
    let place = Place::Project(opened);
    let link = place.link(&json!({ "view": "parts" }))?;
    let ToolResult::Json(mut out) = object(out, &place, Some(link)) else { unreachable!("object answers JSON") };
    out["root"] = json!(place.root());
    Ok(ToolResult::Json(out))
}

pub(crate) fn parts(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let opened = tools.open(text(arguments, "project").unwrap_or_default())?;
    let mut request = json!({ "op": "parts.list", "project": opened.handle });
    if let Some(query) = text(arguments, "query") {
        request["query"] = json!(query);
    }
    let reply = tools.ask(request)?;
    let place = Place::Project(opened);
    let mut sections = Vec::new();
    for section in reply["sections"].as_array().into_iter().flatten() {
        let mut parts = Vec::new();
        for item in section["items"].as_array().into_iter().flatten() {
            parts.push(item_json(item, &place)?);
        }
        sections.push(json!({ "title": section["title"], "parts": parts }));
    }
    let empty = sections.is_empty();
    let mut out = json!({ "sections": sections });
    if empty {
        out["note"] = json!(match text(arguments, "query") {
            Some(query) => format!("no part holds {query:?}; call parts without a query to list every part"),
            None => "the project has no parts: no model, sliced file or catalog was found".to_owned(),
        });
    }
    let link = place.link(&json!({ "view": "parts" }))?;
    Ok(object(out, &place, Some(link)))
}

/// One sidebar item, with the link to its first view.
fn item_json(item: &Value, place: &Place) -> Out<Value> {
    let mut out = json!({ "name": item["name"], "title": item["title"], "kind": item["kind"], "views": item["views"] });
    if let Some(subtitle) = item.get("subtitle") {
        out["subtitle"] = subtitle.clone();
    }
    out["print"] = item["marks"]["print"].clone();
    out["failing"] = item["marks"]["failing"].clone();
    if let Some(first) = item["views"].as_array().and_then(|v| v.first()) {
        out["link"] = json!(place.link(&json!({ "view": first, "name": item["name"] }))?);
    }
    Ok(out)
}

pub(crate) fn part(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let opened = tools.open(text(arguments, "project").unwrap_or_default())?;
    let name = text(arguments, "name").unwrap_or_default();
    let reply = tools.ask(json!({ "op": "part.details", "project": opened.handle, "name": name }))?;
    let place = Place::Project(opened);
    let item = &reply["item"];
    let mut links = Map::new();
    for view in item["views"].as_array().into_iter().flatten() {
        if let Some(view) = view.as_str() {
            links.insert(view.to_owned(), json!(place.link(&json!({ "view": view, "name": item["name"] }))?));
        }
    }
    let out = json!({
        "name": item["name"],
        "title": item["title"],
        "kind": item["kind"],
        "links": links,
        "sections": linked(reply["sections"].clone(), &place)?,
    });
    Ok(object(out, &place, None))
}

pub(crate) fn bom(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let opened = tools.open(text(arguments, "project").unwrap_or_default())?;
    let op = if arguments.get("plan").and_then(Value::as_bool) == Some(true) { "build.plan" } else { "bom" };
    let mut request = json!({ "op": op, "project": opened.handle });
    for key in ["name", "quantity", "tree"] {
        if key == "tree" && op == "build.plan" { continue; }
        if let Some(value) = arguments.get(key) {
            request[key] = value.clone();
        }
    }
    let mut reply = tools.ask(request)?;
    let view = reply["view"].take();
    if let Some(object) = reply.as_object_mut() {
        object.remove("view");
    }
    let place = Place::Project(opened);
    let link = place.link(&view)?;
    Ok(object(reply, &place, Some(link)))
}

/// The view `link` and `picture` arguments name, checked: a name that finds nothing is an error
/// with the nearest names.
pub(crate) fn shown(tools: &Tools, arguments: &Map<String, Value>) -> Out<Shown> {
    let place = tools.place(arguments)?;
    let kind = text(arguments, "view").unwrap_or_default();
    let mut view = json!({ "view": kind });
    for key in OPTIONS {
        if let Some(value) = arguments.get(key) {
            view[key] = value.clone();
        }
    }
    let name = text(arguments, "name");
    match &place {
        Place::Scene { model, .. } => {
            if !["3d", "print"].contains(&kind) {
                return Err(ToolResult::error(
                    format!("a {kind} view needs a project"),
                    "Pass project (the folder) instead of scene; with scene, the views are 3d and print.",
                ));
            }
            view["name"] = json!(name.unwrap_or(&model.name));
            let title = model.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            place.link(&view)?;
            Ok(Shown { title, subtitle: String::new(), view, place })
        }
        Place::Project(opened) => {
            if let Some(name) = name {
                view["name"] = json!(name);
            }
            if let ("check", Some(id)) = (kind, name) {
                known_check(tools, opened, id)?;
            }
            let resolved = tools.ask(json!({ "op": "view.resolve", "project": opened.handle, "view": view }))?;
            Ok(Shown {
                view: resolved["view"].clone(),
                title: resolved["title"].as_str().unwrap_or_default().to_owned(),
                subtitle: resolved["subtitle"].as_str().unwrap_or_default().to_owned(),
                place,
            })
        }
    }
}

fn known_check(tools: &Tools, opened: &Opened, id: &str) -> Out<()> {
    let listed = tools.ask(json!({ "op": "checks.list", "project": opened.handle }))?;
    let ids: Vec<&str> = listed["checks"].as_array().into_iter().flatten().filter_map(|c| c["id"].as_str()).collect();
    if ids.contains(&id) {
        return Ok(());
    }
    Err(ToolResult::error(
        format!("no check named {id:?}"),
        if ids.is_empty() { "The project has no checks.".to_owned() } else { format!("The checks are {}.", ids.join(", ")) },
    ))
}

pub(crate) fn link(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let shown = shown(tools, arguments)?;
    let link = shown.place.link(&shown.view)?;
    let out = json!({ "title": shown.title, "subtitle": shown.subtitle });
    Ok(object(out, &shown.place, Some(link)))
}

/// Each question `measure` asks: what it needs, and what else it takes.
const QUESTIONS: [(&str, &[&str], &[&str]); 9] = [
    ("info", &[], &[]),
    ("where", &[], &["pattern"]),
    ("features", &[], &["pattern"]),
    ("around", &["solid"], &["within"]),
    ("gap", &["a", "b"], &[]),
    ("overlap", &["a", "b"], &[]),
    ("move", &["solid", "by"], &["against", "min_volume"]),
    ("section", &["solid", "normal", "offset"], &[]),
    ("ray", &["origin", "direction"], &["solid", "max_distance"]),
];

/// The solids a scene reply was about.
fn subjects(result: &Value) -> Vec<String> {
    let data = &result["data"];
    let mut names: Vec<String> = Vec::new();
    for found in [&data["part"]["name"], &data["subject"]["name"], &data["a"]["name"], &data["b"]["name"], &data["closest"]["part"]["name"]] {
        if let Some(name) = found.as_str() {
            names.push(name.to_owned());
        }
    }
    for key in ["parts", "neighbors", "collisions"] {
        for part in data[key].as_array().into_iter().flatten() {
            if let Some(name) = part["name"].as_str().or(part["part"]["name"].as_str()) {
                names.push(name.to_owned());
            }
        }
    }
    for pair in data["overlaps"].as_array().into_iter().flatten() {
        for side in ["a", "b", "part"] {
            if let Some(name) = pair[side]["name"].as_str() {
                names.push(name.to_owned());
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert(n.clone()));
    names
}

pub(crate) fn measure(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let question = text(arguments, "question").unwrap_or_default();
    let (_, needs, takes) = QUESTIONS.iter().find(|(q, _, _)| *q == question).copied().unwrap_or(("", &[], &[]));
    let all: Vec<&str> = needs.iter().chain(takes.iter()).copied().collect();
    for key in arguments.keys() {
        let key = key.as_str();
        if !["project", "scene", "model", "units", "up", "question"].contains(&key) && !all.contains(&key) {
            let takes = if all.is_empty() { "takes nothing besides the model".to_owned() } else { format!("takes {}", all.join(", ")) };
            return Err(ToolResult::error(format!("{question} does not use {key}"), format!("{question} {takes}; leave {key} out.")));
        }
    }
    for key in needs {
        if !arguments.contains_key(*key) {
            return Err(ToolResult::error(format!("{question} needs {key}"), format!("{question} needs {}.", needs.join(", "))));
        }
    }
    let place = tools.place(arguments)?;
    let model = match &place {
        Place::Project(opened) => {
            if arguments.contains_key("units") || arguments.contains_key("up") {
                return Err(ToolResult::error(
                    "units and up go with scene",
                    "A project's files say their units in bomcad.toml ([scenes] and [files]); leave units and up out.",
                ));
            }
            tools.model(opened, text(arguments, "model"))?
        }
        Place::Scene { model, .. } => {
            if arguments.contains_key("model") {
                return Err(ToolResult::error("model goes with project", "With scene, the file is the model; leave model out."));
            }
            model.clone()
        }
    };
    let mut request = json!({ "op": question, "scene": model.path });
    if let Some(units) = &model.units {
        request["units"] = json!(units);
    }
    if let Some(up) = &model.up {
        request["up"] = json!(up);
    }
    for key in &all {
        if let Some(value) = arguments.get(*key) {
            request[if *key == "solid" { "part" } else { key }] = value.clone();
        }
    }
    if question == "around" && request.get("within").is_none() {
        request["within"] = json!(25.0);
    }
    let mut result = tools.ask(request)?;
    if let Some(object) = result.as_object_mut() {
        object.remove("load_ms");
        object.remove("resident");
    }
    let names = subjects(&result);
    let mut view = json!({ "view": "3d", "name": model.name });
    match question {
        "gap" | "overlap" if names.len() == 2 && model.default => view = json!({ "view": "fit", "name": format!("{}+{}", names[0], names[1]) }),
        "section" => {
            let n: Vec<f64> = arguments["normal"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
            let length2: f64 = n.iter().map(|c| c * c).sum();
            let offset = arguments["offset"].as_f64().unwrap_or(0.0);
            if length2 > 0.0 {
                let at: Vec<f64> = n.iter().map(|c| c * offset / length2).collect();
                view["section"] = json!({ "at": at, "normal": n });
            }
            view["highlight"] = json!(names);
        }
        "info" => {}
        _ if !names.is_empty() => view["highlight"] = json!(names),
        _ => {}
    }
    let link = place.link(&view)?;
    Ok(object(result, &place, Some(link)))
}

pub(crate) fn fit(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (fit, a, b) = (text(arguments, "fit"), text(arguments, "a"), text(arguments, "b"));
    let model = text(arguments, "model");
    let opened = tools.open(text(arguments, "project").unwrap_or_default())?;
    let mut request = json!({ "op": "fit.measure", "project": opened.handle });
    match (fit, a, b) {
        (Some(fit), None, None) if model.is_none() => request["fit"] = json!(fit),
        (None, Some(a), Some(b)) => {
            request["a"] = json!(a);
            request["b"] = json!(b);
            if let Some(model) = model {
                request["model"] = json!(model);
            }
        }
        _ => {
            return Err(ToolResult::error(
                "fit takes fit (a [[fit]] id), or a and b (two sides), not both",
                "Pass fit alone, or a and b with the optional model. The checks tool lists the project's fits as fit:<id>.",
            ));
        }
    }
    let mut reply = tools.ask(request)?;
    let view = reply["view"].take();
    if let Some(object) = reply.as_object_mut() {
        object.remove("view");
        object.remove("report");
    }
    let place = Place::Project(opened);
    let link = place.link(&view)?;
    Ok(object(reply, &place, Some(link)))
}

pub(crate) fn print(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let opened = tools.open(text(arguments, "project").unwrap_or_default())?;
    let name = text(arguments, "name").unwrap_or_default();
    let mut request = json!({ "op": "print.summary", "project": opened.handle, "name": name });
    let mut view = json!({ "view": "print", "name": name });
    for key in ["component", "solid", "plate"] {
        if let Some(value) = arguments.get(key) {
            request[key] = value.clone();
            view[key] = value.clone();
        }
    }
    let reply = tools.ask(request)?;
    if let Some(component) = reply.get("component") {
        view["component"] = component.clone();
    }
    let place = Place::Project(opened);
    let link = place.link(&view)?;
    Ok(object(reply, &place, Some(link)))
}

pub(crate) fn checks(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let opened = tools.open(text(arguments, "project").unwrap_or_default())?;
    let id = text(arguments, "id");
    let measure = arguments.get("measure").and_then(Value::as_bool).unwrap_or(false);
    if let Some(id) = id {
        known_check(tools, &opened, id)?;
    }
    let request = match (measure, id) {
        (true, Some(id)) => json!({ "op": "check.run", "project": opened.handle, "id": id }),
        (true, None) => json!({ "op": "check.run", "project": opened.handle }),
        (false, _) => json!({ "op": "checks.list", "project": opened.handle }),
    };
    let measuring = |reply: &Value| reply["checks"].as_array().into_iter().flatten().any(|c| c["state"] == "measuring");
    let reply = tools.ask(request)?;
    let place = Place::Project(opened);
    let mut checks = Vec::new();
    for check in reply["checks"].as_array().into_iter().flatten() {
        if id.is_some_and(|id| check["id"] != id) {
            continue;
        }
        let mut out = json!({
            "id": check["id"],
            "kind": check["kind"],
            "title": check["title"],
            "state": check["state"],
            "measured": check["measured"],
            "meant": check["meant"],
        });
        if let Some(reason) = check.get("reason").filter(|r| !r.is_null()) {
            out["reason"] = reason.clone();
        }
        if check["state"] != "pass" {
            out["evidence"] = check["evidence"].clone();
        }
        out["link"] = json!(place.link(&check["view"])?);
        checks.push(out);
    }
    let mut counts = Map::new();
    for check in &checks {
        let state = check["state"].as_str().unwrap_or("unmeasured").to_owned();
        let n = counts.get(&state).and_then(Value::as_u64).unwrap_or(0);
        counts.insert(state, json!(n + 1));
    }
    let link = place.link(&json!({ "view": "check" }))?;
    let mut out = json!({ "counts": counts, "checks": checks });
    if measuring(&reply) {
        out["note"] = json!("some checks are still being measured in the background; call again later, or with measure: true to wait for them");
    }
    Ok(object(out, &place, Some(link)))
}

/// `PROJECT.md`, `LINKS.md`, `GRAMMAR.md`, `API.md`, and the rules sections of `COMMANDS.md`.
const PROJECT: &str = include_str!("../../project/PROJECT.md");
const REQUESTS: &str = include_str!("../../service/API.md");
const LINKS: &str = include_str!("../../link/LINKS.md");
const PICKS: &str = include_str!("../../pick/GRAMMAR.md");
const COMMANDS: &str = include_str!("../../cli/COMMANDS.md");

/// The part of `COMMANDS.md` that describes rules files: the file's format, then its `check`
/// sections.
fn rules() -> &'static str {
    let start = COMMANDS.find("\n## The rules file\n").map_or(0, |i| i + 1);
    let end = COMMANDS[start..].find("\n## project\n").map_or(COMMANDS.len(), |i| start + i);
    &COMMANDS[start..end]
}

/// The part of `PROJECT.md` that describes costs, labor and stock.
fn costs() -> &'static str {
    let start = PROJECT.find("\n## Costs, labor and stock\n").map_or(0, |i| i + 1);
    let end = PROJECT[start..].find("\n## Names\n").map_or(PROJECT.len(), |i| start + i);
    &PROJECT[start..end]
}

pub(crate) fn reference(arguments: &Map<String, Value>) -> Out<ToolResult> {
    Ok(ToolResult::Text(
        match text(arguments, "topic").unwrap_or_default() {
            "project" => PROJECT,
            "costs" => costs(),
            "rules" => rules(),
            "links" => LINKS,
            "requests" => REQUESTS,
            _ => PICKS,
        }
        .to_owned(),
    ))
}
