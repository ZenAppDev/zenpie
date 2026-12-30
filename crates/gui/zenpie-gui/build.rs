fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon.png");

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

    tauri_build::build();
}
