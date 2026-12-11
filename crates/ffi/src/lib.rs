//! C ABI for the Mac app.
//!
//! [`include/bomcad.h`](../include/bomcad.h) is the contract. No function here unwinds into its
//! caller, and none trusts a pointer to be non-null.

use bomcad_service::Service;
use serde_json::{Value, json};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

pub struct BCEngine {
    service: Service,
}

pub struct BCView {
    id: u64,
}

static NEXT_VIEW: AtomicU64 = AtomicU64::new(1);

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
            Ok(service) => Box::into_raw(Box::new(BCEngine { service })),
            Err(_) => std::ptr::null_mut(),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_engine_free(engine: *mut BCEngine) {
    if !engine.is_null() {
        guarded((), || drop(unsafe { Box::from_raw(engine) }));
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
        reply_text(engine.service.call(request))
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
pub unsafe extern "C" fn bc_view_new(engine: *mut BCEngine, _ca_metal_layer: *mut c_void) -> *mut BCView {
    if engine.is_null() {
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::new(BCView { id: NEXT_VIEW.fetch_add(1, Ordering::Relaxed) }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_id(view: *const BCView) -> u64 {
    unsafe { view.as_ref() }.map_or(0, |view| view.id)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_free(view: *mut BCView) {
    if !view.is_null() {
        guarded((), || drop(unsafe { Box::from_raw(view) }));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_resize(_view: *mut BCView, _width_px: u32, _height_px: u32, _scale: f64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_show(_view: *mut BCView, _show_json: *const c_char) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_orbit(_view: *mut BCView, _dx_px: f64, _dy_px: f64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_pan(_view: *mut BCView, _dx_px: f64, _dy_px: f64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_zoom(_view: *mut BCView, _factor: f64, _x_px: f64, _y_px: f64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_hover(_view: *mut BCView, _x_px: f64, _y_px: f64, _mode: *const c_char) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_pick(_view: *mut BCView, _x_px: f64, _y_px: f64, _mode: *const c_char) -> *mut c_char {
    reply(&json!({ "hit": false }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_command(_view: *mut BCView, _command_json: *const c_char) -> *mut c_char {
    failed("unsupported", "this view takes no commands yet")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_state(_view: *mut BCView) -> *mut c_char {
    reply(&json!({}))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_draw(_view: *mut BCView) -> bool {
    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_view_png(_view: *mut BCView, _width_px: u32, _height_px: u32, out_length: *mut usize) -> *mut u8 {
    if !out_length.is_null() {
        unsafe { *out_length = 0 };
    }
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_always_replies_and_null_never_crashes() {
        unsafe {
            let dir = std::env::temp_dir().join(format!("bomcad-ffi-{}", std::process::id()));
            let options = CString::new(json!({ "cache_dir": dir }).to_string()).unwrap();
            let engine = bc_engine_new(options.as_ptr());
            assert!(!engine.is_null());

            let request = CString::new(r#"{"op":"nope"}"#).unwrap();
            let answer = bc_call(engine, request.as_ptr());
            let value: Value = serde_json::from_str(CStr::from_ptr(answer).to_str().unwrap()).unwrap();
            assert_eq!(value["ok"], false);
            bc_free(answer);

            let answer = bc_call(engine, std::ptr::null());
            assert!(CStr::from_ptr(answer).to_str().unwrap().contains("bad_request"));
            bc_free(answer);
            let answer = bc_call(std::ptr::null_mut(), request.as_ptr());
            assert!(CStr::from_ptr(answer).to_str().unwrap().contains("bad_request"));
            bc_free(answer);

            let view = bc_view_new(engine, std::ptr::null_mut());
            assert!(bc_view_id(view) > 0);
            bc_view_free(view);
            bc_view_free(std::ptr::null_mut());
            bc_free(std::ptr::null_mut());
            bc_engine_free(engine);
            bc_engine_free(std::ptr::null_mut());
        }
    }
}
