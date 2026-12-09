//! Desktop 构建脚本（零额外 build-dependencies）：
//! Windows MSVC 默认主线程栈仅 1 MiB（macOS / Linux 默认为 8 MiB），
//! 为深层 GPUI 视图树对齐 8 MiB 主线程栈上限，防止调试构建栈溢出。

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        println!("cargo:rustc-link-arg=/STACK:8388608");
    }
}
