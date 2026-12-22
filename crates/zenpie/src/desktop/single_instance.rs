use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_desktop::shell::PageId;

pub(super) const GUI_INSTANCE_NAME: &str = "zenpie-gui";
pub(super) const TRAY_INSTANCE_NAME: &str = "zenpie-tray";
pub(super) const IPC_PING: &str = r#"{"cmd":"ping"}"#;
pub(super) const IPC_PONG: &[u8] = br#"{"ok":"pong"}"#;

pub(super) mod process_memory {
    fn collect_allocator() {
        crate::cli::process_memory::collect_allocator_force(!cfg!(windows));
    }

    pub(in crate::desktop) fn register_hooks() {
        zenpie_desktop::tray_memory::register_memory_hooks(
            zenpie_desktop::tray_memory::MemoryHooks {
                collect_allocator,
                trim_working_set: || {},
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

pub(super) struct InstanceGuard {
    release: SingleInstanceRelease,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InstanceGuard {
    pub(super) fn release_handle(&self) -> SingleInstanceRelease {
        self.release.clone()
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        self.release.release();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct GuiIpcRequest {
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
}

impl GuiIpcRequest {
    pub(super) fn focus() -> Self {
        Self {
            cmd: "focus".into(),
            page: None,
            agent: None,
            trace: None,
        }
    }

    pub(super) fn open(page: Option<String>, agent: Option<String>, trace: Option<String>) -> Self {
        Self {
            cmd: "open".into(),
            page,
            agent,
            trace,
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos", test))]
    pub(super) fn quit() -> Self {
        Self {
            cmd: "quit".into(),
            page: None,
            agent: None,
            trace: None,
        }
    }

    pub(super) fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_else(|_| br#"{"cmd":"focus"}"#.to_vec())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GuiCommand {
    Focus,
    Open {
        page: Option<PageId>,
        agent: Option<String>,
        trace: Option<String>,
    },
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(super) enum TrayCommand {
    Quit,
}

pub(super) fn is_ipc_ping(req: &[u8]) -> bool {
    serde_json::from_slice::<GuiIpcRequest>(req)
        .map(|r| r.cmd == "ping")
        .unwrap_or(false)
}

pub(super) fn parse_gui_ipc_request(req: &[u8]) -> GuiIpcRequest {
    serde_json::from_slice::<GuiIpcRequest>(req).unwrap_or_else(|_| GuiIpcRequest::focus())
}

pub(super) fn handle_gui_ipc(req: &[u8], tx: &UnboundedSender<GuiCommand>) -> Vec<u8> {
    if is_ipc_ping(req) {
        return IPC_PONG.to_vec();
    }
    let parsed = parse_gui_ipc_request(req);
    match parsed.cmd.as_str() {
        "quit" => {
            let _ = tx.send(GuiCommand::Quit);
            br#"{"ok":"quitting"}"#.to_vec()
        }
        "open" => {
            let page = parsed.page.as_deref().and_then(PageId::parse);
            let _ = tx.send(GuiCommand::Open {
                page,
                agent: parsed.agent,
                trace: parsed.trace,
            });
            br#"{"ok":"opened"}"#.to_vec()
        }
        "focus" | "show" => {
            if parsed.page.is_some() || parsed.agent.is_some() || parsed.trace.is_some() {
                let page = parsed.page.as_deref().and_then(PageId::parse);
                let _ = tx.send(GuiCommand::Open {
                    page,
                    agent: parsed.agent,
                    trace: parsed.trace,
                });
                br#"{"ok":"opened"}"#.to_vec()
            } else {
                let _ = tx.send(GuiCommand::Focus);
                br#"{"ok":"focused"}"#.to_vec()
            }
        }
        _ => br#"{"ok":"ignored"}"#.to_vec(),
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(super) fn handle_tray_ipc(req: &[u8], tx: &UnboundedSender<TrayCommand>) -> Vec<u8> {
    if is_ipc_ping(req) {
        return IPC_PONG.to_vec();
    }
    if serde_json::from_slice::<serde_json::Value>(req)
        .ok()
        .and_then(|v| v.get("cmd").and_then(|c| c.as_str()).map(str::to_owned))
        .as_deref()
        == Some("quit")
    {
        let _ = tx.send(TrayCommand::Quit);
        return br#"{"ok":"quitting"}"#.to_vec();
    }
    br#"{"ok":"ignored"}"#.to_vec()
}

fn acquire_instance<H>(
    runtime: &Path,
    name: &str,
    on_existing: Vec<u8>,
    handler: H,
) -> std::io::Result<Option<InstanceGuard>>
where
    H: Fn(&[u8]) -> Vec<u8> + Send + Sync + 'static,
{
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, name);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::io::Result<bool>>();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let handler = Arc::new(handler);
    let thread_name = format!("{name}-ipc");
    let thread = std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = ready_tx.send(Err(std::io::Error::other("创建单实例运行时失败")));
                return;
            };
            rt.block_on(async move {
                match zenpie_x::ipc::IpcServer::bind(&ep).await {
                    Ok(server) => {
                        let _ = ready_tx.send(Ok(true));
                        let _ = server
                            .serve(
                                move |req: Vec<u8>| {
                                    let h = Arc::clone(&handler);
                                    async move { h(&req) }
                                },
                                async {
                                    let _ = stop_rx.await;
                                },
                            )
                            .await;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                        let _ = zenpie_x::ipc::call(&ep, &on_existing).await;
                        let _ = ready_tx.send(Ok(false));
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            });
        })?;
    match ready_rx.recv() {
        Ok(Ok(true)) => Ok(Some(InstanceGuard {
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

pub(super) fn acquire_gui_instance(
    runtime: &Path,
    cmd_tx: &UnboundedSender<GuiCommand>,
    initial: &GuiIpcRequest,
) -> std::io::Result<Option<InstanceGuard>> {
    let tx = cmd_tx.clone();
    let initial_bytes = initial.to_json();
    acquire_instance(runtime, GUI_INSTANCE_NAME, initial_bytes, move |req| {
        handle_gui_ipc(req, &tx)
    })
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(super) fn acquire_tray_instance(
    runtime: &Path,
    cmd_tx: &UnboundedSender<TrayCommand>,
) -> std::io::Result<Option<InstanceGuard>> {
    let tx = cmd_tx.clone();
    acquire_instance(
        runtime,
        TRAY_INSTANCE_NAME,
        br#"{"cmd":"ping"}"#.to_vec(),
        move |req| handle_tray_ipc(req, &tx),
    )
}

pub(super) fn signal_existing_gui(runtime: &Path) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, GUI_INSTANCE_NAME);
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    rt.block_on(async move {
        zenpie_x::ipc::call(&ep, &GuiIpcRequest::focus().to_json())
            .await
            .is_ok()
    })
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn call_gui_blocking(
    runtime: &Path,
    request: &GuiIpcRequest,
    timeout: Duration,
) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, GUI_INSTANCE_NAME);
    let body = request.to_json();
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    rt.block_on(async move {
        zenpie_x::ipc::call_with_timeout(&ep, &body, timeout)
            .await
            .is_ok()
    })
}

pub(super) fn call_tray_blocking(runtime: &Path, request: &[u8], timeout: Duration) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, TRAY_INSTANCE_NAME);
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    rt.block_on(async move {
        zenpie_x::ipc::call_with_timeout(&ep, request, timeout)
            .await
            .is_ok()
    })
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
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
