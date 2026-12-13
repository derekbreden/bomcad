//! Read-only project review endpoints: Checks, Changes, and Guides.
//!
//! Every request identifies trusted catalog/project IDs or fixed review sections — never raw file
//! paths. Every file read is validated through [`project_file`] (canonical containment, no hidden
//! files, no symlinks, strict byte limits) and no external commands or host mutations occur.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use bomcad_fit::{Kind as FitKind, Meant, Options as FitOptions, State as FitState};
use bomcad_io::LoadOptions;
use bomcad_print::PrintFile;
use bomcad_project::{
    Fit, Problem, catalog, changes, config, glob, join, json as project_json, rules, walk,
};
use bomcad_query::{Prepared, geometry, matches as query_matches, one as query_one, words};
use bomcad_scene::{Format, Scene, Units, Up};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::engineering::{Project, Reply, project_file};
use crate::routes::{err_json, ok_json};

const CONFIG_LIMIT: u64 = 8 << 20;
const ASSET_LIMIT: u64 = 64 << 20;
const PDF_LIMIT: u64 = 32 << 20;
const IMAGE_LIMIT: u64 = 16 << 20;

const MAX_WALK_DEPTH: usize = 16;
const MAX_WALK_FILES: usize = 4_000;
const MAX_CHANGES: usize = 200;
const MAX_GUIDES: usize = 200;
const MAX_RULES: usize = 128;
const MAX_FITS: usize = 64;
const MAX_SCENE_SOLIDS: usize = 256;
const MAX_SCENE_TRIS: usize = 400_000;
const MAX_RULE_PAIRS: usize = 2_000;
const MAX_LISTED_FINDINGS: usize = 20;

const RULE_TOLERANCE: f64 = 1e-6;
const SLICE_MATCH_REL: f64 = 0.005;
const SLICE_SETTLED_SECS: f64 = 600.0;

const CHANGE_IMAGE_EXTS: [&str; 4] = ["webp", "png", "jpg", "jpeg"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewQuery {
    pub(crate) section: String,
    pub(crate) id: Option<String>,
}

pub(crate) fn review(project: &Project<'_>, query: ReviewQuery) -> Reply {
    let id = query
        .id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match query.section.as_str() {
        "checks" => review_checks(project, id),
        "changes" => review_changes(project, id),
        "guides" => review_guides(project, id),
        "guide-pdf" | "guide_pdf" => serve_guide_pdf(project, id),
        "change-image" | "change_image" => serve_change_image(project, id),
        _ => Err(err_json(
            StatusCode::BAD_REQUEST,
            "Choose a valid engineering review section: checks, changes, or guides.",
        )),
    }
}

// ============================================================================
// Shared project configuration & safe traversal helpers
// ============================================================================

fn problem_json(p: &Problem) -> Value {
    json!({
        "file": p.file,
        "line": p.line,
        "key": p.key,
        "message": p.message,
    })
}

fn normalize_rel(rel: &str) -> Option<String> {
    let joined = join("", rel)?;
    if joined
        .split('/')
        .any(|seg| seg.is_empty() || seg.starts_with('.'))
        || joined.contains('\\')
    {
        return None;
    }
    Some(joined)
}

/// Validates that `rel_dir` is a real, non-hidden, symlink-free directory inside `project.root`.
fn safe_project_dir(root: &Path, rel_dir: &str) -> Option<PathBuf> {
    let clean = normalize_rel(rel_dir)?;
    let mut current = root.to_path_buf();
    for seg in clean.split('/') {
        current.push(seg);
        let meta = current.symlink_metadata().ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
    }
    let canonical = current.canonicalize().ok()?;
    canonical.starts_with(root).then_some(canonical)
}

fn part_ref_json(project: &Project<'_>, id: &str) -> Value {
    match project.catalog.parts.iter().find(|p| p.id == id) {
        Some(part) => json!({
            "id": part.id,
            "name": part.name,
            "kind": part.kind.name(),
        }),
        None => json!({
            "id": id,
            "name": id,
            "kind": null,
        }),
    }
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "item".into()
    } else {
        trimmed.to_owned()
    }
}

/// Path-aware glob matcher supporting `**` (zero or more path segments), `*`, and `?`.
fn glob_match_path(pattern: &str, path: &str) -> bool {
    let pat_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let path_segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    fn match_segs(pat: &[&str], path: &[&str]) -> bool {
        match (pat.first(), path.first()) {
            (None, None) => true,
            (Some(&"**"), _) => {
                match_segs(&pat[1..], path)
                    || (!path.is_empty() && match_segs(pat, &path[1..]))
            }
            (Some(p), Some(s)) => glob(p, s) && match_segs(&pat[1..], &path[1..]),
            _ => false,
        }
    }
    match_segs(&pat_segs, &path_segs)
}

fn file_mtime_secs(path: &Path) -> Option<f64> {
    path.symlink_metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs_f64())
}

fn file_size_bytes(path: &Path) -> Option<u64> {
    path.symlink_metadata().ok().map(|m| m.len())
}

fn scene_path_for(_project: &Project<'_>, cfg: &config::Config, name: &str) -> Option<String> {
    if let Some(entry) = cfg.scenes.iter().find(|s| s.name == name) {
        return normalize_rel(&entry.path);
    }
    normalize_rel(name)
}

fn default_scene_rel(project: &Project<'_>, cfg: &config::Config) -> Option<String> {
    if let Some(scene) = cfg.scene.as_deref() {
        return scene_path_for(project, cfg, scene);
    }
    let roots = catalog_roots(project);
    roots
        .iter()
        .filter_map(|id| project.catalog.parts.iter().find(|p| p.id == *id))
        .find_map(|p| p.models.first())
        .and_then(|m| normalize_rel(&m.file))
        .or_else(|| {
            project
                .catalog
                .parts
                .iter()
                .find_map(|p| p.models.first())
                .and_then(|m| normalize_rel(&m.file))
        })
}

fn catalog_roots<'a>(project: &'a Project<'_>) -> Vec<&'a str> {
    if let Some(roots) = &project.catalog.roots {
        return roots.iter().map(|(id, _)| id.as_str()).collect();
    }
    let children: BTreeSet<&str> = project
        .catalog
        .parts
        .iter()
        .flat_map(|p| p.bom.iter().map(|i| i.part.as_str()))
        .collect();
    project
        .catalog
        .parts
        .iter()
        .map(|p| p.id.as_str())
        .filter(|id| !children.contains(id))
        .collect()
}

fn load_options_for(cfg: &config::Config, rel: &str, model_units: Option<Units>, model_up: Option<Up>) -> LoadOptions {
    let scene_entry = cfg
        .scenes
        .iter()
        .find(|s| normalize_rel(&s.path).as_deref() == Some(rel));
    let files = cfg.files.as_ref();
    LoadOptions {
        units: model_units
            .or_else(|| scene_entry.and_then(|s| s.units))
            .or_else(|| files.and_then(|f| f.units)),
        up: model_up
            .or_else(|| scene_entry.and_then(|s| s.up))
            .or_else(|| files.and_then(|f| f.up)),
    }
}

/// Checks flat v2/v3 `.mesh` header before any geometry decoding so v4 shared payloads
/// (which can reference external assets) are never opened.
fn flat_mesh_names(mut reader: impl Read) -> Option<Vec<String>> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).ok()?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > CONFIG_LIMIT as usize || len % 4 != 0 {
        return None;
    }
    let mut header = vec![0u8; len];
    reader.read_exact(&mut header).ok()?;
    let header: Value = serde_json::from_slice(&header).ok()?;
    if !matches!(header["v"].as_u64(), Some(2 | 3)) {
        return None;
    }
    header["meshes"]
        .as_array()?
        .iter()
        .map(|solid| solid["name"].as_str().map(str::to_owned))
        .collect()
}

fn companion_mesh_rel(rel: &str) -> Option<String> {
    let ext = walk::model_ext(rel)?.0;
    if ext == "mesh" {
        return None;
    }
    Some(format!("{rel}.mesh"))
}

struct SceneCache<'a> {
    project: &'a Project<'a>,
    cfg: &'a config::Config,
    loaded: BTreeMap<String, Result<Arc<Prepared>, String>>,
    limits: BTreeSet<String>,
}

impl<'a> SceneCache<'a> {
    fn new(project: &'a Project<'a>, cfg: &'a config::Config) -> Self {
        Self {
            project,
            cfg,
            loaded: BTreeMap::new(),
            limits: BTreeSet::new(),
        }
    }

    fn load(
        &mut self,
        rel: &str,
        units: Option<Units>,
        up: Option<Up>,
    ) -> Result<Arc<Prepared>, String> {
        let Some(clean) = normalize_rel(rel) else {
            return Err("Scene path is not a valid project-relative file.".into());
        };
        let target = companion_mesh_rel(&clean)
            .filter(|comp| project_file(self.project.root, comp, ASSET_LIMIT).is_some())
            .unwrap_or(clean);
        let key = format!("{target}|{units:?}|{up:?}");
        if let Some(cached) = self.loaded.get(&key) {
            return cached.clone();
        }
        let outcome = self.decode_safe(&target, units, up);
        self.loaded.insert(key, outcome.clone());
        outcome
    }

