//! Opening real folders: discovery, the manifest, the catalog and prints, with every problem
//! named by file and line.
use bomcad_project::{Found, Kind, Options, PrintSource, Project, changed};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir() -> Dir {
    let path = std::env::temp_dir().join(format!("bomcad-project-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    Dir(path)
}

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn open(root: &Path) -> Project {
    Project::open(root, &Options::default()).unwrap()
}

fn ids(project: &Project) -> Vec<&str> {
    project.parts.iter().map(|p| p.id.as_str()).collect()
}

fn discovery_folder(root: &Path) {
    put(root, ".gitignore", "ignored/\n*.tmp.stl\n!cad/keep.tmp.stl\n");
    for file in [
        "cad/bracket.step",
        "cad/bracket.step.mesh",
        "cad/bracket.stl",
        "cad/sub/bracket.gcode.3mf",
        "cad/plate.3mf",
        "cad/keep.tmp.stl",
        "cad/junk.tmp.stl",
        "prints/lonely.gcode",
        "motor.glb",
        "ignored/hidden.stl",
        ".hidden/x.stl",
        "node_modules/y.stl",
        "target/z.stl",
        "build/w.stl",
        "docs/guide.pdf",
        "changes/2026-01-01-0900-first/1-before.png",
        "changes/2026-01-01-0900-first/1-after.png",
        "notes.txt",
    ] {
        put(root, file, "x");
    }
    put(root, "docs/guide.pdf.json", r#"{"title": "Assembly guide", "summary": "How it goes together", "parts": ["motor"]}"#);
    put(root, "changes/2026-01-01-0900-first/entry.md", "---\ntitle: First\ndate: 2026-01-01T09:00:00Z\nparts: [motor]\n---\nProse.\n");
    put(root, "bomcad.rules.toml", "[[rule]]\nname = \"motor clears\"\ngap = [\"motor\", \"plate\"]\nmin = 1.0\n");
}

#[test]
fn discovery_finds_parts_prints_guides_changes_and_rules() {
    let dir = dir();
    discovery_folder(&dir.0);
    let project = open(&dir.0);
    assert_eq!(project.problems, vec![]);
    assert_eq!(ids(&project), ["motor", "cad/bracket", "cad/junk.tmp", "cad/keep.tmp", "cad/plate", "ignored/hidden", "prints/lonely.gcode"], "what git ignores is found too");
    let bracket = project.part("cad/bracket").unwrap();
    assert_eq!((bracket.name.as_str(), bracket.kind, bracket.folder.as_deref()), ("bracket", Kind::File, Some("cad")));
    let models: Vec<(&str, &str)> = bracket.models.iter().map(|m| (m.file.as_str(), m.read.as_str())).collect();
    assert_eq!(models, [("cad/bracket.step", "cad/bracket.step.mesh"), ("cad/bracket.stl", "cad/bracket.stl")]);
    assert_eq!(bracket.prints[0].file, "cad/sub/bracket.gcode.3mf");
    assert_eq!(bracket.prints[0].from, PrintSource::Discovery);
    let lonely = project.part("prints/lonely.gcode").unwrap();
    assert!(lonely.models.is_empty());
    assert_eq!(lonely.prints[0].file, "prints/lonely.gcode");
    assert_eq!(project.guides.len(), 1);
    assert_eq!((project.guides[0].title.as_str(), project.guides[0].parts.as_slice()), ("Assembly guide", &["motor".to_owned()][..]));
    assert_eq!(project.changes[0].title, "First");
    assert_eq!(project.changes[0].pairs[0].after.as_deref(), Some("changes/2026-01-01-0900-first/1-after.png"));
    assert_eq!(project.rules.as_ref().unwrap().rules[0].name, "motor clears");
    assert_eq!(project.places(), ["parts", "checks", "changes", "guides"]);
    assert_eq!(project.index.files, 17, "every file not hidden or skipped");
    let folder = dir.0.canonicalize().unwrap();
    assert_eq!(project.name, folder.file_name().unwrap().to_str().unwrap());
    assert!(project.roots.is_empty());
}

#[test]
fn twenty_thousand_files_open_in_well_under_a_second() {
    let dir = dir();
    for d in 0..100 {
        let folder = dir.0.join(format!("d{d:03}"));
        fs::create_dir_all(&folder).unwrap();
        for f in 0..200 {
            let name = if f < 2 { format!("part{f}.stl") } else { format!("note{f}.txt") };
            fs::write(folder.join(name), b"").unwrap();
        }
    }
    let started = Instant::now();
    let project = open(&dir.0);
    let took = started.elapsed();
    assert_eq!(project.index.files, 20_000);
    assert_eq!(project.parts.len(), 200);
    assert!(took < Duration::from_millis(500), "opened 20,000 files in {took:?}");
}

#[test]
fn the_manifest_names_the_catalog_and_its_base() {
    let dir = dir();
    let root = &dir.0;
    put(root, "bomcad.toml", "name = \"Bench\"\nid = \"bench\"\nscene = \"assembly\"\n\n[scenes]\nassembly = \"hw/cad/assembly.mesh\"\n\n[parts]\nfile = \"hw/ledger/parts.json\"\nbase = \"hw\"\n\n[prints]\nfile = \"prints.json\"\n\n[files]\nunits = \"in\"\n");
    put(
        root,
        "hw/ledger/parts.json",
        r#"{"schema": 1, "materials": [
  {"id": "B-1", "shortName": "Bench", "description": "Bench, assembled", "kind": "assembly",
   "models": [{"file": "cad/assembly.mesh"}], "bom": {"items": [{"material": "B-2", "quantity": 2, "bodies": ["leg-*"]}]}},
  {"id": "B-2", "description": "Leg", "kind": "manufactured", "aliases": ["leg", "post"], "models": [{"file": "cad/leg.step"}],
   "prints": [{"file": "prints/leg-a.gcode.3mf", "plate": 2}]},
  {"id": "B-3", "description": "Foot", "kind": "manufactured", "aliases": ["post"], "models": [{"file": "cad/foot.stl"}]}
]}"#,
    );
    put(root, "prints.json", r#"{"B-2": {"slice": "hw/prints/leg-b.gcode.3mf"}, "B-3": {"slice": "hw/prints/foot.gcode.3mf", "plate": 3, "sha256": "x"}}"#);
    for file in ["hw/cad/assembly.mesh", "hw/cad/leg.step", "hw/cad/leg.step.mesh", "hw/cad/foot.stl", "hw/cad/spare.obj", "hw/prints/leg-a.gcode.3mf", "hw/prints/foot.gcode.3mf"] {
        put(root, file, "x");
    }
    let project = open(root);
    assert_eq!(project.problems, vec![]);
    assert_eq!((project.name.as_str(), project.id.as_str()), ("Bench", "bench"));
    assert_eq!(project.catalog_file.as_deref(), Some("hw/ledger/parts.json"));
    assert_eq!(ids(&project), ["B-1", "B-2", "B-3", "hw/cad/spare.obj"]);
    assert_eq!(project.roots, ["B-1", "B-3"], "with no roots, every part no bom names");
    let leg = project.part("B-2").unwrap();
    assert_eq!((leg.models[0].file.as_str(), leg.models[0].read.as_str()), ("hw/cad/leg.step", "hw/cad/leg.step.mesh"));
    assert_eq!((leg.prints.len(), leg.prints[0].file.as_str(), leg.prints[0].plate, leg.prints[0].from), (1, "hw/prints/leg-a.gcode.3mf", 2, PrintSource::Catalog));
    let foot = project.part("B-3").unwrap();
    assert_eq!((foot.prints[0].file.as_str(), foot.prints[0].plate, foot.prints[0].from), ("hw/prints/foot.gcode.3mf", 3, PrintSource::Prints));
    assert_eq!(foot.prints[0].more["sha256"], "x");
    assert_eq!(foot.models[0].units, Some(bomcad_scene::Units::Inch));
    let spare = project.part("hw/cad/spare.obj").unwrap();
    assert!(spare.other);
    assert_eq!(project.default_scene().as_deref(), Some("hw/cad/assembly.mesh"));

    assert!(matches!(project.find("B-2"), Found::Part(p) if p.id == "B-2"));
    assert!(matches!(project.find("hw/cad/leg.step"), Found::Part(p) if p.id == "B-2"));
    assert!(matches!(project.find("hw/cad/leg.step.mesh"), Found::Part(p) if p.id == "B-2"));
    assert!(matches!(project.find("leg"), Found::Part(p) if p.id == "B-2"));
    assert!(matches!(project.find("post"), Found::Ambiguous(ref a) if a.matches == ["B-2", "B-3"]));
    assert!(matches!(project.find("hw/prints/foot.gcode.3mf"), Found::Part(p) if p.id == "B-3"));
    assert_eq!(project.find("prints.json"), Found::File("prints.json".into()));
    assert_eq!(project.find("lge"), Found::Nothing);
    assert_eq!(project.used_in("B-2").iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["B-1"]);
}

#[test]
fn a_section_that_failed_is_not_replaced_by_its_default() {
    let dir = dir();
    let root = &dir.0;
    put(root, "bomcad.toml", "name = \"x\"\n\n[parts]\nfile = \"parts.json\"\nbsae = \".\"\n");
    put(root, "parts.json", r#"{"schema": 1, "parts": [{"id": "a", "name": "A", "kind": "made"}]}"#);
    put(root, "a.stl", "x");
    let project = open(root);
    assert_eq!(project.problems.len(), 1);
    let p = &project.problems[0];
    assert_eq!((p.file.as_str(), p.line, p.key.as_deref()), ("bomcad.toml", Some(5), Some("parts.bsae")));
    assert!(project.parts.is_empty(), "neither the catalog nor discovery stands in: {:?}", ids(&project));
    assert!(project.places().is_empty());

    put(root, "bomcad.toml", "name = \"x\"\n[files\n");
    let project = open(root);
    assert_eq!((project.problems.len(), project.problems[0].line), (1, Some(2)));
    assert!(project.parts.is_empty());
    assert_eq!(project.name, root.canonicalize().unwrap().file_name().unwrap().to_str().unwrap(), "a name the failed file gave is not read");
}

#[test]
fn every_problem_names_its_file_and_line() {
    let dir = dir();
    let root = &dir.0;
    put(root, "parts.json", "{\n  \"schema\": 1,\n  \"parts\": [\n    {\"id\": \"a\", \"name\": \"A\", \"kind\": \"assembly\", \"bom\": [{\"part\": \"b\", \"quantity\": 1}]},\n    {\"id\": \"b\", \"name\": \"B\", \"kind\": \"assembly\", \"bom\": [{\"part\": \"a\", \"quantity\": 1}, {\"part\": \"zz\", \"quantity\": 1}]}\n  ]\n}\n");
    put(root, "prints.json", "{\n  \"nobody\": {\"file\": \"x.gcode\"}\n}\n");
    put(root, "bomcad.rules.toml", "[[rule]]\nname = \"r\"\ngap = [\"a\", \"b\"]\n");
    put(root, "changes/one/entry.md", "no front matter\n");
    put(root, "docs/g.pdf", "x");
    put(root, "docs/g.pdf.json", "{\"title\": \"G\",\n \"parts\": [\"nobody\"], \"cover\": \"kept\"}");
    let project = open(root);
    let mut found: Vec<(String, Option<u32>)> = project.problems.iter().map(|p| (p.file.clone(), p.line)).collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("bomcad.rules.toml".to_owned(), Some(1)),
            ("changes/one/entry.md".to_owned(), Some(1)),
            ("docs/g.pdf.json".to_owned(), Some(2)),
            ("parts.json".to_owned(), Some(4)),
            ("parts.json".to_owned(), Some(5)),
            ("prints.json".to_owned(), Some(2)),
        ]
    );
    let cycle = project.problems.iter().find(|p| p.message.contains("contains itself")).unwrap();
    assert_eq!(cycle.message, "part a contains itself: a → b → a");
}

#[test]
fn a_refresh_says_what_changed() {
    let dir = dir();
    let root = &dir.0;
    discovery_folder(root);
    let before = open(root);
    std::thread::sleep(Duration::from_millis(20));
    put(root, "cad/plate.3mf", "longer now");
    put(root, "cad/new.stl", "x");
    fs::remove_file(root.join("motor.glb")).unwrap();
    put(root, "bomcad.rules.toml", "[[rule]]\nname = \"motor clears more\"\ngap = [\"motor\", \"plate\"]\nmin = 2.0\n");
    let after = open(root);
    let found = changed(&before, &after, &["cad/keep.tmp.stl".to_owned()]);
    let kinds: Vec<(&str, Vec<&str>)> = found.iter().map(|c| (c.kind, c.names.iter().map(String::as_str).collect())).collect();
    assert_eq!(kinds, [("model", vec!["cad/keep.tmp", "cad/new", "cad/plate", "motor"]), ("rules", vec!["bomcad.rules.toml"])]);
    assert!(changed(&after, &open(root), &[]).is_empty());
}

#[test]
fn files_include_and_exclude_narrow_discovery() {
    let dir = dir();
    let root = &dir.0;
    discovery_folder(root);
    put(root, "bomcad.toml", "[files]\ninclude = [\"cad/**\", \"ignored/**\"]\nexclude = [\"**/*.tmp.stl\"]\n");
    let project = open(root);
    assert_eq!(project.problems, vec![]);
    assert_eq!(ids(&project), ["cad/bracket", "cad/plate", "ignored/hidden"]);
}

#[test]
fn a_print_named_without_a_folder_is_the_newest_sliced_file_of_that_name() {
    let dir = dir();
    let root = &dir.0;
    put(root, "bomcad.toml", "[parts]\nfile = \"hw/parts.json\"\nbase = \"hw\"\n\n[prints]\nfile = \"prints.json\"\n");
    put(
        root,
        "hw/parts.json",
        "{\"schema\": 1, \"parts\": [\n{\"id\": \"a\", \"name\": \"A\", \"kind\": \"made\", \"prints\": [{\"file\": \"a.gcode.3mf\"}]},\n{\"id\": \"b\", \"name\": \"B\", \"kind\": \"widget\"},\n{\"id\": \"c\", \"name\": \"C\", \"kind\": \"made\", \"prints\": [{\"file\": \"gone.gcode\"}]},\n{\"id\": \"d\", \"name\": \"D\", \"kind\": \"made\"}\n]}",
    );
    put(root, "prints.json", "{\n  \"b\": {\"slice\": \"b.gcode.3mf\"},\n  \"d\": {\"file\": \"missing.gcode\"}\n}\n");
    put(root, "hw/prints/old/a.gcode.3mf", "x");
    std::thread::sleep(Duration::from_millis(20));
    put(root, "hw/prints/new/a.gcode.3mf", "x");
    put(root, "elsewhere/b.gcode.3mf", "x");
    let project = open(root);
    assert_eq!(project.part("a").unwrap().prints[0].file, "hw/prints/new/a.gcode.3mf", "the newest of two");
    let b = project.part("b").unwrap();
    assert_eq!((b.kind, b.kind.name(), b.prints[0].file.as_str()), (Kind::Other, "other", "elsewhere/b.gcode.3mf"));
    assert_eq!(project.part("c").unwrap().prints[0].file, "gone.gcode");
    assert!(project.part("d").unwrap().prints.is_empty());
    let found: Vec<(&str, Option<u32>, &str)> = project.problems.iter().map(|p| (p.file.as_str(), p.line, p.message.as_str())).collect();
    assert_eq!(
        found,
        [
            ("hw/parts.json", Some(3), "part b: kind \"widget\" is not assembly, made, bought or tool"),
            ("hw/parts.json", Some(4), "part c: no sliced file named \"gone.gcode\" was found; give its path from hw"),
            ("prints.json", Some(3), "the print of d: no sliced file named \"missing.gcode\" was found; give its path from the root"),
        ]
    );
}

#[test]
fn a_gltf_too_long_to_be_metres_asks_for_its_unit() {
    let dir = dir();
    let root = &dir.0;
    let glb = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/bracket/bracket.glb");
    fs::create_dir_all(root.join("cad")).unwrap();
    fs::copy(&glb, root.join("cad/bracket.glb")).unwrap();
    let project = open(root);
    let found: Vec<(&str, Option<&str>, &str)> = project.problems.iter().map(|p| (p.file.as_str(), p.key.as_deref(), p.message.as_str())).collect();
    assert_eq!(
        found,
        [(
            "cad/bracket.glb",
            Some("units"),
            "this glTF states no unit, so it reads in metres: 120 m long. If it was written in millimetres, say so in bomcad.toml: units = \"mm\" under [files], or on its [scenes] entry"
        )]
    );
    put(root, "bomcad.toml", "[files]\nunits = \"mm\"\n");
    let project = open(root);
    assert_eq!(project.problems, vec![]);
    assert_eq!(project.part("cad/bracket").unwrap().models[0].units, Some(bomcad_scene::Units::Millimetre));
    put(root, "bomcad.toml", "[scenes]\nbracket = { path = \"cad/bracket.glb\", units = \"mm\" }\n");
    let project = open(root);
    assert_eq!(project.problems, vec![]);
    assert_eq!(project.model_file("cad/bracket.glb").units, Some(bomcad_scene::Units::Millimetre));
}

#[test]
fn imported_parts_and_reusable_tools_are_distinct_and_watched() {
    let Dir(ref root) = dir();
    put(root, "parts.json", r#"{"schema":1,"cost_root":"rig","parts":[
        {"id":"rig","name":"Rig","kind":"tool","bom":{"items":[],"imports":{"source":"fixture/list.json","parts":{"plate":{"material":"P","bodies":["base"]}},"hardware":{"vise":{"part":"V","relationship":"used-with"}}}}},
        {"id":"P","name":"Plate","kind":"made"},{"id":"V","name":"Vise","kind":"tool"}]}"#);
    let rows = r#"{"parts":[{"name":"plate","quantity":2,"role":"base"}],"hardware":[{"name":"vise","quantity":1}]}"#;
    put(root, "fixture/list.json", rows);
    let before = open(root);
    assert!(before.problems.is_empty(), "{:?}", before.problems);
    assert_eq!(before.cost_root.as_deref(), Some("rig"));
    let part = before.part("rig").unwrap();
    assert_eq!(part.bom.len(), 1);
    assert_eq!(part.bom[0].solids, ["base"]);
    assert_eq!(part.bom[0].quantity, 2.);
    assert_eq!(part.more["relations"][0]["kind"], "used-with");
    put(root, "fixture/list.json", &rows.replace(":2", ":12"));
    assert!(before.watch.changed(&before.root).unwrap().contains(&"fixture/list.json".to_owned()));
    let updated = open(root);
    assert_eq!(updated.part("rig").unwrap().bom[0].quantity, 12.);
    let changes = changed(&before, &updated, &[]);
    assert_eq!(changes[0].kind, "catalog");
    assert_eq!(changes[0].names, ["rig"]);
    let ledger = changed(&updated, &updated, &["stock.json".into()]);
    assert_eq!(ledger[0].kind, "materials");
    #[cfg(unix)]
    {
        let other = dir();
        put(&other.0, "outside.json", rows);
        fs::remove_file(root.join("fixture/list.json")).unwrap();
        std::os::unix::fs::symlink(other.0.join("outside.json"), root.join("fixture/list.json")).unwrap();
        let p = open(root);
        assert!(p.part("rig").unwrap().bom.is_empty());
        assert!(p.problems.iter().any(|issue| issue.key.as_deref() == Some("bom.imports")));
    }
}
