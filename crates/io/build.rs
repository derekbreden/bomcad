fn main() {
    println!("cargo:rerun-if-changed=src/jsc_step.c");
    #[cfg(target_os = "macos")]
    {
        let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
        if target_os == "macos" {
            cc::Build::new()
                .file("src/jsc_step.c")
                .flag_if_supported("-Wall")
                .flag_if_supported("-Wextra")
                .compile("bomcad_jsc_step");
            println!("cargo:rustc-link-lib=framework=JavaScriptCore");
        }
    }
}