    fn decode_safe(
        &mut self,
        rel: &str,
        units: Option<Units>,
        up: Option<Up>,
    ) -> Result<Arc<Prepared>, String> {
        let Some(path) = project_file(self.project.root, rel, ASSET_LIMIT) else {
            return Err(format!(
                "{rel} is missing, outside the project, symlinked, or exceeds the 64 MiB review limit."
            ));
        };
        let Some(format) = bomcad_io::format_of(&path) else {
            return Err(format!("{rel} is not a supported CAD model format."));
        };
        match format {
            Format::Step => {
                let msg = "STEP models require a pre-built .step.mesh companion to evaluate in browser review without running external converters.".to_owned();
                self.limits.insert(msg.clone());
                return Err(msg);
            }
            Format::Gltf => {
                let msg = "Text .gltf scenes can reference external buffers and are not evaluated in browser review; export self-contained .mesh or .glb.".to_owned();
                self.limits.insert(msg.clone());
                return Err(msg);
            }
            Format::Payload => {
                let file = File::open(&path)
                    .map_err(|_| format!("{rel} could not be opened for reading."))?;
                if flat_mesh_names(file).is_none() {
                    let msg = "Shared .mesh payloads (v4) can reference external assets and are not evaluated in browser review.".to_owned();
                    self.limits.insert(msg.clone());
                    return Err(msg);
                }
            }
            Format::Stl | Format::Glb | Format::Obj | Format::ThreeMf => {}
        }

        let bytes = fs::read(&path).map_err(|_| format!("{rel} could not be read."))?;
        if format == Format::Payload && flat_mesh_names(&bytes[..]).is_none() {
            let msg = "Shared .mesh payloads (v4) can reference external assets and are not evaluated in browser review.".to_owned();
            self.limits.insert(msg.clone());
            return Err(msg);
        }

        let options = load_options_for(self.cfg, rel, units, up);
        let scene = bomcad_io::decode(&bytes, format, &options, None)
            .map_err(|e| format!("Model could not be decoded: {}", short_error(&e.to_string(), self.project.root)))?;
        if scene.solids.len() > MAX_SCENE_SOLIDS {
            let msg = format!(
                "Scene has {} solids, exceeding the browser review limit of {MAX_SCENE_SOLIDS}; run `bomcad check` locally.",
                scene.solids.len()
            );
            self.limits.insert(msg.clone());
            return Err(msg);
        }
        let tris: usize = scene.solids.iter().map(|s| s.triangle_count()).sum();
        if tris > MAX_SCENE_TRIS {
            let msg = format!(
                "Scene has {tris} triangles, exceeding the browser review budget of {MAX_SCENE_TRIS}; run `bomcad check` locally."
            );
            self.limits.insert(msg.clone());
            return Err(msg);
        }
        Ok(Arc::new(Prepared::new(Arc::new(scene))))
    }
}

fn short_error(msg: &str, root: &Path) -> String {
    let first = msg.lines().next().unwrap_or(msg).trim();
    let root_text = root.to_string_lossy();
    if root_text.is_empty() {
        first.to_owned()
    } else {
        first.replace(root_text.as_ref(), "<project>")
    }
}

// ============================================================================
// Section 1: Checks (Catalog, Rules, Fits, Prints, BOM Solids)
// ============================================================================

fn review_checks(project: &Project<'_>, only_id: Option<&str>) -> Reply {
    let cfg = &project.config;
    let mut problems = Vec::new();
    let mut checks = Vec::new();
    let mut cache = SceneCache::new(project, cfg);

    // 1. Catalog integrity
    if let Some(cat_check) = evaluate_catalog_check(project, cfg) {
        checks.push(cat_check);
    }

    // 2. Geometry rules (`bomcad.rules.toml` or `[rules] file`)
    evaluate_rule_checks(project, cfg, &mut cache, &mut problems, &mut checks);

    // 3. Declared fits (`[[fit]]` in `bomcad.toml`)
    evaluate_fit_checks(project, cfg, &mut cache, &mut checks);

    // 4. Print slice currency (parts with both model and print)
    evaluate_print_checks(project, cfg, &mut cache, &mut checks);

    // 5. BOM solid coverage (assemblies assigning solids in BOM)
    evaluate_solids_checks(project, cfg, &mut cache, &mut checks);

    if let Some(target_id) = only_id {
        let found = checks
            .into_iter()
            .find(|c| c["id"].as_str() == Some(target_id))
            .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "Check not found in this project."))?;
        return Ok(ok_json(json!({
            "project": project.name,
            "section": "checks",
            "check": found,
            "limits": cache.limits.into_iter().collect::<Vec<_>>(),
            "problems": problems.iter().map(problem_json).collect::<Vec<_>>(),
        }))?
        .into_response());
    }

    let pass = checks.iter().filter(|c| c["state"] == "pass").count();
    let fail = checks.iter().filter(|c| c["state"] == "fail").count();
    let unmeasured = checks.iter().filter(|c| c["state"] == "unmeasured").count();

    Ok(ok_json(json!({
        "project": project.name,
        "section": "checks",
        "counts": {
            "total": checks.len(),
            "pass": pass,
            "fail": fail,
            "unmeasured": unmeasured,
        },
        "checks": checks,
        "limits": cache.limits.into_iter().collect::<Vec<_>>(),
        "problems": problems.iter().map(problem_json).collect::<Vec<_>>(),
    }))?
    .into_response())
}

fn evaluate_catalog_check(project: &Project<'_>, cfg: &config::Config) -> Option<Value> {
    let catalog_rel = match &cfg.parts_file {
        Some(Some(path)) => normalize_rel(path).unwrap_or_else(|| "parts.json".into()),
        Some(None) => "parts.json".into(),
        None => "parts.json".into(),
    };
    let catalog_exists = project_file(project.root, &catalog_rel, CONFIG_LIMIT).is_some();
    if project.catalog.parts.is_empty() && !catalog_exists {
        return None;
    }

    let mut issues: Vec<String> = catalog::integrity(&project.catalog, &catalog_rel)
        .into_iter()
        .map(|p| p.message)
        .collect();

    for part in &project.catalog.parts {
        for model in &part.models {
            let model_ok = normalize_rel(&model.read)
                .and_then(|rel| project_file(project.root, &rel, ASSET_LIMIT))
                .is_some()
                || normalize_rel(&model.file)
                    .and_then(|rel| {
                        project_file(project.root, &rel, ASSET_LIMIT).or_else(|| {
                            companion_mesh_rel(&rel)
                                .and_then(|c| project_file(project.root, &c, ASSET_LIMIT))
                        })
                    })
                    .is_some();
            if !model_ok {
                issues.push(format!(
                    "Part {} names model {}, which is missing or outside the project.",
                    part.id, model.file
                ));
            }
        }
        for doc in &part.documents {
            let doc_ok = normalize_rel(&doc.file)
                .and_then(|rel| project_file(project.root, &rel, PDF_LIMIT))
                .is_some();
            if !doc_ok {
                issues.push(format!(
                    "Part {} names document {}, which is missing or outside the project.",
                    part.id, doc.file
                ));
            }
        }
        for print in &part.prints {
            let print_ok = normalize_rel(&print.file)
                .and_then(|rel| project_file(project.root, &rel, ASSET_LIMIT))
                .is_some();
            if !print_ok {
                issues.push(format!(
                    "Part {} names print {}, which is missing or outside the project.",
                    part.id, print.file
                ));
            }
        }
    }

    let state = if issues.is_empty() { "pass" } else { "fail" };
    let part_count = project.catalog.parts.len();
    let measured = if issues.is_empty() {
        format!(
            "No problems across {} {}",
            part_count,
            if part_count == 1 { "part" } else { "parts" }
        )
    } else {
        format!(
            "{} {}",
            issues.len(),
            if issues.len() == 1 {
                "problem"
            } else {
                "problems"
            }
        )
    };
    Some(json!({
        "id": "catalog",
        "kind": "catalog",
        "title": "Catalog integrity",
        "state": state,
        "measured": measured,
        "meant": "All catalog parts and linked files exist inside the project with no circular BOM references",
        "evidence": {
            "parts_checked": part_count,
            "issues": issues,
        },
    }))
}

fn rule_meant(rule: &rules::Rule) -> String {
    match rule.kind() {
        "gap" => [("at least", rule.min), ("at most", rule.max)]
            .iter()
            .filter_map(|(label, v)| v.map(|v| format!("{label} {v} mm")))
            .collect::<Vec<_>>()
            .join(", "),
        "overlap" => format!("at most {} mm³ shared", rule.max.unwrap_or(0.0)),
        _ => format!(
            "at most {} mm³ cut into along the move",
            rule.max.unwrap_or(0.0)
        ),
    }
}

fn evaluate_rule_checks(
    project: &Project<'_>,
    cfg: &config::Config,
    cache: &mut SceneCache<'_>,
    problems: &mut Vec<Problem>,
    checks: &mut Vec<Value>,
) {
    let Some(rules_raw) = cfg.rules_file.as_deref() else {
        return;
    };
    let Some(rules_rel) = normalize_rel(rules_raw) else {
        problems.push(Problem {
            file: config::FILE.into(),
            line: None,
            key: Some("rules.file".into()),
            message: format!("{rules_raw:?} is not a valid path inside the project."),
        });
        return;
    };
    let Some(rules_path) = project_file(project.root, &rules_rel, CONFIG_LIMIT) else {
        let missing = project
            .root
            .join(&rules_rel)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        if !missing || rules_rel != rules::FILE {
            problems.push(Problem {
                file: rules_rel,
                line: None,
                key: None,
                message: if missing {
                    "The rules file named by [rules] file does not exist.".into()
                } else {
                    "The rules file could not be read safely inside the project.".into()
                },
            });
        }
        return;
    };
    let text = match fs::read_to_string(&rules_path) {
        Ok(text) => text,
        Err(_) => {
            problems.push(Problem {
                file: rules_rel,
                line: None,
                key: None,
                message: "Could not read rules file.".into(),
            });
            return;
        }
    };
    let (parsed, found) = rules::read(&text, &rules_rel);
    problems.extend(found);
    let Some(rules_file) = parsed else { return };

    let scene_rel = match rules_file.scene.as_deref() {
        Some(named) => scene_path_for(project, cfg, named)
            .or_else(|| join(walk::folder(&rules_rel), named).and_then(|p| normalize_rel(&p))),
        None => default_scene_rel(project, cfg),
    };

    let loaded_scene = match scene_rel.as_deref() {
        Some(rel) => cache.load(rel, None, None),
        None => Err(
            "No scene is named to evaluate rules; set scene in bomcad.rules.toml or bomcad.toml."
                .into(),
        ),
    };

    let mut remaining_pairs = MAX_RULE_PAIRS;
    let total_rules = rules_file.rules.len();
    if total_rules > MAX_RULES {
        cache.limits.insert(format!(
            "Only the first {MAX_RULES} of {total_rules} rules are evaluated in browser review; run `bomcad check` locally for the complete set."
        ));
    }

    for (idx, rule) in rules_file.rules.iter().enumerate() {
        let id = format!("rule:{}", slug(&rule.name));
        let meant = rule_meant(rule);
        if idx >= MAX_RULES {
            checks.push(json!({
                "id": id,
                "kind": "rule",
                "rule_kind": rule.kind(),
                "title": rule.name,
                "state": "unmeasured",
                "measured": null,
                "meant": meant,
                "reason": format!("Skipped after the browser review limit of {MAX_RULES} rules; run `bomcad check` locally."),
            }));
            continue;
        }
        match &loaded_scene {
            Err(reason) => {
                checks.push(json!({
                    "id": id,
                    "kind": "rule",
                    "rule_kind": rule.kind(),
                    "title": rule.name,
                    "state": "unmeasured",
                    "measured": null,
                    "meant": meant,
                    "reason": reason,
                }));
            }
            Ok(prepared) => {
                let row = evaluate_single_rule(prepared, rule, &mut remaining_pairs, &mut cache.limits);
                let detail = rule_detail(&row);
                let state = match row["status"].as_str() {
                    Some("pass") => "pass",
                    Some("fail") => "fail",
                    _ => "unmeasured",
                };
                let mut item = json!({
                    "id": id,
                    "kind": "rule",
                    "rule_kind": rule.kind(),
                    "title": rule.name,
                    "state": state,
                    "measured": if state == "unmeasured" { Value::Null } else { json!(detail) },
                    "meant": meant,
                    "evidence": row,
                });
                if state == "unmeasured" {
                    item["reason"] = json!(detail);
                }
                checks.push(item);
            }
        }
    }
}

