//! The resident service: one process per user and build, on a Unix socket under
//! `/tmp/bomcad-<uid>/`, started by the first call and shared by every caller on the machine.
//! It keeps decoded scenes warm and exits after a quiet spell.
//!
//! The socket carries one newline-terminated JSON request and one JSON reply per connection.
#[cfg(unix)]
use anyhow::{Context, bail, ensure};
use anyhow::Result;
use bomcad_mcp::{Server, ToolResult};
use bomcad_service::{Service, scenes};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    process::{Command, Stdio},
    thread,
    time::Duration,
};
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Instant, UNIX_EPOCH},
};

/// Names this executable: a rebuilt binary gets a new id, and so a socket of its own.
pub fn build_id() -> String {
    let mut h = Sha256::new();
    h.update(env!("CARGO_PKG_VERSION"));
    if let Ok(exe) = std::env::current_exe().and_then(|p| p.canonicalize()) {
        h.update(exe.to_string_lossy().as_bytes());
        if let Ok(m) = exe.metadata() {
            h.update(m.len().to_le_bytes());
            let modified = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .unwrap_or_default();
            h.update(modified.as_nanos().to_le_bytes());
        }
    }
    format!("{:x}", h.finalize())
}

pub fn configuration(cache_mb: u64) -> Value {
    json!({"cache_mb": cache_mb})
}

/// Wrap a result the way every scene command prints it.
pub fn reply(result: Result<Value>, started: Instant) -> Value {
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(result) => json!({"ok": true, "elapsed_ms": elapsed_ms, "result": result}),
        Err(e) => json!({"ok": false, "elapsed_ms": elapsed_ms, "error": format!("{e:#}")}),
    }
}

/// The engine one process holds: the service, the agent tools over it, and who it is.
pub struct Engine {
    service: Service,
    tools: OnceLock<Server>,
    build_id: String,
    configuration: Value,
}

impl Engine {
    pub fn new(cache_mb: u64) -> Result<Engine> {
        let cache = runtime_dir().join("cache");
        private_directory(&runtime_dir())?;
        Ok(Engine { service: Service::with_budget(&cache, cache_mb)?, tools: OnceLock::new(), build_id: build_id(), configuration: configuration(cache_mb) })
    }

    /// The agent tools over this engine's service, as `bomcad mcp` serves them.
    pub fn tools(&self) -> &Server {
        self.tools.get_or_init(|| crate::mcp::server(self.service.clone()).expect("the agent tools are a valid tool set"))
    }

    /// One agent tool's answer: `name`'s result, a picture written to `out`, or its error.
    fn tool(&self, request: &Value, started: Instant) -> Value {
        let name = request["name"].as_str().unwrap_or_default();
        let empty = serde_json::Map::new();
        let arguments = request["arguments"].as_object().unwrap_or(&empty);
        let elapsed = || started.elapsed().as_secs_f64() * 1000.0;
        let refused = |message: String, hint: String| json!({"ok": false, "elapsed_ms": elapsed(), "error": {"code": "tool", "message": message, "hint": hint}});
        let result = match self.tools().answer(name, arguments) {
            None => {
                let names: Vec<String> = bomcad_tools::listing().into_iter().map(|t| t.name).collect();
                return refused(format!("no tool named {name:?}"), format!("the tools are {}", names.join(", ")));
            }
            Some(ToolResult::Error { message, next }) => return refused(message, next.unwrap_or_default()),
            Some(ToolResult::Json(value)) => value,
            Some(ToolResult::Text(text)) => json!({"text": text}),
            Some(ToolResult::Image { data, caption, .. }) => {
                let Some(out) = request["out"].as_str().filter(|o| Path::new(o).is_absolute()) else {
                    return refused("a picture needs out, an absolute path to write the PNG to".into(), "pass --out FILE.png".into());
                };
                if let Err(e) = fs::write(out, &data) {
                    return refused(format!("writing {out}: {e}"), "pass --out with a folder that exists and can be written".into());
                }
                json!({"out": out, "bytes": data.len(), "caption": caption})
            }
        };
        json!({"ok": true, "elapsed_ms": elapsed(), "result": result})
    }

    fn identity(&self) -> Value {
        json!({"build_id": self.build_id, "pid": std::process::id(), "protocol": 1, "configuration": self.configuration})
    }

    /// The whole reply to one request. A scene question answers as the scene commands print
    /// (`error` as text); every other op answers as the service does (`error` as an object).
    pub fn reply(&self, request: &Value) -> Value {
        let started = Instant::now();
        match request["op"].as_str() {
            Some("ping") => reply(Ok(self.identity()), started),
            Some("status") => {
                let mut out = self.identity();
                let status = self.service.scene_status();
                out["cache"] = status["cache"].clone();
                out["render"] = status["render"].clone();
                reply(Ok(out), started)
            }
            Some("shutdown") => reply(Ok(json!({"stopping": true})), started),
            Some("tool") => self.tool(request, started),
            Some(op) if scenes::OPS.contains(&op) => reply(self.service.scene_question(request), started),
            _ => serde_json::from_str(&self.service.call(&request.to_string())).unwrap_or_else(|e| reply(Err(e.into()), started)),
        }
    }
}

