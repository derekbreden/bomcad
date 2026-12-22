//! Secure asset serving for `asset.get` over the encrypted remote tunnel.
//!
//! Serves the laptop-hosted PWA bundle (`/app/*`) and open-project CAD assets
//! (`/api/scene`, `/api/render`, `/api/thumb`, `/api/guide`, `/api/change-pic`)
//! with strict open-project path containment and optional gzip compression.

use crate::{
    api::{ApiError, OpenProjects, ensure_contained},
    crypto::sha256_hex,
    relay::percent_decode,
};
use bomcad_io::LoadOptions;
use bomcad_render::model::Stage;
use bomcad_scene::Format;
use bomcad_service::Service;
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::OsStr,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

const BUNDLED_BOOT_JSON: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/remote_dist/boot.json"));
const BUNDLED_REMOTE_CSS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/remote_dist/remote.css"));
const BUNDLED_REMOTE_JS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/remote_dist/remote.js"));
const BUNDLED_EDGES_WORKER_JS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/remote_dist/edges-worker.js"));

/// Result of resolving one `asset.get` request.
pub struct AssetResponse {
    pub content_type: &'static str,
    pub encoding: &'static str,
    pub bytes: Vec<u8>,
    pub etag: String,
    pub activity_detail: Option<String>,
}

/// Fetches one asset for `path`, compressing with gzip when `accept_gzip` is true and beneficial.
/// Designed to run on a blocking thread.
pub fn fetch(
    service: &Service,
    stage: &Arc<Stage>,
    open_projects: &OpenProjects,
    path: &str,
    accept_gzip: bool,
) -> std::result::Result<AssetResponse, ApiError> {
    let (route, query_str) = match path.split_once('?') {
        Some((r, q)) => (r, Some(q)),
        None => (path, None),
    };
    let query = parse_query(query_str);

    match route {
        "/app/boot.json" => serve_bundle_file("boot.json", BUNDLED_BOOT_JSON, "application/json; charset=utf-8", accept_gzip),
        "/app/remote.css" => serve_bundle_file("remote.css", BUNDLED_REMOTE_CSS, "text/css; charset=utf-8", accept_gzip),
        "/app/remote.js" => serve_bundle_file("remote.js", BUNDLED_REMOTE_JS, "text/javascript; charset=utf-8", accept_gzip),
        "/app/edges-worker.js" => serve_bundle_file("edges-worker.js", BUNDLED_EDGES_WORKER_JS, "text/javascript; charset=utf-8", accept_gzip),
        "/api/scene" => fetch_scene(service, open_projects, &query, accept_gzip),
        "/api/render" => fetch_render(service, stage, open_projects, &query),
        "/api/thumb" => fetch_thumb(service, open_projects, &query),
        "/api/guide" => fetch_guide(service, open_projects, &query, accept_gzip),
        "/api/change-pic" => fetch_change_pic(service, open_projects, &query),
        _ => Err(ApiError::new("not_found", format!("Unknown asset path {route:?}"))),
    }
}

fn serve_bundle_file(
    filename: &str,
    bundled: &'static [u8],
    content_type: &'static str,
    accept_gzip: bool,
) -> std::result::Result<AssetResponse, ApiError> {
    let raw = std::env::var("BOMCAD_REMOTE_DIST")
        .ok()
        .map(PathBuf::from)
        .and_then(|dir| {
            let candidate = dir.join(filename);
            candidate.is_file().then(|| std::fs::read(candidate).ok()).flatten()
        })
        .unwrap_or_else(|| bundled.to_vec());
    Ok(finalize_asset(raw, content_type, accept_gzip, true, None))
}

fn fetch_scene(
    service: &Service,
    open_projects: &OpenProjects,
    query: &HashMap<String, String>,
    accept_gzip: bool,
) -> std::result::Result<AssetResponse, ApiError> {
    let project = require_param(query, "project")?;
    let project_root = open_projects
        .root_of(project)
        .ok_or_else(|| ApiError::new("forbidden", format!("Project {project:?} is not open on the Mac.")))?;
    let view_str = require_param(query, "view")?;
    let view: Value = serde_json::from_str(view_str).map_err(|e| ApiError::new("bad_request", format!("Invalid view JSON: {e}")))?;
    if !view.is_object() {
        return Err(ApiError::new("bad_request", "view must be a JSON object"));
    }

    let spec = service
        .resolve_stage(project, &view)
        .map_err(|e| ApiError::new("not_found", format!("{e:#}")))?;
    let Some(scene_file) = spec.scene else {
        return Err(ApiError::new("no_model", format!("{} has no 3D model to stream", spec.title)));
    };

    let allowed = [project_root.as_path(), service.cache_dir()];
    let safe_path = ensure_contained(&scene_file.path, &allowed)?;

    let format = bomcad_io::format_of(&safe_path)
        .ok_or_else(|| ApiError::new("unsupported", "Scene file format is not supported by the viewer"))?;
    let has_overrides = scene_file.units.is_some() || scene_file.up.is_some();

    let (raw, content_type) = if matches!(format, Format::Payload | Format::Glb | Format::Stl) && !has_overrides {
        let bytes = std::fs::read(&safe_path).map_err(|e| ApiError::new("unreadable", format!("Failed to read scene: {e}")))?;
        if format == Format::Payload && !is_supported_flat_mesh(&bytes) {
            let flat = convert_to_flat_mesh(&safe_path, LoadOptions { units: scene_file.units, up: scene_file.up })?;
            (flat, "application/octet-stream")
        } else {
            let mime = match format {
                Format::Glb => "model/gltf-binary",
                Format::Stl => "model/stl",
                _ => "application/octet-stream",
            };
            (bytes, mime)
        }
    } else {
        let flat = convert_to_flat_mesh(&safe_path, LoadOptions { units: scene_file.units, up: scene_file.up })?;
        (flat, "application/octet-stream")
    };

    let detail = if spec.title.is_empty() {
        "3D model".to_owned()
    } else {
        format!("3D: {}", spec.title)
    };
    Ok(finalize_asset(raw, content_type, accept_gzip, true, Some(detail)))
}

