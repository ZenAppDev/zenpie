mod launcher;
mod main_window;
mod process_link;
mod single_instance;
#[cfg(test)]
mod tests;
mod win_window;

#[cfg(target_os = "macos")]
mod macos_activation;
#[cfg(target_os = "macos")]
mod macos_backdrop;
#[cfg(target_os = "macos")]
mod macos_login_item;
#[cfg(target_os = "macos")]
mod macos_objc;
#[cfg(target_os = "macos")]
mod macos_tray_anchor;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native_tray;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tray_app;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tray_coordinator;
#[cfg(windows)]
mod win_ffi;
#[cfg(windows)]
mod win_shell;
#[cfg(windows)]
mod win_tray_anchor;

use std::path::Path;

pub(crate) use main_window::{GuiArgs, run_gui};
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) use tray_app::run_tray;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(crate) fn run_tray(home: Option<std::path::PathBuf>) -> std::process::ExitCode {
    eprintln!("zenpie: 当前平台不支持独立系统托盘进程，已改为启动主界面进程。");
    main_window::run_gui(home, GuiArgs::default())
}

pub(crate) fn register_memory_hooks() {
    single_instance::process_memory::register_hooks();
}

#[expect(
    unsafe_code,
    reason = "在任何后台线程启动前将显式 --home 同步写入 ZENPIE_HOME，确保会话、托盘与本地服务子进程使用同一数据目录"
)]
pub(crate) fn apply_explicit_home_env(home: &Path) {
    unsafe { std::env::set_var("ZENPIE_HOME", home) };
}

#[cfg(target_os = "macos")]
pub(crate) fn launched_as_login_item() -> bool {
    macos_login_item::launched_as_login_item()
}
