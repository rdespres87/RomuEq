fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    println!("cargo:rerun-if-changed=src/macos_mic_tcc.m");

    cc::Build::new()
        .flag("-fobjc-arc")
        .file("src/macos_mic_tcc.m")
        .compile("equaform_macos_mic_tcc");

    println!("cargo:rustc-link-lib=framework=AVFoundation");
}
