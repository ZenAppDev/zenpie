use std::sync::Arc;
use std::time::Duration;

use zenpie_desktop::win_install::{self, WindowCommand};

pub(super) mod process_memory {
    fn collect_allocator() {
        crate::cli::process_memory::collect_allocator_force(!cfg!(windows));
    }

    fn trim_working_set() {}

    pub(crate) fn register_hooks() {
        zenpie_desktop::tray_memory::register_memory_hooks(
            zenpie_desktop::tray_memory::MemoryHooks {
                collect_allocator,
                trim_working_set,
            },
        );
    }
}

#[derive(Clone, Default)]
pub(super) struct SingleInstanceRelease {
    shutdown: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
}

impl SingleInstanceRelease {
    pub(super) fn release(&self) {
        if let Ok(mut guard) = self.shutdown.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(());
        }
    }
}

pub(super) struct DesktopSingleInstance {
    release: SingleInstanceRelease,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DesktopSingleInstance {
    pub(super) fn release_handle(&self) -> SingleInstanceRelease {
        self.release.clone()
    }
}

impl Drop for DesktopSingleInstance {
    fn drop(&mut self) {
        self.release.release();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub(super) fn is_ipc_ping(req: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(req)
        .ok()
        .and_then(|val| {
            val.get("cmd")
                .and_then(serde_json::Value::as_str)
                .map(|c| c == "ping")
        })
        .unwrap_or(false)
}

pub(super) fn parse_ipc_window_command(req: &[u8]) -> WindowCommand {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(req) else {
        return WindowCommand::Focus;
    };
    match val.get("cmd").and_then(serde_json::Value::as_str) {
        Some("hide") => WindowCommand::Hide,
        Some("show") => WindowCommand::Show,
        Some("toggle") => WindowCommand::ToggleVisible,
        _ => WindowCommand::Focus,
    }
}

pub(super) fn signal_existing_instance(runtime: &std::path::Path) -> bool {
    #[cfg(windows)]
    super::win_window::allow_set_foreground_any();
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, "zenpie-gui");
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    rt.block_on(async move {
        zenpie_x::ipc::call(&ep, br#"{"cmd":"focus"}"#)
            .await
            .is_ok()
    })
}

pub(super) fn acquire_desktop_instance(
    runtime: &std::path::Path,
) -> std::io::Result<Option<DesktopSingleInstance>> {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, "zenpie-gui");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::io::Result<bool>>();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let ep_thread = ep.clone();
    let thread = std::thread::Builder::new()
        .name("zenpie-gui-ipc".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = ready_tx.send(Err(std::io::Error::other("创建单实例运行时失败")));
                return;
            };
            rt.block_on(async move {
                match zenpie_x::ipc::IpcServer::bind(&ep_thread).await {
                    Ok(server) => {
                        let _ = ready_tx.send(Ok(true));
                        let _ = server
                            .serve(
                                |req| async move {
                                    if is_ipc_ping(&req) {
                                        return br#"{"ok":"pong"}"#.to_vec();
                                    }
                                    let cmd = parse_ipc_window_command(&req);
                                    let _ = win_install::dispatch_window_command(cmd);
                                    match cmd {
                                        WindowCommand::Hide => br#"{"ok":"hidden"}"#.to_vec(),
                                        WindowCommand::Show => br#"{"ok":"shown"}"#.to_vec(),
                                        WindowCommand::ToggleVisible => {
                                            br#"{"ok":"toggled"}"#.to_vec()
                                        }
                                        WindowCommand::Focus => br#"{"ok":"focused"}"#.to_vec(),
                                    }
                                },
                                async {
                                    let _ = stop_rx.await;
                                },
                            )
                            .await;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                        #[cfg(windows)]
                        super::win_window::allow_set_foreground_any();
                        let _ = zenpie_x::ipc::call(&ep_thread, br#"{"cmd":"focus"}"#).await;
                        let _ = ready_tx.send(Ok(false));
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            });
        })?;
    match ready_rx.recv() {
        Ok(Ok(true)) => Ok(Some(DesktopSingleInstance {
            release: SingleInstanceRelease {
                shutdown: Arc::new(std::sync::Mutex::new(Some(stop_tx))),
            },
            thread: Some(thread),
        })),
        Ok(Ok(false)) => {
            let _ = thread.join();
            Ok(None)
        }
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err(std::io::Error::other("单实例监听线程提前退出"))
        }
    }
}

pub(super) fn probe_daemon_preexisting(runtime: &std::path::Path) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_runtime(runtime);
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return true;
    };
    rt.block_on(async move {
        matches!(
            tokio::time::timeout(
                Duration::from_secs(3),
                zenpie_x::ipc::call(&ep, br#"{"cmd":"status"}"#),
            )
            .await,
            Ok(Ok(_))
        )
    })
}

pub(super) fn stop_owned_daemon_blocking(runtime: &std::path::Path) {
    let _ = zenpie_desktop::daemonctl::stop_local_daemon_blocking(
        runtime,
        zenpie_desktop::daemonctl::DaemonCtl::current_binary().as_deref(),
        Duration::from_secs(6),
    );
}
