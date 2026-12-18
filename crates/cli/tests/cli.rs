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
    let out = bomcad(&here, &["--json", "--no-daemon", "-s", scene, "where", "screw_1"]);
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
        &["--json", "--no-daemon", "-s", scene, "gap", "screw", "base_plate"],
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
            "--json", "--no-daemon",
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
        &["--json", "--no-daemon", "-s", "/nowhere/at/all.mesh", "info"],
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
    let out = bomcad(&d.0.join("deep/er"), &["--json", "--no-daemon", "info"]);
    assert_eq!(json_of(&out)["result"]["solids"], 10);
    let out = Command::new(env!("CARGO_BIN_EXE_bomcad"))
        .current_dir(d.0.join("deep/er"))
        .env("BOMCAD_SCENE", "elsewhere")
        .args(["--json", "--no-daemon", "info"])
        .output()
        .unwrap();
    assert!(
        json_of(&out)["error"]
            .as_str()
            .unwrap()
            .contains("neither a file nor a name in the project; its scenes are main")
    );
    let out = bomcad(
        &std::env::temp_dir(),
        &["--json", "--no-daemon", "--root", d.0.to_str().unwrap(), "info"],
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
            "--json", "--no-daemon",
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
    let back = json_of(&bomcad(&d.0, &["--json", "--no-daemon", "-s", "out.glb", "info"]));
    assert_eq!(back["result"]["solids"], 10);
    assert_eq!(back["result"]["triangles"], 11076);
    let out = bomcad(
        &d.0,
        &[
            "--json", "--no-daemon",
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
            "--json",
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
    let again = json_of(&bomcad(&d.0, &["--json", "--socket", s, "-s", f, "where", "cover"]));
    assert_eq!(again["result"]["resident"], true);
    assert_eq!(again["result"]["digest"], first["result"]["digest"]);
    fs::copy(repo().join("examples/scenes/tube-collar.mesh"), &file).unwrap();
    let changed = json_of(&bomcad(&d.0, &["--json", "--socket", s, "-s", f, "info"]));
    assert_eq!(changed["result"]["resident"], false);
    assert_ne!(changed["result"]["digest"], first["result"]["digest"]);
    let status = json_of(&bomcad(&d.0, &["--json", "--socket", s, "status"]));
    assert_eq!(status["result"]["cache"]["scene_loads"], 2);
    let stop = json_of(&bomcad(&d.0, &["--json", "--socket", s, "stop"]));
    assert_eq!(stop["result"]["stopping"], true);
    let gone = json_of(&bomcad(&d.0, &["--json", "--socket", s, "status"]));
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
                "--json",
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
        &["--json", "--socket", s, "--cache-mb", "0", "status"],
    ));
    assert_eq!(status["result"]["cache"]["resident_scenes"], 1);
    bomcad(&d.0, &["--json", "--socket", s, "stop"]);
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
            "--json", "--no-daemon",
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
        .args(["mcp"])
        .current_dir(repo())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let call = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "measure",
        "arguments": {"question": "gap", "a": "motor", "b": "carriage", "scene": scene}}});
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}}),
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
    assert_eq!(
        names,
        [
            "project", "parts", "part", "bom", "link", "picture", "measure", "compare", "fit", "print", "checks",
            "pick", "reference", "view_3d", "open_model_file", "viewer_bytes",
            "erp_overview", "erp_configure", "erp_what_if", "erp_atp", "erp_reconcile_hsm",
            "erp_copilot_shortage", "erp_copilot_invoice_match", "erp_copilot_sap_repair", "erp_approval_queue",
            "books_summary", "books_statements", "books_dimension_pnl", "books_stock", "books_invoices",
            "books_bills", "books_bank_lines", "books_1099", "books_job_profitability",
            "master_search", "proposals_list",
            "propose_bank_categorizations", "propose_vendor_bill", "propose_quote", "propose_batch_invoices",
            "propose_po", "propose_build", "propose_journal", "propose_eco",
            "cnc_analyze_part", "cnc_analyze_gcode", "remnants_list", "quote_matrix_evaluate",
            "work_order_costing", "quality_coc_status", "eco_blast_radius",
            "mrp_md04", "mrp_md07", "mrp_pegging",
            "propose_mrp_reschedule", "propose_stock_transfer", "propose_bom_substitute",
            "hana_coverage", "hana_lineage", "hana_search_extensions", "hana_compare_source"
        ]
    );
    let reply = &lines[2]["result"];
    assert_eq!(reply["isError"], false, "{reply}");
    let clearance = reply["structuredContent"]["data"]["gap"]["clearance_mm"]
        .as_f64()
        .unwrap();
    assert!((clearance - 11.15).abs() < 1e-3, "{clearance}");
}

