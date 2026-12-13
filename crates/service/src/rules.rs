//! Rules as code: clearances, interferences and trial moves measured against a scene.
//!
//! Each rule ends `pass`, `fail` or `unknown`. `unknown` means it could not be measured: a
//! selector matched nothing, or a solid is not closed so its clearance or volume is unknown.
use anyhow::{Result, ensure};
use bomcad_project::{glob, rules::Rule};
use bomcad_query::{Prepared, geometry, matches, one};
use serde_json::{Value, json};
use std::sync::Arc;

fn is_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// One thing a selector names: a solid, or a feature of one.
#[derive(Clone)]
struct Target {
    index: usize,
    selector: String,
}

/// What a selector names. A glob names every matching solid; anything else names exactly one
/// solid or feature, as the query commands read it.
fn expand(prepared: &Prepared, pattern: &str) -> Result<Vec<Target>> {
    let scene = prepared.scene();
    if is_glob(pattern) {
        ensure!(
            !pattern.contains("::"),
            "a glob selects solids, not features: {pattern:?}"
        );
        let found: Vec<_> = scene
            .solids
            .iter()
            .enumerate()
            .filter(|(_, s)| glob(pattern, &s.name))
            .map(|(i, _)| Target {
                index: i,
                selector: format!("#{i}"),
            })
            .collect();
        ensure!(!found.is_empty(), "no solid matches {pattern:?}");
        return Ok(found);
    }
    let body = pattern.split_once("::").map_or(pattern, |(b, _)| b);
    let index = one(scene, body)?;
    let selector = match pattern.split_once("::") {
        Some((_, feature)) => format!("#{index}::{feature}"),
        None => format!("#{index}"),
    };
    Ok(vec![Target { index, selector }])
}

