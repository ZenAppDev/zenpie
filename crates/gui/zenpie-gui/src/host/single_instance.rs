use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_gui_model::i18n::{HostKey, host_t};

pub(crate) const GUI_INSTANCE_NAME: &str = "zenpie-gui";
pub(crate) const TRAY_INSTANCE_NAME: &str = "zenpie-tray";
pub(crate) const IPC_PING: &str = r#"{"cmd":"ping"}"#;
pub(crate) const IPC_PONG: &[u8] = br#"{"ok":"pong"}"#;

#[derive(Clone, Default)]
pub(crate) struct SingleInstanceRelease {
    shutdown: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
}

impl SingleInstanceRelease {
    pub(crate) fn release(&self) {
        if let Ok(mut guard) = self.shutdown.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(());
        }
    }
}

pub(crate) struct InstanceGuard {
    release: SingleInstanceRelease,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InstanceGuard {
    pub(crate) fn release_handle(&self) -> SingleInstanceRelease {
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
pub(crate) struct PeerIpcStatus {
    pub version: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GuiIpcRequest {
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
}

impl GuiIpcRequest {
    fn simple(cmd: &str) -> Self {
        Self {
            cmd: cmd.into(),
            page: None,
            agent: None,
            trace: None,
        }
    }

    pub(crate) fn focus() -> Self {
        Self::simple("focus")
    }

    pub(crate) fn open(page: Option<String>, agent: Option<String>, trace: Option<String>) -> Self {
        Self {
            cmd: "open".into(),
            page,
            agent,
            trace,
        }
    }

    #[cfg(windows)]
    pub(crate) fn quit() -> Self {
        Self::simple("quit")
    }

    pub(crate) fn to_json(&self) -> Vec<u8> {
        zenpie_x::json::to_vec(self).unwrap_or_else(|_| br#"{"cmd":"focus"}"#.to_vec())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GuiCommand {
    Focus,
    Open {
        page: Option<String>,
        agent: Option<String>,
        trace: Option<String>,
    },
    Quit,
    QuiesceForUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) enum TrayCommand {
    Quit,
    QuiesceForUpdate,
    ReloadPrefs,
}

fn is_ipc_ping(req: &[u8]) -> bool {
    zenpie_x::json::from_slice::<GuiIpcRequest>(req)
        .map(|r| r.cmd == "ping")
        .unwrap_or(false)
}

fn parse_gui_ipc_request(req: &[u8]) -> GuiIpcRequest {
    zenpie_x::json::from_slice::<GuiIpcRequest>(req).unwrap_or_else(|_| GuiIpcRequest::focus())
}

fn status_reply(ui_busy: bool) -> Vec<u8> {
    zenpie_x::json::to_vec(&zenpie_x::json::json!({
        "ok": {
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "ui_busy": ui_busy,
        }
    }))
    .unwrap_or_else(|_| IPC_PONG.to_vec())
}

fn handle_gui_ipc(req: &[u8], tx: &UnboundedSender<GuiCommand>) -> Vec<u8> {
    if is_ipc_ping(req) {
        return IPC_PONG.to_vec();
    }
    let parsed = parse_gui_ipc_request(req);
    let reply = match parsed.cmd.as_str() {
        "status" => return status_reply(zenpie_gui_model::updater::is_gui_ui_busy()),
        "quiesce_for_update" => (
            tx.send(GuiCommand::QuiesceForUpdate),
            br#"{"ok":"quiescing"}"#.as_slice(),
        ),
        "quit" => (
            tx.send(GuiCommand::Quit),
            br#"{"ok":"quitting"}"#.as_slice(),
        ),
        "open" => return send_open(tx, parsed),
        "focus" | "show"
            if parsed.page.is_some() || parsed.agent.is_some() || parsed.trace.is_some() =>
        {
            return send_open(tx, parsed);
        }
        "focus" | "show" => (
            tx.send(GuiCommand::Focus),
            br#"{"ok":"focused"}"#.as_slice(),
        ),
        _ => return br#"{"ok":"ignored"}"#.to_vec(),
    };
    let _ = reply.0;
    reply.1.to_vec()
}

fn send_open(tx: &UnboundedSender<GuiCommand>, parsed: GuiIpcRequest) -> Vec<u8> {
    let _ = tx.send(GuiCommand::Open {
        page: parsed.page,
        agent: parsed.agent,
        trace: parsed.trace,
    });
    br#"{"ok":"opened"}"#.to_vec()
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn handle_tray_ipc(req: &[u8], tx: &UnboundedSender<TrayCommand>) -> Vec<u8> {
    if is_ipc_ping(req) {
        return IPC_PONG.to_vec();
    }
    let cmd = zenpie_x::json::from_slice::<zenpie_x::json::Value>(req)
        .ok()
        .and_then(|v| v.get("cmd").and_then(|c| c.as_str()).map(str::to_owned));
    match cmd.as_deref() {
        Some("status") => status_reply(false),
        Some("quiesce_for_update") => {
            let _ = tx.send(TrayCommand::QuiesceForUpdate);
            br#"{"ok":"quiescing"}"#.to_vec()
        }
        Some("quit") => {
            let _ = tx.send(TrayCommand::Quit);
            br#"{"ok":"quitting"}"#.to_vec()
        }
        Some("reload_prefs") => {
            let _ = tx.send(TrayCommand::ReloadPrefs);
            br#"{"ok":"reloading"}"#.to_vec()
        }
        _ => br#"{"ok":"ignored"}"#.to_vec(),
    }
}

type InstanceIpcHandler = Arc<dyn Fn(&[u8]) -> Vec<u8> + Send + Sync>;

fn acquire_instance(
    runtime: &Path,
    name: &str,
    on_existing: Vec<u8>,
    handler: InstanceIpcHandler,
) -> std::io::Result<Option<InstanceGuard>> {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, name);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::io::Result<bool>>();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let thread_name = format!("{name}-ipc");
    let thread = std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = ready_tx.send(Err(std::io::Error::other(host_t(
                    HostKey::HostSingleInstanceRtFailed,
                ))));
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
            Err(std::io::Error::other(host_t(
                HostKey::HostSingleInstanceThreadExited,
            )))
        }
    }
}

pub(crate) fn acquire_gui_instance(
    runtime: &Path,
    cmd_tx: &UnboundedSender<GuiCommand>,
    initial: &GuiIpcRequest,
) -> std::io::Result<Option<InstanceGuard>> {
    let tx = cmd_tx.clone();
    let initial_bytes = initial.to_json();
    acquire_instance(
        runtime,
        GUI_INSTANCE_NAME,
        initial_bytes,
        Arc::new(move |req| handle_gui_ipc(req, &tx)),
    )
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) fn acquire_tray_instance(
    runtime: &Path,
    cmd_tx: &UnboundedSender<TrayCommand>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<Option<InstanceGuard>> {
    let tx = cmd_tx.clone();
    acquire_instance(
        runtime,
        TRAY_INSTANCE_NAME,
        br#"{"cmd":"ping"}"#.to_vec(),
        Arc::new(move |req| {
            let reply = handle_tray_ipc(req, &tx);
            if reply == br#"{"ok":"quitting"}"#
                || reply == br#"{"ok":"quiescing"}"#
                || reply == br#"{"ok":"reloading"}"#
            {
                on_wake();
            }
            reply
        }),
    )
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) fn call_gui_blocking(
    runtime: &Path,
    request: &GuiIpcRequest,
    timeout: Duration,
) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, GUI_INSTANCE_NAME);
    zenpie_x::ipc::call_blocking_ok(&ep, &request.to_json(), timeout)
}

pub(crate) fn call_tray_blocking(runtime: &Path, request: &[u8], timeout: Duration) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, TRAY_INSTANCE_NAME);
    zenpie_x::ipc::call_blocking_ok(&ep, request, timeout)
}

pub(crate) fn query_tray_status_blocking(
    runtime: &Path,
    timeout: Duration,
) -> Option<PeerIpcStatus> {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, TRAY_INSTANCE_NAME);
    let raw = zenpie_x::ipc::call_blocking(&ep, br#"{"cmd":"status"}"#, timeout).ok()?;
    let mut val: zenpie_x::json::Value = zenpie_x::json::from_slice(&raw).ok()?;
    let ok = zenpie_x::ipc::take_envelope_response(&mut val)?.ok()?;
    zenpie_x::json::from_value::<PeerIpcStatus>(ok).ok()
}

pub(crate) fn signal_tray_quiesce(runtime: &Path) -> bool {
    call_tray_blocking(
        runtime,
        br#"{"cmd":"quiesce_for_update"}"#,
        Duration::from_millis(600),
    )
}

pub(crate) fn notify_tray_reload_prefs(runtime: &Path) -> bool {
    call_tray_blocking(
        runtime,
        br#"{"cmd":"reload_prefs"}"#,
        Duration::from_millis(600),
    )
}

pub(crate) fn align_running_tray_version(runtime: &Path) {
    if !cfg!(any(target_os = "windows", target_os = "macos")) {
        return;
    }
    let expected = zenpie_gui_model::daemonctl::normalize_version(env!("CARGO_PKG_VERSION"));
    let Some(st) = query_tray_status_blocking(runtime, Duration::from_millis(400)) else {
        return;
    };
    if zenpie_gui_model::daemonctl::normalize_version(&st.version) == expected {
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

#[cfg(all(test, any(target_os = "windows", target_os = "macos")))]
mod tests {
    use super::{GuiCommand, GuiIpcRequest, TrayCommand, handle_gui_ipc, handle_tray_ipc};
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn tray_ipc_dispatches_reload_prefs() {
        let (tx, mut rx) = unbounded_channel();
        let reply = handle_tray_ipc(br#"{"cmd":"reload_prefs"}"#, &tx);
        assert_eq!(reply, br#"{"ok":"reloading"}"#);
        assert_eq!(rx.try_recv().ok(), Some(TrayCommand::ReloadPrefs));
    }

    #[test]
    fn gui_ipc_dispatches_open_deep_link_pages() {
        let (tx, mut rx) = unbounded_channel();
        for page in ["live", "vendors", "usage"] {
            let req = GuiIpcRequest::open(Some(page.into()), None, None);
            let reply = handle_gui_ipc(&req.to_json(), &tx);
            assert_eq!(reply, br#"{"ok":"opened"}"#);
            assert_eq!(
                rx.try_recv().ok(),
                Some(GuiCommand::Open {
                    page: Some(page.into()),
                    agent: None,
                    trace: None,
                })
            );
        }
    }
}
