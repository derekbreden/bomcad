//! A View (a link as a JSON object, `crates/link/LINKS.md`) read as the job a stage draws, and
//! written back from it. The model keys of a View are `bomcad render`'s flags, so a stage and
//! `bomcad render` draw the same picture of the same View.

use crate::job::{Job, preset};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

/// The View keys a stage reads into its job, in the order a link writes them.
pub const KEYS: [&str; 15] =
    ["view", "cam", "up", "target", "distance", "span", "only", "hide", "xray", "ghost", "highlight", "select", "section", "clip", "edges"];

/// A number, or the plain decimal text of one.
fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `edges`: `1` or `0`, as a number, a boolean or text.
fn flag(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        _ => number(v).map(|n| n != 0.0),
    }
}

/// The job a View describes for a stage: its camera, the role of each solid, its cuts. Keys a
/// stage does not draw from (`name`, `in`, `layer`, ...) are left to whoever reads them.
pub fn job_of(view: &Value) -> Result<Job> {
    let Value::Object(keys) = view else { anyhow::bail!("a View is a JSON object, not {view}") };
    let mut job = Map::new();
    for (key, value) in keys {
        match key.as_str() {
            "view" => {
                if let Some(name) = value.as_str().filter(|n| preset(n).is_some()) {
                    job.insert("view".into(), json!(name));
                }
            }
            "cam" | "up" | "target" | "only" | "hide" | "xray" | "ghost" | "highlight" | "select" | "section" | "clip" => {
                if !value.is_null() {
                    job.insert(key.clone(), value.clone());
                }
            }
            "distance" | "span" => {
                let n = number(value).with_context(|| format!("View key `{key}`: want a number of millimetres, not {value}"))?;
                job.insert(key.clone(), json!(n));
            }
            "edges" => {
                let on = flag(value).with_context(|| format!("View key `edges`: want 1 or 0, not {value}"))?;
                job.insert("edges".into(), json!(on));
            }
            _ => {}
        }
    }
    let job: Job = serde_json::from_value(Value::Object(job)).context("reading the View's model keys")?;
    job.check()?;
    Ok(job)
}

/// The picks a View lights: its `pick` lines, one text each.
pub fn picks_of(view: &Value) -> Vec<String> {
    match view.get("pick") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

/// `v` rounded to `places` decimals, as a link writes numbers.
fn round(v: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    let r = (v * f).round() / f;
    if r == 0.0 { 0.0 } else { r }
}

fn point(p: [f64; 3], places: i32) -> Value {
    json!(p.map(|v| round(v, places)))
}

/// `base` (the View as it was shown, every key kept) with the stage's camera, roles, cuts and
/// picks written over it.
pub fn view_of(base: &Value, job: &Job, picks: &[String]) -> Value {
    let mut out = match base {
        Value::Object(o) => o.clone(),
        _ => Map::new(),
    };
    if out.get("view").and_then(Value::as_str).is_some_and(|v| preset(v).is_some()) {
        out.remove("view");
    }
    for key in &KEYS[1..] {
        out.remove(*key);
    }
    out.remove("pick");
    if let Some(c) = job.cam {
        out.insert("cam".into(), point(c.0, 4));
    }
    if let Some(u) = job.up.filter(|u| u.0 != [0.0, 0.0, 1.0]) {
        out.insert("up".into(), point(u.0, 4));
    }
    if let Some(t) = job.target {
        out.insert("target".into(), point(t.0, 3));
    }
    if let Some(d) = job.distance {
        out.insert("distance".into(), json!(round(d, 3)));
    }
    if let Some(s) = job.span {
        out.insert("span".into(), json!(round(s, 3)));
    }
    for (key, list) in [
        ("only", &job.only),
        ("hide", &job.hide),
        ("xray", &job.xray),
        ("ghost", &job.ghost),
        ("highlight", &job.highlight),
        ("select", &job.select),
    ] {
        if !list.is_empty() {
            out.insert(key.into(), json!(list));
        }
    }
    if let Some(s) = &job.section {
        let text = |v: [f64; 3], places: i32| v.map(|x| round(x, places).to_string()).join(",");
        out.insert("section".into(), json!(format!("{}:{}", text(s.at, 3), text(s.normal, 4))));
    }
    if !job.clip.is_empty() {
        let clips: Vec<String> = job.clip.iter().map(|c| format!("{}:{},{}", c.axis, round(c.lo, 3), round(c.hi, 3))).collect();
        out.insert("clip".into(), if clips.len() == 1 { json!(clips[0]) } else { json!(clips) });
    }
    if job.edges {
        out.insert("edges".into(), json!(1));
    }
    if !picks.is_empty() {
        out.insert("pick".into(), json!(picks));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_reads_as_a_job_and_writes_back_with_its_other_keys() {
        let view = json!({
            "view": "3d", "name": "bracket", "in": "/projects/demo",
            "cam": [1, -1, 0.6], "target": "10,20,30", "distance": 250,
            "hide": ["motor"], "xray": "cover,screw_*", "section": "0,15,0:1,0,0", "edges": "1",
            "pick": "click: x=1.000 y=2.000 z=3.000", "layer": 4,
        });
        let job = job_of(&view).unwrap();
        assert_eq!(job.cam.unwrap().0, [1.0, -1.0, 0.6]);
        assert_eq!(job.target.unwrap().0, [10.0, 20.0, 30.0]);
        assert_eq!(job.distance, Some(250.0));
        assert_eq!(job.xray, ["cover", "screw_*"]);
        assert_eq!(job.section.as_ref().unwrap().normal, [1.0, 0.0, 0.0]);
        assert!(job.edges && job.view.is_none(), "`3d` is the view kind, not a named camera");
        let back = view_of(&view, &job, &picks_of(&view));
        assert_eq!(back["name"], "bracket");
        assert_eq!(back["layer"], 4);
        assert_eq!(back["view"], "3d");
        assert_eq!(back["section"], "0,15,0:1,0,0");
        assert_eq!(back["hide"], json!(["motor"]));
        assert_eq!(back["pick"], json!(["click: x=1.000 y=2.000 z=3.000"]));
        assert_eq!(job_of(&back).unwrap().xray, job.xray);
    }

    #[test]
    fn a_named_camera_is_read_and_a_bad_number_refused() {
        assert_eq!(job_of(&json!({"view": "top"})).unwrap().view.as_deref(), Some("top"));
        assert!(job_of(&json!({"distance": "far"})).is_err());
        assert!(job_of(&json!({"section": "nonsense"})).is_err());
    }
}
