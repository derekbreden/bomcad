//! The STEP converter seam: a host's converter is used, one conversion runs at a time, and the
//! cache keeps each conversion by file digest and converter version.
use anyhow::{Result, bail};
use bomcad_io::{LoadOptions, StepConverter, load, set_step_converter};
use bomcad_scene::Format;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

/// The converter is one per process; these tests take turns with it.
static TURN: Mutex<()> = Mutex::new(());

fn bracket_scene() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/bracket/bracket.mesh")
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bomcad-io-step-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes the bracket's scene for any file, or refuses files whose name says so; counts its
/// runs and the most that ran at once.
#[derive(Default)]
struct Fake {
    version: Mutex<String>,
    runs: AtomicUsize,
    running: AtomicUsize,
    most: AtomicUsize,
}

impl StepConverter for Fake {
    fn version(&self) -> Result<String> {
        Ok(self.version.lock().unwrap().clone())
    }

    fn convert(&self, step: &Path, out: &Path) -> Result<()> {
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.running.fetch_sub(1, Ordering::SeqCst);
        if step.file_name().is_some_and(|n| n.to_string_lossy().starts_with("broken")) {
            bail!("OpenCascade could not read it as STEP");
        }
        std::fs::copy(bracket_scene(), out)?;
        Ok(())
    }
}

fn install(cache: Option<&Path>) -> Arc<Fake> {
    let fake = Arc::new(Fake { version: Mutex::new("fake 1".into()), ..Fake::default() });
    set_step_converter(fake.clone(), cache);
    fake
}

#[test]
fn a_file_converts_once_and_again_when_it_or_the_converter_changes() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let dir = folder("cache");
    let cache = dir.join("cache");
    let fake = install(Some(&cache));
    let part = dir.join("part.step");
    std::fs::write(&part, b"ISO-10303-21; one").unwrap();

    let scene = load(&part, &LoadOptions::default()).unwrap();
    assert_eq!(scene.format, Format::Step);
    assert_eq!(scene.solids.len(), 10);
    assert_eq!(scene.solids[0].name, "base_plate");
    assert_eq!(fake.runs.load(Ordering::SeqCst), 1);

    load(&part, &LoadOptions::default()).unwrap();
    assert_eq!(fake.runs.load(Ordering::SeqCst), 1, "the second read comes from the cache");
    let kept: Vec<_> = std::fs::read_dir(cache.join("step")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(kept.len(), 1, "one scene kept, no scratch files: {kept:?}");

    std::fs::write(&part, b"ISO-10303-21; two").unwrap();
    let changed = load(&part, &LoadOptions::default()).unwrap();
    assert_eq!(fake.runs.load(Ordering::SeqCst), 2, "a changed file converts again");
    assert_ne!(changed.digest, scene.digest);

    *fake.version.lock().unwrap() = "fake 2".into();
    load(&part, &LoadOptions::default()).unwrap();
    assert_eq!(fake.runs.load(Ordering::SeqCst), 3, "a new converter version converts again");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn conversions_run_one_at_a_time() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let dir = folder("queue");
    let fake = install(Some(&dir.join("cache")));
    let parts: Vec<PathBuf> = (0..6)
        .map(|i| {
            let path = dir.join(format!("part-{i}.step"));
            std::fs::write(&path, format!("ISO-10303-21; {i}")).unwrap();
            path
        })
        .collect();
    std::thread::scope(|s| {
        for path in parts.iter().chain(&parts) {
            s.spawn(move || load(path, &LoadOptions::default()).unwrap());
        }
    });
    assert_eq!(fake.most.load(Ordering::SeqCst), 1, "never two conversions at once");
    assert_eq!(fake.runs.load(Ordering::SeqCst), 6, "each file converted once though asked for twice");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_refusal_says_why_and_keeps_nothing() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let dir = folder("refusal");
    let cache = dir.join("cache");
    let fake = install(Some(&cache));
    let broken = dir.join("broken.step");
    std::fs::write(&broken, b"not STEP").unwrap();
    let message = format!("{:#}", load(&broken, &LoadOptions::default()).unwrap_err());
    assert!(message.contains("broken.step") && message.contains("could not read it as STEP"), "{message}");
    assert!(load(&broken, &LoadOptions::default()).is_err());
    assert_eq!(fake.runs.load(Ordering::SeqCst), 2, "a refusal is not cached");
    let left = std::fs::read_dir(cache.join("step")).map(|d| d.count()).unwrap_or(0);
    assert_eq!(left, 0, "nothing is left in the cache");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn without_a_cache_every_read_converts() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let dir = folder("uncached");
    let fake = install(None);
    let part = dir.join("part.step");
    std::fs::write(&part, b"ISO-10303-21;").unwrap();
    load(&part, &LoadOptions::default()).unwrap();
    load(&part, &LoadOptions::default()).unwrap();
    assert_eq!(fake.runs.load(Ordering::SeqCst), 2);
    std::fs::remove_dir_all(dir).unwrap();
}
