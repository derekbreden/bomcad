//! `project.open`, `project.close`, `project.refresh`, `project.sample`, and the lists that come
//! straight from the folder: changes and guides.
use crate::{Failure, Open, Reply, Request, Service, bad, not_found};
use bomcad_project::{Options, Problem, Project, Stamp, changed};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};

fn absolute(request: &Request, key: &str) -> Result<Option<PathBuf>, Failure> {
    match request.text_or(key)? {
        None => Ok(None),
        Some(path) if Path::new(path).is_absolute() => Ok(Some(PathBuf::from(path))),
        Some(path) => Err(bad(format!("{key} must be an absolute path, not {path:?}"))),
    }
}

pub(crate) fn problem_json(p: &Problem) -> Value {
    json!({ "file": p.file, "line": p.line, "key": p.key, "message": p.message })
}

/// What `project.open` answers for an open project.
fn summary(open: &Open) -> Value {
    let p = &open.project;
    let models = p.parts.iter().filter(|part| !part.models.is_empty()).count();
    let prints = p.parts.iter().filter(|part| !part.prints.is_empty()).count();
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for part in &p.parts {
        *kinds.entry(part.kind.name()).or_default() += 1;
    }
    json!({
        "project": open.handle,
        "id": p.id,
        "name": p.name,
        "root": p.root,
        "places": p.places(),
        "problems": p.problems.iter().map(problem_json).collect::<Vec<_>>(),
        "counts": {
            "parts": p.parts.len(),
            "kinds": kinds,
            "with_model": models,
            "with_print": prints,
            "fits": p.fits.len(),
            "rules": p.rules.as_ref().map_or(0, |r| r.rules.len()),
            "changes": p.changes.len(),
            "guides": p.guides.len(),
            "files": p.index.files,
        },
        "catalog": p.catalog_file,
        "manifest": p.config_file,
        "took_ms": p.took.as_secs_f64() * 1000.0,
        "standing": crate::checks::standing(open),
    })
}

/// Where the engine keeps what it last saw of a project's model files.
fn seen_file(service: &Service, root: &Path) -> PathBuf {
    let digest = format!("{:x}", Sha256::digest(root.to_string_lossy().as_bytes()));
    service.cache_dir().join("seen").join(format!("{}.json", &digest[..16]))
}

/// The model files whose size or time differs from when they were last seen, and the record of
/// them as they are now: one entry per part, so a rebuild that writes a part's model and the
/// mesh read in its place is one change, named for the file the part is read from.
fn on_disk(service: &Service, project: &Project) -> Vec<Value> {
    let file = seen_file(service, &project.root);
    let before: BTreeMap<String, [f64; 2]> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let now: BTreeMap<String, [f64; 2]> = project.index.models.iter().map(|(path, s)| (path.clone(), [s.size as f64, s.modified])).collect();
    let mut out: Vec<Value> = Vec::new();
    for (path, stamp) in &now {
        if before.get(path).is_some_and(|old| old != stamp) {
            let owner = project.parts.iter().find(|p| p.models.iter().any(|m| m.read == *path || m.file == *path));
            let entry = json!({ "file": path, "name": owner.map(|p| p.id.clone()), "modified": stamp[1] });
            let read = owner.is_some_and(|p| p.models.iter().any(|m| m.read == *path));
            match out.iter_mut().find(|e| owner.is_some() && e["name"] == entry["name"]) {
                Some(kept) if read => *kept = entry,
                Some(_) => {}
                None => out.push(entry),
            }
        }
    }
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&file, serde_json::to_vec(&now).unwrap_or_default());
    out
}

pub(crate) fn open(service: &Service, request: &Request) -> Reply {
    request.allow(&["root", "config"])?;
    let root = absolute(request, "root")?.ok_or_else(|| bad("project.open needs root, an absolute folder path"))?;
    let config = absolute(request, "config")?;
    let root = root.canonicalize().map_err(|e| Failure::new("not_found", format!("{}: {e}", root.display())))?;
    let known = {
        let projects = service.inner.projects.lock().unwrap_or_else(|e| e.into_inner());
        projects.iter().find(|o| o.project.root == root && o.options.config == config).map(|o| o.handle.clone())
    };
    if let Some(handle) = known {
        service.keep_current(&handle);
        if let Ok(reply) = service.with_open(&handle, |o| summary(o)) {
            return Ok(reply);
        }
    }
    let options = Options { config };
    let project = Project::open(&root, &options).map_err(|e| Failure::new("unreadable", e))?;
    let on_disk = on_disk(service, &project);
    let handle = format!("p{}", service.inner.next.fetch_add(1, Ordering::Relaxed));
    let open = Open { handle: handle.clone(), project: Arc::new(project), options, checks: BTreeMap::new(), measuring: Default::default(), generation: 0, on_disk };
    let reply = summary(&open);
    service.inner.projects.lock().unwrap_or_else(|e| e.into_inner()).push(open);
    service.measure_checks(&handle);
    Ok(reply)
}

pub(crate) fn close(service: &Service, request: &Request) -> Reply {
    request.allow(&["project"])?;
    let handle = request.text("project")?;
    let mut projects = service.inner.projects.lock().unwrap_or_else(|e| e.into_inner());
    let before = projects.len();
    projects.retain(|o| o.handle != handle);
    if projects.len() == before {
        return Err(not_found(format!("no open project {handle:?}")));
    }
    Ok(json!({}))
}

