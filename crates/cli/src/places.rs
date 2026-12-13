//! The project commands: `project`, `parts`, `link` and `checks`, and the links `--link` prints.
use crate::{Invocation, daemon::Client, project};
use anyhow::{Context, Result, bail};
use bomcad_link::Carrier;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The project folder a command means: the one named, else the folder of the nearest
/// `bomcad.toml`, else where the command started.
pub fn root(context: &Invocation, folder: Option<&Path>) -> Result<PathBuf> {
    let folder = match folder {
        Some(folder) => context.start.join(folder),
        None => match project::Project::find_file(&context.start) {
            Some(file) => file.parent().context("bomcad.toml has a folder")?.to_path_buf(),
            None => context.start.clone(),
        },
    };
    folder.canonicalize().with_context(|| format!("{} does not exist", folder.display()))
}

/// Opens the project at `root` in the engine: the whole reply.
pub fn open(client: &Client, context: &Invocation, root: &Path) -> Result<Value> {
    let mut request = json!({"op": "project.open", "root": root});
    if let Some(config) = &context.config {
        request["config"] = json!(context.start.join(config).canonicalize().with_context(|| format!("--config {} does not exist", config.display()))?);
    }
    client.call(&request)
}

/// The project handle of an open reply, or the reply's error.
fn handle(reply: &Value) -> Result<String> {
    if reply["ok"] != true {
        bail!("{}", error_text(reply));
    }
    Ok(reply["result"]["project"].as_str().context("project.open answered no handle")?.to_owned())
}

/// A failed reply's error as one line.
pub fn error_text(reply: &Value) -> String {
    let error = &reply["error"];
    match (error["message"].as_str(), error["hint"].as_str()) {
        (Some(m), Some(h)) => format!("{m} ({h})"),
        (Some(m), None) => m.to_owned(),
        _ => error.as_str().map_or_else(|| error.to_string(), str::to_owned),
    }
}

/// A view as a link, with the project it belongs to.
pub fn link(view: &Value, root: &Path, id: Option<&str>, direct: bool) -> Result<String> {
    let mut view = view.clone();
    view["in"] = json!(root);
    if let Some(id) = id {
        view["project"] = json!(id);
    }
    let carrier = if direct { Carrier::Direct } else { Carrier::Web };
    bomcad_link::format(&view, carrier).map_err(|e| anyhow::anyhow!("{e}"))
}

/// What a command prints, and the exit status it earns.
pub struct Printed {
    pub text: String,
    pub code: i32,
}

