use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

#[cfg(any(target_os = "windows", target_os = "macos"))]
use cpui::Waker;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use desktop_model::tray::MainWindowState;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use tokio::sync::watch;

#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::single_instance::{GUI_INSTANCE_NAME, IPC_PONG};
use super::single_instance::{IPC_PING, call_tray_blocking};

fn spawn_detached(exe: &Path, args: &[OsString], strip_gui_env: bool) -> std::io::Result<()> {
    zenpie_x::process::spawn_detached_and_reap(exe, |cmd| {
        cmd.args(args);
        if strip_gui_env {
            cmd.env_remove("ZENPIE_GUI");
        }
    })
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
    let tray_exe = zenpie_x::ota::resolve_tray_helper_exe(&exe);
    let mut args = vec![OsString::from("--tray")];
    if let Some(h) = home {
        args.push(OsString::from("--home"));
        args.push(h.as_os_str().to_os_string());
    }
    if let Err(err) = spawn_detached(&tray_exe, &args, true) {
        tracing::warn!(error = %err, "后台启动独立托盘进程失败");
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn open_main_window_async(
    home: Option<std::path::PathBuf>,
    runtime: std::path::PathBuf,
    page: Option<desktop_model::shell::PageId>,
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
            let main_exe = zenpie_x::ota::resolve_main_app_exe(&exe);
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
            if let Err(err) = spawn_detached(&main_exe, &args, true) {
                tracing::warn!(error = %err, "拉起独立主界面进程失败");
            }
        });
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn probe_main_window(endpoint: &zenpie_x::ipc::Endpoint) -> MainWindowState {
    use std::io::ErrorKind;

    match zenpie_x::ipc::call_blocking(endpoint, IPC_PING.as_bytes(), Duration::from_millis(250)) {
        Ok(reply) if reply == IPC_PONG => MainWindowState::Open,
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            MainWindowState::Closed
        }
        _ => MainWindowState::Checking,
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn watch_main_window(runtime: &Path, waker: Waker) -> watch::Receiver<MainWindowState> {
    let endpoint = zenpie_x::ipc::Endpoint::for_named(runtime, GUI_INSTANCE_NAME);
    let (tx, rx) = watch::channel(MainWindowState::Checking);
    // 只在托盘弹窗存在时轮询，且不占用 UI 线程。GUI 的 IPC 随主窗口关闭而释放。
    if let Err(err) = std::thread::Builder::new()
        .name("zenpie-watch-gui".into())
        .spawn(move || {
            let mut previous = MainWindowState::Checking;
            while !tx.is_closed() {
                let state = probe_main_window(&endpoint);
                if state != previous {
                    if tx.send(state).is_err() {
                        return;
                    }
                    previous = state;
                    waker.wake();
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })
    {
        tracing::warn!(error = %err, "无法监测主窗口状态");
    }
    rx
}

#[cfg(all(test, any(target_os = "windows", target_os = "macos")))]
mod tests {
    use super::*;
    use crate::desktop::single_instance::{GuiIpcRequest, acquire_gui_instance};

    #[test]
    fn main_window_watch_tracks_gui_ipc_open_and_close() {
        use std::sync::{Arc, RwLock, mpsc};

        // Keep the path short enough for a macOS Unix socket, even with a long TMPDIR.
        let runtime = if cfg!(target_os = "macos") {
            std::path::PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        }
        .join(format!("zp-{}", zenpie_x::unique_stamp()));
        let (wake_tx, wake_rx) = mpsc::channel();
        let watch = watch_main_window(
            &runtime,
            Waker::new(move || {
                let _ = wake_tx.send(());
            }),
        );
        let expect_state = |state| {
            wake_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("main window watch update");
            assert_eq!(*watch.borrow(), state);
        };

        expect_state(MainWindowState::Closed);
        let (gui_tx, mut gui_rx) = tokio::sync::mpsc::unbounded_channel();
        let gui = acquire_gui_instance(
            &runtime,
            &gui_tx,
            &GuiIpcRequest::focus(),
            &Arc::new(RwLock::new(None)),
        )
        .expect("acquire gui instance")
        .expect("gui instance acquired");
        expect_state(MainWindowState::Open);
        assert!(gui_rx.try_recv().is_err(), "probing must not focus the GUI");

        drop(gui);
        expect_state(MainWindowState::Closed);
        drop(watch);
        #[cfg(unix)]
        std::fs::remove_dir(&runtime).unwrap();
    }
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
