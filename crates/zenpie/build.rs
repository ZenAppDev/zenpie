//! Unified `zenpie` binary build script:
//! 1. Align Windows MSVC main-thread stack to 8 MiB (matching macOS/Linux) when built with the
//!    `gui` feature for deep CPUI view trees.
//! 2. Embed the ZenPie brand `.ico` (`assets/brand/icons/zenpie-graphite-light.ico`) into
//!    `zenpie.exe` as a Windows PE icon resource (`1 ICON`) so Explorer, Desktop/Start Menu
//!    `.lnk` shortcuts, taskbar, and Alt-Tab all render the native icon.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/brand/icons/zenpie-graphite-light.ico");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let has_gui = std::env::var_os("CARGO_FEATURE_GUI").is_some();
    if target_os == "windows" && target_env == "msvc" && has_gui {
        println!("cargo:rustc-link-arg=/STACK:8388608");
    }

    #[cfg(windows)]
    if target_os == "windows" {
        embed_windows_icon();
    }
}

#[cfg(windows)]
fn embed_windows_icon() {
    use std::path::PathBuf;

    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let icon_path = manifest_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("brand")
        .join("icons")
        .join("zenpie-graphite-light.ico");
    let canonical = icon_path.canonicalize().unwrap_or_else(|e| {
        panic!(
            "missing ZenPie Windows icon asset at {}: {e}",
            icon_path.display()
        )
    });
    let raw = canonical.to_string_lossy();
    let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    // rc.exe accepts forward slashes and avoids escaping ambiguities with backslashes.
    let rc_icon = clean.replace('\\', "/");
    let rc_content = format!("1 ICON \"{rc_icon}\"\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let rc_path = out_dir.join("zenpie.rc");
    let needs_write = std::fs::read_to_string(&rc_path).ok().as_deref() != Some(&rc_content);
    if needs_write {
        std::fs::write(&rc_path, rc_content)
            .unwrap_or_else(|e| panic!("failed to write {}: {e}", rc_path.display()));
    }

    embed_resource::compile_for(&rc_path, ["zenpie"], embed_resource::NONE)
        .manifest_required()
        .expect("failed to compile Windows PE icon resource for zenpie");
}
