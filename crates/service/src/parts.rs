//! `parts.list`, `part.details` and `thumb`.
use crate::{Failure, Reply, Request, Service, bad, not_found, views};
use bomcad_project::{Found, Kind, Part, Project};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The most solids a details section lists one by one.
const LISTED: usize = 100;

/// The fits whose sides name a part.
pub(crate) fn fits_of<'a>(project: &'a Project, part: &Part) -> Vec<&'a bomcad_project::Fit> {
    project.fits.iter().filter(|f| f.a.iter().chain(&f.b).any(|s| *s == part.id)).collect()
}

/// The checks about a part, by the ids `checks.list` gives them.
pub(crate) fn check_ids(project: &Project, part: &Part) -> Vec<String> {
    let mut ids: Vec<String> = fits_of(project, part).iter().map(|f| format!("fit:{}", f.id)).collect();
    ids.push(format!("print:{}", part.id));
    ids.push(format!("solids:{}", part.id));
    ids
}

/// A part as one line of a list.
pub(crate) fn item(service: &Service, project: &Project, part: &Part, checks: &BTreeMap<String, Value>, measuring: &BTreeSet<String>) -> Value {
    let mut views = Vec::new();
    if !part.models.is_empty() {
        views.push("3d");
    }
    let printable = !crate::slices::choices(project, part).is_empty();
    if printable || !part.prints.is_empty() {
        views.push("print");
    }
    if (!part.models.is_empty() && !part.bom.is_empty()) || !fits_of(project, part).is_empty() {
        views.push("fit");
    }
    let failing = check_ids(project, part).iter().any(|id| checks.get(id).is_some_and(|c| c["state"] == "fail" && !measuring.contains(id)));
    let mut out = json!({
        "name": part.id,
        "title": part.name,
        "kind": part.kind.name(),
        "views": views,
        "marks": { "print": printable, "failing": failing },
    });
    if !part.bom.is_empty() {
        out["marks"]["assembly"] = json!(true);
    }
    if part.id != part.name {
        out["subtitle"] = json!(part.id);
    }
    if let Some(model) = part.models.first() {
        if let Some(thumb) = service.inner.thumbs.known(&project.path(&model.read), &model.solids) {
            out["thumb"] = json!(thumb);
        }
    }
    out
}

fn matches(part: &Part, query: &str) -> bool {
    let query = query.to_lowercase();
    let hit = |text: &str| text.to_lowercase().contains(&query);
    hit(&part.id)
        || hit(&part.name)
        || part.description.as_deref().is_some_and(hit)
        || part.aliases.iter().any(|a| hit(a))
        || part.maker_number.as_deref().is_some_and(hit)
        || part.models.iter().any(|m| hit(&m.file))
}

pub(crate) fn list(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "query"])?;
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let (checks, measuring) = service.with_open(handle, |o| (o.checks.clone(), o.measuring.clone()))?;
    let query = request.text_or("query")?.map(str::trim).filter(|q| !q.is_empty());
    let shown: Vec<&Part> = project.parts.iter().filter(|p| query.is_none_or(|q| matches(p, q))).collect();
    let mut sections: Vec<(String, Vec<&Part>)> = Vec::new();
    let roots: Vec<&Part> = project.roots.iter().filter_map(|id| shown.iter().find(|p| p.id == *id).copied()).collect();
    let is_root = |p: &Part| project.roots.contains(&p.id);
    sections.push(("Products".into(), roots));
    if project.catalog_file.is_some() {
        for kind in [Kind::Assembly, Kind::Made, Kind::Bought, Kind::Tool, Kind::Other, Kind::File] {
            sections.push((kind.section().into(), shown.iter().filter(|p| p.kind == kind && !is_root(p)).copied().collect()));
        }
    } else {
        let mut folders: BTreeMap<&str, Vec<&Part>> = BTreeMap::new();
        for part in shown.iter().filter(|p| !is_root(p)) {
            folders.entry(part.folder.as_deref().unwrap_or("")).or_default().push(part);
        }
        for (folder, parts) in folders {
            sections.push((if folder.is_empty() { project.name.clone() } else { folder.to_owned() }, parts));
        }
    }
    let sections: Vec<Value> = sections
        .into_iter()
        .filter(|(_, parts)| !parts.is_empty())
        .map(|(title, parts)| json!({ "title": title, "items": parts.iter().map(|p| item(service, &project, p, &checks, &measuring)).collect::<Vec<_>>() }))
        .collect();
    Ok(json!({ "sections": sections }))
}

