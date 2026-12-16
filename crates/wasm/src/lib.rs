//! The bomcad question engine compiled for the browser, behind a plain C ABI.
//!
//! Memory crosses the boundary as (pointer, length) pairs in the module's linear memory. The
//! caller writes input into a buffer from `bomcad_alloc`, and frees every buffer it receives
//! with `bomcad_free(ptr, len)`. Functions that return bytes return a `u64` packing the
//! pointer in the high 32 bits and the length in the low 32 bits.
//!
//! Replies are UTF-8 JSON: `{"ok":true,"result":{...}}` or `{"ok":false,"error":"..."}`. The
//! module has no clock, so `elapsed_ms` is added by the caller, which measures the call.
//!
//! On `wasm32-unknown-unknown` a panic aborts: the call traps instead of returning. The panic
//! hook keeps the message, which `bomcad_last_error` returns afterwards, so the caller can
//! report it and start a fresh instance. Where unwinding is available (native builds) a panic
//! is caught and returned as an error reply.
use anyhow::{Context, Result, anyhow, ensure};
use bomcad_query::{Prepared, Query};
use bomcad_scene::{Format, Scene};
use serde_json::{Value, json};
use std::{
    alloc::{Layout, alloc, dealloc},
    cell::RefCell,
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Once},
};

mod revisions;

thread_local! {
    static SCENES: RefCell<BTreeMap<u32, Arc<Prepared>>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT: RefCell<u32> = const { RefCell::new(1) };
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

static HOOK: Once = Once::new();

fn set_error(message: String) {
    LAST_ERROR.with(|e| *e.borrow_mut() = message);
}

fn install_hook() {
    HOOK.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let text = match info.payload().downcast_ref::<&str>() {
                Some(s) => (*s).to_string(),
                None => info.payload().downcast_ref::<String>().cloned().unwrap_or_else(|| "unknown panic".into()),
            };
            let at = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
            set_error(format!("the engine panicked: {text}{at}"));
        }));
    });
}

/// Runs `f`, turning a caught panic into an error naming it.
fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    install_hook();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(_) => Err(anyhow!(LAST_ERROR.with(|e| e.borrow().clone()))),
    }
}

fn layout(len: usize) -> Layout {
    Layout::array::<u8>(len.max(1)).expect("buffer length overflows")
}

/// A buffer of `len` bytes for the caller to fill; free it with `bomcad_free(ptr, len)`.
/// Returns null when memory is exhausted.
#[unsafe(no_mangle)]
pub extern "C" fn bomcad_alloc(len: usize) -> *mut u8 {
    match Layout::array::<u8>(len.max(1)) {
        Ok(layout) => unsafe { alloc(layout) },
        Err(_) => std::ptr::null_mut(),
    }
}

/// Frees a buffer from `bomcad_alloc` or from a packed reply.
///
/// # Safety
/// `ptr` and `len` must be exactly one buffer this module handed out and not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bomcad_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        unsafe { dealloc(ptr, layout(len)) }
    }
}

/// Copies `bytes` into a fresh buffer and packs its pointer and length.
fn hand_out(bytes: &[u8]) -> u64 {
    let ptr = bomcad_alloc(bytes.len());
    if ptr.is_null() {
        return 0;
    }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    ((ptr as usize as u64) << 32) | bytes.len() as u64
}

fn envelope(result: Result<Value>) -> u64 {
    let reply = match result {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(e) => {
            let message = format!("{e:#}");
            set_error(message.clone());
            json!({"ok": false, "error": message})
        }
    };
    hand_out(reply.to_string().as_bytes())
}