#[derive(Clone)]
struct RuleTarget {
    index: usize,
    selector: String,
}

fn is_glob_pattern(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

fn expand_rule_target(prepared: &Prepared, pattern: &str) -> Result<Vec<RuleTarget>, String> {
    let scene = prepared.scene();
    if is_glob_pattern(pattern) {
        if pattern.contains("::") {
            return Err(format!("A glob selects solids, not features: {pattern:?}"));
        }
        let found: Vec<_> = scene
            .solids
            .iter()
            .enumerate()
            .filter(|(_, s)| glob(pattern, &s.name))
            .map(|(i, _)| RuleTarget {
                index: i,
                selector: format!("#{i}"),
            })
            .collect();
        if found.is_empty() {
            return Err(format!("No solid matches {pattern:?}."));
        }
        return Ok(found);
    }
    let body = pattern.split_once("::").map_or(pattern, |(b, _)| b);
    let index = query_one(scene, body).map_err(|e| e.to_string())?;
    let selector = match pattern.split_once("::") {
        Some((_, feature)) => format!("#{index}::{feature}"),
        None => format!("#{index}"),
    };
    Ok(vec![RuleTarget { index, selector }])
}

fn pair_allowed(prepared: &Prepared, rule: &rules::Rule, a: usize, b: usize) -> bool {
    let names = &prepared.scene().solids;
    let (na, nb) = (&names[a].name, &names[b].name);
    let hit = |p: &str, n: &str| {
        if is_glob_pattern(p) {
            glob(p, n)
        } else {
            query_matches(prepared.scene(), p)
                .iter()
                .any(|&i| names[i].name == *n)
        }
    };
    rule.allow
        .iter()
        .any(|[x, y]| (hit(x, na) && hit(y, nb)) || (hit(x, nb) && hit(y, na)))
}

fn box_distance(a: [[f64; 3]; 2], b: [[f64; 3]; 2], by: [f64; 3]) -> f64 {
    (0..3)
        .map(|k| {
            (b[0][k] - a[1][k] - by[k])
                .max(a[0][k] + by[k] - b[1][k])
                .max(0.0)
                .powi(2)
        })
        .sum::<f64>()
        .sqrt()
}

fn target_name_json(prepared: &Prepared, target: &RuleTarget) -> Value {
    let name = &prepared.scene().solids[target.index].name;
    match target.selector.split_once("::") {
        Some((_, feature)) => json!({
            "id": format!("{name}::{feature}"),
            "name": format!("{name}::{feature}"),
        }),
        None => json!({ "id": target.selector, "name": name }),
    }
}

fn penetration(volume: f64) -> f64 {
    if volume <= geometry::CONTACT_RESIDUE_MM3 {
        0.0
    } else {
        volume
    }
}

fn evaluate_single_rule(
    prepared: &Arc<Prepared>,
    rule: &rules::Rule,
    remaining_pairs: &mut usize,
    limits: &mut BTreeSet<String>,
) -> Value {
    let measured = match (&rule.gap, &rule.overlap, &rule.moved) {
        (Some(pair), _, _) => eval_gap_rule(prepared, rule, pair, remaining_pairs, limits),
        (_, Some(pair), _) => eval_overlap_rule(prepared, rule, pair, remaining_pairs, limits),
        (_, _, Some(part)) => eval_move_rule(prepared, rule, part, remaining_pairs, limits),
        _ => Err("A rule needs exactly one of gap, overlap, or move.".into()),
    };
    let mut row = match measured {
        Ok(row) => row,
        Err(error) => json!({ "status": "unknown", "value": null, "error": error }),
    };
    row["name"] = json!(rule.name);
    row["kind"] = json!(rule.kind());
    row["rule"] = json!(rule);
    row["scene_digest"] = json!(prepared.scene().digest);
    row
}

fn eval_gap_rule(
    prepared: &Prepared,
    rule: &rules::Rule,
    [a, b]: &[String; 2],
    remaining_pairs: &mut usize,
    limits: &mut BTreeSet<String>,
) -> Result<Value, String> {
    let (left, right) = (
        expand_rule_target(prepared, a)?,
        expand_rule_target(prepared, b)?,
    );
    let mut worst: Option<(f64, Value)> = None;
    let mut failing = 0usize;
    let mut unknown = Vec::new();
    let mut checked = 0usize;
    let many = left.len() * right.len() > 1;
    let fails = |v: f64| {
        rule.min.is_some_and(|m| v < m - RULE_TOLERANCE)
            || rule.max.is_some_and(|m| v > m + RULE_TOLERANCE)
    };
    for x in &left {
        for y in &right {
            if x.index == y.index && x.selector == y.selector {
                continue;
            }
            if let (true, None, Some(min), Some(bx), Some(by)) = (
                many,
                rule.max,
                rule.min,
                prepared.bounds(x.index),
                prepared.bounds(y.index),
            ) && box_distance(bx, by, [0.0; 3]) >= min
            {
                continue;
            }
            if *remaining_pairs == 0 {
                let msg = format!(
                    "Pairwise geometry evaluation reached the browser review cap of {MAX_RULE_PAIRS} checks; run `bomcad check` locally."
                );
                limits.insert(msg.clone());
                return Err(msg);
            }
            *remaining_pairs -= 1;
            checked += 1;
            let measured = prepared
                .select(&x.selector)
                .and_then(|m| Ok((m, prepared.select(&y.selector)?)))
                .and_then(|(m, n)| geometry::gap(&m, &n, [0.0; 3]));
            let pair = json!({
                "a": target_name_json(prepared, x),
                "b": target_name_json(prepared, y),
            });
            let gap = match measured {
                Ok(gap) => gap,
                Err(e) => {
                    unknown.push(json!({ "pair": pair, "error": e.to_string() }));
                    continue;
                }
            };
            let (value, measure) = match (gap.clearance_mm, gap.surface_only) {
                (Some(c), _) => (c, "clearance_mm"),
                (None, true) => (gap.surface_distance_mm, "surface_distance_mm"),
                (None, false) => {
                    unknown.push(json!({
                        "pair": pair,
                        "error": gap.volume_error.unwrap_or_else(|| "Clearance is unknown.".into()),
                    }));
                    continue;
                }
            };
            if fails(value) {
                failing += 1;
            }
            let is_worse = match &worst {
                None => true,
                Some((w, _)) => {
                    if rule.min.is_some() {
                        value < *w
                    } else {
                        value > *w
                    }
                }
            };
            if is_worse {
                worst = Some((
                    value,
                    json!({
                        "a": pair["a"],
                        "b": pair["b"],
                        "measure": measure,
                        "value": value,
                        "surface_distance_mm": gap.surface_distance_mm,
                        "point_a": gap.point_a,
                        "point_b": gap.point_b,
                    }),
                ));
            }
        }
    }
    let status = if failing > 0 {
        "fail"
    } else if !unknown.is_empty() {
        "unknown"
    } else {
        "pass"
    };
    Ok(json!({
        "value": worst.as_ref().map(|w| w.0),
        "unit": "mm",
        "worst": worst.map(|w| w.1),
        "pairs_checked": checked,
        "pairs_failing": failing,
        "unknown": unknown.into_iter().take(MAX_LISTED_FINDINGS).collect::<Vec<_>>(),
        "status": status,
    }))
}

fn eval_volume_rule(
    prepared: &Prepared,
    rule: &rules::Rule,
    pairs: Vec<(RuleTarget, RuleTarget)>,
    by: [f64; 3],
    steps: u32,
    remaining_pairs: &mut usize,
    limits: &mut BTreeSet<String>,
) -> Result<Value, String> {
    let max = rule.max.unwrap_or(0.0);
    let considered = pairs.len();
    let mut found = Vec::new();
    let mut unknown = Vec::new();
    let mut checked = 0usize;
    let mut worst = 0.0f64;
    let mut worst_pair = Value::Null;
    for (x, y) in pairs {
        let pair = json!({
            "a": target_name_json(prepared, &x),
            "b": target_name_json(prepared, &y),
        });
        let mut volume = 0.0f64;
        let mut at = [0.0; 3];
        let mut error = None;
        let mut tested = false;
        for step in 1..=steps {
            let f = step as f64 / steps as f64;
            let shift = by.map(|v| v * f);
            if let (Some(bx), Some(byy)) = (prepared.bounds(x.index), prepared.bounds(y.index))
                && box_distance(bx, byy, shift) > 0.0
            {
                continue;
            }
            if *remaining_pairs == 0 {
                let msg = format!(
                    "Pairwise geometry evaluation reached the browser review cap of {MAX_RULE_PAIRS} checks; run `bomcad check` locally."
                );
                limits.insert(msg.clone());
                return Err(msg);
            }
            *remaining_pairs -= 1;
            tested = true;
            match prepared
                .select(&x.selector)
                .and_then(|m| Ok((m, prepared.select(&y.selector)?)))
                .and_then(|(m, n)| geometry::overlap(&m, &n, shift))
            {
                Ok(v) if penetration(v) > volume => {
                    volume = penetration(v);
                    at = shift;
                }
                Ok(_) => {}
                Err(e) => {
                    error = Some(e.to_string());
                    break;
                }
            }
        }
        if !tested {
            continue;
        }
        checked += 1;
        if let Some(error) = error {
            unknown.push(json!({ "pair": pair, "error": error }));
            continue;
        }
        if worst_pair.is_null() || volume > worst {
            worst = volume;
            worst_pair = json!({
                "a": pair["a"],
                "b": pair["b"],
                "volume_mm3": volume,
                "translation_mm": at,
            });
        }
        if volume > max + RULE_TOLERANCE {
            found.push(json!({
                "a": pair["a"],
                "b": pair["b"],
                "volume_mm3": volume,
                "translation_mm": at,
            }));
        }
    }
    found.sort_by(|a, b| {
        b["volume_mm3"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a["volume_mm3"].as_f64().unwrap_or(0.0))
    });
    let status = if !found.is_empty() {
        "fail"
    } else if !unknown.is_empty() {
        "unknown"
    } else {
        "pass"
    };
    Ok(json!({
        "value": if unknown.is_empty() || !found.is_empty() { Some(worst) } else { None },
        "unit": "mm3",
        "pairs_considered": considered,
        "positions": steps,
        "pairs_checked": checked,
        "pairs_failing": found.len(),
        "worst": worst_pair,
        "worst_pairs": found.into_iter().take(MAX_LISTED_FINDINGS).collect::<Vec<_>>(),
        "unknown": unknown.into_iter().take(MAX_LISTED_FINDINGS).collect::<Vec<_>>(),
        "status": status,
    }))
}

fn eval_overlap_rule(
    prepared: &Prepared,
    rule: &rules::Rule,
    [a, b]: &[String; 2],
    remaining_pairs: &mut usize,
    limits: &mut BTreeSet<String>,
) -> Result<Value, String> {
    let (left, right) = (
        expand_rule_target(prepared, a)?,
        expand_rule_target(prepared, b)?,
    );
    let mut seen = BTreeSet::new();
    let mut pairs = Vec::new();
    for x in &left {
        for y in &right {
            if x.index == y.index {
                continue;
            }
            let key = if x.index < y.index {
                (x.index, y.index)
            } else {
                (y.index, x.index)
            };
            if !seen.insert(key) || pair_allowed(prepared, rule, x.index, y.index) {
                continue;
            }
            pairs.push((x.clone(), y.clone()));
        }
    }
    eval_volume_rule(prepared, rule, pairs, [0.0; 3], 1, remaining_pairs, limits)
}

fn eval_move_rule(
    prepared: &Prepared,
    rule: &rules::Rule,
    part: &str,
    remaining_pairs: &mut usize,
    limits: &mut BTreeSet<String>,
) -> Result<Value, String> {
    let moved = expand_rule_target(prepared, part)?;
    if moved.len() != 1 {
        return Err(format!(
            "A move rule moves one solid; {part:?} matches {}.",
            moved.len()
        ));
    }
    let moved = moved.into_iter().next().unwrap();
    let against = expand_rule_target(prepared, rule.against.as_deref().unwrap_or("*"))?;
    let pairs = against
        .into_iter()
        .filter(|t| t.index != moved.index)
        .map(|t| (moved.clone(), t))
        .collect();
    let mut out = eval_volume_rule(
        prepared,
        rule,
        pairs,
        rule.by.unwrap_or_default(),
        rule.steps.unwrap_or(1),
        remaining_pairs,
        limits,
    )?;
    out["moved"] = target_name_json(prepared, &moved);
    out["translation_mm"] = json!(rule.by);
    Ok(out)
}

fn short_val(v: &Value) -> String {
    let text = words::fixed(v.as_f64().unwrap_or(0.0), 3);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn fmt_rule_num(v: &Value) -> String {
    v.as_f64()
        .map_or("unknown".into(), |num| words::fixed(num, 3))
}

fn pair_label(pair: &Value) -> String {
    format!(
        "{} / {}",
        pair["a"]["name"].as_str().unwrap_or("?"),
        pair["b"]["name"].as_str().unwrap_or("?")
    )
}

fn rule_detail(r: &Value) -> String {
    let limit = &r["rule"];
    if let Some(error) = r["error"].as_str() {
        error.to_owned()
    } else if r["status"] == "unknown" {
        let first = &r["unknown"][0];
        format!(
            "{}: {}",
            pair_label(&first["pair"]),
            first["error"].as_str().unwrap_or("Not measured.")
        )
    } else if r["kind"] == "gap" {
        let limits = [("min", &limit["min"]), ("max", &limit["max"])]
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let between = if r["pairs_checked"].as_u64().unwrap_or(0) > 1 {
            format!("{} · ", pair_label(&r["worst"]))
        } else {
            String::new()
        };
        format!("{between}{} mm ({limits})", fmt_rule_num(&r["value"]))
    } else if r["kind"] == "move" {
        let moved = r["moved"]["name"].as_str().unwrap_or("solid");
        let by: Vec<String> = limit["by"]
            .as_array()
            .into_iter()
            .flatten()
            .map(short_val)
            .collect();
        let positions = r["positions"].as_u64().unwrap_or(1);
        let tested = format!(
            "{} along [{}] mm against {} {}",
            if positions == 1 {
                "moved".to_owned()
            } else {
                format!("{positions} steps")
            },
            by.join(", "),
            r["pairs_considered"],
            if r["pairs_considered"] == 1 {
                "solid"
            } else {
                "solids"
            }
        );
        if r["pairs_checked"] == 0 {
            format!(
                "{moved} {tested} · no solids within reach (max {} mm³)",
                limit["max"]
            )
        } else {
            format!(
                "{} {} mm³ (max {}) · {moved} {tested}, {} failing",
                pair_label(&r["worst"]),
                fmt_rule_num(&r["value"]),
                limit["max"],
                r["pairs_failing"]
            )
        }
    } else {
        let pair = if r["worst"].is_null() {
            "No pair within reach".to_owned()
        } else {
            pair_label(&r["worst"])
        };
        format!(
            "{pair} · {} mm³ (max {}), {} of {} pairs failing",
            fmt_rule_num(&r["value"]),
            limit["max"],
            r["pairs_failing"],
            r["pairs_considered"]
        )
    }
}

// ============================================================================
// Declared fits (`[[fit]]` in `bomcad.toml`)
// ============================================================================

fn fit_meant_text(fit: &Fit) -> String {
    let [lo, hi] = fit.meant();
    let meant = if hi.is_finite() {
        format!("{lo} to {hi} mm clearance ({})", fit.kind.name())
    } else {
        format!("{lo} mm clearance or more ({})", fit.kind.name())
    };
    match fit.travel {
        Some(t) => format!("{meant}, free for {t} mm"),
        None => meant,
    }
}

fn fit_side_globs(project: &Project<'_>, side: &[String], scene_rel: &str) -> Vec<String> {
    let mut globs = Vec::new();
    for entry in side {
        if let Some(part) = project.catalog.parts.iter().find(|p| p.id == *entry) {
            let mut found = Vec::new();
            for model in &part.models {
                if normalize_rel(&model.file).as_deref() == Some(scene_rel)
                    || normalize_rel(&model.read).as_deref() == Some(scene_rel)
                {
                    found.extend(model.solids.iter().cloned());
                }
            }
            if found.is_empty() {
                for parent in &project.catalog.parts {
                    let parent_has_scene = parent.models.iter().any(|m| {
                        normalize_rel(&m.file).as_deref() == Some(scene_rel)
                            || normalize_rel(&m.read).as_deref() == Some(scene_rel)
                    });
                    if parent_has_scene {
                        for row in &parent.bom {
                            if row.part == part.id {
                                found.extend(row.solids.iter().cloned());
                            }
                        }
                    }
                }
            }
            if found.is_empty() {
                found.extend(part.aliases.iter().cloned());
            }
            if found.is_empty() {
                found.push(part.id.clone());
            }
            globs.extend(found);
        } else {
            globs.push(entry.clone());
        }
    }
    globs
}

fn fit_side_part_id<'a>(project: &'a Project<'_>, side: &[String]) -> Option<&'a str> {
    if side.len() != 1 {
        return None;
    }
    project
        .catalog
        .parts
        .iter()
        .find(|p| p.id == side[0])
        .map(|p| p.id.as_str())
}

fn fit_kind_to_crate(kind: bomcad_project::FitKind) -> FitKind {
    match kind {
        bomcad_project::FitKind::Fixed => FitKind::Fixed,
        bomcad_project::FitKind::Sliding => FitKind::Sliding,
        bomcad_project::FitKind::Press => FitKind::Press,
        bomcad_project::FitKind::Clear => FitKind::Clear,
    }
}

fn evaluate_fit_checks(
    project: &Project<'_>,
    cfg: &config::Config,
    cache: &mut SceneCache<'_>,
    checks: &mut Vec<Value>,
) {
    if cfg.fits.len() > MAX_FITS {
        cache.limits.insert(format!(
            "Only the first {MAX_FITS} of {} fits are evaluated in browser review; run `bomcad check` locally.",
            cfg.fits.len()
        ));
    }

    for (idx, fit) in cfg.fits.iter().enumerate() {
        let id = format!("fit:{}", fit.id);
        let title = fit.name.as_deref().unwrap_or(&fit.id);
        let meant_text = fit_meant_text(fit);
        if idx >= MAX_FITS {
            checks.push(json!({
                "id": id,
                "kind": "fit",
                "title": title,
                "state": "unmeasured",
                "measured": null,
                "meant": meant_text,
                "reason": format!("Skipped after the browser review limit of {MAX_FITS} fits; run `bomcad check` locally."),
            }));
            continue;
        }

        let scene_rel = fit
            .scene
            .as_deref()
            .and_then(|s| scene_path_for(project, cfg, s))
            .or_else(|| default_scene_rel(project, cfg));
        let Some(scene_rel) = scene_rel else {
            checks.push(json!({
                "id": id,
                "kind": "fit",
                "title": title,
                "state": "unmeasured",
                "measured": null,
                "meant": meant_text,
                "reason": "No scene is configured for this fit.",
            }));
            continue;
        };

        let prepared = match cache.load(&scene_rel, None, None) {
            Ok(p) => p,
            Err(reason) => {
                checks.push(json!({
                    "id": id,
                    "kind": "fit",
                    "title": title,
                    "state": "unmeasured",
                    "measured": null,
                    "meant": meant_text,
                    "reason": reason,
                }));
                continue;
            }
        };

        let names = prepared.names();
        let a_globs = fit_side_globs(project, &fit.a, &scene_rel);
        let b_globs = fit_side_globs(project, &fit.b, &scene_rel);
        let a_idx: Vec<usize> = (0..names.len())
            .filter(|&i| a_globs.iter().any(|g| glob(g, &names[i])))
            .collect();
        let b_idx: Vec<usize> = (0..names.len())
            .filter(|&i| !a_idx.contains(&i) && b_globs.iter().any(|g| glob(g, &names[i])))
            .collect();
        if a_idx.is_empty() || b_idx.is_empty() {
            checks.push(json!({
                "id": id,
                "kind": "fit",
                "title": title,
                "state": "unmeasured",
                "measured": null,
                "meant": meant_text,
                "reason": if a_idx.is_empty() {
                    format!("No solid matched side A ({}).", a_globs.join(", "))
                } else {
                    format!("No solid matched side B ({}).", b_globs.join(", "))
                },
            }));
            continue;
        }
        let around: Vec<usize> = (0..names.len())
            .filter(|i| !a_idx.contains(i) && !b_idx.contains(i))
            .collect();
        let a_label = a_idx
            .iter()
            .map(|&i| names[i].as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let b_label = b_idx
            .iter()
            .map(|&i| names[i].as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let meant = Meant {
            kind: fit_kind_to_crate(fit.kind),
            gap: fit.gap,
            pull: fit.pull,
            travel: fit.travel,
        };

        let mut parts_involved = Vec::new();
        for side in [&fit.a, &fit.b] {
            if let Some(pid) = fit_side_part_id(project, side) {
                parts_involved.push(part_ref_json(project, pid));
            }
        }
        let link = if a_idx.len() == 1 && b_idx.len() == 1 {
            let link_part = fit_side_part_id(project, &fit.a)
                .or_else(|| fit_side_part_id(project, &fit.b))
                .or_else(|| catalog_roots(project).into_iter().next());
            link_part.map(|part_id| {
                json!({
                    "section": "parts",
                    "part": part_id,
                    "mode": "fit",
                    "a": names[a_idx[0]],
                    "b": names[b_idx[0]],
                })
            })
        } else {
            None
        };

        match bomcad_fit::measure(&prepared, &a_idx, &b_idx, &around, &meant, &FitOptions::default())
        {
            Err(e) => {
                checks.push(json!({
                    "id": id,
                    "kind": "fit",
                    "title": title,
                    "state": "unmeasured",
                    "measured": null,
                    "meant": meant_text,
                    "reason": format!("Fit could not be measured: {}", short_error(&e.to_string(), project.root)),
                    "parts": parts_involved,
                    "link": link,
                }));
            }
            Ok(report) => {
                let state = match report.state {
                    FitState::Fits => "pass",
                    FitState::Unmeasured => "unmeasured",
                    FitState::Tight | FitState::Loose | FitState::Cuts => "fail",
                };
                let summary = report.summary_of(&a_label, &b_label);
                let reasons = report.reasons_of(&a_label, &b_label);
                let mut item = json!({
                    "id": id,
                    "kind": "fit",
                    "title": title,
                    "state": state,
                    "verdict": report.state.name(),
                    "measured": summary,
                    "meant": meant_text,
                    "parts": parts_involved,
                    "link": link,
                    "evidence": {
                        "a": a_label,
                        "b": b_label,
                        "fit_kind": fit.kind.name(),
                        "least_mm": report.least.as_ref().map(|l| l.mm),
                        "interference_mm3": report.interference_mm3,
                        "travel_free_mm": report.travel.as_ref().map(|t| t.free_mm),
                        "pull": report.pull.direction,
                        "note": fit.note,
                        "reasons": reasons,
                    },
                });
                if state == "unmeasured" {
                    item["reason"] = json!(reasons.join(" "));
                }
                checks.push(item);
            }
        }
    }
}

// ============================================================================
// Print slice currency checks
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
struct GeomMeasures {
    volume: f64,
    area: f64,
    lo: [f64; 3],
    hi: [f64; 3],
}

impl GeomMeasures {
    fn add(&mut self, other: &GeomMeasures) {
        self.volume += other.volume;
        self.area += other.area;
        for i in 0..3 {
            self.lo[i] = self.lo[i].min(other.lo[i]);
            self.hi[i] = self.hi[i].max(other.hi[i]);
        }
    }

    fn sizes(&self) -> [f64; 3] {
        let mut s = [0, 1, 2].map(|i| self.hi[i] - self.lo[i]);
        s.sort_by(f64::total_cmp);
        s
    }

    fn same(&self, other: &GeomMeasures) -> bool {
        let near = |a: f64, b: f64, floor: f64| {
            (a - b).abs() <= (SLICE_MATCH_REL * a.abs().max(b.abs())).max(floor)
        };
        let closed = self.volume.abs() > 1e-6 && other.volume.abs() > 1e-6;
        let sizes_match = self
            .sizes()
            .iter()
            .zip(other.sizes())
            .all(|(a, b)| near(*a, b, 0.05));
        (!closed || near(self.volume.abs(), other.volume.abs(), 0.01))
            && near(self.area, other.area, 0.01)
            && (closed || sizes_match)
    }

    fn summary(&self) -> String {
        let [a, b, c] = self.sizes();
        let fmt = |v: f64| {
            format!("{v:.3}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        };
        format!(
            "{} mm³, {} mm², {} × {} × {} mm",
            fmt(self.volume.abs()),
            fmt(self.area),
            fmt(a),
            fmt(b),
            fmt(c)
        )
    }
}

fn solid_measures(solid: &bomcad_scene::Solid) -> GeomMeasures {
    let mut m = GeomMeasures {
        lo: [f64::INFINITY; 3],
        hi: [f64::NEG_INFINITY; 3],
        ..GeomMeasures::default()
    };
    for t in 0..solid.triangle_count() {
        let [a, b, c] = solid.triangle(t).map(|p| p.map(f64::from));
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cross = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        m.area += (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt() / 2.0;
        m.volume += (a[0] * (b[1] * c[2] - b[2] * c[1])
            + a[1] * (b[2] * c[0] - b[0] * c[2])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
        for p in [a, b, c] {
            for i in 0..3 {
                m.lo[i] = m.lo[i].min(p[i]);
                m.hi[i] = m.hi[i].max(p[i]);
            }
        }
    }
    m
}

fn scene_measures(scene: &Scene, globs: &[String]) -> Option<GeomMeasures> {
    let mut total: Option<GeomMeasures> = None;
    for solid in scene
        .solids
        .iter()
        .filter(|s| globs.is_empty() || globs.iter().any(|g| glob(g, &s.name)))
    {
        let m = solid_measures(solid);
        match &mut total {
            None => total = Some(m),
            Some(acc) => acc.add(&m),
        }
    }
    total
}

fn evaluate_print_checks(
    project: &Project<'_>,
    cfg: &config::Config,
    cache: &mut SceneCache<'_>,
    checks: &mut Vec<Value>,
) {
    for part in project
        .catalog
        .parts
        .iter()
        .filter(|p| !p.prints.is_empty() && !p.models.is_empty())
    {
        let id = format!("print:{}", part.id);
        let title = format!("{} print", part.name);
        let meant = "Slice matches the current model";
        let print_ref = &part.prints[0];
        let model_ref = &part.models[0];
        let link = json!({ "section": "parts", "part": part.id, "mode": "print" });
        let parts_list = vec![part_ref_json(project, &part.id)];

        let Some(print_rel) = normalize_rel(&print_ref.file) else {
            checks.push(json!({
                "id": id, "kind": "print", "title": title, "state": "unmeasured",
                "measured": null, "meant": meant,
                "reason": "Print path is outside the project.",
                "parts": parts_list, "link": link,
            }));
            continue;
        };
        let Some(print_path) = project_file(project.root, &print_rel, ASSET_LIMIT) else {
            checks.push(json!({
                "id": id, "kind": "print", "title": title, "state": "fail",
                "measured": "Slice file is missing or unreadable",
                "meant": meant,
                "parts": parts_list, "link": link,
                "evidence": {
                    "model": model_ref.file,
                    "slice": print_ref.file,
                    "next": format!("Slice {} and save as {}", model_ref.file, print_ref.file),
                },
            }));
            continue;
        };
        if print_rel.ends_with(".json.gz") {
            checks.push(json!({
                "id": id, "kind": "print", "title": title, "state": "unmeasured",
                "measured": null, "meant": meant,
                "reason": "This is a recorded preview, not a sliced file.",
                "parts": parts_list, "link": link,
            }));
            continue;
        }

        let model_scene = match cache.load(&model_ref.file, model_ref.units, model_ref.up) {
            Ok(p) => p,
            Err(reason) => {
                checks.push(json!({
                    "id": id, "kind": "print", "title": title, "state": "unmeasured",
                    "measured": null, "meant": meant, "reason": reason,
                    "parts": parts_list, "link": link,
                }));
                continue;
            }
        };
        let Some(drawn) = scene_measures(model_scene.scene(), &model_ref.solids) else {
            checks.push(json!({
                "id": id, "kind": "print", "title": title, "state": "unmeasured",
                "measured": null, "meant": meant,
                "reason": "The linked model holds none of this part's solids.",
                "parts": parts_list, "link": link,
            }));
            continue;
        };

        // Read plate stats when available (safe, validated path).
        let plate_summary = PrintFile::open(&print_path)
            .ok()
            .and_then(|pf| pf.read(print_ref.plate).ok())
            .map(|tp| tp.summary);

        // 1. Compare embedded 3MF geometry when the slice carries it.
        if print_rel.to_ascii_lowercase().ends_with(".3mf")
            && let Ok(print_bytes) = fs::read(&print_path)
            && let Ok(carried) =
                bomcad_io::decode(&print_bytes, Format::ThreeMf, &LoadOptions::default(), None)
            && !carried.solids.is_empty()
        {
            let mut objects: Vec<(String, GeomMeasures)> = carried
                .solids
                .iter()
                .map(|s| (s.name.clone(), solid_measures(s)))
                .collect();
            let mut grouped: BTreeMap<String, (GeomMeasures, usize)> = BTreeMap::new();
            for (name, m) in &objects {
                let root_name = name.split('/').next().unwrap_or(name).to_owned();
                let entry = grouped.entry(root_name).or_insert((*m, 0));
                if entry.1 > 0 {
                    entry.0.add(m);
                }
                entry.1 += 1;
            }
            for (name, (m, count)) in grouped {
                if count > 1 {
                    objects.push((name, m));
                }
            }

            if let Some((matched_name, matched_m)) = objects.iter().find(|(_, m)| m.same(&drawn)) {
                let which = if objects.len() > 1 {
                    format!(" as {matched_name}")
                } else {
                    String::new()
                };
                checks.push(json!({
                    "id": id, "kind": "print", "title": title, "state": "pass",
                    "measured": "The slice holds the model as it is now",
                    "meant": meant,
                    "parts": parts_list, "link": link,
                    "evidence": {
                        "said": format!("Matching embedded geometry{which} · {}", matched_m.summary()),
                        "model": model_ref.file,
                        "slice": print_ref.file,
                        "plate": print_ref.plate,
                        "layers": plate_summary.as_ref().map(|s| s.layers),
                        "grams": plate_summary.as_ref().map(|s| s.grams),
                    },
                }));
                continue;
            } else {
                let nearest = objects
                    .iter()
                    .min_by(|a, b| {
                        (a.1.volume.abs() - drawn.volume.abs())
                            .abs()
                            .total_cmp(&(b.1.volume.abs() - drawn.volume.abs()).abs())
                    })
                    .map(|(_, m)| m.summary())
                    .unwrap_or_default();
                checks.push(json!({
                    "id": id, "kind": "print", "title": title, "state": "fail",
                    "measured": "Slice geometry differs from the current model",
                    "meant": meant,
                    "parts": parts_list, "link": link,
                    "evidence": {
                        "said": format!("Model is {}; slice carries {}", drawn.summary(), nearest),
                        "model": model_ref.file,
                        "slice": print_ref.file,
                        "next": format!("Slice {} again and save as {}", model_ref.file, print_ref.file),
                    },
                }));
                continue;
            }
        }

        // 2. Compare toolpath Z height against model sizes (a mismatch proves staleness).
        if let Some(bounds) = plate_summary.as_ref().and_then(|s| s.build_volume.as_ref()) {
            let slice_height = (bounds.max[2] - bounds.min[2]).abs();
            let model_sizes = drawn.sizes();
            let near_any_axis = model_sizes
                .iter()
                .any(|s| (slice_height - s).abs() <= (0.04 * s.max(1.0)).max(0.6));
            if slice_height > 0.1 && !near_any_axis {
                checks.push(json!({
                    "id": id, "kind": "print", "title": title, "state": "fail",
                    "measured": "Toolpath height does not match the current model",
                    "meant": meant,
                    "parts": parts_list, "link": link,
                    "evidence": {
                        "said": format!("Slice height is {:.2} mm; model spans {}", slice_height, drawn.summary()),
                        "model": model_ref.file,
                        "slice": print_ref.file,
                        "next": format!("Slice {} again and save as {}", model_ref.file, print_ref.file),
                    },
                }));
                continue;
            }
        }

        // 3. Fallback to file times only when clearly separated (> 10 min).
        let model_path = normalize_rel(&model_ref.file)
            .and_then(|rel| project_file(project.root, &rel, ASSET_LIMIT));
        if let (Some(print_t), Some(model_t)) = (
            file_mtime_secs(&print_path),
            model_path.as_deref().and_then(file_mtime_secs),
        ) {
            if model_t - print_t > SLICE_SETTLED_SECS {
                checks.push(json!({
                    "id": id, "kind": "print", "title": title, "state": "fail",
                    "measured": "Model was modified after the slice",
                    "meant": meant,
                    "parts": parts_list, "link": link,
                    "evidence": {
                        "said": "The model file is newer than the sliced file.",
                        "model": model_ref.file,
                        "slice": print_ref.file,
                        "next": format!("Slice {} again and save as {}", model_ref.file, print_ref.file),
                    },
                }));
                continue;
            }
        }

        let _ = cfg;
        checks.push(json!({
            "id": id, "kind": "print", "title": title, "state": "unmeasured",
            "measured": null, "meant": meant,
            "reason": "The slice carries no embedded 3MF mesh to prove it matches the current model.",
            "parts": parts_list, "link": link,
            "evidence": {
                "model": model_ref.file,
                "slice": print_ref.file,
                "layers": plate_summary.as_ref().map(|s| s.layers),
                "grams": plate_summary.as_ref().map(|s| s.grams),
            },
        }));
    }
}

// ============================================================================
// BOM Solid Coverage checks
// ============================================================================

fn evaluate_solids_checks(
    project: &Project<'_>,
    _cfg: &config::Config,
    cache: &mut SceneCache<'_>,
    checks: &mut Vec<Value>,
) {
    for part in &project.catalog.parts {
        let Some(model) = part.models.first() else {
            continue;
        };
        if !part.bom.iter().any(|row| !row.solids.is_empty()) {
            continue;
        }
        let id = format!("solids:{}", part.id);
        let title = format!("{} parts list", part.name);
        let meant = "Every solid in the model belongs to a BOM item or group";
        let link = json!({ "section": "parts", "part": part.id });
        let parts_list = vec![part_ref_json(project, &part.id)];

        let solid_names = match read_model_solid_names(project, cache, model) {
            Ok(names) => names,
            Err(reason) => {
                checks.push(json!({
                    "id": id, "kind": "solids", "title": title, "state": "unmeasured",
                    "measured": null, "meant": meant, "reason": reason,
                    "parts": parts_list, "link": link,
                }));
                continue;
            }
        };

        let scoped: Vec<&String> = solid_names
            .iter()
            .filter(|name| {
                model.solids.is_empty() || model.solids.iter().any(|pattern| glob(pattern, name))
            })
            .collect();
        let assigned_globs: Vec<&String> = part
            .bom
            .iter()
            .flat_map(|row| row.solids.iter())
            .chain(model.groups.iter().flat_map(|g| g.solids.iter()))
            .collect();
        let unassigned: Vec<&String> = scoped
            .iter()
            .copied()
            .filter(|name| !assigned_globs.iter().any(|g| glob(g, name)))
            .collect();
        let assigned = scoped.len().saturating_sub(unassigned.len());
        let state = if unassigned.is_empty() { "pass" } else { "fail" };

        checks.push(json!({
            "id": id,
            "kind": "solids",
            "title": title,
            "state": state,
            "measured": format!("{assigned} of {} solids assigned", scoped.len()),
            "meant": meant,
            "parts": parts_list,
            "link": link,
            "evidence": {
                "total_solids": scoped.len(),
                "assigned_solids": assigned,
                "unassigned": unassigned.into_iter().take(50).collect::<Vec<_>>(),
            },
        }));
    }
}

fn read_model_solid_names(
    project: &Project<'_>,
    cache: &mut SceneCache<'_>,
    model: &bomcad_project::Model,
) -> Result<Vec<String>, String> {
    let Some(clean) = normalize_rel(&model.file) else {
        return Err("Model path is not inside the project.".into());
    };
    let target = companion_mesh_rel(&clean)
        .filter(|comp| project_file(project.root, comp, ASSET_LIMIT).is_some())
        .unwrap_or(clean);
    if target.to_ascii_lowercase().ends_with(".mesh") {
        let Some(path) = project_file(project.root, &target, ASSET_LIMIT) else {
            return Err(format!("{target} is missing or outside the project."));
        };
        let file = File::open(&path).map_err(|_| format!("{target} could not be opened."))?;
        if let Some(names) = flat_mesh_names(file) {
            return Ok(names);
        }
        let msg = "Shared .mesh payloads (v4) can reference external assets and are not evaluated in browser review.".to_owned();
        cache.limits.insert(msg.clone());
        return Err(msg);
    }
    let prepared = cache.load(&target, model.units, model.up)?;
    Ok(prepared.names().to_vec())
}

// ============================================================================
// Section 2: Changes (`changes/<id>/entry.md` + before/after image pairs)
// ============================================================================

struct ValidatedChangePair {
    label: String,
    number: Option<u32>,
    caption: Option<String>,
    before_id: Option<String>,
    before_rel: Option<String>,
    after_id: Option<String>,
    after_rel: Option<String>,
}

struct ValidatedChange {
    change: changes::Change,
    pairs: Vec<ValidatedChangePair>,
}

fn leading_number(label: &str) -> Option<u32> {
    label
        .split('-')
        .next()
        .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))?
        .parse()
        .ok()
}

fn listed_views(views: Option<&Value>) -> &[Value] {
    match views {
        Some(Value::Array(items)) => items,
        Some(Value::Object(obj)) => obj
            .get("views")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice),
        _ => &[],
    }
}

fn view_matches_pair(view: &Value, pair: &ValidatedChangePair) -> bool {
    let filename = |rel: &Option<String>| {
        rel.as_deref()
            .map(|p| p.rsplit('/').next().unwrap_or(p).to_owned())
    };
    view.get("name").and_then(Value::as_str) == Some(pair.label.as_str())
        || (pair.number.is_some()
            && view.get("pair").and_then(Value::as_u64) == pair.number.map(u64::from))
        || [("before", &pair.before_rel), ("after", &pair.after_rel)]
            .iter()
            .any(|(key, rel)| {
                filename(rel).is_some_and(|f| view.get(*key).and_then(Value::as_str) == Some(f.as_str()))
            })
}

fn load_validated_changes(
    project: &Project<'_>,
    cfg: &config::Config,
) -> (Vec<ValidatedChange>, Vec<Problem>, Option<String>) {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    let Some(dir_raw) = cfg.changes_dir.as_deref() else {
        return (out, problems, None);
    };
    let Some(changes_dir) = normalize_rel(dir_raw) else {
        problems.push(Problem {
            file: config::FILE.into(),
            line: None,
            key: Some("changes.dir".into()),
            message: format!("{dir_raw:?} is not a valid folder inside the project."),
        });
        return (out, problems, None);
    };
    let Some(abs_dir) = safe_project_dir(project.root, &changes_dir) else {
        return (out, problems, Some(changes_dir));
    };
    let Ok(entries) = fs::read_dir(&abs_dir) else {
        return (out, problems, Some(changes_dir));
    };

    let mut folder_names: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || name.contains('/') || name.contains('\\') {
            continue;
        }
        folder_names.push(name);
    }
    folder_names.sort();

    for id in folder_names.into_iter().take(MAX_CHANGES) {
        let relative = format!("{changes_dir}/{id}");
        let entry_rel = format!("{relative}/entry.md");
        let Some(entry_path) = project_file(project.root, &entry_rel, CONFIG_LIMIT) else {
            continue;
        };
        let text = match fs::read_to_string(&entry_path) {
            Ok(text) => text,
            Err(_) => {
                problems.push(Problem {
                    file: entry_rel,
                    line: None,
                    key: None,
                    message: "Could not read change entry.".into(),
                });
                continue;
            }
        };
        let mut change = match changes::read_entry(&text, &id, &relative, &entry_rel) {
            Ok(change) => change,
            Err(problem) => {
                problems.push(problem);
                continue;
            }
        };

        let views_rel = format!("{relative}/views.json");
        if let Some(views_path) = project_file(project.root, &views_rel, CONFIG_LIMIT) {
            match fs::read_to_string(&views_path)
                .map_err(|_| "could not read views.json".to_owned())
                .and_then(|t| {
                    project_json::parse(&t).map_err(|e| format!("line {}: {}", e.line, e.message))
                }) {
                Ok(node) => change.views = Some(node.to_value()),
                Err(msg) => problems.push(Problem {
                    file: views_rel,
                    line: None,
                    key: None,
                    message: format!("Invalid views.json: {msg}"),
                }),
            }
        }

        let pairs = collect_validated_pairs(project.root, &id, &relative, change.views.as_ref());
        out.push(ValidatedChange { change, pairs });
    }

    out.sort_by(|a, b| {
        b.change
            .date
            .cmp(&a.change.date)
            .then_with(|| b.change.id.cmp(&a.change.id))
    });
    (out, problems, Some(changes_dir))
}

fn collect_validated_pairs(
    root: &Path,
    change_id: &str,
    relative_dir: &str,
    views: Option<&Value>,
) -> Vec<ValidatedChangePair> {
    let Some(abs_dir) = safe_project_dir(root, relative_dir) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&abs_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        names.push(name);
    }
    names.sort();

    let mut pairs: Vec<ValidatedChangePair> = Vec::new();
    for name in names {
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if !CHANGE_IMAGE_EXTS.contains(&ext.to_ascii_lowercase().as_str()) {
            continue;
        }
        let (label, is_after) = match (stem.strip_suffix("-before"), stem.strip_suffix("-after")) {
            (Some(label), _) if !label.is_empty() => (label, false),
            (_, Some(label)) if !label.is_empty() => (label, true),
            _ => continue,
        };
        let rel_path = format!("{relative_dir}/{name}");
        if project_file(root, &rel_path, IMAGE_LIMIT).is_none() {
            continue;
        }
        let at = match pairs.iter().position(|p| p.label == label) {
            Some(at) => at,
            None => {
                pairs.push(ValidatedChangePair {
                    label: label.to_owned(),
                    number: leading_number(label),
                    caption: None,
                    before_id: None,
                    before_rel: None,
                    after_id: None,
                    after_rel: None,
                });
                pairs.len() - 1
            }
        };
        let image_id = format!("{change_id}/{name}");
        if is_after {
            pairs[at].after_id = Some(image_id);
            pairs[at].after_rel = Some(rel_path);
        } else {
            pairs[at].before_id = Some(image_id);
            pairs[at].before_rel = Some(rel_path);
        }
    }

    let listed = listed_views(views);
    let place = |pair: &ValidatedChangePair| listed.iter().position(|v| view_matches_pair(v, pair));
    for pair in &mut pairs {
        pair.caption = place(pair)
            .and_then(|i| listed[i].get("caption"))
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
    }
    pairs.sort_by(|a, b| {
        let key = |p: &ValidatedChangePair| {
            (
                place(p).unwrap_or(usize::MAX),
                p.number.unwrap_or(u32::MAX),
                p.label.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
    pairs
}

fn change_to_json(project: &Project<'_>, item: &ValidatedChange) -> Value {
    let c = &item.change;
    let parts: Vec<Value> = c
        .parts
        .iter()
        .map(|pid| part_ref_json(project, pid))
        .collect();
    let pairs: Vec<Value> = item
        .pairs
        .iter()
        .map(|p| {
            json!({
                "label": p.label,
                "number": p.number,
                "caption": p.caption,
                "before_id": p.before_id,
                "after_id": p.after_id,
                "before_url": p.before_id.as_deref().map(|id| format!("/api/engineering/review?section=change-image&id={}", encode_query_value(id))),
                "after_url": p.after_id.as_deref().map(|id| format!("/api/engineering/review?section=change-image&id={}", encode_query_value(id))),
            })
        })
        .collect();
    json!({
        "id": c.id,
        "title": c.title,
        "date": c.date,
        "commit": c.commit,
        "parts": parts,
        "body": c.body,
        "more": Value::Object(c.more.clone()),
        "pairs": pairs,
    })
}

fn review_changes(project: &Project<'_>, only_id: Option<&str>) -> Reply {
    let (items, problems, changes_dir) = load_validated_changes(project, &project.config);

    if let Some(target_id) = only_id {
        let found = items
            .iter()
            .find(|item| item.change.id == target_id)
            .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "Change not found in this project."))?;
        return Ok(ok_json(json!({
            "project": project.name,
            "section": "changes",
            "changes_dir": changes_dir,
            "change": change_to_json(project, found),
            "problems": problems.iter().map(problem_json).collect::<Vec<_>>(),
        }))?
        .into_response());
    }

    let changes_json: Vec<Value> = items.iter().map(|i| change_to_json(project, i)).collect();
    Ok(ok_json(json!({
        "project": project.name,
        "section": "changes",
        "changes_dir": changes_dir,
        "changes": changes_json,
        "problems": problems.iter().map(problem_json).collect::<Vec<_>>(),
    }))?
    .into_response())
}

fn serve_change_image(project: &Project<'_>, image_id: Option<&str>) -> Reply {
    let Some(wanted) = image_id else {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Specify an image id for change-image.",
        ));
    };
    let (items, _, _) = load_validated_changes(project, &project.config);
    let rel = items
        .iter()
        .flat_map(|item| item.pairs.iter())
        .find_map(|pair| {
            if pair.before_id.as_deref() == Some(wanted) {
                pair.before_rel.as_deref()
            } else if pair.after_id.as_deref() == Some(wanted) {
                pair.after_rel.as_deref()
            } else {
                None
            }
        })
        .ok_or_else(|| {
            err_json(
                StatusCode::NOT_FOUND,
                "Change image not found in this project.",
            )
        })?;

    let path = project_file(project.root, rel, IMAGE_LIMIT).ok_or_else(|| {
        err_json(
            StatusCode::NOT_FOUND,
            "Change image is unavailable inside this project.",
        )
    })?;
    let bytes = fs::read(&path).map_err(|_| {
        err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Could not read the change image.",
        )
    })?;
    let content_type = sniff_image_mime(rel, &bytes).ok_or_else(|| {
        err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Change image did not match a supported image format.",
        )
    })?;

    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
        ],
        bytes,
    )
        .into_response())
}