pub(crate) fn row(label: &str, value: impl Into<String>) -> Value {
    json!({ "label": label, "value": value.into() })
}

/// A row that is a moment: `value` as an agent reads it, and `time` (ISO 8601) for the app to
/// write in the person's own date and time format, after `lead` when given.
pub(crate) fn timed(label: &str, value: impl Into<String>, time: impl Into<String>, lead: Option<&str>) -> Value {
    let mut out = json!({ "label": label, "value": value.into(), "time": time.into() });
    if let Some(lead) = lead {
        out["lead"] = json!(lead);
    }
    out
}

/// A file's size as Finder writes it: decimal units, three figures (`12.4 KB`, `1.2 MB`).
pub(crate) fn file_size(bytes: u64) -> String {
    let units = ["bytes", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < units.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} {}", if bytes == 1 { "byte" } else { "bytes" }),
        _ if value < 10.0 => format!("{:.1} {}", value, units[unit]),
        _ => format!("{:.0} {}", value, units[unit]),
    }
}

/// A row whose value is code, such as a digest: the app sets it in monospaced type.
pub(crate) fn code(label: &str, value: impl Into<String>) -> Value {
    json!({ "label": label, "value": value.into(), "code": true })
}

pub(crate) fn links(label: &str, links: Vec<(String, Value)>) -> Value {
    json!({ "label": label, "links": links.into_iter().map(|(title, view)| json!({ "title": title, "view": view })).collect::<Vec<_>>() })
}

fn quantity(n: f64) -> String {
    if n.fract() == 0.0 { format!("{n:.0}") } else { bomcad_link::fixed(n, 3) }
}

/// `120 × 64 × 40 mm`.
fn size(bounds: [[f64; 3]; 2]) -> String {
    let [lo, hi] = bounds;
    format!("{} × {} × {} mm", bomcad_link::fixed(hi[0] - lo[0], 2), bomcad_link::fixed(hi[1] - lo[1], 2), bomcad_link::fixed(hi[2] - lo[2], 2))
}

fn more_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The model section (file, size and solids, read from the file itself) and the groups section.
fn model_rows(service: &Service, project: &Project, part: &Part) -> (Vec<Value>, Vec<Value>) {
    let Some(model) = part.models.first() else { return (Vec::new(), Vec::new()) };
    let mut rows = vec![row("File", model.file.clone())];
    if model.read != model.file {
        rows.push(row("Triangles from", model.read.clone()));
    }
    let path = project.path(&model.read);
    let options = bomcad_io::LoadOptions { units: model.units, up: model.up };
    match service.inner.scenes.load(&path, &options, None) {
        Ok((prepared, _, _)) => {
            let scene = prepared.scene();
            let chosen: Vec<&bomcad_scene::Solid> = scene.solids.iter().filter(|s| model.solids.is_empty() || model.solids.iter().any(|g| bomcad_project::glob(g, &s.name))).collect();
            let mut bounds: Option<[[f64; 3]; 2]> = None;
            for [lo, hi] in chosen.iter().filter_map(|s| s.bounds()) {
                bounds = Some(match bounds {
                    None => [lo, hi],
                    Some([a, b]) => [[a[0].min(lo[0]), a[1].min(lo[1]), a[2].min(lo[2])], [b[0].max(hi[0]), b[1].max(hi[1]), b[2].max(hi[2])]],
                });
            }
            if let Some(bounds) = bounds {
                rows.push(row("Size", size(bounds)));
            }
            let solids = if chosen.len() == scene.solids.len() { chosen.len().to_string() } else { format!("{} of {}", chosen.len(), scene.solids.len()) };
            rows.push(row("Solids", solids));
            rows.push(row("Triangles", chosen.iter().map(|s| s.triangle_count()).sum::<usize>().to_string()));
        }
        Err(e) => rows.push(row("Could not read", format!("{e:#}"))),
    }
    let others: Vec<&str> = part.models.iter().skip(1).map(|m| m.file.as_str()).collect();
    if !others.is_empty() {
        rows.push(row("Also drawn by", others.join(", ")));
    }
    let groups = model.groups.iter().map(|g| row(&g.name, g.solids.join(", "))).collect();
    (rows, groups)
}

