//! Interactive 3D MCP App tools (`view_3d`, `open_model_file`, `viewer_bytes`) and their
//! `ui://` HTML resources.

use crate::{
    Out, Tools,
    place::{Model, Place, text},
};
use bomcad_io::LoadOptions;
use bomcad_mcp::{Resource, ResourceContent, ToolResult};
use bomcad_scene::{Format, Units, Up};
use serde_json::{Map, Value, json};
use std::path::Path;

pub const PANEL_URI: &str = "ui://bomcad/viewer.html";
pub const FILE_URI: &str = "ui://bomcad/file-viewer.html";
pub const MIME: &str = "text/html;profile=mcp-app";

/// Maximum raw geometry payload sent to the inline MCP App iframe (matches host resource caps).
const MAX_VIEWER_BYTES: usize = 10 * 1024 * 1024;

const BUNDLED_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/viewer.html"));

fn html_for(surface: &str) -> String {
    let base = std::env::var("BOMCAD_VIEWER_HTML")
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_else(|| BUNDLED_HTML.to_owned());
    if surface == "file" {
        base.replacen("data-surface=\"panel\"", "data-surface=\"file\"", 1)
    } else {
        base
    }
}

pub(crate) fn resources() -> Vec<Resource> {
    let ui_meta = json!({ "ui": { "prefersBorder": false } });
    vec![
        Resource::new(PANEL_URI, "Bomcad 3D viewer", MIME)
            .title("Bomcad 3D")
            .description("Interactive 3D CAD viewer with pick mode and Bomcad handoff.")
            .meta(ui_meta.clone()),
        Resource::new(FILE_URI, "Bomcad 3D file viewer", MIME)
            .title("Bomcad 3D File Viewer")
            .description("Custom file viewer for .mesh, .glb, and .stl CAD files.")
            .meta(ui_meta),
    ]
}

pub(crate) fn read_resource(uri: &str) -> Option<ResourceContent> {
    let surface = match uri {
        PANEL_URI => "panel",
        FILE_URI => "file",
        _ => return None,
    };
    Some(ResourceContent::Text {
        text: html_for(surface),
        mime_type: MIME.to_owned(),
        meta: Some(json!({ "ui": { "prefersBorder": false } })),
    })
}

fn parse_up(value: Option<&str>) -> Option<Up> {
    match value {
        Some("y") => Some(Up::Y),
        Some("z") => Some(Up::Z),
        _ => None,
    }
}

fn resolve_target(tools: &Tools, arguments: &Map<String, Value>) -> Out<(Place, Model)> {
    let place = tools.place(arguments)?;
    let model = match &place {
        Place::Project(opened) => tools.model(opened, text(arguments, "model"))?,
        Place::Scene { model, .. } => {
            if text(arguments, "model").is_some() {
                return Err(ToolResult::error(
                    "model goes with project, not scene",
                    "Pass project with model, or pass scene alone.",
                ));
            }
            model.clone()
        }
    };
    Ok((place, model))
}

fn view_link(place: &Place, model: &Model, arguments: &Map<String, Value>) -> Out<String> {
    let mut view = json!({ "view": "3d", "name": model.name });
    for key in ["only", "xray", "highlight"] {
        if let Some(value) = arguments.get(key) {
            view[key] = value.clone();
        }
    }
    place.link(&view)
}

fn relative_file(place: &Place, path: &Path) -> String {
    path.strip_prefix(place.root())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
}

fn is_supported_flat_mesh(bytes: &[u8]) -> bool {
    let Some(head_len) = bytes.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize) else {
        return false;
    };
    let Some(head) = bytes.get(4..4 + head_len) else {
        return false;
    };
    serde_json::from_slice::<Value>(head)
        .ok()
        .and_then(|v| v.get("v")?.as_u64())
        .is_some_and(|v| v == 2 || v == 3)
}