fn sniff_image_mime(rel: &str, bytes: &[u8]) -> Option<&'static str> {
    let ext = rel.rsplit_once('.')?.1.to_ascii_lowercase();
    match ext.as_str() {
        "png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        "jpg" | "jpeg" if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) => Some("image/jpeg"),
        "webp" if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" => {
            Some("image/webp")
        }
        _ => None,
    }
}

// ============================================================================
// Section 3: Guides (validated PDF discovery, metadata & secure PDF serving)
// ============================================================================

struct ValidatedGuide {
    id: String,
    rel_path: String,
    filename: String,
    title: String,
    summary: Option<String>,
    section: String,
    parts: Vec<String>,
    pages: Option<u32>,
    size_bytes: u64,
    modified: Option<f64>,
    more: serde_json::Map<String, Value>,
}

fn walk_project_pdfs(
    root: &Path,
    rel_prefix: &str,
    depth: usize,
    seen_files: &mut usize,
    out: &mut Vec<String>,
) {
    if depth > MAX_WALK_DEPTH || *seen_files >= MAX_WALK_FILES {
        return;
    }
    let dir = if rel_prefix.is_empty() {
        root.to_path_buf()
    } else {
        let Some(d) = safe_project_dir(root, rel_prefix) else {
            return;
        };
        d
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<(String, bool)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if ft.is_dir() {
            if walk::SKIPPED.contains(&name.as_str()) {
                continue;
            }
            items.push((name, true));
        } else if ft.is_file() {
            *seen_files += 1;
            if *seen_files > MAX_WALK_FILES {
                return;
            }
            if name.to_ascii_lowercase().ends_with(".pdf") {
                items.push((name, false));
            }
        }
    }
    items.sort();
    for (name, is_dir) in items {
        let rel = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        if is_dir {
            walk_project_pdfs(root, &rel, depth + 1, seen_files, out);
        } else {
            out.push(rel);
        }
    }
}

