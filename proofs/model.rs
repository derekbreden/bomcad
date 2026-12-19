//! Run an executable specification only when its comparison is selected.
use std::process::Command;

pub fn run(name: &str) -> String {
    let run = Command::new("lean")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args([
            "-DwarningAsError=true",
            "--run",
            &format!("proofs/{name}.lean"),
        ])
        .output()
        .expect("Lean is required for model comparisons");
    let output = String::from_utf8(run.stdout).unwrap();
    assert!(
        run.status.success() && !output.trim().is_empty(),
        "{name}: {output}{}",
        String::from_utf8_lossy(&run.stderr)
    );
    output
}