/// # Safety
/// `ptr` must point to `len` readable bytes (or be null with `len` 0).
unsafe fn input<'a>(ptr: *const u8, len: usize) -> Result<&'a [u8]> {
    if len == 0 {
        return Ok(&[]);
    }
    ensure!(!ptr.is_null(), "input pointer is null");
    Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn prepared(handle: u32) -> Result<Arc<Prepared>> {
    SCENES.with(|s| s.borrow().get(&handle).cloned()).with_context(|| format!("no open scene has handle {handle}"))
}

/// Decodes a flat scene file (`.mesh`, versions 2 and 3) with `bomcad-io`'s reader, so a file
/// decodes to the same scene and digest in the browser as on the command line.
pub fn open(bytes: &[u8]) -> Result<Scene> {
    let version = bytes
        .get(..4)
        .and_then(|n| bytes.get(4..4 + u32::from_le_bytes(n.try_into().ok()?) as usize))
        .and_then(|head| serde_json::from_slice::<Value>(head).ok())
        .and_then(|head| head["v"].as_u64());
    ensure!(
        version != Some(4),
        "scene file: version 4 (a shared scene) places mesh assets kept in separate files, which a \
         browser cannot look up; flatten it to version 3 with `bomcad convert` first"
    );
    let scene = bomcad_io::decode(bytes, Format::Payload, &bomcad_io::LoadOptions::default(), None).context("scene file")?;
    ensure!(!scene.solids.is_empty(), "scene file: it holds no solids");
    Ok(scene)
}

/// Decodes a flat scene file given as bytes and returns its handle, or 0 on failure with the
/// reason in `bomcad_last_error`.
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bomcad_open(ptr: *const u8, len: usize) -> u32 {
    register(|| open(unsafe { input(ptr, len)? }))
}

fn register(decode: impl FnOnce() -> Result<Scene>) -> u32 {
    let result = guarded(|| {
        let scene = decode()?;
        ensure!(!scene.solids.is_empty(), "there are no solids to inspect");
        let prepared = Arc::new(Prepared::new(Arc::new(scene)));
        let handle = NEXT.with(|n| {
            let mut n = n.borrow_mut();
            let handle = *n;
            *n = n.checked_add(1).unwrap_or(1);
            handle
        });
        SCENES.with(|s| s.borrow_mut().insert(handle, prepared));
        Ok(handle)
    });
    match result {
        Ok(handle) => handle,
        Err(e) => {
            set_error(format!("{e:#}"));
            0
        }
    }
}

/// Forgets a scene and frees what it built. Unknown handles are ignored.
#[unsafe(no_mangle)]
pub extern "C" fn bomcad_close(handle: u32) {
    let removed = SCENES.with(|s| s.borrow_mut().remove(&handle));
    drop(removed);
}

/// Answers one question (the command line's JSON request, `op` and its fields) about an open
/// scene. Returns the packed reply envelope.
pub fn ask(handle: u32, request: &[u8]) -> Result<Value> {
    guarded(|| {
        let prepared = prepared(handle)?;
        let text = std::str::from_utf8(request).context("the question is not UTF-8")?;
        let query: Query = serde_json::from_str(text).map_err(|e| anyhow!("the question: {e}"))?;
        bomcad_query::answer(&prepared, &query)
    })
}

/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bomcad_ask(handle: u32, ptr: *const u8, len: usize) -> u64 {
    envelope(unsafe { input(ptr, len) }.and_then(|bytes| ask(handle, bytes)))
}

/// What an open scene holds: digest, solids with names and triangle counts, and bounds.
pub fn info(handle: u32) -> Result<Value> {
    guarded(|| {
        let prepared = prepared(handle)?;
        let scene = prepared.scene();
        let solids: Vec<Value> =
            scene.solids.iter().map(|s| json!({"name": s.name, "triangles": s.triangle_count(), "bounds": s.bounds()})).collect();
        Ok(json!({"digest": scene.digest, "format": scene.format.name(), "units": "mm",
            "frame": "world millimetres, +Z up", "solids": solids, "triangles": scene.triangle_count(),
            "bounds": scene.bounds(), "meta": scene.meta}))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn bomcad_info(handle: u32) -> u64 {
    envelope(info(handle))
}

/// Panics on purpose, so a caller can check that it reports a panic and recovers from it.
#[unsafe(no_mangle)]
pub extern "C" fn bomcad_check_panic() -> u64 {
    envelope(guarded(|| -> Result<Value> { panic!("bomcad_check_panic was called") }))
}

/// The most recent error or panic message, packed; empty when there was none.
#[unsafe(no_mangle)]
pub extern "C" fn bomcad_last_error() -> u64 {
    let text = LAST_ERROR.with(|e| e.borrow().clone());
    hand_out(text.as_bytes())
}