fn rules(d: &Dir, text: &str) {
    fs::write(d.0.join("bomcad.rules.toml"), text).unwrap();
}

fn check(d: &Dir) -> (i32, Value) {
    let out = bomcad(&d.0, &["--no-daemon", "--json", "check"]);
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
    let text = bomcad(&d.0, &["--no-daemon", "check"]);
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

/// Pins cutting into a plate by 6, 4 and 2 mm³, one pin clear of it.
fn write_pins(path: &Path) {
    let scene = Scene {
        digest: String::new(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids: vec![
            cube("plate", 4.0, [0.0; 3]),
            cube("pin_1", 2.0, [2.0, 0.0, 0.0]),
            cube("pin_2", 2.0, [-1.5, 0.0, 0.0]),
            cube("pin_3", 2.0, [0.0, 2.5, 0.0]),
            cube("pin_4", 2.0, [0.0, 0.0, 30.0]),
        ],
        meta: Value::Null,
    };
    fs::write(path, bomcad_io::write_payload(&scene).unwrap()).unwrap();
}

#[test]
fn globs_answer_whether_anything_collides_and_every_pair_that_does() {
    let d = dir();
    write_pins(&d.0.join("pins.mesh"));
    fs::write(d.0.join("bomcad.toml"), "scene = \"pins.mesh\"\n").unwrap();
    let lines = |args: &[&str]| {
        let out = bomcad(&d.0, &[&["--no-daemon"], args].concat());
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        text_of(&out)
    };
    let said = lines(&["overlap", "*", "*"]);
    assert_eq!(
        said,
        "3 of the 10 pairs of \"*\" and \"*\" cut in, worst first (3 pairs with touching boxes measured):\n  plate ∩ pin_2  6 mm³\n  plate ∩ pin_1  4 mm³\n  plate ∩ pin_3  2 mm³\n"
    );
    let reply = json_of(&bomcad(&d.0, &["--no-daemon", "--json", "measure", "overlap", "pin_*", "plate"]));
    assert_eq!(reply["result"]["data"]["overlaps"].as_array().unwrap().len(), 3, "{reply}");
    assert!(lines(&["overlap", "pin_4", "*"]).starts_with("no pair cuts in: of the 4 pairs of \"pin_4\" and \"*\""));
    let missing = bomcad(&d.0, &["--no-daemon", "overlap", "bolt_*", "*"]);
    assert_eq!(String::from_utf8_lossy(&missing.stderr), "error: no solid matches \"bolt_*\"; use bomcad where to list names\n");
    let least = lines(&["gap", "pin_4", "*"]);
    assert!(least.starts_with("least clearance among the 4 pairs of \"pin_4\" and \"*\" (1 measured; the others' boxes lie farther apart):\npin_4 to plate: clearance 27 mm"), "{least}");

    let reference = lines(&["reference", "rules"]);
    assert!(reference.starts_with("## The rules file\n") && reference.contains("```toml\nscene = ") && reference.contains("| `steps` | move |"), "{reference}");
    rules(&d, "[[rule]]\nname = \"nothing cuts in\"\noverlap = [\"*\", \"*\"]\nmax = 0.001\n");
    let text = text_of(&bomcad(&d.0, &["--no-daemon", "check"]));
    assert!(
        text.starts_with("FAIL     nothing cuts in   plate ∩ pin_2 6.000 mm³, plate ∩ pin_1 4.000 mm³, plate ∩ pin_3 2.000 mm³ (max 0.001): 3 of the 3 pairs whose boxes touch cut in, of 10 pairs named"),
        "{text}"
    );
}

#[test]
fn touching_solids_and_rays_are_said_in_words() {
    let here = repo();
    let scene = bracket();
    let scene = scene.to_str().unwrap();
    let lines = |args: &[&str]| {
        let out = bomcad(&here, &[&["--no-daemon", "-s", scene], args].concat());
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        text_of(&out)
    };
    let touch = lines(&["gap", "cover", "bracket"]);
    assert!(touch.starts_with("cover and bracket touch, sharing no volume: at "), "{touch}");
    assert!(touch.ends_with(" 56.8, where cover's surface faces down (-Z)\n"), "{touch}");
    let cut = lines(&["gap", "base_plate", "limit_switch"]);
    assert!(cut.starts_with("base_plate and limit_switch cut into each other: they share 40 mm³"), "{cut}");
    for said in [&touch, &cut] {
        assert!(!said.contains("none"), "{said}");
    }
    let inside = lines(&["ray", "35", "40", "59.7", "0", "0", "-1"]);
    assert_eq!(inside, "starts inside cover and leaves it at 35 40 56.8, 2.9 mm along the ray · outward normal 0 0 -1, facing down (-Z)\n");
    assert_eq!(lines(&["ray", "--origin", "35", "40", "59.7", "--direction", "0", "0", "-1"]), inside);
    assert_eq!(lines(&["section", "carriage", "0", "0", "1", "10"]), lines(&["section", "carriage", "--normal", "0", "0", "1", "--offset", "10"]));
    let above = lines(&["ray", "35", "40", "100", "0", "0", "-1"]);
    assert!(above.starts_with("hits cover at 35 40 59.8, 40.2 mm along the ray · outward normal 0 0 1, facing up (+Z)"), "{above}");
    for said in [&touch, &cut, &inside, &above] {
        assert!(!said.contains("-0 ") && !said.contains("-0.0"), "{said}");
    }
}

#[test]
fn render_lists_bodies_through_the_service() {
    let scene = bracket();
    let out = bomcad(&repo(), &["--json", "--no-daemon", "-s", scene.to_str().unwrap(), "render", "--list"]);
    let reply = json_of(&out);
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"]["bodies"].as_array().unwrap().len(), 10);
    assert_eq!(reply["result"]["scene"], "examples/bracket/bracket.mesh");
}

fn text_of(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn example(name: &str) -> PathBuf {
    repo().join("examples").join(name).canonicalize().unwrap()
}

#[test]
fn open_prints_what_a_project_holds() {
    let pump = example("pump-mount");
    let out = bomcad(&pump, &["--no-daemon", "project"]);
    assert_eq!(out.status.code(), Some(0));
    let text = text_of(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], format!("Pump mount (pump-mount) · {}", pump.display()));
    assert_eq!(lines[1], "places: parts, build, checks, changes, guides");
    assert_eq!(lines[2], "parts: 8 (assembly 1, bought 3, made 3, tool 1) · with a model 5 · with a print 1");
    assert!(lines[3].starts_with("fits 2 · rules 3 · changes 1 · guides 1 · files 17 · read in "), "{text}");
    assert_eq!(lines[4], "catalog: parts.json");
    assert!(lines[5].starts_with("checks: "), "{text}");
    assert_eq!(lines[6], "problems in its files: none");

    let reply = json_of(&bomcad(&repo(), &["--no-daemon", "--json", "project", "examples/bracket"]));
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["result"]["counts"]["parts"], 13);
    assert_eq!(reply["result"]["places"], json!(["parts", "checks"]));
    let link = text_of(&bomcad(&repo(), &["--no-daemon", "--link", "project", "examples/bracket"]));
    assert_eq!(link, format!("https://bomcad.com/open#parts?in={}&project=bracket\n", example("bracket").display()));
}

#[test]
fn open_names_every_problem_by_file_and_line() {
    let d = dir();
    fs::write(d.0.join("bomcad.toml"), "name = \"Broken\"\n\n[parts]\nfile = \"parts.json\"\n").unwrap();
    fs::write(d.0.join("parts.json"), "{\n  \"schema\": 1,\n  \"parts\": [\n    {\"id\": \"a\", \"name\": \"A\", \"kind\": \"assembly\", \"bom\": [{\"part\": \"b\", \"quantity\": 1}]}\n  ]\n}\n").unwrap();
    let text = text_of(&bomcad(&d.0, &["--no-daemon", "project"]));
    assert!(text.contains("problems in its files: 1\n  parts.json:4 bom: part a lists \"b\" in its bom, and no part has that id\n"), "{text}");
    let other = d.0.join("other.toml");
    fs::write(&other, "name = \"Other\"\nsurprise = true\n").unwrap();
    let text = text_of(&bomcad(&d.0, &["--no-daemon", "--config", "other.toml", "project"]));
    assert!(text.starts_with("Other ("), "{text}");
    assert!(text.contains("  other.toml:2 surprise: unknown key \"surprise\""), "{text}");
}

#[test]
fn parts_lists_sections_and_links() {
    let text = text_of(&bomcad(&example("bracket"), &["--no-daemon", "parts"]));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Products");
    assert!(lines[1].starts_with("  bracket "), "{text}");
    assert_eq!(lines[2], "bracket");
    assert_eq!(lines.len(), 16, "{text}");
    assert_eq!(lines[1], "  bracket           file      3d");
    assert_eq!(lines[3], "  bracket-b         file      3d");
    assert_eq!(lines[4], "  bracket-c         file      3d");
    assert_eq!(lines[5], "stl");
    assert_eq!(lines[6], "  stl/base_plate    file      3d           base_plate");
    let pump = example("pump-mount");
    let found = text_of(&bomcad(&pump, &["--no-daemon", "parts", "bracket"]));
    assert_eq!(found.lines().collect::<Vec<_>>(), ["Made", "  PM-0003  made      3d print fit Bracket"]);
    let links = text_of(&bomcad(&pump, &["--no-daemon", "--direct", "--link", "parts", "pump"]));
    let root = pump.display();
    assert_eq!(
        links.lines().collect::<Vec<_>>(),
        [
            format!("bomcad:3d/PM-0001?in={root}&project=pump-mount"),
            format!("bomcad:3d/PM-0002?in={root}&project=pump-mount"),
            format!("bomcad:3d/PM-0006?in={root}&project=pump-mount"),
            format!("bomcad:3d/PM-0004?in={root}&project=pump-mount"),
        ]
    );
    let reply = json_of(&bomcad(&pump, &["--no-daemon", "--json", "parts"]));
    assert_eq!(reply["result"]["sections"][0]["items"][0]["name"], "PM-0001");
}

#[test]
fn link_writes_and_checks_a_view() {
    let pump = example("pump-mount");
    let root = pump.display();
    let out = bomcad(&pump, &["--no-daemon", "link", "3d", "PM-0003", "highlight=bracket", "cam=1,-1,0.6", "pick=solid: bracket"]);
    assert_eq!(text_of(&out), format!("https://bomcad.com/open#3d/PM-0003?in={root}&project=pump-mount&cam=1,-1,0.6&highlight=bracket&pick=solid:%20bracket\n"));
    let out = bomcad(&pump, &["--no-daemon", "--direct", "link", "print", "bracket", "layer=12"]);
    assert_eq!(text_of(&out), format!("bomcad:print/bracket?in={root}&project=pump-mount&layer=12\n"));
    let out = bomcad(&pump, &["--no-daemon", "link", "3d", "PM-0099"]);
    assert_eq!(out.status.code(), Some(1));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.starts_with("error: no part or file named \"PM-0099\" (nearest: PM-0001"), "{said}");
    for name in ["Bracket", "cad/bracket", "cad/pump-mount", "pump-mount", "assembly"] {
        let out = bomcad(&pump, &["--no-daemon", "--direct", "link", "3d", name]);
        assert_eq!(text_of(&out), format!("bomcad:3d/{name}?in={root}&project=pump-mount\n"), "the name is found and kept as given");
    }
    let out = bomcad(&pump, &["--no-daemon", "-s", "pump-mount", "info"]);
    assert!(text_of(&out).starts_with("cad/pump-mount.mesh"), "-s takes any name the project finds");
    let out = bomcad(&pump, &["--no-daemon", "-s", "Bracket", "info"]);
    assert!(text_of(&out).starts_with("cad/bracket.stl"), "{}", text_of(&out));
    let out = bomcad(&pump, &["--no-daemon", "--json", "link", "3d", "PM-0003", "layer=2"]);
    assert_eq!(json_of(&out)["error"], "layer is an option of print views, not 3d");
    let out = bomcad(&pump, &["--no-daemon", "link", "3d", "PM-0003", "camra=front"]);
    assert!(text_of(&out).contains("&camra=front"), "an unknown key is kept");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.starts_with("warning: camra is not an option a link knows") && said.contains("did you mean camera?"), "{said}");
    let d = dir();
    let out = bomcad(&d.0, &["--no-daemon", "--json", "link", "fit", "a+b", "pose=apart"]);
    assert_eq!(json_of(&out)["result"]["link"], "https://bomcad.com/open#fit/a+b?pose=apart", "outside a project nothing is added");
}

