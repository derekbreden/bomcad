//! Pictures of views, drawn as the app draws them: an off-screen stage shows the view as the
//! app's stage would, and its frame is read back as a PNG.

use crate::answers::shown;
use crate::place::{Place, text};
use crate::{Out, Tools};
use bomcad_io::LoadOptions;
use bomcad_mcp::ToolResult;
use bomcad_render::model::Stage;
use bomcad_render::viewport::{Emit, Show, Viewport};
use bomcad_service::{Companion, PrintFile, SceneFile, Service, StageSpec};
use serde_json::{Map, Value};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

/// A picture's size in pixels when the agent names none.
pub const WIDTH: u32 = 1200;
pub const HEIGHT: u32 = 900;
/// Pixels per point: a stage on a Retina display.
const SCALE: f64 = 2.0;
/// The longest a view may take to load before its picture is given up.
const LOADING: Duration = Duration::from_secs(60);

/// Puts `spec` on `viewport` as the app's stage does: a print or a fit through its companion,
/// anything else as its model. Returns the companion, which must be kept while it is shown.
pub fn present(viewport: &Arc<Viewport>, service: &Service, spec: StageSpec, keep_camera: bool) -> Result<Option<Arc<dyn Companion>>, String> {
    let opened = match spec.view["view"].as_str() {
        Some("print") => Some(bomcad_stage_print::open(viewport, service, &spec, keep_camera)),
        Some("fit") => Some(bomcad_stage_fit::open(viewport, service, &spec, keep_camera)),
        _ => None,
    };
    match (opened, spec.scene) {
        (Some(opened), _) => opened.map(Some).map_err(|e| format!("{e:#}")),
        (None, Some(scene)) => {
            viewport.show(Show {
                label: scene.path.display().to_string(),
                path: scene.path,
                options: LoadOptions { units: scene.units, up: scene.up },
                view: spec.view,
                solids: spec.solids,
                keep_camera,
            });
            Ok(None)
        }
        (None, None) => Err(format!("{} has no model to draw", spec.title)),
    }
}

/// `spec` drawn as the app shows it on a stage of `width × height` pixels, once it has loaded.
pub fn draw(stage: &Arc<Stage>, service: &Service, spec: StageSpec, width: u32, height: u32) -> Result<Vec<u8>, String> {
    let (sender, events) = mpsc::channel::<Value>();
    let sender = Mutex::new(sender);
    let emit: Emit = Arc::new(move |event| {
        let _ = sender.lock().unwrap_or_else(|e| e.into_inner()).send(event);
    });
    let viewport = Viewport::new(stage.clone(), None, emit);
    viewport.resize(width, height, SCALE);
    let _companion = present(&viewport, service, spec, false)?;
    let deadline = Instant::now() + LOADING;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| format!("the view did not finish loading within {} s", LOADING.as_secs()))?;
        if event["view"] != viewport.id {
            continue;
        }
        match event["event"].as_str() {
            Some("view.loaded") => break,
            Some("view.failed") => return Err(event["error"]["message"].as_str().unwrap_or("the view could not be shown").to_owned()),
            _ => {}
        }
    }
    viewport.png(width, height).map_err(|e| format!("{e:#}"))
}

/// Whether a file is a sliced print by its name.
fn sliced(path: &std::path::Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    lower.ends_with(".gcode") || lower.ends_with(".gcode.3mf")
}

pub(crate) fn tool(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let shown = shown(tools, arguments)?;
    let link = shown.place.link(&shown.view)?;
    let kind = shown.view["view"].as_str().unwrap_or_default().to_owned();
    if !["3d", "print", "fit"].contains(&kind.as_str()) {
        return Err(ToolResult::error(
            format!("a {kind} view is not drawn on a stage, so it has no picture"),
            format!("Hand the person its link: {link}"),
        ));
    }
    let spec = match &shown.place {
        Place::Project(opened) => tools
            .service
            .resolve_stage(&opened.handle, &shown.view)
            .map_err(|e| ToolResult::error(format!("{e:#}"), "Check the name with the parts tool and call again."))?,
        Place::Scene { model, .. } => {
            let units = text(arguments, "units").and_then(bomcad_scene::Units::parse);
            let file = SceneFile { path: model.path.clone(), units, up: None };
            let (scene, print) = if sliced(&model.path) {
                let plate = shown.view["plate"].as_u64().unwrap_or(1) as u32;
                (None, Some(PrintFile { path: PathBuf::from(&model.path), plate }))
            } else {
                (Some(file), None)
            };
            StageSpec { title: shown.title.clone(), subtitle: String::new(), scene, solids: Vec::new(), print, fit: None, view: shown.view.clone() }
        }
    };
    let width = arguments.get("width").and_then(Value::as_u64).map_or(WIDTH, |w| w as u32);
    let height = arguments.get("height").and_then(Value::as_u64).map_or(HEIGHT, |h| h as u32);
    let png = draw(&tools.stage, &tools.service, spec, width, height)
        .map_err(|why| ToolResult::error(format!("the {kind} view could not be drawn: {why}"), format!("Hand the person the link instead: {link}")))?;
    let heading = if shown.subtitle.is_empty() { shown.title.clone() } else { format!("{} · {}", shown.title, shown.subtitle) };
    let caption = format!(
        "{heading}\n{link}\nThe {kind} view as the app draws it, {width} × {height} px. Hand the person the link to open it live."
    );
    Ok(ToolResult::png(png, caption))
}