fn allowed(prepared: &Prepared, rule: &Rule, a: usize, b: usize) -> bool {
    let names = &prepared.scene().solids;
    let (a, b) = (&names[a].name, &names[b].name);
    let hit = |p: &str, n: &str| {
        if is_glob(p) {
            glob(p, n)
        } else {
            matches(prepared.scene(), p)
                .iter()
                .any(|&i| names[i].name == *n)
        }
    };
    rule.allow
        .iter()
        .any(|[x, y]| (hit(x, a) && hit(y, b)) || (hit(x, b) && hit(y, a)))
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

fn name_of(prepared: &Prepared, target: &Target) -> Value {
    let name = &prepared.scene().solids[target.index].name;
    match target.selector.split_once("::") {
        Some((_, feature)) => {
            json!({"id": format!("{name}::{feature}"), "name": format!("{name}::{feature}"), "body_id": format!("#{}", target.index)})
        }
        None => json!({"id": target.selector, "name": name}),
    }
}

/// A volume within the boolean's contact residue is a touch, not penetration.
fn penetration(volume: f64) -> f64 {
    if volume <= geometry::CONTACT_RESIDUE_MM3 {
        0.0
    } else {
        volume
    }
}

const LISTED: usize = 20;

/// The most pairs a rule's line names; the rest are counted.
const SAID: usize = 5;

/// A measured value meets its limit within this much (mm or mm³): a mesh gives a gap designed
/// as exactly 1 mm as 0.9999999999999991 mm.
pub const TOLERANCE: f64 = 1e-6;

fn gap_rule(prepared: &Prepared, rule: &Rule, [a, b]: &[String; 2]) -> Result<Value> {
    let (left, right) = (expand(prepared, a)?, expand(prepared, b)?);
    let mut worst: Option<(f64, Value)> = None;
    let mut failing = 0;
    let mut unknown = Vec::new();
    let mut checked = 0;
    let many = left.len() * right.len() > 1;
    let fails = |v: f64| {
        rule.min.is_some_and(|m| v < m - TOLERANCE) || rule.max.is_some_and(|m| v > m + TOLERANCE)
    };
    for x in &left {
        for y in &right {
            if x.index == y.index && x.selector == y.selector {
                continue;
            }
            // Among many pairs, boxes already farther apart than `min` pass without measuring.
            if let (true, None, Some(min), Some(bx), Some(by)) = (
                many,
                rule.max,
                rule.min,
                prepared.bounds(x.index),
                prepared.bounds(y.index),
            ) {
                if box_distance(bx, by, [0.0; 3]) >= min {
                    continue;
                }
            }
            checked += 1;
            let measured = prepared
                .select(&x.selector)
                .and_then(|m| Ok((m, prepared.select(&y.selector)?)))
                .and_then(|(m, n)| geometry::gap(&m, &n, [0.0; 3]));
            let pair = json!({"a": name_of(prepared, x), "b": name_of(prepared, y)});
            let gap = match measured {
                Ok(gap) => gap,
                Err(e) => {
                    unknown.push(json!({"pair": pair, "error": format!("{e:#}")}));
                    continue;
                }
            };
            let (value, measure) = match (gap.clearance_mm, gap.surface_only) {
                (Some(c), _) => (c, "clearance_mm"),
                (None, true) => (gap.surface_distance_mm, "surface_distance_mm"),
                (None, false) => {
                    unknown.push(json!({"pair": pair, "error": gap.volume_error.unwrap_or_else(|| "clearance is unknown".into())}));
                    continue;
                }
            };
            if fails(value) {
                failing += 1;
            }
            let worse = match &worst {
                None => true,
                Some((w, _)) => {
                    if rule.min.is_some() {
                        value < *w
                    } else {
                        value > *w
                    }
                }
            };
            if worse {
                worst = Some((
                    value,
                    json!({"a": pair["a"], "b": pair["b"], "measure": measure, "value": value,
                    "surface_distance_mm": gap.surface_distance_mm, "point_a": gap.point_a, "point_b": gap.point_b}),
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
    Ok(
        json!({"value": worst.as_ref().map(|w| w.0), "unit": "mm", "worst": worst.map(|w| w.1),
        "pairs_checked": checked, "pairs_failing": failing, "unknown": unknown.into_iter().take(LISTED).collect::<Vec<_>>(),
        "status": status}),
    )
}

fn volume_rule(
    prepared: &Prepared,
    rule: &Rule,
    pairs: Vec<(Target, Target)>,
    by: [f64; 3],
    steps: u32,
) -> Value {
    let max = rule.max.unwrap_or(0.0);
    let considered = pairs.len();
    let mut found = Vec::new();
    let mut unknown = Vec::new();
    let mut checked = 0;
    let mut worst: f64 = 0.0;
    let mut worst_pair = Value::Null;
    for (x, y) in pairs {
        let pair = json!({"a": name_of(prepared, &x), "b": name_of(prepared, &y)});
        let mut volume: f64 = 0.0;
        let mut at = [0.0; 3];
        let mut error = None;
        let mut tested = false;
        for step in 1..=steps {
            let f = step as f64 / steps as f64;
            let shift = by.map(|v| v * f);
            if let (Some(bx), Some(byy)) = (prepared.bounds(x.index), prepared.bounds(y.index)) {
                if box_distance(bx, byy, shift) > 0.0 {
                    continue;
                }
            }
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
                Ok(_) => (),
                Err(e) => {
                    error = Some(format!("{e:#}"));
                    break;
                }
            }
        }
        if !tested {
            continue;
        }
        checked += 1;
        if let Some(error) = error {
            unknown.push(json!({"pair": pair, "error": error}));
            continue;
        }
        if worst_pair.is_null() || volume > worst {
            worst = volume;
            worst_pair =
                json!({"a": pair["a"], "b": pair["b"], "volume_mm3": volume, "translation_mm": at});
        }
        if volume > max + TOLERANCE {
            found.push(
                json!({"a": pair["a"], "b": pair["b"], "volume_mm3": volume, "translation_mm": at}),
            );
        }
    }
    found.sort_by(|a, b| {
        b["volume_mm3"]
            .as_f64()
            .unwrap()
            .total_cmp(&a["volume_mm3"].as_f64().unwrap())
    });
    let status = if !found.is_empty() {
        "fail"
    } else if !unknown.is_empty() {
        "unknown"
    } else {
        "pass"
    };
    json!({"value": if unknown.is_empty() || !found.is_empty() { Some(worst) } else { None }, "unit": "mm3",
        "pairs_considered": considered, "positions": steps, "pairs_checked": checked, "pairs_failing": found.len(), "worst": worst_pair,
        "worst_pairs": found.into_iter().take(LISTED).collect::<Vec<_>>(),
        "unknown": unknown.into_iter().take(LISTED).collect::<Vec<_>>(), "status": status})
}

fn overlap_rule(prepared: &Prepared, rule: &Rule, [a, b]: &[String; 2]) -> Result<Value> {
    let (left, right) = (expand(prepared, a)?, expand(prepared, b)?);
    let mut seen = std::collections::BTreeSet::new();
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
            if !seen.insert(key) || allowed(prepared, rule, x.index, y.index) {
                continue;
            }
            pairs.push((x.clone(), y.clone()));
        }
    }
    Ok(volume_rule(prepared, rule, pairs, [0.0; 3], 1))
}

fn move_rule(prepared: &Prepared, rule: &Rule, part: &str) -> Result<Value> {
    let moved = expand(prepared, part)?;
    ensure!(
        moved.len() == 1,
        "a move rule moves one solid; {part:?} matches {}",
        moved.len()
    );
    let moved = moved.into_iter().next().unwrap();
    let against = expand(prepared, rule.against.as_deref().unwrap_or("*"))?;
    let pairs = against
        .into_iter()
        .filter(|t| t.index != moved.index)
        .map(|t| (moved.clone(), t))
        .collect();
    let mut out = volume_rule(
        prepared,
        rule,
        pairs,
        rule.by.unwrap_or_default(),
        rule.steps.unwrap_or(1),
    );
    out["moved"] = name_of(prepared, &moved);
    out["translation_mm"] = json!(rule.by);
    Ok(out)
}

/// Run every rule against one prepared scene.
pub fn evaluate(prepared: &Arc<Prepared>, rules: &[Rule]) -> Value {
    let mut results = Vec::new();
    let mut counts = [0usize; 3];
    for rule in rules {
        let measured = match (&rule.gap, &rule.overlap, &rule.moved) {
            (Some(pair), _, _) => gap_rule(prepared, rule, pair),
            (_, Some(pair), _) => overlap_rule(prepared, rule, pair),
            (_, _, Some(part)) => move_rule(prepared, rule, part),
            _ => Err(anyhow::anyhow!(
                "a rule needs exactly one of gap, overlap or move"
            )),
        };
        let mut row = match measured {
            Ok(row) => row,
            Err(e) => json!({"status": "unknown", "value": null, "error": format!("{e:#}")}),
        };
        row["name"] = json!(rule.name);
        row["kind"] = json!(rule.kind());
        row["rule"] = json!(rule);
        match row["status"].as_str() {
            Some("pass") => counts[0] += 1,
            Some("fail") => counts[1] += 1,
            _ => counts[2] += 1,
        }
        results.push(row);
    }
    json!({"digest": prepared.scene().digest, "tolerance": TOLERANCE, "passed": counts[0], "failed": counts[1], "unknown": counts[2], "rules": results})
}

/// A number as a rule writes it: no trailing zeros.
fn short(v: &Value) -> String {
    let text = bomcad_query::words::fixed(v.as_f64().unwrap_or(0.0), 3);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn number(v: &Value) -> String {
    v.as_f64().map_or("unknown".into(), |v| bomcad_query::words::fixed(v, 3))
}

fn pair_text(pair: &Value) -> String {
    format!(
        "{} ∩ {}",
        pair["a"]["name"].as_str().unwrap_or("?"),
        pair["b"]["name"].as_str().unwrap_or("?")
    )
}

/// The pairs that cut in, worst first: the first few with their volumes, then how many more.
fn listed(r: &Value, cutting: &[Value]) -> String {
    let mut said: Vec<String> = cutting.iter().take(SAID).map(|p| format!("{} {} mm³", pair_text(p), number(&p["volume_mm3"]))).collect();
    let more = r["pairs_failing"].as_u64().unwrap_or(cutting.len() as u64).saturating_sub(said.len() as u64);
    if more > 0 {
        said.push(format!("and {more} more"));
    }
    said.join(", ")
}

/// One line per rule for a person, then a summary line.
pub fn text(result: &Value, scene: &str) -> String {
    let rules = result["rules"].as_array().cloned().unwrap_or_default();
    let width = rules
        .iter()
        .filter_map(|r| r["name"].as_str())
        .map(|n| n.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for r in &rules {
        let status = r["status"].as_str().unwrap_or("unknown").to_uppercase();
        let name = r["name"].as_str().unwrap_or("");
        out += &format!("{status:<8} {name:<width$}   {}\n", detail(r));
    }
    let digest = result["digest"].as_str().unwrap_or("");
    out += &format!(
        "{} passed, {} failed, {} unknown · scene {scene} {} · exit {}\n",
        result["passed"],
        result["failed"],
        result["unknown"],
        &digest[..digest.len().min(12)],
        exit_code(result)
    );
    out
}

/// What a rule measured, in one line.
pub fn detail(r: &Value) -> String {
    let limit = &r["rule"];
    if let Some(error) = r["error"].as_str() {
        error.to_owned()
    } else if r["status"] == "unknown" {
        let first = &r["unknown"][0];
        format!(
            "{}: {}",
            pair_text(&first["pair"]),
            first["error"].as_str().unwrap_or("not measured")
        )
    } else if r["kind"] == "gap" {
        let limits = [("min", &limit["min"]), ("max", &limit["max"])]
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let between = if r["pairs_checked"].as_u64().unwrap_or(0) > 1 {
            format!("{}  ", pair_text(&r["worst"]))
        } else {
            String::new()
        };
        format!("{between}{} mm ({limits})", number(&r["value"]))
    } else if r["kind"] == "move" {
        let moved = r["moved"]["name"].as_str().unwrap_or("the solid");
        let by: Vec<String> = limit["by"].as_array().into_iter().flatten().map(|v| short(v)).collect();
        let positions = r["positions"].as_u64().unwrap_or(1);
        let tested = format!(
            "{} along {} mm against {} {}",
            if positions == 1 { "moved".to_owned() } else { format!("at {positions} positions") },
            by.join(" "),
            r["pairs_considered"],
            if r["pairs_considered"] == 1 { "solid" } else { "solids" }
        );
        if r["pairs_checked"] == 0 {
            format!("{moved} {tested}: none came within reach, so nothing is cut into (max {} mm³)", limit["max"])
        } else {
            let cutting = r["worst_pairs"].as_array().cloned().unwrap_or_default();
            let worst = if cutting.len() > 1 {
                listed(r, &cutting)
            } else {
                format!("{} {} mm³", pair_text(&r["worst"]), number(&r["value"]))
            };
            format!(
                "{worst} (max {}): {moved} {tested}, {} came within reach, {} cut in",
                limit["max"],
                r["pairs_checked"],
                r["pairs_failing"]
            )
        }
    } else {
        let cutting = r["worst_pairs"].as_array().cloned().unwrap_or_default();
        let pair = if r["worst"].is_null() { "no pair touches".to_owned() } else { pair_text(&r["worst"]) };
        if cutting.len() > 1 {
            return format!(
                "{} (max {}): {} of the {} pairs whose boxes touch cut in, of {} pairs named",
                listed(r, &cutting),
                limit["max"],
                r["pairs_failing"],
                r["pairs_checked"],
                r["pairs_considered"]
            );
        }
        format!(
            "{pair} {} mm³ (max {}), {} of the {} pairs whose boxes touch cut in, of {} pairs named",
            number(&r["value"]),
            limit["max"],
            r["pairs_failing"],
            r["pairs_checked"],
            r["pairs_considered"]
        )
    }
}

/// The exit status a check result earns: 0 all passed, 1 a rule failed, 3 a rule was unknown.
pub fn exit_code(result: &Value) -> i32 {
    if result["failed"].as_u64().unwrap_or(0) > 0 {
        1
    } else if result["unknown"].as_u64().unwrap_or(0) > 0 {
        3
    } else {
        0
    }
}
