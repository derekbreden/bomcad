//! `checks.list` and `check.run`: rules, fits, the catalog, prints and the solids a bom accounts for.
//!
//! Checks that read only names and times are measured on every list; the ones that load a model
//! are measured by `check.run` and remembered until the project changes. A check that has not
//! been or could not be measured is `unmeasured`, never `pass`.
use crate::{Reply, Request, Service, not_found, rules};
use bomcad_project::{Project, catalog, glob};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

/// A rule's name as a check id: lower-case letters and digits joined by `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

fn check(id: &str, kind: &str, title: &str, state: &str, measured: Option<String>, meant: &str) -> Value {
    json!({
        "id": id,
        "kind": kind,
        "title": title,
        "state": state,
        "measured": measured,
        "meant": meant,
        "view": { "view": "check", "name": id },
    })
}

fn unmeasured(id: &str, kind: &str, title: &str, meant: &str, reason: &str) -> Value {
    let mut out = check(id, kind, title, "unmeasured", None, meant);
    out["reason"] = json!(reason);
    out
}

const NOT_RUN: &str = "not measured yet: run check.run";

/// A 3d view of `name` with `solids` lit: a check's `evidence_view` on a model.
fn model_view(name: &str, solids: Vec<String>) -> Value {
    let mut view = json!({ "view": "3d", "name": name });
    if !solids.is_empty() {
        view["highlight"] = json!(solids);
    }
    view
}

/// The solids a rule's result names; before a result, the solids the rule names other than by `*` or an index.
fn rule_solids(rule: &bomcad_project::rules::Rule, row: Option<&Value>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    if let Some(row) = row {
        for name in [&row["worst"]["a"]["name"], &row["worst"]["b"]["name"], &row["moved"]["name"]] {
            if let Some(name) = name.as_str().filter(|n| !found.iter().any(|f| f == n)) {
                found.push(name.to_owned());
            }
        }
    }
    if found.is_empty() {
        let named = rule.gap.iter().flatten().chain(rule.overlap.iter().flatten()).chain(rule.moved.iter());
        for name in named.filter(|s| !s.is_empty() && *s != "*" && !s.starts_with('#')) {
            if !found.contains(name) {
                found.push(name.clone());
            }
        }
    }
    found
}

fn exists(project: &Project, file: &str) -> bool {
    project.index.models.contains_key(file) || project.index.sliced.contains_key(file) || project.index.pdfs.contains_key(file) || project.path(file).exists()
}

/// The catalog holds together: every bom part exists, no part contains itself, every file named exists.
fn catalog_check(project: &Project) -> Option<Value> {
    let file = project.catalog_file.as_ref()?;
    let parts: Vec<_> = project.parts.iter().filter(|p| !p.other && p.folder.is_none()).cloned().collect();
    let read = catalog::Catalog { roots: None, parts };
    let mut evidence: Vec<String> = catalog::integrity(&read, file).into_iter().map(|p| p.message).collect();
    for part in &read.parts {
        let named = part.models.iter().map(|m| &m.file).chain(part.documents.iter().map(|d| &d.file)).chain(part.prints.iter().map(|p| &p.file));
        for path in named {
            if !exists(project, path) {
                evidence.push(format!("part {} names {path}, which does not exist", part.id));
            }
        }
    }
    let state = if evidence.is_empty() { "pass" } else { "fail" };
    let measured = if evidence.is_empty() { "no problems".to_owned() } else { format!("{} problems", evidence.len()) };
    let mut out = check("catalog", "catalog", "The catalog holds together", state, Some(measured), "every bom part exists, no part contains itself, every file named exists");
    out["evidence"] = json!(evidence);
    Some(out)
}

fn print_checks(project: &Project) -> Vec<Value> {
    let mut out = Vec::new();
    for part in &project.parts {
        let (Some(print), Some(model)) = (part.prints.first(), part.models.first()) else { continue };
        let id = format!("print:{}", part.id);
        let title = format!("The print of {} is of its model as it is now", part.name);
        let meant = "the sliced file is newer than the model";
        let sliced = bomcad_project::Stamp::of(&project.path(&print.file));
        let drawn = [&model.file, &model.read].iter().filter_map(|f| bomcad_project::Stamp::of(&project.path(f))).map(|s| s.modified).fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b))));
        let mut one = match (sliced, drawn) {
            (None, _) => check(&id, "print", &title, "fail", Some(format!("{} does not exist", print.file)), meant),
            (Some(_), None) => unmeasured(&id, "print", &title, meant, &format!("{} does not exist", model.file)),
            (Some(s), Some(m)) if s.modified >= m => check(&id, "print", &title, "pass", Some("sliced after the model last changed".into()), meant),
            (Some(s), Some(m)) => check(&id, "print", &title, "fail", Some(format!("sliced {:.0} minutes before the model last changed", (m - s.modified) / 60.0)), meant),
        };
        one["evidence_view"] = json!({ "view": "print", "name": part.id });
        out.push(one);
    }
    out
}

