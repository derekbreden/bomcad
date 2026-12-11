use super::*;
use std::sync::Mutex;
use std::time::{Duration, Instant};

fn bracket() -> String {
    format!("{}/../../examples/bracket/bracket.mesh", env!("CARGO_MANIFEST_DIR"))
}

fn engine() -> *mut BCEngine {
    let dir = std::env::temp_dir().join(format!("bomcad-ffi-{}", std::process::id()));
    let options = CString::new(json!({ "cache_dir": dir }).to_string()).unwrap();
    let engine = unsafe { bc_engine_new(options.as_ptr()) };
    assert!(!engine.is_null());
    engine
}

fn take(reply: *mut c_char) -> Value {
    assert!(!reply.is_null());
    let value = serde_json::from_str(unsafe { CStr::from_ptr(reply) }.to_str().unwrap()).unwrap();
    unsafe { bc_free(reply) };
    value
}

fn c(text: &str) -> CString {
    CString::new(text).unwrap()
}

/// Every event heard, as text.
type Heard = Mutex<Vec<String>>;

unsafe extern "C" fn hear(context: *mut c_void, event: *const c_char) {
    let heard = unsafe { &*(context as *const Heard) };
    heard.lock().unwrap().push(unsafe { CStr::from_ptr(event) }.to_str().unwrap().to_owned());
}

fn wait_for(heard: &Heard, name: &str) -> Value {
    let start = Instant::now();
    loop {
        if let Some(e) = heard.lock().unwrap().iter().map(|e| serde_json::from_str::<Value>(e).unwrap()).find(|e| e["event"] == name) {
            return e;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "no {name} event: {:?}", heard.lock().unwrap());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_call_always_replies_and_null_never_crashes() {
    unsafe {
        let engine = engine();
        let request = c(r#"{"op":"nope"}"#);
        let value = take(bc_call(engine, request.as_ptr()));
        assert_eq!(value["ok"], false);
        assert_eq!(take(bc_call(engine, std::ptr::null()))["error"]["code"], "bad_request");
        assert_eq!(take(bc_call(std::ptr::null_mut(), request.as_ptr()))["error"]["code"], "bad_request");
        bc_engine_on_event(std::ptr::null_mut(), None, std::ptr::null_mut());
        bc_engine_on_event(engine, None, std::ptr::null_mut());

        assert!(bc_view_new(std::ptr::null_mut(), std::ptr::null_mut()).is_null());
        let none: *mut BCView = std::ptr::null_mut();
        assert_eq!(bc_view_id(none), 0);
        bc_view_resize(none, 100, 100, 2.0);
        bc_view_show(none, c("{}").as_ptr());
        bc_view_orbit(none, 1.0, 1.0);
        bc_view_pan(none, 1.0, 1.0);
        bc_view_zoom(none, 2.0, 1.0, 1.0);
        bc_view_hover(none, 1.0, 1.0, c("part").as_ptr());
        assert_eq!(take(bc_view_pick(none, 1.0, 1.0, c("part").as_ptr()))["hit"], false);
        assert_eq!(take(bc_view_command(none, c(r#"{"do":"frame"}"#).as_ptr()))["ok"], false);
        assert_eq!(take(bc_view_state(none)), json!({}));
        assert!(!bc_view_draw(none));
        let mut length = 7usize;
        assert!(bc_view_png(none, 64, 64, &mut length).is_null());
        assert_eq!(length, 0);

        // A view with no layer, and every argument it takes as null.
        let view = bc_view_new(engine, std::ptr::null_mut());
        assert!(bc_view_id(view) > 0);
        bc_view_show(view, std::ptr::null());
        bc_view_show(view, c("not json").as_ptr());
        bc_view_hover(view, 1.0, 1.0, std::ptr::null());
        bc_view_hover(view, f64::NAN, 1.0, c("part").as_ptr());
        assert_eq!(take(bc_view_pick(view, 1.0, 1.0, std::ptr::null()))["error"]["code"], "bad_request");
        assert_eq!(take(bc_view_pick(view, 1.0, 1.0, c("vertex").as_ptr()))["error"]["code"], "bad_request");
        assert_eq!(take(bc_view_pick(view, 1.0, 1.0, c("part").as_ptr()))["hit"], false, "nothing is shown");
        assert_eq!(take(bc_view_command(view, std::ptr::null()))["ok"], false);
        assert_eq!(take(bc_view_command(view, c(r#"{"do":"juggle"}"#).as_ptr()))["ok"], false);
        assert!(!bc_view_draw(view), "a view of no size draws nothing");
        assert!(bc_view_png(view, 64, 64, std::ptr::null_mut()).is_null());
        assert!(bc_view_png(view, 0, 64, &mut length).is_null());
        bc_view_orbit(view, f64::INFINITY, 0.0);
        bc_view_zoom(view, f64::NAN, 0.0, 0.0);
        bc_view_free(view);
        bc_view_free(std::ptr::null_mut());
        bc_free(std::ptr::null_mut());
        bc_bytes_free(std::ptr::null_mut(), 0);
        bc_engine_free(engine);
        bc_engine_free(std::ptr::null_mut());
    }
}

#[test]
fn a_file_shows_picks_draws_and_goes_quiet_once_the_engine_is_freed() {
    unsafe {
        let engine = engine();
        let heard: &'static Heard = Box::leak(Box::new(Mutex::new(Vec::new())));
        bc_engine_on_event(engine, Some(hear), heard as *const Heard as *mut c_void);
        let view = bc_view_new(engine, std::ptr::null_mut());
        bc_view_resize(view, 400, 300, 1.0);
        bc_view_show(view, c(&json!({"file": bracket()}).to_string()).as_ptr());
        let loaded = wait_for(heard, "view.loaded");
        assert_eq!(loaded["view"], bc_view_id(view));
        assert_eq!(loaded["solids"], 10);
        assert!(!bc_view_draw(view), "drawn, loaded and still: the display link may stop");

        let state = take(bc_view_state(view));
        assert_eq!(state["cam"].as_array().map(Vec::len), Some(3), "{state}");
        let hit = take(bc_view_pick(view, 200.0, 150.0, c("face").as_ptr()));
        assert_eq!(hit["hit"], true, "{hit}");
        assert!(hit["pick"].as_str().unwrap().starts_with(&format!("file: {}\nsolid: {}\n", bracket(), hit["solid"].as_str().unwrap())));
        assert_eq!(take(bc_view_command(view, c(r#"{"do":"look","view":"top"}"#).as_ptr()))["ok"], true);
        assert!(bc_view_draw(view), "a named view turns over a fifth of a second");
        assert_eq!(take(bc_view_command(view, c(r#"{"do":"frame","solids":"nothing-*"}"#).as_ptr()))["ok"], false);

        let mut length = 0usize;
        let png = bc_view_png(view, 64, 48, &mut length);
        assert!(!png.is_null() && length > 8);
        assert_eq!(std::slice::from_raw_parts(png, 8), b"\x89PNG\r\n\x1a\n");
        bc_bytes_free(png, length);

        bc_view_show(view, c(r#"{"project":"p-none","view":{"view":"3d","name":"x"}}"#).as_ptr());
        let failed = wait_for(heard, "view.failed");
        assert_eq!(failed["view"], bc_view_id(view));

        bc_engine_free(engine);
        let before = heard.lock().unwrap().len();
        bc_view_show(view, c(&json!({"file": bracket(), "view": {"hide": ["motor"]}}).to_string()).as_ptr());
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(heard.lock().unwrap().len(), before, "no event once the engine is freed");
        bc_view_free(view);
    }
}
