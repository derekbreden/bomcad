use std::{
    env, fs,
    path::{Path, PathBuf},
};

const FILES: &[(&str, &str)] = &[
    (
        "boot.json",
        r#"{"version":"0.1.0-stub","files":{"css":"/app/remote.css","js":"/app/remote.js","worker":"/app/edges-worker.js"}}"#,
    ),
    ("remote.css", "/* bomcad remote placeholder stylesheet */\n"),
    (
        "remote.js",
        "export function mount(root) { root.textContent = 'This copy of Bomcad has no remote app built. In the repository, run npm --prefix web/remote ci and npm --prefix web/remote run build, then build Bomcad again.'; }\n",
    ),
    ("edges-worker.js", "/* bomcad edges-worker placeholder */\n"),
];

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let dist_dir = manifest_dir.join("../../web/remote/dist");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("remote_dist");

    if dist_dir.is_dir() {
        println!("cargo:rerun-if-changed={}", dist_dir.display());
    } else {
        println!("cargo:rerun-if-changed={}", manifest_dir.join("../../web/remote").display());
    }

    fs::create_dir_all(&out_dir).expect("create OUT_DIR/remote_dist");

    for &(name, fallback) in FILES {
        let src = dist_dir.join(name);
        let dst = out_dir.join(name);
        if src.is_file() {
            copy_file(&src, &dst);
        } else {
            fs::write(&dst, fallback).expect("write fallback remote dist stub");
        }
    }
}

fn copy_file(src: &Path, dst: &Path) {
    let bytes = fs::read(src).unwrap_or_else(|e| panic!("read {}: {e}", src.display()));
    fs::write(dst, bytes).unwrap_or_else(|e| panic!("write {}: {e}", dst.display()));
}
