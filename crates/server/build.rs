use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn mime_for_path(rel: &str) -> &'static str {
    let lower = rel.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") || lower.ends_with(".cjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".json") || lower.ends_with(".webmanifest") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".wasm") {
        "application/wasm"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".woff") {
        "font/woff"
    } else if lower.ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

fn is_excluded_asset(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.starts_with("step/occt-import-js")
        || lower.contains("/occt-import-js")
        || lower.starts_with("occt-import-js")
        || lower.ends_with("/.ds_store")
        || lower == ".ds_store"
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    sorted.sort();
    for path in sorted {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_files(root, &path, out);
        } else if meta.is_file()
            && let Ok(rel_path) = path.strip_prefix(root)
        {
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if !is_excluded_asset(&rel) {
                println!("cargo:rerun-if-changed={}", path.display());
                out.push((rel, path));
            }
        }
    }
}

/// A release carries the web app built beside it. A development build carries none and serves
/// `web/app/dist` from disk, so it always shows the latest build there.
fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let out_file = out_dir.join("embedded_web_dist.rs");

    let release = env::var("PROFILE").is_ok_and(|profile| profile == "release");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let dist_dir = manifest_dir.join("../../web/app/dist");

    let mut f = fs::File::create(&out_file).expect("create embedded_web_dist.rs");
    if !release || !dist_dir.join("index.html").is_file() {
        println!("cargo:rerun-if-changed=../../web/app/package.json");
        writeln!(f, "pub fn has_embedded() -> bool {{ false }}").unwrap();
        writeln!(
            f,
            "pub fn lookup(_path: &str) -> Option<(&'static [u8], &'static str)> {{ None }}"
        )
        .unwrap();
        return;
    }

    println!("cargo:rerun-if-changed=../../web/app/dist");
    let canon_dist = fs::canonicalize(&dist_dir).unwrap_or(dist_dir);
    let mut files = Vec::new();
    collect_files(&canon_dist, &canon_dist, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    writeln!(f, "pub fn has_embedded() -> bool {{ true }}").unwrap();
    writeln!(
        f,
        "pub fn lookup(path: &str) -> Option<(&'static [u8], &'static str)> {{"
    )
    .unwrap();
    writeln!(f, "    let norm = path.trim_start_matches('/');").unwrap();
    writeln!(
        f,
        "    let key = if norm.is_empty() {{ \"index.html\" }} else {{ norm }};"
    )
    .unwrap();
    writeln!(f, "    match key {{").unwrap();
    for (rel, abs_path) in &files {
        let mime = mime_for_path(rel);
        let abs_str = abs_path.to_string_lossy();
        writeln!(
            f,
            "        {rel:?} => Some((include_bytes!({abs_str:?}), {mime:?})),"
        )
        .unwrap();
    }
    writeln!(f, "        _ => None,").unwrap();
    writeln!(f, "    }}").unwrap();
    writeln!(f, "}}").unwrap();
}