#[cfg(unix)]
pub fn runtime_dir() -> PathBuf {
    // geteuid has no preconditions and reads no credentials.
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/bomcad-{uid}"))
}

#[cfg(not(unix))]
pub fn runtime_dir() -> PathBuf {
    std::env::temp_dir().join("bomcad")
}

/// The socket of this build and configuration. Short enough for macOS's 104-byte limit.
pub fn default_socket(configuration: &Value) -> PathBuf {
    let mut h = Sha256::new();
    h.update(build_id());
    h.update(configuration.to_string());
    let digest = format!("{:x}", h.finalize());
    runtime_dir().join(format!("engine-{}.sock", &digest[..16]))
}

pub fn private_directory(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(unix)]
fn lock_file(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)?)
}

/// Take an exclusive lock on `file`; with `wait` false, fail at once when another holds it.
#[cfg(unix)]
fn lock(file: &File, wait: bool) -> std::io::Result<()> {
    let op = libc::LOCK_EX | if wait { 0 } else { libc::LOCK_NB };
    // flock reads one descriptor this process owns.
    if unsafe { libc::flock(file.as_raw_fd(), op) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn read_message(stream: &mut UnixStream, limit: u64) -> Result<Value> {
    let mut line = String::new();
    if BufReader::new(stream.take(limit)).read_line(&mut line)? == 0 {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    ensure!(
        line.ends_with('\n'),
        "incomplete or oversized socket message"
    );
    Ok(serde_json::from_str(&line)?)
}

#[cfg(unix)]
fn send(socket: &Path, request: &Value) -> Result<Value> {
    let mut stream = UnixStream::connect(socket)?;
    // A picture may wait on the GPU; a question is answered or stuck.
    let wait = if matches!(request["op"].as_str(), Some("render" | "list" | "check" | "check.run" | "thumb" | "tool")) {
        None
    } else {
        Some(Duration::from_secs(600))
    };
    stream.set_read_timeout(wait)?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    read_message(&mut stream, 256 * 1024 * 1024)
}

pub struct Client {
    pub executable: PathBuf,
    pub socket: PathBuf,
    pub cache_mb: u64,
    pub idle_minutes: f64,
    /// Answer in this process, holding scenes only for its lifetime.
    pub no_daemon: bool,
    local: RefCell<Option<Engine>>,
}

impl Client {
    pub fn new(
        executable: PathBuf,
        socket: PathBuf,
        cache_mb: u64,
        idle_minutes: f64,
        no_daemon: bool,
    ) -> Client {
        Client {
            executable,
            socket,
            cache_mb,
            idle_minutes,
            no_daemon,
            local: RefCell::new(None),
        }
    }

    /// Send one request and return the whole reply: `{"ok", "elapsed_ms", "result" | "error"}`.
    pub fn call(&self, request: &Value) -> Result<Value> {
        #[cfg(not(unix))]
        let force_local = true;
        #[cfg(unix)]
        let force_local = self.no_daemon;

        if force_local {
            let mut local = self.local.borrow_mut();
            if local.is_none() {
                *local = Some(Engine::new(self.cache_mb)?);
            }
            return Ok(local.as_ref().unwrap().reply(request));
        }

        #[cfg(unix)]
        {
            self.ensure_daemon()?;
            send(&self.socket, request).or_else(|e| {
                // A daemon that went idle between the ping and this request has closed its socket.
                // Questions change nothing, so the request goes once more, to a fresh daemon.
                let gone = e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                    use std::io::ErrorKind::*;
                    matches!(
                        e.kind(),
                        NotFound | ConnectionRefused | ConnectionReset | BrokenPipe | UnexpectedEof
                    )
                });
                if !gone {
                    return Err(e);
                }
                self.ensure_daemon()?;
                send(&self.socket, request)
            })
        }
        #[cfg(not(unix))]
        unreachable!()
    }

    pub fn running(&self) -> bool {
        #[cfg(unix)]
        {
            send(&self.socket, &json!({"op": "ping"})).is_ok()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Ask a running daemon; `None` when none answers.
    pub fn ask_running(&self, request: &Value) -> Option<Value> {
        #[cfg(unix)]
        {
            send(&self.socket, request).ok()
        }
        #[cfg(not(unix))]
        {
            let _ = request;
            None
        }
    }

    #[cfg(unix)]
    fn compatible(&self, response: &Value) -> Result<()> {
        ensure!(
            response["ok"] == true && response["result"]["build_id"] == build_id(),
            "{} is served by bomcad build {}; this is build {}; stop that daemon or use another --socket",
            self.socket.display(),
            response["result"]["build_id"],
            build_id()
        );
        ensure!(
            response["result"]["configuration"] == configuration(self.cache_mb),
            "{} is served with configuration {}; this call asks for {}; stop that daemon or use another --socket",
            self.socket.display(),
            response["result"]["configuration"],
            configuration(self.cache_mb)
        );
        Ok(())
    }

    #[cfg(unix)]
    fn ensure_daemon(&self) -> Result<()> {
        let ping = || send(&self.socket, &json!({"op": "ping"}));
        if let Ok(p) = ping() {
            return self.compatible(&p);
        }
        let parent = self
            .socket
            .parent()
            .context("the socket needs a parent directory")?;
        fs::create_dir_all(parent)?;
        let startup = lock_file(&self.socket.with_extension("start.lock"))?;
        lock(&startup, true)?;
        if let Ok(p) = ping() {
            return self.compatible(&p);
        }
        // A daemon removes its socket before it lets go of its scenes; wait for its lifetime
        // lock too, so the replacement can take that lock.
        let ownership = lock_file(&self.socket.with_extension("daemon.lock"))?;
        let waiting = Instant::now();
        loop {
            match lock(&ownership, false) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    ensure!(
                        waiting.elapsed() < Duration::from_secs(10),
                        "the previous bomcad daemon has not exited"
                    );
                    thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(e.into()),
            }
        }
        drop(ownership);
        let log_path = parent.join("daemon.log");
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&log_path)?;
        let mut command = Command::new(&self.executable);
        command
            .arg("--socket")
            .arg(&self.socket)
            .arg("--cache-mb")
            .arg(self.cache_mb.to_string())
            .arg("--idle-minutes")
            .arg(self.idle_minutes.to_string())
            .arg("daemon")
            .env_remove("BOMCAD_SCENE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log);
        // Detach from the caller's terminal and session. setsid is async-signal-safe and the
        // callback allocates nothing.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        command.spawn().context("starting the bomcad daemon")?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if let Ok(p) = ping() {
                return self.compatible(&p);
            }
            thread::sleep(Duration::from_millis(20));
        }
        bail!(
            "the bomcad daemon did not start; see {}",
            log_path.display()
        )
    }
}

