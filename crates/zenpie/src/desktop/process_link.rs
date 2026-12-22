use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use super::single_instance::{IPC_PING, call_tray_blocking};

fn spawn_detached(exe: &Path, args: &[OsString], strip_gui_env: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let no_window = zenpie_x::process::CREATE_NO_WINDOW;
        let spawn_with = |flags: u32| -> std::io::Result<std::process::Child> {
            let mut cmd = Command::new(exe);
            cmd.args(args)
                .creation_flags(flags)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if strip_gui_env {
                cmd.env_remove("ZENPIE_GUI");
            }
            cmd.spawn()
        };
        match spawn_with(no_window | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB) {
            Ok(_) => Ok(()),
            Err(e) if e.raw_os_error() == Some(5) => {
                spawn_with(no_window | CREATE_NEW_PROCESS_GROUP).map(|_| ())
            }
            Err(e) => Err(e),
        }
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if strip_gui_env {
            cmd.env_remove("ZENPIE_GUI");
        }
        let mut child = cmd.spawn()?;
        let _ = std::thread::Builder::new()
            .name("zenpie-child-reap".into())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }
}

pub(super) fn ensure_tray_running(runtime: &Path, home: Option<&Path>) {
    if !cfg!(any(target_os = "windows", target_os = "macos")) {
        return;
    }
    if call_tray_blocking(runtime, IPC_PING.as_bytes(), Duration::from_millis(300)) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut args = vec![OsString::from("--tray")];
    if let Some(h) = home {
        args.push(OsString::from("--home"));
        args.push(h.as_os_str().to_os_string());
    }
    if let Err(err) = spawn_detached(&exe, &args, true) {
        tracing::warn!(error = %err, "后台启动独立托盘进程失败");
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn open_main_window_async(
    home: Option<std::path::PathBuf>,
    runtime: std::path::PathBuf,
    page: Option<zenpie_desktop::shell::PageId>,
    agent: Option<String>,
    trace: Option<String>,
) {
    let _ = std::thread::Builder::new()
        .name("zenpie-open-gui".into())
        .spawn(move || {
            let page_key = page.as_ref().map(|p| p.as_key());
            let req = super::single_instance::GuiIpcRequest::open(
                page_key.clone(),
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
            let mut args = vec![OsString::from("--gui")];
            if let Some(h) = home.as_deref() {
                args.push(OsString::from("--home"));
                args.push(h.as_os_str().to_os_string());
            }
            if let Some(key) = page_key {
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
            if let Err(err) = spawn_detached(&exe, &args, true) {
                tracing::warn!(error = %err, "拉起独立主界面进程失败");
            }
        });
}

pub(super) fn signal_tray_quit(runtime: &Path) {
    let _ = call_tray_blocking(runtime, br#"{"cmd":"quit"}"#, Duration::from_millis(600));
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn quit_gui_async(runtime: std::path::PathBuf) {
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
