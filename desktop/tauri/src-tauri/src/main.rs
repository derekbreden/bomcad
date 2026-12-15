//! Cross-platform Bomcad desktop shell (Windows, Linux, macOS).
//!
//! Responsibilities:
//! - Spawn and supervise a local loopback `bomcad serve --host 127.0.0.1 --port <ephemeral> --workspace <app_data_dir>`
//!   child process with automatic clean shutdown on exit.
//! - Expose the loopback origin and per-launch ephemeral loopback exchange token to the
//!   unified `web/app` WebView via `get_local_server_info`.
//! - Provide native project folder selection (`open_project_folder`) and `bomcad://` deep-link
//!   routing (`bomcad://deep-link` event + `get_pending_deep_link`).
//! - Maintain zero in-app LLM/chat chrome or agent-prompt menus.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod updates;

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, RunEvent};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_dialog::DialogExt;

const LOOPBACK_HOST: &str = "127.0.0.1";
const EXCHANGE_ENDPOINT: &str = "/api/auth/loopback-exchange";
const HEALTH_ENDPOINT: &str = "/api/status";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(180);
const SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_secs(2);
const MAX_DEEP_LINK_LEN: usize = 4096;

/// Loopback origin and ephemeral auth bootstrap info returned to the WebView.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalServerInfo {
    pub origin: String,
    pub api_base: String,
    pub port: u16,
    pub workspace_dir: String,
    pub active_project_dir: Option<String>,
    pub loopback_exchange_token: String,
    pub exchange_endpoint: String,
    pub ready: bool,
}

#[derive(Debug)]
struct InnerServerState {
    port: u16,
    workspace_dir: PathBuf,
    active_project_dir: Option<PathBuf>,
    loopback_exchange_token: String,
    ready: bool,
    pending_deep_link: Option<String>,
    child: Option<Child>,
}

impl InnerServerState {
    fn snapshot(&self) -> LocalServerInfo {
        let origin = format!("http://{LOOPBACK_HOST}:{}", self.port);
        let api_base = format!("{origin}/api");
        LocalServerInfo {
            origin,
            api_base,
            port: self.port,
            workspace_dir: self.workspace_dir.to_string_lossy().into_owned(),
            active_project_dir: self
                .active_project_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            loopback_exchange_token: self.loopback_exchange_token.clone(),
            exchange_endpoint: EXCHANGE_ENDPOINT.to_owned(),
            ready: self.ready,
        }
    }

    fn shutdown(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        self.ready = false;

        // If already exited, reap cleanly and return.
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }

        // On Unix, request graceful SIGTERM first so SQLite WAL checkpoints cleanly.
        #[cfg(unix)]
        {
            let pid = child.id().to_string();
            let _ = Command::new("kill")
                .args(["-TERM", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();

            let deadline = Instant::now() + SHUTDOWN_GRACE_PERIOD;
            while Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => thread::sleep(Duration::from_millis(25)),
                    Err(_) => break,
                }
            }
        }

        // Force-terminate fallback across all platforms to prevent orphan daemons.
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Thread-safe desktop supervisor owning the local `bomcad serve` child process.
#[derive(Clone, Debug)]
struct AppServerState {
    inner: Arc<Mutex<InnerServerState>>,
}

impl AppServerState {
    fn start(workspace_dir: PathBuf, step_dir: Option<PathBuf>) -> Result<Self, String> {
        ensure_private_workspace_dir(&workspace_dir)?;
        let port = reserve_ephemeral_loopback_port()?;
        let loopback_token = generate_ephemeral_loopback_token()?;
        let bomcad_bin = resolve_bomcad_binary();

        let cors_origins = [
            "tauri://localhost",
            "https://tauri.localhost",
            "http://tauri.localhost",
        ]
        .join(",");

        let mut cmd = Command::new(&bomcad_bin);
        cmd.args([
            "serve",
            "--host",
            LOOPBACK_HOST,
            "--port",
            &port.to_string(),
            "--workspace",
        ])
        .arg(&workspace_dir)
        // Pass secrets exclusively through process environment (never argv).
        .env("BOMCAD_LOOPBACK_TOKEN", &loopback_token)
        .env("BOMCAD_CORS_ORIGINS", cors_origins)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        if let Some(dir) = step_dir {
            cmd.env("BOMCAD_STEP_DIR", dir);
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|err| {
            format!(
                "failed to launch local Bomcad server (`{}`): {err}",
                bomcad_bin.display()
            )
        })?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let state = Self {
            inner: Arc::new(Mutex::new(InnerServerState {
                port,
                workspace_dir,
                active_project_dir: None,
                loopback_exchange_token: loopback_token,
                ready: false,
                pending_deep_link: None,
                child: Some(child),
            })),
        };

        if let Some(pipe) = stdout {
            spawn_log_reader(pipe, Arc::clone(&state.inner));
        }
        if let Some(pipe) = stderr {
            spawn_log_reader(pipe, Arc::clone(&state.inner));
        }

        state.wait_until_ready(STARTUP_TIMEOUT)?;
        Ok(state)
    }