fn count_pdf_pages(bytes: &[u8]) -> Option<u32> {
    let mut count = 0u32;
    let mut at = 0usize;
    while at < bytes.len() {
        let Some(pos) = bytes[at..].windows(5).position(|w| w == b"/Type") else {
            break;
        };
        let mut i = at + pos + 5;
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if bytes.get(i..).is_some_and(|rest| rest.starts_with(b"/Page"))
            && !bytes.get(i + 5).is_some_and(u8::is_ascii_alphanumeric)
        {
            count = count.saturating_add(1);
        }
        at = i;
    }
    (count > 0).then_some(count)
}

fn guide_shelf(project_name: &str, rel: &str) -> String {
    let segments: Vec<&str> = rel.split('/').collect();
    if segments.len() <= 1 {
        project_name.to_owned()
    } else {
        let dirs = &segments[..segments.len() - 1];
        dirs[..dirs.len().min(2)].join("/")
    }
}

fn load_validated_guides(
    project: &Project<'_>,
    cfg: &config::Config,
) -> (Vec<ValidatedGuide>, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut files: BTreeMap<String, Option<String>> = BTreeMap::new();

    if let Some(include_opt) = cfg.guides_include.as_ref() {
        let mut discovered = Vec::new();
        let mut seen = 0usize;
        walk_project_pdfs(project.root, "", 0, &mut seen, &mut discovered);

        let files_include = cfg
            .files
            .as_ref()
            .map(|f| f.include.as_slice())
            .unwrap_or(&[]);
        let files_exclude = cfg
            .files
            .as_ref()
            .map(|f| f.exclude.as_slice())
            .unwrap_or(&[]);

        for rel in discovered {
            if !files_include.is_empty()
                && !files_include.iter().any(|pat| glob_match_path(pat, &rel))
            {
                continue;
            }
            if files_exclude.iter().any(|pat| glob_match_path(pat, &rel)) {
                continue;
            }
            let matched = match include_opt {
                Some(patterns) => patterns.iter().any(|pat| glob_match_path(pat, &rel)),
                None => true,
            };
            if matched && project_file(project.root, &rel, PDF_LIMIT).is_some() {
                files.insert(rel, None);
            }
        }
    }

    for part in &project.catalog.parts {
        for doc in &part.documents {
            if !doc.file.to_ascii_lowercase().ends_with(".pdf") {
                continue;
            }
            if let Some(rel) = normalize_rel(&doc.file)
                && project_file(project.root, &rel, PDF_LIMIT).is_some()
            {
                files.entry(rel).or_insert_with(|| Some(doc.title.clone()));
            }
        }
    }

    let mut used_ids: BTreeSet<String> = BTreeSet::new();
    let mut guides = Vec::new();

    for (rel, fallback_title) in files.into_iter().take(MAX_GUIDES) {
        let Some(pdf_path) = project_file(project.root, &rel, PDF_LIMIT) else {
            continue;
        };
        let Ok(bytes) = fs::read(&pdf_path) else {
            problems.push(Problem {
                file: rel,
                line: None,
                key: None,
                message: "Could not read guide PDF.".into(),
            });
            continue;
        };
        if !bytes.starts_with(b"%PDF-") {
            problems.push(Problem {
                file: rel,
                line: None,
                key: None,
                message: "File has a .pdf extension but does not start with a valid %PDF header."
                    .into(),
            });
            continue;
        }

        let filename = rel.rsplit('/').next().unwrap_or(&rel).to_owned();
        let mut title = fallback_title.unwrap_or_else(|| walk::stem(&rel).to_owned());
        let mut summary = None;
        let mut parts: Vec<String> = project
            .catalog
            .parts
            .iter()
            .filter(|p| {
                p.documents
                    .iter()
                    .any(|d| normalize_rel(&d.file).as_deref() == Some(rel.as_str()))
            })
            .map(|p| p.id.clone())
            .collect();
        let mut more = serde_json::Map::new();

        let facts_rel = format!("{rel}.json");
        if let Some(facts_path) = project_file(project.root, &facts_rel, CONFIG_LIMIT) {
            match fs::read_to_string(&facts_path)
                .map_err(|_| (None, "could not read guide metadata".to_owned()))
                .and_then(|t| {
                    project_json::parse(&t).map_err(|e| (Some(e.line), e.message))
                }) {
                Ok(node) => {
                    if let Some(obj) = node.as_object() {
                        more = obj
                            .iter()
                            .filter(|(k, _)| !["title", "summary", "parts"].contains(&k.as_str()))
                            .map(|(k, v)| (k.clone(), v.to_value()))
                            .collect();
                    }
                    if let Some(t) = node.get("title").and_then(|v| v.as_str())
                        && !t.trim().is_empty()
                    {
                        title = t.to_owned();
                    }
                    summary = node
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned);
                    for entry in node
                        .get("parts")
                        .and_then(|v| v.as_array())
                        .unwrap_or_default()
                    {
                        match entry.as_str() {
                            Some(pid) if project.catalog.parts.iter().any(|p| p.id == pid) => {
                                if !parts.iter().any(|existing| existing == pid) {
                                    parts.push(pid.to_owned());
                                }
                            }
                            _ => problems.push(Problem {
                                file: facts_rel.clone(),
                                line: Some(entry.line),
                                key: Some("parts".into()),
                                message: format!("{} is not a part in the catalog.", entry.to_value()),
                            }),
                        }
                    }
                }
                Err((line, message)) => problems.push(Problem {
                    file: facts_rel,
                    line,
                    key: None,
                    message: format!("Invalid guide metadata JSON: {message}"),
                }),
            }
        }

        let base_id = slug(rel.strip_suffix(".pdf").or_else(|| rel.strip_suffix(".PDF")).unwrap_or(&rel));
        let mut unique_id = base_id.clone();
        let mut suffix = 2usize;
        while !used_ids.insert(unique_id.clone()) {
            unique_id = format!("{base_id}-{suffix}");
            suffix += 1;
        }

        guides.push(ValidatedGuide {
            id: unique_id,
            rel_path: rel.clone(),
            filename,
            title,
            summary,
            section: guide_shelf(&project.name, &rel),
            parts,
            pages: count_pdf_pages(&bytes),
            size_bytes: file_size_bytes(&pdf_path).unwrap_or(bytes.len() as u64),
            modified: file_mtime_secs(&pdf_path),
            more,
        });
    }

    (guides, problems)
}

