fn main() {
    println!("cargo:rerun-if-changed=src/macos_ocr.m");
    #[cfg(target_os = "macos")]
    {
        let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
        if target_os == "macos" {
            cc::Build::new()
                .file("src/macos_ocr.m")
                .flag("-fobjc-arc")
                .flag_if_supported("-Wall")
                .flag_if_supported("-Wextra")
                .compile("bomcad_books_macos_ocr");
            println!("cargo:rustc-link-lib=framework=Foundation");
            println!("cargo:rustc-link-lib=framework=Vision");
            println!("cargo:rustc-link-lib=framework=CoreML");
            println!("cargo:rustc-link-lib=framework=CoreGraphics");
            println!("cargo:rustc-link-lib=framework=ImageIO");
            println!("cargo:rustc-link-lib=framework=PDFKit");
        }
    }
}
