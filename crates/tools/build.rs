//! Carries the 3D viewer page `web/mcp-app` builds, or a page that says how to build it.
use std::{env, fs, path::PathBuf};

const NOT_BUILT: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Bomcad 3D</title></head>\
<body><main data-surface=\"panel\"><p>This copy of Bomcad has no 3D viewer built. In the repository, run \
<code>npm --prefix web/mcp-app ci</code> and <code>npm --prefix web/mcp-app run build</code>, then build \
Bomcad again.</p></main></body></html>\n";

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let app = manifest_dir.join("../../web/mcp-app");
    let built = app.join("dist/viewer.html");
    let carried = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("viewer.html");
    if built.is_file() {
        println!("cargo:rerun-if-changed={}", built.display());
        fs::copy(&built, &carried).expect("copy the built 3D viewer");
    } else {
        println!("cargo:rerun-if-changed={}", app.display());
        fs::write(&carried, NOT_BUILT).expect("write the page for an unbuilt 3D viewer");
    }
}
