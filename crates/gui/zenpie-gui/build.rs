fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let profile = std::env::var("PROFILE").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        println!("cargo:rustc-link-arg-bin=zenpie-gui=/STACK:8388608");
        println!("cargo:rustc-link-arg-bin=zenpie-gui=/DEBUG:NONE");
        if profile != "debug" {
            println!("cargo:rustc-link-arg-bin=zenpie-gui=/OPT:REF");
            println!("cargo:rustc-link-arg-bin=zenpie-gui=/OPT:ICF");
        }
    }

    // On Windows, `tauri_build::build()` embeds both `icons/icon.ico` and the
    // Common-Controls v6 manifest into `zenpie-gui.exe`; do not invoke
    // `embed_windows_icon` here or Windows linking fails with duplicate `.res`.
    tauri_build::build();
}
