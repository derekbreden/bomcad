//! Pictures through the service: `bomcad render` and the pictures of failed rules. The daemon
//! keeps one renderer warm, so its device, pipelines and last scenes outlive a single call.
use crate::{Invocation, ask, daemon::Client, project::SceneSpec, with_scene};
use anyhow::{Result, bail};
use bomcad_render::{cli::RenderArgs, job::Job};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::Instant,
};

/// A job whose PNG path is absolute, since the daemon does not share the caller's directory.
fn anchored(mut job: Job, start: &Path) -> Job {
    if let Some(out) = &job.out {
        job.out = Some(start.join(out));
    }
    job
}

/// Draw one job through the service.
fn draw(client: &Client, spec: &SceneSpec, job: &Job, list: bool) -> Result<Value> {
    let request = with_scene(
        spec,
        json!({"op": if list { "list" } else { "render" }, "job": job}),
    );
    let response = ask(client, spec, &request)?;
    if response["ok"] != true {
        bail!(
            "{}",
            response["error"].as_str().unwrap_or("the renderer failed")
        );
    }
    Ok(response["result"].clone())
}

/// Draw every job through the service in one request, so the file is read once: each job's
/// report, or why it failed.
fn draw_all(client: &Client, spec: &SceneSpec, jobs: &[Job]) -> Result<Vec<Result<Value, String>>> {
    let response = ask(client, spec, &with_scene(spec, json!({"op": "render", "jobs": jobs})))?;
    if response["ok"] != true {
        bail!("{}", response["error"].as_str().unwrap_or("the renderer failed"));
    }
    Ok(response["result"]["reports"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|report| match report["error"].as_str() {
            Some(e) => Err(e.replace(&*spec.path.to_string_lossy(), &spec.shown)),
            None => Ok(report.clone()),
        })
        .collect())
}

/// `bomcad render`: every picture the flags and `--jobs` ask for, through the service.
pub fn command(
    client: &Client,
    context: &Invocation,
    args: &RenderArgs,
    started: Instant,
) -> Result<Value> {
    let elapsed = || started.elapsed().as_secs_f64() * 1000.0;
    if !args.twin.is_empty() {
        let mut twin = args.clone();
        twin.twin = args.twin.iter().map(|p| context.start.join(p)).collect();
        let scene = std::sync::Arc::new(bomcad_scene::Scene {
            digest: String::new(),
            format: bomcad_scene::Format::Payload,
            units: bomcad_scene::Units::Millimetre,
            up: bomcad_scene::Up::Z,
            solids: vec![],
            meta: Value::Null,
        });
        return Ok(
            json!({"ok": true, "elapsed_ms": elapsed(), "result": bomcad_render::cli::run(&scene, &twin)?}),
        );
    }
    let spec = context.spec()?;
    let jobs = args.jobs()?;
    if args.list {
        let job = jobs.first().cloned().unwrap_or_default();
        return Ok(
            json!({"ok": true, "elapsed_ms": elapsed(), "result": draw(client, &spec, &job, true)?}),
        );
    }
    let (mut reports, mut text, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    let mut digest = Value::Null;
    let jobs: Vec<Job> = jobs.into_iter().map(|job| anchored(job, &context.start)).collect();
    for (job, drawn) in jobs.iter().zip(draw_all(client, &spec, &jobs)?) {
        match drawn {
            Ok(mut report) => {
                digest = report["digest"].clone();
                text.extend(report["text"].as_array().cloned().unwrap_or_default());
                if let Some(object) = report.as_object_mut() {
                    for key in ["scene", "load_ms", "resident"] {
                        object.remove(key);
                    }
                }
                reports.push(report);
            }
            Err(e) => failed.push(format!(
                "{}: {e}",
                job.out
                    .as_deref()
                    .map_or("picture".into(), |p| p.display().to_string())
            )),
        }
    }
    if !failed.is_empty() {
        bail!(
            "{} of {} pictures failed: {}",
            failed.len(),
            failed.len() + reports.len(),
            failed.join("; ")
        );
    }
    Ok(
        json!({"ok": true, "elapsed_ms": elapsed(), "result": {"scene": spec.shown, "digest": digest, "text": text, "reports": reports}}),
    )
}

fn slug(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    out.trim_matches('-').chars().take(60).collect()
}

/// One PNG per failed rule: the two solids of its worst pair drawn solid and labelled, the
/// rest ghosted, the measurement in the legend.
pub fn pictures(client: &Client, spec: &SceneSpec, result: &Value, dir: &Path) -> Value {
    if let Err(e) = std::fs::create_dir_all(dir) {
        return json!({"error": format!("creating {}: {e}", dir.display())});
    }
    let mut drawn = Vec::new();
    let mut jobs = Vec::new();
    for (i, rule) in result["rules"].as_array().into_iter().flatten().enumerate() {
        if rule["status"] != "fail" {
            continue;
        }
        let worst = &rule["worst"];
        let names: Vec<String> = ["a", "b"]
            .iter()
            .filter_map(|k| worst[k]["name"].as_str())
            .map(|n| n.split_once("::").map_or(n, |(body, _)| body).to_owned())
            .collect();
        let out = dir.join(format!(
            "{:02}-{}.png",
            i + 1,
            slug(rule["name"].as_str().unwrap_or("rule"))
        ));
        let caption = bomcad_service::rules::detail(rule);
        let mut job = json!({"out": out, "title": rule["name"], "look": true, "only": names, "context": "ghost",
            "caption": [caption]});
        if let ([a, b], Some("gap")) = (&names[..], rule["kind"].as_str()) {
            job["gap"] = json!([format!("{a},{b}")]);
        }
        match serde_json::from_value::<Job>(job) {
            Ok(job) => jobs.push((rule["name"].clone(), out, job)),
            Err(e) => drawn.push(json!({"rule": rule["name"], "error": format!("picture job: {e}")})),
        }
    }
    if jobs.is_empty() {
        return json!(drawn);
    }
    let only: Vec<Job> = jobs.iter().map(|(_, _, job)| job.clone()).collect();
    match draw_all(client, spec, &only) {
        Ok(outcomes) => {
            for ((rule, out, _), outcome) in jobs.into_iter().zip(outcomes) {
                drawn.push(match outcome {
                    Ok(_) => json!({"rule": rule, "png": out}),
                    Err(e) => json!({"rule": rule, "error": e}),
                });
            }
        }
        Err(e) => drawn.extend(jobs.into_iter().map(|(rule, _, _)| json!({"rule": rule, "error": format!("{e:#}")}))),
    }
    json!(drawn)
}