pub(crate) fn refresh(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "paths"])?;
    let handle = request.text("project")?;
    let root = service.project(handle)?.root.clone();
    let mut paths = Vec::new();
    for path in request.texts("paths")?.unwrap_or_default() {
        let relative = match Path::new(&path).strip_prefix(&root) {
            Ok(rest) => rest.to_string_lossy().into_owned(),
            Err(_) if Path::new(&path).is_absolute() => return Err(bad(format!("{path} is not inside the project at {}", root.display()))),
            Err(_) => path.clone(),
        };
        paths.push(relative);
    }
    let _reading = service.inner.reading.lock().unwrap_or_else(|e| e.into_inner());
    reread(service, handle, &paths)
}

/// Reads the project behind `handle` again, `paths` (from the root) being files known to have
/// changed; raises `project.changed` and measures the checks again when anything did.
pub(crate) fn reread(service: &Service, handle: &str, paths: &[String]) -> Reply {
    let (before, options) = service.with_open(handle, |o| (o.project.clone(), o.options.clone()))?;
    let after = Project::open(&before.root, &options).map_err(|e| Failure::new("unreadable", e))?;
    let found = changed(&before, &after, paths);
    let manifest = before.config != after.config;
    let disk = on_disk(service, &after);
    service.with_open(handle, |o| {
        o.project = Arc::new(after);
        // A file or part seen to change again stays one entry, as it is now.
        for entry in disk {
            o.on_disk.retain(|e| e["file"] != entry["file"] && (entry["name"].is_null() || e["name"] != entry["name"]));
            o.on_disk.push(entry);
        }
    })?;
    if !found.is_empty() {
        service.emit(&json!({ "event": "project.changed", "project": handle, "changed": found }));
    }
    if manifest || found.iter().any(|c| !matches!(c.kind, "guide" | "change" | "materials")) {
        service.measure_checks(handle);
    }
    Ok(json!({ "changed": found }))
}

pub(crate) fn sample(service: &Service, request: &Request) -> Reply {
    request.allow(&[])?;
    let root = crate::sample::unpack(service.cache_dir()).map_err(|e| Failure::new("internal", format!("the sample could not be unpacked: {e:#}")))?;
    Ok(json!({ "root": root }))
}

/// The pictures in a change's folder whose names end in `-before` or `-after`, sorted by name.
fn pictures(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
            ["webp", "png", "jpg", "jpeg"].contains(&ext.as_str()) && (stem.ends_with("-before") || stem.ends_with("-after"))
        })
        .collect();
    found.sort();
    found
}

fn change_json(project: &Project, change: &bomcad_project::Change, whole: bool) -> Value {
    let path = |p: &Option<String>| p.as_ref().map(|p| project.path(p));
    let mut out = json!({
        "id": change.id,
        "title": change.title,
        "date": change.date,
        "commit": change.commit,
        "parts": change.parts,
        "pairs": change.pairs.iter().map(|p| json!({ "label": p.label, "number": p.number, "caption": p.caption, "before": path(&p.before), "after": path(&p.after) })).collect::<Vec<_>>(),
        "pictures": pictures(&project.path(&change.dir)),
        "view": { "view": "change", "name": change.id },
    });
    if whole {
        out["body"] = json!(change.body);
        out["views"] = change.views.clone().unwrap_or(Value::Null);
        out["more"] = Value::Object(change.more.clone());
        out["dir"] = json!(project.path(&change.dir));
    }
    out
}

pub(crate) fn changes(service: &Service, request: &Request) -> Reply {
    request.allow(&["project"])?;
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let mut on_disk = service.with_open(handle, |o| o.on_disk.clone())?;
    for entry in &mut on_disk {
        let file = entry["file"].as_str().unwrap_or_default().to_owned();
        entry["previous"] = json!(crate::versions::has_previous(service, &project, &file));
    }
    Ok(json!({
        "changes": project.changes.iter().map(|c| change_json(&project, c, false)).collect::<Vec<_>>(),
        "on_disk": on_disk,
    }))
}

pub(crate) fn change(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "id"])?;
    let project = service.project(request.text("project")?)?;
    let id = request.text("id")?;
    let change = project.changes.iter().find(|c| c.id == id).ok_or_else(|| not_found(format!("no change named {id:?}")))?;
    Ok(change_json(&project, change, true))
}

/// The pages of a PDF, counted from its page objects; `None` when they are packed out of sight.
pub(crate) fn pages(path: &Path) -> Option<u32> {
    let bytes = std::fs::read(path).ok()?;
    let mut count = 0;
    let mut at = 0;
    while let Some(found) = find(&bytes[at..], b"/Type") {
        let mut i = at + found + 5;
        while bytes.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
            i += 1;
        }
        if bytes[i..].starts_with(b"/Page") && !bytes.get(i + 5).is_some_and(|b| b.is_ascii_alphanumeric()) {
            count += 1;
        }
        at = i;
    }
    (count > 0).then_some(count)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The shelf a guide is shown on: its folder from the root, two folders deep at most; the
/// project's name for a guide at the root.
fn section(project: &str, file: &str) -> String {
    let folders: Vec<&str> = file.split('/').collect();
    let folders = &folders[..folders.len() - 1];
    if folders.is_empty() { project.to_owned() } else { folders[..folders.len().min(2)].join("/") }
}

pub(crate) fn guides(service: &Service, request: &Request) -> Reply {
    request.allow(&["project"])?;
    let project = service.project(request.text("project")?)?;
    let guides: Vec<Value> = project
        .guides
        .iter()
        .map(|g| {
            json!({
                "name": g.file,
                "title": g.title,
                "summary": g.summary,
                "pages": pages(&project.path(&g.file)),
                "section": section(&project.name, &g.file),
                "parts": g.parts,
                "path": project.path(&g.file),
                "modified": g.stamp.map(|s: Stamp| s.modified),
                "more": g.more,
                "view": { "view": "guide", "name": g.file },
            })
        })
        .collect();
    Ok(json!({ "guides": guides }))
}
