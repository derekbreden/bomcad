//! `checks.list` and `check.run`: rules, fits, the catalog, prints and the solids a bom accounts for.
//!
//! Checks that read only names and times (the catalog, prints) are measured on every list. The
//! ones that load a model are measured in the background after a project opens and after its
//! files change, one at a time at low priority ([`Measurer`]); each result is kept by a digest of
//! everything it depends on, so a check whose inputs are unchanged is never measured again.
//! `check.run` measures in the caller's thread and waits. A check that has not been or could not
//! be measured is `measuring` or `unmeasured`, never `pass`.
use crate::{Reply, Request, Service, not_found, rules, views};
use bomcad_project::{Project, catalog, glob, rules::Rule};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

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

/// Why a check that loads a model has no result yet, while it waits its turn or is measured.
pub(crate) const MEASURING: &str = "Being measured in the background; this updates on its own.";
/// Why a check has no result when nothing is measuring it.
const NOT_YET: &str = "Not measured yet.";

/// A 3d view of `name` with `solids` lit: a check's `evidence_view` on a model.
fn model_view(name: &str, solids: Vec<String>) -> Value {
    let mut view = json!({ "view": "3d", "name": name });
    if !solids.is_empty() {
        view["highlight"] = json!(solids);
    }
    view
}

/// The solids a rule's result names; before a result, the solids the rule names other than by `*` or an index.
fn rule_solids(rule: &Rule, row: Option<&Value>) -> Vec<String> {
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

/// The catalog holds together: every bom part exists, no part contains itself, every file named
/// exists (a model whose `.mesh` beside it is there counts as there).
fn catalog_check(project: &Project) -> Option<Value> {
    let file = project.catalog_file.as_ref()?;
    let parts: Vec<_> = project.parts.iter().filter(|p| !p.other && p.folder.is_none()).cloned().collect();
    let read = catalog::Catalog { roots: None, parts };
    let mut evidence: Vec<String> = catalog::integrity(&read, file).into_iter().map(|p| p.message).collect();
    for part in &read.parts {
        let models = part.models.iter().filter(|m| !exists(project, &m.read)).map(|m| &m.file);
        let named = models.chain(part.documents.iter().map(|d| &d.file)).chain(part.prints.iter().map(|p| &p.file));
        for path in named {
            if !exists(project, path) {
                evidence.push(format!("part {} names {path}, which does not exist", part.id));
            }
        }
    }
    let state = if evidence.is_empty() { "pass" } else { "fail" };
    let measured = if evidence.is_empty() { "no problems".to_owned() } else { format!("{} problems", evidence.len()) };
    let mut out = check("catalog", "catalog", CATALOG_TITLE, state, Some(measured), "every bom part exists, no part contains itself, every file named exists");
    out["evidence"] = json!(evidence);
    Some(out)
}

const CATALOG_TITLE: &str = "The catalog holds together";

fn print_title(name: &str) -> String {
    format!("The print of {name} is of its model as it is now")
}

fn solids_title(name: &str) -> String {
    format!("The bom of {name} accounts for every solid of its model")
}

const PRINT_MEANT: &str = "the sliced file is of the model as it is now";

/// The box a print's toolpaths span, read from its file.
fn toolpath_extents(project: &Project, part: &bomcad_project::Part) -> Option<([f64; 3], [f64; 3])> {
    let print = part.prints.first()?;
    let file = bomcad_print::PrintFile::open(&project.path(&print.file)).ok()?;
    let bounds = file.read(print.plate).ok()?.summary.build_volume?;
    Some((bounds.min, bounds.max))
}

fn print_check(project: &Project, part_id: &str, id: &str, title: &str) -> Value {
    let Some(part) = project.part(part_id) else { return unmeasured(id, "print", title, PRINT_MEANT, "the part is gone") };
    let judged = crate::slices::judge(project, part, || toolpath_extents(project, part));
    let mut out = match judged.verdict {
        crate::slices::Verdict::Current => check(id, "print", title, "pass", Some(judged.said), PRINT_MEANT),
        crate::slices::Verdict::Stale => {
            let mut out = check(id, "print", title, "fail", Some(format!("{}; next: {}", judged.said, judged.next.clone().unwrap_or_default())), PRINT_MEANT);
            out["evidence"] = json!({ "said": judged.said, "next": judged.next });
            out
        }
        crate::slices::Verdict::Unknown => unmeasured(id, "print", title, PRINT_MEANT, &judged.said),
    };
    out["evidence_view"] = json!({ "view": "print", "name": part_id });
    out
}

/// The scene the rules measure, from the root: the rules file's `scene`, else the project's.
fn rules_scene(project: &Project) -> Option<String> {
    let rules = project.rules.as_ref()?;
    match &rules.scene {
        Some(named) => project.scene_path(named).or_else(|| bomcad_project::join(bomcad_project::walk::folder(&rules.file), named)),
        None => project.default_scene(),
    }
}

fn rule_meant(rule: &Rule) -> String {
    match rule.kind() {
        "gap" => [("at least", rule.min), ("at most", rule.max)].iter().filter_map(|(w, v)| v.map(|v| format!("{w} {v} mm"))).collect::<Vec<_>>().join(", "),
        "overlap" => format!("at most {} mm³ shared", rule.max.unwrap_or(0.0)),
        _ => format!("at most {} mm³ cut into, all along the move", rule.max.unwrap_or(0.0)),
    }
}

fn fit_meant(fit: &bomcad_project::Fit) -> String {
    let [lo, hi] = fit.meant();
    let meant = if hi.is_finite() { format!("{lo} to {hi} mm clearance ({})", fit.kind.name()) } else { format!("{lo} mm clearance or more ({})", fit.kind.name()) };
    match fit.travel {
        Some(t) => format!("{meant}, free for {t} mm"),
        None => meant,
    }
}

/// A check that loads a model to be measured.
#[derive(Clone)]
pub(crate) struct Heavy {
    pub id: String,
    /// The check as it is listed before it is measured.
    pub listed: Value,
    what: What,
}

#[derive(Clone)]
enum What {
    Rule(usize),
    Fit(String),
    Print(String),
    Solids(String),
}

/// Every check of a project that loads a model, in the order they are listed: rules, fits,
/// prints, then the solids each bom accounts for.
pub(crate) fn heavy(project: &Project) -> Vec<Heavy> {
    let mut out = Vec::new();
    if let Some(file) = project.rules.as_ref() {
        let scene = rules_scene(project);
        for (i, rule) in file.rules.iter().enumerate() {
            let id = format!("rule:{}", slug(&rule.name));
            let mut listed = unmeasured(&id, "rule", &rule.name, &rule_meant(rule), NOT_YET);
            if let Some(scene) = &scene {
                listed["evidence_view"] = model_view(scene, rule_solids(rule, None));
            }
            out.push(Heavy { id, listed, what: What::Rule(i) });
        }
    }
    for fit in &project.fits {
        let id = format!("fit:{}", fit.id);
        let mut listed = unmeasured(&id, "fit", fit.name.as_deref().unwrap_or(&fit.id), &fit_meant(fit), NOT_YET);
        listed["view"] = json!({ "view": "fit", "name": fit.id });
        listed["evidence_view"] = listed["view"].clone();
        out.push(Heavy { id, listed, what: What::Fit(fit.id.clone()) });
    }
    for part in project.parts.iter().filter(|p| !p.prints.is_empty() && !p.models.is_empty()) {
        let id = format!("print:{}", part.id);
        let mut listed = unmeasured(&id, "print", &print_title(&part.name), PRINT_MEANT, NOT_YET);
        listed["evidence_view"] = json!({ "view": "print", "name": part.id });
        out.push(Heavy { id, listed, what: What::Print(part.id.clone()) });
    }
    for part in &project.parts {
        if part.models.is_empty() || !part.bom.iter().any(|i| !i.solids.is_empty()) {
            continue;
        }
        let id = format!("solids:{}", part.id);
        let mut listed = unmeasured(&id, "solids", &solids_title(&part.name), "every solid is named by a bom entry's solids", NOT_YET);
        listed["evidence_view"] = model_view(&part.id, Vec::new());
        out.push(Heavy { id, listed, what: What::Solids(part.id.clone()) });
    }
    out
}

/// Where an open project's checks stand, from what the engine already knows, measuring nothing
/// that loads a model: how many pass, fail, are unmeasured, are being measured and have not been
/// measured, and the ids of those that fail.
pub(crate) fn standing(open: &crate::Open) -> Value {
    let mut states: Vec<(String, String)> = catalog_check(&open.project).into_iter().map(|c| (c["id"].as_str().unwrap_or_default().to_owned(), c["state"].as_str().unwrap_or_default().to_owned())).collect();
    for h in heavy(&open.project) {
        let state = if open.measuring.contains(&h.id) {
            "measuring".to_owned()
        } else {
            open.checks.get(&h.id).and_then(|c| c["state"].as_str()).unwrap_or("not_measured").to_owned()
        };
        states.push((h.id, state));
    }
    let count = |s: &str| states.iter().filter(|(_, state)| state == s).count();
    let failing: Vec<&str> = states.iter().filter(|(_, s)| s == "fail").map(|(id, _)| id.as_str()).collect();
    json!({
        "checks": states.len(),
        "pass": count("pass"),
        "fail": count("fail"),
        "unmeasured": count("unmeasured"),
        "measuring": count("measuring"),
        "not_measured": count("not_measured"),
        "failing": failing,
    })
}

/// The statement of a check, as its list gives it as its title; `None` for no such check.
pub(crate) fn title_of(project: &Project, id: &str) -> Option<String> {
    if id == "catalog" {
        return project.catalog_file.as_ref().map(|_| CATALOG_TITLE.to_owned());
    }
    heavy(project).into_iter().find(|h| h.id == id).and_then(|h| h.listed["title"].as_str().map(str::to_owned))
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// What checks measure and how their results read, counted: raised whenever either changes, so a
/// result kept from before is measured again.
const REVISION: u32 = 2;

/// Everything a check's result depends on, as one digest: the definition of the check, the
/// digest of every file it reads, and [`REVISION`]. An error says why it cannot be measured.
fn key(service: &Service, project: &Project, heavy: &Heavy) -> Result<String, String> {
    let digest = |file: &str| service.inner.digests.of(&project.path(file)).map_err(|e| format!("{e:#}"));
    let reading = |model: &bomcad_project::Model| format!("{:?}|{:?}", model.units, model.up);
    let text = match &heavy.what {
        What::Rule(i) => {
            let rules = project.rules.as_ref().ok_or("The rules file is gone.")?;
            let scene = rules_scene(project).ok_or("There is no scene to measure: name scene in the rules file or in bomcad.toml.")?;
            let model = project.model_file(&scene);
            format!("rule|{}|{}|{}|{}", serde_json::to_string(&rules.rules[*i]).unwrap_or_default(), model.read, digest(&model.read)?, reading(&model))
        }
        What::Fit(id) => {
            let spec = views::stage(project, &json!({ "view": "fit", "name": id })).map_err(|e| e.message)?;
            let (Some(scene), Some(sides)) = (spec.scene, spec.fit) else { return Err(format!("fit {id} has no model to measure in")) };
            let file = scene.path.strip_prefix(&project.root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            format!("fit|{id}|{file}|{}|{:?}|{:?}|{sides:?}", digest(&file)?, scene.units, scene.up)
        }
        What::Print(id) => {
            let part = project.part(id).ok_or("The part is gone.")?;
            let (print, model) = part.prints.first().zip(part.models.first()).ok_or("The part has no print or no model.")?;
            let time = |file: &str| bomcad_project::Stamp::of(&project.path(file)).map(|s| s.modified);
            let held = |file: &str| if project.path(file).is_file() { digest(file) } else { Ok("missing".to_owned()) };
            format!(
                "print|{id}|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}",
                print.file,
                held(&print.file)?,
                model.read,
                held(&model.read)?,
                reading(model),
                model.solids,
                time(&print.file),
                (time(&model.read), time(&model.file))
            )
        }
        What::Solids(id) => {
            let part = project.part(id).ok_or("The part is gone.")?;
            let model = part.models.first().ok_or("The part has no model.")?;
            let bom: Vec<&Vec<String>> = part.bom.iter().map(|i| &i.solids).collect();
            let groups: Vec<&Vec<String>> = model.groups.iter().map(|g| &g.solids).collect();
            format!("solids|{id}|{}|{}|{}|{:?}|{bom:?}|{groups:?}|{}", model.read, digest(&model.read)?, reading(model), model.solids, part.name)
        }
    };
    Ok(format!("{:x}", Sha256::digest(format!("{REVISION}|{text}").as_bytes())))
}

/// Measures one check now.
fn measure(service: &Service, project: &Project, heavy: &Heavy) -> Value {
    let listed = &heavy.listed;
    let (id, title, meant) = (heavy.id.as_str(), listed["title"].as_str().unwrap_or_default(), listed["meant"].as_str().unwrap_or_default());
    let mut out = match &heavy.what {
        What::Rule(i) => {
            let Some(rule) = project.rules.as_ref().and_then(|r| r.rules.get(*i)) else { return unmeasured(id, "rule", title, meant, "the rule is gone") };
            let Some(scene) = rules_scene(project) else {
                return unmeasured(id, "rule", title, meant, "There is no scene to measure: name scene in the rules file or in bomcad.toml.");
            };
            let model = project.model_file(&scene);
            let options = bomcad_io::LoadOptions { units: model.units, up: model.up };
            match service.inner.scenes.load(&project.path(&model.read), &options, None) {
                Err(e) => unmeasured(id, "rule", title, meant, &format!("{e:#}")),
                Ok((prepared, _, _)) => {
                    let result = rules::evaluate(&prepared, std::slice::from_ref(rule));
                    let row = result["rules"][0].clone();
                    let detail = rules::detail(&row);
                    let mut out = match row["status"].as_str() {
                        Some("pass") => check(id, "rule", title, "pass", Some(detail), meant),
                        Some("fail") => check(id, "rule", title, "fail", Some(detail), meant),
                        _ => unmeasured(id, "rule", title, meant, &detail),
                    };
                    out["evidence_view"] = model_view(&scene, rule_solids(rule, Some(&row)));
                    out["evidence"] = row;
                    out
                }
            }
        }
        What::Fit(fit) => {
            let mut out = match crate::measures::measure(service, project, fit) {
                Err(e) => unmeasured(id, "fit", title, meant, &e.message),
                Ok(m) => {
                    let r = &m.report;
                    let state = match r.state.name() {
                        "fits" => "pass",
                        "unmeasured" => "unmeasured",
                        _ => "fail",
                    };
                    let mut out = check(id, "fit", title, state, Some(r.summary_of(&m.a, &m.b)), meant);
                    out["verdict"] = json!(r.state.name());
                    out["evidence"] = json!({
                        "least_mm": r.least.as_ref().map(|l| l.mm),
                        "interference_mm3": r.interference_mm3,
                        "travel_free_mm": r.travel.as_ref().map(|t| t.free_mm),
                        "pull": r.pull.direction,
                    });
                    if state == "unmeasured" {
                        out["reason"] = json!(r.reasons_of(&m.a, &m.b).join(" "));
                    }
                    out
                }
            };
            out["view"] = json!({ "view": "fit", "name": fit });
            out["evidence_view"] = out["view"].clone();
            out
        }
        What::Print(part_id) => {
            if let Some(model) = project.part(part_id).and_then(|p| p.models.first()) {
                service.inner.history.remember(&project.root, &project.path(&model.read), bomcad_io::LoadOptions { units: model.units, up: model.up });
            }
            print_check(project, part_id, id, title)
        }
        What::Solids(part_id) => {
            let Some((part, model)) = project.part(part_id).and_then(|p| Some((p, p.models.first()?))) else {
                return unmeasured(id, "solids", title, meant, "the part or its model is gone");
            };
            let options = bomcad_io::LoadOptions { units: model.units, up: model.up };
            let names = service
                .inner
                .scenes
                .load(&project.path(&model.read), &options, None)
                .map_err(|e| format!("{e:#}"))
                .map(|(p, _, _)| p.scene().solids.iter().map(|s| s.name.clone()).filter(|n| model.solids.is_empty() || model.solids.iter().any(|g| glob(g, n))).collect::<Vec<_>>());
            let mut out = match names {
                Err(e) => unmeasured(id, "solids", title, meant, &e),
                Ok(names) => {
                    let globs: Vec<&String> = part.bom.iter().flat_map(|i| &i.solids).chain(model.groups.iter().flat_map(|g| &g.solids)).collect();
                    let left: Vec<&String> = names.iter().filter(|n| !globs.iter().any(|g| glob(g, n))).collect();
                    let state = if left.is_empty() { "pass" } else { "fail" };
                    let mut out = check(id, "solids", title, state, Some(format!("{} of {} solids not in the bom", left.len(), names.len())), meant);
                    out["evidence"] = json!(left.iter().take(50).collect::<Vec<_>>());
                    out
                }
            };
            let lit = out["evidence"].as_array().map(|left| left.iter().filter_map(|n| n.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            out["evidence_view"] = model_view(part_id, lit);
            out
        }
    };
    out["at"] = json!(now());
    out
}

/// Results kept by the digest of what they depend on: in memory, and in the cache's `checks`
/// folder across runs.
pub(crate) struct Results {
    dir: PathBuf,
    held: Mutex<BTreeMap<String, Value>>,
}

impl Results {
    pub fn new(cache_dir: &std::path::Path) -> Results {
        Results { dir: cache_dir.join("checks"), held: Mutex::new(BTreeMap::new()) }
    }

    fn get(&self, key: &str) -> Option<Value> {
        if let Some(found) = self.held.lock().ok()?.get(key) {
            return Some(found.clone());
        }
        let kept: Value = serde_json::from_slice(&std::fs::read(self.dir.join(format!("{}.json", &key[..32]))).ok()?).ok()?;
        (kept["key"] == key).then(|| kept["result"].clone())
    }

    fn put(&self, key: &str, result: &Value) {
        if let Ok(mut held) = self.held.lock() {
            held.insert(key.to_owned(), result.clone());
        }
        let _ = std::fs::create_dir_all(&self.dir);
        let _ = std::fs::write(self.dir.join(format!("{}.json", &key[..32])), json!({ "key": key, "result": result }).to_string());
    }
}

/// A check's result for the files as they are: the one kept for the same inputs, else measured now.
fn result(service: &Service, project: &Project, heavy: &Heavy) -> Value {
    match key(service, project, heavy) {
        Err(reason) => {
            let l = &heavy.listed;
            let mut out = unmeasured(&heavy.id, l["kind"].as_str().unwrap_or_default(), l["title"].as_str().unwrap_or_default(), l["meant"].as_str().unwrap_or_default(), &reason);
            for k in ["view", "evidence_view"] {
                if let Some(v) = l.get(k) {
                    out[k] = v.clone();
                }
            }
            out
        }
        Ok(key) => match service.inner.results.get(&key) {
            Some(kept) => kept,
            None => {
                let measured = measure(service, project, heavy);
                if measured["state"] != "unmeasured" {
                    service.inner.results.put(&key, &measured);
                }
                measured
            }
        },
    }
}

/// The background measurer: one thread at low priority, measuring one check at a time for the
/// projects queued, in the order they were queued.
pub(crate) struct Measurer {
    queue: Mutex<VecDeque<String>>,
    wake: Condvar,
    running: Mutex<bool>,
}

impl Measurer {
    pub fn new() -> Arc<Measurer> {
        Arc::new(Measurer { queue: Mutex::new(VecDeque::new()), wake: Condvar::new(), running: Mutex::new(false) })
    }
}

impl Service {
    /// Marks every check of an open project that loads a model as to be measured, and queues the
    /// project for the background measurer. A measurement under way for an older reading of the
    /// project is let go.
    pub(crate) fn measure_checks(&self, handle: &str) {
        let Ok(ids) = self.with_open(handle, |o| {
            o.generation += 1;
            let ids: Vec<String> = heavy(&o.project).into_iter().map(|h| h.id).collect();
            o.measuring = ids.iter().cloned().collect();
            ids
        }) else {
            return;
        };
        if ids.is_empty() {
            return;
        }
        self.emit(&json!({ "event": "checks.changed", "project": handle, "ids": ids, "measuring": ids.len() }));
        let measurer = self.inner.measurer.clone();
        {
            let mut queue = measurer.queue.lock().unwrap_or_else(|e| e.into_inner());
            if !queue.iter().any(|h| h == handle) {
                queue.push_back(handle.to_owned());
            }
        }
        let mut running = measurer.running.lock().unwrap_or_else(|e| e.into_inner());
        if !*running {
            let weak = Arc::downgrade(&self.inner);
            let started = std::thread::Builder::new().name("bomcad-checks".into()).spawn(move || {
                crate::lower_priority();
                measure_in_background(weak);
            });
            *running = started.is_ok();
        }
        measurer.wake.notify_one();
    }
}

/// The measurer's loop: waits for a queued project, measures its checks one by one while the
/// project stays as it was read, and stops when the engine is let go.
fn measure_in_background(engine: Weak<crate::Inner>) {
    loop {
        let Some(inner) = engine.upgrade() else { return };
        let measurer = inner.measurer.clone();
        drop(inner);
        let handle = {
            let mut queue = measurer.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(handle) = queue.pop_front() {
                    break Some(handle);
                }
                let (next, _) = measurer.wake.wait_timeout(queue, Duration::from_millis(500)).unwrap_or_else(|e| e.into_inner());
                queue = next;
                if engine.strong_count() == 0 {
                    break None;
                }
            }
        };
        let Some(handle) = handle else { return };
        let Some(inner) = engine.upgrade() else { return };
        let service = Service { inner };
        let Ok((project, generation)) = service.with_open(&handle, |o| (o.project.clone(), o.generation)) else { continue };
        for heavy in heavy(&project) {
            let wanted = service.with_open(&handle, |o| o.generation == generation && o.measuring.contains(&heavy.id));
            match wanted {
                Ok(true) => (),
                Ok(false) if service.with_open(&handle, |o| o.generation == generation).unwrap_or(false) => continue,
                _ => break,
            }
            let found = result(&service, &project, &heavy);
            let left = service.with_open(&handle, |o| {
                if o.generation != generation || !o.measuring.remove(&heavy.id) {
                    return None;
                }
                o.checks.insert(heavy.id.clone(), found);
                Some(o.measuring.len())
            });
            if let Ok(Some(left)) = left {
                service.emit(&json!({ "event": "checks.changed", "project": handle, "ids": [heavy.id], "measuring": left }));
            }
        }
    }
}

pub(crate) fn list(service: &Service, request: &Request, run: bool) -> Reply {
    request.allow(if run { &["project", "id"] } else { &["project"] })?;
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let only = request.text_or("id")?;
    let wanted = |id: &str| only.is_none_or(|o| o == id);
    let heavies = heavy(&project);
    let cheap: Vec<Value> = catalog_check(&project).into_iter().collect();
    if let Some(id) = only {
        if !heavies.iter().any(|h| h.id == id) && !cheap.iter().any(|c| c["id"] == id) {
            return Err(not_found(format!("no check named {id:?}")));
        }
    }
    if run {
        let chosen: Vec<&Heavy> = heavies.iter().filter(|h| wanted(&h.id)).collect();
        service.with_open(handle, |o| o.measuring.retain(|id| !chosen.iter().any(|h| h.id == *id)))?;
        for heavy in chosen {
            let found = result(service, &project, heavy);
            service.with_open(handle, |o| o.checks.insert(heavy.id.clone(), found))?;
        }
    }
    let (known, measuring) = service.with_open(handle, |o| {
        for now in cheap.iter().filter(|c| c["state"] != "unmeasured") {
            o.checks.insert(now["id"].as_str().unwrap_or_default().to_owned(), now.clone());
        }
        (o.checks.clone(), o.measuring.clone())
    })?;
    let shown = |h: &Heavy| -> Value {
        if measuring.contains(&h.id) {
            let mut out = h.listed.clone();
            out["state"] = json!("measuring");
            out["reason"] = json!(MEASURING);
            return out;
        }
        known.get(&h.id).cloned().unwrap_or_else(|| h.listed.clone())
    };
    let of = |kind: &'static str| heavies.iter().filter(move |h| h.listed["kind"] == kind);
    let mut all: Vec<Value> = cheap.iter().filter(|c| c["kind"] == "catalog").cloned().collect();
    all.extend(of("rule").map(shown));
    all.extend(of("fit").map(shown));
    all.extend(of("print").map(shown));
    all.extend(of("solids").map(shown));
    let all: Vec<Value> = all.into_iter().filter(|c| !run || wanted(c["id"].as_str().unwrap_or_default())).collect();
    let counts: BTreeMap<&str, usize> = all.iter().fold(BTreeMap::new(), |mut m, c| {
        *m.entry(c["state"].as_str().unwrap_or("unmeasured")).or_default() += 1;
        m
    });
    Ok(json!({ "checks": all, "counts": counts }))
}

/// The state shown for one check, as `checks.list` gives it, without measuring anything.
pub(crate) fn state_of(service: &Service, handle: &str, id: &str) -> Option<Value> {
    service.with_open(handle, |o| if o.measuring.contains(id) { Some(json!("measuring")) } else { o.checks.get(id).map(|c| c["state"].clone()) }).ok().flatten()
}

/// The last result kept for one check, as `checks.list` gives it, without measuring anything.
pub(crate) fn last_of(service: &Service, handle: &str, id: &str) -> Option<Value> {
    service.with_open(handle, |o| o.checks.get(id).cloned()).ok().flatten()
}
