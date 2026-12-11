//! Reading a pick the person pasted: what it names on the model, and the link that lights it.

use crate::place::{Model, Opened, Place, text};
use crate::{Out, Tools, failed};
use bomcad_io::LoadOptions;
use bomcad_mcp::ToolResult;
use bomcad_pick::read::DEFAULT_RADIUS;
use serde_json::{Map, Value, json};
use std::path::Path;

fn up(name: Option<&str>) -> Option<bomcad_scene::Up> {
    match name {
        Some("y") => Some(bomcad_scene::Up::Y),
        Some("z") => Some(bomcad_scene::Up::Z),
        _ => None,
    }
}

/// The model a pick's `file:` line names: a file from the root, or a path inside it.
fn named_file(tools: &Tools, opened: &Opened, file: &str) -> Out<Model> {
    let from_root = match Path::new(file).strip_prefix(&opened.root) {
        Ok(rest) => rest.to_string_lossy().into_owned(),
        Err(_) if Path::new(file).is_absolute() => {
            return Err(ToolResult::error(
                format!("the pick's file line names {file}, which is outside the project"),
                "Pass scene with that file, or model with a part or file of this project.",
            ));
        }
        Err(_) => file.to_owned(),
    };
    tools.model(opened, Some(&from_root)).map_err(|_| {
        ToolResult::error(
            format!("the pick's file line names {from_root}, which this project does not have"),
            "Pass model (a part id or a model file from the root) to read the picks against; the parts tool lists them.",
        )
    })
}

pub(crate) fn tool(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let pasted = text(arguments, "text").unwrap_or_default();
    let parsed = bomcad_pick::parse_lines(pasted).map_err(|e| {
        ToolResult::error(
            format!("the pick text cannot be read: {e:#}"),
            "Pass the text exactly as the person pasted it, every line; reference with topic picks gives the grammar.",
        )
    })?;
    let place = tools.place(arguments)?;
    let model = match &place {
        Place::Project(opened) => {
            if arguments.contains_key("units") || arguments.contains_key("up") {
                return Err(ToolResult::error(
                    "units and up go with scene",
                    "A project's files say their units in bomcad.toml; leave units and up out.",
                ));
            }
            match (text(arguments, "model"), &parsed.file) {
                (Some(name), _) => tools.model(opened, Some(name))?,
                (None, Some(file)) => named_file(tools, opened, file)?,
                (None, None) => tools.model(opened, None)?,
            }
        }
        Place::Scene { model, .. } => {
            if arguments.contains_key("model") {
                return Err(ToolResult::error("model goes with project", "With scene, the file is the model; leave model out."));
            }
            model.clone()
        }
    };
    tools.folders.check(&model.path).map_err(|next| ToolResult::error(format!("bomcad cannot read {}.", model.path.display()), next))?;
    let options = LoadOptions { units: model.units.as_deref().and_then(bomcad_scene::Units::parse), up: up(model.up.as_deref()) };
    let scene = bomcad_io::load(&model.path, &options)
        .map_err(|e| failed(bomcad_service::Failure::new("unreadable", format!("{e:#}"))))?;
    let radius = arguments.get("radius").and_then(Value::as_f64).unwrap_or(DEFAULT_RADIUS);
    let report = bomcad_pick::read(&scene, None, pasted, &bomcad_pick::Options { radius }).map_err(|e| {
        ToolResult::error(
            format!("the picks cannot be read on {}: {e:#}", model.name),
            "Check the model is the one the person picked on (pass model or scene), or ask them to pick again.",
        )
    })?;
    let mut out = serde_json::to_value(&report).unwrap_or(Value::Null);
    out["model"] = json!(model.name);
    let lines: Vec<&str> = parsed.lines.iter().filter(|l| l.pick.locates()).map(|l| l.text.as_str()).collect();
    let mut view = json!({ "view": "3d", "name": model.name });
    if !lines.is_empty() {
        view["pick"] = json!(lines);
    }
    out["link"] = json!(place.link(&view)?);
    Ok(ToolResult::Json(place.relative(out)))
}
