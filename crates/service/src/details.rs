//! `view.details`: the details pane's sections for any view. A part's are `part.details`'; a
//! fit's are its two sides, kind, range meant, what was measured, pull and travel; a check's are
//! its statement, what was measured against what was meant, and when; a print's are the slice's
//! summary, then its part's.
use crate::parts::{links, row, sections, sections_json, shown_as, timed};
use crate::{Failure, Reply, Request, Service, bad, checks, measures, views};
use bomcad_project::{Found, Kind, Part, Project};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Sections = Vec<(String, Vec<Value>)>;

/// A length in mm as a person reads it: up to three decimals, no trailing zeros.
fn mm(v: f64) -> String {
    format!("{} mm", bomcad_link::fixed(v, 3))
}

/// Seconds as a person reads a print's time, as the Print view writes it: `35 h 6 min`, `2 h`,
/// `13 min`, `45 s`.
pub(crate) fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s < 60 {
        return format!("{s} s");
    }
    match ((s + 30) / 60 / 60, (s + 30) / 60 % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// `text` with a capital first letter, as a value a person reads starts.
fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// A direction as a person reads it: `+X` along an axis, else its components.
fn direction(p: [f64; 3]) -> String {
    let length = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
    if length > 0.0 {
        for (k, axis) in ["X", "Y", "Z"].iter().enumerate() {
            if (p[k].abs() / length - 1.0).abs() < 1e-6 {
                return format!("{}{axis}", if p[k] > 0.0 { "+" } else { "−" });
            }
        }
    }
    p.iter().map(|v| bomcad_link::fixed(*v, 4)).collect::<Vec<_>>().join(", ")
}

/// Seconds since 1970 as a date and time in UTC: `2026-12-11 14:03 UTC`.
pub(crate) fn when(seconds: f64) -> String {
    let (year, month, day, rest) = civil(seconds);
    format!("{year}-{month:02}-{day:02} {:02}:{:02} UTC", rest / 3600, rest % 3600 / 60)
}

/// Seconds since 1970 as an ISO 8601 time in UTC: `2026-12-11T14:03:05Z`.
pub(crate) fn iso(seconds: f64) -> String {
    let (year, month, day, rest) = civil(seconds);
    format!("{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// The UTC date of seconds since 1970, and the seconds into that day.
fn civil(seconds: f64) -> (i64, i64, i64, i64) {
    let secs = seconds.max(0.0) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, rest)
}

/// A check's state in a person's words.
fn state_words(state: &str) -> &'static str {
    match state {
        "pass" => "Passes",
        "fail" => "Fails",
        "measuring" => "Being measured",
        _ => "Not measured",
    }
}

/// A fit side as a row: links to the parts it names, else its solid globs.
fn side_row(project: &Project, label: &str, side: &[String]) -> Value {
    let part = match side {
        [one] => views::side_id(project, one).and_then(|id| project.part(&id)),
        _ => None,
    };
    match part {
        Some(part) => links(label, vec![(part.name.clone(), json!({ "view": "3d", "name": part.id }))]),
        None => row(label, side.join(", ")),
    }
}

fn check_rows(check: &Value) -> Vec<Value> {
    let text = |key: &str| check[key].as_str().map(str::to_owned);
    let mut rows = vec![row("Statement", text("title").unwrap_or_default()), row("Kind", text("kind").unwrap_or_default())];
    rows.push(row("State", state_words(check["state"].as_str().unwrap_or_default())));
    if let Some(measured) = text("measured") {
        rows.push(row("Measured", measured));
    }
    rows.push(row("Meant", text("meant").unwrap_or_default()));
    if let Some(at) = check["at"].as_f64() {
        rows.push(timed("Measured at", when(at), iso(at), None));
    }
    if let Some(reason) = text("reason") {
        rows.push(row("Why not", reason));
    }
    if let Some(found) = check["evidence"].as_array().filter(|e| !e.is_empty() && e.iter().all(Value::is_string)) {
        let lines: Vec<&str> = found.iter().filter_map(Value::as_str).take(20).collect();
        let more = if found.len() > 20 { format!("\nand {} more", found.len() - 20) } else { String::new() };
        rows.push(row("Found", format!("{}{more}", lines.join("\n"))));
    }
    if let Some(view) = check.get("evidence_view").filter(|v| v.is_object()) {
        rows.push(links("Evidence", vec![("Show".into(), view.clone())]));
    }
    rows
}

fn all_checks(service: &Service, handle: &str) -> Result<Vec<Value>, Failure> {
    let mut fields = Map::new();
    fields.insert("project".into(), json!(handle));
    let listed = checks::list(service, &Request { op: "checks.list", fields: &fields }, false)?;
    Ok(listed["checks"].as_array().cloned().unwrap_or_default())
}

fn fit_sections(service: &Service, handle: &str, project: &Project, name: &str, spec: &crate::StageSpec) -> Result<Sections, Failure> {
    let Some(sides) = &spec.fit else {
        if let Some(first) = spec.view["moving"].as_str() {
            return Ok(vec![("Fit".into(), vec![row("Moves", first), row("Against", "Choose the second solid.")])]);
        }
        return Ok(vec![("Fit".into(), vec![row("Against", "Nothing yet: choose what to check this part against.")])]);
    };
    let local = spec.view.get("moving").is_some();
    let mut fit = Vec::new();
    if let Some(kind) = &sides.kind {
        fit.push(row("Kind", capital(kind)));
    }
    if !local {
        if let Some([lo, hi]) = sides.meant {
            fit.push(row("Meant", if hi.is_finite() { format!("{} to {}", mm(lo), mm(hi)) } else { format!("{} or more", mm(lo)) }));
        } else {
            fit.push(row("Meant", format!("{} or more (clear)", mm(0.5))));
        }
    }
    fit.push(row("Pull", sides.pull.map_or("found from the geometry".to_owned(), direction)));
    if let Some(t) = sides.travel {
        fit.push(row("Travel meant", mm(t)));
    }
    if let Some(scene) = &spec.scene {
        fit.push(row("Scene", scene.path.strip_prefix(&project.root).unwrap_or(&scene.path).display().to_string()));
    }
    let declared = if local { None } else { views::declared_fit(project, name).filter(|f| !name.contains('+') || f.id == name) };
    let (a, b) = match declared {
        Some(f) => (f.a.clone(), f.b.clone()),
        None => (sides.a.clone(), sides.b.clone()),
    };
    let sides_rows = if local { vec![row("Moves", a.join(", ")), row("Against", b.join(", "))] } else { vec![side_row(project, "Moves", &a), side_row(project, "Against", &b)] };
    let mut measured = Vec::new();
    match declared {
        Some(f) => {
            let id = format!("fit:{}", f.id);
            let state = checks::state_of(service, handle, &id);
            let last = checks::last_of(service, handle, &id).filter(|_| state != Some(json!("measuring")));
            match last {
                Some(check) => {
                    measured.push(row("State", state_words(check["state"].as_str().unwrap_or_default())));
                    let e = &check["evidence"];
                    if let Some(least) = e["least_mm"].as_f64() {
                        measured.push(row("Least clearance", mm(least)));
                    }
                    if let Some(v) = e["interference_mm3"].as_f64().filter(|v| *v > 0.0) {
                        measured.push(row("Interference", format!("{} mm³", bomcad_link::fixed(v, 3))));
                    }
                    if let Some(free) = e["travel_free_mm"].as_f64() {
                        measured.push(row("Travel free", mm(free)));
                    }
                    if let Some(reason) = check["reason"].as_str() {
                        measured.push(row("Why not", reason));
                    }
                    if let Some(at) = check["at"].as_f64() {
                        measured.push(timed("Measured at", when(at), iso(at), None));
                    }
                }
                None => measured.push(row("State", if state == Some(json!("measuring")) { "Being measured" } else { "Not measured yet" })),
            }
            measured.push(links("Check", vec![(f.name.clone().unwrap_or_else(|| f.id.clone()), json!({ "view": "check", "name": id }))]));
        }
        None => measured.push(row("State", "Measured on the stage")),
    }
    Ok(vec![("Fit".into(), fit), ("Sides".into(), sides_rows), ("Measured".into(), measured)])
}

/// The print section, its file from the project's root.
fn print_rows(summary: &Value, root: &std::path::Path) -> Vec<Value> {
    let mut rows = Vec::new();
    let recording = summary["seconds_source"] == "recording" || summary["file"].as_str().is_some_and(|f| f.ends_with(".json.gz"));
    if let Some(file) = summary["file"].as_str() {
        let path = std::path::Path::new(file);
        rows.push(row("File", path.strip_prefix(root).unwrap_or(path).display().to_string()));
    }
    rows.push(row("Plate", if recording { summary["plate"].to_string() } else { format!("{} of {}", summary["plate"], summary["plates"]) }));
    if let Some(layers) = summary["layers"].as_u64() {
        rows.push(row("Layers", layers.to_string()));
    }
    if recording {
        rows.push(row("Source", "Recorded layers"));
        return rows;
    }
    if let Some(seconds) = summary["seconds"].as_f64() {
        rows.push(row("Time", duration(seconds)));
    }
    if let Some(grams) = summary["grams"].as_f64() {
        rows.push(row("Filament", format!("{} g", bomcad_link::fixed(grams, 1))));
    }
    let materials: Vec<&str> = summary["filament"].as_array().into_iter().flatten().filter_map(|f| f["material"].as_str()).collect();
    if !materials.is_empty() {
        rows.push(row("Material", materials.join(", ")));
    }
    if let Some(nozzle) = summary["nozzle"].as_f64() {
        rows.push(row("Nozzle", mm(nozzle)));
    }
    for (label, key) in [("Printer", "printer"), ("Slicer", "slicer")] {
        if let Some(text) = summary[key].as_str() {
            rows.push(row(label, text));
        }
    }
    if let Some(at) = summary["sliced_at"].as_str() {
        rows.push(timed("Sliced", at, at, None));
    }
    if let Some(verdict) = summary["slice"]["verdict"].as_str() {
        let mut slice = row("Slice", verdict);
        if summary["slice"]["state"] == "stale" {
            slice["stale"] = json!(true);
        }
        if let Some(said) = summary["slice"]["said"].as_str() {
            slice["help"] = json!(capital(said));
        }
        rows.push(slice);
    }
    rows
}

/// Surface recognized catalog relationships without turning arbitrary metadata into UI.
fn related_parts(project: &Project, part: &Part) -> Vec<Value> {
    let mut groups = BTreeMap::<&str, Vec<(String, Value)>>::new();
    let mut seen = BTreeSet::new();
    for key in ["relations", "contexts"] {
        for rel in part.more.get(key).and_then(Value::as_array).into_iter().flatten() {
            let id = rel["part"].as_str().or_else(|| rel["material"].as_str());
            let Some(target) = id.and_then(|id| project.part(id)) else {
                continue;
            };
            let label = match rel["kind"].as_str() {
                Some("tool-for") => "Tool for",
                Some("used-with") => "Used with",
                Some("variant") => "Variants",
                Some("installation-context") => "Installed in",
                _ if key == "contexts" => "Shown in",
                _ => "Related parts",
            };
            if target.id != part.id && seen.insert((label, &target.id)) {
                groups.entry(label).or_default().push((target.name.clone(), shown_as(project, &target.id)));
            }
        }
    }
    groups.into_iter().map(|(label, targets)| links(label, targets)).collect()
}

/// The inspector can isolate a group and read the source list without working out a path
/// from the catalog's base or reparsing a comma-separated list of display names.
fn inspector_actions(project: &Project, part: &Part, sections: &mut Sections) {
    sections.retain(|(title, _)| title != "More");
    for (title, rows) in sections.iter_mut() {
        match title.as_str() {
            "Model" => {
                if let Some(model) = part.models.first()
                    && model.read != model.file
                    && !project.path(&model.file).is_file()
                    && let Some(file) = rows.iter_mut().find(|r| r["label"] == "File")
                {
                    file["value"] = json!(model.read);
                }
            }
            "Groups" => {
                let Some(model) = part.models.first() else {
                    continue;
                };
                for (r, group) in rows.iter_mut().zip(&model.groups) {
                    r["links"] = json!([{ "title": group.name, "view": { "view": "3d", "name": part.id, "only": group.solids } }]);
                }
            }
            "Documents" => {
                let base = project.config.parts_base.as_deref().unwrap_or(".");
                let Some(path) = part.bom_more.get("source").and_then(Value::as_str).and_then(|s| bomcad_project::join(base, s)) else {
                    continue;
                };
                if !part.documents.iter().any(|d| d.file == path) && project.path(&path).canonicalize().is_ok_and(|p| p.starts_with(&project.root) && p.is_file()) {
                    rows.push(row("Parts list", path));
                }
            }
            _ => (),
        }
    }
    sections.push(("Related parts".into(), related_parts(project, part)));
}

/// One response covers any pick on this model, including a solid picked after the view loads.
fn components(project: &Project, part: &Part) -> Vec<Value> {
    part.bom
        .iter()
        .filter(|entry| !entry.solids.is_empty() && entry.part != part.id)
        .filter_map(|entry| {
            let child = project.part(&entry.part)?;
            let mut component = json!({
                "solids": entry.solids,
                "link": { "title": child.name, "view": shown_as(project, &child.id) }
            });
            if child.prints.first().is_some_and(|p| project.path(&p.file).is_file()) {
                component["print"] = json!({ "view": "print", "name": part.id, "component": child.id });
            } else if matches!(child.kind, Kind::Made | Kind::Tool)
                && child.bom.is_empty()
                && child.models.first().is_some_and(|m| crate::slices::sources(project, m, child.prints.first()).0.is_some())
            {
                component["print"] = json!({ "view": "print", "name": child.id });
            }
            Some(component)
        })
        .collect()
}

pub(crate) fn op(service: &Service, request: &Request) -> Reply {
    request.allow(&["project", "view"])?;
    let handle = request.text("project")?;
    let project = service.project(handle)?;
    let view = request.get("view").ok_or_else(|| bad("view.details needs view"))?;
    let spec = views::stage(&project, view)?;
    let kind = view["view"].as_str().unwrap_or_default();
    let name = view["name"].as_str();
    let mut item = Value::Null;
    let mut found: Sections = Vec::new();
    match (kind, name) {
        ("parts", Some(name)) => {
            (item, found) = sections(service, handle, &project, name)?;
        }
        ("3d", Some(name)) => {
            found.extend(crate::versions::details(service, &project, view));
            let picks: Vec<&str> = view["pick"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            if !picks.is_empty() {
                found.push(("Selection".into(), vec![json!({ "label": "Pick", "copy": picks.join("\n") })]));
            }
            let (i, rows) = sections(service, handle, &project, name)?;
            item = i;
            found.extend(rows);
        }
        ("print", Some(name)) => {
            let name = spec.view["component"].as_str().unwrap_or(name);
            if let Some(print) = &spec.print {
                match measures::summary(&project, name, Some(print.plate)) {
                    Ok(summary) => found.push(("Print".into(), print_rows(&summary, &project.root))),
                    Err(e) => found.push(("Print".into(), vec![row("Could not read", e.to_string())])),
                }
            }
            if let Ok(Found::Part(_)) = views::part(&project, name) {
                let (i, rows) = sections(service, handle, &project, name)?;
                item = i;
                found.extend(rows.into_iter().filter(|(title, _)| title != "Print"));
            }
        }
        ("fit", Some(name)) => {
            found = fit_sections(service, handle, &project, name, &spec)?;
            if let (Found::Part(part), None) = (project.find(name), project.fits.iter().find(|f| f.id == name)) {
                item = sections(service, handle, &project, &part.id)?.0;
            }
        }
        ("check", Some(id)) => {
            let all = all_checks(service, handle)?;
            let check = all.iter().find(|c| c["id"] == id).ok_or_else(|| crate::not_found(format!("no check named {id:?}")))?;
            found.push(("Check".into(), check_rows(check)));
        }
        ("check", None) => {
            let all = all_checks(service, handle)?;
            let rows = ["fail", "measuring", "unmeasured", "pass"]
                .iter()
                .map(|state| (state, all.iter().filter(|c| c["state"] == *state).count()))
                .filter(|(_, n)| *n > 0)
                .map(|(state, n)| row(state_words(state), n.to_string()))
                .collect();
            found.push(("Checks".into(), rows));
        }
        ("change", Some(id)) => {
            if let Some(change) = project.changes.iter().find(|c| c.id == id) {
                let mut rows = vec![row("Title", change.title.clone())];
                if let Some(date) = &change.date {
                    rows.push(timed("Date", date.clone(), date.clone(), None));
                }
                if let Some(commit) = &change.commit {
                    rows.push(row("Commit", commit.clone()));
                }
                let pairs = change.pairs.len();
                rows.push(row("Pictures", format!("{pairs} {}", if pairs == 1 { "pair" } else { "pairs" })));
                let parts: Vec<(String, Value)> = change.parts.iter().map(|p| (project.part(p).map_or(p.clone(), |p| p.name.clone()), crate::parts::shown_as(&project, p))).collect();
                if !parts.is_empty() {
                    rows.push(links("Parts", parts));
                }
                found.push(("Change".into(), rows));
            }
        }
        ("guide", Some(file)) => {
            if let Some(guide) = project.guides.iter().find(|g| g.file == file) {
                let mut rows = vec![row("Title", guide.title.clone()), row("File", guide.file.clone())];
                if let Some(summary) = &guide.summary {
                    rows.push(row("Summary", summary.clone()));
                }
                if let Some(pages) = crate::projects::pages(&project.path(&guide.file)) {
                    rows.push(row("Pages", pages.to_string()));
                }
                let parts: Vec<(String, Value)> = guide.parts.iter().map(|p| (project.part(p).map_or(p.clone(), |p| p.name.clone()), crate::parts::shown_as(&project, p))).collect();
                if !parts.is_empty() {
                    rows.push(links("Parts", parts));
                }
                found.push(("Guide".into(), rows));
            }
        }
        _ => (),
    }
    let mut out = json!({ "title": spec.title, "subtitle": spec.subtitle });
    if matches!(kind, "parts" | "3d" | "print")
        && let Some(part) = item["name"].as_str().and_then(|id| project.part(id))
    {
        inspector_actions(&project, part, &mut found);
        if kind == "3d" {
            let targets = components(&project, part);
            if !targets.is_empty() {
                out["components"] = Value::Array(targets);
            }
        }
    }
    out["sections"] = Value::Array(sections_json(found));
    if !item.is_null() {
        out["item"] = item;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_a_person_writes_them() {
        assert_eq!(duration(45.4), "45 s");
        assert_eq!(duration(755.3), "13 min");
        assert_eq!(duration(7_530.0), "2 h 6 min");
        assert_eq!(duration(7_200.0), "2 h");
        assert_eq!(duration(126_368.0), "35 h 6 min");
        assert_eq!(when(0.0), "1970-01-01 00:00 UTC");
        assert_eq!(when(1_765_359_000.0), "2025-12-10 09:30 UTC");
        assert_eq!(when(951_782_400.0), "2000-02-29 00:00 UTC");
        assert_eq!(iso(1_765_359_005.0), "2025-12-10T09:30:05Z");
        assert_eq!(direction([1.0, 0.0, 0.0]), "+X");
        assert_eq!(direction([0.0, 0.0, -2.0]), "−Z");
        assert_eq!(direction([1.0, 1.0, 0.0]), "1, 1, 0");
        assert_eq!(crate::parts::file_size(1), "1 byte");
        assert_eq!(crate::parts::file_size(950), "950 bytes");
        assert_eq!(crate::parts::file_size(12_400), "12 KB");
        assert_eq!(crate::parts::file_size(1_234_567), "1.2 MB");
    }

    #[test]
    fn a_stale_slice_is_actionable_independently_of_its_wording() {
        let mut summary = json!({"slice": {"state":"stale", "verdict":"Different shape", "said":"different volumes"}});
        let slice = |s: &Value| print_rows(s, std::path::Path::new(".")).into_iter().find(|r| r["label"] == "Slice").unwrap();
        assert_eq!(slice(&summary)["stale"], true);
        summary["slice"]["state"] = json!("unknown");
        assert!(slice(&summary).get("stale").is_none());
    }

    #[test]
    fn a_layer_recording_does_not_predict_print_time_or_weight() {
        let summary = json!({
            "plate": 2, "plates": 1, "layers": 120, "seconds_source": "recording",
            "seconds": 88, "grams": 6, "sliced_at": "2026-01-05", "slice": { "said": "stale" }
        });
        assert_eq!(print_rows(&summary, std::path::Path::new(".")), vec![row("Plate", "2"), row("Layers", "120"), row("Source", "Recorded layers")]);
    }
}
