//! C ABI for the Mac app.
//!
//! [`include/bomcad.h`](../include/bomcad.h) is the contract. No function here unwinds into its
//! caller, and none trusts a pointer to be non-null.

use bomcad_io::LoadOptions;
use bomcad_render::model::Stage;
use bomcad_render::viewport::{Emit, Mode, Show, Viewport};
use bomcad_service::{Companion, PrintFile, Service, StageSpec};
use serde_json::{Value, json};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

mod agents;

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(object: *const c_void) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

/// Events pass while the engine is alive; `bc_engine_free` closes the gate, waiting for any event
/// already on its way, so no callback runs once it returns.
struct Gate {
    open: RwLock<bool>,
    service: Service,
}

impl Gate {
    fn emit(&self, event: &Value) {
        if let Ok(open) = self.open.read()
            && *open
        {
            self.service.emit(event);
        }
    }
}

pub struct BCEngine {
    service: Service,
    stage: Arc<Stage>,
    gate: Arc<Gate>,
    agents: agents::Agents,
}

pub struct BCView {
    viewport: Arc<Viewport>,
    service: Service,
    /// The latest show; a project's View resolved after a later show began is dropped.
    shows: Arc<AtomicU64>,
    /// What plays the print or poses the fit this view shows, when it shows one.
    companion: Held,
    /// The `CAMetalLayer` this view retains, released when the view is freed.
    layer: *mut c_void,
}

/// The text behind a C string, or `None` for null or invalid UTF-8.
unsafe fn text<'a>(pointer: *const c_char) -> Option<&'a str> {
    if pointer.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(pointer) }.to_str().ok()
}

/// A reply the caller frees with `bc_free`.
fn reply(value: &Value) -> *mut c_char {
    reply_text(value.to_string())
}