#[test]
fn checks_measure_and_exit_by_what_they_found() {
    let out = bomcad(&example("pump-mount"), &["--no-daemon", "checks"]);
    assert_eq!(out.status.code(), Some(0));
    let text = text_of(&out);
    assert!(text.ends_with("8 passed, 0 failed, 0 unmeasured\n"), "{text}");
    assert!(text.contains("PASS        fit:pump-on-bracket                 Pump bolted to the bracket · Fits. Least clearance 0.200 mm"), "{text}");
    let out = bomcad(&example("bracket"), &["--no-daemon", "checks"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text_of(&out).ends_with("2 passed, 2 failed, 1 unmeasured\n"), "{}", text_of(&out));
    let out = bomcad(&example("pump-mount"), &["--no-daemon", "--json", "checks", "--id", "catalog"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(json_of(&out)["result"]["checks"][0]["state"], "pass");
    let out = bomcad(&example("pump-mount"), &["--no-daemon", "--link", "checks", "--id", "catalog"]);
    assert_eq!(text_of(&out), format!("https://bomcad.com/open#check/catalog?in={}&project=pump-mount\n", example("pump-mount").display()));
}

#[test]
fn scene_commands_print_their_link() {
    let pump = example("pump-mount");
    let root = pump.display();
    let gap = text_of(&bomcad(&pump, &["--no-daemon", "--link", "gap", "pump", "bracket"]));
    assert_eq!(gap, format!("https://bomcad.com/open#fit/pump+bracket?in={root}&project=pump-mount\n"));
    let found = text_of(&bomcad(&pump, &["--no-daemon", "--link", "where", "screw"]));
    assert_eq!(found, format!("https://bomcad.com/open#3d/cad/pump-mount.mesh?in={root}&project=pump-mount&highlight=screw-1,screw-2\n"));
    let picture = text_of(&bomcad(&pump, &["--no-daemon", "--link", "render", "x.png", "--view", "top", "--only", "pump,cover"]));
    assert_eq!(picture, format!("https://bomcad.com/open#3d/cad/pump-mount.mesh?in={root}&project=pump-mount&camera=top&only=pump,cover\n"));
    assert!(!pump.join("x.png").exists(), "--link draws nothing");
    let cut = text_of(&bomcad(&pump, &["--no-daemon", "--link", "section", "pump", "--normal", "0", "0", "1", "--offset", "32"]));
    assert_eq!(cut, format!("https://bomcad.com/open#3d/cad/pump-mount.mesh?in={root}&project=pump-mount&highlight=pump&section=0,0,32:0,0,1\n"));
    let scene = bracket();
    let info = text_of(&bomcad(&repo(), &["--no-daemon", "--direct", "--link", "-s", scene.to_str().unwrap(), "info"]));
    assert_eq!(info, format!("bomcad:3d/bracket.mesh?in={}\n", example("bracket").display()));
}

#[test]
fn request_passes_any_op_to_the_engine() {
    let root = example("pump-mount");
    let reply = json_of(&bomcad(&repo(), &["--no-daemon", "request", &json!({"op": "project.open", "root": root}).to_string()]));
    assert_eq!(reply["result"]["id"], "pump-mount");
    let reply = json_of(&bomcad(&repo(), &["--no-daemon", "request", r#"{"op":"link.parse","link":"bomcad:parts"}"#]));
    assert_eq!(reply["result"]["view"], json!({"view": "parts"}));
    let out = bomcad(&repo(), &["--no-daemon", "request", r#"{"op":"parts.list","project":"p9"}"#]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(json_of(&out)["error"]["code"], "not_found");
}

#[test]
fn every_tool_answers_as_a_command_in_lines() {
    let pump = example("pump-mount");
    let root = pump.display().to_string();
    let lines = |args: &[&str]| {
        let out = bomcad(&pump, args);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        text_of(&out)
    };
    let print = lines(&["--no-daemon", "print", "PM-0003"]);
    assert!(print.contains("time: 36 min 51 s (2211 s) · 156 layers\nfilament: 8.81 g · 2.93 m PETG\n"), "{print}");
    assert!(print.contains("slice: matching geometry"), "{print}");
    let fit = lines(&["--no-daemon", "fit", "pump-on-bracket"]);
    assert!(fit.starts_with("Fits. Least clearance 0.200 mm (meant 0.05 to 0.30)."), "{fit}");
    assert!(fit.ends_with(&format!("link: https://bomcad.com/open#fit/pump-on-bracket?in={root}&project=pump-mount\n")), "{fit}");
    let part = lines(&["--no-daemon", "part", "PM-0005"]);
    assert!(part.starts_with("PM-0005 · Screw, M4 × 10, socket head (bought)\n") && !part.contains("\n3d: "), "{part}");
    let gap = lines(&["--no-daemon", "measure", "gap", "pump", "cover"]);
    assert!(gap.starts_with("pump to cover: clearance 1.5 mm"), "{gap}");
    let moved = lines(&["--no-daemon", "measure", "move", "pump", "by=-1,0,0"]);
    assert!(moved.starts_with("pump moved by -1 0 0 mm cuts into bracket 563.873 mm³"), "{moved}");
    assert_eq!(lines(&["--no-daemon", "move", "pump", "-1", "0", "0"]).lines().next(), moved.lines().next());
    let json = json_of(&bomcad(&pump, &["--no-daemon", "--json", "print", "PM-0003", "plate=1"]));
    assert_eq!((json["result"]["seconds"].as_f64(), json["result"]["stale"].as_bool()), (Some(2211.0), Some(false)), "{json}");
    let primer = lines(&["--no-daemon", "reference"]);
    assert!(
        primer.starts_with("bomcad connects external agent harnesses")
            && primer.contains("Topics, each printed in full by `bomcad reference TOPIC`: project, costs, rules, links, picks, requests."),
        "{primer}"
    );
    assert!(lines(&["--no-daemon", "reference", "links"]).starts_with("# Links, version 1"));
    let wrong = bomcad(&pump, &["--no-daemon", "print", "PM-0003", "plat=2"]);
    assert_eq!(wrong.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("print takes no plat; did you mean plate?"), "{}", String::from_utf8_lossy(&wrong.stderr));

    let d = dir();
    let out = d.0.join("front.png");
    let picture = lines(&["--no-daemon", "picture", "3d", "PM-0001", "camera=front", "xray=cover", "width=320", "height=240", "--out", out.to_str().unwrap()]);
    assert!(out.is_file(), "{picture}");
    assert!(picture.contains(&format!("link: https://bomcad.com/open#3d/PM-0001?in={root}&project=pump-mount&camera=front&xray=cover")), "{picture}");
    let linked = lines(&["--no-daemon", "link", "3d", "PM-0001", "camera=front", "xray=cover"]);
    assert!(picture.ends_with(&format!("link: {linked}")), "the picture's link is the link: {picture} {linked}");

    let pick = d.0.join("pick.txt");
    fs::write(&pick, "file: cad/pump-mount.mesh\nsolid: bracket\nface: plane · n x=1.000 y=0.000 z=0.000 · thru x=50.000 y=30.000 z=30.000\n").unwrap();
    let read = lines(&["--no-daemon", "pick", "read", pick.to_str().unwrap()]);
    assert!(read.contains("area 1740 mm² · from 50 10 5 to 50 50 48.5"), "{read}");
    let by_pick = lines(&["--no-daemon", "pick", "link", pick.to_str().unwrap()]);
    let by_link = lines(&["--no-daemon", "link", "3d", "cad/pump-mount.mesh", "pick=face: plane · n x=1.000 y=0.000 z=0.000 · thru x=50.000 y=30.000 z=30.000"]);
    assert_eq!(by_pick, by_link, "one link writer");
    assert!(read.ends_with(&format!("link: {by_link}")), "{read}");
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            copy_tree(&path, &to.join(entry.file_name()));
        } else {
            fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

#[test]
fn a_daemon_answers_from_the_folder_as_it_is_now() {
    let d = dir();
    let (_held, sock) = socket();
    let s = sock.to_str().unwrap();
    copy_tree(&example("pump-mount"), &d.0);
    let ask = |args: &[&str]| {
        let mut all = vec!["--socket", s];
        all.extend(args);
        text_of(&bomcad(&d.0, &all))
    };
    assert!(ask(&["checks"]).ends_with("8 passed, 0 failed, 0 unmeasured\n"));
    let rules = d.0.join("bomcad.rules.toml");
    let text = fs::read_to_string(&rules).unwrap();
    fs::write(&rules, format!("{text}\n[[rule]]\nname = \"pump slides out 30 mm along x\"\nmove = \"pump\"\nby = [30.0, 0.0, 0.0]\nagainst = \"*\"\nmax = 0.0\n")).unwrap();
    let checks = ask(&["checks"]);
    assert!(checks.contains("rule:pump-slides-out-30-mm-along-x") && checks.ends_with("9 passed, 0 failed, 0 unmeasured\n"), "{checks}");
    let change = d.0.join("changes/2026-12-11-1200-longer-screws");
    fs::create_dir_all(&change).unwrap();
    fs::write(change.join("entry.md"), "---\ntitle: Longer screws\n---\n").unwrap();
    assert!(ask(&["open"]).contains("changes 2 ·"));
    assert!(ask(&["link", "change", "2026-12-11-1200-longer-screws"]).starts_with("https://bomcad.com/open#change/2026-12-11-1200-longer-screws?"));
    let _ = bomcad(&d.0, &["--socket", s, "stop"]);
}

#[test]
fn the_second_agent_s_requests_answer_in_one_command() {
    let d = dir();
    copy_tree(&example("pump-mount"), &d.0);
    let run = |args: &[&str]| {
        let mut all = vec!["--no-daemon"];
        all.extend(args);
        bomcad(&d.0, &all)
    };
    let lines = |args: &[&str]| {
        let out = run(args);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        text_of(&out)
    };
    let project = lines(&["project"]);
    assert!(project.contains("\nchecks: ") && project.contains("bomcad checks measures them"), "{project}");
    let help = text_of(&run(&["--help"]));
    assert!(help.contains("\n  project ") && !help.contains("\n  open "), "project is listed, open is not: {help}");

    let pasted = "file: cad/pump-mount.mesh\nsolid: bracket\nface: plane · n x=1.000 y=0.000 z=0.000 · thru x=50.000 y=30.000 z=30.000";
    assert!(lines(&["pick", "read", pasted]).contains("area 1740 mm²"), "pasted text is read as picks");

    let bom = lines(&["bom", "quantity=2"]);
    assert!(bom.contains("To buy:\n     2  PM-0004  Pump · DP-12-30\n     4  PM-0005  Screw, M4 × 10, socket head · ISO 4762 M4x10\n"), "{bom}");
    assert!(bom.contains("Tools:\n     -  PM-0007  Drill jig\n"), "{bom}");
    assert!(bom.contains("  18 g  PM-0008  PETG filament\n") && bom.contains("\n     2  PM-0003  Bracket\n"), "a part made here is listed with what it is made from: {bom}");
    assert!(bom.contains("#build/PM-0001?") && bom.contains("&quantity=2"), "the link opens the same build: {bom}");
    let plan = lines(&["bom", "plan=1", "quantity=2"]);
    for line in [
        "Materials for 2 × PM-0001 Pump mount\n",
        "Materials cost: 105.23 USD\n",
        "Labor: 44 min · 29.33 USD at 40.00 USD an hour\n",
        "  PM-0005 Screw, M4 × 10, socket head: 3 available (estimate), needs 4, 1 short, buy 1 × 50 · 4.20 USD · Fastener Depot",
        "To buy: 26.20 USD for 2 lines from 2 sellers\n",
        "Stock on hand covers 1 build; limited by Cover · PETG filament · Screw, M4 × 10, socket head; 1 balance unknown, counted as 0\n",
    ] {
        assert!(plan.contains(line), "{line} in {plan}");
    }
    let wrong = run(&["bom", "plan=PM-0001"]);
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("plan is yes or no: write plan=1 or plan=0"), "{}", String::from_utf8_lossy(&wrong.stderr));
    let part = lines(&["part", "PM-0001"]);
    assert!(part.contains("  Contains:\n    1 × Base plate https://"), "one component a line: {part}");

    let out = run(&["link", "print", "PM-0003", "layer=999"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stderr).contains("warning: layer 999 is past the print's 156 layers"), "{}", String::from_utf8_lossy(&out.stderr));
    let out = run(&["link", "3d", "PM-0001", "highlight=pmp"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("(nearest: pump)"), "{}", String::from_utf8_lossy(&out.stderr));

    let checks = lines(&["checks"]);
    assert!(checks.contains("pump at 10 positions along 20 0 0 mm against 5 solids: none came within reach"), "{checks}");
    assert!(checks.contains("over 705 of 904 mm² of pump;") && checks.contains("moves at least 100.00 mm with nothing in the way, as far as it was tested"), "{checks}");
    assert!(lines(&["reference", "requests"]).starts_with("# The engine's requests"));

    let picture = d.0.join("speed.png");
    let drawn = lines(&["picture", "print", "PM-0003", "color=speed", "width=320", "height=240", "--out", picture.to_str().unwrap()]);
    assert!(drawn.contains("Colours: speed, from "), "{drawn}");
}

#[test]
fn erp_cli_configure_serve_help_and_hsm_reconciliation() {
    let here = repo();

    // 1. `bomcad serve --help` exposes --workspace and --port cleanly
    let serve_help = bomcad(&here, &["serve", "--help"]);
    assert!(serve_help.status.success());
    let help_txt = text_of(&serve_help);
    assert!(help_txt.contains("--workspace") && help_txt.contains("--port"), "{help_txt}");

    // 2. `bomcad --json erp families` lists VT-MCR and HSM-CFG
    let fams = json_of(&bomcad(&here, &["--json", "erp", "families"]));
    assert_eq!(fams["ok"], true);
    let fam_ids: Vec<&str> = fams["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["family_id"].as_str().unwrap())
        .collect();
    assert!(fam_ids.contains(&"VT-MCR") && fam_ids.contains(&"HSM-CFG"), "{fams}");

    // 3. `bomcad --json erp configure VT-MCR ... --mesh-out` writes real .mesh and verifies fit
    let d = dir();
    let mesh_out = d.0.join("vt_cli.mesh");
    let valid_out = bomcad(
        &here,
        &[
            "--json",
            "erp",
            "configure",
            "VT-MCR",
            "drum_diameter_mm=600",
            "motor_frame=IEC132",
            "bracket_profile=Standard",
            "travel_length_m=100",
            "voltage=400V",
            "slip_ring_poles=8",
            "atex_zone=Zone1",
            "--mesh-out",
            mesh_out.to_str().unwrap(),
        ],
    );
    assert!(valid_out.status.success(), "{}", String::from_utf8_lossy(&valid_out.stderr));
    let valid = json_of(&valid_out);
    assert_eq!(valid["ok"], true);
    assert_eq!(valid["result"]["status"], "verified");
    assert_eq!(valid["result"]["selling_price"]["amount"], "12366.40");
    assert!(mesh_out.is_file());

    // 4. Clashing VT-MCR configuration caught by real bomcad-fit via CLI
    let clash_out = bomcad(
        &here,
        &[
            "--json",
            "erp",
            "configure",
            "VT-MCR",
            "drum_diameter_mm=400",
            "motor_frame=IEC132",
            "bracket_profile=Compact",
            "travel_length_m=50",
            "voltage=400V",
            "slip_ring_poles=8",
            "atex_zone=None",
        ],
    );
    assert!(clash_out.status.success());
    let clash = json_of(&clash_out);
    assert_eq!(clash["result"]["status"], "blocked_by_geometry");
    assert!(!clash["result"]["geometry_violations"].as_array().unwrap().is_empty());

    // 5. Read-only `homesodamachine` reconciliation via CLI when `BOMCAD_HSM_ROOT` is set
    if let Ok(hsm_env) = std::env::var("BOMCAD_HSM_ROOT") {
        let hsm = Path::new(&hsm_env);
        if hsm.join("hardware/ledger/materials.json").is_file() {
            let rec_out = bomcad(&here, &["--json", "erp", "reconcile-hsm", hsm.to_str().unwrap()]);
            assert!(rec_out.status.success(), "{}", String::from_utf8_lossy(&rec_out.stderr));
            let rec = json_of(&rec_out);
            assert_eq!(rec["ok"], true);
            assert_eq!(rec["result"]["purchase_spend_delta"]["amount"], "0.00");
            assert!(rec["result"]["parts_total"].as_u64().unwrap() > 100);
        }
    }
}
