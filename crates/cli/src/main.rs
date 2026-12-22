//! bomcad: geometry instruments for agents over any CAD export.
//!
//! A scene command prints one JSON object on stdout: `{"ok":true,"elapsed_ms":N,"result":{...}}`,
//! or `{"ok":false,"error":"..."}` with exit status 1. A project command (`project`, `parts`,
//! `link`, `checks`) prints lines for a person, or with `--json` the engine's reply unchanged.
mod books;
mod daemon;
mod erp;
mod mcp;
mod migrate;
mod places;
mod project;
mod sandbox;
mod say;
mod tools;
mod verify;

use anyhow::{Context, Result, bail};
use bomcad_query::Query;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use daemon::Client;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Parser)]
#[command(
    name = "bomcad",
    version,
    about = "Local-first verified accounting, inventory/manufacturing ERP, and 3D CAD workspace.\n\nStart with `bomcad serve --workspace <dir>`, `bomcad verify --manifest`, `bomcad migrate quickbooks`, `bomcad books`, or `bomcad reference` for 3D CAD tools."
)]
struct Args {
    /// Scene alias from bomcad.toml, or a path. Defaults to BOMCAD_SCENE, then bomcad.toml.
    #[arg(short = 's', long, global = true, hide_short_help = true, help_heading = "CAD & Scene Options")]
    scene: Option<String>,
    /// Unit of length (mm, cm, m, in, ft) for a file that states none: STL, OBJ, and glTF, whose standard says metres.
    #[arg(long, global = true, hide_short_help = true, help_heading = "CAD & Scene Options")]
    units: Option<String>,
    /// Axis that points up (y or z) for a file that states none: STL, OBJ, and glTF, whose standard says y.
    #[arg(long, global = true, hide_short_help = true, help_heading = "CAD & Scene Options")]
    up: Option<String>,
    /// Directory to find bomcad.toml or `.bomcad/tenants/` from and read relative paths against (default: here).
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    /// Answer in this process instead of the shared resident daemon.
    #[arg(long, global = true, hide_short_help = true, help_heading = "CAD & Scene Options")]
    no_daemon: bool,
    /// Socket of the resident daemon (default: one per build under /tmp/bomcad-<uid>/).
    #[arg(long, global = true, hide_short_help = true, help_heading = "CAD & Scene Options")]
    socket: Option<PathBuf>,
    /// Memory the daemon may hold in decoded scenes before it lets the oldest go, in MiB.
    #[arg(long, global = true, default_value_t = 768, hide_short_help = true, help_heading = "CAD & Scene Options")]
    cache_mb: u64,
    /// Minutes without a request before a daemon this call starts exits; 0 keeps it running.
    #[arg(long, global = true, default_value_t = 15.0, hide_short_help = true, help_heading = "CAD & Scene Options")]
    idle_minutes: f64,
    /// Print the whole reply as JSON instead of lines.
    #[arg(long, global = true)]
    json: bool,
    /// Print the link to what the command shows instead of the answer.
    #[arg(long, global = true, hide_short_help = true, help_heading = "CAD & Scene Options")]
    link: bool,
    /// Write links in the direct carrier, `bomcad:`, instead of `https://bomcad.com/open#`.
    #[arg(long, global = true, hide_short_help = true, help_heading = "CAD & Scene Options")]
    direct: bool,
    /// Read the project's manifest from this file instead of its bomcad.toml.
    #[arg(long, global = true, value_name = "BOMCAD.TOML", hide_short_help = true, help_heading = "CAD & Scene Options")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Solids by name or #index: world bounds, size, triangle and face counts.
    Where {
        #[arg(default_value = "")]
        pattern: String,
    },
    /// Solids within a solid clearance of a part, nearest first.
    Around {
        part: String,
        /// Clearance in mm.
        #[arg(long, default_value_t = 25.0)]
        within: f64,
    },
    /// Named construction features (`body::feature`) and their bounds.
    Features {
        #[arg(default_value = "")]
        pattern: String,
    },
    /// Surface distance, closest points and solid clearance between two solids, in mm. With a
    /// glob (`*`, `?`) on a side: the least clearance among every pair named, and which pair.
    Gap { a: String, b: String },
    /// Intersection volume of two solids in mm³, containment included. With a glob (`*`, `?`) on
    /// a side, as rules files write them: every pair named that cuts in, worst first.
    /// `bomcad overlap '*' '*'` answers whether anything collides.
    Overlap { a: String, b: String },
    /// Test a translation of a part against the scene, changing nothing: `bomcad move pump -1 0 0`.
    Move {
        part: String,
        /// Translation in mm.
        #[arg(num_args = 3, allow_negative_numbers = true, value_names = ["X", "Y", "Z"], required_unless_present = "by", conflicts_with = "by")]
        at: Vec<f64>,
        /// Translation in mm, as --by X Y Z.
        #[arg(long, num_args = 3, allow_hyphen_values = true, value_names = ["X", "Y", "Z"])]
        by: Vec<f64>,
        /// Test only against this solid.
        #[arg(long)]
        against: Option<String>,
        /// Smallest intersection reported, in mm³.
        #[arg(long, default_value_t = 1e-6)]
        min_volume: f64,
    },
    /// Triangle segments where normal·point = offset: `bomcad section carriage 0 0 1 10`.
    Section {
        part: String,
        /// The plane's normal then its offset in mm: NX NY NZ OFFSET.
        #[arg(num_args = 4, allow_negative_numbers = true, value_names = ["NX", "NY", "NZ", "OFFSET"], required_unless_present_all = ["normal", "offset"], conflicts_with_all = ["normal", "offset"])]
        plane: Vec<f64>,
        /// The plane's normal, as --normal X Y Z.
        #[arg(long, num_args = 3, allow_hyphen_values = true, value_names = ["X", "Y", "Z"], requires = "offset")]
        normal: Vec<f64>,
        /// Plane offset in mm along the normal.
        #[arg(long, allow_hyphen_values = true, requires = "normal")]
        offset: Option<f64>,
    },
    /// The nearest surface hit along a ray, with the surface's outward normal; the direction need
    /// not be unit length: `bomcad ray 35 40 100 0 0 -1`.
    Ray {
        /// Origin then direction: X Y Z DX DY DZ.
        #[arg(num_args = 6, allow_negative_numbers = true, value_names = ["X", "Y", "Z", "DX", "DY", "DZ"], required_unless_present_all = ["origin", "direction"], conflicts_with_all = ["origin", "direction"])]
        at: Vec<f64>,
        /// Where the ray starts, as --origin X Y Z.
        #[arg(long, num_args = 3, allow_hyphen_values = true, value_names = ["X", "Y", "Z"], requires = "direction")]
        origin: Vec<f64>,
        /// The ray's direction, as --direction X Y Z.
        #[arg(long, num_args = 3, allow_hyphen_values = true, value_names = ["X", "Y", "Z"], requires = "origin")]
        direction: Vec<f64>,
        /// Test only this solid or feature.
        #[arg(long)]
        part: Option<String>,
        /// Farthest hit in mm.
        #[arg(long, default_value_t = 1e6)]
        max_distance: f64,
    },
    /// What the scene file is: format, digest, units, up axis, solids, triangles, bounds.
    Info,
    /// Write the scene as .glb or as a .mesh scene file.
    Convert { out: PathBuf },
    /// Send one JSON request to the engine and print its JSON reply: `{"op": "parts.list",
    /// "project": "p1"}`, or a scene question such as `{"op": "gap", "a": "pump", "b": "cover"}`.
    /// `bomcad reference requests` lists every op with its fields and reply.
    Request {
        #[arg(value_name = "JSON")]
        text: String,
    },
    /// Check the rules in a rules file (default bomcad.rules.toml beside bomcad.toml).
    /// Exit 0: all pass. 1: a rule failed. 2: the rules or scene could not be read. 3: a rule could not be measured.
    Check {
        rules: Option<PathBuf>,
        /// Draw one PNG per failed rule into this directory.
        #[arg(long)]
        pictures: Option<PathBuf>,
    },
    /// Draw the scene to PNGs on the GPU: the pictures written, their sizes and legends.
    Render(Box<bomcad_render::cli::RenderArgs>),
    /// Pick text: compose, link, read against the scene, or a demo of every kind.
    Pick(bomcad_pick::cli::PickArgs),
    /// Serve the agent tools over MCP (newline-delimited JSON-RPC on stdin and stdout), in this process.
    Mcp,
    /// Launch the Bomcad HTTP + SSE server and browser workbench for a workspace.
    Serve(erp::ServeArgs),
    /// Check a hosted company or issue a one-time sign-in link for a verified email.
    Hosted {
        #[arg(long)]
        workspace: PathBuf,
        #[arg(long)]
        invite: Option<String>,
    },
    /// Run live ERP operations from the command line (reconcile-hsm, configure, compliance).
    Erp(erp::ErpArgs),
    /// Import QuickBooks (.IIF/CSV/QBO JSON) or SAP LTMC extracts into a tenant vault with automatic tie-out.
    Migrate(migrate::MigrateArgs),
    /// Import bank statements (CSV/OFX/JSON) and export CPA `.zip` packages or QuickBooks `.IIF` files.
    Books(books::BooksArgs),
    /// Import and inspect SAP HANA SQL full-copy production sandboxes.
    Sandbox(sandbox::SandboxArgs),
    /// Verify a workspace's event chain, ledger balances, closed periods, stock layers, deposits, and subledgers (or print `--manifest`).
    Verify(verify::VerifyArgs),
    /// The resident daemon's state, if one is running.
    Status,
    /// Stop the resident daemon.
    Stop,
    /// Run the resident daemon in the foreground.
    Daemon,
    /// This build's socket and executable; starts nothing.
    Endpoint,
    /// What a project folder holds (default: the nearest bomcad.toml's folder, else here): places,
    /// counts, every problem in its files with the file and line, and where its checks stand.
    /// Reads only; opens no app. The agent tool `project`.
    #[command(alias = "open")]
    Project { folder: Option<PathBuf> },
    /// The agent tool `part`.
    Part {
        words: Vec<String>,
    },
    /// The agent tool `bom`.
    Bom {
        words: Vec<String>,
    },
    /// The agent tool `picture`.
    Picture {
        words: Vec<String>,
        /// Write the PNG here (default: picture-VIEW-NAME.png here).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// The agent tool `measure`.
    Measure {
        words: Vec<String>,
    },
    /// The agent tool `compare`.
    Compare {
        words: Vec<String>,
        /// With picture=1: write the PNG here (default: compare-NAME.png here).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// The agent tool `fit`.
    Fit {
        words: Vec<String>,
    },
    /// The agent tool `print`.
    Print {
        words: Vec<String>,
    },
    /// The agent tool `reference`; with no topic, where to start and the topics.
    Reference {
        words: Vec<String>,
    },
    /// The project's parts in the sidebar's sections; QUERY keeps those whose id, name,
    /// description, alias, maker number or model file holds it.
    Parts { query: Option<String> },
    /// The link to a view: `bomcad link 3d PM-0003 highlight=bracket cam=1,-1,0.6`. Options are
    /// written KEY=VALUE without encoding; `bomcad reference links` lists them. Inside a project
    /// the name is checked and the link says which folder it is in. The agent tool `link`.
    Link {
        /// 3d, print, fit, check, change, guide, cost, build or parts.
        view: String,
        /// NAME, then KEY=VALUE options.
        rest: Vec<String>,
    },
    /// Measure the project's checks: rules, fits, the catalog, prints, and the solids a bom names.
    /// Exit 0: all pass. 1: a check failed. 2: the project could not be opened. 3: a check could not be measured.
    Checks {
        /// Only this check.
        #[arg(long)]
        id: Option<String>,
    },
}

fn triple(v: Vec<f64>) -> Result<[f64; 3]> {
    v.try_into()
        .map_err(|_| anyhow::anyhow!("expected three numbers"))
}

pub struct Invocation {
    pub start: PathBuf,
    pub scene: Option<String>,
    pub units: Option<String>,
    pub up: Option<String>,
    pub json: bool,
    pub link: bool,
    pub direct: bool,
    pub config: Option<PathBuf>,
}

impl Invocation {
    pub fn spec(&self) -> Result<project::SceneSpec> {
        project::resolve(
            self.scene.as_deref(),
            &self.start,
            self.units.as_deref(),
            self.up.as_deref(),
            self.config.as_deref(),
        )
    }
}

/// A scene request: the question's fields plus the scene's.
fn with_scene(spec: &project::SceneSpec, mut request: Value) -> Value {
    if let Some(object) = request.as_object_mut() {
        object.extend(spec.fields());
    }
    request
}

/// Ask the service about a scene and print its path as the caller knows it.
pub fn ask(client: &Client, spec: &project::SceneSpec, request: &Value) -> Result<Value> {
    let mut response = client.call(request)?;
    if response["result"]["scene"].is_string() {
        response["result"]["scene"] = json!(spec.shown);
    }
    if let Some(error) = response["error"].as_str() {
        response["error"] = json!(error.replace(&*spec.path.to_string_lossy(), &spec.shown));
    }
    Ok(response)
}

fn print(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

fn failure(error: &anyhow::Error, started: Instant) -> Value {
    json!({"ok": false, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0, "error": format!("{error:#}")})
}

fn convert(context: &Invocation, typed: &Path, started: Instant) -> Result<Value> {
    let spec = context.spec()?;
    let out = &context.start.join(typed);
    let scene = bomcad_io::load(
        &spec.path,
        &bomcad_io::LoadOptions {
            units: spec.units,
            up: spec.up,
        },
    )?;
    let name = out.to_string_lossy().to_lowercase();
    let (bytes, format) = if name.ends_with(".glb") {
        (bomcad_io::write_glb(&scene)?, "glb")
    } else if name.ends_with(".mesh") {
        (bomcad_io::write_payload(&scene)?, "payload")
    } else {
        bail!("convert writes .glb or .mesh, not {}", out.display())
    };
    std::fs::write(out, &bytes).with_context(|| format!("writing {}", out.display()))?;
    Ok(
        json!({"ok": true, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0, "result": {
        "scene": spec.shown, "digest": scene.digest, "out": typed, "out_digest": format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&bytes)), "format": format, "bytes": bytes.len(),
        "solids": scene.solids.len(), "triangles": scene.triangle_count()}}),
    )
}

fn check(
    client: &Client,
    context: &Invocation,
    rules: Option<PathBuf>,
    pictures: Option<PathBuf>,
    started: Instant,
) -> (Value, i32) {
    let fail = |e: anyhow::Error| (failure(&e, started), 2);
    let project = match project::Project::find(&context.start, context.config.as_deref()) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let path = rules.map(|r| context.start.join(r)).unwrap_or_else(|| {
        project
            .as_ref()
            .map_or_else(|| context.start.clone(), |p| p.dir().to_path_buf())
            .join(project::RULES_FILE)
    });
    let file = match read_rules(&path) {
        Ok(f) => f,
        Err(e) => return fail(e),
    };
    let env = std::env::var("BOMCAD_SCENE")
        .ok()
        .filter(|v| !v.is_empty());
    let spec = match (context.scene.as_deref().or(env.as_deref()), &file.scene) {
        (None, Some(named)) => {
            let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
            project::named(project.as_ref(), named, &base).and_then(|mut s| {
                project::apply(
                    &mut s,
                    context.units.as_deref(),
                    context.up.as_deref(),
                    project.as_ref(),
                    &context.start,
                )?;
                Ok(s)
            })
        }
        _ => context.spec(),
    };
    let spec = match spec {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let request = with_scene(&spec, json!({"op": "check", "rules": file.rules}));
    let mut response = match ask(client, &spec, &request) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    if response["ok"] != true {
        return (response, 2);
    }
    let typed = path
        .strip_prefix(&context.start)
        .unwrap_or(&path)
        .to_string_lossy()
        .into_owned();
    response["result"]["rules_file"] = json!(project::shown(
        &path.canonicalize().unwrap_or(path.clone()),
        project.as_ref(),
        &context.start,
        &typed
    ));
    if let Some(dir) = pictures {
        response["result"]["pictures"] =
            render::pictures(client, &spec, &response["result"], &context.start.join(dir));
    }
    response["elapsed_ms"] = json!(started.elapsed().as_secs_f64() * 1000.0);
    let code = bomcad_service::rules::exit_code(&response["result"]);
    (response, code)
}

/// A rules file, refused whole when any rule in it has a problem.
fn read_rules(path: &Path) -> Result<bomcad_project::rules::RulesFile> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let (file, problems) = bomcad_project::rules::read(&text, &path.display().to_string());
    if let Some(p) = problems.first() {
        let line = p.line.map(|l| format!(" line {l}")).unwrap_or_default();
        bail!("{}{line}: {}", p.file, p.message);
    }
    file.with_context(|| format!("{} is not a rules file", path.display()))
}

mod render;

/// The command line, each agent tool's command described by the tool itself.
fn cli() -> clap::Command {
    let mut command = Args::command();
    for tool in bomcad_tools::listing() {
        if tools::COMMANDS.contains(&tool.name.as_str()) {
            let about = tool.title.clone().unwrap_or_else(|| tool.name.clone());
            let help = tools::help(&tool);
            command = command.mut_subcommand(&tool.name, |c| c.about(about).long_about(help));
        }
    }
    command
}

/// What `bomcad reference` prints without a topic: what an agent reads when it connects, and
/// the topics.
fn primer() -> String {
    let topics = tools::tool("reference")
        .and_then(|t| t.input_schema["properties"]["topic"]["enum"].as_array().map(|e| e.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()))
        .unwrap_or_default();
    format!(
        "{}\n\nOn the command line, each tool is a command of the same name, \
         its main arguments written as words and the rest as KEY=VALUE: `bomcad print PM-0003`, \
         `bomcad fit pump-on-bracket`, `bomcad picture 3d PM-0001 camera=front xray=cover --out front.png`. \
         `bomcad COMMAND --help` lists a command's keys. --json prints the whole reply; --link prints its link.\n\n\
         Topics, each printed in full by `bomcad reference TOPIC`: {}.\n",
        bomcad_tools::INSTRUCTIONS,
        topics.join(", ")
    )
}

fn run() -> Result<i32> {
    let args = Args::from_arg_matches(&cli().get_matches()).unwrap_or_else(|e| e.exit());
    let started = Instant::now();
    let cwd = std::env::current_dir()?;
    let command = match args.command {
        Action::Migrate(migrate_args) => {
            return migrate::run_migrate(
                migrate_args,
                &cwd,
                args.root.as_deref(),
                args.json,
                started,
            );
        }
        Action::Books(books_args) => {
            return books::run_books(
                books_args,
                &cwd,
                args.root.as_deref(),
                args.json,
                started,
            );
        }
        Action::Sandbox(sandbox_args) => {
            return sandbox::run_sandbox(
                sandbox_args,
                &cwd,
                args.root.as_deref(),
                args.json,
                started,
            );
        }
        Action::Verify(verify_args) => {
            return verify::run_verify(verify_args, &cwd, args.root.as_deref(), args.json);
        }
        other => other,
    };
    let start = match &args.root {
        Some(root) => cwd
            .join(root)
            .canonicalize()
            .with_context(|| format!("--root {} does not exist", root.display()))?,
        None => cwd,
    };
    anyhow::ensure!(
        args.idle_minutes.is_finite() && args.idle_minutes >= 0.0,
        "--idle-minutes must be a nonnegative number"
    );
    let socket = args
        .socket
        .clone()
        .unwrap_or_else(|| daemon::default_socket(&daemon::configuration(args.cache_mb)));
    if socket.parent() == Some(daemon::runtime_dir().as_path()) {
        daemon::private_directory(&daemon::runtime_dir())?;
    }
    let executable = std::env::current_exe()?.canonicalize()?;
    let client = Client::new(
        executable.clone(),
        socket.clone(),
        args.cache_mb,
        args.idle_minutes,
        args.no_daemon,
    );
    let context = Invocation {
        start,
        scene: args.scene,
        units: args.units,
        up: args.up,
        json: args.json,
        link: args.link,
        direct: args.direct,
        config: args.config,
    };
    let query = match command {
        Action::Migrate(_) | Action::Books(_) | Action::Sandbox(_) | Action::Verify(_) => {
            unreachable!("handled before --root canonicalize")
        }
        Action::Daemon => {
            daemon::serve(&socket, args.cache_mb, args.idle_minutes)?;
            return Ok(0);
        }
        Action::Mcp => {
            mcp::serve(args.cache_mb)?;
            return Ok(0);
        }
        Action::Hosted { workspace, invite } => {
            return erp::hosted(&context.start.join(workspace), invite);
        }
        Action::Serve(serve_args) => {
            return erp::run_serve(serve_args, &context.start);
        }
        Action::Erp(erp_args) => {
            return erp::run_erp(&context, erp_args, started);
        }
        Action::Endpoint => {
            let response = json!({"ok": true, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0, "result": {
                "build_id": daemon::build_id(), "socket": socket, "executable": executable,
                "configuration": daemon::configuration(args.cache_mb), "running": client.running()}});
            return Ok(show(&context, &response, say::lines));
        }
        cmd @ (Action::Status | Action::Stop) => {
            let stop = matches!(cmd, Action::Stop);
            let response =
                client.ask_running(&json!({"op": if stop { "shutdown" } else { "status" }}));
            let response = response.unwrap_or_else(|| {
                json!({"ok": true, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                "result": {"running": false, "socket": socket}})
            });
            return Ok(show(&context, &response, |r| match (stop, r["stopping"] == true) {
                (true, true) => "the daemon stops\n".to_owned(),
                (true, false) => "no daemon was running\n".to_owned(),
                _ => say::lines(r),
            }));
        }
        Action::Project { folder } => return printed(&context, places::project_command(&client, &context, folder.as_deref()), started),
        Action::Reference { words } if words.is_empty() => {
            print!("{}", primer());
            return Ok(0);
        }
        Action::Part { words } => return printed(&context, tools::command(&client, &context, "part", &words, None), started),
        Action::Bom { words } => return printed(&context, tools::command(&client, &context, "bom", &words, None), started),
        Action::Measure { words } => return printed(&context, tools::command(&client, &context, "measure", &words, None), started),
        Action::Fit { words } => return printed(&context, tools::command(&client, &context, "fit", &words, None), started),
        Action::Print { words } => return printed(&context, tools::command(&client, &context, "print", &words, None), started),
        Action::Reference { words } => return printed(&context, tools::command(&client, &context, "reference", &words, None), started),
        Action::Picture { words, out } => return printed(&context, tools::command(&client, &context, "picture", &words, out.as_deref()), started),
        Action::Compare { words, out } => return printed(&context, tools::command(&client, &context, "compare", &words, out.as_deref()), started),
        Action::Parts { query } => return printed(&context, places::parts_command(&client, &context, query.as_deref()), started),
        Action::Link { view, rest } => return printed(&context, places::link_command(&client, &context, &view, &rest), started),
        Action::Checks { id } => {
            return match places::checks_command(&client, &context, id.as_deref()) {
                Ok(out) => {
                    print!("{}", out.text);
                    Ok(out.code)
                }
                Err(e) => {
                    fail(context.json, &e, started);
                    Ok(2)
                }
            };
        }
        Action::Convert { out } => {
            let response =
                convert(&context, &out, started).unwrap_or_else(|e| failure(&e, started));
            return Ok(show(&context, &response, |r| {
                format!(
                    "wrote {} · {}, {} bytes · {} solids, {} triangles · digest {}\nread {} · digest {}\n",
                    say::text(&r["out"]),
                    say::text(&r["format"]),
                    say::num(&r["bytes"]),
                    say::num(&r["solids"]),
                    say::num(&r["triangles"]),
                    say::text(&r["out_digest"]),
                    say::text(&r["scene"]),
                    say::text(&r["digest"])
                )
            }));
        }
        Action::Render(args) if context.link => {
            let linked = (|| {
                let spec = context.spec()?;
                let job = args.jobs()?.into_iter().next().unwrap_or_default();
                places::render_link(&context, &spec, &job)
            })();
            return match linked {
                Ok(link) => {
                    println!("{link}");
                    Ok(0)
                }
                Err(e) => {
                    fail(context.json, &e, started);
                    Ok(1)
                }
            };
        }
        Action::Render(args) => {
            let response = render::command(&client, &context, &args, started)
                .unwrap_or_else(|e| failure(&e, started));
            return Ok(show(&context, &response, say::render));
        }
        Action::Pick(bomcad_pick::cli::PickArgs { command: bomcad_pick::cli::PickCommand::Read { text, radius, printed: None, json } }) => {
            let context = Invocation { json: context.json || json, ..context };
            let answered = bomcad_pick::cli::input(&text).and_then(|t| tools::pick_read(&client, &context, &t, radius));
            return printed(&context, answered, started);
        }
        Action::Pick(pick) => {
            let result = (|| {
                let scene = match pick.command {
                    bomcad_pick::cli::PickCommand::Read { .. } => {
                        let spec = context.spec()?;
                        let options = bomcad_io::LoadOptions {
                            units: spec.units,
                            up: spec.up,
                        };
                        Some(std::sync::Arc::new(bomcad_io::load(
                            &spec.path, &options,
                        )?))
                    }
                    _ => None,
                };
                bomcad_pick::cli::run(scene.as_ref(), &pick, &|parsed| tools::pick_link(&client, &context, parsed))
            })();
            match result {
                Ok(Value::String(text)) => {
                    print!("{text}");
                    if !text.ends_with('\n') {
                        println!();
                    }
                    return Ok(0);
                }
                Ok(value) => {
                    print(
                        &json!({"ok": true, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0, "result": value}),
                    );
                    return Ok(0);
                }
                Err(e) => {
                    fail(context.json, &e, started);
                    return Ok(1);
                }
            }
        }
        Action::Check {
            rules,
            pictures,
        } => {
            let (response, code) = check(&client, &context, rules, pictures, started);
            if context.link && response["ok"] == true {
                let spec = context.spec();
                match spec.and_then(|spec| places::scene_link(&context, &spec, "check", &json!({}), &response["result"])) {
                    Ok(link) => println!("{link}"),
                    Err(e) => {
                        fail(context.json, &e, started);
                        return Ok(1);
                    }
                }
            } else if !context.json && response["ok"] == true {
                print!(
                    "{}",
                    bomcad_service::rules::text(
                        &response["result"],
                        response["result"]["scene"].as_str().unwrap_or("")
                    )
                );
            } else if !context.json {
                println!(
                    "ERROR    {} · exit {code}",
                    response["error"].as_str().unwrap_or("")
                );
            } else {
                print(&response);
            }
            return Ok(code);
        }
        Action::Request { text } => {
            let mut request: Value =
                serde_json::from_str(&text).context("the request is not JSON")?;
            let op = request["op"].as_str().unwrap_or("").to_owned();
            if matches!(op.as_str(), "ping" | "status" | "shutdown") || !bomcad_service::scenes::OPS.contains(&op.as_str()) || request.get("project").is_some() {
                let response = client.call(&request)?;
                print(&response);
                return Ok(if response["ok"] == true { 0 } else { 1 });
            }
            let named = request
                .get("scene")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let explicit = named.as_deref().or(context.scene.as_deref());
            let spec = project::resolve(
                explicit,
                &context.start,
                context.units.as_deref(),
                context.up.as_deref(),
                context.config.as_deref(),
            )?;
            let units = request.get("units").cloned();
            let up = request.get("up").cloned();
            request = with_scene(&spec, request);
            if let Some(units) = units {
                request["units"] = units;
            }
            if let Some(up) = up {
                request["up"] = up;
            }
            let response = ask(&client, &spec, &request)?;
            print(&response);
            return Ok(if response["ok"] == true { 0 } else { 1 });
        }
        Action::Info => json!({"op": "info"}),
        Action::Where { pattern } => serde_json::to_value(Query::Where { pattern })?,
        Action::Around { part, within } => serde_json::to_value(Query::Around { part, within })?,
        Action::Features { pattern } => serde_json::to_value(Query::Features { pattern })?,
        Action::Gap { a, b } => serde_json::to_value(Query::Gap { a, b })?,
        Action::Overlap { a, b } => serde_json::to_value(Query::Overlap { a, b })?,
        Action::Move {
            part,
            at,
            by,
            against,
            min_volume,
        } => serde_json::to_value(Query::Move {
            part,
            by: triple(if by.is_empty() { at } else { by })?,
            against,
            min_volume,
        })?,
        Action::Section {
            part,
            plane,
            normal,
            offset,
        } => {
            let (normal, offset) = match plane.split_last() {
                Some((&offset, normal)) => (normal.to_vec(), offset),
                None => (normal, offset.unwrap_or_default()),
            };
            serde_json::to_value(Query::Section {
                part,
                normal: triple(normal)?,
                offset,
            })?
        }
        Action::Ray {
            at,
            origin,
            direction,
            part,
            max_distance,
        } => {
            let (origin, direction) = if at.is_empty() { (origin, direction) } else { (at[..3].to_vec(), at[3..].to_vec()) };
            serde_json::to_value(Query::Ray {
                part,
                origin: triple(origin)?,
                direction: triple(direction)?,
                max_distance,
            })?
        }
    };
    let spec = context.spec()?;
    let op = query["op"].as_str().unwrap_or("").to_owned();
    let response = ask(&client, &spec, &with_scene(&spec, query.clone()))?;
    if context.link && response["ok"] == true {
        println!("{}", places::scene_link(&context, &spec, &op, &query, &response["result"])?);
        return Ok(0);
    }
    Ok(show(&context, &response, |r| say::scene(&op, r)))
}

/// Prints a reply as every command answers: `lines` of its result, the whole reply with
/// `--json`, or its error on stderr; returns the exit status it earns.
fn show(context: &Invocation, response: &Value, lines: impl FnOnce(&Value) -> String) -> i32 {
    let ok = response["ok"] == true;
    if context.json {
        print(response);
    } else if ok {
        print!("{}", lines(&response["result"]));
    } else {
        eprintln!("error: {}", places::error_text(response));
    }
    if ok { 0 } else { 1 }
}

/// Prints a failure: on stderr as a line, or with `--json` as the reply on stdout.
fn fail(json: bool, error: &anyhow::Error, started: Instant) {
    if json {
        print(&failure(error, started));
    } else {
        eprintln!("error: {error:#}");
    }
}

/// Prints what a project command printed, or its error, and returns its exit status.
fn printed(context: &Invocation, result: Result<places::Printed>, started: Instant) -> Result<i32> {
    match result {
        Ok(out) => {
            print!("{}", out.text);
            Ok(out.code)
        }
        Err(e) => {
            fail(context.json, &e, started);
            Ok(1)
        }
    }
}

fn main() {
    // A reader that stops early, such as `head`, ends the command quietly instead of a panic.
    // Restores the default action for one signal; touches nothing else.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let started = Instant::now();
    match run() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            fail(std::env::args().any(|a| a == "--json"), &e, started);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_tool_is_a_command_with_help() {
        let command = cli();
        for tool in bomcad_tools::listing() {
            let found = command.find_subcommand(&tool.name).unwrap_or_else(|| panic!("the tool {} is no command", tool.name));
            let about = found.get_about().map(|a| a.to_string()).unwrap_or_default();
            assert!(!about.is_empty(), "bomcad {} has no help", tool.name);
            if tools::COMMANDS.contains(&tool.name.as_str()) {
                let help = found.get_long_about().map(|a| a.to_string()).unwrap_or_default();
                for key in tool.input_schema["properties"].as_object().unwrap().keys().filter(|k| !["project", "units", "up"].contains(&k.as_str())) {
                    assert!(help.contains(&format!("\n  {key}: ")), "bomcad {} --help does not name {key}", tool.name);
                }
            }
        }
        command.debug_assert();
    }

    #[test]
    fn help_and_primer_point_at_what_the_command_prints() {
        let mut command = cli();
        let help = command.render_long_help().to_string();
        assert!(
            help.contains("Start with `bomcad serve") && help.contains("`bomcad reference`"),
            "{help}"
        );
        let primer = primer();
        assert!(primer.starts_with(bomcad_tools::INSTRUCTIONS), "the primer is what an agent reads on connecting");
        assert!(primer.contains("project, costs, rules, links, picks, requests"), "{primer}");
        let mut text = help;
        for sub in command.get_subcommands_mut() {
            text += &sub.render_long_help().to_string();
        }
        for document in ["LINKS.md", "API.md", "COMMANDS.md", "LOOK.md", "PROJECT.md", "GRAMMAR.md", "TOOLS.md"] {
            assert!(!text.contains(document), "help points at {document}, which a user of the command does not have");
        }
    }
}
