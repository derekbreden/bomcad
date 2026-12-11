//! The host's STEP converter: the app reads STEP files through a callback it registers, which
//! runs the conversion `step/convert.cjs` describes under JavaScriptCore.
use crate::{BCEngine, Gate, guarded, text};
use anyhow::{Result, bail};
use bomcad_io::StepConverter;
use serde_json::json;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    os::unix::ffi::OsStrExt,
    path::Path,
    sync::Arc,
};

pub type BCStepConvertFn = unsafe extern "C" fn(
    context: *mut c_void,
    step_path: *const c_char,
    out_path: *const c_char,
    error: *mut c_char,
    error_capacity: usize,
) -> bool;

/// Room for the converter's reason, NUL included.
const ERROR_CAPACITY: usize = 2048;

struct Callback {
    function: BCStepConvertFn,
    context: *mut c_void,
    version: String,
    gate: Arc<Gate>,
}

// The app promises its callback and context are usable from any thread.
unsafe impl Send for Callback {}
unsafe impl Sync for Callback {}

fn c_path(path: &Path) -> Result<CString> {
    match CString::new(path.as_os_str().as_bytes()) {
        Ok(text) => Ok(text),
        Err(_) => bail!("{} has a NUL in its path", path.display()),
    }
}

impl StepConverter for Callback {
    fn version(&self) -> Result<String> {
        Ok(self.version.clone())
    }

    fn convert(&self, step: &Path, out: &Path) -> Result<()> {
        let (step_text, out_text) = (c_path(step)?, c_path(out)?);
        let file = step.display().to_string();
        self.gate.emit(&json!({ "event": "step.converting", "file": file }));
        let mut error = vec![0 as c_char; ERROR_CAPACITY];
        let ok = unsafe { (self.function)(self.context, step_text.as_ptr(), out_text.as_ptr(), error.as_mut_ptr(), error.len()) };
        error[ERROR_CAPACITY - 1] = 0;
        let reason = unsafe { CStr::from_ptr(error.as_ptr()) }.to_string_lossy().into_owned();
        self.gate.emit(&json!({ "event": "step.converted", "file": file, "ok": ok }));
        if !ok {
            if reason.is_empty() {
                bail!("the STEP converter failed without saying why");
            }
            bail!("{reason}");
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bc_engine_set_step_converter(
    engine: *mut BCEngine,
    version: *const c_char,
    function: Option<BCStepConvertFn>,
    context: *mut c_void,
) {
    guarded((), || {
        let (Some(engine), Some(function)) = (unsafe { engine.as_ref() }, function) else {
            return;
        };
        let version = unsafe { text(version) }.unwrap_or_default().to_owned();
        let callback = Callback { function, context, version, gate: engine.gate.clone() };
        bomcad_io::set_step_converter(Arc::new(callback), Some(engine.service.cache_dir()));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bc_engine_free, bc_engine_new, bc_engine_on_event};
    use std::sync::Mutex;

    /// Writes the bracket's scene, or refuses a file named `broken.step` in the converter's words.
    unsafe extern "C" fn convert(_: *mut c_void, step: *const c_char, out: *const c_char, error: *mut c_char, capacity: usize) -> bool {
        let step = unsafe { CStr::from_ptr(step) }.to_str().unwrap();
        if step.ends_with("broken.step") {
            let reason = c"OpenCascade could not read it as STEP";
            let bytes = reason.to_bytes_with_nul();
            assert!(bytes.len() <= capacity);
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), error, bytes.len()) };
            return false;
        }
        let bracket = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/bracket/bracket.mesh");
        std::fs::copy(bracket, unsafe { CStr::from_ptr(out) }.to_str().unwrap()).is_ok()
    }

    unsafe extern "C" fn hear(context: *mut c_void, event: *const c_char) {
        let heard = unsafe { &*(context as *const Mutex<Vec<String>>) };
        heard.lock().unwrap().push(unsafe { CStr::from_ptr(event) }.to_string_lossy().into_owned());
    }

    #[test]
    fn the_registered_callback_reads_step_says_why_it_cannot_and_is_cached() {
        let dir = std::env::temp_dir().join(format!("bomcad-ffi-step-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let options = CString::new(json!({ "cache_dir": dir.join("cache") }).to_string()).unwrap();
        let engine = unsafe { bc_engine_new(options.as_ptr()) };
        let heard: &'static Mutex<Vec<String>> = Box::leak(Box::default());
        unsafe {
            bc_engine_on_event(engine, Some(hear), heard as *const _ as *mut c_void);
            bc_engine_set_step_converter(engine, c"test 1".as_ptr(), Some(convert), std::ptr::null_mut());
        }

        let part = dir.join("part.step");
        std::fs::write(&part, b"ISO-10303-21;").unwrap();
        let scene = bomcad_io::load(&part, &bomcad_io::LoadOptions::default()).unwrap();
        assert_eq!(scene.solids.len(), 10);
        bomcad_io::load(&part, &bomcad_io::LoadOptions::default()).unwrap();
        let events: Vec<String> = heard.lock().unwrap().clone();
        assert_eq!(events.iter().filter(|e| e.contains("step.converting")).count(), 1, "{events:?}");
        assert!(events.iter().any(|e| e.contains("step.converted") && e.contains("\"ok\":true")), "{events:?}");
        assert_eq!(std::fs::read_dir(dir.join("cache/step")).unwrap().count(), 1);

        let broken = dir.join("broken.step");
        std::fs::write(&broken, b"junk").unwrap();
        let message = format!("{:#}", bomcad_io::load(&broken, &bomcad_io::LoadOptions::default()).unwrap_err());
        assert!(message.ends_with("broken.step: OpenCascade could not read it as STEP"), "{message}");

        unsafe { bc_engine_free(engine) };
        std::fs::remove_dir_all(dir).unwrap();
    }
}
