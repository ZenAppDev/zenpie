use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use cpui::Waker;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_desktop::shell::PageId;

fn wake_slot(slot: &RwLock<Option<Waker>>) {
    if let Ok(guard) = slot.read()
        && let Some(waker) = guard.as_ref()
    {
        waker.wake();
    }
}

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
pub(super) struct PeerIpcStatus {
    pub version: String,
    pub pid: u32,
    #[serde(default)]
    pub ui_busy: bool,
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

    #[cfg(any(target_os = "windows", target_os = "macos", test))]
    pub(super) fn quiesce_for_update() -> Self {
        Self {
            cmd: "quiesce_for_update".into(),
            page: None,
            agent: None,
            trace: None,
        }
    }

    pub(super) fn to_json(&self) -> Vec<u8> {
        zenpie_x::json::to_vec(self).unwrap_or_else(|_| br#"{"cmd":"focus"}"#.to_vec())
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
    QuiesceForUpdate,
    OtaChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(super) enum TrayCommand {
    Quit,
    QuiesceForUpdate,
    OtaChanged,
}

pub(super) fn is_ipc_ping(req: &[u8]) -> bool {
    zenpie_x::json::from_slice::<GuiIpcRequest>(req)
        .map(|r| r.cmd == "ping")
        .unwrap_or(false)
}

pub(super) fn parse_gui_ipc_request(req: &[u8]) -> GuiIpcRequest {
    zenpie_x::json::from_slice::<GuiIpcRequest>(req).unwrap_or_else(|_| GuiIpcRequest::focus())
}

fn status_reply(ui_busy: bool) -> Vec<u8> {
    zenpie_x::json::to_vec(&serde_json::json!({
        "ok": {
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "ui_busy": ui_busy,
        }
    }))
    .unwrap_or_else(|_| IPC_PONG.to_vec())
}

pub(super) fn handle_gui_ipc(req: &[u8], tx: &UnboundedSender<GuiCommand>) -> Vec<u8> {
    if is_ipc_ping(req) {
        return IPC_PONG.to_vec();
    }
    let parsed = parse_gui_ipc_request(req);
    match parsed.cmd.as_str() {
        "status" => status_reply(zenpie_desktop::updater::is_gui_ui_busy()),
        "quiesce_for_update" => {
            let _ = tx.send(GuiCommand::QuiesceForUpdate);
            br#"{"ok":"quiescing"}"#.to_vec()
        }
        "ota_changed" => {
            zenpie_desktop::updater::notify_local_ota_changed();
            let _ = tx.send(GuiCommand::OtaChanged);
            br#"{"ok":"notified"}"#.to_vec()
        }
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
    let cmd = zenpie_x::json::from_slice::<serde_json::Value>(req)
        .ok()
        .and_then(|v| v.get("cmd").and_then(|c| c.as_str()).map(str::to_owned));
    match cmd.as_deref() {
        Some("status") => status_reply(false),
        Some("quiesce_for_update") => {
            let _ = tx.send(TrayCommand::QuiesceForUpdate);
            br#"{"ok":"quiescing"}"#.to_vec()
        }
        Some("ota_changed") => {
            let _ = tx.send(TrayCommand::OtaChanged);
            br#"{"ok":"notified"}"#.to_vec()
        }
        Some("quit") => {
            let _ = tx.send(TrayCommand::Quit);
            br#"{"ok":"quitting"}"#.to_vec()
        }
        _ => br#"{"ok":"ignored"}"#.to_vec(),
    }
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
    waker_slot: &Arc<RwLock<Option<Waker>>>,
) -> std::io::Result<Option<InstanceGuard>> {
    let tx = cmd_tx.clone();
    let waker = Arc::clone(waker_slot);
    let initial_bytes = initial.to_json();
    acquire_instance(runtime, GUI_INSTANCE_NAME, initial_bytes, move |req| {
        let reply = handle_gui_ipc(req, &tx);
        if reply != IPC_PONG
            && reply != br#"{"ok":"ignored"}"#
            && !reply.starts_with(br#"{"ok":{"version""#)
        {
            wake_slot(&waker);
        }
        reply
    })
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
pub(super) fn acquire_tray_instance(
    runtime: &Path,
    cmd_tx: &UnboundedSender<TrayCommand>,
    waker_slot: &Arc<RwLock<Option<Waker>>>,
) -> std::io::Result<Option<InstanceGuard>> {
    let tx = cmd_tx.clone();
    let waker = Arc::clone(waker_slot);
    acquire_instance(
        runtime,
        TRAY_INSTANCE_NAME,
        br#"{"cmd":"ping"}"#.to_vec(),
        move |req| {
            let reply = handle_tray_ipc(req, &tx);
            if reply == br#"{"ok":"quitting"}"#
                || reply == br#"{"ok":"quiescing"}"#
                || reply == br#"{"ok":"notified"}"#
            {
                wake_slot(&waker);
            }
            reply
        },
    )
}

pub(super) fn signal_existing_gui(runtime: &Path) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, GUI_INSTANCE_NAME);
    zenpie_x::ipc::call_blocking_ok(
        &ep,
        &GuiIpcRequest::focus().to_json(),
        zenpie_x::ipc::DEFAULT_PIPE_OPEN_TIMEOUT,
    )
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn call_gui_blocking(
    runtime: &Path,
    request: &GuiIpcRequest,
    timeout: Duration,
) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, GUI_INSTANCE_NAME);
    zenpie_x::ipc::call_blocking_ok(&ep, &request.to_json(), timeout)
}

pub(super) fn call_tray_blocking(runtime: &Path, request: &[u8], timeout: Duration) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, TRAY_INSTANCE_NAME);
    zenpie_x::ipc::call_blocking_ok(&ep, request, timeout)
}

pub(super) fn query_tray_status_blocking(
    runtime: &Path,
    timeout: Duration,
) -> Option<PeerIpcStatus> {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, TRAY_INSTANCE_NAME);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let raw = rt
        .block_on(zenpie_x::ipc::call_with_timeout(
            &ep,
            br#"{"cmd":"status"}"#,
            timeout,
        ))
        .ok()?;
    let mut val: serde_json::Value = zenpie_x::json::from_slice(&raw).ok()?;
    let ok = zenpie_x::ipc::take_envelope_response(&mut val)?.ok()?;
    zenpie_x::json::from_value::<PeerIpcStatus>(ok).ok()
}