/// The solids of a part's model, as links that show each alone.
fn solid_links(service: &Service, project: &Project, part: &Part) -> Option<Value> {
    let model = part.models.first()?;
    let path = project.path(&model.read);
    let options = bomcad_io::LoadOptions { units: model.units, up: model.up };
    let (prepared, _, _) = service.inner.scenes.load(&path, &options, None).ok()?;
    let names: Vec<String> = prepared.scene().solids.iter().map(|s| s.name.clone()).filter(|n| model.solids.is_empty() || model.solids.iter().any(|g| bomcad_project::glob(g, n))).collect();
    if names.len() < 2 {
        return None;
    }
    let shown: Vec<(String, Value)> = names.iter().take(LISTED).map(|n| (n.clone(), json!({ "view": "3d", "name": part.id, "only": [n] }))).collect();
    let mut row = links("Solids", shown);
    if names.len() > LISTED {
        row["value"] = json!(format!("and {} more", names.len() - LISTED));
    }
    Some(row)
}

/// What the details pane shows for a part or a file a name finds: its item and its sections,
/// each only when it has rows.
pub(crate) fn sections(service: &Service, handle: &str, project: &Project, name: &str) -> Result<(Value, Vec<(String, Vec<Value>)>), Failure> {
    let (checks, measuring) = service.with_open(handle, |o| (o.checks.clone(), o.measuring.clone()))?;
    let part = match views::part(project, name)? {
        Found::Part(part) => part.clone(),
        Found::File(path) => {
            let title = path.rsplit('/').next().unwrap_or(&path).to_owned();
            let item = json!({ "name": path, "title": title, "subtitle": path, "kind": "file", "views": [], "marks": { "print": false, "failing": false } });
            let size = std::fs::metadata(project.path(&path)).map(|m| m.len()).unwrap_or(0);
            return Ok((item, vec![("File".into(), vec![row("Path", path.clone()), row("Size", file_size(size))])]));
        }
        _ => unreachable!("part() returns parts and files"),
    };
    let mut sections: Vec<(String, Vec<Value>)> = Vec::new();
    let mut identity = vec![row("Id", part.id.clone()), row("Name", part.name.clone())];
    if let Some(d) = &part.description {
        identity.push(row("Description", d.clone()));
    }
    identity.push(row("Kind", part.kind.name()));
    if !part.aliases.is_empty() {
        identity.push(row("Aliases", part.aliases.join(", ")));
    }
    if let Some(n) = &part.maker_number {
        identity.push(row("Maker number", n.clone()));
    }
    if let Some(folder) = &part.folder {
        identity.push(row("Folder", if folder.is_empty() { ".".to_owned() } else { folder.clone() }));
    }
    sections.push(("Identity".into(), identity));
    let (model, groups) = model_rows(service, project, &part);
    sections.push(("Model".into(), model));
    sections.push(("Groups".into(), groups));
    let mut contains = Vec::new();
    if !part.bom.is_empty() {
        let children: Vec<(String, Value)> = part
            .bom
            .iter()
            .map(|i| {
                let title = project.part(&i.part).map_or(i.part.clone(), |p| p.name.clone());
                let unit = if i.unit == "ea" { "×".to_owned() } else { format!("{} of", i.unit) };
                (format!("{} {unit} {title}", quantity(i.quantity)), shown_as(project, &i.part))
            })
            .collect();
        contains.push(links("Contains", children));
    } else if let Some(solids) = solid_links(service, project, &part) {
        contains.push(solids);
    }
    let parents: Vec<(String, Value)> = project.used_in(&part.id).iter().map(|p| (p.name.clone(), shown_as(project, &p.id))).collect();
    if !parents.is_empty() {
        contains.push(links("Used in", parents));
    }
    sections.push(("Contains and used in".into(), contains));
    let mut print = Vec::new();
    if let Some(p) = part.prints.first() {
        print.push(row("File", p.file.clone()));
        print.push(row("Plate", p.plate.to_string()));
        if let Some(title) = &p.title {
            print.push(row("Title", title.clone()));
        }
        print.push(row("Found in", p.from.name()));
        print.push(links("Open", vec![("Print".into(), json!({ "view": "print", "name": part.id }))]));
    }
    sections.push(("Print".into(), print));
    let fits: Vec<(String, Value)> = fits_of(project, &part).iter().map(|f| (f.name.clone().unwrap_or_else(|| f.id.clone()), json!({ "view": "fit", "name": f.id }))).collect();
    sections.push(("Fits".into(), if fits.is_empty() { vec![] } else { vec![links("Fits", fits)] }));
    let (guides, files): (Vec<_>, Vec<_>) = part.documents.iter().partition(|d| project.guides.iter().any(|g| g.file == d.file));
    let mut documents = Vec::new();
    if !guides.is_empty() {
        documents.push(links("Guides", guides.iter().map(|d| (d.title.clone(), json!({ "view": "guide", "name": d.file }))).collect()));
    }
    documents.extend(files.iter().map(|d| row(&d.title, d.file.clone())));
    sections.push(("Documents".into(), documents));
    let mut more: Vec<Value> = part.more.iter().map(|(k, v)| row(k, more_text(v))).collect();
    more.extend(part.bom_more.iter().map(|(k, v)| row(&format!("bom {k}"), more_text(v))));
    sections.push(("More".into(), more));
    Ok((item(service, project, &part, &checks, &measuring), sections))
}

