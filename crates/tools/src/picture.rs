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
use serde_json::{Map, Value, json};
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

/// Puts `spec` on `viewport` as the app's stage does: a print, a fit of two sides, or a
/// comparison of two versions, through its companion; anything else (a fit of one part with nothing yet to check it against included) as
/// its model. `existing` is the companion the stage holds: when it already shows what `spec`
/// names, it takes `spec`'s options and is kept. Answers the companion to hold while the view is
/// shown, or why the view cannot be shown (an error code and what happened), with the stage's
/// layers cleared. The Mac app's stage and the agent's pictures both show views through this.
pub fn present(
    viewport: &Arc<Viewport>,
    service: &Service,
    existing: Option<Arc<dyn Companion>>,
    spec: StageSpec,
    keep_camera: bool,
) -> Result<Option<Arc<dyn Companion>>, (&'static str, String)> {
    if let Some(existing) = existing
        && existing.retarget(&spec)
    {
        // A companion still reading what it shows says `view.loaded` itself once it has.
        let reading = matches!(existing.command(&json!({"do": "progress"})), Some(Ok(p)) if p["ready"] == json!(false));
        if !reading && !viewport.loading() {
            viewport.tell(json!({"event": "view.loaded", "retargeted": true}));
        }
        return Ok(Some(existing));
    }
    let opened = match spec.view["view"].as_str() {
        Some("3d") if spec.view.get("compare").is_some() => Some(bomcad_stage_compare::open(viewport, service, &spec, keep_camera)),
        Some("print") => Some(bomcad_stage_print::open(viewport, service, &spec, keep_camera)),
        Some("fit") if spec.fit.is_some() => Some(bomcad_stage_fit::open(viewport, service, &spec, keep_camera)),
        _ => None,
    };
    if let Some(opened) = opened {
        return opened.map(Some).map_err(|e| {
            viewport.set_layers(Vec::new());
            ("unsupported", format!("{e:#}"))
        });
    }
    viewport.set_layers(Vec::new());
    let Some(scene) = spec.scene else { return Err(("no_model", format!("{} has no model to show on a 3D stage", spec.title))) };
    viewport.show(Show {
        // Picks name the file from the project's root, so they read the same on any Mac.
        label: spec.view["in"].as_str().and_then(|root| scene.path.strip_prefix(root).ok()).unwrap_or(&scene.path).display().to_string(),
        path: scene.path,
        options: LoadOptions { units: scene.units, up: scene.up },
        view: spec.view,
        solids: spec.solids,
        keep_camera,
    });
    Ok(None)
}

/// `spec` drawn as the app shows it on a stage of `width × height` pixels, once it has loaded.
pub fn draw(stage: &Arc<Stage>, service: &Service, spec: StageSpec, width: u32, height: u32) -> Result<Vec<u8>, String> {
    draw_explained(stage, service, spec, width, height).map(|(png, _)| png)
}

/// [`draw`], with what the app shows beside the stage when the view has a companion (a print's
/// legend and ramps), so a caption can say what the colours mean.
pub fn draw_explained(stage: &Arc<Stage>, service: &Service, spec: StageSpec, width: u32, height: u32) -> Result<(Vec<u8>, Option<Value>), String> {
    let (sender, events) = mpsc::channel::<Value>();
    let sender = Mutex::new(sender);
    let emit: Emit = Arc::new(move |event| {
        let _ = sender.lock().unwrap_or_else(|e| e.into_inner()).send(event);
    });
    let viewport = Viewport::new(stage.clone(), None, emit);
    viewport.resize(width, height, SCALE);
    let comparing = spec.view.get("compare").is_some();
    let companion = present(&viewport, service, None, spec, false).map_err(|(_, why)| why)?;
    let deadline = Instant::now() + LOADING;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| format!("the view did not finish loading within {} s", LOADING.as_secs()))?;
        if event["view"] != viewport.id {
            continue;
        }
        match event["event"].as_str() {
            // A comparison shows the file as it is now first, then what it came to.
            Some("view.loaded") if comparing => {
                let progress = companion.as_ref().and_then(|c| c.command(&json!({"do": "progress"})));
                if !matches!(progress, Some(Ok(p)) if p["ready"] == json!(false)) {
                    break;
                }
            }
            Some("view.loaded") => break,
            Some("view.failed") => return Err(event["error"]["message"].as_str().unwrap_or("the view could not be shown").to_owned()),
            _ => {}
        }
    }
    let beside = companion.as_ref().and_then(|c| c.command(&json!({"do": "summary"}))).and_then(Result::ok);
    Ok((viewport.png(width, height).map_err(|e| format!("{e:#}"))?, beside))
}

/// What a print picture's colours mean, as a caption line: each group's colour when coloured by
/// type, else the ramp's ends or each filament.
fn colours(view: &Value, beside: &Value) -> Option<String> {
    let mode = view["color"].as_str().unwrap_or("type");
    let ramp = |key: &str, unit: &str| {
        let r = &beside["ramps"][key];
        let stops: Vec<&str> = r["colors"].as_array()?.iter().filter_map(Value::as_str).collect();
        Some(format!(
            "Colours: {key}, from {} {unit} ({}) to {} {unit} ({}).",
            r["low"],
            stops.first()?,
            r["high"],
            stops.last()?
        ))
    };
    match mode {
        "height" => ramp("height", "mm"),
        "speed" => ramp("speed", "mm/s"),
        "filament" => {
            let each: Vec<String> = beside["filaments"].as_array()?.iter().map(|f| format!("tool {} {} {}", f["tool"], f["material"].as_str().unwrap_or("filament"), f["color"].as_str().unwrap_or(""))).collect();
            Some(format!("Colours: filament: {}.", each.join(", ")))
        }
        _ => {
            let each: Vec<String> = beside["legend"].as_array()?.iter().map(|g| format!("{} {}", g["title"].as_str().unwrap_or(""), g["color"].as_str().unwrap_or(""))).collect();
            Some(format!("Colours: by type: {}.", each.join(", ")))
        }
    }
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
    let (png, beside) = draw_explained(&tools.stage, &tools.service, spec, width, height)
        .map_err(|why| ToolResult::error(format!("the {kind} view could not be drawn: {why}"), format!("Hand the person the link instead: {link}")))?;
    let legend = if kind == "print" { beside.and_then(|b| colours(&shown.view, &b)).map(|c| format!("\n{c}")).unwrap_or_default() } else { String::new() };
    let heading = if shown.subtitle.is_empty() { shown.title.clone() } else { format!("{} · {}", shown.title, shown.subtitle) };
    let caption = format!(
        "{heading}\n{link}\nThe {kind} view as the app draws it, {width} × {height} px. Hand the person the link to open it live.{legend}"
    );
    Ok(ToolResult::png(png, caption))
}
