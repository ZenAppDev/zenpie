use std::ffi::OsString;
use std::path::Path;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::path::PathBuf;
use std::time::Duration;

use super::single_instance::{IPC_PING, call_tray_blocking};

fn spawn_detached(exe: &Path, args: &[OsString]) -> std::io::Result<()> {
    zenpie_x::process::spawn_detached_and_reap(exe, |cmd| {
        cmd.args(args);
    })
}

pub(crate) fn ensure_tray_running(runtime: &Path, home: Option<&Path>) {
    if !cfg!(any(target_os = "windows", target_os = "macos")) {
        return;
    }
    if super::is_verify_or_screenshot_mode() {
        return;
    }
    if call_tray_blocking(runtime, IPC_PING.as_bytes(), Duration::from_millis(300)) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let tray_exe = zenpie_x::ota::resolve_tray_helper_exe(&exe);
    let mut args = vec![OsString::from("--tray")];
    if let Some(h) = home {
        args.push(OsString::from("--home"));
        args.push(h.as_os_str().to_os_string());
    }
    if let Err(err) = spawn_detached(&tray_exe, &args) {
        tracing::warn!(error = %err, "后台启动独立托盘进程失败");
    }
}

/// Focus an existing `zenpie-gui` window via single-instance IPC, or spawn a fresh
/// `zenpie-gui` process using `resolve_main_app_exe(&current_exe)` (never `ZENPIE_DAEMON_BIN`).
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) fn open_main_window_async(
    home: Option<PathBuf>,
    runtime: PathBuf,
    page: Option<String>,
    agent: Option<String>,
    trace: Option<String>,
) {
    let _ = std::thread::Builder::new()
        .name("zenpie-open-gui".into())
        .spawn(move || {
            let req = super::single_instance::GuiIpcRequest::open(
                page.clone(),
                agent.clone(),
                trace.clone(),
            );
            if super::single_instance::call_gui_blocking(&runtime, &req, Duration::from_millis(800))
            {
                return;
            }
            let Ok(exe) = std::env::current_exe() else {
                return;
            };
            let main_exe = zenpie_x::ota::resolve_main_app_exe(&exe);
            let mut args = Vec::new();
            if let Some(h) = home.as_deref() {
                args.push(OsString::from("--home"));
                args.push(h.as_os_str().to_os_string());
            }
            if let Some(key) = page {
                args.push(OsString::from("--page"));
                args.push(OsString::from(key));
            }
            if let Some(id) = agent {
                args.push(OsString::from("--agent"));
                args.push(OsString::from(id));
            }
            if let Some(id) = trace {
                args.push(OsString::from("--trace"));
                args.push(OsString::from(id));
            }
            if let Err(err) = spawn_detached(&main_exe, &args) {
                tracing::warn!(error = %err, "拉起独立主界面进程失败");
            }
        });
}

pub(crate) fn signal_tray_quit(runtime: &Path) {
    let _ = call_tray_blocking(runtime, br#"{"cmd":"quit"}"#, Duration::from_millis(600));
}

#[cfg(windows)]
pub(crate) fn quit_gui_async(runtime: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("zenpie-quit-gui".into())
        .spawn(move || {
            let _ = super::single_instance::call_gui_blocking(
                &runtime,
                &super::single_instance::GuiIpcRequest::quit(),
                Duration::from_secs(2),
            );
        });
}
