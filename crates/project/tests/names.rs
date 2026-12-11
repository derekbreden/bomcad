//! The one lookup every typed name goes through: each rule, each ambiguity, the nearest names a
//! refusal offers, and how long a lookup takes in a large project.
use bomcad_project::{Found, Options, Project, Rule};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::Instant,
};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir() -> Dir {
    let path = std::env::temp_dir().join(format!("bomcad-names-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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
    let project = Project::open(root, &Options::default()).unwrap();
    assert_eq!(project.problems, vec![]);
    project
}

/// The id of the part a name finds, and the rule that found it.
fn part(project: &Project, name: &str) -> (String, Rule) {
    match project.lookup(name) {
        (Found::Part(p), Some(rule)) => (p.id.clone(), rule),
        other => panic!("{name:?} found {other:?}"),
    }
}

/// What a name matched more than once, and by which rule.
fn ambiguous(project: &Project, name: &str) -> (Rule, Vec<String>) {
    match project.find(name) {
        Found::Ambiguous(a) => (a.rule, a.matches),
        other => panic!("{name:?} found {other:?}"),
    }
}

/// A catalog with an assembly, a bracket, files no part names, and a scene.
fn machine(root: &Path) -> Project {
    put(root, "bomcad.toml", "[scenes]\nwhole = \"cad/whole.mesh\"\nlonely = \"other/lonely.obj\"\n");
    put(
        root,
        "parts.json",
        r#"{"schema": 1, "parts": [
  {"id": "SM-1", "name": "Soda machine", "kind": "assembly", "aliases": ["machine"], "models": [{"file": "cad/whole.mesh"}], "bom": [{"part": "SM-2", "quantity": 1}]},
  {"id": "SM-2", "name": "Bracket", "kind": "made", "aliases": ["bracket"], "models": [{"file": "cad/bracket.stl"}]}
]}"#,
    );
    for file in ["cad/whole.mesh", "cad/bracket.stl", "x/y/enclosure-assembly.step", "x/y/enclosure-assembly.step.mesh", "x/y/enclosure-base.step", "other/lonely.obj", "docs/notes.txt"] {
        put(root, file, "x");
    }
    open(root)
}

#[test]
fn rule_1_a_parts_id_exactly_else_ignoring_ascii_case() {
    let dir = dir();
    let project = machine(&dir.0);
    assert_eq!(part(&project, "SM-2"), ("SM-2".into(), Rule::Id));
    assert_eq!(part(&project, "sm-2"), ("SM-2".into(), Rule::Id));
    assert_eq!(part(&project, "x/y/enclosure-base.step"), ("x/y/enclosure-base.step".into(), Rule::Id), "a file no part names is listed with its path as its id");
}

#[test]
fn rule_2_a_file_path_from_the_root_exactly() {
    let dir = dir();
    let project = machine(&dir.0);
    assert_eq!(part(&project, "cad/bracket.stl"), ("SM-2".into(), Rule::Path));
    assert_eq!(part(&project, "./cad/../cad/whole.mesh"), ("SM-1".into(), Rule::Path));
    assert_eq!(project.lookup("docs/notes.txt"), (Found::File("docs/notes.txt".into()), Some(Rule::Path)));
    assert_eq!(project.find("cad/Bracket.stl"), Found::Nothing, "a path is matched exactly");
}

#[test]
fn rule_3_a_scenes_name() {
    let dir = dir();
    let project = machine(&dir.0);
    assert_eq!(part(&project, "whole"), ("SM-1".into(), Rule::Scene));
    assert_eq!(part(&project, "lonely"), ("other/lonely.obj".into(), Rule::Scene));
}

#[test]
fn rule_4_a_parts_name_or_alias_ignoring_case_and_runs_of_spaces() {
    let dir = dir();
    let project = machine(&dir.0);
    assert_eq!(part(&project, "Soda machine"), ("SM-1".into(), Rule::Name));
    assert_eq!(part(&project, "  soda   MACHINE "), ("SM-1".into(), Rule::Name));
    assert_eq!(part(&project, "Bracket"), ("SM-2".into(), Rule::Name), "its name and its alias are one part");
    assert_eq!(part(&project, "MACHINE"), ("SM-1".into(), Rule::Name));
    assert_eq!(project.find("lonely obj"), Found::Nothing, "a file no part names has no name of its own here");
}

