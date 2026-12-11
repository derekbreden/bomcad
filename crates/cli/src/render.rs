//! Pictures through the service: `bomcad render`, the `bomcad_render` tool and the
//! pictures of failed rules. The daemon keeps one renderer warm, so its device, pipelines and
//! last scenes outlive a single call.
use crate::{Invocation, ask, daemon::Client, project::SceneSpec, with_scene};
use anyhow::{Context, Result, bail};
use bomcad_render::{cli::RenderArgs, job::Job};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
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
    for job in jobs {
        let job = anchored(job, &context.start);
        match draw(client, &spec, &job, false) {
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
                "{}: {e:#}",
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
        let outcome = serde_json::from_value::<Job>(job)
            .context("picture job")
            .and_then(|job| draw(client, spec, &job, false));
        drawn.push(match outcome {
            Ok(_) => json!({"rule": rule["name"], "png": out}),
            Err(e) => json!({"rule": rule["name"], "error": format!("{e:#}")}),
        });
    }
    json!(drawn)
}

pub fn mcp_tool() -> (&'static str, &'static str, Value, Vec<&'static str>) {
    let names =
        |what: &str| json!({"type": "array", "items": {"type": "string"}, "description": what});
    (
        "render",
        "Draw the scene to a PNG on the GPU and return its path with a report of what was drawn. Names take * globs. \
         Without `out` the picture goes to a temporary file.",
        json!({
            "out": {"type": "string", "description": "Where the PNG goes"},
            "view": {"type": "string", "description": "right, left, front, back, top, bottom or iso (+Z up, -Y front)"},
            "look": {"type": "boolean", "description": "Framed on the solid set, a hue per body, legend, labels, grid and scale bar"},
            "only": names("Bodies drawn solid; the rest are ghosted"),
            "xray": names("Bodies drawn faint with their edges; * is everything"),
            "highlight": names("Bodies drawn in amber"),
            "near": {"type": "string", "description": "A body and every body whose box comes within `within` mm of it"},
            "within": {"type": "number", "description": "Reach of `near` in mm (default 25)"},
            "size": {"type": "string", "description": "WxH in pixels"},
            "job": {"type": "object", "description": "Any other render keys, spelled as bomcad render's flags"}
        }),
        vec![],
    )
}

pub fn mcp_call(
    client: &Client,
    spec: &SceneSpec,
    arguments: &serde_json::Map<String, Value>,
) -> Result<Value> {
    let mut job = arguments.get("job").cloned().unwrap_or(json!({}));
    let object = job.as_object_mut().context("job must be an object")?;
    for (key, value) in arguments {
        if key != "job" {
            object.insert(key.clone(), value.clone());
        }
    }
    let out = match object.get("out").and_then(Value::as_str) {
        Some(out) => PathBuf::from(out),
        None => {
            let dir = crate::daemon::runtime_dir().join("renders");
            std::fs::create_dir_all(&dir)?;
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            dir.join(format!("render-{stamp}.png"))
        }
    };
    anyhow::ensure!(out.is_absolute(), "out must be an absolute path");
    object.insert("out".into(), json!(out));
    let job: Job = serde_json::from_value(job).context("render job")?;
    let report = draw(client, spec, &job, false)?;
    let text = report["text"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    Ok(
        json!({"content": [{"type": "text", "text": format!("{}\n{text}", out.display())}],
        "structuredContent": {"png": out, "report": report}, "isError": false}),
    )
}
