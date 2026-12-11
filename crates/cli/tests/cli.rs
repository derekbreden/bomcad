//! The `bomcad` binary end to end: one-shot answers, the resident daemon, MCP and `check`.
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

fn bracket() -> PathBuf {
    repo().join("examples/bracket/bracket.mesh")
}

/// A fresh directory, removed when dropped.
struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn dir() -> Dir {
    let path = std::env::temp_dir().join(format!(
        "bomcad-cli-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    Dir(path)
}

/// A socket path short enough for macOS, in a directory of its own removed when dropped (with
/// the lock files beside the socket).
fn socket() -> (Dir, PathBuf) {
    let dir = PathBuf::from(format!("/tmp/bomcad-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("d.sock");
    (Dir(dir), sock)
}

fn bomcad(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bomcad"))
        .current_dir(cwd)
        .env_remove("BOMCAD_SCENE")
        .args(args)
        .output()
        .unwrap()
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&output.stdout)))
}

fn cube(name: &str, size: f32, at: [f32; 3]) -> Solid {
    let h = size / 2.0;
    let positions: Vec<[f32; 3]> = (0..8)
        .map(|v| {
            let s = |bit: u32| if v & bit != 0 { h } else { -h };
            [at[0] + s(1), at[1] + s(2), at[2] + s(4)]
        })
        .collect();
    Solid {
        name: name.into(),
        normals: positions.clone(),
        positions,
        indices: vec![
            0, 2, 3, 0, 3, 1, 4, 5, 7, 4, 7, 6, 0, 1, 5, 0, 5, 4, 2, 6, 7, 2, 7, 3, 0, 4, 6, 0, 6,
            2, 1, 3, 7, 1, 7, 5,
        ],
        faces: (0..6).map(|f| [f * 2, f * 2 + 1]).collect(),
        ..Solid::default()
    }
}

/// A scene file of cubes, plus an open sheet inside `shell` when `open` is set.
fn write_scene(path: &Path, open: bool) {
    let mut solids = vec![
        cube("shell", 10.0, [0.0; 3]),
        cube("pin", 2.0, [20.0, 0.0, 0.0]),
        cube("plug", 2.0, [24.0, 0.0, 0.0]),
    ];
    if open {
        solids.push(Solid {
            name: "sheet".into(),
            positions: vec![[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            indices: vec![0, 1, 2],
            faces: vec![[0, 0]],
            ..Solid::default()
        });
    }
    let scene = Scene {
        digest: String::new(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: Value::Null,
    };
    fs::write(path, bomcad_io::write_payload(&scene).unwrap()).unwrap();
}

#[test]
fn one_shot_answers_print_one_json_object() {
    let here = repo();
    let scene = bracket();
    let scene = scene.to_str().unwrap();
    let out = bomcad(&here, &["--no-daemon", "-s", scene, "where", "screw_1"]);
    assert!(out.status.success());
    let reply = json_of(&out);
    assert_eq!(reply["ok"], true);
    assert!(reply["elapsed_ms"].as_f64().unwrap() >= 0.0);
    assert_eq!(
        reply["result"]["data"]["parts"].as_array().unwrap().len(),
        1
    );
    assert_eq!(reply["result"]["digest"].as_str().unwrap().len(), 64);

    let out = bomcad(
        &here,
        &["--no-daemon", "-s", scene, "gap", "screw", "base_plate"],
    );
    assert_eq!(out.status.code(), Some(1));
    let reply = json_of(&out);
    assert_eq!(reply["ok"], false);
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("matches 4 solids: #6 screw_1"),
        "{reply}"
    );

    let out = bomcad(
        &here,
        &[
            "--no-daemon",
            "-s",
            scene,
            "move",
            "cover",
            "--by",
            "0",
            "0",
            "-2",
        ],
    );
    let reply = json_of(&out);
    assert_eq!(
        reply["result"]["data"]["overlaps"][0]["part"]["name"], "bracket",
        "{reply}"
    );

    let out = bomcad(
        &here,
        &["--no-daemon", "-s", "/nowhere/at/all.mesh", "info"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        json_of(&out)["error"]
            .as_str()
            .unwrap()
            .contains("not a file")
    );
}

#[test]
fn the_project_file_and_environment_choose_the_scene() {
    let d = dir();
    fs::copy(bracket(), d.0.join("b.mesh")).unwrap();
    fs::create_dir_all(d.0.join("deep/er")).unwrap();
    fs::write(
        d.0.join("bomcad.toml"),
        "scene = \"main\"\n[scenes]\nmain = \"b.mesh\"\n",
    )
    .unwrap();
    let out = bomcad(&d.0.join("deep/er"), &["--no-daemon", "info"]);
    assert_eq!(json_of(&out)["result"]["solids"], 10);
    let out = Command::new(env!("CARGO_BIN_EXE_bomcad"))
        .current_dir(d.0.join("deep/er"))
        .env("BOMCAD_SCENE", "elsewhere")
        .args(["--no-daemon", "info"])
        .output()
        .unwrap();
    assert!(
        json_of(&out)["error"]
            .as_str()
            .unwrap()
            .contains("neither a file nor a scene alias (main)")
    );
    let out = bomcad(
        &std::env::temp_dir(),
        &["--no-daemon", "--root", d.0.to_str().unwrap(), "info"],
    );
    assert_eq!(json_of(&out)["result"]["solids"], 10);
}

#[test]
fn convert_writes_a_glb_that_reads_back() {
    let d = dir();
    let scene = bracket();
    let out = bomcad(
        &d.0,
        &[
            "--no-daemon",
            "-s",
            scene.to_str().unwrap(),
            "convert",
            "out.glb",
        ],
    );
    assert_eq!(
        json_of(&out)["ok"],
        true,
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let back = json_of(&bomcad(&d.0, &["--no-daemon", "-s", "out.glb", "info"]));
    assert_eq!(back["result"]["solids"], 10);
    assert_eq!(back["result"]["triangles"], 11076);
    let out = bomcad(
        &d.0,
        &[
            "--no-daemon",
            "-s",
            scene.to_str().unwrap(),
            "convert",
            "out.txt",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn the_daemon_keeps_scenes_warm_and_reloads_changed_files() {
    let d = dir();
    let (_held, sock) = socket();
    let s = sock.to_str().unwrap();
    let file = d.0.join("scene.mesh");
    fs::copy(bracket(), &file).unwrap();
    let f = file.to_str().unwrap();
    let first = json_of(&bomcad(
        &d.0,
        &[
            "--socket",
            s,
            "--idle-minutes",
            "2",
            "-s",
            f,
            "where",
            "cover",
        ],
    ));
    assert_eq!(first["result"]["resident"], false, "{first}");
    let again = json_of(&bomcad(&d.0, &["--socket", s, "-s", f, "where", "cover"]));
    assert_eq!(again["result"]["resident"], true);
    assert_eq!(again["result"]["digest"], first["result"]["digest"]);
    fs::copy(repo().join("examples/scenes/tube-collar.mesh"), &file).unwrap();
    let changed = json_of(&bomcad(&d.0, &["--socket", s, "-s", f, "info"]));
    assert_eq!(changed["result"]["resident"], false);
    assert_ne!(changed["result"]["digest"], first["result"]["digest"]);
    let status = json_of(&bomcad(&d.0, &["--socket", s, "status"]));
    assert_eq!(status["result"]["cache"]["scene_loads"], 2);
    let stop = json_of(&bomcad(&d.0, &["--socket", s, "stop"]));
    assert_eq!(stop["result"]["stopping"], true);
    let gone = json_of(&bomcad(&d.0, &["--socket", s, "status"]));
    assert_eq!(gone["result"]["running"], false);
}

#[test]
fn the_daemon_lets_the_oldest_scene_go_past_its_budget() {
    let d = dir();
    let (_held, sock) = socket();
    let s = sock.to_str().unwrap();
    let a = bracket();
    let b = repo().join("examples/scenes/reed-bridge.mesh");
    let ask = |scene: &Path| {
        json_of(&bomcad(
            &d.0,
            &[
                "--socket",
                s,
                "--cache-mb",
                "0",
                "-s",
                scene.to_str().unwrap(),
                "info",
            ],
        ))
    };
    assert_eq!(ask(&a)["result"]["resident"], false);
    assert_eq!(ask(&b)["result"]["resident"], false);
    assert_eq!(ask(&a)["result"]["resident"], false);
    let status = json_of(&bomcad(
        &d.0,
        &["--socket", s, "--cache-mb", "0", "status"],
    ));
    assert_eq!(status["result"]["cache"]["resident_scenes"], 1);
    bomcad(&d.0, &["--socket", s, "stop"]);
}

#[test]
fn an_idle_daemon_exits_and_no_daemon_starts_none() {
    let d = dir();
    let (_held, sock) = socket();
    let s = sock.to_str().unwrap();
    let f = bracket();
    let out = bomcad(
        &d.0,
        &[
            "--socket",
            s,
            "--no-daemon",
            "-s",
            f.to_str().unwrap(),
            "info",
        ],
    );
    assert_eq!(json_of(&out)["ok"], true);
    assert!(!sock.exists());
    bomcad(
        &d.0,
        &[
            "--socket",
            s,
            "--idle-minutes",
            "0.02",
            "-s",
            f.to_str().unwrap(),
            "info",
        ],
    );
    assert!(sock.exists());
    let start = Instant::now();
    while sock.exists() && start.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(100));
    }
    assert!(!sock.exists(), "the daemon did not exit when idle");
}

#[test]
fn mcp_speaks_json_rpc_on_stdio() {
    let scene = bracket();
    let mut child = Command::new(env!("CARGO_BIN_EXE_bomcad"))
        .args(["--no-daemon", "mcp"])
        .current_dir(repo())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let call = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "bomcad_gap",
        "arguments": {"a": "motor", "b": "carriage", "scene": scene}}});
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        call
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "bomcad");
    let names: Vec<_> = lines[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for tool in [
        "bomcad_render",
        "bomcad_where",
        "bomcad_around",
        "bomcad_features",
        "bomcad_gap",
        "bomcad_overlap",
        "bomcad_move",
        "bomcad_section",
        "bomcad_ray",
    ] {
        assert!(
            names.iter().any(|n| n == tool),
            "{tool} missing from {names:?}"
        );
    }
    let reply = &lines[2]["result"];
    assert_eq!(reply["isError"], false, "{reply}");
    let clearance = reply["structuredContent"]["result"]["data"]["gap"]["clearance_mm"]
        .as_f64()
        .unwrap();
    assert!((clearance - 11.15).abs() < 1e-3, "{clearance}");
}

fn rules(d: &Dir, text: &str) {
    fs::write(d.0.join("bomcad.rules.toml"), text).unwrap();
}

fn check(d: &Dir) -> (i32, Value) {
    let out = bomcad(&d.0, &["--no-daemon", "check"]);
    (out.status.code().unwrap(), json_of(&out))
}

#[test]
fn check_meets_a_designed_gap_within_its_tolerance() {
    let d = dir();
    fs::copy(bracket(), d.0.join("bracket.mesh")).unwrap();
    fs::write(d.0.join("bomcad.toml"), "scene = \"bracket.mesh\"\n").unwrap();
    rules(
        &d,
        "[[rule]]\nname = \"carriage clears the plate\"\ngap = [\"carriage\", \"base_plate\"]\nmin = 1.0\n",
    );
    let (code, out) = check(&d);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["tolerance"], 1e-6);
    assert_eq!(out["result"]["scene"], "bracket.mesh");
    rules(
        &d,
        "[[rule]]\nname = \"carriage clears the plate\"\ngap = [\"carriage\", \"base_plate\"]\nmin = 1.01\n",
    );
    assert_eq!(check(&d).0, 1);
    rules(
        &d,
        "[[rule]]\nname = \"nothing cuts in\"\noverlap = [\"*\", \"*\"]\nmax = 0.001\nallow = [[\"screw_*\", \"*\"]]\n",
    );
    let (code, out) = check(&d);
    assert_eq!(code, 1, "{out}");
    let worst = &out["result"]["rules"][0]["worst"];
    assert_eq!(worst["a"]["name"], "base_plate", "{worst}");
    assert_eq!(worst["b"]["name"], "limit_switch");
    let text = bomcad(&d.0, &["--no-daemon", "check", "--text"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.starts_with(
            "FAIL     nothing cuts in   base_plate ∩ limit_switch 40.000 mm³ (max 0.001)"
        ),
        "{text}"
    );
    assert!(
        text.contains("0 passed, 1 failed, 0 unknown · scene bracket.mesh "),
        "{text}"
    );
}

#[test]
fn check_exit_codes() {
    let d = dir();
    write_scene(&d.0.join("cubes.mesh"), false);
    fs::write(
        d.0.join("bomcad.toml"),
        "scene = \"cubes\"\n[scenes]\ncubes = \"cubes.mesh\"\n",
    )
    .unwrap();

    rules(
        &d,
        "[[rule]]\nname = \"pin clears plug\"\ngap = [\"pin\", \"plug\"]\nmin = 1.5\n[[rule]]\nname = \"nothing intersects\"\noverlap = [\"*\", \"*\"]\nmax = 0.0\n[[rule]]\nname = \"plug slides out\"\nmove = \"plug\"\nby = [10.0, 0.0, 0.0]\nmax = 0.0\n",
    );
    let (code, out) = check(&d);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["passed"], 3);
    let gap = &out["result"]["rules"][0];
    assert!((gap["value"].as_f64().unwrap() - 2.0).abs() < 1e-9);
    assert!(gap["worst"]["point_a"].is_array());

    rules(
        &d,
        "[[rule]]\nname = \"pin clears plug\"\ngap = [\"pin\", \"plug\"]\nmin = 3.0\n[[rule]]\nname = \"plug slides into pin\"\nmove = \"plug\"\nby = [-3.0, 0.0, 0.0]\nmax = 0.0\n",
    );
    let (code, out) = check(&d);
    assert_eq!(code, 1, "{out}");
    assert_eq!(out["result"]["rules"][0]["status"], "fail");
    assert_eq!(out["result"]["rules"][1]["status"], "fail");
    assert!(
        (out["result"]["rules"][1]["worst_pairs"][0]["volume_mm3"]
            .as_f64()
            .unwrap()
            - 4.0)
            .abs()
            < 1e-6
    );

    rules(
        &d,
        "[[rule]]\nname = \"broken\"\ngap = [\"pin\"]\nmin = 1.0\n",
    );
    assert_eq!(check(&d).0, 2);
    rules(
        &d,
        "[[rule]]\nname = \"no limit\"\ngap = [\"pin\", \"plug\"]\n",
    );
    assert_eq!(check(&d).0, 2);
    fs::remove_file(d.0.join("bomcad.rules.toml")).unwrap();
    assert_eq!(check(&d).0, 2);
    rules(
        &d,
        "scene = \"missing.mesh\"\n[[rule]]\nname = \"x\"\ngap = [\"pin\", \"plug\"]\nmin = 1.0\n",
    );
    assert_eq!(check(&d).0, 2);

    rules(
        &d,
        "[[rule]]\nname = \"a part that is not there\"\ngap = [\"valve\", \"plug\"]\nmin = 1.0\n",
    );
    let (code, out) = check(&d);
    assert_eq!(code, 3, "{out}");
    assert!(
        out["result"]["rules"][0]["error"]
            .as_str()
            .unwrap()
            .contains("no solid matches")
    );

    write_scene(&d.0.join("cubes.mesh"), true);
    rules(
        &d,
        "[[rule]]\nname = \"sheet clears shell\"\ngap = [\"sheet\", \"shell\"]\nmin = 1.0\n",
    );
    let (code, out) = check(&d);
    assert_eq!(code, 3, "{out}");
    assert_eq!(out["result"]["rules"][0]["status"], "unknown");
    assert!(out["result"]["rules"][0]["value"].is_null());

    rules(
        &d,
        "[[rule]]\nname = \"allowed\"\noverlap = [\"*\", \"*\"]\nmax = 0.0\nallow = [[\"sheet\", \"shell\"]]\n",
    );
    assert_eq!(check(&d).0, 0);
}

#[test]
fn render_lists_bodies_through_the_service() {
    let scene = bracket();
    let out = bomcad(&repo(), &["--no-daemon", "-s", scene.to_str().unwrap(), "render", "--list"]);
    let reply = json_of(&out);
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"]["bodies"].as_array().unwrap().len(), 10);
    assert_eq!(reply["result"]["scene"], "examples/bracket/bracket.mesh");
}
