use super::*;

/// A folder of its own for one test, emptied first.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bomcad-history-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("project")).unwrap();
    dir
}

/// An ASCII STL of a box `x` mm long: each length gives the file a different size.
fn stl(x: f32) -> String {
    let c = |i: usize| [if i & 1 == 1 { x } else { 0.0 }, if i & 2 == 2 { 10.0 } else { 0.0 }, if i & 4 == 4 { 10.0 } else { 0.0 }];
    let quads = [[0, 2, 6, 4], [1, 5, 7, 3], [0, 4, 5, 1], [2, 3, 7, 6], [0, 1, 3, 2], [4, 6, 7, 5]];
    let mut out = String::from("solid part\n");
    for q in quads {
        for t in [[q[0], q[2], q[1]], [q[0], q[3], q[2]]] {
            out.push_str("facet normal 0 0 0\nouter loop\n");
            for v in t {
                let p = c(v);
                out.push_str(&format!("vertex {} {} {}\n", p[0], p[1], p[2]));
            }
            out.push_str("endloop\nendfacet\n");
        }
    }
    out + "endsolid part\n"
}

fn history(dir: &Path, budget: u64) -> History {
    History::with_budget(dir, Arc::new(Digests::new(dir.join("digests.json"))), budget)
}

fn digest_of(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[test]
fn a_read_is_kept_as_the_files_current_version() {
    let dir = folder("read");
    let root = dir.join("project");
    let file = root.join("part.stl");
    std::fs::write(&file, stl(10.0)).unwrap();
    let h = history(&dir, HISTORY_BYTES);
    assert!(h.record(&root, &file, &Default::default()).unwrap());
    assert!(!h.record(&root, &file, &Default::default()).unwrap(), "the same bytes are not kept twice");
    let versions = h.versions(&root, &file);
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].digest, digest_of(&stl(10.0)));
    let kept = bomcad_io::load(&dir.join("history").join(short(&root.to_string_lossy())).join(&versions[0].scene), &Default::default()).unwrap();
    assert_eq!(kept.solids.len(), 1);
    assert_eq!(kept.solids[0].name, "part");
    assert!(h.find(&root, &file, "previous").is_none(), "a file read once has no previous version");
}

#[test]
fn the_version_before_a_change_is_its_previous() {
    let dir = folder("change");
    let root = dir.join("project");
    let file = root.join("part.stl");
    let h = history(&dir, HISTORY_BYTES);
    std::fs::write(&file, stl(10.0)).unwrap();
    h.record(&root, &file, &Default::default()).unwrap();
    std::fs::write(&file, stl(12.5)).unwrap();
    let before = h.find(&root, &file, "previous").expect("the bytes read before the change");
    assert_eq!(before.version.digest, digest_of(&stl(10.0)));
    h.record(&root, &file, &Default::default()).unwrap();
    let after = h.find(&root, &file, "previous").expect("still the version before");
    assert_eq!(after.version.digest, before.version.digest);
    let scene = bomcad_io::load(&after.path, &Default::default()).unwrap();
    assert_eq!(scene.bounds().unwrap()[1][0], 10.0);
    let prefix = &digest_of(&stl(12.5))[..PREFIX];
    assert_eq!(h.find(&root, &file, prefix).unwrap().version.digest, digest_of(&stl(12.5)));
}

#[test]
fn a_file_changed_twice_between_reads_keeps_what_was_read() {
    let dir = folder("twice");
    let root = dir.join("project");
    let file = root.join("part.stl");
    let h = history(&dir, HISTORY_BYTES);
    std::fs::write(&file, stl(10.0)).unwrap();
    h.record(&root, &file, &Default::default()).unwrap();
    std::fs::write(&file, stl(11.0)).unwrap();
    std::fs::write(&file, stl(12.25)).unwrap();
    h.record(&root, &file, &Default::default()).unwrap();
    let digests: Vec<String> = h.versions(&root, &file).into_iter().map(|v| v.digest).collect();
    assert_eq!(digests, [digest_of(&stl(12.25)), digest_of(&stl(10.0))]);
    assert_eq!(h.find(&root, &file, "previous").unwrap().version.digest, digest_of(&stl(10.0)));
}

#[test]
fn the_budget_lets_the_oldest_go_but_never_the_current_or_the_one_before() {
    let dir = folder("budget");
    let root = dir.join("project");
    let file = root.join("part.stl");
    let h = history(&dir, 1);
    let lengths = [10.0, 11.5, 12.25, 13.125];
    for x in lengths {
        std::fs::write(&file, stl(x)).unwrap();
        h.record(&root, &file, &Default::default()).unwrap();
    }
    let digests: Vec<String> = h.versions(&root, &file).into_iter().map(|v| v.digest).collect();
    assert_eq!(digests, [digest_of(&stl(13.125)), digest_of(&stl(12.25))]);
    let files = std::fs::read_dir(h.folder(&root)).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "mesh")).count();
    assert_eq!(files, 2, "the scenes of the versions let go are deleted");
    let roomy = history(&dir, HISTORY_BYTES);
    std::fs::write(&file, stl(14.0)).unwrap();
    roomy.record(&root, &file, &Default::default()).unwrap();
    assert_eq!(roomy.versions(&root, &file).len(), 3);
}

#[test]
fn a_limit_of_nothing_keeps_nothing_and_clear_lets_every_version_go() {
    let dir = folder("off");
    let root = dir.join("project");
    let file = root.join("part.stl");
    let h = Arc::new(history(&dir, HISTORY_BYTES));
    std::fs::write(&file, stl(10.0)).unwrap();
    h.record(&root, &file, &Default::default()).unwrap();
    std::fs::write(&file, stl(12.5)).unwrap();
    assert!(h.find(&root, &file, "previous").is_some());
    assert!(h.bytes() > 0);
    h.clear();
    assert_eq!(h.bytes(), 0);
    assert!(h.find(&root, &file, "previous").is_none());
    h.record(&root, &file, &Default::default()).unwrap();
    h.set_budget(0);
    assert_eq!(h.bytes(), 0);
    h.remember(&root, &file, Default::default());
    assert!(h.versions(&root, &file).is_empty(), "nothing is kept while the limit is nothing");
    assert!(h.find(&root, &file, "previous").is_none());
}