fn reply_text(text: String) -> *mut c_char {
    CString::new(text.replace('\0', "")).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

fn failed(code: &str, message: &str) -> *mut c_char {
    reply(&json!({ "ok": false, "error": { "code": code, "message": message } }))
}

/// Runs `body`, turning a panic into the fallback instead of unwinding into C.
fn guarded<T>(fallback: T, body: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(fallback)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_engine_new(options_json: *const c_char) -> *mut BCEngine {
    guarded(std::ptr::null_mut(), || {
        let options: Value = unsafe { text(options_json) }.and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null);
        let cache_dir = options
            .get("cache_dir")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("bomcad-cache"));
        match Service::new(&cache_dir) {
            Ok(service) => {
                let gate = Arc::new(Gate { open: RwLock::new(true), service: service.clone() });
                Box::into_raw(Box::new(BCEngine { service, stage: Stage::new(), gate, agents: agents::Agents::default() }))
            }
            Err(_) => std::ptr::null_mut(),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_engine_free(engine: *mut BCEngine) {
    if !engine.is_null() {
        guarded((), || {
            let engine = unsafe { Box::from_raw(engine) };
            *engine.gate.open.write().unwrap_or_else(|e| e.into_inner()) = false;
            drop(engine);
        });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_call(engine: *mut BCEngine, request_json: *const c_char) -> *mut c_char {
    guarded(failed("internal", "the engine stopped while answering"), || {
        let Some(engine) = (unsafe { engine.as_ref() }) else {
            return failed("bad_request", "no engine");
        };
        let Some(request) = (unsafe { text(request_json) }) else {
            return failed("bad_request", "a request is UTF-8 text");
        };
        if let Some(reply) = engine.agents.answer(engine, request) {
            return reply_text(reply);
        }
        let reply = engine.service.call(request);
        engine.agents.observe(request, &reply);
        reply_text(reply)
    })
}

pub type BCEventFn = unsafe extern "C" fn(context: *mut c_void, event_json: *const c_char);

struct Listener {
    function: BCEventFn,
    context: *mut c_void,
}

// The app promises its callback and context are usable from any thread.
unsafe impl Send for Listener {}
unsafe impl Sync for Listener {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_engine_on_event(engine: *mut BCEngine, function: Option<BCEventFn>, context: *mut c_void) {
    guarded((), || {
        let (Some(engine), Some(function)) = (unsafe { engine.as_ref() }, function) else {
            return;
        };
        let listener = Listener { function, context };
        engine.service.subscribe(move |event| {
            let listener = &listener;
            if let Ok(event) = CString::new(event) {
                unsafe { (listener.function)(listener.context, event.as_ptr()) };
            }
        });
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_free(text: *mut c_char) {
    if !text.is_null() {
        guarded((), || drop(unsafe { CString::from_raw(text) }));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_bytes_free(bytes: *mut u8, length: usize) {
    if !bytes.is_null() {
        guarded((), || drop(unsafe { Vec::from_raw_parts(bytes, length, length) }));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_new(engine: *mut BCEngine, ca_metal_layer: *mut c_void) -> *mut BCView {
    guarded(std::ptr::null_mut(), || {
        let Some(engine) = (unsafe { engine.as_ref() }) else {
            return std::ptr::null_mut();
        };
        #[cfg(target_os = "macos")]
        if !ca_metal_layer.is_null() {
            unsafe { CFRetain(ca_metal_layer) };
        }
        let gate = engine.gate.clone();
        let emit: Emit = Arc::new(move |event| gate.emit(&event));
        let layer = (!ca_metal_layer.is_null()).then_some(ca_metal_layer);
        let viewport = Viewport::new(engine.stage.clone(), layer, emit);
        Box::into_raw(Box::new(BCView {
            viewport,
            service: engine.service.clone(),
            shows: Arc::new(AtomicU64::new(0)),
            companion: Arc::new(Mutex::new(None)),
            layer: ca_metal_layer,
        }))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_id(view: *const BCView) -> u64 {
    unsafe { view.as_ref() }.map_or(0, |view| view.viewport.id)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_free(view: *mut BCView) {
    if !view.is_null() {
        guarded((), || {
            let view = unsafe { Box::from_raw(view) };
            let layer = view.layer;
            // The surface made from the layer goes with the viewport, before the layer is let go.
            drop(view);
            #[cfg(target_os = "macos")]
            if !layer.is_null() {
                unsafe { CFRelease(layer) };
            }
        });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_resize(view: *mut BCView, width_px: u32, height_px: u32, scale: f64) {
    guarded((), || {
        if let Some(view) = unsafe { view.as_ref() } {
            view.viewport.resize(width_px, height_px, scale);
        }
    })
}

/// The companion a view holds, if it shows a print or a fit.
type Held = Arc<Mutex<Option<Arc<dyn Companion>>>>;

fn held(held: &Held) -> Option<Arc<dyn Companion>> {
    held.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn hold(held: &Held, companion: Option<Arc<dyn Companion>>) {
    *held.lock().unwrap_or_else(|e| e.into_inner()) = companion;
}

/// Whether a file is a sliced print by its name.
fn sliced(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".gcode") || lower.ends_with(".gcode.3mf")
}

/// Shows a resolved view: a print or a fit through its companion, anything else as its model.
fn present(viewport: &Arc<Viewport>, service: &Service, companion: &Held, spec: StageSpec, keep_camera: bool) {
    if held(companion).is_some_and(|existing| existing.retarget(&spec)) {
        return;
    }
    let opened = match spec.view["view"].as_str() {
        Some("print") => Some(bomcad_stage_print::open(viewport, service, &spec, keep_camera)),
        Some("fit") => Some(bomcad_stage_fit::open(viewport, service, &spec, keep_camera)),
        _ => None,
    };
    match opened {
        Some(Ok(opened)) => hold(companion, Some(opened)),
        Some(Err(e)) => {
            hold(companion, None);
            viewport.set_layers(Vec::new());
            viewport.show_failed("unsupported", &format!("{e:#}"));
        }
        None => {
            hold(companion, None);
            viewport.set_layers(Vec::new());
            match spec.scene {
                Some(scene) => viewport.show(Show {
                    // Picks name the file from the project's root, so they read the same on any Mac.
                    label: spec.view["in"]
                        .as_str()
                        .and_then(|root| scene.path.strip_prefix(root).ok())
                        .unwrap_or(&scene.path)
                        .display()
                        .to_string(),
                    path: scene.path,
                    options: options(scene.units, scene.up),
                    view: spec.view,
                    solids: spec.solids,
                    keep_camera,
                }),
                None => viewport.show_failed("no_model", &format!("{} has no model to show on a 3D stage", spec.title)),
            }
        }
    }
}

/// The load options a scene file states.
fn options(units: Option<bomcad_scene::Units>, up: Option<bomcad_scene::Up>) -> LoadOptions {
    LoadOptions { units, up }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_show(view: *mut BCView, show_json: *const c_char) {
    guarded((), || {
        let Some(view) = (unsafe { view.as_ref() }) else { return };
        let ticket = view.shows.fetch_add(1, Ordering::Relaxed) + 1;
        let request: Value = match unsafe { text(show_json) }.map(serde_json::from_str::<Value>) {
            Some(Ok(v)) if v.is_object() => v,
            _ => return view.viewport.show_failed("bad_request", "show takes a JSON object: {\"file\": ...} or {\"project\": ..., \"view\": {...}}"),
        };
        let keep_camera = request["keep_camera"].as_bool().unwrap_or(false);
        if let Some(file) = request["file"].as_str() {
            let units = request["units"].as_str().and_then(bomcad_scene::Units::parse);
            let up = match request["up"].as_str() {
                Some("y" | "Y") => Some(bomcad_scene::Up::Y),
                Some("z" | "Z") => Some(bomcad_scene::Up::Z),
                _ => None,
            };
            let view_object = request.get("view").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
            if sliced(file) {
                let mut print_view = view_object;
                print_view["view"] = json!("print");
                let plate = print_view["plate"].as_u64().unwrap_or(1) as u32;
                let spec = StageSpec {
                    title: PathBuf::from(file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    subtitle: String::new(),
                    scene: None,
                    solids: Vec::new(),
                    print: Some(PrintFile { path: PathBuf::from(file), plate }),
                    fit: None,
                    view: print_view,
                };
                return present(&view.viewport, &view.service, &view.companion, spec, keep_camera);
            }
            hold(&view.companion, None);
            view.viewport.set_layers(Vec::new());
            view.viewport.show(Show {
                path: PathBuf::from(file),
                options: options(units, up),
                view: view_object,
                solids: Vec::new(),
                keep_camera,
                label: file.to_owned(),
            });
            return;
        }
        let (Some(project), Some(object)) = (request["project"].as_str().map(str::to_owned), request.get("view").filter(|v| v.is_object()).cloned())
        else {
            return view.viewport.show_failed("bad_request", "show takes {\"file\": \"/abs/path\"} or {\"project\": \"p1\", \"view\": {...}}");
        };
        let (service, viewport, shows, companion) = (view.service.clone(), view.viewport.clone(), view.shows.clone(), view.companion.clone());
        let spawned = std::thread::Builder::new().name("bomcad resolve".into()).spawn(move || {
            let resolved = service.resolve_stage(&project, &object);
            if shows.load(Ordering::Relaxed) != ticket {
                return;
            }
            match resolved {
                Ok(spec) => present(&viewport, &service, &companion, spec, keep_camera),
                Err(e) => viewport.show_failed("not_found", &format!("{e:#}")),
            }
        });
        if spawned.is_err() {
            view.viewport.show_failed("internal", "no thread to resolve the view on");
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_orbit(view: *mut BCView, dx_px: f64, dy_px: f64) {
    guarded((), || {
        if let Some(view) = unsafe { view.as_ref() }
            && dx_px.is_finite()
            && dy_px.is_finite()
        {
            view.viewport.orbit(dx_px, dy_px);
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_pan(view: *mut BCView, dx_px: f64, dy_px: f64) {
    guarded((), || {
        if let Some(view) = unsafe { view.as_ref() }
            && dx_px.is_finite()
            && dy_px.is_finite()
        {
            view.viewport.pan(dx_px, dy_px);
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_zoom(view: *mut BCView, factor: f64, x_px: f64, y_px: f64) {
    guarded((), || {
        if let Some(view) = unsafe { view.as_ref() }
            && x_px.is_finite()
            && y_px.is_finite()
        {
            view.viewport.zoom(factor, x_px, y_px);
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_hover(view: *mut BCView, x_px: f64, y_px: f64, mode: *const c_char) {
    guarded((), || {
        let Some(view) = (unsafe { view.as_ref() }) else { return };
        if !(x_px >= 0.0 && y_px.is_finite()) {
            return view.viewport.hover(-1.0, -1.0, Mode::Part);
        }
        if let Some(mode) = unsafe { text(mode) }.and_then(|m| Mode::parse(m).ok()) {
            view.viewport.hover(x_px, y_px, mode);
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_pick(view: *mut BCView, x_px: f64, y_px: f64, mode: *const c_char) -> *mut c_char {
    guarded(reply(&json!({"hit": false, "error": {"code": "internal", "message": "the engine stopped while picking"}})), || {
        let Some(view) = (unsafe { view.as_ref() }) else {
            return reply(&json!({"hit": false, "error": {"code": "bad_request", "message": "no view"}}));
        };
        let mode = match unsafe { text(mode) }.map(Mode::parse) {
            Some(Ok(mode)) => mode,
            Some(Err(e)) => return reply(&json!({"hit": false, "error": {"code": "bad_request", "message": e.to_string()}})),
            None => return reply(&json!({"hit": false, "error": {"code": "bad_request", "message": "a pick mode is part, face or edge"}})),
        };
        if !(x_px.is_finite() && y_px.is_finite()) {
            return reply(&json!({"hit": false}));
        }
        match view.viewport.pick(x_px, y_px, mode) {
            Ok(found) => reply(&found),
            Err(e) => reply(&json!({"hit": false, "error": {"code": "pick_failed", "message": format!("{e:#}")}})),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_command(view: *mut BCView, command_json: *const c_char) -> *mut c_char {
    guarded(failed("internal", "the engine stopped while answering"), || {
        let Some(view) = (unsafe { view.as_ref() }) else {
            return failed("bad_request", "no view");
        };
        let Some(command) = unsafe { text(command_json) }.and_then(|t| serde_json::from_str::<Value>(t).ok()) else {
            return failed("bad_request", "a command is a JSON object with \"do\"");
        };
        let answer = held(&view.companion).and_then(|companion| companion.command(&command)).unwrap_or_else(|| view.viewport.command(&command));
        match answer {
            Ok(result) => reply(&json!({"ok": true, "result": result})),
            Err(e) => failed("bad_request", &format!("{e:#}")),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_state(view: *mut BCView) -> *mut c_char {
    guarded(reply(&json!({})), || match unsafe { view.as_ref() } {
        Some(view) => {
            let mut state = view.viewport.view_state();
            if let (Some(companion), Some(object)) = (held(&view.companion), state.as_object_mut()) {
                object.extend(companion.state());
            }
            reply(&state)
        }
        None => reply(&json!({})),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_draw(view: *mut BCView) -> bool {
    guarded(false, || {
        let Some(view) = (unsafe { view.as_ref() }) else { return false };
        view.viewport.draw().unwrap_or(false)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_png(view: *mut BCView, width_px: u32, height_px: u32, out_length: *mut usize) -> *mut u8 {
    guarded(std::ptr::null_mut(), || {
        if !out_length.is_null() {
            unsafe { *out_length = 0 };
        }
        let Some(view) = (unsafe { view.as_ref() }) else { return std::ptr::null_mut() };
        if out_length.is_null() {
            return std::ptr::null_mut();
        }
        let Ok(png) = view.viewport.png(width_px, height_px) else { return std::ptr::null_mut() };
        let mut bytes = png.into_boxed_slice();
        let length = bytes.len();
        let pointer = bytes.as_mut_ptr();
        std::mem::forget(bytes);
        unsafe { *out_length = length };
        pointer
    })
}

mod quicklook;
pub use quicklook::{bc_file_facts, bc_file_png};

mod step;
pub use step::bc_engine_set_step_converter;

#[cfg(test)]
mod tests;