    fn wait_until_ready(&self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        let port = {
            let guard = self.inner.lock().map_err(|_| "server state poisoned")?;
            guard.port
        };

        while Instant::now() < deadline {
            // Abort immediately if the child process exited during boot.
            {
                let mut guard = self.inner.lock().map_err(|_| "server state poisoned")?;
                if let Some(ref mut child) = guard.child {
                    if let Ok(Some(status)) = child.try_wait() {
                        return Err(format!(
                            "local Bomcad server exited prematurely during startup (status: {status})"
                        ));
                    }
                }
            }

            if probe_loopback_health(port) {
                if let Ok(mut guard) = self.inner.lock() {
                    guard.ready = true;
                }
                return Ok(());
            }

            thread::sleep(Duration::from_millis(50));
        }

        self.shutdown();
        Err(format!(
            "timed out waiting for local Bomcad server on http://{LOOPBACK_HOST}:{port}{HEALTH_ENDPOINT}"
        ))
    }

    fn info(&self) -> Result<LocalServerInfo, String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| "failed to read server state".to_owned())?;
        Ok(guard.snapshot())
    }

    fn set_active_project_dir(&self, path: PathBuf) -> Result<(), String> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "failed to update project state".to_owned())?;
        guard.active_project_dir = Some(path);
        Ok(())
    }

    fn set_pending_deep_link(&self, url: String) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.pending_deep_link = Some(url);
        }
    }

    fn take_pending_deep_link(&self) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|mut guard| guard.pending_deep_link.take())
    }

    fn shutdown(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.shutdown();
        }
    }
}

impl Drop for AppServerState {
    fn drop(&mut self) {
        // Only terminate the child when the last Arc reference drops.
        if Arc::strong_count(&self.inner) == 1 {
            self.shutdown();
        }
    }
}

/// Drains a child output pipe so `bomcad serve` never blocks on a full OS pipe buffer,
/// and adopts any authoritative `BOMCAD_LOOPBACK_TOKEN=<tok>` line emitted on startup.
fn spawn_log_reader<R: Read + Send + 'static>(pipe: R, state: Arc<Mutex<InnerServerState>>) {
    thread::spawn(move || {
        let reader = BufReader::new(pipe);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(emitted) = parse_emitted_loopback_token(&line) {
                if let Ok(mut guard) = state.lock() {
                    guard.loopback_exchange_token = emitted;
                }
            }
        }
    });
}

/// Parses an emitted `BOMCAD_LOOPBACK_TOKEN=bcl_...` line if printed by the child server.
fn parse_emitted_loopback_token(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let token = trimmed.strip_prefix("BOMCAD_LOOPBACK_TOKEN=")?.trim();
    if token.starts_with("bcl_")
        && token.len() >= 20
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Some(token.to_owned())
    } else {
        None
    }
}