#[test]
fn rule_5_a_path_without_its_model_extension() {
    let dir = dir();
    let project = machine(&dir.0);
    assert_eq!(part(&project, "cad/bracket"), ("SM-2".into(), Rule::Stem));
    assert_eq!(part(&project, "cad/whole"), ("SM-1".into(), Rule::Stem));
    assert_eq!(part(&project, "x/y/enclosure-assembly"), ("x/y/enclosure-assembly.step".into(), Rule::Stem), "a model and its .mesh are one model");
    assert_eq!(project.find("x/y/Enclosure-Assembly"), Found::Nothing, "a path is matched exactly");
}

#[test]
fn rule_6_a_bare_file_name_with_or_without_its_extension() {
    let dir = dir();
    let project = machine(&dir.0);
    for name in ["enclosure-assembly", "enclosure-assembly.step", "enclosure-assembly.step.mesh"] {
        assert_eq!(part(&project, name), ("x/y/enclosure-assembly.step".into(), Rule::FileName), "{name}");
    }
    assert_eq!(part(&project, "whole.mesh"), ("SM-1".into(), Rule::FileName));
    assert_eq!(part(&project, "enclosure-base"), ("x/y/enclosure-base.step".into(), Rule::FileName));
    assert_eq!(project.find("notes"), Found::Nothing, "only model files are found by their names");
}

#[test]
fn without_a_catalog_the_parts_are_the_files() {
    let dir = dir();
    for file in ["cad/bracket.step", "cad/bracket.stl", "cad/plate.3mf"] {
        put(&dir.0, file, "x");
    }
    let project = open(&dir.0);
    assert_eq!(part(&project, "cad/bracket"), ("cad/bracket".into(), Rule::Id));
    assert_eq!(part(&project, "CAD/Plate"), ("cad/plate".into(), Rule::Id));
    assert_eq!(part(&project, "Bracket"), ("cad/bracket".into(), Rule::Name));
    assert_eq!(part(&project, "bracket.stl"), ("cad/bracket".into(), Rule::FileName), "two files of one part are one thing");
}