/// Run the service in this process until it is stopped or idle for `idle_minutes` (0: never).
#[cfg(unix)]
pub fn serve(socket: &Path, cache_mb: u64, idle_minutes: f64) -> Result<()> {
    let parent = socket
        .parent()
        .context("the socket needs a parent directory")?;
    fs::create_dir_all(parent)?;
    let ownership = lock_file(&socket.with_extension("daemon.lock"))?;
    lock(&ownership, false).context("another bomcad daemon owns this socket")?;
    if socket.exists() {
        fs::remove_file(socket)?;
    }
    let listener =
        UnixListener::bind(socket).with_context(|| format!("binding {}", socket.display()))?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    let engine = Engine::new(cache_mb)?;
    eprintln!(
        "bomcad: pid {} listening at {}",
        std::process::id(),
        socket.display()
    );
    let idle = Duration::from_secs_f64(idle_minutes * 60.0);
    let mut last = Instant::now();
    loop {
        if idle_minutes > 0.0 && !pending(&listener, idle.saturating_sub(last.elapsed()))? {
            if last.elapsed() < idle {
                continue;
            }
            // The socket goes first, so a new caller starts a fresh daemon; whoever connected
            // before it went is still answered.
            fs::remove_file(socket)?;
            listener.set_nonblocking(true)?;
            while let Ok((stream, _)) = listener.accept() {
                answer(stream, &engine);
            }
            eprintln!(
                "bomcad: pid {} exiting after {idle_minutes} idle minutes",
                std::process::id()
            );
            return Ok(());
        }
        let (stream, _) = listener.accept()?;
        if answer(stream, &engine) {
            break;
        }
        last = Instant::now();
    }
    fs::remove_file(socket)?;
    drop(listener);
    drop(ownership);
    Ok(())
}

/// Wait up to `timeout` for a caller; true when one is waiting.
#[cfg(unix)]
fn pending(listener: &UnixListener, timeout: Duration) -> Result<bool> {
    let mut fd = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    loop {
        // poll reads one descriptor this process owns and writes only `revents`.
        let n = unsafe { libc::poll(&mut fd, 1, ms) };
        if n >= 0 {
            return Ok(n > 0);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e.into());
        }
    }
}

/// Answer one caller; true when it asked the service to stop.
#[cfg(unix)]
fn answer(mut stream: UnixStream, engine: &Engine) -> bool {
    // An accepted socket inherits a non-blocking listener's mode on macOS.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let started = Instant::now();
    let request = read_message(&mut stream, 16 * 1024 * 1024);
    let stopping = request.as_ref().is_ok_and(|r| r["op"] == "shutdown");
    let response = match request {
        Ok(request) => engine.reply(&request),
        Err(e) => reply(Err(e), started),
    };
    // A caller that hung up does not stop the shared service.
    if serde_json::to_writer(&mut stream, &response).is_ok() {
        let _ = stream.write_all(b"\n");
    }
    stopping
}

#[cfg(not(unix))]
pub fn serve(_socket: &Path, _cache_mb: u64, _idle_minutes: f64) -> Result<()> {
    anyhow::bail!("resident Unix socket daemon is not supported on Windows; run commands directly or use `bomcad serve`")
}