fn guide_to_json(project: &Project<'_>, guide: &ValidatedGuide) -> Value {
    let parts: Vec<Value> = guide
        .parts
        .iter()
        .map(|pid| part_ref_json(project, pid))
        .collect();
    json!({
        "id": guide.id,
        "title": guide.title,
        "summary": guide.summary,
        "section": guide.section,
        "filename": guide.filename,
        "pages": guide.pages,
        "size_bytes": guide.size_bytes,
        "modified": guide.modified,
        "parts": parts,
        "more": Value::Object(guide.more.clone()),
        "pdf_url": format!("/api/engineering/review?section=guide-pdf&id={}", encode_query_value(&guide.id)),
    })
}

fn review_guides(project: &Project<'_>, only_id: Option<&str>) -> Reply {
    let (guides, problems) = load_validated_guides(project, &project.config);

    if let Some(target_id) = only_id {
        let found = guides
            .iter()
            .find(|g| g.id == target_id)
            .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "Guide not found in this project."))?;
        return Ok(ok_json(json!({
            "project": project.name,
            "section": "guides",
            "guide": guide_to_json(project, found),
            "problems": problems.iter().map(problem_json).collect::<Vec<_>>(),
        }))?
        .into_response());
    }

    let guides_json: Vec<Value> = guides.iter().map(|g| guide_to_json(project, g)).collect();
    Ok(ok_json(json!({
        "project": project.name,
        "section": "guides",
        "guides": guides_json,
        "problems": problems.iter().map(problem_json).collect::<Vec<_>>(),
    }))?
    .into_response())
}