fn convert_to_flat_mesh(path: &Path, options: LoadOptions) -> std::result::Result<Vec<u8>, ApiError> {
    let scene = bomcad_io::load(path, &options).map_err(|e| ApiError::new("unreadable", format!("Failed to load scene: {e:#}")))?;
    bomcad_io::write_payload(&scene).map_err(|e| ApiError::new("internal", format!("Failed to encode flat mesh: {e:#}")))
}

fn is_supported_flat_mesh(bytes: &[u8]) -> bool {
    let Some(head_len) = bytes.get(..4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).map(|n| n as usize) else {
        return false;
    };
    let Some(head) = bytes.get(4..4usize.saturating_add(head_len)) else {
        return false;
    };
    serde_json::from_slice::<Value>(head)
        .ok()
        .and_then(|v| v.get("v")?.as_u64())
        .is_some_and(|v| v == 2 || v == 3)
}

fn fetch_render(
    service: &Service,
    stage: &Arc<Stage>,
    open_projects: &OpenProjects,
    query: &HashMap<String, String>,
) -> std::result::Result<AssetResponse, ApiError> {
    let project = require_param(query, "project")?;
    let project_root = open_projects
        .root_of(project)
        .ok_or_else(|| ApiError::new("forbidden", format!("Project {project:?} is not open on the Mac.")))?;
    let view_str = require_param(query, "view")?;
    let view: Value = serde_json::from_str(view_str).map_err(|e| ApiError::new("bad_request", format!("Invalid view JSON: {e}")))?;
    if !view.is_object() {
        return Err(ApiError::new("bad_request", "view must be a JSON object"));
    }
    let w = parse_clamped_u32(query, "w", 1200, 64, 2048);
    let h = parse_clamped_u32(query, "h", 900, 64, 2048);

    let spec = service
        .resolve_stage(project, &view)
        .map_err(|e| ApiError::new("not_found", format!("{e:#}")))?;
    let allowed = [project_root.as_path(), service.cache_dir()];
    if let Some(scene) = &spec.scene {
        ensure_contained(&scene.path, &allowed)?;
    }
    if let Some(print) = &spec.print {
        ensure_contained(&print.path, &allowed)?;
    }
    let title = spec.title.clone();
    let kind = spec.view.get("view").and_then(Value::as_str).unwrap_or("render").to_owned();
    let (png, _beside) = bomcad_tools::picture::draw_explained(stage, service, spec, w, h)
        .map_err(|why| ApiError::new("render_failed", why))?;

    let detail = if title.is_empty() {
        format!("Render ({kind})")
    } else {
        format!("Render {kind}: {title}")
    };
    Ok(finalize_asset(png, "image/png", false, false, Some(detail)))
}

fn fetch_thumb(
    service: &Service,
    open_projects: &OpenProjects,
    query: &HashMap<String, String>,
) -> std::result::Result<AssetResponse, ApiError> {
    let project = require_param(query, "project")?;
    if !open_projects.contains(project) {
        return Err(ApiError::new("forbidden", format!("Project {project:?} is not open on the Mac.")));
    }
    let name = require_param(query, "name")?;
    let px = parse_clamped_u32(query, "px", 256, 32, 1024);

    let mut req = json!({
        "op": "thumb",
        "project": project,
        "name": name,
        "px": px,
    });
    if let Some(was) = query.get("was").filter(|s| !s.is_empty()) {
        req["was"] = json!(was);
    }
    let reply = service.answer(&req).map_err(|f| ApiError::new(f.code, f.message))?;
    let raw_path = reply
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new("internal", "thumb op returned no path"))?;
    let safe_path = ensure_contained(Path::new(raw_path), &[service.cache_dir()])?;
    let png = std::fs::read(&safe_path).map_err(|e| ApiError::new("unreadable", format!("Failed to read thumb: {e}")))?;
    Ok(finalize_asset(png, "image/png", false, false, None))
}

