fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let profile = std::env::var("PROFILE").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        println!("cargo:rustc-link-arg-bin=zenpie=/DEBUG:NONE");
        if profile != "debug" {
            println!("cargo:rustc-link-arg-bin=zenpie=/OPT:REF");
            println!("cargo:rustc-link-arg-bin=zenpie=/OPT:ICF");
        }
    }
}