fn serve_guide_pdf(project: &Project<'_>, guide_id: Option<&str>) -> Reply {
    let Some(wanted) = guide_id else {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Specify a guide id to read a PDF.",
        ));
    };
    let (guides, _) = load_validated_guides(project, &project.config);
    let guide = guides
        .iter()
        .find(|g| g.id == wanted)
        .ok_or_else(|| err_json(StatusCode::NOT_FOUND, "Guide not found in this project."))?;

    let path = project_file(project.root, &guide.rel_path, PDF_LIMIT).ok_or_else(|| {
        err_json(
            StatusCode::NOT_FOUND,
            "Guide PDF is unavailable inside this project.",
        )
    })?;
    let bytes = fs::read(&path).map_err(|_| {
        err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Could not read the guide PDF.",
        )
    })?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Guide file is not a valid PDF document.",
        ));
    }

    let safe_name = sanitize_pdf_filename(&guide.filename);
    let disposition = HeaderValue::from_str(&format!("inline; filename=\"{safe_name}\""))
        .unwrap_or_else(|_| HeaderValue::from_static("inline; filename=\"guide.pdf\""));

    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/pdf")),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
            (header::CONTENT_DISPOSITION, disposition),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src 'none'; frame-ancestors 'self'"),
            ),
        ],
        bytes,
    )
        .into_response())
}

fn sanitize_pdf_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "guide.pdf".into()
    } else if trimmed.to_ascii_lowercase().ends_with(".pdf") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.pdf")
    }
}

fn encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