/// Reserves an ephemeral free loopback port on `127.0.0.1:0`.
fn reserve_ephemeral_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind((LOOPBACK_HOST, 0))
        .map_err(|err| format!("failed to allocate ephemeral loopback port: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("failed to inspect allocated loopback port: {err}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// Generates a fresh 256-bit cryptographically secure per-launch loopback token (`bcl_<64 hex>`).
fn generate_ephemeral_loopback_token() -> Result<String, String> {
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw)
        .map_err(|err| format!("failed generating ephemeral loopback token: {err}"))?;
    let mut out = String::with_capacity(4 + raw.len() * 2);
    out.push_str("bcl_");
    for byte in raw {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

/// Ensures the desktop workspace directory exists with owner-only permissions on Unix.
fn ensure_private_workspace_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|err| format!("failed creating app workspace dir {}: {err}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Returns the Tauri `externalBin` target-triple sidecar filename for the compiled target.
fn sidecar_triple_name() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("bomcad-aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("bomcad-x86_64-apple-darwin")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("bomcad-x86_64-pc-windows-msvc.exe")
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        Some("bomcad-aarch64-pc-windows-msvc.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("bomcad-x86_64-unknown-linux-gnu")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("bomcad-aarch64-unknown-linux-gnu")
    } else {
        None
    }
}

/// Resolves the `bomcad` binary location (env override -> bundled sidecar -> staged binaries -> dev target -> PATH).
fn resolve_bomcad_binary() -> PathBuf {
    if let Ok(explicit) = env::var("BOMCAD_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    let exe_name = if cfg!(windows) {
        "bomcad.exe"
    } else {
        "bomcad"
    };
    let triple_name = sidecar_triple_name();

    if let Ok(current_exe) = env::current_exe() {
        if let Some(parent) = current_exe.parent() {
            // Packaged Tauri `externalBin` sidecar (`.app/Contents/MacOS/bomcad` or `bomcad.exe`).
            let bundled = parent.join(exe_name);
            if bundled.is_file() {
                return bundled;
            }
            // Target-triple-suffixed sidecar alongside the executable during dev/staging.
            if let Some(sidecar) = triple_name {
                let triple_bundled = parent.join(sidecar);
                if triple_bundled.is_file() {
                    return triple_bundled;
                }
            }
            // In development (`desktop/tauri/src-tauri/target/...`), check staged `binaries/` and repo workspace builds.
            for ancestor in parent.ancestors().take(6) {
                if let Some(sidecar) = triple_name {
                    let staged = ancestor.join("binaries").join(sidecar);
                    if staged.is_file() {
                        return staged;
                    }
                }
                for profile in ["release", "debug"] {
                    let candidate = ancestor.join("target").join(profile).join(exe_name);
                    if candidate.is_file() {
                        return candidate;
                    }
                }
            }
        }
    }

    PathBuf::from(exe_name)
}

/// Lightweight raw-TCP HTTP/1.1 probe against `GET /api/status` on `127.0.0.1:<port>`.
fn probe_loopback_health(port: u16) -> bool {
    let addr: SocketAddr = match format!("{LOOPBACK_HOST}:{port}").parse() {
        Ok(addr) => addr,
        Err(_) => return false,
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));

    let req = format!(
        "GET {HEALTH_ENDPOINT} HTTP/1.1\r\nHost: {LOOPBACK_HOST}:{port}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }

    let mut buf = [0u8; 256];
    let Ok(read_len) = stream.read(&mut buf) else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..read_len]);
    head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
}

/// Validates and sanitizes an incoming `bomcad://` deep link before handing it to the WebView.
fn sanitize_deep_link(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DEEP_LINK_LEN {
        return None;
    }
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let rest = trimmed
        .strip_prefix("bomcad://")
        .or_else(|| trimmed.strip_prefix("BOMCAD://"))?;
    if rest.is_empty() {
        return None;
    }
    Some(format!("bomcad://{rest}"))
}

fn dispatch_deep_link(app: &AppHandle, raw_url: &str) {
    let Some(clean) = sanitize_deep_link(raw_url) else {
        return;
    };
    if let Some(state) = app.try_state::<AppServerState>() {
        state.set_pending_deep_link(clean.clone());
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    let _ = app.emit("bomcad://deep-link", clean);
}

/// Returns the loopback server origin and per-launch ephemeral loopback exchange token.
#[tauri::command]
fn get_local_server_info(state: tauri::State<'_, AppServerState>) -> Result<LocalServerInfo, String> {
    state.info()
}

/// Opens a native OS directory picker for selecting a local Bomcad CAD / workspace folder.
#[tauri::command]
async fn open_project_folder(
    app: AppHandle,
    state: tauri::State<'_, AppServerState>,
) -> Result<Option<String>, String> {
    let picked = app
        .dialog()
        .file()
        .set_title("Open Bomcad Project Folder")
        .blocking_pick_folder();

    let Some(file_path) = picked else {
        return Ok(None);
    };

    let path = file_path
        .into_path()
        .map_err(|err| format!("selected folder is not a local filesystem path: {err}"))?;
    let canonical = fs::canonicalize(&path).unwrap_or(path);
    if !canonical.is_dir() {
        return Err("selected path is not a readable directory".to_owned());
    }

    let rendered = canonical.to_string_lossy().into_owned();
    state.set_active_project_dir(canonical)?;
    let _ = app.emit("bomcad://project-folder-selected", rendered.clone());
    Ok(Some(rendered))
}

/// Resolves the bundled replaceable `resources/step` directory so `bomcad serve` can convert
/// STEP files in-process without requiring Node.js.
fn resolve_bundled_step_dir(app: &AppHandle) -> Option<PathBuf> {
    let has_assets = |dir: &Path| {
        dir.join("occt-import-js.wasm").is_file() && dir.join("convert.cjs").is_file()
    };

    if let Ok(resource_dir) = app.path().resource_dir() {
        for cand in [
            resource_dir.join("resources").join("step"),
            resource_dir.join("step"),
        ] {
            if has_assets(&cand) {
                return Some(cand);
            }
        }
    }

    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            for ancestor in parent.ancestors().take(6) {
                for cand in [
                    ancestor.join("resources").join("step"),
                    ancestor.join("step"),
                ] {
                    if has_assets(&cand) {
                        return Some(cand);
                    }
                }
            }
        }
    }

    None
}

/// Runs local offline OCR on an image or PDF file using Apple Vision + PDFKit on macOS.
#[tauri::command]
fn ocr_image_or_pdf(path: String) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("Please select an image or PDF file to read.".to_owned());
    }
    let canonical = fs::canonicalize(trimmed)
        .map_err(|_| "The selected file could not be opened.".to_owned())?;
    if !canonical.is_file() {
        return Err("The selected path is not a readable file.".to_owned());
    }

    #[cfg(target_os = "macos")]
    {
        const JXA_OCR_SCRIPT: &str = r#"
ObjC.import('Foundation');
ObjC.import('Vision');
ObjC.import('PDFKit');
ObjC.import('AppKit');

function recognizeData(nsData) {
  var req = $.VNRecognizeTextRequest.alloc.init;
  req.recognitionLevel = $.VNRequestTextRecognitionLevelAccurate;
  req.usesLanguageCorrection = true;
  var handler = $.VNImageRequestHandler.alloc.initWithDataOptions(nsData, $({}));
  var err = Ref();
  var ok = handler.performRequestsError($([req]), err);
  if (!ok) {
    return '';
  }
  var obs = req.results;
  var count = obs ? obs.count : 0;
  var lines = [];
  for (var i = 0; i < count; i++) {
    var top = obs.objectAtIndex(i).topCandidates(1);
    if (top && top.count > 0) {
      lines.push(ObjC.unwrap(top.objectAtIndex(0).string));
    }
  }
  return lines.join('\n');
}

function run() {
  var env = $.NSProcessInfo.processInfo.environment;
  var rawPath = ObjC.unwrap(env.objectForKey('BOMCAD_OCR_PATH'));
  if (!rawPath) {
    throw new Error('Missing OCR file path');
  }
  var lower = rawPath.toLowerCase();
  var nsData = $.NSData.dataWithContentsOfFile(rawPath);
  if (!nsData) {
    throw new Error('Could not read file contents');
  }
  var isPdf = lower.endsWith('.pdf');
  if (!isPdf && nsData.length >= 4) {
    var head = $.NSString.alloc.initWithDataEncoding(
      nsData.subdataWithRange($.NSMakeRange(0, 4)),
      $.NSASCIIStringEncoding
    );
    if (head && ObjC.unwrap(head) === '%PDF') {
      isPdf = true;
    }
  }

  if (isPdf) {
    var pdf = $.PDFDocument.alloc.initWithData(nsData);
    if (!pdf) {
      throw new Error('Could not open PDF document');
    }
    var pageCount = Math.min(pdf.pageCount, 12);
    var pages = [];
    for (var p = 0; p < pageCount; p++) {
      var page = pdf.pageAtIndex(p);
      if (!page) continue;
      var text = page.string ? ObjC.unwrap(page.string) : '';
      var compact = text.replace(/\s+/g, '');
      if (compact.length >= 20) {
        pages.push(text.trim());
      } else {
        var bounds = page.boundsForBox($.kPDFDisplayBoxMediaBox);
        var scale = 200.0 / 72.0;
        var w = Math.max(1, Math.round(bounds.size.width * scale));
        var h = Math.max(1, Math.round(bounds.size.height * scale));
        var img = page.thumbnailOfSizeForBox($.NSMakeSize(w, h), $.kPDFDisplayBoxMediaBox);
        if (img) {
          var tiff = img.TIFFRepresentation;
          if (tiff) {
            var ocrText = recognizeData(tiff);
            if (ocrText.trim().length > 0) {
              pages.push(ocrText.trim());
            }
          }
        }
      }
    }
    return pages.join('\n\n');
  }
  return recognizeData(nsData);
}
run();
"#;
        let output = Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", JXA_OCR_SCRIPT])
            .env("BOMCAD_OCR_PATH", &canonical)
            .stdin(Stdio::null())
            .output()
            .map_err(|_| "Local macOS text recognition could not be started.".to_owned())?;

        if !output.status.success() {
            return Err("Text recognition could not read text from this file.".to_owned());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    #[cfg(target_os = "windows")]
    {
        Err(
            "Local desktop image OCR on Windows uses the Windows OCR language pack (WinRT); \
             text-based PDFs are extracted automatically by Bomcad, or you can enter receipt details directly."
                .to_owned(),
        )
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err(
            "Local desktop image OCR is not available on this operating system; \
             text-based PDFs are extracted automatically by Bomcad, or you can enter receipt details directly."
                .to_owned(),
        )
    }
}

/// Returns and clears any cold-start `bomcad://...` deep link captured before the WebView mounted.
#[tauri::command]
fn get_pending_deep_link(state: tauri::State<'_, AppServerState>) -> Option<String> {
    state.take_pending_deep_link()
}

#[tauri::command]
fn compose_support_email(url: String) -> Result<(), String> {
    if !url.starts_with("mailto:derekbreden+bomcad@gmail.com?subject=")
        || url.len() > 16000
        || url.chars().any(|c| c.is_control() || c == '"' || c.is_whitespace())
    {
        return Err("Invalid support address".into());
    }
    #[cfg(target_os = "macos")]
    let mut opener = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut opener = {
        let mut command = Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut opener = Command::new("xdg-open");
    let status = opener.arg(url).status().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("Could not start the email app".into());
    }
    Ok(())
}

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_deep_link::init())
        .setup(|app| {
            let app_data_dir = app
                .path()
                .app_data_dir()
                .map_err(|err| format!("unable to resolve app_data_dir: {err}"))?;
            let workspace_dir = app_data_dir.join("workspace");
            let step_dir = resolve_bundled_step_dir(app.handle());

            let server = AppServerState::start(workspace_dir, step_dir)?;
            app.manage(server);

            // Capture any cold-start `bomcad://...` URL passed at launch.
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                for url in urls {
                    dispatch_deep_link(app.handle(), url.as_str());
                }
            }

            // Route subsequent OS deep links while the app is running.
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    dispatch_deep_link(&handle, url.as_str());
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            compose_support_email,
            updates::check_for_update,
            updates::install_update,
            get_local_server_info,
            open_project_folder,
            get_pending_deep_link,
            ocr_image_or_pdf
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Bomcad Tauri application");

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::Exit) {
            if let Some(state) = app_handle.try_state::<AppServerState>() {
                state.shutdown();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_unique_256bit_loopback_tokens() {
        let a = generate_ephemeral_loopback_token().expect("token a");
        let b = generate_ephemeral_loopback_token().expect("token b");
        assert!(a.starts_with("bcl_"));
        assert_eq!(a.len(), 68);
        assert!(a[4..].bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn parses_valid_emitted_loopback_tokens_only() {
        let valid = format!("BOMCAD_LOOPBACK_TOKEN=bcl_{}", "a1".repeat(32));
        assert_eq!(
            parse_emitted_loopback_token(&valid),
            Some(format!("bcl_{}", "a1".repeat(32)))
        );
        assert_eq!(parse_emitted_loopback_token("bomcad-server listening"), None);
        assert_eq!(parse_emitted_loopback_token("BOMCAD_LOOPBACK_TOKEN=short"), None);
        assert_eq!(
            parse_emitted_loopback_token("BOMCAD_LOOPBACK_TOKEN=bcl_bad token with spaces"),
            None
        );
    }

    #[test]
    fn sanitizes_bomcad_deep_links_strictly() {
        assert_eq!(
            sanitize_deep_link("bomcad://tenants/acme/books/invoices/INV-1001"),
            Some("bomcad://tenants/acme/books/invoices/INV-1001".to_owned())
        );
        assert_eq!(
            sanitize_deep_link("  BOMCAD://parts/PM-0001  "),
            Some("bomcad://parts/PM-0001".to_owned())
        );
        assert_eq!(sanitize_deep_link("bomcad://"), None);
        assert_eq!(sanitize_deep_link("https://evil.example/phish"), None);
        assert_eq!(sanitize_deep_link("javascript:alert(1)"), None);
        assert_eq!(sanitize_deep_link("bomcad://ok\nnewline"), None);
        assert_eq!(
            sanitize_deep_link(&format!("bomcad://{}", "x".repeat(MAX_DEEP_LINK_LEN + 1))),
            None
        );
    }

    #[test]
    fn reserves_ephemeral_loopback_port() {
        let port = reserve_ephemeral_loopback_port().expect("ephemeral port");
        assert!(port > 0);
    }
}