fn fetch_guide(
    service: &Service,
    open_projects: &OpenProjects,
    query: &HashMap<String, String>,
    accept_gzip: bool,
) -> std::result::Result<AssetResponse, ApiError> {
    let project = require_param(query, "project")?;
    let project_root = open_projects
        .root_of(project)
        .ok_or_else(|| ApiError::new("forbidden", format!("Project {project:?} is not open on the Mac.")))?;
    let name = require_param(query, "name")?;

    let reply = service
        .answer(&json!({ "op": "guides.list", "project": project }))
        .map_err(|f| ApiError::new(f.code, f.message))?;
    let guide = reply
        .get("guides")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|g| g.get("name").and_then(Value::as_str) == Some(name)))
        .ok_or_else(|| ApiError::new("not_found", format!("No guide named {name:?}")))?;
    let raw_path = guide
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new("not_found", "Guide has no file path"))?;
    let safe_path = ensure_contained(Path::new(raw_path), &[project_root.as_path()])?;
    let pdf = std::fs::read(&safe_path).map_err(|e| ApiError::new("unreadable", format!("Failed to read guide: {e}")))?;
    Ok(finalize_asset(pdf, "application/pdf", accept_gzip, true, Some(format!("Guide: {name}"))))
}

fn fetch_change_pic(
    service: &Service,
    open_projects: &OpenProjects,
    query: &HashMap<String, String>,
) -> std::result::Result<AssetResponse, ApiError> {
    let project = require_param(query, "project")?;
    let project_root = open_projects
        .root_of(project)
        .ok_or_else(|| ApiError::new("forbidden", format!("Project {project:?} is not open on the Mac.")))?;
    let change_id = require_param(query, "change")?;
    let file = require_param(query, "file")?;

    if file.is_empty()
        || file.contains('/')
        || file.contains('\\')
        || file.contains("..")
        || Path::new(file).file_name() != Some(OsStr::new(file))
    {
        return Err(ApiError::new("bad_request", "file must be a plain filename"));
    }

    let reply = service
        .answer(&json!({ "op": "change.get", "project": project, "id": change_id }))
        .map_err(|f| ApiError::new(f.code, f.message))?;

    let mut allowed_paths: Vec<PathBuf> = Vec::new();
    if let Some(pics) = reply.get("pictures").and_then(Value::as_array) {
        for p in pics {
            if let Some(s) = p.as_str() {
                allowed_paths.push(PathBuf::from(s));
            }
        }
    }
    if let Some(pairs) = reply.get("pairs").and_then(Value::as_array) {
        for pair in pairs {
            for key in ["before", "after"] {
                if let Some(s) = pair.get(key).and_then(Value::as_str) {
                    allowed_paths.push(PathBuf::from(s));
                }
            }
        }
    }

    let matched = allowed_paths
        .into_iter()
        .find(|p| p.file_name() == Some(OsStr::new(file)))
        .ok_or_else(|| ApiError::new("not_found", format!("No picture named {file:?} in change {change_id:?}")))?;

    let safe_path = ensure_contained(&matched, &[project_root.as_path()])?;
    if let Some(dir_str) = reply.get("dir").and_then(Value::as_str) {
        ensure_contained(&safe_path, &[Path::new(dir_str)])?;
    }

    let bytes = std::fs::read(&safe_path).map_err(|e| ApiError::new("unreadable", format!("Failed to read picture: {e}")))?;
    let mime = match safe_path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "webp" => "image/webp",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "application/octet-stream",
    };
    Ok(finalize_asset(bytes, mime, false, false, Some(format!("Change picture: {file}"))))
}

fn finalize_asset(
    raw: Vec<u8>,
    content_type: &'static str,
    accept_gzip: bool,
    allow_gzip: bool,
    activity_detail: Option<String>,
) -> AssetResponse {
    let etag = sha256_hex(&raw)[..16].to_owned();
    if accept_gzip && allow_gzip && raw.len() >= 1024 {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        if encoder.write_all(&raw).is_ok()
            && let Ok(compressed) = encoder.finish()
            && compressed.len() < raw.len()
        {
            return AssetResponse {
                content_type,
                encoding: "gzip",
                bytes: compressed,
                etag,
                activity_detail,
            };
        }
    }
    AssetResponse {
        content_type,
        encoding: "identity",
        bytes: raw,
        etag,
        activity_detail,
    }
}

fn parse_query(query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(q) = query else { return map };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(pair), String::new()),
        };
        map.insert(k, v);
    }
    map
}

fn require_param<'a>(query: &'a HashMap<String, String>, key: &str) -> std::result::Result<&'a str, ApiError> {
    query
        .get(key)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::new("bad_request", format!("Missing required query parameter {key:?}")))
}

fn parse_clamped_u32(query: &HashMap<String, String>, key: &str, default: u32, min: u32, max: u32) -> u32 {
    query
        .get(key)
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}