pub(super) fn signal_tray_quiesce(runtime: &Path) -> bool {
    call_tray_blocking(
        runtime,
        br#"{"cmd":"quiesce_for_update"}"#,
        Duration::from_millis(600),
    )
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn quiesce_gui_async(runtime: std::path::PathBuf) {
    let _ = std::thread::Builder::new()
        .name("zenpie-quiesce-gui".into())
        .spawn(move || {
            let _ = call_gui_blocking(
                &runtime,
                &GuiIpcRequest::quiesce_for_update(),
                Duration::from_secs(2),
            );
        });
}

pub(super) fn align_running_tray_version(runtime: &Path) {
    if !cfg!(any(target_os = "windows", target_os = "macos")) {
        return;
    }
    let expected = zenpie_desktop::daemonctl::normalize_version(env!("CARGO_PKG_VERSION"));
    let Some(st) = query_tray_status_blocking(runtime, Duration::from_millis(400)) else {
        return;
    };
    if zenpie_desktop::daemonctl::normalize_version(&st.version) == expected {
        return;
    }
    tracing::info!(
        running = %st.version,
        expected = env!("CARGO_PKG_VERSION"),
        "tray version mismatch detected on GUI startup; restarting tray"
    );
    let _ = signal_tray_quiesce(runtime);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(4) {
        if !call_tray_blocking(runtime, IPC_PING.as_bytes(), Duration::from_millis(200)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if st.pid != 0 && st.pid != std::process::id() && zenpie_x::ota::replace::is_pid_alive(st.pid) {
        let _ = zenpie_x::process::force_terminate_pid(st.pid);
        std::thread::sleep(Duration::from_millis(150));
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn probe_daemon_preexisting(runtime: &std::path::Path) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_runtime(runtime);
    zenpie_x::ipc::call_blocking_ok(&ep, br#"{"cmd":"status"}"#, Duration::from_secs(3))
}
