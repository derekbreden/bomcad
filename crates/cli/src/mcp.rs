//! The tools over MCP: newline-delimited JSON-RPC on stdin and stdout. Nothing else is written
//! to stdout. Geometry stays in the shared daemon (or in this process with `--no-daemon`).
use crate::{Invocation, daemon::Client, project, with_scene};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
};

fn vector(what: &str) -> Value {
    json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": what})
}

fn text(what: &str) -> Value {
    json!({"type": "string", "description": what})
}

const SELECTOR: &str = "A solid's name (case-insensitive; an exact name beats a partial one), #index, or body::feature";

fn tools() -> Vec<Value> {
    let mut definitions = vec![
        (
            "where",
            "Find solids by name or #index. Returns each one's world bounds and size in mm, colour, and triangle and face counts. An empty pattern lists every solid.",
            json!({"pattern": text("Part of a name, an exact name, #index, or body::feature")}),
            vec![],
        ),
        (
            "around",
            "List the solids whose solid clearance to a part is at most `within` mm, nearest first, with the closest points of each.",
            json!({"part": text(SELECTOR), "within": {"type": "number", "minimum": 0, "description": "Clearance in mm"}}),
            vec!["part", "within"],
        ),
        (
            "features",
            "List named construction features (body::feature): what made them and their world bounds in mm.",
            json!({"pattern": text("Part of a feature or body name; empty lists all")}),
            vec![],
        ),
        (
            "gap",
            "Measure two solids: the shortest distance between their surfaces in mm with the closest point on each, and their solid clearance (0 when one is inside the other or they intersect). A value that cannot be measured is null and listed under unknown.",
            json!({"a": text(SELECTOR), "b": text(SELECTOR)}),
            vec!["a", "b"],
        ),
        (
            "overlap",
            "Intersection volume of two solids in mm³, a solid inside another included. null (listed under unknown) when a solid is not closed.",
            json!({"a": text(SELECTOR), "b": text(SELECTOR)}),
            vec!["a", "b"],
        ),
        (
            "move",
            "Try moving a part by a translation in mm, changing nothing, and list every solid it would then intersect with the volume in mm³.",
            json!({"part": text(SELECTOR), "by": vector("Translation [x, y, z] in mm"),
                "against": text("Test only against this solid"),
                "min_volume": {"type": "number", "minimum": 0, "default": 1e-6, "description": "Smallest intersection reported, in mm³"}}),
            vec!["part", "by"],
        ),
        (
            "section",
            "Cut a part with the plane normal·point = offset and return the triangle segments in mm, each with its face.",
            json!({"part": text(SELECTOR), "normal": vector("Plane normal [x, y, z]"), "offset": {"type": "number", "description": "Plane offset in mm along the normal"}}),
            vec!["part", "normal", "offset"],
        ),
        (
            "ray",
            "Cast a ray and return the nearest surface hit: distance in mm, point, normal, the solid, triangle and face.",
            json!({"origin": vector("Start [x, y, z] in mm"), "direction": vector("Direction [x, y, z]; need not be unit length"),
                "part": text("Test only this solid or feature"),
                "max_distance": {"type": "number", "exclusiveMinimum": 0, "description": "Farthest hit in mm"}}),
            vec!["origin", "direction"],
        ),
    ];
    definitions.push(crate::render::mcp_tool());
    definitions
        .drain(..)
        .map(|(name, description, mut props, required)| {
            props["scene"] = text("Scene alias from bomcad.toml, or a path to a CAD export (default: the project's scene)");
            props["root"] = text("Absolute directory to find bomcad.toml from and read relative paths against");
            json!({"name": format!("bomcad_{name}"), "description": description,
                "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false},
                "annotations": {"readOnlyHint": name != "render", "openWorldHint": false}})
        })
        .collect()
}

fn instructions() -> String {
    "Geometry instruments over CAD exports: names and world bounds, gaps, overlaps, trial \
     moves, sections and rays, in mm and mm³, world frame +Z up. Each reply names the digest \
     of the file it measured. Without `scene` a call measures the default scene of the \
     bomcad.toml found from the directory this server started in; `root` searches from \
     another directory."
        .to_owned()
}

fn call(client: &Client, context: &Invocation, params: &Value) -> Result<Value> {
    let name = params["name"].as_str().context("missing tool name")?;
    let op = name
        .strip_prefix("bomcad_")
        .with_context(|| format!("unknown tool {name}"))?;
    let known = [
        "where", "around", "features", "gap", "overlap", "move", "section", "ray",
    ];
    if !known.contains(&op) && op != "render" {
        bail!("unknown tool {name}");
    }
    let mut arguments = params.get("arguments").cloned().unwrap_or(json!({}));
    let arguments = arguments
        .as_object_mut()
        .context("arguments must be an object")?;
    let take =
        |arguments: &mut serde_json::Map<String, Value>, key: &str| -> Result<Option<String>> {
            arguments
                .remove(key)
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .with_context(|| format!("{key} must be a string"))
                })
                .transpose()
        };
    let root = take(arguments, "root")?.map(PathBuf::from);
    let scene = take(arguments, "scene")?;
    let start = match root {
        Some(root) => {
            anyhow::ensure!(root.is_absolute(), "root must be an absolute path");
            root
        }
        None => context.start.clone(),
    };
    let spec = project::resolve(
        scene.as_deref().or(context.scene.as_deref()),
        &start,
        context.units.as_deref(),
        context.up.as_deref(),
    )?;
    if op == "render" {
        return crate::render::mcp_call(client, &spec, arguments);
    }
    arguments.insert("op".into(), json!(op));
    let request = with_scene(&spec, Value::Object(arguments.clone()));
    let result = crate::ask(client, &spec, &request)?;
    Ok(
        json!({"content": [{"type": "text", "text": serde_json::to_string(&result)?}],
        "structuredContent": result, "isError": result["ok"] != true}),
    )
}

pub fn serve(client: &Client, context: &Invocation) -> Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                writeln!(
                    output,
                    "{}",
                    json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})
                )?;
                output.flush()?;
                continue;
            }
        };
        let Some(id) = message.get("id") else {
            continue;
        };
        let response = match message["method"].as_str() {
            Some("initialize") => Ok(json!({"protocolVersion": "2024-11-05", "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "bomcad", "version": env!("CARGO_PKG_VERSION")}, "instructions": instructions()})),
            Some("ping") => Ok(json!({})),
            Some("tools/list") => Ok(json!({"tools": tools()})),
            Some("tools/call") => Ok(call(client, context, &message["params"])
                .unwrap_or_else(|e| json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true}))),
            _ => Err(json!({"code": -32601, "message": "method not found"})),
        };
        let response = match response {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        };
        writeln!(output, "{response}")?;
        output.flush()?;
    }
    Ok(())
}