/// The scene the rules measure: the rules file's `scene`, else the project's.
fn rules_scene(project: &Project) -> Option<PathBuf> {
    let rules = project.rules.as_ref()?;
    match &rules.scene {
        Some(named) => {
            if let Some(path) = project.scene_path(named) {
                return Some(project.path(&path));
            }
            let base = bomcad_project::walk::folder(&rules.file);
            bomcad_project::join(base, named).map(|p| project.path(&p))
        }
        None => project.default_scene().map(|p| project.path(&p)),
    }
}

fn rule_checks(service: &Service, project: &Project, run: Option<&dyn Fn(&str) -> bool>) -> (Vec<Value>, Vec<Value>) {
    let Some(file) = project.rules.as_ref() else { return (Vec::new(), Vec::new()) };
    let ids: Vec<String> = file.rules.iter().map(|r| format!("rule:{}", slug(&r.name))).collect();
    let meant = |rule: &bomcad_project::rules::Rule| match rule.kind() {
        "gap" => [("at least", rule.min), ("at most", rule.max)].iter().filter_map(|(w, v)| v.map(|v| format!("{w} {v} mm"))).collect::<Vec<_>>().join(", "),
        "overlap" => format!("at most {} mm³ shared", rule.max.unwrap_or(0.0)),
        _ => format!("at most {} mm³ cut into, all along the move", rule.max.unwrap_or(0.0)),
    };
    let scene_name = rules_scene(project).and_then(|s| s.strip_prefix(&project.root).ok().map(|p| p.to_string_lossy().into_owned()));
    let shown = |mut out: Value, rule: &bomcad_project::rules::Rule, row: Option<&Value>| {
        if let Some(name) = &scene_name {
            out["evidence_view"] = model_view(name, rule_solids(rule, row));
        }
        out
    };
    let listed: Vec<Value> = file.rules.iter().zip(&ids).map(|(r, id)| shown(unmeasured(id, "rule", &r.name, &meant(r), NOT_RUN), r, None)).collect();
    let Some(run) = run else { return (listed, Vec::new()) };
    let chosen: Vec<(usize, &bomcad_project::rules::Rule)> = file.rules.iter().enumerate().filter(|(i, _)| run(&ids[*i])).collect();
    if chosen.is_empty() {
        return (listed, Vec::new());
    }
    let Some(scene) = rules_scene(project) else {
        let reason = "no scene to measure: write scene in the rules file or in bomcad.toml";
        return (listed, chosen.iter().map(|(i, r)| unmeasured(&ids[*i], "rule", &r.name, &meant(r), reason)).collect());
    };
    let model = project.model_file(&scene.strip_prefix(&project.root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    let options = bomcad_io::LoadOptions { units: model.units, up: model.up };
    let rules: Vec<bomcad_project::rules::Rule> = chosen.iter().map(|(_, r)| (*r).clone()).collect();
    let measured = service.inner.scenes.lock().map_err(|_| "the scene store stopped after a failure".to_owned()).and_then(|mut s| {
        let (prepared, _, _) = s.store.load(&scene, &options, None).map_err(|e| format!("{e:#}"))?;
        Ok(rules::evaluate(&prepared, &rules))
    });
    let results = match measured {
        Err(e) => chosen.iter().map(|(i, r)| shown(unmeasured(&ids[*i], "rule", &r.name, &meant(r), &e), r, None)).collect(),
        Ok(result) => chosen
            .iter()
            .zip(result["rules"].as_array().cloned().unwrap_or_default())
            .map(|((i, r), row)| {
                let detail = rules::detail(&row);
                let mut out = match row["status"].as_str() {
                    Some("pass") => check(&ids[*i], "rule", &r.name, "pass", Some(detail), &meant(r)),
                    Some("fail") => check(&ids[*i], "rule", &r.name, "fail", Some(detail), &meant(r)),
                    _ => unmeasured(&ids[*i], "rule", &r.name, &meant(r), &detail),
                };
                out = shown(out, r, Some(&row));
                out["evidence"] = row;
                out
            })
            .collect(),
    };
    (listed, results)
}

fn fit_checks(service: &Service, project: &Project, run: Option<&dyn Fn(&str) -> bool>) -> (Vec<Value>, Vec<Value>) {
    let mut listed = Vec::new();
    let mut results = Vec::new();
    for f in &project.fits {
        let [lo, hi] = f.meant();
        let meant = if hi.is_finite() { format!("{lo} to {hi} mm clearance ({})", f.kind.name()) } else { format!("{lo} mm clearance or more ({})", f.kind.name()) };
        let meant = match f.travel {
            Some(t) => format!("{meant}, free for {t} mm"),
            None => meant,
        };
        let id = format!("fit:{}", f.id);
        let title = f.name.as_deref().unwrap_or(&f.id);
        let mut out = unmeasured(&id, "fit", title, &meant, NOT_RUN);
        out["view"] = json!({ "view": "fit", "name": f.id });
        out["evidence_view"] = out["view"].clone();
        listed.push(out.clone());
        if !run.is_some_and(|run| run(&id)) {
            continue;
        }
        out = match crate::measures::measure(service, project, &f.id) {
            Err(e) => unmeasured(&id, "fit", title, &meant, &e.message),
            Ok(m) => {
                let r = &m.report;
                let state = match r.state.name() {
                    "fits" => "pass",
                    "unmeasured" => "unmeasured",
                    _ => "fail",
                };
                let mut out = check(&id, "fit", title, state, Some(r.summary()), &meant);
                out["verdict"] = json!(r.state.name());
                if state == "unmeasured" {
                    out["reason"] = json!(r.reasons.join(" "));
                }
                out
            }
        };
        out["view"] = json!({ "view": "fit", "name": f.id });
        out["evidence_view"] = out["view"].clone();
        results.push(out);
    }
    (listed, results)
}

/// Solids an assembly's model holds that its bom does not account for.
fn solids_checks(service: &Service, project: &Project, run: Option<&dyn Fn(&str) -> bool>) -> (Vec<Value>, Vec<Value>) {
    let mut listed = Vec::new();
    let mut results = Vec::new();
    for part in &project.parts {
        let Some(model) = part.models.first() else { continue };
        if !part.bom.iter().any(|i| !i.solids.is_empty()) {
            continue;
        }
        let id = format!("solids:{}", part.id);
        let title = format!("The bom of {} accounts for every solid of its model", part.name);
        let meant = "every solid is named by a bom entry's solids";
        let mut out = unmeasured(&id, "solids", &title, meant, NOT_RUN);
        out["evidence_view"] = model_view(&part.id, Vec::new());
        listed.push(out);
        if !run.is_some_and(|run| run(&id)) {
            continue;
        }
        let options = bomcad_io::LoadOptions { units: model.units, up: model.up };
        let names = service
            .inner
            .scenes
            .lock()
            .map_err(|_| "the scene store stopped after a failure".to_owned())
            .and_then(|mut s| s.store.load(&project.path(&model.read), &options, None).map_err(|e| format!("{e:#}")))
            .map(|(p, _, _)| p.scene().solids.iter().map(|s| s.name.clone()).filter(|n| model.solids.is_empty() || model.solids.iter().any(|g| glob(g, n))).collect::<Vec<_>>());
        let mut out = match names {
            Err(e) => unmeasured(&id, "solids", &title, meant, &e),
            Ok(names) => {
                let globs: Vec<&String> = part.bom.iter().flat_map(|i| &i.solids).chain(model.groups.iter().flat_map(|g| &g.solids)).collect();
                let left: Vec<&String> = names.iter().filter(|n| !globs.iter().any(|g| glob(g, n))).collect();
                let state = if left.is_empty() { "pass" } else { "fail" };
                let mut out = check(&id, "solids", &title, state, Some(format!("{} of {} solids not in the bom", left.len(), names.len())), meant);
                out["evidence"] = json!(left.iter().take(50).collect::<Vec<_>>());
                out
            }
        };
        let lit = out["evidence"].as_array().map(|left| left.iter().filter_map(|n| n.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        out["evidence_view"] = model_view(&part.id, lit);
        results.push(out);
    }
    (listed, results)
}

pub(crate) fn list(service: &Service, request: &Request, run: bool) -> Reply {
    request.allow(if run { &["project", "id"] } else { &["project"] })?;
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let only = request.text_or("id")?;
    let wanted = |id: &str| only.is_none_or(|o| o == id);
    let runner: Option<&dyn Fn(&str) -> bool> = if run { Some(&wanted) } else { None };
    let (rules_listed, rules_run) = rule_checks(service, &project, runner);
    let (solids_listed, solids_run) = solids_checks(service, &project, runner);
    let (fits_listed, fits_run) = fit_checks(service, &project, runner);
    let mut all: Vec<Value> = catalog_check(&project).into_iter().collect();
    all.extend(rules_listed);
    all.extend(fits_listed);
    all.extend(print_checks(&project));
    all.extend(solids_listed);
    if let Some(id) = only {
        if !all.iter().any(|c| c["id"] == id) {
            return Err(not_found(format!("no check named {id:?}")));
        }
    }
    let remembered = service.with_open(handle, |o| {
        for fresh in rules_run.iter().chain(&solids_run).chain(&fits_run) {
            o.checks.insert(fresh["id"].as_str().unwrap_or_default().to_owned(), fresh.clone());
        }
        for now in all.iter().filter(|c| c["state"] != "unmeasured") {
            o.checks.insert(now["id"].as_str().unwrap_or_default().to_owned(), now.clone());
        }
        o.checks.clone()
    })?;
    let merged: Vec<Value> = all
        .into_iter()
        .map(|c| remembered.get(c["id"].as_str().unwrap_or_default()).cloned().unwrap_or(c))
        .filter(|c| !run || wanted(c["id"].as_str().unwrap_or_default()))
        .collect();
    let counts: BTreeMap<&str, usize> = merged.iter().fold(BTreeMap::new(), |mut m, c| {
        *m.entry(c["state"].as_str().unwrap_or("unmeasured")).or_default() += 1;
        m
    });
    Ok(json!({ "checks": merged, "counts": counts }))
}