pub fn project_command(client: &Client, context: &Invocation, folder: Option<&Path>) -> Result<Printed> {
    let root = root(context, folder)?;
    let reply = open(client, context, &root)?;
    if context.json {
        return Ok(Printed { code: if reply["ok"] == true { 0 } else { 1 }, text: pretty(&reply) });
    }
    handle(&reply)?;
    let r = &reply["result"];
    if context.link {
        return Ok(Printed { text: link(&json!({"view": "parts"}), &root, r["id"].as_str(), context.direct)? + "\n", code: 0 });
    }
    let counts = &r["counts"];
    let kinds = counts["kinds"].as_object().map(|k| k.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let places: Vec<&str> = r["places"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut text = format!("{} ({}) · {}\n", r["name"].as_str().unwrap_or(""), r["id"].as_str().unwrap_or(""), root.display());
    text += &format!("places: {}\n", if places.is_empty() { "none".to_owned() } else { places.join(", ") });
    text += &format!(
        "parts: {} ({kinds}) · with a model {} · with a print {}\n",
        counts["parts"], counts["with_model"], counts["with_print"]
    );
    text += &format!(
        "fits {} · rules {} · changes {} · guides {} · files {} · read in {:.1} ms\n",
        counts["fits"], counts["rules"], counts["changes"], counts["guides"], counts["files"], r["took_ms"].as_f64().unwrap_or(0.0)
    );
    if let Some(catalog) = r["catalog"].as_str() {
        text += &format!("catalog: {catalog}\n");
    }
    text += &crate::say::standing(&r["standing"]);
    let problems = r["problems"].as_array().cloned().unwrap_or_default();
    if problems.is_empty() {
        text += "problems in its files: none\n";
    } else {
        text += &format!("problems in its files: {}\n", problems.len());
        for p in &problems {
            let at = match p["line"].as_u64() {
                Some(line) => format!("{}:{line}", p["file"].as_str().unwrap_or("")),
                None => p["file"].as_str().unwrap_or("").to_owned(),
            };
            let key = p["key"].as_str().map(|k| format!(" {k}")).unwrap_or_default();
            text += &format!("  {at}{key}: {}\n", p["message"].as_str().unwrap_or(""));
        }
    }
    Ok(Printed { text, code: 0 })
}

pub fn parts_command(client: &Client, context: &Invocation, query: Option<&str>) -> Result<Printed> {
    let root = root(context, None)?;
    let opened = open(client, context, &root)?;
    let project = handle(&opened)?;
    let mut request = json!({"op": "parts.list", "project": project});
    if let Some(query) = query {
        request["query"] = json!(query);
    }
    let reply = client.call(&request)?;
    if context.json {
        return Ok(Printed { code: if reply["ok"] == true { 0 } else { 1 }, text: pretty(&reply) });
    }
    if reply["ok"] != true {
        bail!("{}", error_text(&reply));
    }
    let id = opened["result"]["id"].as_str();
    let sections = reply["result"]["sections"].as_array().cloned().unwrap_or_default();
    let items: Vec<&Value> = sections.iter().flat_map(|s| s["items"].as_array().into_iter().flatten()).collect();
    if context.link {
        let mut text = String::new();
        for item in items {
            let view = item["views"].get(0).and_then(Value::as_str).unwrap_or("3d");
            if item["views"].as_array().is_some_and(|v| v.is_empty()) {
                continue;
            }
            text += &link(&json!({"view": view, "name": item["name"]}), &root, id, context.direct)?;
            text.push('\n');
        }
        return Ok(Printed { text, code: 0 });
    }
    let width = items.iter().filter_map(|i| i["name"].as_str()).map(|n| n.chars().count()).max().unwrap_or(0).min(ID_WIDTH);
    let mut text = String::new();
    for section in &sections {
        text += &format!("{}\n", section["title"].as_str().unwrap_or(""));
        for item in section["items"].as_array().into_iter().flatten() {
            let name = shorten_middle(item["name"].as_str().unwrap_or(""), ID_WIDTH);
            let views: Vec<&str> = item["views"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let title = if item["title"] == item["name"] { String::new() } else { item["title"].as_str().unwrap_or("").to_owned() };
            let line = format!("  {name:<width$}  {:<9} {:<12} {title}", item["kind"].as_str().unwrap_or(""), views.join(" "));
            text += line.trim_end();
            text.push('\n');
        }
    }
    if sections.is_empty() {
        text += "no parts\n";
    }
    Ok(Printed { text, code: 0 })
}

/// The widest the parts list's id column grows.
const ID_WIDTH: usize = 32;

/// `text` cut to `width` characters by putting `…` in place of its middle.
fn shorten_middle(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_owned();
    }
    let tail = (width - 1) / 2;
    let head = width - 1 - tail;
    let chars: Vec<char> = text.chars().collect();
    chars[..head].iter().chain(std::iter::once(&'…')).chain(&chars[count - tail..]).collect()
}

/// `bomcad link VIEW [NAME] [KEY=VALUE…]`: the link, checked against the project when there is one.
pub fn link_command(client: &Client, context: &Invocation, view: &str, rest: &[String]) -> Result<Printed> {
    let (name, options) = match rest.split_first() {
        Some((first, others)) if !first.contains('=') => (Some(first.as_str()), others),
        _ => (None, rest),
    };
    let mut body = view.to_owned();
    if let Some(name) = name {
        body += &format!("/{}", bomcad_link::encode(name, true));
    }
    let mut pairs = Vec::new();
    for option in options {
        let (key, value) = option.split_once('=').with_context(|| format!("options are KEY=VALUE, not {option:?}"))?;
        if !bomcad_link::keys().any(|k| k == key) {
            let near = crate::tools::nearest(key, bomcad_link::keys()).map(|k| format!("; did you mean {k}?")).unwrap_or_default();
            eprintln!("warning: {key} is not an option a link knows, so the app keeps it and does nothing with it{near} (bomcad reference links lists the options)");
        }
        pairs.push(format!("{key}={}", bomcad_link::encode(value, false)));
    }
    if !pairs.is_empty() {
        body += &format!("?{}", pairs.join("&"));
    }
    let mut view = bomcad_link::parse(&format!("{}{body}", bomcad_link::DIRECT)).map_err(|e| anyhow::anyhow!("{e}"))?;
    let inside = project::Project::find_file(&context.start).is_some();
    if inside && view.get("in").is_none() {
        let root = root(context, None)?;
        let opened = open(client, context, &root)?;
        let project = handle(&opened)?;
        let resolved = client.call(&json!({"op": "view.resolve", "project": project, "view": view}))?;
        if resolved["ok"] != true && resolved["error"]["code"] != "unsupported" {
            bail!("{}", error_text(&resolved));
        }
        if resolved["ok"] == true {
            for warning in unshowable(client, &project, &view, &resolved["result"]) {
                eprintln!("warning: {warning}; the link is written as asked");
            }
        }
        view["in"] = json!(root);
        if let (None, Some(id)) = (view.get("project"), opened["result"]["id"].as_str()) {
            view["project"] = json!(id);
        }
    }
    let carrier = if context.direct { "direct" } else { "web" };
    let reply = client.call(&json!({"op": "link.format", "view": view, "carrier": carrier}))?;
    if context.json {
        return Ok(Printed { code: if reply["ok"] == true { 0 } else { 1 }, text: pretty(&reply) });
    }
    if reply["ok"] != true {
        bail!("{}", error_text(&reply));
    }
    Ok(Printed { text: format!("{}\n", reply["result"]["link"].as_str().unwrap_or("")), code: 0 })
}

/// What in `view` the app cannot show: a layer, plate or time past the print's, and a solid
/// named in a role that the model does not have.
fn unshowable(client: &Client, project: &str, view: &Value, resolved: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if view["view"] == "print" {
        let summary = |plate: Option<&Value>| {
            let mut request = json!({"op": "print.summary", "project": project, "name": view["name"]});
            if let Some(plate) = plate {
                request["plate"] = plate.clone();
            }
            client.call(&request).ok().filter(|r| r["ok"] == true).map(|r| r["result"].clone())
        };
        let whole = summary(None);
        let plates = whole.as_ref().and_then(|s| s["plates"].as_u64());
        let plate = view["plate"].as_u64();
        match (plate, plates) {
            (Some(plate), Some(plates)) if plate > plates => out.push(format!("plate {plate} is past the print's {plates}")),
            _ => {
                if let Some(shown) = if plate.is_some() { summary(view.get("plate")) } else { whole } {
                    if let (Some(layer), Some(layers)) = (view["layer"].as_u64(), shown["layers"].as_u64()) {
                        if layer > layers {
                            out.push(format!("layer {layer} is past the print's {layers} layers"));
                        }
                    }
                    if let (Some(time), Some(seconds)) = (view["time"].as_f64(), shown["seconds"].as_f64()) {
                        if time > seconds {
                            out.push(format!("time {time} s is past the print's {seconds:.0} s"));
                        }
                    }
                }
            }
        }
    }
    let roles = ["only", "hide", "xray", "ghost", "highlight", "select"];
    let scene = &resolved["stage"]["scene"];
    if roles.iter().any(|r| view.get(*r).is_some()) && scene["file"].is_string() {
        let mut question = json!({"op": "where", "pattern": "", "scene": scene["file"]});
        for key in ["units", "up"] {
            if let Some(v) = scene.get(key).filter(|v| v.is_string()) {
                question[key] = v.clone();
            }
        }
        let names: Vec<String> = client
            .call(&question)
            .ok()
            .map(|r| r["result"]["data"]["parts"].as_array().into_iter().flatten().filter_map(|p| p["name"].as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        if !names.is_empty() {
            for role in roles {
                for glob in view[role].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if !names.iter().any(|n| bomcad_project::glob(glob, n)) {
                        let near = crate::tools::nearest(glob, names.iter().map(String::as_str)).map(|n| format!(" (nearest: {n})")).unwrap_or_default();
                        out.push(format!("{role} names {glob:?}, which no solid of the model is{near}"));
                    }
                }
            }
        }
    }
    out
}

pub fn checks_command(client: &Client, context: &Invocation, id: Option<&str>) -> Result<Printed> {
    let root = root(context, None)?;
    let opened = open(client, context, &root)?;
    let project = handle(&opened)?;
    let mut request = json!({"op": "check.run", "project": project});
    if let Some(id) = id {
        request["id"] = json!(id);
    }
    let reply = client.call(&request)?;
    let code = |checks: &[Value]| {
        if checks.iter().any(|c| c["state"] == "fail") {
            1
        } else if checks.iter().any(|c| c["state"] == "unmeasured") {
            3
        } else {
            0
        }
    };
    let checks = reply["result"]["checks"].as_array().cloned().unwrap_or_default();
    if context.json {
        return Ok(Printed { code: if reply["ok"] == true { code(&checks) } else { 2 }, text: pretty(&reply) });
    }
    if reply["ok"] != true {
        bail!("{}", error_text(&reply));
    }
    let id_of = opened["result"]["id"].as_str();
    if context.link {
        let mut text = String::new();
        for check in &checks {
            text += &link(&check["view"], &root, id_of, context.direct)?;
            text.push('\n');
        }
        return Ok(Printed { text, code: code(&checks) });
    }
    let width = checks.iter().filter_map(|c| c["id"].as_str()).map(|n| n.chars().count()).max().unwrap_or(0);
    let mut text = String::new();
    for c in &checks {
        let state = c["state"].as_str().unwrap_or("").to_uppercase();
        let said = c["measured"].as_str().or(c["reason"].as_str()).unwrap_or("");
        text += &format!("{state:<10}  {:<width$}  {} · {said}\n", c["id"].as_str().unwrap_or(""), c["title"].as_str().unwrap_or(""));
        if let Some(next) = c["next"].as_str().or(c["evidence"]["next"].as_str()) {
            text += &format!("{:<10}  {:<width$}  next: {next}\n", "", "");
        }
    }
    let count = |s: &str| checks.iter().filter(|c| c["state"] == s).count();
    text += &format!("{} passed, {} failed, {} unmeasured\n", count("pass"), count("fail"), count("unmeasured"));
    Ok(Printed { text, code: code(&checks) })
}

pub fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()) + "\n"
}

/// The solids a scene question was about, as its reply names them.
fn subjects(result: &Value) -> Vec<String> {
    let data = &result["data"];
    let mut names: Vec<String> = Vec::new();
    for found in [&data["part"]["name"], &data["a"]["name"], &data["b"]["name"], &data["closest"]["part"]["name"]] {
        if let Some(name) = found.as_str() {
            names.push(name.to_owned());
        }
    }
    for part in data["parts"].as_array().into_iter().flatten() {
        if let Some(name) = part["name"].as_str() {
            names.push(name.to_owned());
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

/// The link to the view a scene command showed: the scene from its project's folder (the
/// nearest `bomcad.toml`'s, else the scene's own), with what the command was about.
pub fn scene_link(context: &Invocation, spec: &project::SceneSpec, op: &str, request: &Value, result: &Value) -> Result<String> {
    let found = project::Project::find(&context.start, context.config.as_deref())?;
    let root = match &found {
        Some(p) => p.dir().canonicalize()?,
        None => spec.path.parent().context("a scene has a folder")?.to_path_buf(),
    };
    let name = spec.path.strip_prefix(&root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| spec.path.to_string_lossy().into_owned());
    let id = found.as_ref().and_then(|p| p.config.id.clone());
    let names = subjects(result);
    let mut view = json!({"view": "3d", "name": name});
    match op {
        "gap" | "overlap" if names.len() == 2 => view = json!({"view": "fit", "name": format!("{}+{}", names[0], names[1])}),
        "section" => {
            let n: Vec<f64> = request["normal"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
            let length2: f64 = n.iter().map(|c| c * c).sum();
            let offset = request["offset"].as_f64().unwrap_or(0.0);
            if n.len() == 3 && length2 > 0.0 {
                let at: Vec<f64> = n.iter().map(|c| c * offset / length2).collect();
                view["section"] = json!({"at": at, "normal": n});
            }
            view["highlight"] = json!(names);
        }
        "check" => view = json!({"view": "check"}),
        "info" => (),
        _ if !names.is_empty() => view["highlight"] = json!(names),
        _ => (),
    }
    link(&view, &root, id.as_deref(), context.direct)
}

/// The link to a picture's view: its camera and what it drew, as link options.
pub fn render_link(context: &Invocation, spec: &project::SceneSpec, job: &bomcad_render::job::Job) -> Result<String> {
    let mut view = json!({});
    if let Some(camera) = &job.view {
        view["camera"] = json!(camera);
    }
    for (key, value) in [("cam", &job.cam), ("up", &job.up), ("target", &job.target)] {
        if let Some(v) = value {
            view[key] = json!(v.0);
        }
    }
    if let Some(d) = job.distance {
        view["distance"] = json!(d);
    }
    if let Some(s) = job.span {
        view["span"] = json!(s);
    }
    for (key, globs) in [("only", &job.only), ("hide", &job.hide), ("xray", &job.xray), ("ghost", &job.ghost), ("highlight", &job.highlight), ("select", &job.select)] {
        if !globs.is_empty() {
            view[key] = json!(globs);
        }
    }
    if let Some(section) = &job.section {
        view["section"] = json!({"at": section.at, "normal": section.normal});
    }
    if let Some(clip) = job.clip.first() {
        view["clip"] = json!({"axis": clip.axis, "lo": clip.lo, "hi": clip.hi});
    }
    let base = scene_link(context, spec, "render", &json!({}), &json!({}))?;
    let mut parsed = bomcad_link::parse(&base).map_err(|e| anyhow::anyhow!("{e}"))?;
    for (key, value) in view.as_object().into_iter().flatten() {
        parsed[key] = value.clone();
    }
    let carrier = if context.direct { Carrier::Direct } else { Carrier::Web };
    bomcad_link::format(&parsed, carrier).map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::shorten_middle;

    #[test]
    fn long_ids_lose_their_middle() {
        assert_eq!(shorten_middle("BVM-0002", 32), "BVM-0002");
        let short = shorten_middle("models/brackets/left/bracket-with-a-long-name.step", 32);
        assert_eq!(short, "models/brackets/…-long-name.step");
        assert_eq!(short.chars().count(), 32);
    }
}