/// `view_3d`: opens or updates the interactive 3D side panel. Empty input returns a clean
/// starter state so manual side-panel launches work.
pub(crate) fn view_3d(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    if text(arguments, "project").is_none() && text(arguments, "scene").is_none() {
        return Ok(ToolResult::Json(json!({
            "empty": true,
            "message": "Call view_3d with a project or model, or drop a .mesh, .glb, or .stl file here.",
        })));
    }
    let (place, model) = resolve_target(tools, arguments)?;
    let options = LoadOptions {
        units: model.units.as_deref().and_then(Units::parse),
        up: parse_up(model.up.as_deref()),
    };
    let outline = bomcad_io::outline(&model.path, &options).map_err(|e| {
        ToolResult::error(
            format!("cannot open {}: {e:#}", relative_file(&place, &model.path)),
            "Check that the file exists and is a model bomcad reads (.mesh, .glb, .stl, .step, .3mf, .obj).",
        )
    })?;
    let link = view_link(&place, &model, arguments)?;
    let rel_file = relative_file(&place, &model.path);
    let title = model
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| model.name.clone());

    let mut fetch = Map::new();
    for key in ["project", "scene", "model", "units", "up"] {
        if let Some(v) = arguments.get(key) {
            fetch.insert(key.to_owned(), v.clone());
        }
    }
    let mut view_opts = Map::new();
    for key in ["find", "view", "highlight", "xray", "only"] {
        if let Some(v) = arguments.get(key) {
            view_opts.insert(key.to_owned(), v.clone());
        }
    }

    Ok(ToolResult::Json(json!({
        "title": title,
        "name": model.name,
        "file": rel_file,
        "format": outline.format.name(),
        "solids": outline.names,
        "link": link,
        "fetch": Value::Object(fetch),
        "options": Value::Object(view_opts),
    })))
}

/// `open_model_file`: host-invoked custom file viewer entrypoint for `.mesh`, `.glb`, and `.stl`.
pub(crate) fn open_model_file(arguments: &Map<String, Value>) -> Out<ToolResult> {
    let file = arguments.get("file").cloned().unwrap_or(Value::Null);
    Ok(ToolResult::Json(json!({ "file": file })))
}

/// `viewer_bytes`: app-only helper returning base64 geometry bytes for `<bomcad-viewer>`.
pub(crate) fn viewer_bytes(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let (place, model) = resolve_target(tools, arguments)?;
    let rel_file = relative_file(&place, &model.path);
    let file_name = model
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel_file.clone());
    let link = view_link(&place, &model, arguments)?;

    let format = bomcad_io::format_of(&model.path).ok_or_else(|| {
        ToolResult::error(
            format!("{rel_file} is not a model format bomcad reads"),
            "Open a .mesh, .glb, .stl, .step, .stp, .3mf, or .obj file.",
        )
    })?;
    let has_overrides = model.units.is_some() || model.up.is_some();

    let (bytes, payload_name, payload_format) = if matches!(format, Format::Payload | Format::Glb | Format::Stl) && !has_overrides {
        let meta = std::fs::metadata(&model.path).map_err(|e| {
            ToolResult::error(format!("cannot read {rel_file}: {e}"), "Check that the file exists and is readable.")
        })?;
        if meta.len() as usize > MAX_VIEWER_BYTES && format != Format::Payload {
            return Err(too_large(&rel_file, meta.len() as usize, &link));
        }
        let raw = std::fs::read(&model.path).map_err(|e| {
            ToolResult::error(format!("cannot read {rel_file}: {e}"), "Check that the file exists and is readable.")
        })?;
        if format == Format::Payload && !is_supported_flat_mesh(&raw) {
            encode_flat(&model, &rel_file, &link)?
        } else if raw.len() > MAX_VIEWER_BYTES {
            return Err(too_large(&rel_file, raw.len(), &link));
        } else {
            (raw, file_name.clone(), format.name())
        }
    } else {
        encode_flat(&model, &rel_file, &link)?
    };

    Ok(ToolResult::Json(json!({
        "file": rel_file,
        "name": payload_name,
        "format": payload_format,
        "bytes": bytes.len(),
        "link": link,
        "blob": bomcad_mcp::encode_base64(&bytes),
    })))
}

fn encode_flat(model: &Model, rel_file: &str, link: &str) -> Out<(Vec<u8>, String, &'static str)> {
    let options = LoadOptions {
        units: model.units.as_deref().and_then(Units::parse),
        up: parse_up(model.up.as_deref()),
    };
    let scene = bomcad_io::load(&model.path, &options).map_err(|e| {
        ToolResult::error(
            format!("cannot read {rel_file}: {e:#}"),
            "Check that the file is valid or open it in Bomcad for Mac.",
        )
    })?;
    let flat = bomcad_io::write_payload(&scene).map_err(|e| {
        ToolResult::error(
            format!("cannot encode {rel_file} for the inline viewer: {e:#}"),
            format!("Open it in Bomcad for Mac instead: {link}"),
        )
    })?;
    if flat.len() > MAX_VIEWER_BYTES {
        return Err(too_large(rel_file, flat.len(), link));
    }
    let stem = model
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".to_owned());
    Ok((flat, format!("{stem}.mesh"), "mesh"))
}

fn too_large(rel_file: &str, size: usize, link: &str) -> ToolResult {
    let mb = size as f64 / (1024.0 * 1024.0);
    ToolResult::error(
        format!("{rel_file} is {mb:.1} MiB, above the inline 3D viewer's 10 MiB limit"),
        format!("Open it in Bomcad for Mac for full native performance: {link}"),
    )
}