#[test]
fn ids_alike_but_for_case_are_ambiguous() {
    let dir = dir();
    put(&dir.0, "parts.json", r#"{"schema": 1, "parts": [{"id": "AB-1", "name": "One", "kind": "made"}, {"id": "ab-1", "name": "Two", "kind": "made"}]}"#);
    let project = open(&dir.0);
    assert_eq!(part(&project, "ab-1"), ("ab-1".into(), Rule::Id), "an exact id wins");
    assert_eq!(ambiguous(&project, "Ab-1"), (Rule::Id, vec!["AB-1".into(), "ab-1".into()]));
}

#[test]
fn a_name_or_alias_of_two_parts_is_ambiguous_and_stops_there() {
    let dir = dir();
    put(
        &dir.0,
        "parts.json",
        r#"{"schema": 1, "parts": [{"id": "P-1", "name": "Post", "kind": "made"}, {"id": "P-2", "name": "Leg", "aliases": ["post"], "kind": "made"}]}"#,
    );
    put(&dir.0, "cad/post.stl", "x");
    let project = open(&dir.0);
    let (rule, matches) = ambiguous(&project, "POST");
    assert_eq!((rule, matches.as_slice()), (Rule::Name, ["P-1".to_owned(), "P-2".to_owned()].as_slice()), "the file named post is not reached");
    let Found::Ambiguous(a) = project.find("post") else { panic!() };
    assert_eq!(a.message("post"), "\"post\" is the name or alias of 2 parts: P-1, P-2");
}

#[test]
fn two_models_with_one_stem_are_ambiguous_by_path() {
    let dir = dir();
    put(&dir.0, "parts.json", r#"{"schema": 1, "parts": [{"id": "P-1", "name": "Plate", "kind": "made"}]}"#);
    for file in ["cad/twin.step", "cad/twin.stl"] {
        put(&dir.0, file, "x");
    }
    let project = open(&dir.0);
    assert_eq!(ambiguous(&project, "cad/twin"), (Rule::Stem, vec!["cad/twin.step".into(), "cad/twin.stl".into()]));
}

#[test]
fn two_models_with_one_file_name_are_ambiguous_by_path() {
    let dir = dir();
    for file in ["a/knob.stl", "b/knob.stl", "c/knob.step", "c/knob.step.mesh"] {
        put(&dir.0, file, "x");
    }
    let project = open(&dir.0);
    assert_eq!(ambiguous(&project, "knob.stl"), (Rule::FileName, vec!["a/knob.stl".into(), "b/knob.stl".into()]));
    assert_eq!(part(&project, "knob.step.mesh"), ("c/knob".into(), Rule::FileName));
    assert_eq!(ambiguous(&project, "knob"), (Rule::Name, vec!["a/knob".into(), "b/knob".into(), "c/knob".into()]), "without a catalog a file's stem is its part's name");
    put(&dir.0, "parts.json", r#"{"schema": 1, "parts": [{"id": "P-1", "name": "Plate", "kind": "made"}]}"#);
    let project = open(&dir.0);
    let (rule, matches) = ambiguous(&project, "knob");
    assert_eq!((rule, matches.as_slice()), (Rule::FileName, ["a/knob.stl".to_owned(), "b/knob.stl".to_owned(), "c/knob.step".to_owned()].as_slice()));
    let Found::Ambiguous(a) = project.find("knob") else { panic!() };
    assert_eq!(a.message("knob"), "\"knob\" is the file name of 3 models: a/knob.stl, b/knob.stl, c/knob.step");
}

#[test]
fn a_refusal_offers_the_nearest_names_best_first() {
    let dir = dir();
    let project = machine(&dir.0);
    let near = project.nearest("x/y/Enclosure-Assembly");
    assert_eq!(near[0], "x/y/enclosure-assembly.step", "the same stem comes first: {near:?}");
    assert_eq!(project.nearest("x/y/enclosure-assembly.stp")[0], "x/y/enclosure-assembly.step");
    assert_eq!(project.nearest("soda")[0], "Soda machine", "then names that hold it");
    assert_eq!(project.nearest("brackt"), ["bracket", "cad/bracket.stl"], "then the nearest by edit distance, one spelling of each, an alias before a name");
    assert!(project.nearest("enclosure").len() <= 5);
    assert_eq!(project.nearest("zzzzzzzzzzzz"), Vec::<String>::new());
}

/// A project of 1,000 catalog parts and 23,000 files, 6,000 of them models: a lookup by every
/// rule reads only the indexes built when the project was read.
#[test]
fn a_lookup_in_a_large_project_reads_no_folder() {
    let dir = dir();
    let root = &dir.0;
    let mut parts = Vec::new();
    for i in 0..1000 {
        parts.push(format!(r#"{{"id": "L-{i:04}", "name": "Part number {i}", "kind": "made", "aliases": ["alias-{i}"], "models": [{{"file": "f{}/model-{i}.step"}}]}}"#, i % 230));
    }
    put(root, "parts.json", &format!(r#"{{"schema": 1, "parts": [{}]}}"#, parts.join(",")));
    for i in 0..23_000 {
        let name = if i < 6000 { format!("f{}/model-{i}.step", i % 230) } else { format!("f{}/note-{i}.txt", i % 230) };
        put(root, &name, "");
    }
    let started = Instant::now();
    let project = open(root);
    let read = started.elapsed();
    let names = ["L-0500", "l-0500", "f10/model-10.step", "part   NUMBER 500", "alias-999", "f17/model-5997", "model-5998.step", "model-4999"];
    let rounds = 200;
    let started = Instant::now();
    for _ in 0..rounds {
        for name in names {
            assert!(matches!(project.find(name), Found::Part(_)), "{name}");
        }
    }
    let each = started.elapsed() / (rounds * names.len() as u32);
    let started = Instant::now();
    let near = project.nearest("modle-123");
    let refused = started.elapsed();
    assert_eq!(near[0], "f123/model-123.step");
    println!("read in {read:?}; a lookup takes {each:?}; the nearest names to a slip in {refused:?}: {near:?}");
    assert!(each.as_micros() < 200, "a lookup took {each:?}");
}