/// Sections as a reply gives them, each only when it has rows.
pub(crate) fn sections_json(sections: Vec<(String, Vec<Value>)>) -> Vec<Value> {
    sections.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| json!({ "title": title, "rows": rows })).collect()
}

/// The view a part is shown in from another's details: its model in 3d, else its print, else
/// its catalog record.
pub(crate) fn shown_as(project: &Project, id: &str) -> Value {
    match project.part(id) {
        Some(p) if !p.models.is_empty() => json!({ "view": "3d", "name": id }),
        Some(p) if !p.prints.is_empty() => json!({ "view": "print", "name": id }),
        Some(_) => json!({ "view": "parts", "name": id }),
        // A guide or change can refer directly to a scene file.
        None => json!({ "view": "3d", "name": id }),
    }
}

pub(crate) fn details(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name"])?;
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let (item, sections) = sections(service, handle, &project, request.text("name")?)?;
    Ok(json!({ "item": item, "sections": sections_json(sections) }))
}

pub(crate) fn thumb(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "name", "px", "was"])?;
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let name = request.text("name")?;
    let px = request.whole("px")?.ok_or_else(|| bad("thumb needs px, the long side in pixels"))?;
    if !(16..=2048).contains(&px) {
        return Err(bad(format!("px must be from 16 to 2048, not {px}")));
    }
    let (model, id) = match views::part(&project, name)? {
        Found::Part(part) => (part.models.first().cloned().ok_or_else(|| not_found(format!("{} has no model to draw", part.id)))?, part.id.clone()),
        Found::File(_) => (views::model_of(&project, name)?, name.to_owned()),
        _ => unreachable!("part() returns parts and files"),
    };
    let read = project.path(&model.read);
    if let Some(was) = request.text_or("was")? {
        let held = service.held_version(&project.root, &read, was).ok_or_else(|| not_found(format!("no earlier version of {} is kept", model.read)))?;
        let path = service.inner.thumbs.draw(&service.inner.scenes, &held.path, None, None, &model.solids, px as u32).map_err(|e| Failure::new("unreadable", format!("{e:#}")))?;
        return Ok(json!({ "path": path }));
    }
    service.inner.history.remember(&project.root, &read, bomcad_io::LoadOptions { units: model.units, up: model.up });
    let path = service
        .inner
        .thumbs
        .draw(&service.inner.scenes, &read, model.units, model.up, &model.solids, px as u32)
        .map_err(|e| Failure::new("unreadable", format!("{e:#}")))?;
    service.emit(&json!({ "event": "thumb.ready", "project": handle, "name": id, "path": path }));
    Ok(json!({ "path": path }))
}
